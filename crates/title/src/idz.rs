//! Initial D Arcade Stage Zero user database (the game's own title
//! server, TCP port 10000 on a cabinet's network).
//!
//! Wire format, as documented by the open reference servers minime and
//! ARTEMiS:
//!
//! 1. The server speaks first: a fresh AES-128 session key, RSA-encrypted
//!    with one of the key pairs the game knows (0x40 bytes, little
//!    endian), then the magic `0x01020304` and a hash identifying which
//!    key pair was used.
//! 2. Everything after that is AES-128-ECB in both directions. The game
//!    answers with a 0x30-byte hello carrying its protocol version
//!    ("110", "130", "210", "230").
//! 3. Requests start with a 16-bit command code; each has one reply with
//!    its own code and a fixed size.
//!
//! This is a first stage: it completes the handshake, answers every known
//! command with a well-formed "nothing stored" reply, and logs each
//! request. No profile is saved yet, so a card always looks new.

use crate::profile;
use crate::Log;
use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const BLOCK: usize = 16;
const HELLO_MAGIC: u32 = 0x0102_0304;
/// First word of the status messages the shop's store server sends on
/// the same port. They carry nothing we need.
const SERVERBOX_MAGIC: u32 = 0xFE78_571D;
/// Largest request accepted.
const MAX_REQUEST: usize = 0x4000;

/// The key pair used for the handshake, as published in minime's source
/// (one of the ten the game accepts): modulus and the exponent the server
/// applies, big-endian hex, and the game's identifying hash of the modulus.
const RSA_N: &str = "5dfbd0a005332c0e0088fc085243ed106c2911739c3bd6c77ce4ca3767ed24be40ce1fafdc7c38a56b009b66143e5964b6383270c24b3afa947c21adf38efdbd";
const RSA_E: &str = "4ba2bfca4f9237f5d69d23b516f4fc17482963bfe38e1351fc8539dd7df7ad7cb38381ee333bba3978e0365dc1b360598ded4e5b84356e761f6cccd26df8b349";
const RSA_HASH_N: u32 = 2_662_304_617;

/// Fixed-width unsigned integer, little-endian limbs. Wide enough for a
/// doubled 512-bit value.
type Wide = [u64; 9];

fn wide_from_hex(hex: &str) -> Wide {
    let mut out = [0u64; 9];
    for (i, digit) in hex.bytes().rev().enumerate() {
        let value = (digit as char).to_digit(16).expect("constant is hex") as u64;
        out[i / 16] |= value << (4 * (i % 16));
    }
    out
}

fn wide_from_le(bytes: &[u8]) -> Wide {
    let mut out = [0u64; 9];
    for (i, byte) in bytes.iter().enumerate() {
        out[i / 8] |= u64::from(*byte) << (8 * (i % 8));
    }
    out
}

fn wide_to_le(value: &Wide, len: usize) -> Vec<u8> {
    (0..len).map(|i| (value[i / 8] >> (8 * (i % 8))) as u8).collect()
}

fn ge(a: &Wide, b: &Wide) -> bool {
    for i in (0..9).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn sub(a: &mut Wide, b: &Wide) {
    let mut borrow = false;
    for i in 0..9 {
        let (d, b1) = a[i].overflowing_sub(b[i]);
        let (d, b2) = d.overflowing_sub(u64::from(borrow));
        a[i] = d;
        borrow = b1 || b2;
    }
}

fn bit(a: &Wide, index: usize) -> bool {
    a[index / 64] >> (index % 64) & 1 == 1
}

/// `a * b mod m` for `a, b < m < 2^512`, by shift-and-add. Slow next to
/// real bignum code and entirely adequate for one handshake.
fn mul_mod(a: &Wide, b: &Wide, m: &Wide) -> Wide {
    let mut r = [0u64; 9];
    for index in (0..512).rev() {
        let mut carry = 0;
        for limb in r.iter_mut() {
            let next = *limb >> 63;
            *limb = *limb << 1 | carry;
            carry = next;
        }
        if ge(&r, m) {
            sub(&mut r, m);
        }
        if bit(b, index) {
            let mut carry = false;
            for i in 0..9 {
                let (s, c1) = r[i].overflowing_add(a[i]);
                let (s, c2) = s.overflowing_add(u64::from(carry));
                r[i] = s;
                carry = c1 || c2;
            }
            if ge(&r, m) {
                sub(&mut r, m);
            }
        }
    }
    r
}

fn pow_mod(base: &Wide, exponent: &Wide, m: &Wide) -> Wide {
    let mut result = [0u64; 9];
    result[0] = 1;
    for index in (0..512).rev() {
        result = mul_mod(&result, &result, m);
        if bit(exponent, index) {
            result = mul_mod(&result, base, m);
        }
    }
    result
}

/// One of the RSA key pairs the game knows. The server applies the
/// "e" half; the game undoes it with the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsaKey {
    n: Wide,
    e: Wide,
    hash: u32,
}

