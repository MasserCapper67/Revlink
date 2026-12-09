//! `cargo run -p revlink-title --example serve -- <data dir>`
//! Runs the built-in services on their own and prints where they listen,
//! for poking at them with curl or openssl.

use revlink_title::{Log, TitleServer};

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: serve <data dir>"));
    let server = TitleServer::start(Log::to_file(&dir.join("title.log")), &dir, &dir.join("pki")).expect("services start");
    println!("{}", server.port_map());
    std::thread::sleep(std::time::Duration::from_secs(
        std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(3600),
    ));
}
