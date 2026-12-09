//! Card database service ("aimedb"): maps the number on a player's card
//! to a numeric player id, registering unknown cards on request.
//!
//! Wire format: a TCP stream of frames, AES-128-ECB encrypted block by
//! block with a fixed, publicly documented key. Every frame starts with a
//! 0x20-byte little-endian header:
//!
//! | offset | field |
//! | --- | --- |
//! | 0x00 | magic `0xA13E` |
//! | 0x04 | command |
//! | 0x06 | frame length, a multiple of 16 |
//! | 0x08 | status (replies: 1 = ok) |
//! | 0x0A | game id |
//! | 0x14 | keychip id |

use crate::Log;
use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const KEY: &[u8; 16] = b"Copyright(C)SEGA";
const MAGIC: u16 = 0xA13E;
const HEADER: usize = 0x20;
/// Longest frame accepted; real requests are well under this.
const MAX_FRAME: usize = 0x400;
/// First id handed out. Arbitrary, but visibly not a small test number.
const FIRST_ID: i32 = 10_000;

/// A card's number: ten bytes, shown to players as twenty digits.
pub type Luid = [u8; 10];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_luid(text: &str) -> Option<Luid> {
    if text.len() != 20 || !text.is_ascii() {
        return None;
    }
    let mut luid = [0u8; 10];
    for (byte, pair) in luid.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(luid)
}

/// Registered cards, kept in a small text file (`<card number> <id>` per
/// line) so players can read and back it up.
pub struct CardStore {
    path: Option<PathBuf>,
    cards: BTreeMap<Luid, i32>,
}

impl CardStore {
    /// Loads `path`. A missing file is an empty store; unreadable lines
    /// are skipped rather than losing the cards that do parse.
    pub fn open(path: &Path) -> CardStore {
        let cards = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (luid, id) = line.split_once(' ')?;
                Some((parse_luid(luid)?, id.trim().parse().ok()?))
            })
            .collect();
        CardStore { path: Some(path.to_owned()), cards }
    }

    pub fn in_memory() -> CardStore {
        CardStore { path: None, cards: BTreeMap::new() }
    }

    pub fn lookup(&self, luid: &Luid) -> Option<i32> {
        self.cards.get(luid).copied()
    }

    /// Returns the card's id, assigning the next free one if it is new.
    pub fn register(&mut self, luid: Luid) -> std::io::Result<i32> {
        if let Some(id) = self.lookup(&luid) {
            return Ok(id);
        }
        let id = self.cards.values().max().map_or(FIRST_ID, |max| max + 1);
        self.cards.insert(luid, id);
        self.save()?;
        Ok(id)
    }

    /// Forgets a card. Returns whether it was registered.
    pub fn remove(&mut self, luid: &Luid) -> std::io::Result<bool> {
        let had = self.cards.remove(luid).is_some();
        if had {
            self.save()?;
        }
        Ok(had)
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(path) = &self.path {
            let text: String = self.cards.iter().map(|(luid, id)| format!("{} {id}\n", hex(luid))).collect();
            // Write beside the file and rename, so a crash mid-write
            // cannot leave a truncated card list.
            let temp = path.with_extension("tmp");
            std::fs::write(&temp, text)?;
            std::fs::rename(&temp, path)?;
        }
        Ok(())
    }
}

fn u16_at(frame: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([frame[at], frame[at + 1]])
}

fn reply(command: u16, length: usize) -> Vec<u8> {
    let mut frame = vec![0u8; length];
    frame[0..2].copy_from_slice(&MAGIC.to_le_bytes());
    frame[2..4].copy_from_slice(&0x3087u16.to_le_bytes());
    frame[4..6].copy_from_slice(&command.to_le_bytes());
    frame[6..8].copy_from_slice(&(length as u16).to_le_bytes());
    frame[8..10].copy_from_slice(&1u16.to_le_bytes());
    frame
}

fn luid_of(frame: &[u8]) -> Option<Luid> {
    frame.get(HEADER..HEADER + 10)?.try_into().ok()
}