impl RsaKey {
    /// The key published in minime's source, used when the game's own
    /// table is not available.
    pub fn builtin() -> RsaKey {
        RsaKey { n: wide_from_hex(RSA_N), e: wide_from_hex(RSA_E), hash: RSA_HASH_N }
    }
}

/// The 0x48-byte message that opens a connection.
pub fn server_hello(key: &RsaKey, session_key: &[u8; 16]) -> Vec<u8> {
    let mut hello = wide_to_le(&pow_mod(&wide_from_le(session_key), &key.e, &key.n), 0x40);
    hello.extend(HELLO_MAGIC.to_le_bytes());
    hello.extend(key.hash.to_le_bytes());
    hello
}

/// Game versions by protocol string, as an index into the per-version
/// tables below.
fn version_index(protocol: &str) -> Option<usize> {
    ["110", "130", "210", "230"].iter().position(|p| *p == protocol)
}

fn put16(buf: &mut [u8], at: usize, value: u16) {
    buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_str(buf: &mut [u8], at: usize, text: &str) {
    buf[at..at + text.len()].copy_from_slice(text.as_bytes());
}

fn get32(buf: &[u8], at: usize) -> u32 {
    buf.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Where the game should look for its other services: the placeholder
/// address (the game refuses loopback for most of them), which the hook
/// maps back to this machine. The ports follow the layout the game's
/// network expects relative to this service's 10000.
const HOST: &str = crate::SERVICE_IP;
const USERDB_PORT: u16 = 10000;
const MATCH_PORT: u16 = 10002;
const EVENT_PORT: u16 = 10008;
const SCREENSHOT_PORT: u16 = 10009;

/// Where the services the reply points at really listen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    /// UDP echo service the game pings to judge its connection.
    pub echo_port: u16,
    /// Second UDP echo service, advertised as the second echo address.
    pub echo2_port: u16,
}

/// Builds the reply to one request: `(name, reply)`. Unknown commands get
/// the generic acknowledgement.
pub fn reply(version: usize, request: &[u8], now: u64, endpoints: Endpoints) -> (&'static str, Vec<u8>) {
    let command = match request {
        [a, b, ..] => u16::from_le_bytes([*a, *b]),
        _ => 0,
    };
    let v = version.min(3);
    let pick = |codes: [u16; 4]| codes[v];
    let blank = |code: u16, size: usize| {
        let mut buf = vec![0u8; size];
        put16(&mut buf, 0, code);
        buf
    };
    // (name, request code, reply code, reply size), per game version.
    let table: [(&'static str, [u16; 4], [u16; 4], [usize; 4]); 30] = [
        ("load_config_a", [0x04; 4], [0x05; 4], [0x1A0, 0x1A0, 0x5E0, 0x5E0]),
        ("load_server_info", [0x06; 4], [0x07; 4], [0x4B0; 4]),
        ("load_config_b", [0xAB, 0xAB, 0xA0, 0xA0], [0xAC, 0xAC, 0xA1, 0xA1], [0x230, 0x230, 0x240, 0x240]),
        ("create_profile", [0x66, 0x66, 0x64, 0x64], [0x67, 0x65, 0x65, 0x65], [0x20; 4]),
        ("lock_profile", [0x69, 0x69, 0x65, 0x65], [0x6A, 0x6A, 0x66, 0x66], [0x20; 4]),
        ("discover_profile", [0x6B, 0x67, 0x67, 0x67], [0x6C, 0x68, 0x68, 0x68], [0x10; 4]),
        ("unlock_profile", [0x6F, 0x6F, 0x6B, 0x6B], [0x70, 0x70, 0x6C, 0x6C], [0x10; 4]),
        ("load_profile", [0x67, 0x12F, 0x12F, 0x142], [0x65, 0x12E, 0x12E, 0x141], [0xD30, 0xEA0, 0x1360, 0x1640]),
        ("load_2on2_a", [0xB0, 0xB0, 0xA3, 0xA3], [0xB1, 0xB1, 0xA4, 0xA4], [0x4C0, 0x4C0, 0x1290, 0x1290]),
        ("load_2on2_b", [0x132; 4], [0x133; 4], [0x4C0, 0x4C0, 0x540, 0x540]),
        (
            "update_story_clear_num",
            [0x7F, 0x97F, 0x13D, 0x144],
            [0x80, 0x13E, 0x13E, 0x145],
            [0x220, 0x4F0, 0x510, 0x800],
        ),
        ("load_top_ten", [0x12C; 4], [0xCE; 4], [0x1720; 4]),
        ("check_team_name", [0xA2, 0xA2, 0x97, 0x97], [0xA3, 0xA3, 0x98, 0x98], [0x10; 4]),
        ("create_auto_team", [0x7B, 0x7B, 0x77, 0x77], [0x7C, 0x7C, 0x78, 0x78], [0xCA0; 4]),
        ("load_ghost", [0xA0, 0xA0, 0x95, 0x95], [0xA1, 0xA1, 0x96, 0x96], [0x70; 4]),
        ("load_reward_table", [0x86, 0x86, 0x7F, 0x7F], [0x87, 0x87, 0x80, 0x80], [0x1C0; 4]),
        ("load_team_ranking_a", [0xB9, 0xB9, 0xA7, 0xA7], [0xB1; 4], [0xBA0; 4]),
        ("load_team_ranking_b", [0xBB, 0xBB, 0xA9, 0xA9], [0xA8; 4], [0xBA0; 4]),
        ("save_time_attack", [0xCD, 0x136, 0x136, 0x136], [0xCE, 0xCE, 0xCD, 0xCD], [0xB0, 0xB0, 0xF0, 0xF0]),
        ("save_topic", [0x9A, 0x9A, 0x91, 0x91], [0x9B, 0x9B, 0x92, 0x92], [0x5D0; 4]),
        (
            "update_provisional_store_rank",
            [0x82, 0x82, 0x7C, 0x7C],
            [0x83, 0x83, 0x7D, 0x7D],
            [0x2B0; 4],
        ),
        ("load_stocker", [0xA7, 0xA7, 0x9C, 0x9C], [0xA8, 0xA8, 0x9D, 0x9D], [0xA0; 4]),
        ("load_team", [0x77, 0x77, 0x73, 0x73], [0x78, 0x78, 0x74, 0x74], [0xCA0; 4]),
        ("load_event_info", [0xBE, 0xBE, 0xAC, 0xAC], [0xBF, 0xBF, 0xAD, 0xAD], [0x1B0; 4]),
        ("load_gacha", [0xC1, 0xC1, 0xAF, 0xAF], [0xC2, 0xC2, 0xB0, 0xB0], [0x90; 4]),
        ("load_garage", [0x90, 0x90, 0x87, 0x87], [0x91, 0x91, 0x88, 0x88], [0x3D0, 0x3D0, 0x420, 0x420]),
        ("load_general_reward", [0x93B, 0x93B, 0x13B, 0x13B], [0x9D, 0x9D, 0x9D, 0x01], [0x330, 0x330, 0x330, 0x30]),
        ("save_new_car", [0x79, 0x79, 0x75, 0x75], [0x7A, 0x7A, 0x76, 0x76], [0x10; 4]),
        ("save_profile", [0x68, 0x138, 0x138, 0x143], [0x01; 4], [0x30; 4]),
        ("save_expedition", [0x8C, 0x13F, 0x13F, 0x13F], [0x01; 4], [0x30; 4]),
    ];
    let Some((name, _, codes, sizes)) = table.iter().find(|(_, requests, _, _)| pick(*requests) == command) else {
        return ("unknown", blank(0x01, 0x30));
    };
    let mut buf = blank(pick(*codes), sizes[v]);
    match *name {
        "load_config_a" => {
            put16(&mut buf, 0x02, 1);
            put32(&mut buf, 0x16, 230);
        }
        "load_config_b" => put16(&mut buf, 0x02, 1),
        "load_server_info" => {
            // Field layout as documented by the minime reference server.
            // From version 2.10 on every field sits two bytes later.
            let o = if v >= 2 { 2 } else { 0 };
            put16(&mut buf, 0x02 + o, 1);
            let news = format!("http://{HOST}/news/news80**.txt");
            let error = format!("http://{HOST}/error");
            for (at, text) in [
                (0x04, HOST),
                (0x88, HOST),
                (0x114, HOST),
                (0x198, HOST),
                // The address the network test pings (out-of-shop response).
                (0x21C, "127.0.0.1"),
                // The echo service is reached directly, by its real port.
                (0x29C, "127.0.0.1"),
                (0x31C, "127.0.0.1"),
                (0x3A0, &news),
                (0x424, &error),
            ] {
                put_str(&mut buf, at + o, text);
            }
            for (at, port) in [
                (0x84, USERDB_PORT),
                (0x86, USERDB_PORT + 1),
                (0x108, MATCH_PORT),
                (0x10A, MATCH_PORT + 1),
                (0x10C, MATCH_PORT + 2),
                (0x10E, MATCH_PORT + 3),
                (0x110, MATCH_PORT + 4),
                (0x112, MATCH_PORT + 5),
                (0x194, EVENT_PORT),
                (0x218, SCREENSHOT_PORT),
                (0x39C, endpoints.echo_port),
                (0x39E, endpoints.echo2_port),
            ] {
                put16(&mut buf, at + o, port);
            }
        }
        "create_profile" => {
            let player = get32(request, 0x04);
            if v == 3 {
                profile::store_create(player, request);
            }
            put32(&mut buf, if v > 2 { 0x04 } else { 0x08 }, player);
        }
        "save_profile" if v == 3 => profile::store_save(get32(request, 0x04), request),
        "lock_profile" => {
            buf[0x18] = 1; // unlocked
            put16(&mut buf, 0x1A, 0xFFFF);
            // The reference server sends this scaled-down value.
            put32(&mut buf, 0x1C, ((now + 3600) / 1000) as u32);
        }
        // Offset 4 stays zero (no profile) unless the layout probe is on.
        "discover_profile" => {
            if probing() || profile::exists(get32(request, 0x04)) {
                put16(&mut buf, 0x04, 1);
            }
        }
        // Layout probe: every 16-bit word of the reply holds its own
        // index, so the next save request shows which reply field the
        // game copied where (see `DUMP_DIR`).
        "load_profile" if !probing() && v == 3 => {
            if let Some(profile) = profile::load(get32(request, 0x04)) {
                buf = profile;
            }
        }
        "load_profile" if probing() => {
            for i in (2..buf.len() / 2).map(|i| i * 2) {
                put16(&mut buf, i, (i / 2) as u16);
            }
        }
        "load_stocker" => buf[if v >= 2 { 4 } else { 2 }] = 1,
        "unlock_profile" => put16(&mut buf, 0x04, 1),
        "check_team_name" => put32(&mut buf, 0x04, 1),
        "load_top_ten" => {
            for i in 0..3 {
                buf[0x16C0 + 0x1C * i + 0x02] = 0xFF;
            }
        }
        "load_ghost" => {
            put16(&mut buf, 0x02, 5);
            put32(&mut buf, 0x08, u32::MAX);
            for at in [0x0C, 0x10, 0x14, 0x40, 0x44, 0x48, 0x4C] {
                put32(&mut buf, at, 0x1D4C0);
            }
            put32(&mut buf, 0x3C, u32::MAX);
            put16(&mut buf, 0x50, 0xFFFF);
        }
        _ => {}
    }
    (name, buf)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn crypt(cipher: &Aes128, data: &mut [u8], encrypt: bool) {
    for block in data.chunks_exact_mut(BLOCK) {
        let block: &mut [u8; BLOCK] = block.try_into().expect("chunks are one block long");
        if encrypt {
            cipher.encrypt_block(block.into());
        } else {
            cipher.decrypt_block(block.into());
        }
    }
}

/// Reads one request: whole cipher blocks until the sender pauses. Each
/// request is written in one go and the game waits for its answer, so a
/// very short quiet period marks the end. It must stay shorter than the
/// gap between the game's hello and its first request (about 5 ms). `None` when the peer has gone.
fn read_request(stream: &mut TcpStream, log: &Log) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    stream.set_read_timeout(Some(Duration::from_secs(300))).ok()?;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => {
                log.line(&format!("idz: connection closed by the game ({} unread bytes)", data.len()));
                return None;
            }
            Ok(n) => {
                    data.extend_from_slice(&chunk[..n]);
            }
            Err(_) if !data.is_empty() && data.len() % BLOCK == 0 => return Some(data),
            Err(e) => {
                log.line(&format!("idz: giving up on the connection with {} pending bytes: {e}", data.len()));
                return None;
            }
        }
        if data.len() > MAX_REQUEST {
            log.line(&format!("idz: dropping a request over {MAX_REQUEST} bytes"));
            return None;
        }
        stream.set_read_timeout(Some(Duration::from_millis(2))).ok()?;
    }
}

