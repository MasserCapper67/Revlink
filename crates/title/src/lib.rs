//! Local stand-ins for the manufacturer network services that arcade
//! titles expect at boot. They run inside the launcher on loopback, on
//! whatever ports are free; `rlhook.dll` points the game at them.
//!
//! So far this covers ALL.Net startup (`PowerOn`), download polling
//! (`DownloadOrder`), billing, the card database and a first stage of Initial D
//! Zero's user database. Every request is written to a
//! log, which is also how the remaining services are being mapped out.

mod probe;
pub mod aimedb;
/// Placeholder address the game is told its network services live at. It
/// refuses loopback addresses, so `rlhook.dll` steers connections to this
/// address back to 127.0.0.1. Never contacted for real.
pub const SERVICE_IP: &str = "172.31.255.1";

pub mod allnet;
pub mod billing;
pub mod idac;
pub mod idz;
pub mod pki;
pub mod profile;
pub mod wm;

use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Shared, append-only request log. Logging failures are ignored: a full
/// disk must not stop the game from booting.
#[derive(Clone)]
pub struct Log(Arc<Mutex<Option<std::fs::File>>>);

impl Log {
    pub fn to_file(path: &Path) -> Log {
        Log(Arc::new(Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(path).ok())))
    }

    pub fn disabled() -> Log {
        Log(Arc::new(Mutex::new(None)))
    }

    pub fn line(&self, text: &str) {
        if let Some(file) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            // Seconds since midnight UTC: enough to line requests up
            // with the game's own logs.
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            let (secs, millis) = (now.as_secs() % 86400, now.subsec_millis());
            let _ = writeln!(file, "{:02}:{:02}:{:02}.{millis:03} {text}", secs / 3600, secs % 3600 / 60, secs % 60);
        }
    }
}

