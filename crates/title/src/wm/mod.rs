//! The game server of Wangan Midnight Maximum Tune 6RR.
//!
//! The game talks protobuf over HTTPS: `POST /method/<call>` with the
//! request message as the body, and `GET /resource/<name>?<message>` for
//! lists. It verifies the server against a CA file in its data folder, which
//! the hook swaps for the local CA (`pki::ca_pem`). Player data lives in
//! `wm-saves` under the launcher's data folder, one file per card.

mod api;
mod schema;
mod store;

pub use schema::{Schema, SchemaError};
pub use store::{CarRecord, Store, User};

use crate::Log;
use prost::Message;
use prost_reflect::DynamicMessage;
use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

const MAX_BODY: u64 = 4 * 1024 * 1024;
const DEFAULT_TYPE: &str = "application/x-protobuf; revision=12056";

/// The running server. Dropping it stops it.
pub struct WmServer {
    server: Arc<tiny_http::Server>,
    addr: SocketAddr,
    worker: Option<JoinHandle<()>>,
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[at], bytes.get(at + 1).and_then(|b| hex(*b)), bytes.get(at + 2).and_then(|b| hex(*b))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

fn header(request: &tiny_http::Request, name: &'static str) -> Option<String> {
    request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_owned())
}

fn serve(mut request: tiny_http::Request, api: &api::Api, log: &Log) {
    let url = request.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((url.as_str(), ""));
    let name = path.trim_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
    let content_type = header(&request, "Content-Type").or_else(|| header(&request, "Accept")).unwrap_or_else(|| DEFAULT_TYPE.to_owned());
    let mut body = Vec::new();
    if request.as_reader().take(MAX_BODY).read_to_end(&mut body).is_err() {
        log.line(&format!("wm {} {path}: unreadable body", request.method()));
        let _ = request.respond(tiny_http::Response::empty(400));
        return;
    }
    let Some(method) = api.schema.method(&name) else {
        log.line(&format!("wm {} {path}: unknown call", request.method()));
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    };
    // Lists are asked for with the query message in the URL.
    let input = if body.is_empty() { percent_decode(query) } else { body };
    let message = match DynamicMessage::decode(method.input(), input.as_slice()) {
        Ok(message) => message,
        Err(error) => {
            log.line(&format!("wm {} {path}: bad request ({error})", request.method()));
            let _ = request.respond(tiny_http::Response::empty(400));
            return;
        }
    };
    let reply = api.respond(&method, &message);
    let bytes = reply.encode_to_vec();
    let mut shown = api::to_json(&message).to_string();
    shown.truncate(600);
    log.line(&format!("wm {} {path} {shown} -> {} bytes", request.method(), bytes.len()));
    let mut response = tiny_http::Response::from_data(bytes);
    if let Ok(h) = tiny_http::Header::from_bytes("Content-Type", content_type) {
        response.add_header(h);
    }
    let _ = request.respond(response);
}

impl WmServer {
    /// Starts on a free loopback port. `exe` is the game executable the
    /// message definitions are read from, `data_dir` holds the saves and
    /// `pki_dir` the local CA's keys.
    pub fn start(log: Log, exe: &Path, data_dir: &Path, pki_dir: &Path) -> std::io::Result<WmServer> {
        let schema = Schema::from_exe(exe).map_err(std::io::Error::other)?;
        let store = Store::open(&data_dir.join("wm-saves"))?;
        let identity = crate::pki::billing_identity(pki_dir).map_err(std::io::Error::other)?;
        let ssl = tiny_http::SslConfig { certificate: identity.certificate_pem, private_key: identity.private_key_pem };
        let server = tiny_http::Server::https("127.0.0.1:0", ssl).map_err(std::io::Error::other)?;
        let addr = server.server_addr().to_ip().ok_or_else(|| std::io::Error::other("no TCP address"))?;
        let server = Arc::new(server);
        let accepting = server.clone();
        let worker = std::thread::Builder::new().name("title-wm".into()).spawn(move || {
            let api = api::Api { schema: &schema, store: &store };
            for request in accepting.incoming_requests() {
                serve(request, &api, &log);
            }
        })?;
        Ok(WmServer { server, addr, worker: Some(worker) })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for WmServer {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_query_bytes() {
        assert_eq!(percent_decode("%08%01%12%03abc"), vec![8, 1, 0x12, 3, b'a', b'b', b'c']);
        assert_eq!(percent_decode("100%"), b"100%");
        assert_eq!(percent_decode(""), b"");
    }
}
