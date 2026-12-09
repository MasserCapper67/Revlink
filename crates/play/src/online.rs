//! One online session: join or host a room, and run the game with its
//! cabinet traffic carried to the other players.
//!
//! Two kinds of room:
//! * start-together (Initial D, two players): the host starts the match
//!   when the other player is ready; a player leaving ends it;
//! * drop-in (Wangan Midnight, 2 to 4 players): the room plays from the
//!   start, everyone's game starts as soon as they are in, players come and
//!   go while the others play. The lobby server runs inside the host's
//!   launcher, so when the host's own game ends the host's session keeps
//!   the room open for the others until they have all left (or the host
//!   stops it);
//! * linked cabinets (F-Zero AX, 2 to 4 players): the room starts when it
//!   is full, because the game checks its network with every cabinet there at
//!   boot, and ends for everyone when a player leaves. Each player's Dolphin
//!   talks to a link proxy on this PC (`revlink_net::link`) instead of the
//!   hook-based bridge.

use crate::game::RunningGame;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use revlink_core::runner::LaunchOptions;
use revlink_net::bridge::{Addressing, Peers};
use revlink_net::link::{LinkConfig, LinkProxy};
use revlink_net::{Bridge, LobbyEvent, Tunnel};
use revlink_proto::{ClientMsg, RoomId, RoomInfo, ServerMsg};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone)]
pub enum Role {
    /// Create a room and wait for the other player.
    Host { room_name: String },
    /// Join the given room, or the first open room for the game.
    Join { room: Option<RoomId> },
}

#[derive(Debug, Clone)]
pub struct Params {
    /// `host:port` of the lobby server.
    pub server: String,
    pub nickname: String,
    pub password: Option<String>,
    pub game_id: String,
    pub game_name: String,
    pub role: Role,
    /// Room size when hosting (2 for start-together rooms).
    pub max_players: u8,
    /// Host a drop-in room (see the module docs).
    pub drop_in: bool,
    /// Host a room of linked cabinets (see the module docs); `max_players`
    /// is the number of cabinets.
    pub cabinet_link: bool,
    /// Let the lobby server relay everything (for testing the relay path).
    pub force_relay: bool,
}

/// Progress for whatever shows it (the launcher or a terminal).
#[derive(Debug, Clone)]
pub enum Event {
    Status(String),
    Room(RoomInfo),
    /// The game has been started for this seat.
    Started { seat: u8 },
    /// The session is over.
    Ended(String),
}

/// How the session starts the game once both players are in: given the
/// options (seat, bridge port) it returns the running game.
pub type Launcher = Box<dyn FnMut(LaunchOptions) -> anyhow::Result<RunningGame> + Send>;