/// What to do after one decrypted request frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Reply(Vec<u8>),
    /// The client said goodbye, or sent something we cannot answer.
    Close,
}

pub fn handle(frame: &[u8], store: &Mutex<CardStore>, log: &Log) -> Outcome {
    let command = u16_at(frame, 4);
    let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
    let out = match command {
        0x0064 => reply(0x0065, 0x20),
        0x0066 => return Outcome::Close,
        // Lookup, in its two generations: -1 tells the game the card is
        // new, and it follows up with a registration.
        0x0004 | 0x000F => {
            let Some(luid) = luid_of(frame) else { return Outcome::Close };
            let id = store.lookup(&luid).unwrap_or(-1);
            log.line(&format!("aimedb lookup {} -> {id}", hex(&luid)));
            let mut out = reply(if command == 0x0004 { 0x0006 } else { 0x0010 }, 0x130);
            out[0x20..0x24].copy_from_slice(&id.to_le_bytes());
            out
        }
        0x0005 | 0x000D => {
            let Some(luid) = luid_of(frame) else { return Outcome::Close };
            let mut out = reply(0x0006, 0x30);
            match store.register(luid) {
                Ok(id) => {
                    log.line(&format!("aimedb register {} -> {id}", hex(&luid)));
                    out[0x20..0x24].copy_from_slice(&id.to_le_bytes());
                }
                Err(e) => {
                    log.line(&format!("aimedb register {} failed: {e}", hex(&luid)));
                    out[8..10].copy_from_slice(&0u16.to_le_bytes());
                }
            }
            out
        }
        // FeliCa cards are not emulated: report "no such card".
        0x0001 => reply(0x0003, 0x30),
        0x0011 => {
            let mut out = reply(0x0012, 0x140);
            out[0x20..0x24].copy_from_slice(&(-1i32).to_le_bytes());
            out[0x24..0x2C].fill(0xFF);
            out
        }
        // Play log and campaign list: acknowledged, nothing stored.
        0x0009 => reply(0x000A, 0x20),
        0x000B => reply(0x000C, 0x200),
        other => {
            log.line(&format!("aimedb: unknown command {other:#06x}, {} bytes", frame.len()));
            return Outcome::Close;
        }
    };
    Outcome::Reply(out)
}

fn crypt(data: &mut [u8], encrypt: bool) {
    let cipher = Aes128::new(KEY.into());
    for block in data.chunks_exact_mut(16) {
        let mut b: [u8; 16] = block.try_into().expect("chunk is 16 bytes");
        if encrypt {
            cipher.encrypt_block((&mut b).into());
        } else {
            cipher.decrypt_block((&mut b).into());
        }
        block.copy_from_slice(&b);
    }
}

pub fn encrypt(mut frame: Vec<u8>) -> Vec<u8> {
    crypt(&mut frame, true);
    frame
}

fn connection(mut stream: TcpStream, store: &Mutex<CardStore>, log: &Log) -> std::io::Result<()> {
    // The daemon keeps the connection only for one short exchange.
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    loop {
        let mut frame = vec![0u8; 16];
        match stream.read_exact(&mut frame) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        crypt(&mut frame, false);
        let length = u16_at(&frame, 6) as usize;
        if u16_at(&frame, 0) != MAGIC || length < HEADER || length > MAX_FRAME || length % 16 != 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not an aimedb frame"));
        }
        frame.resize(length, 0);
        stream.read_exact(&mut frame[16..])?;
        crypt(&mut frame[16..], false);
        match handle(&frame, store, log) {
            Outcome::Reply(out) => stream.write_all(&encrypt(out))?,
            Outcome::Close => return Ok(()),
        }
    }
}

