//! Wire protocol between revlink clients and a lobby server.
//!
//! * Control channel: TCP, one JSON object per line ([`ClientMsg`] /
//!   [`ServerMsg`]).
//! * Data channel: UDP on the same port, compact binary [`Packet`]s used for
//!   endpoint discovery, hole punching, direct peer traffic and the relay
//!   fallback.
//!
//! Neither channel is encrypted in protocol version 1. The per-room key only
//! lets peers discard stray datagrams; it is not a security boundary.

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// 2: drop-in rooms (an older client would join one with a two-player bridge).
pub const PROTOCOL_VERSION: u32 = 2;
pub const DEFAULT_PORT: u16 = 27480;

/// Longest accepted control line, in bytes.
pub const MAX_LINE: usize = 16 * 1024;
/// Largest game payload carried in one datagram.
pub const MAX_PAYLOAD: usize = 1400;
pub const MAX_NICKNAME: usize = 24;
pub const MAX_ROOM_NAME: usize = 48;
pub const MAX_CHAT: usize = 400;
pub const MAX_ROOM_PLAYERS: u8 = 16;

pub type ClientId = u32;
pub type RoomId = u32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Must be the first message on a connection.
    Hello { protocol: u32, nickname: String, password: Option<String> },
    ListRooms,
    CreateRoom {
        name: String,
        game_id: String,
        game_name: String,
        max_players: u8,
        password: Option<String>,
        /// A drop-in room is playing from the start: players join (and
        /// leave) while the others play, and the room outlives its host.
        #[serde(default)]
        drop_in: bool,
    },
    JoinRoom { room: RoomId, password: Option<String> },
    LeaveRoom,
    SetReady { ready: bool },
    /// Host only; requires every member to be ready.
    StartMatch,
    /// Host only; reopens the room and clears every ready flag.
    EndMatch,
    Chat { text: String },
    Ping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome { client_id: ClientId, server_name: String, udp_token: u64 },
    Error { code: ErrorCode, message: String },
    RoomList { rooms: Vec<RoomSummary> },
    /// Full state of the room the client is in; resent on every change.
    Room { room: RoomInfo },
    LeftRoom { reason: LeaveReason },
    Chat { from: ClientId, nickname: String, text: String },
    Pong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadProtocol,
    BadPassword,
    BadRequest,
    ServerFull,
    RoomNotFound,
    RoomFull,
    AlreadyInRoom,
    NotInRoom,
    NotHost,
    NotReady,
    MatchInProgress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaveReason {
    Left,
    /// The host left, which closes the room.
    RoomClosed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomSummary {
    pub id: RoomId,
    pub name: String,
    pub game_id: String,
    pub game_name: String,
    pub host_nickname: String,
    pub players: u8,
    pub max_players: u8,
    pub has_password: bool,
    pub started: bool,
    #[serde(default)]
    pub drop_in: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomInfo {
    pub id: RoomId,
    pub name: String,
    pub game_id: String,
    pub game_name: String,
    pub max_players: u8,
    pub has_password: bool,
    pub host: ClientId,
    pub started: bool,
    #[serde(default)]
    pub drop_in: bool,
    /// Tags direct peer-to-peer datagrams of this room.
    pub key: u64,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub client_id: ClientId,
    pub nickname: String,
    /// Stable seat number within the room; determines the virtual LAN
    /// address handed to the game.
    pub slot: u8,
    pub ready: bool,
    /// Public UDP endpoint as observed by the server, once registered.
    pub endpoint: Option<SocketAddr>,
}

pub fn encode_line<T: Serialize>(msg: &T) -> String {
    let mut s = serde_json::to_string(msg).expect("protocol messages always serialize");
    s.push('\n');
    s
}

pub fn decode_line<'a, T: Deserialize<'a>>(line: &'a str) -> Result<T, serde_json::Error> {
    serde_json::from_str(line.trim_end())
}

/// Destination id meaning "every other member of my room".
pub const BROADCAST: ClientId = u32::MAX;

const MAGIC: u8 = 0x7E;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet<'a> {
    /// Client to server: ties this UDP endpoint to a control connection.
    Register { token: u64 },
    /// Server to client: registration acknowledged.
    Registered,
    /// Client to server: forward `payload` to `dst` (or [`BROADCAST`]).
    Relay { token: u64, dst: ClientId, payload: &'a [u8] },
    /// Server to client: relayed payload from `src`.
    Relayed { src: ClientId, payload: &'a [u8] },
    /// Peer to peer: opens and keeps alive the NAT mapping.
    Punch { key: u64, src: ClientId },
    PunchAck { key: u64, src: ClientId },
    /// Peer to peer payload.
    Direct { key: u64, src: ClientId, payload: &'a [u8] },
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PacketError {
    #[error("datagram is not a revlink packet")]
    BadMagic,
    #[error("unknown packet type {0}")]
    UnknownType(u8),
    #[error("truncated packet")]
    Truncated,
    #[error("payload exceeds {MAX_PAYLOAD} bytes")]
    TooLarge,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], PacketError> {
        let (head, rest) = self.0.split_first_chunk::<N>().ok_or(PacketError::Truncated)?;
        self.0 = rest;
        Ok(*head)
    }
    fn u64(&mut self) -> Result<u64, PacketError> {
        self.take().map(u64::from_be_bytes)
    }
    fn u32(&mut self) -> Result<u32, PacketError> {
        self.take().map(u32::from_be_bytes)
    }
    fn payload(self) -> Result<&'a [u8], PacketError> {
        if self.0.len() > MAX_PAYLOAD { Err(PacketError::TooLarge) } else { Ok(self.0) }
    }
}

impl<'a> Packet<'a> {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.push(MAGIC);
        match *self {
            Packet::Register { token } => {
                out.push(1);
                out.extend(token.to_be_bytes());
            }
            Packet::Registered => out.push(2),
            Packet::Relay { token, dst, payload } => {
                out.push(3);
                out.extend(token.to_be_bytes());
                out.extend(dst.to_be_bytes());
                out.extend(payload);
            }
            Packet::Relayed { src, payload } => {
                out.push(4);
                out.extend(src.to_be_bytes());
                out.extend(payload);
            }
            Packet::Punch { key, src } => {
                out.push(5);
                out.extend(key.to_be_bytes());
                out.extend(src.to_be_bytes());
            }
            Packet::PunchAck { key, src } => {
                out.push(6);
                out.extend(key.to_be_bytes());
                out.extend(src.to_be_bytes());
            }
            Packet::Direct { key, src, payload } => {
                out.push(7);
                out.extend(key.to_be_bytes());
                out.extend(src.to_be_bytes());
                out.extend(payload);
            }
        }
        out
    }

    pub fn decode(buf: &'a [u8]) -> Result<Self, PacketError> {
        let mut r = Reader(buf);
        let [magic, kind] = r.take()?;
        if magic != MAGIC {
            return Err(PacketError::BadMagic);
        }
        Ok(match kind {
            1 => Packet::Register { token: r.u64()? },
            2 => Packet::Registered,
            3 => Packet::Relay { token: r.u64()?, dst: r.u32()?, payload: r.payload()? },
            4 => Packet::Relayed { src: r.u32()?, payload: r.payload()? },
            5 => Packet::Punch { key: r.u64()?, src: r.u32()? },
            6 => Packet::PunchAck { key: r.u64()?, src: r.u32()? },
            7 => Packet::Direct { key: r.u64()?, src: r.u32()?, payload: r.payload()? },
            other => return Err(PacketError::UnknownType(other)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_round_trip() {
        let payload = [9u8, 8, 7];
        let all = [
            Packet::Register { token: u64::MAX - 3 },
            Packet::Registered,
            Packet::Relay { token: 5, dst: BROADCAST, payload: &payload },
            Packet::Relayed { src: 77, payload: &[] },
            Packet::Punch { key: 1, src: 2 },
            Packet::PunchAck { key: 3, src: 4 },
            Packet::Direct { key: 0xDEAD_BEEF_0000_0001, src: 6, payload: &payload },
        ];
        for p in all {
            assert_eq!(Packet::decode(&p.encode()), Ok(p));
        }
    }

    #[test]
    fn rejects_malformed_packets() {
        assert_eq!(Packet::decode(&[]), Err(PacketError::Truncated));
        assert_eq!(Packet::decode(&[0x00, 1]), Err(PacketError::BadMagic));
        assert_eq!(Packet::decode(&[MAGIC, 200]), Err(PacketError::UnknownType(200)));
        assert_eq!(Packet::decode(&[MAGIC, 1, 0, 0]), Err(PacketError::Truncated));
        let mut big = Packet::Relayed { src: 1, payload: &[] }.encode();
        big.extend(std::iter::repeat_n(0, MAX_PAYLOAD + 1));
        assert_eq!(Packet::decode(&big), Err(PacketError::TooLarge));
    }

    #[test]
    fn control_messages_round_trip() {
        let msg = ClientMsg::CreateRoom {
            name: "Akina".into(),
            game_id: "IDZv2".into(),
            game_name: "Initial D Zero".into(),
            max_players: 4,
            password: None,
            drop_in: true,
        };
        let line = encode_line(&msg);
        assert!(line.ends_with('\n') && !line.trim_end().contains('\n'));
        assert_eq!(decode_line::<ClientMsg>(&line).unwrap(), msg);
        assert!(line.contains("\"type\":\"create_room\""));
        assert!(decode_line::<ClientMsg>("{\"type\":\"nope\"}").is_err());
    }
}