/// Runs the session to its end. Sending on (or dropping) `cancel` stops it.
pub async fn run(params: Params, mut launcher: Launcher, events: mpsc::UnboundedSender<Event>, mut cancel: mpsc::UnboundedReceiver<()>) {
    let say = |text: String| {
        let _ = events.send(Event::Status(text));
    };
    let end = |reason: String| {
        let _ = events.send(Event::Ended(reason));
    };
    say(format!("Connecting to {}…", params.server));
    let connecting = async {
        let (lobby, lobby_events) = revlink_net::connect(&params.server, &params.nickname, params.password.as_deref())
            .await
            .map_err(|e| format!("Could not connect: {e}"))?;
        let (tunnel, inbox) = Tunnel::open(lobby.server_addr, lobby.udp_token, lobby.client_id)
            .await
            .map_err(|e| format!("Could not open a UDP socket: {e}"))?;
        Ok::<_, String>((lobby, lobby_events, tunnel, inbox))
    };
    // Cancelling must work while the connection is still being made.
    let connected = tokio::select! {
        result = connecting => result,
        _ = cancel.recv() => Err("Stopped.".to_owned()),
    };
    let (lobby, mut lobby_events, tunnel, inbox) = match connected {
        Ok(v) => v,
        Err(why) => return end(why),
    };
    tunnel.set_force_relay(params.force_relay);
    let tunnel = Arc::new(tunnel);
    let mut inbox = Some(inbox);
    let me = lobby.client_id;

    match &params.role {
        Role::Host { room_name } => {
            say("Creating the room…".to_owned());
            lobby.send(ClientMsg::CreateRoom {
                name: room_name.clone(),
                game_id: params.game_id.clone(),
                game_name: params.game_name.clone(),
                max_players: if params.drop_in || params.cabinet_link { params.max_players.clamp(2, 4) } else { 2 },
                password: params.password.clone(),
                drop_in: params.drop_in,
            });
        }
        Role::Join { room: Some(room) } => {
            lobby.send(ClientMsg::JoinRoom { room: *room, password: params.password.clone() });
        }
        Role::Join { room: None } => {
            lobby.send(ClientMsg::ListRooms);
        }
    }

    let mut game: Option<RunningGame> = None;
    let mut bridge: Option<Bridge> = None;
    let mut link: Option<LinkProxy> = None;
    let mut pump = None;
    let mut ready_sent = false;
    // The other players, for the bridge; refreshed on every room update.
    let (peers_tx, peers_rx) = watch::channel(Peers::new());
    let mut players = 0usize;
    let mut drop_in_room = false;
    // The host's game ended but the others still play in the room it serves.
    let mut serving_only = false;
    let hosting = matches!(params.role, Role::Host { .. });
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let reason = loop {
        tokio::select! {
            _ = cancel.recv() => break "Stopped.".to_owned(),
            _ = tick.tick() => {
                // Packet counts for the logs (what crossed the tunnel).
                if let Some(b) = &bridge {
                    write_bridge_log(&b.stats());
                }
                if let Some(l) = &link {
                    write_bridge_log(&l.stats());
                }
                if let Some(g) = &mut game && g.exited() && !serving_only {
                    let how = g.status().map_or("ended".to_owned(), |s| s.to_string());
                    if hosting && drop_in_room && players > 1 {
                        serving_only = true;
                        say(format!("Your game {how}. The room stays open for the others while this stays open; stopping ends it for everyone."));
                    } else {
                        break format!("The game {how}.");
                    }
                }
            }
            event = lobby_events.recv() => {
                let Some(event) = event else { break "Lost the connection to the server.".to_owned() };
                let msg = match event {
                    LobbyEvent::Message(m) => m,
                    LobbyEvent::Disconnected(why) => break format!("Disconnected: {why}"),
                };
                match msg {
                    ServerMsg::RoomList { rooms } => {
                        // Joining without a room number: the first open room for this game.
                        if matches!(params.role, Role::Join { room: None }) && !ready_sent {
                            match rooms.iter().find(|r| r.game_id == params.game_id && r.players < r.max_players && (!r.started || r.drop_in)) {
                                Some(r) => {
                                    say(format!("Joining {}…", r.name));
                                    lobby.send(ClientMsg::JoinRoom { room: r.id, password: params.password.clone() });
                                }
                                None => break "No open room for this game on that server.".to_owned(),
                            }
                        }
                    }
                    ServerMsg::Room { room } => {
                        tunnel.set_room(&room);
                        let _ = events.send(Event::Room(room.clone()));
                        let others: Peers = room.members.iter().filter(|m| m.client_id != me).map(|m| (m.client_id, m.slot)).collect();
                        let _ = peers_tx.send(others);
                        let is_host = room.host == me;
                        if room.drop_in {
                            drop_in_room = true;
                            if serving_only && room.members.len() <= 1 {
                                break "Everyone else has left, so the room is closed.".to_owned();
                            }
                            if room.members.len() != players && game.is_some() {
                                say(format!("{} of {} players in the room.", room.members.len(), room.max_players));
                            }
                            players = room.members.len();
                        } else {
                            if !is_host && !ready_sent {
                                ready_sent = true;
                                lobby.send(ClientMsg::SetReady { ready: true });
                            }
                            // Linked cabinets all have to be there; a pair needs two.
                            let needed = if params.cabinet_link { usize::from(room.max_players) } else { 2 };
                            let others_ready = room.members.iter().filter(|m| m.client_id != room.host).all(|m| m.ready);
                            if is_host && !room.started && room.members.len() >= needed && others_ready {
                                say(if needed > 2 { "Everyone is here. Starting…".to_owned() } else { "Both players are here. Starting…".to_owned() });
                                lobby.send(ClientMsg::StartMatch);
                            } else if is_host && !room.started && room.members.len() < needed {
                                say(format!("Waiting for players: {} of {needed} are in the room…", room.members.len()));
                            }
                            // A player is gone while the game runs.
                            if room.started && game.is_some() && room.members.len() < needed {
                                break "A player left, so the match ended.".to_owned();
                            }
                        }
                        if room.started && game.is_none() {
                            if params.cabinet_link && room.members.len() < usize::from(room.max_players) {
                                break "A player left before the match began, so it did not start.".to_owned();
                            }
                            let Some(mine) = room.members.iter().find(|m| m.client_id == me) else { continue };
                            let (out_tx, mut out_rx) = mpsc::channel::<(Option<u32>, Vec<u8>)>(512);
                            let inbox = inbox.take().expect("inbox is taken once");
                            let options = if params.cabinet_link {
                                let links = room.max_players;
                                match LinkProxy::start(link_config(mine.slot, links), peers_rx.clone(), out_tx, inbox).await {
                                    Ok(l) => link = Some(l),
                                    Err(e) => break format!("Could not start the cabinet link: {e}"),
                                }
                                LaunchOptions { cabinet_link: Some((mine.slot, links)), cabinet_online: true, ..LaunchOptions::from_env() }
                            } else {
                                let addressing = if room.drop_in { Addressing::PerSeat } else { Addressing::Single };
                                match Bridge::start(peers_rx.clone(), addressing, out_tx, inbox).await {
                                    Ok(b) => {
                                        let options = LaunchOptions::for_seat(mine.slot + 1, b.port());
                                        bridge = Some(b);
                                        options
                                    }
                                    Err(e) => break format!("Could not start the network bridge: {e}"),
                                }
                            };
                            let t = tunnel.clone();
                            pump = Some(tokio::spawn(async move {
                                while let Some((dst, payload)) = out_rx.recv().await {
                                    let _ = t.send(dst, &payload).await;
                                }
                            }));
                            let seat = mine.slot + 1;
                            say(format!("Starting the game as seat {seat}…"));
                            match launcher(options) {
                                Ok(g) => {
                                    game = Some(g);
                                    let _ = events.send(Event::Started { seat });
                                    if room.drop_in {
                                        say(format!("{} of {} players in the room. Others can join while you play.", room.members.len(), room.max_players));
                                    }
                                }
                                Err(e) => break format!("Could not start the game: {e}"),
                            }
                        }
                    }
                    ServerMsg::LeftRoom { .. } => break "The room was closed.".to_owned(),
                    ServerMsg::Error { message, .. } => break message,
                    _ => {}
                }
            }
        }
    };
    if let Some(g) = &mut game {
        g.stop();
    }
    if let Some(p) = pump {
        p.abort();
    }
    if let Some(b) = &bridge {
        write_bridge_log(&b.stats());
    }
    if let Some(l) = &link {
        write_bridge_log(&l.stats());
    }
    drop(bridge);
    drop(link);
    lobby.send(ClientMsg::LeaveRoom);
    end(reason);
}

