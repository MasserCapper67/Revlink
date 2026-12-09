//! Datagram tunnel between the members of a room.
//!
//! Each peer is reached directly when UDP hole punching succeeds and
//! through the lobby server's relay otherwise. The choice is made per peer
//! and revisited continuously, so a path that dies falls back to the relay
//! and a relay path is upgraded as soon as a punch gets through.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use revlink_proto::{BROADCAST, ClientId, MAX_PAYLOAD, Packet, RoomInfo};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const TICK: Duration = Duration::from_millis(250);
/// Re-register with the server this often to keep the NAT mapping open.
const REGISTER_KEEPALIVE: Duration = Duration::from_secs(10);
const REGISTER_RETRY: Duration = Duration::from_secs(1);
/// Punch cadence while a peer is still on the relay, after the initial burst.
const PUNCH_SLOW: Duration = Duration::from_secs(2);
/// For the first few seconds after learning an endpoint, punch every tick.
const PUNCH_BURST: Duration = Duration::from_secs(5);
const DIRECT_KEEPALIVE: Duration = Duration::from_secs(3);
/// A direct path with no traffic for this long is abandoned.
const DIRECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Received datagrams buffered for the application before dropping.
const INBOX: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Direct,
    Relay,
}

struct Peer {
    /// Public endpoint as observed by the server.
    endpoint: Option<SocketAddr>,
    endpoint_since: Instant,
    /// Address a punch or ack actually arrived from.
    direct: Option<SocketAddr>,
    last_heard: Instant,
    last_punch: Option<Instant>,
}

struct Inner {
    key: u64,
    peers: HashMap<ClientId, Peer>,
    registered: bool,
    last_register: Option<Instant>,
    force_relay: bool,
}

pub struct Tunnel {
    socket: Arc<UdpSocket>,
    inner: Arc<Mutex<Inner>>,
    server: SocketAddr,
    token: u64,
    my_id: ClientId,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

fn lock(inner: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(|e| e.into_inner())
}

impl Tunnel {
    /// Opens the UDP socket and starts registering with the server. The
    /// returned channel yields `(sender, payload)` for every datagram from
    /// a current room member.
    pub async fn open(
        server: SocketAddr,
        token: u64,
        my_id: ClientId,
    ) -> std::io::Result<(Tunnel, mpsc::Receiver<(ClientId, Vec<u8>)>)> {
        let bind: SocketAddr = if server.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
        let socket = Arc::new(UdpSocket::bind(bind).await?);
        let inner = Arc::new(Mutex::new(Inner {
            key: 0,
            peers: HashMap::new(),
            registered: false,
            last_register: None,
            force_relay: false,
        }));
        let (inbox, inbox_rx) = mpsc::channel(INBOX);
        let tasks = [
            tokio::spawn(receive_loop(socket.clone(), inner.clone(), server, my_id, inbox)),
            tokio::spawn(maintain_loop(socket.clone(), inner.clone(), server, token, my_id)),
        ];
        Ok((Tunnel { socket, inner, server, token, my_id, tasks }, inbox_rx))
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Whether the server has acknowledged this socket's endpoint.
    pub fn registered(&self) -> bool {
        lock(&self.inner).registered
    }

    /// Adopts the membership of `room`. Call on every room update.
    pub fn set_room(&self, room: &RoomInfo) {
        let now = Instant::now();
        let mut inner = lock(&self.inner);
        if inner.key != room.key {
            inner.peers.clear();
            inner.key = room.key;
        }
        inner.peers.retain(|id, _| room.members.iter().any(|m| m.client_id == *id));
        for m in room.members.iter().filter(|m| m.client_id != self.my_id) {
            let peer = inner.peers.entry(m.client_id).or_insert(Peer {
                endpoint: None,
                endpoint_since: now,
                direct: None,
                last_heard: now,
                last_punch: None,
            });
            if peer.endpoint != m.endpoint {
                peer.endpoint = m.endpoint;
                peer.endpoint_since = now;
                peer.last_punch = None;
            }
        }
    }

    pub fn clear_room(&self) {
        let mut inner = lock(&self.inner);
        inner.peers.clear();
        inner.key = 0;
    }

    /// Sends everything through the server even when a direct path exists.
    pub fn set_force_relay(&self, force: bool) {
        lock(&self.inner).force_relay = force;
    }

    pub fn path(&self, peer: ClientId) -> Option<Path> {
        let inner = lock(&self.inner);
        let p = inner.peers.get(&peer)?;
        Some(if p.direct.is_some() && !inner.force_relay { Path::Direct } else { Path::Relay })
    }

    /// Sends `payload` to one member, or to every other member when `dst`
    /// is `None`. Like UDP, delivery is not guaranteed.
    pub async fn send(&self, dst: Option<ClientId>, payload: &[u8]) -> std::io::Result<()> {
        if payload.len() > MAX_PAYLOAD {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "payload too large"));
        }
        // Decide the route for every target under the lock, send after.
        let (key, direct, relayed, everyone_relayed) = {
            let inner = lock(&self.inner);
            let mut direct = Vec::new();
            let mut relayed = Vec::new();
            for (&id, peer) in inner.peers.iter().filter(|(id, _)| dst.is_none_or(|d| d == **id)) {
                match peer.direct.filter(|_| !inner.force_relay) {
                    Some(addr) => direct.push(addr),
                    None => relayed.push(id),
                }
            }
            let everyone = dst.is_none() && direct.is_empty() && !relayed.is_empty();
            (inner.key, direct, relayed, everyone)
        };
        if !direct.is_empty() {
            let packet = Packet::Direct { key, src: self.my_id, payload }.encode();
            for addr in direct {
                self.socket.send_to(&packet, addr).await?;
            }
        }
        if everyone_relayed {
            let packet = Packet::Relay { token: self.token, dst: BROADCAST, payload }.encode();
            self.socket.send_to(&packet, self.server).await?;
        } else {
            for id in relayed {
                let packet = Packet::Relay { token: self.token, dst: id, payload }.encode();
                self.socket.send_to(&packet, self.server).await?;
            }
        }
        Ok(())
    }
}

