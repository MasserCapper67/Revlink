//! Carries a game's cabinet-to-cabinet datagrams over the room tunnel.
//!
//! The hook in the game (`rlhook.dll`, `wmhook.dll`) wraps each datagram
//! meant for the other cabinets as `b"TL"`, the destination port (big
//! endian) and the payload, and sends it from the game's own socket to this
//! bridge. The bridge sends it to every other player's bridge, which
//! delivers it to that port on its own machine. Anything a game answers goes
//! back the same way, to the one player and socket the request came from.
//!
//! The game tells cabinets apart by sender address, so each other player's
//! datagrams are delivered from an address of their own
//! ([`Addressing::PerSeat`]); a two-player game whose partner has always
//! been `127.0.0.2` keeps that ([`Addressing::Single`]).

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use revlink_proto::{ClientId, MAX_PAYLOAD};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

/// Largest datagram the games send (1488 bytes) with room to spare.
const MAX_DATAGRAM: usize = 2048;
/// The address the other player's datagrams appear to come from with
/// [`Addressing::Single`]. The game already uses `127.0.0.1` for its own
/// client, so the peer gets another loopback address.
const PEER_ADDR: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
/// With [`Addressing::PerSeat`], seat slot `n` appears as `127.0.0.(10 + n)`
/// (`.2` and `.3` stay free: Wangan's hook plays its terminal from `.3`).
const FIRST_SEAT_ADDR: u8 = 10;

/// The other players in the room: client id -> seat slot.
pub type Peers = std::collections::BTreeMap<ClientId, u8>;

/// Where the other players' datagrams appear to come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addressing {
    /// Everyone from `127.0.0.2` (two-player games).
    Single,
    /// Each seat from its own address (`127.0.0.10` + slot).
    PerSeat,
}

impl Addressing {
    fn source(self, slot: u8) -> Ipv4Addr {
        match self {
            Addressing::Single => PEER_ADDR,
            Addressing::PerSeat => Ipv4Addr::new(127, 0, 0, FIRST_SEAT_ADDR.saturating_add(slot)),
        }
    }
}
/// Delivery sockets kept per bridge (one per remote game socket and port).
const MAX_FLOWS: usize = 64;
/// Game sockets remembered as senders, so only their replies are delivered.
const MAX_KNOWN_SOCKETS: usize = 256;
/// The only ports the other player may make us send to: the pair link, match
/// data and race data of Initial D Zero, and the cabinet link of Wangan
/// Midnight Maximum Tune 6RR. Anything else is dropped, so a peer cannot
/// reach other services on this machine.
pub const GAME_PORTS: [u16; 4] = [51448, 12222, 32349, 50765];

const FORWARD: u8 = 0;
const REPLY: u8 = 1;
const COMPRESSED: u8 = 0x80;

pub struct Bridge {
    port: u16,
    stats: Arc<Stats>,
    tasks: Vec<JoinHandle<()>>,
}

/// Packet counts, so a match that does not connect shows whether anything
/// crossed the tunnel.
#[derive(Default)]
struct Stats {
    /// Datagrams from the game handed to the tunnel (forwards and replies).
    sent: AtomicU64,
    /// Messages from the other player received through the tunnel.
    received: AtomicU64,
    /// Received messages handed to the game or to a port on this machine.
    delivered: AtomicU64,
    /// Received messages refused (not a game port, unknown socket).
    dropped: AtomicU64,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

/// A delivery socket and the task reading the game's answers on it. Both
/// end when the flow is dropped.
struct Flow {
    socket: Arc<UdpSocket>,
    reader: JoinHandle<()>,
    last_used: u64,
}

impl Drop for Flow {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Bridge {
    /// One line of packet counts for the logs.
    pub fn stats(&self) -> String {
        let s = &self.stats;
        format!(
            "to peer {}, from peer {}, delivered {}, refused {}",
            s.sent.load(Ordering::Relaxed),
            s.received.load(Ordering::Relaxed),
            s.delivered.load(Ordering::Relaxed),
            s.dropped.load(Ordering::Relaxed)
        )
    }

