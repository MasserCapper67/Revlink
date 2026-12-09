//! Carries F-Zero AX's cabinet link between players on different PCs.
//!
//! Dolphin sends its cabinet's 1440 byte block, in a datagram of 1448 bytes
//! (`FZLK`, unit, link count, u16 size, block), to every other cabinet about
//! once per frame. Online, the game is told that cabinet `n` lives at a
//! loopback address of this PC where this proxy listens, one address per
//! other cabinet. A datagram sent to such an address goes through the room
//! tunnel to that player's proxy, which hands it to their Dolphin from the
//! address and port their Dolphin takes for the sender.
//!
//! A tunnel payload is at most [`MAX_PAYLOAD`] bytes, so a datagram is
//! deflated and, when it still does not fit, split in parts. Only datagrams
//! that look like link blocks of the right cabinet are passed on, in both
//! directions, so a peer can neither write into another cabinet's slot nor
//! reach other services on this machine.

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use revlink_proto::{ClientId, MAX_PAYLOAD};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

/// `FZLK`, as the first four bytes of a link datagram.
const MAGIC: [u8; 4] = *b"FZLK";
const HEADER: usize = 8;
/// The largest block the game's link takes (0x1000, see the Dolphin patch).
const MAX_BLOCK: usize = 0x1000;
const PART_HEADER: usize = 4;
const COMPRESSED: u8 = 1;

/// The other players in the room: client id -> slot (the cabinet number).
pub type Peers = std::collections::BTreeMap<ClientId, u8>;

/// Where the proxy listens and where it delivers.
#[derive(Debug, Clone)]
pub struct LinkConfig {
    /// This player's slot, the number of their cabinet (0 based).
    pub my_slot: u8,
    /// For each slot, the address the game sends that cabinet's datagrams to.
    /// The entry of `my_slot` is not used.
    pub proxy_addrs: Vec<Ipv4Addr>,
    /// UDP port of the link (58505).
    pub port: u16,
    /// Where the game of this player listens for the others' blocks.
    pub deliver_to: SocketAddr,
    /// Extra one-way delay on what arrives, to try the game with the latency
    /// of a longer path (`REVLINK_LINK_DELAY_MS`).
    pub delay: Duration,
}

#[derive(Default)]
struct Stats {
    /// Datagrams from the game, sent into the tunnel.
    sent: AtomicU64,
    /// Tunnel messages sent (a datagram may take two).
    messages: AtomicU64,
    /// Bytes of the datagrams, and what they took in the tunnel.
    raw_bytes: AtomicU64,
    wire_bytes: AtomicU64,
    /// Datagrams of the other players handed to the game.
    delivered: AtomicU64,
    /// Refused: not a link block, wrong cabinet, unknown peer, bad message.
    dropped: AtomicU64,
}

