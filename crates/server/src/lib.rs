//! revlink lobby server: room directory over TCP, endpoint discovery
//! and relay fallback over UDP, both on one port.

pub mod state;

use state::{Limits, OUTBOX, State, clean_nickname};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use revlink_proto::{
    ClientMsg, ErrorCode, MAX_LINE, PROTOCOL_VERSION, Packet, ServerMsg, decode_line, encode_line,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc};
use tracing::{debug, info, warn};

/// A client must log in within this long of connecting.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// A logged-in client must send something (a ping will do) this often.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind: SocketAddr,
    pub name: String,
    /// Required from every client when set.
    pub password: Option<String>,
    pub max_clients: usize,
    pub max_rooms: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            bind: SocketAddr::from(([0, 0, 0, 0], revlink_proto::DEFAULT_PORT)),
            name: "revlink server".to_owned(),
            password: None,
            max_clients: 256,
            max_rooms: 128,
        }
    }
}

struct Shared {
    config: ServerConfig,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // The state has no invariants that a panic mid-update could break
        // badly enough to justify taking the whole server down.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Server {
    tcp: TcpListener,
    udp: UdpSocket,
    shared: Arc<Shared>,
}

impl Server {
    /// Binds TCP and UDP on the same port (pass port 0 to pick a free one).
    pub async fn bind(config: ServerConfig) -> std::io::Result<Server> {
        let tcp = TcpListener::bind(config.bind).await?;
        let addr = tcp.local_addr()?;
        let udp = UdpSocket::bind(addr).await?;
        let limits = Limits { max_clients: config.max_clients, max_rooms: config.max_rooms };
        Ok(Server { tcp, udp, shared: Arc::new(Shared { config, state: Mutex::new(State::new(limits)) }) })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    /// Runs until the task is dropped or a socket fails irrecoverably.
    pub async fn run(self) -> std::io::Result<()> {
        let Server { tcp, udp, shared } = self;
        // Stops with this future, even when it is dropped rather than finished.
        let _udp_task = AbortOnDrop(tokio::spawn(udp_loop(udp, shared.clone())));
        loop {
            match tcp.accept().await {
                Ok((stream, peer)) => {
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        if let Err(e) = connection(stream, peer, shared).await {
                            debug!(%peer, "connection ended: {e}");
                        }
                    });
                }
                // Out of file descriptors and similar: back off, keep serving.
                Err(e) if e.kind() != std::io::ErrorKind::InvalidInput => {
                    warn!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(e) => break Err(e),
            }
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads one line of at most [`MAX_LINE`] bytes. `Ok(None)` is a clean EOF.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = reader.take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() != Some(&b'\n') {
        let kind = if n > MAX_LINE { std::io::ErrorKind::InvalidData } else { std::io::ErrorKind::UnexpectedEof };
        return Err(std::io::Error::new(kind, "line too long or cut short"));
    }
    String::from_utf8(buf).map(Some).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8"))
}

async fn reject(stream: &mut (impl AsyncWriteExt + Unpin), code: ErrorCode, message: &str) -> std::io::Result<()> {
    let msg = ServerMsg::Error { code, message: message.to_owned() };
    stream.write_all(encode_line(&msg).as_bytes()).await
}

async fn connection(stream: TcpStream, peer: SocketAddr, shared: Arc<Shared>) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let timeout = |_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
    let hello = tokio::time::timeout(HELLO_TIMEOUT, read_line(&mut reader)).await.map_err(timeout)??;
    let Some(Ok(ClientMsg::Hello { protocol, nickname, password })) = hello.as_deref().map(decode_line) else {
        return reject(&mut write_half, ErrorCode::BadRequest, "expected a hello message").await;
    };
    if protocol != PROTOCOL_VERSION {
        let text = format!("server speaks protocol {PROTOCOL_VERSION}, client sent {protocol}");
        return reject(&mut write_half, ErrorCode::BadProtocol, &text).await;
    }
    if shared.config.password.is_some() && shared.config.password != password {
        return reject(&mut write_half, ErrorCode::BadPassword, "wrong server password").await;
    }
    let Some(nickname) = clean_nickname(&nickname) else {
        return reject(&mut write_half, ErrorCode::BadRequest, "a nickname is required").await;
    };

    let (tx, mut rx) = mpsc::channel::<ServerMsg>(OUTBOX);
    let kick = Arc::new(Notify::new());
    let admitted = {
        let mut state = shared.state();
        if state.is_full() { None } else { Some(state.add_client(nickname.clone(), tx.clone(), kick.clone())) }
    };
    let Some((id, udp_token)) = admitted else {
        return reject(&mut write_half, ErrorCode::ServerFull, "the server is full").await;
    };
    info!(%peer, id, %nickname, "client joined");
    let _ = tx.try_send(ServerMsg::Welcome { client_id: id, server_name: shared.config.name.clone(), udp_token });
    drop(tx);

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if write_half.write_all(encode_line(&msg).as_bytes()).await.is_err() {
                break;
            }
        }
    });

    let result = loop {
        let line = tokio::select! {
            _ = kick.notified() => break Err(std::io::Error::other("client stopped reading")),
            line = tokio::time::timeout(IDLE_TIMEOUT, read_line(&mut reader)) => line,
        };
        match line.map_err(timeout).and_then(|r| r) {
            Ok(Some(line)) => match decode_line::<ClientMsg>(&line) {
                Ok(msg) => shared.state().handle(id, msg),
                Err(e) => break Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            },
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };

    // Removing the client drops the last sender, which ends the writer
    // once it has flushed what is queued.
    shared.state().remove_client(id);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    info!(%peer, id, "client left");
    result
}

async fn udp_loop(udp: UdpSocket, shared: Arc<Shared>) {
    let mut buf = vec![0u8; 2048];
    loop {
        let (len, from) = match udp.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(e) => {
                // ICMP errors from departed peers surface here on some
                // platforms; they are not fatal.
                debug!("udp receive: {e}");
                continue;
            }
        };
        match Packet::decode(&buf[..len]) {
            Ok(Packet::Register { token }) => {
                if shared.state().register_endpoint(token, from) {
                    let _ = udp.send_to(&Packet::Registered.encode(), from).await;
                }
            }
            Ok(Packet::Relay { token, dst, payload }) => {
                let Some((src, targets)) = shared.state().relay_targets(token, dst) else { continue };
                let out = Packet::Relayed { src, payload }.encode();
                for target in targets {
                    let _ = udp.send_to(&out, target).await;
                }
            }
            // Everything else is peer-to-peer traffic or noise.
            Ok(_) | Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn aborting_the_server_frees_its_port() {
        let server = Server::bind(ServerConfig { bind: ([127, 0, 0, 1], 0).into(), ..ServerConfig::default() }).await.unwrap();
        let addr = server.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = server.run().await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        task.abort();
        let _ = task.await;
        // Both halves of the port are free again.
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Ok(again) = Server::bind(ServerConfig { bind: addr, ..ServerConfig::default() }).await {
                drop(again);
                return;
            }
        }
        panic!("the port is still in use after the server task was stopped");
    }
}