async fn receive_loop(
    socket: Arc<UdpSocket>,
    inner: Arc<Mutex<Inner>>,
    server: SocketAddr,
    my_id: ClientId,
    inbox: mpsc::Sender<(ClientId, Vec<u8>)>,
) {
    let mut buf = vec![0u8; 2048];
    loop {
        let Ok((len, from)) = socket.recv_from(&mut buf).await else {
            // Typically an ICMP "port unreachable" echo; keep listening.
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        let Ok(packet) = Packet::decode(&buf[..len]) else { continue };
        let mut reply = None;
        let mut deliver = None;
        {
            let mut inner = lock(&inner);
            let key = inner.key;
            // A peer packet is trusted only with the current room key and
            // a sender id that is a member of the room.
            let heard = |inner: &mut Inner, k: u64, src: ClientId| -> bool {
                if k != key || key == 0 {
                    return false;
                }
                let Some(peer) = inner.peers.get_mut(&src) else { return false };
                peer.direct = Some(from);
                peer.last_heard = Instant::now();
                true
            };
            match packet {
                Packet::Registered if from == server => inner.registered = true,
                Packet::Relayed { src, payload } if from == server => {
                    if inner.peers.contains_key(&src) {
                        deliver = Some((src, payload.to_vec()));
                    }
                }
                Packet::Punch { key: k, src } => {
                    if heard(&mut inner, k, src) {
                        reply = Some(Packet::PunchAck { key, src: my_id }.encode());
                    }
                }
                Packet::PunchAck { key: k, src } => {
                    heard(&mut inner, k, src);
                }
                Packet::Direct { key: k, src, payload } => {
                    if heard(&mut inner, k, src) {
                        deliver = Some((src, payload.to_vec()));
                    }
                }
                _ => {}
            }
        }
        if let Some(reply) = reply {
            let _ = socket.send_to(&reply, from).await;
        }
        if let Some(item) = deliver {
            match inbox.try_send(item) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                Err(mpsc::error::TrySendError::Closed(_)) => return,
            }
        }
    }
}

async fn maintain_loop(
    socket: Arc<UdpSocket>,
    inner: Arc<Mutex<Inner>>,
    server: SocketAddr,
    token: u64,
    my_id: ClientId,
) {
    let mut tick = tokio::time::interval(TICK);
    loop {
        tick.tick().await;
        let now = Instant::now();
        let mut register = false;
        let mut punches = Vec::new();
        let key;
        {
            let mut inner = lock(&inner);
            key = inner.key;
            let every = if inner.registered { REGISTER_KEEPALIVE } else { REGISTER_RETRY };
            if inner.last_register.is_none_or(|t| now - t >= every) {
                inner.last_register = Some(now);
                register = true;
            }
            for peer in inner.peers.values_mut() {
                if peer.direct.is_some() && now - peer.last_heard > DIRECT_TIMEOUT {
                    peer.direct = None;
                    peer.endpoint_since = now;
                }
                let (target, every) = match (peer.direct, peer.endpoint) {
                    (Some(addr), _) => (addr, DIRECT_KEEPALIVE),
                    (None, Some(addr)) if now - peer.endpoint_since < PUNCH_BURST => (addr, TICK),
                    (None, Some(addr)) => (addr, PUNCH_SLOW),
                    (None, None) => continue,
                };
                if peer.last_punch.is_none_or(|t| now - t >= every) {
                    peer.last_punch = Some(now);
                    punches.push(target);
                }
            }
        }
        if register {
            let _ = socket.send_to(&Packet::Register { token }.encode(), server).await;
        }
        if !punches.is_empty() && key != 0 {
            let packet = Packet::Punch { key, src: my_id }.encode();
            for addr in punches {
                let _ = socket.send_to(&packet, addr).await;
            }
        }
    }
}