/// Serves connections until `stop` is set (polled, so no wake-up needed).
pub fn serve(listener: TcpListener, store: Arc<Mutex<CardStore>>, log: Log, stop: Arc<std::sync::atomic::AtomicBool>) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        };
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let (store, log) = (store.clone(), log.clone());
        // One short-lived thread per connection: there is a single local
        // client, and it must not be able to stall the accept loop.
        let _ = std::thread::Builder::new().name("aimedb-conn".into()).spawn(move || {
            if let Err(e) = connection(stream, &store, &log) {
                log.line(&format!("aimedb connection ended: {e}"));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(command: u16, length: usize, luid: Option<Luid>) -> Vec<u8> {
        let mut frame = reply(command, length);
        frame[8..10].fill(0);
        if let Some(luid) = luid {
            frame[HEADER..HEADER + 10].copy_from_slice(&luid);
        }
        frame
    }

    fn reply_of(outcome: Outcome) -> Vec<u8> {
        match outcome {
            Outcome::Reply(r) => r,
            Outcome::Close => panic!("expected a reply"),
        }
    }

    fn id_in(frame: &[u8]) -> i32 {
        i32::from_le_bytes(frame[0x20..0x24].try_into().unwrap())
    }

    #[test]
    fn lookup_register_lookup() {
        let store = Mutex::new(CardStore::in_memory());
        let log = Log::disabled();
        let card: Luid = [0x01, 0x23, 0x45, 0x67, 0x89, 0x01, 0x23, 0x45, 0x67, 0x89];

        let hello = reply_of(handle(&request(0x0064, 0x20, None), &store, &log));
        assert_eq!((u16_at(&hello, 4), hello.len(), u16_at(&hello, 8)), (0x0065, 0x20, 1));

        let unknown = reply_of(handle(&request(0x000F, 0x30, Some(card)), &store, &log));
        assert_eq!((u16_at(&unknown, 4), unknown.len(), id_in(&unknown)), (0x0010, 0x130, -1));

        let registered = reply_of(handle(&request(0x0005, 0x30, Some(card)), &store, &log));
        assert_eq!((u16_at(&registered, 4), id_in(&registered)), (0x0006, FIRST_ID));
        // Registering twice keeps the id; a second card gets the next one.
        assert_eq!(id_in(&reply_of(handle(&request(0x000D, 0x30, Some(card)), &store, &log))), FIRST_ID);
        assert_eq!(id_in(&reply_of(handle(&request(0x0005, 0x30, Some([9; 10])), &store, &log))), FIRST_ID + 1);

        let known = reply_of(handle(&request(0x0004, 0x30, Some(card)), &store, &log));
        assert_eq!((u16_at(&known, 4), id_in(&known)), (0x0006, FIRST_ID));

        assert_eq!(handle(&request(0x0066, 0x20, None), &store, &log), Outcome::Close);
        assert_eq!(handle(&request(0x7777, 0x20, None), &store, &log), Outcome::Close);
        assert_eq!(handle(&request(0x0004, 0x20, None), &store, &log), Outcome::Close, "lookup without a card");
    }

    #[test]
    fn cards_persist() {
        let dir = std::env::temp_dir().join(format!("revlink-cards-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cards.txt");
        let mut store = CardStore::open(&path);
        let id = store.register([7; 10]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{} {id}\n", "07".repeat(10)));
        std::fs::write(&path, format!("{} {id}\ngarbage line\n{} 77\n", "07".repeat(10), "08".repeat(10))).unwrap();
        let mut reopened = CardStore::open(&path);
        assert_eq!(reopened.lookup(&[7; 10]), Some(id));
        assert_eq!(reopened.lookup(&[8; 10]), Some(77));
        assert_eq!(reopened.register([9; 10]).unwrap(), id.max(77) + 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cipher_round_trip() {
        let plain = request(0x0064, 0x20, None);
        let sealed = encrypt(plain.clone());
        assert_ne!(sealed, plain);
        let mut opened = sealed;
        crypt(&mut opened, false);
        assert_eq!(opened, plain);
        // Known answer for AES-128-ECB with this key over a zero block,
        // so a wrong key or mode cannot pass unnoticed.
        assert_eq!(hex(&encrypt(vec![0; 16])), "44b51c1c420ebd7b8e5ab17907945192");
    }
}