/// Whether matches of this game are drop-in rooms of up to four cabinets
/// (Wangan Midnight, whose own link takes four) rather than two-player
/// start-together matches (Initial D).
pub fn drop_in_game(info: &revlink_core::games::GameInfo) -> bool {
    info.is_wangan()
}

/// Whether matches of this game link 2 to 4 cabinets (F-Zero AX).
pub fn cabinet_link_game(info: &revlink_core::games::GameInfo) -> bool {
    info.is_triforce()
}

/// Where the link proxy listens and delivers for the player in `slot` of a
/// room of `links` cabinets.
fn link_config(slot: u8, links: u8) -> LinkConfig {
    use revlink_core::triforce;
    let addr = |text: String| text.parse::<std::net::Ipv4Addr>().expect("a fixed loopback address");
    LinkConfig {
        my_slot: slot,
        proxy_addrs: (0..links).map(|n| addr(triforce::proxy_address(slot, n))).collect(),
        port: triforce::LINK_PORT,
        deliver_to: SocketAddr::from((addr(triforce::cabinet_address(slot)), triforce::LINK_PORT)),
        delay: std::env::var("REVLINK_LINK_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok()).map_or(Duration::ZERO, Duration::from_millis),
    }
}

/// Starts an in-process lobby server on `bind` for the host to share.
pub async fn host_server(bind: SocketAddr, name: String, password: Option<String>) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let config = revlink_server::ServerConfig { bind, name, password, max_clients: 16, max_rooms: 4 };
    let server = revlink_server::Server::bind(config).await?;
    let addr = server.local_addr()?;
    Ok((addr, tokio::spawn(async move {
        let _ = server.run().await;
    })))
}

/// Keeps the latest bridge packet counts in `logs/bridge.log`.
fn write_bridge_log(stats: &str) {
    if let Some(dir) = revlink_core::config::Config::data_dir() {
        let _ = std::fs::write(dir.join("logs").join("bridge.log"), format!("{stats}\n"));
    }
}
