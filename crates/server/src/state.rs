//! Lobby state machine. Purely synchronous: every method mutates the state
//! and queues outgoing messages on the affected clients' channels.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use revlink_proto::{
    ClientId, ClientMsg, ErrorCode, LeaveReason, MAX_CHAT, MAX_NICKNAME, MAX_ROOM_NAME, MAX_ROOM_PLAYERS, Member,
    RoomId, RoomInfo, RoomSummary, ServerMsg,
};
use tokio::sync::{Notify, mpsc};

/// Outgoing messages buffered per client before it is considered stuck.
pub const OUTBOX: usize = 256;

pub struct Limits {
    pub max_clients: usize,
    pub max_rooms: usize,
}

/// Largest drop-in room (a cabinet link of four).
const MAX_DROP_IN_PLAYERS: u8 = 4;

struct Client {
    nickname: String,
    token: u64,
    room: Option<RoomId>,
    endpoint: Option<SocketAddr>,
    tx: mpsc::Sender<ServerMsg>,
    /// Signalled to make the connection task drop this client.
    kick: Arc<Notify>,
}

struct Seat {
    client: ClientId,
    slot: u8,
    ready: bool,
}

struct Room {
    name: String,
    game_id: String,
    game_name: String,
    max_players: u8,
    password: Option<String>,
    host: ClientId,
    started: bool,
    /// Players join and leave while it plays; the host's leaving passes
    /// the room on instead of closing it.
    drop_in: bool,
    key: u64,
    seats: Vec<Seat>,
}

pub struct State {
    limits: Limits,
    clients: HashMap<ClientId, Client>,
    rooms: HashMap<RoomId, Room>,
    tokens: HashMap<u64, ClientId>,
    next_client: ClientId,
    next_room: RoomId,
}

