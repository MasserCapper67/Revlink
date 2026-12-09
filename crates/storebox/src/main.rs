//! `rl-storebox.exe`: runs in place of the shop's store server helper.
//! No window, no console; it answers the game's store-link heartbeat.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write;
use std::net::UdpSocket;
use std::path::PathBuf;

fn append(path: &Option<PathBuf>, text: &str) {
    if let Some(path) = path
        && let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(file, "[{}] rl-storebox: {text}", std::process::id());
    }
}

fn main() {
    let port = std::env::var("REVLINK_STOREBOX_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(storebox::PORT);
    let log_path: Option<PathBuf> = std::env::var_os("REVLINK_HOOK_LOG").map(PathBuf::from);
    let socket = match UdpSocket::bind(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            append(&log_path, &format!("cannot bind UDP port {port}: {e}"));
            return;
        }
    };
    append(&log_path, &format!("answering the store link on UDP port {port}"));
    // The game also opens TCP connections to the helper; accept them and
    // record what it sends so the protocol can be studied.
    if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", storebox::TCP_PORT)) {
        let path = log_path.clone();
        std::thread::spawn(move || storebox::serve_tcp(&listener, move |t| append(&path, t)));
    }
    storebox::serve(&socket, || false, |t| append(&log_path, t));
}