/// The running services. Dropping it shuts them down.
pub struct TitleServer {
    http: Arc<tiny_http::Server>,
    http_addr: SocketAddr,
    billing: Arc<tiny_http::Server>,
    billing_addr: SocketAddr,
    aimedb_addr: SocketAddr,
    idz_addr: SocketAddr,
    echo_addr: SocketAddr,
    probe_ports: Vec<(u16, u16)>,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl TitleServer {
    /// Starts the services on free loopback ports. Player data (the card
    /// list) is kept in `data_dir`, the billing service's keys in
    /// `pki_dir`.
    pub fn start(log: Log, data_dir: &Path, pki_dir: &Path) -> std::io::Result<TitleServer> {
        // Everything that can fail (directories, keys, every socket) comes
        // before the first thread, so an error leaves nothing running.
        std::fs::create_dir_all(data_dir)?;
        let _ = profile::DIR.set(data_dir.join("idz-profiles"));
        // Study aid, off unless asked for: every profile request as a file.
        if std::env::var_os("REVLINK_IDZ_DUMP").is_some() {
            let _ = idz::DUMP_DIR.set(data_dir.join("idz-dumps"));
        }
        let identity = pki::billing_identity(pki_dir).map_err(std::io::Error::other)?;
        let ssl = tiny_http::SslConfig {
            certificate: identity.certificate_pem,
            private_key: identity.private_key_pem,
        };
        let billing = tiny_http::Server::https("127.0.0.1:0", ssl).map_err(std::io::Error::other)?;
        let billing_addr = billing.server_addr().to_ip().ok_or_else(|| std::io::Error::other("no TCP address"))?;
        let billing = Arc::new(billing);
        let aimedb_listener = TcpListener::bind("127.0.0.1:0")?;
        let aimedb_addr = aimedb_listener.local_addr()?;
        let http = tiny_http::Server::http("127.0.0.1:0").map_err(std::io::Error::other)?;
        let http_addr = http.server_addr().to_ip().ok_or_else(|| std::io::Error::other("no TCP address"))?;
        let http = Arc::new(http);
        let idz_listener = TcpListener::bind("127.0.0.1:0")?;
        let idz_addr = idz_listener.local_addr()?;
        let echo_socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let echo_addr = echo_socket.local_addr()?;
        // A second echo port for the second echo address the server info
        // advertises (the reference servers have two, 10010 and 10011).
        let echo2_socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let echo2_addr = echo2_socket.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (server, billing_log, signing_key) = (billing.clone(), log.clone(), identity.signing_key);
        let billing_worker = std::thread::Builder::new().name("title-billing".into()).spawn(move || {
            for request in server.incoming_requests() {
                billing::handle(request, &signing_key, &billing_log);
            }
        })?;
        let cards = Arc::new(Mutex::new(aimedb::CardStore::open(&data_dir.join("cards.txt"))));
        let (server, http_log) = (http.clone(), log.clone());
        let http_worker = std::thread::Builder::new().name("title-http".into()).spawn(move || {
            for request in server.incoming_requests() {
                allnet::handle(request, &http_log);
            }
        })?;
        let (idz_log, idz_stop) = (log.clone(), stop.clone());
        let (echo_log, echo_stop) = (log.clone(), stop.clone());
        let (echo2_log, echo2_stop) = (log.clone(), stop.clone());
        let probe_log = log.clone();
        let aimedb_stop = stop.clone();
        let aimedb_worker = std::thread::Builder::new()
            .name("title-aimedb".into())
            .spawn(move || aimedb::serve(aimedb_listener, cards, log, aimedb_stop))?;
        let idz_worker = std::thread::Builder::new()
            .name("title-idz-accept".into())
            .spawn(move || idz::serve(idz_listener, idz::Endpoints { echo_port: echo_addr.port(), echo2_port: echo2_addr.port() }, idz_log, idz_stop))?;
        let echo_worker = std::thread::Builder::new()
            .name("title-idz-echo".into())
            .spawn(move || idz::serve_echo("echo1", echo_socket, echo_log, echo_stop))?;
        let echo2_worker = std::thread::Builder::new()
            .name("title-idz-echo2".into())
            .spawn(move || idz::serve_echo("echo2", echo2_socket, echo2_log, echo2_stop))?;
        let mut workers = vec![http_worker, billing_worker, aimedb_worker, idz_worker, echo_worker, echo2_worker];
        let mut probe_ports = Vec::new();
        if probe::enabled() {
            let (ports, threads) = probe::start(&probe_log, &stop)?;
            probe_ports = ports;
            workers.extend(threads);
        }
        Ok(TitleServer {
            http,
            http_addr,
            billing,
            billing_addr,
            aimedb_addr,
            idz_addr,
            echo_addr,
            probe_ports,
            stop,
            workers,
        })
    }

    pub fn aimedb_addr(&self) -> SocketAddr {
        self.aimedb_addr
    }

    /// Initial D Zero's user database.
    pub fn idz_addr(&self) -> SocketAddr {
        self.idz_addr
    }

    /// UDP echo service (the user database port plus one).
    pub fn echo_addr(&self) -> SocketAddr {
        self.echo_addr
    }

    pub fn billing_addr(&self) -> SocketAddr {
        self.billing_addr
    }

    pub fn http_addr(&self) -> SocketAddr {
        self.http_addr
    }

    /// Value for `REVLINK_PORTMAP`: the ports the game dials, mapped to
    /// where the services actually listen.
    pub fn port_map(&self) -> String {
        let mut map = format!(
            "80={},8443={},22345={},10000={},10001={},10003={}",
            self.http_addr.port(),
            self.billing_addr.port(),
            self.aimedb_addr.port(),
            self.idz_addr.port(),
            self.echo_addr.port(),
            self.echo_addr.port()
        );
        for (game_port, real) in &self.probe_ports {
            map.push_str(&format!(",{game_port}={real}"));
        }
        map
    }
}

impl Drop for TitleServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.http.unblock();
        self.billing.unblock();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}