pub struct LinkProxy {
    stats: Arc<Stats>,
    sockets: HashMap<u8, Arc<UdpSocket>>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for LinkProxy {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

/// Whether `datagram` is a link block sent by cabinet `unit`.
pub fn valid_block(datagram: &[u8], unit: u8) -> bool {
    if datagram.len() <= HEADER || datagram[..4] != MAGIC || datagram[4] != unit {
        return false;
    }
    let size = usize::from(u16::from_le_bytes([datagram[6], datagram[7]]));
    size > 0 && size <= MAX_BLOCK && HEADER + size == datagram.len()
}

/// A datagram as tunnel payloads: `[flags, sequence, part, parts]` and a
/// piece of the (deflated, when that is smaller) datagram each.
pub fn encode(datagram: &[u8], sequence: u8) -> Vec<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    let deflated = encoder.write_all(datagram).and_then(|()| encoder.finish()).ok().filter(|d| d.len() < datagram.len());
    let (flags, data) = match &deflated {
        Some(d) => (COMPRESSED, d.as_slice()),
        None => (0, datagram),
    };
    let chunks: Vec<&[u8]> = data.chunks(MAX_PAYLOAD - PART_HEADER).collect();
    let parts = chunks.len() as u8;
    chunks
        .iter()
        .enumerate()
        .map(|(part, chunk)| {
            let mut payload = vec![flags, sequence, part as u8, parts];
            payload.extend_from_slice(chunk);
            payload
        })
        .collect()
}

/// Puts a datagram back together from its parts, one sender at a time.
#[derive(Default)]
pub struct Reassembly {
    sequence: Option<u8>,
    flags: u8,
    parts: Vec<Option<Vec<u8>>>,
}

impl Reassembly {
    /// Takes one tunnel payload; returns the datagram once it is complete.
    pub fn push(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        let [flags, sequence, part, parts] = payload.get(..PART_HEADER)?.try_into().ok()?;
        let (part, parts) = (usize::from(part), usize::from(parts));
        if parts == 0 || parts > 4 || part >= parts {
            return None;
        }
        // Only the newest datagram counts; a half-received older one is lost.
        if self.sequence != Some(sequence) || self.parts.len() != parts || self.flags != flags {
            self.sequence = Some(sequence);
            self.flags = flags;
            self.parts = vec![None; parts];
        }
        self.parts[part] = Some(payload[PART_HEADER..].to_vec());
        if self.parts.iter().any(Option::is_none) {
            return None;
        }
        let data: Vec<u8> = self.parts.drain(..).flatten().flatten().collect();
        self.sequence = None;
        if flags & COMPRESSED == 0 {
            return Some(data);
        }
        let mut out = Vec::new();
        DeflateDecoder::new(data.as_slice()).take((HEADER + MAX_BLOCK + 1) as u64).read_to_end(&mut out).ok()?;
        Some(out)
    }
}

impl LinkProxy {
    /// One line of counts for the logs.
    pub fn stats(&self) -> String {
        let s = &self.stats;
        let (raw, wire) = (s.raw_bytes.load(Ordering::Relaxed), s.wire_bytes.load(Ordering::Relaxed));
        format!(
            "to peers {} datagrams in {} messages ({} bytes, {} on the wire), delivered {}, refused {}",
            s.sent.load(Ordering::Relaxed),
            s.messages.load(Ordering::Relaxed),
            raw,
            wire,
            s.delivered.load(Ordering::Relaxed),
            s.dropped.load(Ordering::Relaxed)
        )
    }

    /// Where the game's datagrams for the cabinet in `slot` are taken.
    pub fn local_addr(&self, slot: u8) -> Option<SocketAddr> {
        self.sockets.get(&slot)?.local_addr().ok()
    }