    /// The loopback port to hand the game as `REVLINK_BRIDGE`.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Starts bridging with the room's other players, for the game's own
    /// ports. `peers` follows the room (players come and go); `out` carries
    /// tunnel payloads to send, to one player or (`None`) to all of them;
    /// `inbox` yields what the tunnel received.
    pub async fn start(
        peers: watch::Receiver<Peers>,
        addressing: Addressing,
        out: mpsc::Sender<(Option<ClientId>, Vec<u8>)>,
        inbox: mpsc::Receiver<(ClientId, Vec<u8>)>,
    ) -> std::io::Result<Bridge> {
        Bridge::start_with(peers, addressing, out, inbox, Some(&GAME_PORTS)).await
    }

    /// Like [`Bridge::start`] with a chosen set of allowed ports (`None`
    /// allows every port; for tests).
    pub async fn start_with(
        peers: watch::Receiver<Peers>,
        addressing: Addressing,
        out: mpsc::Sender<(Option<ClientId>, Vec<u8>)>,
        mut inbox: mpsc::Receiver<(ClientId, Vec<u8>)>,
        allowed: Option<&'static [u16]>,
    ) -> std::io::Result<Bridge> {
        let local = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?);
        let port = local.local_addr()?.port();
        // (player, destination port, remote socket, data): a game's answer to one player.
        let (reply_tx, mut reply_rx) = mpsc::channel::<(ClientId, u16, u16, Vec<u8>)>(256);
        // Ports of the game's own sockets that have sent through us.
        let known: Arc<Mutex<HashSet<u16>>> = Arc::new(Mutex::new(HashSet::new()));
        let stats = Arc::new(Stats::default());

        // Game -> peer: datagrams wrapped by the hook.
        let from_game = {
            let (local, out, known, stats) = (local.clone(), out.clone(), known.clone(), stats.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; MAX_DATAGRAM];
                loop {
                    let Ok((n, src)) = local.recv_from(&mut buf).await else {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        continue;
                    };
                    if n < 4 || &buf[..2] != b"TL" {
                        continue;
                    }
                    let dest = u16::from_be_bytes([buf[2], buf[3]]);
                    {
                        let mut known = known.lock().unwrap_or_else(|e| e.into_inner());
                        if known.len() >= MAX_KNOWN_SOCKETS {
                            known.clear();
                        }
                        known.insert(src.port());
                    }
                    if let Some(message) = encode(FORWARD, dest, src.port(), &buf[4..n]) {
                        stats.sent.fetch_add(1, Ordering::Relaxed);
                        // To every other player: the cabinet link is a broadcast.
                        let _ = out.send((None, message)).await;
                    }
                }
            })
        };

