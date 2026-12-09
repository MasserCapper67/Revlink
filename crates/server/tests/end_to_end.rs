//! Runs a real server on loopback with real clients and tunnels.

use std::net::SocketAddr;
use std::time::Duration;
use revlink_net::{Lobby, LobbyError, LobbyEvent, Path, Tunnel, connect};
use revlink_proto::{ClientId, ClientMsg, ErrorCode, LeaveReason, RoomInfo, ServerMsg};
use revlink_server::{Server, ServerConfig};
use tokio::sync::mpsc::{Receiver, UnboundedReceiver};
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);

async fn start(password: Option<&str>) -> (SocketAddr, JoinHandle<()>) {
    let server = Server::bind(ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: password.map(str::to_owned),
        ..Default::default()
    })
    .await
    .unwrap();
    let addr = server.local_addr().unwrap();
    (addr, tokio::spawn(async move { server.run().await.unwrap() }))
}

struct Player {
    lobby: Lobby,
    events: UnboundedReceiver<LobbyEvent>,
    tunnel: Tunnel,
    inbox: Receiver<(ClientId, Vec<u8>)>,
}

impl Player {
    async fn new(addr: SocketAddr, name: &str) -> Player {
        let (lobby, events) = connect(&addr.to_string(), name, None).await.unwrap();
        let (tunnel, inbox) = Tunnel::open(lobby.server_addr, lobby.udp_token, lobby.client_id).await.unwrap();
        Player { lobby, events, tunnel, inbox }
    }

    async fn next(&mut self) -> ServerMsg {
        match tokio::time::timeout(WAIT, self.events.recv()).await.expect("timed out waiting for the server") {
            Some(LobbyEvent::Message(m)) => m,
            other => panic!("unexpected event {other:?}"),
        }
    }

    /// Waits for a room update satisfying `pred`, feeding every update to
    /// the tunnel on the way, as the real client does.
    async fn room_where(&mut self, pred: impl Fn(&RoomInfo) -> bool) -> RoomInfo {
        loop {
            if let ServerMsg::Room { room } = self.next().await {
                self.tunnel.set_room(&room);
                if pred(&room) {
                    return room;
                }
            }
        }
    }

    async fn recv(&mut self) -> (ClientId, Vec<u8>) {
        tokio::time::timeout(WAIT, self.inbox.recv()).await.expect("timed out waiting for data").unwrap()
    }
}