    /// Starts listening for every other cabinet. `peers` follows the room;
    /// `out` carries tunnel payloads to one player; `inbox` yields what the
    /// tunnel received.
    pub async fn start(
        config: LinkConfig,
        peers: watch::Receiver<Peers>,
        out: mpsc::Sender<(Option<ClientId>, Vec<u8>)>,
        mut inbox: mpsc::Receiver<(ClientId, Vec<u8>)>,
    ) -> std::io::Result<LinkProxy> {
        let stats = Arc::new(Stats::default());
        let mut sockets = HashMap::new();
        for (slot, addr) in config.proxy_addrs.iter().enumerate() {
            let slot = slot as u8;
            if slot == config.my_slot {
                continue;
            }
            let socket = UdpSocket::bind(SocketAddr::from((*addr, config.port))).await.map_err(|e| std::io::Error::new(e.kind(), format!("cannot listen on {addr}:{}: {e}", config.port)))?;
            sockets.insert(slot, Arc::new(socket));
        }
        let mut tasks = Vec::new();
        // From the game to the peers.
        for (&slot, socket) in &sockets {
            let (socket, peers, out, stats) = (socket.clone(), peers.clone(), out.clone(), stats.clone());
            let my_slot = config.my_slot;
            tasks.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let mut sequence = 0u8;
                loop {
                    let n = match socket.recv_from(&mut buf).await {
                        Ok((n, _)) => n,
                        // Windows reports an earlier send to a game that was not
                        // listening yet (ICMP port unreachable) on the next read.
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                        Err(_) => return,
                    };
                    let datagram = &buf[..n];
                    let client = peers.borrow().iter().find(|(_, s)| **s == slot).map(|(c, _)| *c);
                    let (Some(client), true) = (client, valid_block(datagram, my_slot)) else {
                        stats.dropped.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    sequence = sequence.wrapping_add(1);
                    stats.sent.fetch_add(1, Ordering::Relaxed);
                    stats.raw_bytes.fetch_add(n as u64, Ordering::Relaxed);
                    for payload in encode(datagram, sequence) {
                        stats.messages.fetch_add(1, Ordering::Relaxed);
                        stats.wire_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
                        // A full queue drops the message: the next block replaces it.
                        let _ = out.try_send((Some(client), payload));
                    }
                }
            }));
        }
        // From the peers to the game.
        let delivery = sockets.clone();
        let stats_in = stats.clone();
        tasks.push(tokio::spawn(async move {
            let mut assembling: HashMap<ClientId, Reassembly> = HashMap::new();
            // Delayed deliveries end with this task, so the ports are freed with the proxy.
            let mut delayed = tokio::task::JoinSet::new();
            while let Some((client, payload)) = inbox.recv().await {
                let slot = peers.borrow().get(&client).copied();
                let Some(slot) = slot.filter(|s| delivery.contains_key(s)) else {
                    stats_in.dropped.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                let Some(datagram) = assembling.entry(client).or_default().push(&payload) else { continue };
                if !valid_block(&datagram, slot) {
                    stats_in.dropped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                // Sent from the address the game takes for that cabinet.
                let socket = delivery[&slot].clone();
                let (to, delay, stats) = (config.deliver_to, config.delay, stats_in.clone());
                if delay.is_zero() {
                    if socket.send_to(&datagram, to).await.is_ok() {
                        stats.delivered.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    delayed.spawn(async move {
                        tokio::time::sleep(delay).await;
                        if socket.send_to(&datagram, to).await.is_ok() {
                            stats.delivered.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            }
        }));
        Ok(LinkProxy { stats, sockets, tasks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link datagram from cabinet `unit` with block bytes from `fill`.
    fn datagram(unit: u8, fill: impl Fn(usize) -> u8) -> Vec<u8> {
        let mut d = b"FZLK".to_vec();
        d.extend_from_slice(&[unit, 2]);
        d.extend_from_slice(&1440u16.to_le_bytes());
        d.extend((0..1440).map(fill));
        d
    }

    #[test]
    fn a_block_of_a_cabinet_is_told_from_anything_else() {
        let good = datagram(1, |_| 0);
        assert_eq!(good.len(), 1448);
        assert!(valid_block(&good, 1));
        assert!(!valid_block(&good, 0), "another cabinet's number");
        assert!(!valid_block(&good[..1447], 1), "short");
        let mut bad = good.clone();
        bad[0] = b'X';
        assert!(!valid_block(&bad, 1), "magic");
        let mut bad = good.clone();
        bad[6] = 0x10;
        assert!(!valid_block(&bad, 1), "size field");
        assert!(!valid_block(&[], 1));
    }

    #[test]
    fn a_sparse_block_fits_one_message_and_comes_back_whole() {
        let d = datagram(0, |i| if i % 64 == 0 { 7 } else { 0 });
        let parts = encode(&d, 5);
        assert_eq!(parts.len(), 1);
        assert!(parts[0].len() < 300, "{}", parts[0].len());
        assert_eq!(Reassembly::default().push(&parts[0]), Some(d));
    }

    #[test]
    fn a_block_that_does_not_compress_is_split_and_put_back_together() {
        // A cheap pseudo random fill.
        let d = datagram(2, |i| (i as u32).wrapping_mul(2654435761).rotate_left(13) as u8 ^ (i >> 3) as u8);
        let parts = encode(&d, 9);
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| p.len() <= MAX_PAYLOAD));
        let mut r = Reassembly::default();
        assert_eq!(r.push(&parts[1]), None);
        assert_eq!(r.push(&parts[0]), Some(d));
    }

    #[test]
    fn an_older_half_block_is_dropped_for_a_newer_one() {
        // Does not compress, so it takes two parts.
        let a = datagram(0, |i| (i as u32).wrapping_mul(2654435761).rotate_left(13) as u8 ^ (i >> 3) as u8);
        let b = datagram(0, |i| (i * 17 + 3) as u8);
        let (pa, pb) = (encode(&a, 1), encode(&b, 2));
        let mut r = Reassembly::default();
        assert_eq!(pa.len(), 2);
        assert_eq!(r.push(&pa[0]), None);
        let mut got = None;
        for p in &pb {
            got = r.push(p);
        }
        assert_eq!(got, Some(b));
        // Rubbish never completes.
        assert_eq!(Reassembly::default().push(&[1, 2]), None);
        assert_eq!(Reassembly::default().push(&[0, 0, 5, 2, 9]), None);
        assert_eq!(Reassembly::default().push(&[1, 0, 0, 1, 0xFF, 0xFF]), None);
    }

    /// Two proxies joined by in-memory channels, each with a socket standing
    /// in for its player's Dolphin.
    async fn pair() -> (LinkProxy, LinkProxy, UdpSocket, UdpSocket, JoinHandle<()>) {
        let dolphin_a = UdpSocket::bind("127.0.0.11:0").await.unwrap();
        let dolphin_b = UdpSocket::bind("127.0.0.12:0").await.unwrap();
        let cfg = |my_slot: u8, deliver_to: SocketAddr| LinkConfig {
            my_slot,
            proxy_addrs: vec![Ipv4Addr::new(127, 0, 0, 31), Ipv4Addr::new(127, 0, 0, 32)],
            port: 0,
            deliver_to,
            delay: Duration::ZERO,
        };
        let (a_out, mut a_rx) = mpsc::channel(64);
        let (b_out, mut b_rx) = mpsc::channel(64);
        let (a_in_tx, a_in) = mpsc::channel(64);
        let (b_in_tx, b_in) = mpsc::channel(64);
        // Client 1 is player A (slot 0), client 2 is player B (slot 1).
        let (_, a_peers) = watch::channel(Peers::from([(2, 1)]));
        let (_, b_peers) = watch::channel(Peers::from([(1, 0)]));
        // Keep the senders alive for the test's length.
        let pump = tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some((_, p)) = a_rx.recv() => { let _ = b_in_tx.send((1, p)).await; }
                    Some((_, p)) = b_rx.recv() => { let _ = a_in_tx.send((2, p)).await; }
                    else => return,
                }
            }
        });
        let a = LinkProxy::start(cfg(0, dolphin_a.local_addr().unwrap()), a_peers, a_out, a_in).await.unwrap();
        let b = LinkProxy::start(cfg(1, dolphin_b.local_addr().unwrap()), b_peers, b_out, b_in).await.unwrap();
        (a, b, dolphin_a, dolphin_b, pump)
    }

    #[tokio::test]
    async fn a_block_goes_from_one_dolphin_to_the_other_and_nothing_else_does() {
        let (a, b, dolphin_a, dolphin_b, pump) = pair().await;
        // Dolphin A (cabinet 0) sends to where it takes cabinet 1 to be.
        let block = datagram(0, |i| (i % 5) as u8);
        dolphin_a.send_to(&block, a.local_addr(1).unwrap()).await.unwrap();
        let mut buf = vec![0u8; 2048];
        let (n, from) = tokio::time::timeout(Duration::from_secs(3), dolphin_b.recv_from(&mut buf)).await.unwrap().unwrap();
        assert_eq!(&buf[..n], block.as_slice());
        // It arrives from the address B's game takes for cabinet 0.
        assert_eq!(from.ip(), std::net::IpAddr::from([127, 0, 0, 31]));
        // And the other way round.
        let back = datagram(1, |_| 3);
        dolphin_b.send_to(&back, b.local_addr(0).unwrap()).await.unwrap();
        let (n, _) = tokio::time::timeout(Duration::from_secs(3), dolphin_a.recv_from(&mut buf)).await.unwrap().unwrap();
        assert_eq!(&buf[..n], back.as_slice());
        // A block that claims to be cabinet 1's, from cabinet 0's Dolphin, is refused.
        dolphin_a.send_to(&datagram(1, |_| 9), a.local_addr(1).unwrap()).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(300), dolphin_b.recv_from(&mut buf)).await.is_err());
        assert!(a.stats().contains("refused 1"), "{}", a.stats());
        pump.abort();
    }
}