fn session(mut stream: TcpStream, endpoints: Endpoints, log: &Log) {
    // The top byte stays zero: the store server derives its AES key from
    // fifteen bytes only, and every server known to work uses such a key.
    let mut key: [u8; 16] = rand::random();
    key[15] = 0;
    let cipher = Aes128::new(&key.into());
    log.line("idz: connection accepted, sending the server hello");
    let rsa = RsaKey::builtin();
    if stream.write_all(&server_hello(&rsa, &key)).is_err() {
        return;
    }
    let mut version = None;
    // The store server sends two messages per connection, both answered
    // with a single zero byte.
    let mut store_server_followup = false;
    while let Some(mut request) = read_request(&mut stream, log) {
        crypt(&cipher, &mut request, false);
        let magic = get32(&request, 0);
        if magic == HELLO_MAGIC && request.len() >= 0x30 {
            let protocol = String::from_utf8_lossy(&request[0x10..0x13]).into_owned();
            version = version_index(&protocol);
            log.line(&format!("idz hello: protocol {protocol} ({})", hex(&request[..0x30])));
            if version.is_none() {
                return;
            }
            request.drain(..0x30);
            if request.is_empty() {
                continue;
            }
        } else if magic == SERVERBOX_MAGIC {
            log.line(&format!("idz store-server message, {} bytes: {}", request.len(), hex(&request[..request.len().min(0x30)])));
            store_server_followup = true;
            if stream.write_all(&[0]).is_err() {
                return;
            }
            continue;
        } else if store_server_followup {
            store_server_followup = false;
            log.line(&format!("idz store-server follow-up, {} bytes: {}", request.len(), hex(&request[..request.len().min(0x30)])));
            if stream.write_all(&[0]).is_err() {
                return;
            }
            continue;
        }
        let Some(v) = version else {
            // The store server's own messages end up here: its handshake
            // does not decrypt with our session key. A single zero byte
            // is what the reference servers answer, and it is enough.
            log.line(&format!("idz: {} bytes before any hello (store server), answering with a zero byte", request.len()));
            if stream.write_all(&[0]).is_err() {
                return;
            }
            continue;
        };
        let (name, mut answer) = reply(v, &request, now(), endpoints);
        // Does nothing unless REVLINK_IDZ_DUMP is set.
        dump(name, &request);
        let shown = &request[..request.len().min(0x100)];
        log.line(&format!(
            "idz {name} {:#06x} len {:#x} -> {:#06x} len {:#x}: {}",
            u16::from_le_bytes([request[0], request[1]]),
            request.len(),
            u16::from_le_bytes([answer[0], answer[1]]),
            answer.len(),
            hex(shown)
        ));
        crypt(&cipher, &mut answer, true);
        if stream.write_all(&answer).is_err() {
            return;
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn probing() -> bool {
    std::env::var_os("REVLINK_IDZ_PROBE").is_some()
}

/// Where whole requests are written for study; unset = nowhere.
pub static DUMP_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Saves one complete request as `<dir>/<name>-<unix seconds>-<n>.bin`.
fn dump(name: &str, request: &[u8]) {
    use std::sync::atomic::AtomicU32;
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let Some(dir) = DUMP_DIR.get() else { return };
    let _ = std::fs::create_dir_all(dir);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let _ = std::fs::write(dir.join(format!("{name}-{}-{n}.bin", now())), request);
}

/// Accept loop; polls so it notices `stop` (and backs off on accept
/// errors such as running out of file descriptors) without a wake-up
/// connection.
pub fn serve(listener: TcpListener, endpoints: Endpoints, log: Log, stop: Arc<AtomicBool>) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let log = log.clone();
                let _ =
                    std::thread::Builder::new().name("title-idz".into()).spawn(move || session(stream, endpoints, &log));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDPOINTS: Endpoints = Endpoints { echo_port: 4242, echo2_port: 4243 };

    #[test]
    fn hello_matches_the_reference_encryption() {
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let hello = server_hello(&RsaKey::builtin(), &key);
        assert_eq!(hello.len(), 0x48);
        assert_eq!(
            hex(&hello[..0x40]),
            "393e74f5db0eb61d10b23fe7a67b8eaf2b532ce936f788ce679fa1b402bf374c\
             8e0bcd9c118627e04624f15225472610285115793bfbc29d9a4c0334824e2851"
        );
        assert_eq!(hello[0x40..], [4, 3, 2, 1, 0x69, 0x8B, 0xAF, 0x9E]);
    }

    #[test]
    fn replies_have_the_expected_shape() {
        let mut request = vec![0u8; 0x10];
        put16(&mut request, 0, 0x06);
        let (name, info) = reply(3, &request, 0, ENDPOINTS);
        assert_eq!((name, info.len(), info[0]), ("load_server_info", 0x4B0, 0x07));
        assert_eq!(&info[0x06..0x06 + crate::SERVICE_IP.len()], crate::SERVICE_IP.as_bytes());
        assert_eq!(u16::from_le_bytes([info[0x86], info[0x87]]), 10000);
        // Version 3 is past 2.10: fields sit two bytes later.
        assert_eq!(u16::from_le_bytes([info[0x39C + 2], info[0x39D + 2]]), 4242);
        assert_eq!(u16::from_le_bytes([info[0x39E + 2], info[0x39F + 2]]), 4243);
        // The ping target must be a clean string, nothing left behind.
        assert_eq!(&info[0x21C + 2..0x21C + 2 + 12], b"127.0.0.1\0\0\0");

        // The same code means different things to different versions.
        put16(&mut request, 0, 0x67);
        assert_eq!(reply(0, &request, 0, ENDPOINTS).0, "load_profile");
        assert_eq!(reply(1, &request, 0, ENDPOINTS).0, "discover_profile");

        put16(&mut request, 0, 0x7777);
        let (name, generic) = reply(2, &request, 0, ENDPOINTS);
        assert_eq!((name, generic.len(), generic[0]), ("unknown", 0x30, 1));
        for (_, answer) in (0..0x200u16).map(|c| {
            put16(&mut request, 0, c);
            reply(3, &request, 0, ENDPOINTS)
        }) {
            assert_eq!(answer.len() % BLOCK, 0);
        }
    }

    #[test]
    fn session_over_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let stop = stop.clone();
            std::thread::spawn(move || serve(listener, ENDPOINTS, Log::disabled(), stop))
        };
        let mut client = TcpStream::connect(addr).unwrap();
        let mut hello = [0u8; 0x48];
        client.read_exact(&mut hello).unwrap();
        // Recovering the session key needs the private exponent, which
        // only the game has; here the reply's length is what is checked.
        client.write_all(&[0u8; 0x30]).unwrap();
        drop(client);
        stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(addr);
        worker.join().unwrap();
    }
}

/// UDP echo service: whatever arrives is sent straight back. The game
/// times these round trips to judge its connection.
pub fn serve_echo(label: &str, socket: std::net::UdpSocket, log: Log, stop: Arc<AtomicBool>) {
    let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        if let Ok((n, from)) = socket.recv_from(&mut buf) {
            let shown: String = buf[..n.min(64)].iter().map(|b| format!("{b:02x}")).collect();
            log.line(&format!("idz {label}: {n} bytes from {from}: {shown}"));
            let _ = socket.send_to(&buf[..n], from);
        }
    }
}
