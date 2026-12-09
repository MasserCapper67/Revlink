//! Background task owning the lobby connection and the tunnel. The UI
//! talks to it through channels and never blocks on the network.

use eframe::egui;
use std::collections::HashMap;
use std::future::pending;
use std::time::Duration;
use revlink_net::{Lobby, LobbyEvent, Path, Tunnel};
use revlink_proto::{ClientId, ClientMsg, ServerMsg};
use tokio::sync::mpsc;

pub enum Command {
    Connect { addr: String, nickname: String, password: String },
    Disconnect,
    Send(ClientMsg),
    ForceRelay(bool),
}

pub enum Event {
    Connected { client_id: ClientId, server_name: String },
    ConnectFailed(String),
    Disconnected(String),
    Message(ServerMsg),
    /// Periodic snapshot of the tunnel while in a room.
    Tunnel { registered: bool, paths: HashMap<ClientId, Path> },
}

struct Session {
    lobby: Lobby,
    tunnel: Tunnel,
    peers: Vec<ClientId>,
}

async fn recv_or_pending<T>(rx: &mut Option<mpsc::UnboundedReceiver<T>>) -> Option<T> {
    match rx {
        Some(rx) => rx.recv().await,
        None => pending().await,
    }
}

async fn inbox_or_pending(rx: &mut Option<mpsc::Receiver<(ClientId, Vec<u8>)>>) -> Option<(ClientId, Vec<u8>)> {
    match rx {
        Some(rx) => rx.recv().await,
        None => pending().await,
    }
}

pub fn spawn(
    rt: &tokio::runtime::Runtime,
    ctx: egui::Context,
) -> (mpsc::UnboundedSender<Command>, std::sync::mpsc::Receiver<Event>) {
    let (cmd_tx, mut commands) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    rt.spawn(async move {
        let emit = |e: Event| {
            let _ = event_tx.send(e);
            ctx.request_repaint();
        };
        let mut session: Option<Session> = None;
        let mut lobby_events = None;
        let mut inbox = None;
        let mut force_relay = false;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                cmd = commands.recv() => match cmd {
                    // The UI is gone.
                    None => return,
                    Some(Command::Connect { addr, nickname, password }) => {
                        session = None;
                        lobby_events = None;
                        inbox = None;
                        let opened = async {
                            let (lobby, events) = revlink_net::connect(&addr, &nickname, Some(&password))
                                .await
                                .map_err(|e| e.to_string())?;
                            let (tunnel, rx) = Tunnel::open(lobby.server_addr, lobby.udp_token, lobby.client_id)
                                .await
                                .map_err(|e| format!("could not open a UDP socket: {e}"))?;
                            Ok::<_, String>((lobby, events, tunnel, rx))
                        };
                        match opened.await {
                            Ok((lobby, events, tunnel, rx)) => {
                                tunnel.set_force_relay(force_relay);
                                emit(Event::Connected {
                                    client_id: lobby.client_id,
                                    server_name: lobby.server_name.clone(),
                                });
                                lobby.send(ClientMsg::ListRooms);
                                session = Some(Session { lobby, tunnel, peers: Vec::new() });
                                lobby_events = Some(events);
                                inbox = Some(rx);
                            }
                            Err(e) => emit(Event::ConnectFailed(e)),
                        }
                    }
                    Some(Command::Disconnect) => {
                        if session.take().is_some() {
                            lobby_events = None;
                            inbox = None;
                            emit(Event::Disconnected("disconnected".to_owned()));
                        }
                    }
                    Some(Command::Send(msg)) => {
                        if let Some(s) = &session {
                            s.lobby.send(msg);
                        }
                    }
                    Some(Command::ForceRelay(force)) => {
                        force_relay = force;
                        if let Some(s) = &session {
                            s.tunnel.set_force_relay(force);
                        }
                    }
                },
                event = recv_or_pending(&mut lobby_events) => match event {
                    Some(LobbyEvent::Message(msg)) => {
                        if let Some(s) = &mut session {
                            match &msg {
                                ServerMsg::Room { room } => {
                                    s.tunnel.set_room(room);
                                    s.peers = room
                                        .members
                                        .iter()
                                        .map(|m| m.client_id)
                                        .filter(|id| *id != s.lobby.client_id)
                                        .collect();
                                }
                                ServerMsg::LeftRoom { .. } => {
                                    s.tunnel.clear_room();
                                    s.peers.clear();
                                }
                                _ => {}
                            }
                        }
                        emit(Event::Message(msg));
                    }
                    Some(LobbyEvent::Disconnected(reason)) => {
                        session = None;
                        lobby_events = None;
                        inbox = None;
                        emit(Event::Disconnected(reason));
                    }
                    None => lobby_events = None,
                },
                // Game traffic from peers. Nothing consumes it until a game
                // network adapter exists; draining keeps the tunnel healthy.
                data = inbox_or_pending(&mut inbox) => if data.is_none() { inbox = None },
                _ = tick.tick() => {
                    if let Some(s) = &session && !s.peers.is_empty() {
                        let paths = s.peers.iter().filter_map(|id| Some((*id, s.tunnel.path(*id)?))).collect();
                        emit(Event::Tunnel { registered: s.tunnel.registered(), paths });
                    }
                }
            }
        }
    });
    (cmd_tx, event_rx)
}
