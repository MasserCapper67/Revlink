//! Study aid: listeners that only log. With `REVLINK_PROBE_MATCH` set,
//! the ports the game's server info advertises for matching are given a
//! TCP and a UDP socket that record what the game sends (hex, never a
//! reply), so the matching protocol can be observed before it is written.

use crate::Log;
use std::io::Read;
use std::net::{TcpListener, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Ports the reference servers use for matching, tag matching, events and
/// screenshots (10002 match TCP, 10003/10004 match UDP, 10005-10007 tag
/// match, 10008 event, 10009 screenshot). 10003 is the echo already.
pub const PROBE_PORTS: [u16; 7] = [10002, 10004, 10005, 10006, 10007, 10008, 10009];

pub fn enabled() -> bool {
    std::env::var_os("REVLINK_PROBE_MATCH").is_some()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().take(96).map(|b| format!("{b:02x}")).collect()
}

/// Starts the listeners; returns `(game port, real port)` pairs and the
/// worker threads.
pub fn start(log: &Log, stop: &Arc<AtomicBool>) -> std::io::Result<(Vec<(u16, u16)>, Vec<JoinHandle<()>>)> {
    let mut map = Vec::new();
    let mut workers = Vec::new();
    for game_port in PROBE_PORTS {
        let tcp = TcpListener::bind("127.0.0.1:0")?;
        let real = tcp.local_addr()?.port();
        tcp.set_nonblocking(true)?;
        map.push((game_port, real));
        let (tcp_log, tcp_stop) = (log.clone(), stop.clone());
        workers.push(std::thread::Builder::new().name(format!("probe-tcp-{game_port}")).spawn(move || {
            let mut sessions: Vec<(std::net::TcpStream, std::net::SocketAddr)> = Vec::new();
            while !tcp_stop.load(Ordering::Relaxed) {
                if let Ok((stream, from)) = tcp.accept() {
                    tcp_log.line(&format!("probe tcp {game_port}: connection from {from}"));
                    let _ = stream.set_nonblocking(true);
                    sessions.push((stream, from));
                }
                sessions.retain_mut(|(stream, from)| {
                    let mut chunk = [0u8; 4096];
                    match stream.read(&mut chunk) {
                        Ok(0) => {
                            tcp_log.line(&format!("probe tcp {game_port}: {from} closed"));
                            false
                        }
                        Ok(n) => {
                            tcp_log.line(&format!("probe tcp {game_port}: {n} bytes from {from}: {}", hex(&chunk[..n])));
                            true
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => true,
                        Err(_) => false,
                    }
                });
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        })?);
        // The same number as a UDP socket, when it is free.
        if let Ok(udp) = UdpSocket::bind(("127.0.0.1", real)) {
            udp.set_read_timeout(Some(std::time::Duration::from_millis(200)))?;
            let (udp_log, udp_stop) = (log.clone(), stop.clone());
            workers.push(std::thread::Builder::new().name(format!("probe-udp-{game_port}")).spawn(move || {
                let mut chunk = [0u8; 2048];
                while !udp_stop.load(Ordering::Relaxed) {
                    if let Ok((n, from)) = udp.recv_from(&mut chunk) {
                        udp_log.line(&format!("probe udp {game_port}: {n} bytes from {from}: {}", hex(&chunk[..n])));
                    }
                }
            })?);
        }
    }
    Ok((map, workers))
}