/// Trims, drops control characters and enforces a length in characters.
pub fn clean_text(s: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = s.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

fn error(code: ErrorCode, message: &str) -> ServerMsg {
    ServerMsg::Error { code, message: message.to_owned() }
}

impl State {
    pub fn new(limits: Limits) -> Self {
        State {
            limits,
            clients: HashMap::new(),
            rooms: HashMap::new(),
            tokens: HashMap::new(),
            next_client: 1,
            next_room: 1,
        }
    }

    pub fn client_count(&self) -> usize {
        self.clients.len()
    }

    pub fn is_full(&self) -> bool {
        self.clients.len() >= self.limits.max_clients
    }

    /// Registers a connection that has completed the handshake. Returns the
    /// new id and its UDP token.
    pub fn add_client(
        &mut self,
        nickname: String,
        tx: mpsc::Sender<ServerMsg>,
        kick: Arc<Notify>,
    ) -> (ClientId, u64) {
        let id = self.next_client;
        self.next_client += 1;
        let token = loop {
            let t: u64 = rand::random();
            if t != 0 && !self.tokens.contains_key(&t) {
                break t;
            }
        };
        self.tokens.insert(token, id);
        self.clients.insert(id, Client { nickname, token, room: None, endpoint: None, tx, kick });
        (id, token)
    }

    pub fn remove_client(&mut self, id: ClientId) {
        self.leave_room(id, false);
        if let Some(c) = self.clients.remove(&id) {
            self.tokens.remove(&c.token);
        }
    }

    fn send(&self, to: ClientId, msg: ServerMsg) {
        if let Some(c) = self.clients.get(&to)
            && c.tx.try_send(msg).is_err()
        {
            // Outbox full or closed: the client is not reading. Drop it
            // rather than let its view of the room go stale.
            c.kick.notify_one();
        }
    }

    fn room_info(&self, id: RoomId) -> Option<RoomInfo> {
        let r = self.rooms.get(&id)?;
        let members = r
            .seats
            .iter()
            .filter_map(|s| {
                let c = self.clients.get(&s.client)?;
                Some(Member {
                    client_id: s.client,
                    nickname: c.nickname.clone(),
                    slot: s.slot,
                    ready: s.ready,
                    endpoint: c.endpoint,
                })
            })
            .collect();
        Some(RoomInfo {
            id,
            name: r.name.clone(),
            game_id: r.game_id.clone(),
            game_name: r.game_name.clone(),
            max_players: r.max_players,
            has_password: r.password.is_some(),
            host: r.host,
            started: r.started,
            drop_in: r.drop_in,
            key: r.key,
            members,
        })
    }

    fn broadcast_room(&self, id: RoomId) {
        let Some(info) = self.room_info(id) else { return };
        for m in &info.members {
            self.send(m.client_id, ServerMsg::Room { room: info.clone() });
        }
    }

    fn room_list(&self) -> Vec<RoomSummary> {
        let mut rooms: Vec<RoomSummary> = self
            .rooms
            .iter()
            .map(|(&id, r)| RoomSummary {
                id,
                name: r.name.clone(),
                game_id: r.game_id.clone(),
                game_name: r.game_name.clone(),
                host_nickname: self.clients.get(&r.host).map(|c| c.nickname.clone()).unwrap_or_default(),
                players: r.seats.len() as u8,
                max_players: r.max_players,
                has_password: r.password.is_some(),
                started: r.started,
                drop_in: r.drop_in,
            })
            .collect();
        rooms.sort_by_key(|r| r.id);
        rooms
    }

    /// Removes `id` from its room. `notify_self` controls whether the
    /// leaver gets a `LeftRoom` (not wanted when the connection is gone).
    fn leave_room(&mut self, id: ClientId, notify_self: bool) -> bool {
        let Some(room_id) = self.clients.get_mut(&id).and_then(|c| c.room.take()) else { return false };
        if notify_self {
            self.send(id, ServerMsg::LeftRoom { reason: LeaveReason::Left });
        }
        let Some(room) = self.rooms.get_mut(&room_id) else { return true };
        room.seats.retain(|s| s.client != id);
        if room.host == id && room.drop_in && !room.seats.is_empty() {
            // A drop-in room carries on: the longest-seated player hosts.
            room.host = room.seats[0].client;
            self.broadcast_room(room_id);
        } else if room.seats.is_empty() {
            self.rooms.remove(&room_id);
        } else if room.host == id {
            let room = self.rooms.remove(&room_id).expect("room exists");
            for seat in &room.seats {
                if let Some(c) = self.clients.get_mut(&seat.client) {
                    c.room = None;
                }
                self.send(seat.client, ServerMsg::LeftRoom { reason: LeaveReason::RoomClosed });
            }
        } else {
            self.broadcast_room(room_id);
        }
        true
    }

    pub fn handle(&mut self, id: ClientId, msg: ClientMsg) {
        let Some(current_room) = self.clients.get(&id).map(|c| c.room) else { return };
        match msg {
            ClientMsg::Hello { .. } => self.send(id, error(ErrorCode::BadRequest, "already logged in")),
            ClientMsg::Ping => self.send(id, ServerMsg::Pong),
            ClientMsg::ListRooms => self.send(id, ServerMsg::RoomList { rooms: self.room_list() }),
            ClientMsg::CreateRoom { name, game_id, game_name, max_players, password, drop_in } => {
                if current_room.is_some() {
                    return self.send(id, error(ErrorCode::AlreadyInRoom, "leave your current room first"));
                }
                if self.rooms.len() >= self.limits.max_rooms {
                    return self.send(id, error(ErrorCode::ServerFull, "the server has no room slots left"));
                }
                let (Some(name), Some(game_id)) = (clean_text(&name, MAX_ROOM_NAME), clean_text(&game_id, 64))
                else {
                    return self.send(id, error(ErrorCode::BadRequest, "room name and game are required"));
                };
                if !(2..=MAX_ROOM_PLAYERS).contains(&max_players) {
                    return self.send(id, error(ErrorCode::BadRequest, "player count must be 2 to 16"));
                }
                // Drop-in rooms carry a cabinet link, which takes four at most.
                if drop_in && max_players > MAX_DROP_IN_PLAYERS {
                    return self.send(id, error(ErrorCode::BadRequest, "a drop-in room takes 2 to 4 players"));
                }
                let room_id = self.next_room;
                self.next_room += 1;
                self.rooms.insert(
                    room_id,
                    Room {
                        name,
                        game_name: clean_text(&game_name, 96).unwrap_or_else(|| game_id.clone()),
                        game_id,
                        max_players,
                        password: password.filter(|p| !p.is_empty()),
                        host: id,
                        started: drop_in,
                        drop_in,
                        key: rand::random(),
                        seats: vec![Seat { client: id, slot: 0, ready: false }],
                    },
                );
                self.clients.get_mut(&id).expect("checked above").room = Some(room_id);
                self.broadcast_room(room_id);
            }
            ClientMsg::JoinRoom { room: room_id, password } => {
                if current_room.is_some() {
                    return self.send(id, error(ErrorCode::AlreadyInRoom, "leave your current room first"));
                }
                let Some(room) = self.rooms.get_mut(&room_id) else {
                    return self.send(id, error(ErrorCode::RoomNotFound, "that room no longer exists"));
                };
                let reject = if room.password.is_some() && room.password != password {
                    Some(error(ErrorCode::BadPassword, "wrong room password"))
                } else if room.started && !room.drop_in {
                    Some(error(ErrorCode::MatchInProgress, "a match is in progress in that room"))
                } else if room.seats.len() >= room.max_players as usize {
                    Some(error(ErrorCode::RoomFull, "that room is full"))
                } else {
                    None
                };
                if let Some(e) = reject {
                    return self.send(id, e);
                }
                let slot = (0..room.max_players)
                    .find(|s| room.seats.iter().all(|seat| seat.slot != *s))
                    .expect("room is not full");
                room.seats.push(Seat { client: id, slot, ready: false });
                self.clients.get_mut(&id).expect("checked above").room = Some(room_id);
                self.broadcast_room(room_id);
            }
            ClientMsg::LeaveRoom => {
                if !self.leave_room(id, true) {
                    self.send(id, error(ErrorCode::NotInRoom, "you are not in a room"));
                }
            }
            ClientMsg::SetReady { ready } => {
                let Some(room) = current_room.and_then(|r| self.rooms.get_mut(&r)) else {
                    return self.send(id, error(ErrorCode::NotInRoom, "you are not in a room"));
                };
                if let Some(seat) = room.seats.iter_mut().find(|s| s.client == id) {
                    seat.ready = ready;
                }
                self.broadcast_room(current_room.expect("checked above"));
            }
            ClientMsg::StartMatch | ClientMsg::EndMatch => {
                let start = msg == ClientMsg::StartMatch;
                let Some(room) = current_room.and_then(|r| self.rooms.get_mut(&r)) else {
                    return self.send(id, error(ErrorCode::NotInRoom, "you are not in a room"));
                };
                if room.host != id {
                    return self.send(id, error(ErrorCode::NotHost, "only the host can do that"));
                }
                if room.drop_in {
                    // Always playing: nobody starts or ends it.
                    return self.send(id, error(ErrorCode::BadRequest, "a drop-in room is always playing"));
                }
                if start {
                    if room.started {
                        return self.send(id, error(ErrorCode::MatchInProgress, "the match already started"));
                    }
                    let others_ready = room.seats.iter().all(|s| s.ready || s.client == id);
                    if room.seats.len() < 2 || !others_ready {
                        return self
                            .send(id, error(ErrorCode::NotReady, "need at least two players, all ready"));
                    }
                    room.started = true;
                } else {
                    room.started = false;
                    room.seats.iter_mut().for_each(|s| s.ready = false);
                }
                self.broadcast_room(current_room.expect("checked above"));
            }
            ClientMsg::Chat { text } => {
                let Some(room) = current_room.and_then(|r| self.rooms.get(&r)) else {
                    return self.send(id, error(ErrorCode::NotInRoom, "you are not in a room"));
                };
                let Some(text) = clean_text(&text, MAX_CHAT) else { return };
                let nickname = self.clients[&id].nickname.clone();
                for seat in &room.seats {
                    self.send(
                        seat.client,
                        ServerMsg::Chat { from: id, nickname: nickname.clone(), text: text.clone() },
                    );
                }
            }
        }
    }

    /// Binds a UDP endpoint to the client owning `token`. Returns false for
    /// an unknown token.
    pub fn register_endpoint(&mut self, token: u64, addr: SocketAddr) -> bool {
        let Some(&id) = self.tokens.get(&token) else { return false };
        let client = self.clients.get_mut(&id).expect("token map is in sync");
        if client.endpoint != Some(addr) {
            client.endpoint = Some(addr);
            if let Some(room) = client.room {
                self.broadcast_room(room);
            }
        }
        true
    }

    /// Resolves a relay request to the sender's id and the endpoints that
    /// should receive it. Only members of the sender's own room qualify.
    pub fn relay_targets(&self, token: u64, dst: ClientId) -> Option<(ClientId, Vec<SocketAddr>)> {
        let &src = self.tokens.get(&token)?;
        let room = self.rooms.get(&self.clients.get(&src)?.room?)?;
        let targets = room
            .seats
            .iter()
            .filter(|s| s.client != src && (dst == revlink_proto::BROADCAST || s.client == dst))
            .filter_map(|s| self.clients.get(&s.client)?.endpoint)
            .collect();
        Some((src, targets))
    }
}

pub fn clean_nickname(s: &str) -> Option<String> {
    clean_text(s, MAX_NICKNAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Peer {
        id: ClientId,
        token: u64,
        rx: mpsc::Receiver<ServerMsg>,
    }

    impl Peer {
        fn join(state: &mut State, name: &str) -> Peer {
            let (tx, rx) = mpsc::channel(OUTBOX);
            let (id, token) = state.add_client(name.to_owned(), tx, Arc::new(Notify::new()));
            Peer { id, token, rx }
        }
        fn drain(&mut self) -> Vec<ServerMsg> {
            std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
        }
        fn last_room(&mut self) -> RoomInfo {
            self.drain()
                .into_iter()
                .rev()
                .find_map(|m| if let ServerMsg::Room { room } = m { Some(room) } else { None })
                .expect("a room update")
        }
        fn last_error(&mut self) -> ErrorCode {
            self.drain()
                .into_iter()
                .rev()
                .find_map(|m| if let ServerMsg::Error { code, .. } = m { Some(code) } else { None })
                .expect("an error")
        }
    }

    fn create(max_players: u8, password: Option<&str>) -> ClientMsg {
        ClientMsg::CreateRoom {
            name: " Akina  ".into(),
            game_id: "IDZv2".into(),
            game_name: "Initial D Zero".into(),
            max_players,
            password: password.map(str::to_owned),
            drop_in: false,
        }
    }

    fn state() -> State {
        State::new(Limits { max_clients: 8, max_rooms: 2 })
    }

    #[test]
    fn room_lifecycle() {
        let mut st = state();
        let mut host = Peer::join(&mut st, "host");
        let mut guest = Peer::join(&mut st, "guest");

        st.handle(host.id, create(2, Some("pw")));
        let room = host.last_room();
        assert_eq!((room.name.as_str(), room.host, room.members.len()), ("Akina", host.id, 1));
        assert!(room.has_password);

        st.handle(guest.id, ClientMsg::JoinRoom { room: room.id, password: None });
        assert_eq!(guest.last_error(), ErrorCode::BadPassword);
        st.handle(guest.id, ClientMsg::JoinRoom { room: room.id, password: Some("pw".into()) });
        let seen = guest.last_room();
        assert_eq!(seen.members.iter().map(|m| m.slot).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(host.last_room(), seen);

        let mut third = Peer::join(&mut st, "third");
        st.handle(third.id, ClientMsg::JoinRoom { room: room.id, password: Some("pw".into()) });
        assert_eq!(third.last_error(), ErrorCode::RoomFull);

        // Start requires the guest to be ready, and only the host may start.
        st.handle(host.id, ClientMsg::StartMatch);
        assert_eq!(host.last_error(), ErrorCode::NotReady);
        st.handle(guest.id, ClientMsg::SetReady { ready: true });
        st.handle(guest.id, ClientMsg::StartMatch);
        assert_eq!(guest.last_error(), ErrorCode::NotHost);
        st.handle(host.id, ClientMsg::StartMatch);
        assert!(host.last_room().started);

        st.handle(host.id, ClientMsg::EndMatch);
        let reopened = guest.last_room();
        assert!(!reopened.started && reopened.members.iter().all(|m| !m.ready));

        // Host leaving closes the room for everyone.
        st.handle(host.id, ClientMsg::LeaveRoom);
        assert!(guest.drain().contains(&ServerMsg::LeftRoom { reason: LeaveReason::RoomClosed }));
        st.handle(guest.id, ClientMsg::ListRooms);
        assert_eq!(guest.drain(), [ServerMsg::RoomList { rooms: vec![] }]);
    }

    #[test]
    fn freed_slot_is_reused_and_disconnect_leaves() {
        let mut st = state();
        let mut host = Peer::join(&mut st, "host");
        let a = Peer::join(&mut st, "a");
        let b = Peer::join(&mut st, "b");
        st.handle(host.id, create(4, None));
        let room = host.last_room().id;
        st.handle(a.id, ClientMsg::JoinRoom { room, password: None });
        st.handle(b.id, ClientMsg::JoinRoom { room, password: None });
        st.remove_client(a.id);
        assert_eq!(host.last_room().members.len(), 2);
        let c = Peer::join(&mut st, "c");
        st.handle(c.id, ClientMsg::JoinRoom { room, password: None });
        let members = host.last_room().members;
        assert_eq!(members.iter().find(|m| m.client_id == c.id).unwrap().slot, 1);
        assert_eq!(st.client_count(), 3);
    }

    #[test]
    fn relay_is_confined_to_the_room() {
        let mut st = state();
        let mut host = Peer::join(&mut st, "host");
        let guest = Peer::join(&mut st, "guest");
        let outsider = Peer::join(&mut st, "outsider");
        let addr = |p: u16| SocketAddr::from(([127, 0, 0, 1], p));
        for (peer, port) in [(&host, 1), (&guest, 2), (&outsider, 3)] {
            assert!(st.register_endpoint(peer.token, addr(port)));
        }
        assert!(!st.register_endpoint(12345, addr(9)));
        assert_eq!(st.relay_targets(host.token, revlink_proto::BROADCAST), None);

        st.handle(host.id, create(4, None));
        let room = host.last_room().id;
        st.handle(guest.id, ClientMsg::JoinRoom { room, password: None });
        assert_eq!(host.last_room().members[1].endpoint, Some(addr(2)));

        assert_eq!(st.relay_targets(host.token, revlink_proto::BROADCAST), Some((host.id, vec![addr(2)])));
        assert_eq!(st.relay_targets(guest.token, host.id), Some((guest.id, vec![addr(1)])));
        assert_eq!(st.relay_targets(host.token, outsider.id), Some((host.id, vec![])));
        assert_eq!(st.relay_targets(outsider.token, host.id), None);
    }

    #[test]
    fn validation() {
        let mut st = state();
        let mut p = Peer::join(&mut st, "p");
        st.handle(p.id, create(1, None));
        assert_eq!(p.last_error(), ErrorCode::BadRequest);
        st.handle(p.id, ClientMsg::Chat { text: "hi".into() });
        assert_eq!(p.last_error(), ErrorCode::NotInRoom);
        assert_eq!(clean_nickname("  \u{7}Tak\numi  "), Some("Takumi".into()));
        assert_eq!(clean_nickname(" \t "), None);
        assert_eq!(clean_nickname(&"x".repeat(99)).unwrap().len(), MAX_NICKNAME);
    }
    fn create_drop_in(max_players: u8) -> ClientMsg {
        let ClientMsg::CreateRoom { name, game_id, game_name, password, .. } = create(max_players, None) else { unreachable!() };
        ClientMsg::CreateRoom { name, game_id, game_name, max_players, password, drop_in: true }
    }

    #[test]
    fn drop_in_rooms_play_from_the_start_and_take_late_joiners() {
        let mut s = state();
        let mut host = Peer::join(&mut s, "host");
        s.handle(host.id, create_drop_in(4));
        let room = host.last_room();
        assert!(room.started && room.drop_in);
        let mut players: Vec<Peer> = (0..3).map(|n| Peer::join(&mut s, &format!("p{n}"))).collect();
        for p in &mut players {
            s.handle(p.id, ClientMsg::JoinRoom { room: room.id, password: None });
        }
        let room = players[2].last_room();
        assert_eq!(room.members.iter().map(|m| m.slot).collect::<Vec<_>>(), [0, 1, 2, 3]);
        // A fifth player finds it full.
        let mut fifth = Peer::join(&mut s, "fifth");
        s.handle(fifth.id, ClientMsg::JoinRoom { room: room.id, password: None });
        assert_eq!(fifth.last_error(), ErrorCode::RoomFull);
        // Nobody ends a drop-in room, and none is made for more than four.
        s.handle(host.id, ClientMsg::EndMatch);
        assert_eq!(host.last_error(), ErrorCode::BadRequest);
        s.handle(fifth.id, create_drop_in(5));
        assert_eq!(fifth.last_error(), ErrorCode::BadRequest);
    }

    #[test]
    fn a_drop_in_room_outlives_its_host() {
        let mut s = state();
        let mut host = Peer::join(&mut s, "host");
        s.handle(host.id, create_drop_in(3));
        let room_id = host.last_room().id;
        let mut a = Peer::join(&mut s, "a");
        let mut b = Peer::join(&mut s, "b");
        s.handle(a.id, ClientMsg::JoinRoom { room: room_id, password: None });
        s.handle(b.id, ClientMsg::JoinRoom { room: room_id, password: None });
        s.handle(host.id, ClientMsg::LeaveRoom);
        let room = b.last_room();
        assert_eq!(room.host, a.id);
        assert_eq!(room.members.len(), 2);
        assert!(!a.drain().iter().any(|m| matches!(m, ServerMsg::LeftRoom { .. })));
        // The last one out closes it.
        s.handle(a.id, ClientMsg::LeaveRoom);
        s.handle(b.id, ClientMsg::LeaveRoom);
        let mut late = Peer::join(&mut s, "late");
        s.handle(late.id, ClientMsg::JoinRoom { room: room_id, password: None });
        assert_eq!(late.last_error(), ErrorCode::RoomNotFound);
    }

    #[test]
    fn ordinary_rooms_still_refuse_joiners_while_playing_and_close_with_the_host() {
        let mut s = state();
        let mut host = Peer::join(&mut s, "host");
        s.handle(host.id, create(4, None));
        let room_id = host.last_room().id;
        let mut a = Peer::join(&mut s, "a");
        s.handle(a.id, ClientMsg::JoinRoom { room: room_id, password: None });
        s.handle(a.id, ClientMsg::SetReady { ready: true });
        s.handle(host.id, ClientMsg::StartMatch);
        let mut late = Peer::join(&mut s, "late");
        s.handle(late.id, ClientMsg::JoinRoom { room: room_id, password: None });
        assert_eq!(late.last_error(), ErrorCode::MatchInProgress);
        s.handle(host.id, ClientMsg::LeaveRoom);
        assert!(a.drain().iter().any(|m| matches!(m, ServerMsg::LeftRoom { reason: LeaveReason::RoomClosed })));
    }
}
