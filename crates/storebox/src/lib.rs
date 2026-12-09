//! The store link of Initial D Zero.
//!
//! In a shop the game starts a helper (`ServerBoxD8_Nu_x64.exe`) that links
//! the cabinets with the shop's server. The game and the helper talk over
//! UDP: about once a second the game sends a 1282-byte `IDBU` datagram to
//! port 51457 (first as a broadcast, then to the helper directly), and the
//! helper answers each with a 1278-byte `IDSU` datagram to the sender.
//! The game judges its "main server machine link" by those answers.
//!
//! The field positions below were read from captured traffic between the
//! game and the original helper (see `REVLINK_CAPTURE_LOG` in the
//! hook); fields not listed were zero in every capture.
//!
//! This stand-in only answers the heartbeat. It has no window, which also
//! avoids the original's fullscreen status screen.

use std::collections::HashSet;
use std::net::{SocketAddr, UdpSocket};

/// Port the game sends its heartbeat to.
pub const PORT: u16 = 51457;

/// Port of the helper's TCP side.
pub const TCP_PORT: u16 = 51783;

/// Accepts the game's TCP connections, logging the first bytes of each.
pub fn serve_tcp(listener: &std::net::TcpListener, log: impl Fn(&str) + Send + Sync + Clone + 'static) {
    use std::io::Read;
    for stream in listener.incoming().flatten() {
        let log = log.clone();
        std::thread::spawn(move || {
            let mut stream = stream;
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = [0u8; 512];
            match stream.read(&mut buf) {
                Ok(n) if n > 0 => {
                    let hex: String = buf[..n].iter().map(|b| format!("{b:02x}")).collect();
                    log(&format!("tcp {n} bytes: {hex}"));
                }
                _ => log("tcp connection with no data"),
            }
        });
    }
}

pub const REQUEST_LEN: usize = 1282;
pub const REPLY_LEN: usize = 1278;

const REQUEST_MAGIC: &[u8; 4] = b"IDBU";
const REPLY_MAGIC: &[u8; 4] = b"IDSU";

const COUNTER: usize = 0x04;
const TIME: usize = 0x0C;
const BOARD: usize = 0x14;
const BOARD_LEN: usize = 0x10;
const STATE: usize = 0x24;
const MACHINE: usize = 0x2C;
const VERSION: usize = 0x3E;

/// Answers one game datagram. `first` is true for the first datagram from
/// this sender, which gets the longer "introduction" answer that echoes the
/// game's machine and version fields; later ones get the plain status.
pub fn reply(request: &[u8], first: bool) -> Option<Vec<u8>> {
    if request.len() < VERSION + 3 || &request[..4] != REQUEST_MAGIC {
        return None;
    }
    let mut out = vec![0u8; REPLY_LEN];
    out[..4].copy_from_slice(REPLY_MAGIC);
    // The original numbers its first answer one above the request, and
    // later ones equal to the request's number.
    let counter = u32::from_le_bytes(request[COUNTER..COUNTER + 4].try_into().ok()?);
    let counter = if first { counter.wrapping_add(1) } else { counter };
    out[COUNTER..COUNTER + 4].copy_from_slice(&counter.to_le_bytes());
    out[TIME..TIME + 4].copy_from_slice(&request[TIME..TIME + 4]);
    out[BOARD..BOARD + BOARD_LEN].copy_from_slice(&request[BOARD..BOARD + BOARD_LEN]);
    out[STATE] = 1;
    out[0x30..0x33].copy_from_slice(&[0xFF, 0x20, 0x09]);
    out[0x36] = 1;
    if first {
        out[0x28] = 1;
        out[0x2B] = 0x7F;
        out[MACHINE..MACHINE + 4].copy_from_slice(&request[MACHINE..MACHINE + 4]);
        out[VERSION..VERSION + 3].copy_from_slice(&request[VERSION..VERSION + 3]);
    }
    Some(out)
}

/// Answers heartbeats on `socket` until `stop` returns true (checked about
/// every 250 ms).
pub fn serve(socket: &UdpSocket, mut stop: impl FnMut() -> bool, mut log: impl FnMut(&str)) {
    let _ = socket.set_read_timeout(Some(std::time::Duration::from_millis(250)));
    let mut seen: HashSet<SocketAddr> = HashSet::new();
    let mut buf = [0u8; 2048];
    while !stop() {
        let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
        let first = !seen.contains(&from);
        match reply(&buf[..n], first) {
            Some(answer) => {
                seen.insert(from);
                if first {
                    log(&format!("store link: first heartbeat from {from}"));
                }
                let _ = socket.send_to(&answer, from);
            }
            None => log(&format!("store link: ignoring {n} bytes from {from}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(counter: u32) -> Vec<u8> {
        let mut r = vec![0u8; REQUEST_LEN];
        r[..4].copy_from_slice(REQUEST_MAGIC);
        r[COUNTER..COUNTER + 4].copy_from_slice(&counter.to_le_bytes());
        r[TIME..TIME + 4].copy_from_slice(&0x6AF6_0DE1u32.to_le_bytes());
        r[BOARD..BOARD + 15].copy_from_slice(b"AAVE01A99999999");
        r[STATE] = 3;
        r[MACHINE..MACHINE + 4].copy_from_slice(&[0xF8, 0xC8, 0x23, 0x01]);
        r[VERSION..VERSION + 3].copy_from_slice(b"110");
        r
    }

    #[test]
    fn introduction_echoes_the_game_fields() {
        let a = reply(&request(15), true).unwrap();
        assert_eq!(a.len(), REPLY_LEN);
        assert_eq!(&a[..4], b"IDSU");
        assert_eq!(u32::from_le_bytes(a[4..8].try_into().unwrap()), 16);
        assert_eq!(&a[BOARD..BOARD + 15], b"AAVE01A99999999");
        assert_eq!(&a[MACHINE..MACHINE + 4], [0xF8, 0xC8, 0x23, 0x01]);
        assert_eq!(&a[VERSION..VERSION + 3], b"110");
        assert_eq!(a[0x28], 1);
    }

    #[test]
    fn later_answers_are_the_plain_status() {
        let a = reply(&request(17), false).unwrap();
        assert_eq!(u32::from_le_bytes(a[4..8].try_into().unwrap()), 17);
        assert_eq!(a[STATE], 1);
        assert_eq!(a[0x28], 0);
        assert_eq!(&a[0x30..0x33], [0xFF, 0x20, 0x09]);
        assert_eq!(&a[MACHINE..MACHINE + 4], [0; 4]);
    }

    #[test]
    fn other_datagrams_are_ignored() {
        assert!(reply(b"IDXU", true).is_none());
        assert!(reply(&[0u8; 8], false).is_none());
        let mut r = request(1);
        r.truncate(10);
        assert!(reply(&r, false).is_none());
    }

    #[test]
    fn answers_over_udp() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut n = 0;
            serve(&server, || {
                n += 1;
                n > 24
            }, |_| {});
        });
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        client.send_to(&request(15), addr).unwrap();
        let mut buf = [0u8; 2048];
        let (n, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(n, REPLY_LEN);
        assert_eq!(buf[0x28], 1);
        client.send_to(&request(17), addr).unwrap();
        let (n, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(n, REPLY_LEN);
        assert_eq!(buf[0x28], 0);
        handle.join().unwrap();
    }
}
