//! Control connection to a lobby server.

use std::net::SocketAddr;
use std::time::Duration;
use revlink_proto::{
    ClientId, ClientMsg, ErrorCode, MAX_LINE, PROTOCOL_VERSION, ServerMsg, decode_line, encode_line,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Debug, thiserror::Error)]
pub enum LobbyError {
    #[error("could not reach the server: {0}")]
    Io(#[from] std::io::Error),
    #[error("the server did not answer in time")]
    Timeout,
    #[error("the server refused the connection: {message}")]
    Refused { code: ErrorCode, message: String },
    #[error("unexpected reply from the server")]
    Protocol,
}

#[derive(Debug)]
pub enum LobbyEvent {
    Message(ServerMsg),
    /// The connection is gone; no further events follow.
    Disconnected(String),
}

/// Handle to a logged-in session. Dropping it closes the connection.
#[derive(Debug)]
pub struct Lobby {
    pub client_id: ClientId,
    pub server_name: String,
    pub udp_token: u64,
    /// Resolved address; the UDP side of the server lives on the same one.
    pub server_addr: SocketAddr,
    tx: mpsc::UnboundedSender<ClientMsg>,
}

impl Lobby {
    /// Queues a message. Returns false once the connection has closed.
    pub fn send(&self, msg: ClientMsg) -> bool {
        self.tx.send(msg).is_ok()
    }
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    // Room updates carry every member, so allow replies well beyond the
    // request line limit while still bounding memory.
    let limit = (MAX_LINE * 16) as u64;
    let n = reader.take(limit).read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() != Some(&b'\n') {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "oversized or truncated line"));
    }
    String::from_utf8(buf).map(Some).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8"))
}

/// Connects and logs in. `addr` is `host:port`.
pub async fn connect(
    addr: &str,
    nickname: &str,
    password: Option<&str>,
) -> Result<(Lobby, mpsc::UnboundedReceiver<LobbyEvent>), LobbyError> {
    let handshake = async {
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        let server_addr = stream.peer_addr()?;
        let (read_half, mut write_half) = stream.into_split();
        let hello = ClientMsg::Hello {
            protocol: PROTOCOL_VERSION,
            nickname: nickname.to_owned(),
            password: password.filter(|p| !p.is_empty()).map(str::to_owned),
        };
        write_half.write_all(encode_line(&hello).as_bytes()).await?;
        let mut reader = BufReader::new(read_half);
        let line = read_line(&mut reader).await?.ok_or(LobbyError::Protocol)?;
        match decode_line::<ServerMsg>(&line) {
            Ok(ServerMsg::Welcome { client_id, server_name, udp_token }) => {
                Ok((reader, write_half, server_addr, client_id, server_name, udp_token))
            }
            Ok(ServerMsg::Error { code, message }) => Err(LobbyError::Refused { code, message }),
            _ => Err(LobbyError::Protocol),
        }
    };
    let (mut reader, mut write_half, server_addr, client_id, server_name, udp_token) =
        tokio::time::timeout(CONNECT_TIMEOUT, handshake).await.map_err(|_| LobbyError::Timeout)??;

    let (tx, mut outgoing) = mpsc::unbounded_channel::<ClientMsg>();
    let (events, event_rx) = mpsc::unbounded_channel();

    // Writer: forwards queued messages and keeps the session alive. It ends
    // when the `Lobby` handle is dropped, which closes the socket and in
    // turn ends the reader.
    tokio::spawn(async move {
        let mut ping = tokio::time::interval(PING_INTERVAL);
        ping.tick().await;
        loop {
            let msg = tokio::select! {
                msg = outgoing.recv() => match msg { Some(m) => m, None => break },
                _ = ping.tick() => ClientMsg::Ping,
            };
            if write_half.write_all(encode_line(&msg).as_bytes()).await.is_err() {
                break;
            }
        }
        let _ = write_half.shutdown().await;
    });

    tokio::spawn(async move {
        let reason = loop {
            match read_line(&mut reader).await {
                Ok(Some(line)) => match decode_line::<ServerMsg>(&line) {
                    Ok(ServerMsg::Pong) => {}
                    Ok(msg) => {
                        if events.send(LobbyEvent::Message(msg)).is_err() {
                            return;
                        }
                    }
                    Err(e) => break format!("unreadable message from the server: {e}"),
                },
                Ok(None) => break "the server closed the connection".to_owned(),
                Err(e) => break e.to_string(),
            }
        };
        let _ = events.send(LobbyEvent::Disconnected(reason));
    });

    Ok((Lobby { client_id, server_name, udp_token, server_addr, tx }, event_rx))
}