async fn until(what: &str, cond: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn all_endpoints_known(room: &RoomInfo, players: usize) -> bool {
    room.members.len() == players && room.members.iter().all(|m| m.endpoint.is_some())
}

#[tokio::test]
async fn relay_then_direct_then_server_gone() {
    let (addr, server) = start(None).await;
    let mut host = Player::new(addr, "host").await;
    let mut guest = Player::new(addr, "guest").await;
    host.tunnel.set_force_relay(true);
    guest.tunnel.set_force_relay(true);

    host.lobby.send(ClientMsg::CreateRoom {
        name: "Akina".into(),
        game_id: "IDZv2".into(),
        game_name: "Initial D Zero".into(),
        max_players: 4,
        password: None,
        drop_in: false,
    });
    let room = host.room_where(|_| true).await;
    guest.lobby.send(ClientMsg::JoinRoom { room: room.id, password: None });
    host.room_where(|r| all_endpoints_known(r, 2)).await;
    guest.room_where(|r| all_endpoints_known(r, 2)).await;
    until("both tunnels to register", || host.tunnel.registered() && guest.tunnel.registered()).await;

    // Forced relay: broadcast and unicast both arrive via the server.
    assert_eq!(host.tunnel.path(guest.lobby.client_id), Some(Path::Relay));
    host.tunnel.send(None, b"via relay, broadcast").await.unwrap();
    assert_eq!(guest.recv().await, (host.lobby.client_id, b"via relay, broadcast".to_vec()));
    guest.tunnel.send(Some(host.lobby.client_id), b"via relay, unicast").await.unwrap();
    assert_eq!(host.recv().await, (guest.lobby.client_id, b"via relay, unicast".to_vec()));

    // Lift the restriction: hole punching has had time to complete.
    host.tunnel.set_force_relay(false);
    guest.tunnel.set_force_relay(false);
    let (h, g) = (host.lobby.client_id, guest.lobby.client_id);
    until("a direct path", || host.tunnel.path(g) == Some(Path::Direct) && guest.tunnel.path(h) == Some(Path::Direct))
        .await;

    // With the server gone, only a genuinely direct path can deliver.
    server.abort();
    let _ = server.await;
    host.tunnel.send(Some(g), b"direct").await.unwrap();
    assert_eq!(guest.recv().await, (h, b"direct".to_vec()));
    guest.tunnel.send(None, b"direct back").await.unwrap();
    assert_eq!(host.recv().await, (g, b"direct back".to_vec()));

    assert!(host.tunnel.send(None, &vec![0; 5000]).await.is_err());
}

#[tokio::test]
async fn outsiders_cannot_inject_into_a_room() {
    let (addr, _server) = start(None).await;
    let mut host = Player::new(addr, "host").await;
    let mut guest = Player::new(addr, "guest").await;
    let outsider = Player::new(addr, "outsider").await;

    host.lobby.send(ClientMsg::CreateRoom {
        name: "r".into(),
        game_id: "g".into(),
        game_name: "g".into(),
        max_players: 2,
        password: None,
        drop_in: false,
    });
    let room = host.room_where(|_| true).await;
    guest.lobby.send(ClientMsg::JoinRoom { room: room.id, password: None });
    let room = host.room_where(|r| all_endpoints_known(r, 2)).await;
    guest.room_where(|r| all_endpoints_known(r, 2)).await;
    until("registration", || outsider.tunnel.registered()).await;

    // The outsider knows the member list (as if leaked) but is not a
    // member: the relay must refuse, and without the room key its direct
    // packets must be ignored.
    let mut forged = room.clone();
    forged.key = room.key.wrapping_add(1);
    outsider.tunnel.set_room(&forged);
    outsider.tunnel.send(None, b"forged").await.unwrap();
    let host_udp = room.members[0].endpoint.unwrap();
    let raw = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let packet = revlink_proto::Packet::Direct { key: forged.key, src: guest.lobby.client_id, payload: b"forged" };
    raw.send_to(&packet.encode(), host_udp).await.unwrap();

    guest.tunnel.send(None, b"real").await.unwrap();
    assert_eq!(host.recv().await.1, b"real");
    assert!(host.inbox.try_recv().is_err(), "forged datagram was delivered");
}

#[tokio::test]
async fn login_rules_and_room_closure() {
    let (addr, _server) = start(Some("secret")).await;
    let target = addr.to_string();
    match connect(&target, "x", None).await {
        Err(LobbyError::Refused { code: ErrorCode::BadPassword, .. }) => {}
        other => panic!("expected a password refusal, got {other:?}"),
    }
    match connect(&target, "   ", Some("secret")).await {
        Err(LobbyError::Refused { code: ErrorCode::BadRequest, .. }) => {}
        other => panic!("expected a nickname refusal, got {other:?}"),
    }
    let (host, mut host_events) = connect(&target, "host", Some("secret")).await.unwrap();
    let (guest, mut guest_events) = connect(&target, "guest", Some("secret")).await.unwrap();
    assert_ne!(host.client_id, guest.client_id);

    host.send(ClientMsg::CreateRoom {
        name: "r".into(),
        game_id: "g".into(),
        game_name: "g".into(),
        max_players: 2,
        password: None,
        drop_in: false,
    });
    let Some(LobbyEvent::Message(ServerMsg::Room { room })) = host_events.recv().await else { panic!() };
    guest.send(ClientMsg::JoinRoom { room: room.id, password: None });
    let Some(LobbyEvent::Message(ServerMsg::Room { .. })) = guest_events.recv().await else { panic!() };

    // Dropping the host's handle closes its connection, which closes the room.
    drop(host);
    loop {
        match tokio::time::timeout(WAIT, guest_events.recv()).await.unwrap() {
            Some(LobbyEvent::Message(ServerMsg::LeftRoom { reason })) => {
                assert_eq!(reason, LeaveReason::RoomClosed);
                break;
            }
            Some(LobbyEvent::Message(_)) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}