        // Peer -> game: forwards go to a local port, replies to a game socket.
        let from_peer = {
            let (local, stats) = (local.clone(), stats.clone());
            let mut peers = peers;
            tokio::spawn(async move {
                // (player, destination port, remote socket) -> the socket the game answers to.
                let mut flows: HashMap<(ClientId, u16, u16), Flow> = HashMap::new();
                let mut clock = 0u64;
                loop {
                    tokio::select! {
                        message = inbox.recv() => {
                            let Some((from, message)) = message else { break };
                            // Players who left: close their delivery sockets.
                            if peers.has_changed().unwrap_or(false) {
                                let current: Peers = peers.borrow_and_update().clone();
                                flows.retain(|(player, _, _), _| current.contains_key(player));
                            }
                            // Only players in the room, each from their seat's address.
                            let Some(slot) = peers.borrow().get(&from).copied() else {
                                stats.dropped.fetch_add(1, Ordering::Relaxed);
                                continue;
                            };
                            let Some((kind, dest, socket, payload)) = decode(&message) else { continue };
                            stats.received.fetch_add(1, Ordering::Relaxed);
                            clock += 1;
                            match kind {
                                FORWARD => {
                                    if allowed.is_some_and(|ports| !ports.contains(&dest)) {
                                        tracing::warn!("bridge: dropped a datagram for port {dest} (not a game port)");
                                        stats.dropped.fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    }
                                    let key = (from, dest, socket);
                                    if !flows.contains_key(&key) {
                                        if flows.len() >= MAX_FLOWS {
                                            // Make room by dropping the flow used least recently.
                                            if let Some(oldest) = flows.iter().min_by_key(|(_, f)| f.last_used).map(|(k, _)| *k) {
                                                flows.remove(&oldest);
                                            }
                                        }
                                        let Ok(s) = UdpSocket::bind((addressing.source(slot), 0)).await else {
                                            stats.dropped.fetch_add(1, Ordering::Relaxed);
                                            continue;
                                        };
                                        let s = Arc::new(s);
                                        let (reader_socket, tx) = (s.clone(), reply_tx.clone());
                                        let reader = tokio::spawn(async move {
                                            let mut buf = vec![0u8; MAX_DATAGRAM];
                                            loop {
                                                match reader_socket.recv(&mut buf).await {
                                                    Ok(n) => {
                                                        let _ = tx.send((from, dest, socket, buf[..n].to_vec())).await;
                                                    }
                                                    // Windows reports an earlier ICMP "port
                                                    // unreachable" as a reset on the next read;
                                                    // the socket itself is fine.
                                                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                                                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                                                    }
                                                    Err(_) => break,
                                                }
                                            }
                                        });
                                        flows.insert(key, Flow { socket: s, reader, last_used: clock });
                                    }
                                    let flow = flows.get_mut(&key).expect("the flow was just made");
                                    flow.last_used = clock;
                                    let target = SocketAddr::from((Ipv4Addr::LOCALHOST, dest));
                                    let counter = if flow.socket.send_to(&payload, target).await.is_ok() { &stats.delivered } else { &stats.dropped };
                                    counter.fetch_add(1, Ordering::Relaxed);
                                }
                                REPLY => {
                                    // Only to a socket of our own game that sent through us.
                                    let is_ours = known.lock().unwrap_or_else(|e| e.into_inner()).contains(&socket);
                                    if is_ours {
                                        let target = SocketAddr::from((Ipv4Addr::LOCALHOST, socket));
                                        let counter = if local.send_to(&payload, target).await.is_ok() { &stats.delivered } else { &stats.dropped };
                                        counter.fetch_add(1, Ordering::Relaxed);
                                    } else {
                                        tracing::warn!("bridge: dropped a reply for unknown game socket {socket}");
                                        stats.dropped.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                _ => {
                                    stats.dropped.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                        reply = reply_rx.recv() => {
                            let Some((to, dest, socket, data)) = reply else { break };
                            if let Some(message) = encode(REPLY, dest, socket, &data) {
                                stats.sent.fetch_add(1, Ordering::Relaxed);
                                let _ = out.send((Some(to), message)).await;
                            }
                        }
                    }
                }
            })
        };

        Ok(Bridge { port, stats, tasks: vec![from_game, from_peer] })
    }
}

/// `kind | dest port | socket port | payload`, deflated when that helps.
fn encode(kind: u8, dest: u16, socket: u16, payload: &[u8]) -> Option<Vec<u8>> {
    let mut deflater = DeflateEncoder::new(Vec::new(), Compression::fast());
    deflater.write_all(payload).ok()?;
    let packed = deflater.finish().ok()?;
    let (kind, body) = if packed.len() < payload.len() { (kind | COMPRESSED, packed.as_slice()) } else { (kind, payload) };
    let mut message = Vec::with_capacity(5 + body.len());
    message.push(kind);
    message.extend_from_slice(&dest.to_be_bytes());
    message.extend_from_slice(&socket.to_be_bytes());
    message.extend_from_slice(body);
    if message.len() > MAX_PAYLOAD {
        tracing::warn!("bridge datagram of {} bytes does not fit one tunnel packet; dropped", payload.len());
        return None;
    }
    Some(message)
}

fn decode(message: &[u8]) -> Option<(u8, u16, u16, Vec<u8>)> {
    let (&kind, rest) = message.split_first()?;
    if rest.len() < 4 {
        return None;
    }
    let dest = u16::from_be_bytes([rest[0], rest[1]]);
    let socket = u16::from_be_bytes([rest[2], rest[3]]);
    let body = &rest[4..];
    let payload = if kind & COMPRESSED != 0 {
        let mut out = Vec::new();
        DeflateDecoder::new(body).take(MAX_DATAGRAM as u64).read_to_end(&mut out).ok()?;
        out
    } else {
        body.to_vec()
    };
    Some((kind & !COMPRESSED, dest, socket, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn peers(list: &[(ClientId, u8)]) -> watch::Receiver<Peers> {
        let (tx, rx) = watch::channel(list.iter().copied().collect());
        // Keep the sender alive for the test's lifetime.
        std::mem::forget(tx);
        rx
    }

    /// Wires `n` bridges (players 1..=n, seat slot = id - 1) together with
    /// channels, as the tunnel would: `None` goes to everyone else.
    async fn room(n: u32, addressing: Addressing) -> Vec<Bridge> {
        let mut bridges = Vec::new();
        let mut inboxes = Vec::new();
        let (net_tx, mut net_rx) = mpsc::channel::<(ClientId, Option<ClientId>, Vec<u8>)>(256);
        for me in 1..=n {
            let others: Vec<(ClientId, u8)> = (1..=n).filter(|&p| p != me).map(|p| (p, (p - 1) as u8)).collect();
            let (out, mut out_rx) = mpsc::channel(64);
            let (in_tx, inbox) = mpsc::channel(64);
            bridges.push(Bridge::start_with(peers(&others), addressing, out, inbox, None).await.unwrap());
            inboxes.push(in_tx);
            let net = net_tx.clone();
            tokio::spawn(async move {
                while let Some((to, m)) = out_rx.recv().await {
                    let _ = net.send((me, to, m)).await;
                }
            });
        }
        tokio::spawn(async move {
            while let Some((from, to, m)) = net_rx.recv().await {
                for (i, inbox) in inboxes.iter().enumerate() {
                    let id = i as u32 + 1;
                    if id != from && to.is_none_or(|t| t == id) {
                        let _ = inbox.send((from, m.clone())).await;
                    }
                }
            }
        });
        bridges
    }

    async fn pair() -> (Bridge, Bridge) {
        let mut v = room(2, Addressing::Single).await;
        let b = v.pop().unwrap();
        (v.pop().unwrap(), b)
    }

    fn wrapped(port: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = b"TL".to_vec();
        v.extend_from_slice(&port.to_be_bytes());
        v.extend_from_slice(payload);
        v
    }

    async fn recv(socket: &UdpSocket) -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(3), socket.recv(&mut buf)).await.expect("timed out").unwrap();
        buf.truncate(n);
        buf
    }

    #[tokio::test]
    async fn request_and_reply_cross_the_bridge() {
        let (a, b) = pair().await;
        // On B's machine the game's server socket; on A's its client socket.
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let request: Vec<u8> = (0..1488u32).map(|i| if i < 40 { i as u8 } else { 0 }).collect();
        client
            .send_to(&wrapped(server.local_addr().unwrap().port(), &request), (Ipv4Addr::LOCALHOST, a.port()))
            .await
            .unwrap();
        // The server gets the whole 1488-byte datagram...
        let mut buf = vec![0u8; 4096];
        let (n, from) = tokio::time::timeout(Duration::from_secs(3), server.recv_from(&mut buf)).await.unwrap().unwrap();
        assert_eq!(&buf[..n], request.as_slice());
        // ...and its answer reaches the client socket.
        server.send_to(b"pong", from).await.unwrap();
        assert_eq!(recv(&client).await, b"pong");
        drop(b);
    }

    #[tokio::test]
    async fn both_directions_and_foreign_peers() {
        let (a, b) = pair().await;
        let on_a = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let on_b = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        // A sends to a port on B, B sends to a port on A.
        on_a.send_to(&wrapped(on_b.local_addr().unwrap().port(), b"to b"), (Ipv4Addr::LOCALHOST, a.port())).await.unwrap();
        on_b.send_to(&wrapped(on_a.local_addr().unwrap().port(), b"to a"), (Ipv4Addr::LOCALHOST, b.port())).await.unwrap();
        assert_eq!(recv(&on_b).await, b"to b");
        assert_eq!(recv(&on_a).await, b"to a");
        // Junk that is not wrapped is ignored.
        on_a.send_to(b"nonsense", (Ipv4Addr::LOCALHOST, a.port())).await.unwrap();
    }

    #[test]
    fn full_size_match_packets_fit_the_tunnel() {
        // A mostly-empty 1488-byte packet, as the match handshake sends.
        let mut packet = vec![0u8; 1488];
        packet[0] = 1;
        packet[12] = 0xb3;
        let message = encode(FORWARD, 12222, 40000, &packet).unwrap();
        assert!(message.len() < 200);
        assert_eq!(decode(&message).unwrap(), (FORWARD, 12222, 40000, packet));
    }

    #[test]
    fn rejects_truncated_messages() {
        assert!(decode(&[]).is_none());
        assert!(decode(&[0, 1, 2]).is_none());
    }

    /// A bridge fed directly with tunnel messages, as if from player 7.
    async fn lone(allowed: Option<&'static [u16]>) -> (Bridge, mpsc::Sender<(ClientId, Vec<u8>)>, mpsc::Receiver<(Option<ClientId>, Vec<u8>)>) {
        let (out, out_rx) = mpsc::channel(256);
        let (inject, inbox) = mpsc::channel(256);
        (Bridge::start_with(peers(&[(7, 1)]), Addressing::Single, out, inbox, allowed).await.unwrap(), inject, out_rx)
    }

    #[tokio::test]
    async fn three_players_each_appear_from_their_own_seat() {
        let bridges = room(3, Addressing::PerSeat).await;
        // A game socket per machine. All three machines share this PC, so a
        // broadcast to one port is delivered there by *both* other bridges;
        // on real machines each delivers to its own game.
        let sockets: Vec<UdpSocket> = futures_sockets(3).await;
        let ports: Vec<u16> = sockets.iter().map(|s| s.local_addr().unwrap().port()).collect();
        let mut buf = [0u8; 64];
        // Player 1 (slot 0) sends: it appears as 127.0.0.10, once per machine.
        sockets[0].send_to(&wrapped(ports[1], b"hello"), (Ipv4Addr::LOCALHOST, bridges[0].port())).await.unwrap();
        let mut senders = Vec::new();
        for _ in 0..2 {
            let (n, from) = tokio::time::timeout(Duration::from_secs(3), sockets[1].recv_from(&mut buf)).await.unwrap().unwrap();
            assert_eq!(&buf[..n], b"hello");
            assert_eq!(from.ip(), std::net::IpAddr::V4(Ipv4Addr::new(127, 0, 0, 10)));
            senders.push(from);
        }
        assert_ne!(senders[0], senders[1], "one delivery per machine");
        // Answers go back to player 1 only, through the machine that delivered.
        for from in &senders {
            sockets[1].send_to(b"answer", from).await.unwrap();
        }
        assert_eq!(recv(&sockets[0]).await, b"answer");
        assert_eq!(recv(&sockets[0]).await, b"answer");
        assert!(silent(&sockets[2]).await);
        // Player 3 (slot 2) appears as 127.0.0.12.
        sockets[2].send_to(&wrapped(ports[0], b"from three"), (Ipv4Addr::LOCALHOST, bridges[2].port())).await.unwrap();
        for _ in 0..2 {
            let (n, from) = tokio::time::timeout(Duration::from_secs(3), sockets[0].recv_from(&mut buf)).await.unwrap().unwrap();
            assert_eq!(&buf[..n], b"from three");
            assert_eq!(from.ip(), std::net::IpAddr::V4(Ipv4Addr::new(127, 0, 0, 12)));
        }
    }

    async fn futures_sockets(n: usize) -> Vec<UdpSocket> {
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
        }
        v
    }

    #[tokio::test]
    async fn players_not_in_the_room_are_ignored_and_leavers_stop_counting() {
        let (tx, rx) = watch::channel(Peers::from([(7, 1), (8, 2)]));
        let (out, _out_rx) = mpsc::channel(64);
        let (inject, inbox) = mpsc::channel(64);
        let _bridge = Bridge::start_with(rx, Addressing::PerSeat, out, inbox, None).await.unwrap();
        let game = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = game.local_addr().unwrap().port();
        inject.send((9, encode(FORWARD, port, 1, b"stranger").unwrap())).await.unwrap();
        assert!(silent(&game).await);
        inject.send((8, encode(FORWARD, port, 1, b"member").unwrap())).await.unwrap();
        assert_eq!(recv(&game).await, b"member");
        // Player 8 leaves the room: its datagrams no longer count.
        tx.send(Peers::from([(7, 1)])).unwrap();
        inject.send((8, encode(FORWARD, port, 1, b"gone").unwrap())).await.unwrap();
        assert!(silent(&game).await);
    }

    async fn silent(socket: &UdpSocket) -> bool {
        let mut buf = [0u8; 64];
        tokio::time::timeout(Duration::from_millis(300), socket.recv(&mut buf)).await.is_err()
    }

    #[tokio::test]
    async fn ports_outside_the_game_set_are_not_reachable() {
        let (_bridge, inject, _out) = lone(Some(&GAME_PORTS)).await;
        let victim = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = victim.local_addr().unwrap().port();
        inject.send((7, encode(FORWARD, port, 1000, b"probe").unwrap())).await.unwrap();
        assert!(silent(&victim).await);
    }

    #[tokio::test]
    async fn unsolicited_replies_are_dropped() {
        let (_bridge, inject, _out) = lone(None).await;
        let victim = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = victim.local_addr().unwrap().port();
        inject.send((7, encode(REPLY, 12222, port, b"unasked").unwrap())).await.unwrap();
        assert!(silent(&victim).await);
    }

    #[tokio::test]
    async fn a_live_flow_survives_many_others() {
        let (_bridge, inject, _out) = lone(None).await;
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = server.local_addr().unwrap().port();
        let mut sources = Vec::new();
        let mut buf = [0u8; 64];
        for i in 0..(MAX_FLOWS as u16 + 20) {
            // The flow in use keeps talking while others come and go.
            inject.send((7, encode(FORWARD, port, 1, b"one").unwrap())).await.unwrap();
            inject.send((7, encode(FORWARD, port, 100 + i, b"x").unwrap())).await.unwrap();
        }
        loop {
            let got = tokio::time::timeout(Duration::from_millis(300), server.recv_from(&mut buf)).await;
            let Ok(Ok((n, from))) = got else { break };
            if &buf[..n] == b"one" {
                sources.push(from);
            }
        }
        assert!(sources.len() > 50);
        assert!(sources.iter().all(|s| *s == sources[0]), "the partner's address changed mid-flow");
    }

    #[tokio::test]
    async fn dropping_the_bridge_frees_its_sockets() {
        let (bridge, inject, _out) = lone(None).await;
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        inject.send((7, encode(FORWARD, server.local_addr().unwrap().port(), 5, b"hi").unwrap())).await.unwrap();
        let mut buf = [0u8; 64];
        let (_, from) = tokio::time::timeout(Duration::from_secs(3), server.recv_from(&mut buf)).await.unwrap().unwrap();
        drop(bridge);
        // Give the aborted tasks a moment to unwind.
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if UdpSocket::bind(from).await.is_ok() {
                return;
            }
        }
        panic!("the flow socket is still open");
    }
}
