//! The "Wangan terminal": the shop's second computer that the game talks to
//! over multicast UDP (225.0.0.1:50765) while it boots and between plays.
//!
//! A packet is a 2-byte kind, a 16-bit little-endian length of everything
//! after those four header bytes, a protobuf-style message, and a CRC-32
//! (the MPEG-2 variant: polynomial 0x04C11DB7, initial value 0xFFFFFFFF, no
//! reflection, no final xor) over all the preceding bytes, stored
//! big-endian. The game's own announcement (kind `00 00`, role 5, its dongle
//! serial) was captured from a running game and verified against that CRC;
//! the terminal's answers (kind `01 04`, role 3) follow the same layout.

/// CRC-32/MPEG-2.
pub fn crc32_mpeg2(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04C1_1DB7 } else { crc << 1 };
        }
    }
    crc
}

fn varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A varint field (`field` < 16, wire type 0).
fn field(out: &mut Vec<u8>, number: u32, value: u64) {
    varint(out, u64::from(number) << 3);
    varint(out, value);
}

/// A length-delimited field (wire type 2).
fn nested(out: &mut Vec<u8>, number: u32, body: &[u8]) {
    varint(out, (u64::from(number) << 3) | 2);
    varint(out, body.len() as u64);
    out.extend_from_slice(body);
}

/// What the terminal reports.
/// Where the terminal's packets come from. `127.0.0.2` is left to the room
/// bridge, which delivers the other player's cabinet from there.
pub const TERMINAL_ADDRESS: [u8; 4] = [127, 0, 0, 3];

/// The cabinet link's multicast group and port.
pub const LINK_GROUP: [u8; 4] = [225, 0, 0, 1];
pub const LINK_PORT: u16 = 50765;

/// A datagram for the room bridge: `TL`, the port it is meant for on the
/// other side (big endian) and the payload.
pub fn bridge_datagram(port: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(b"TL");
    out.extend_from_slice(&port.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Whether a packet the game sent to `address:port` belongs to the cabinet
/// link and was sent by a cabinet (nodes 0 to 3). The terminal (node 4)
/// belongs to each machine alone.
pub fn is_cabinet_link_packet(address: [u8; 4], port: u16, payload: &[u8]) -> bool {
    address == LINK_GROUP && port == LINK_PORT && payload.len() >= 4 && payload[1] < 4
}

pub struct Terminal<'a> {
    /// Twelve digits, shown on the game's boot screen.
    pub serial: &'a str,
    /// Seconds since the Unix epoch, for the long status record.
    pub clock: u64,
    /// The node number in the packet header's second byte; a drive cabinet
    /// uses 0, so the terminal needs another.
    pub node: u8,
    /// The board number in the identity record (a drive cabinet with board
    /// ID 1 sends 0).
    pub board: u8,
}

fn frame(header: [u8; 2], body: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(body.len() + 8);
    packet.extend_from_slice(&header);
    packet.extend_from_slice(&((body.len() + 4) as u16).to_le_bytes());
    packet.extend_from_slice(body);
    let crc = crc32_mpeg2(&packet);
    packet.extend_from_slice(&crc.to_be_bytes());
    packet
}

impl Terminal<'_> {
    /// The terminal's presence announcement (`long` adds the status record
    /// the terminal sends every other time).
    pub fn packet(&self, counter: u32, long: bool) -> Vec<u8> {
        let mut body = Vec::new();

        let mut header = Vec::new();
        nested(&mut header, 1, &[]);
        for number in 2..=10 {
            field(&mut header, number, if number == 2 { 4 } else { 0 });
        }
        nested(&mut body, 2, &header);
        nested(&mut body, 3, &[0x5A, 0x00]);

        let mut identity = Vec::new();
        field(&mut identity, 1, u64::from(counter));
        nested(&mut identity, 2, self.serial.as_bytes());
        field(&mut identity, 3, u64::from(self.board));
        field(&mut identity, 6, std::env::var("REVLINK_TERMINAL_STATE").ok().and_then(|v| v.parse().ok()).unwrap_or(1)); // study aid: still being worked out
        nested(&mut body, 5, &identity);

        if long {
            let mut status = Vec::new();
            for (number, value) in [(1, 1), (2, 3), (3, 2), (4, 2), (5, 4), (6, 1), (7, 1), (8, 0), (9, 0), (10, 2)] {
                field(&mut status, number, value);
            }
            for number in 11..=18 {
                field(&mut status, number, 0x60);
            }
            // The event mode: the game compares it with its own setting
            // (0 when no event runs) before it accepts the terminal.
            field(&mut status, 19, 0);
            field(&mut status, 20, self.clock);
            field(&mut status, 21, 4);
            field(&mut status, 22, 0x24);
            field(&mut status, 23, 0);
            nested(&mut body, 8, &status);
        }

        let mut flags = Vec::new();
        for (number, value) in [(1, 1), (2, 1), (3, 0), (4, 0)] {
            field(&mut flags, number, value);
        }
        nested(&mut body, 9, &flags);

        let mut version = Vec::new();
        for (number, value) in [(1, 100), (2, 2014), (3, 5), (4, 0), (5, 0)] {
            field(&mut version, number, value);
        }
        nested(&mut body, 10, &version);

        frame([0x00, self.node], &body)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bridge_datagrams_carry_the_port() {
        assert_eq!(super::bridge_datagram(50765, &[1, 2]), vec![b'T', b'L', 0xC6, 0x4D, 1, 2]);
    }

    #[test]
    fn only_cabinet_link_packets_are_shared() {
        use super::is_cabinet_link_packet as shared;
        let cabinet = [0, 1, 4, 0, 9];
        let terminal = [0, 4, 4, 0, 9];
        assert!(shared([225, 0, 0, 1], 50765, &cabinet));
        assert!(!shared([225, 0, 0, 1], 50765, &terminal));
        assert!(!shared([225, 0, 0, 1], 50766, &cabinet));
        assert!(!shared([192, 168, 0, 1], 50765, &cabinet));
        assert!(!shared([225, 0, 0, 1], 50765, &[0, 1]));
    }

    use super::*;

    /// The announcement the game was seen sending (role 5, counter 0x2D),
    /// with the CRC it carried.
    const GAME_PACKET: [u8; 68] = [
        0x00, 0x00, 0x40, 0x00, 0x12, 0x0E, 0x0A, 0x00, 0x10, 0x04, 0x18, 0x00, 0x20, 0x00, 0x28, 0x00, 0x30, 0x00, 0x38, 0x00, 0x1A, 0x00, 0x2A, 0x12, 0x08, 0x2D,
        0x12, 0x0C, b'2', b'8', b'5', b'0', b'0', b'3', b'5', b'0', b'0', b'0', b'0', b'1', 0x18, 0x00, 0x30, 0x05, 0x4A, 0x06, 0x08, 0x01, 0x10, 0x01, 0x18, 0x00,
        0x5A, 0x04, 0x08, 0x00, 0x10, 0x00, 0x62, 0x04, 0x08, 0x00, 0x12, 0x00, 0xD9, 0x57, 0xCF, 0x6C,
    ];

    #[test]
    fn crc_matches_the_captured_packet() {
        assert_eq!(crc32_mpeg2(&GAME_PACKET[..64]).to_be_bytes(), GAME_PACKET[64..]);
    }

    #[test]
    fn framing_matches_the_captured_packet() {
        // The body of the captured packet, framed again, gives the same bytes.
        assert_eq!(frame([0x00, 0x00], &GAME_PACKET[4..64]), GAME_PACKET);
    }

    #[test]
    fn terminal_packets_are_well_formed() {
        let terminal = Terminal { serial: "280811400001", clock: 1_700_000_000, node: 4, board: 4 };
        for long in [false, true] {
            let packet = terminal.packet(0x12, long);
            assert_eq!(&packet[..2], &[0x00, 0x04]);
            let length = u16::from_le_bytes([packet[2], packet[3]]) as usize;
            assert_eq!(length + 4, packet.len());
            let (body, crc) = packet.split_at(packet.len() - 4);
            assert_eq!(crc32_mpeg2(body).to_be_bytes(), crc);
            assert!(packet.windows(12).any(|w| w == b"280811400001"));
        }
        assert!(terminal.packet(1, true).len() > terminal.packet(1, false).len());
    }

    #[test]
    fn short_packet_is_seventy_nine_bytes() {
        // Same size as the terminal packets seen in the field.
        let terminal = Terminal { serial: "280811400001", clock: 0, node: 4, board: 4 };
        assert_eq!(terminal.packet(0x12, false).len(), 79);
    }
}

/// Starts the thread that plays the terminal: one packet every half
/// second, alternating short and long, to the multicast group the game
/// joined. The packets leave from port 50765 on the loopback interface (the
/// game joins the group there, see `winsock.rs`), as a real terminal's do.
#[cfg(windows)]
pub fn start(serial: String, node: u8, board: u8) {
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, INVALID_SOCKET, IP_MULTICAST_IF, IP_MULTICAST_LOOP, IP_MULTICAST_TTL, IPPROTO_IP, SO_REUSEADDR, SOCK_DGRAM, SOCKADDR, SOCKADDR_IN, SOL_SOCKET, WSADATA, WSAStartup, bind, sendto, setsockopt, socket,
    };
    let _ = std::thread::Builder::new().name("wmhook-terminal".into()).spawn(move || unsafe {
        use crate::hook::log;
        let mut data: WSADATA = std::mem::zeroed();
        WSAStartup(0x0202, &mut data);
        let handle = socket(AF_INET as i32, SOCK_DGRAM, 0);
        if handle == INVALID_SOCKET {
            log("terminal: cannot open a socket");
            return;
        }
        let option = |level: i32, name: i32, value: &[u8]| setsockopt(handle, level, name, value.as_ptr(), value.len() as i32);
        option(SOL_SOCKET, SO_REUSEADDR, &1u32.to_ne_bytes());
        let mut address: SOCKADDR_IN = std::mem::zeroed();
        address.sin_family = AF_INET;
        address.sin_port = 0;
        // A different loopback address, so the game sees another machine.
        address.sin_addr.S_un.S_addr = u32::from_ne_bytes(TERMINAL_ADDRESS);
        let bound = bind(handle, (&address as *const SOCKADDR_IN).cast::<SOCKADDR>(), size_of::<SOCKADDR_IN>() as i32);
        option(IPPROTO_IP, IP_MULTICAST_IF, &[127, 0, 0, 1]);
        option(IPPROTO_IP, IP_MULTICAST_LOOP, &1u32.to_ne_bytes());
        option(IPPROTO_IP, IP_MULTICAST_TTL, &1u32.to_ne_bytes());
        log(&format!("terminal: answering as {serial} (bind -> {bound})"));
        let mut group: SOCKADDR_IN = std::mem::zeroed();
        group.sin_family = AF_INET;
        group.sin_port = 50765u16.to_be();
        group.sin_addr.S_un.S_addr = u32::from_ne_bytes([225, 0, 0, 1]);
        // Where the game listens directly, for when multicast fails.
        let mut direct: SOCKADDR_IN = std::mem::zeroed();
        direct.sin_family = AF_INET;
        direct.sin_port = 50765u16.to_be();
        direct.sin_addr.S_un.S_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        // `REVLINK_TERMINAL_DIRECT=1` sends directly from the start (testing).
        let mut unicast = std::env::var("REVLINK_TERMINAL_DIRECT").is_ok_and(|v| v == "1");
        let mut counter = 1u32;
        loop {
            let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let terminal = Terminal { serial: &serial, clock, node, board };
            let packet = terminal.packet(counter, counter % 2 == 0);
            // Multicast over loopback, as a real terminal on the shop network
            // would be seen. Some Windows set-ups refuse it ("network
            // unreachable"); the game's own socket then still gets the same
            // packets sent to it directly (as the room bridge does).
            let target = if unicast { &direct } else { &group };
            let mut sent = sendto(handle, packet.as_ptr(), packet.len() as i32, 0, (target as *const SOCKADDR_IN).cast::<SOCKADDR>(), size_of::<SOCKADDR_IN>() as i32);
            let error = windows_sys::Win32::Networking::WinSock::WSAGetLastError();
            if sent < 0 && !unicast {
                unicast = true;
                log(&format!("terminal: multicast refused (error {error}); sending to 127.0.0.1:50765 instead"));
                sent = sendto(handle, packet.as_ptr(), packet.len() as i32, 0, (&direct as *const SOCKADDR_IN).cast::<SOCKADDR>(), size_of::<SOCKADDR_IN>() as i32);
            }
            if counter < 4 {
                log(&format!("terminal: sent {sent} of {} bytes (error {})", packet.len(), windows_sys::Win32::Networking::WinSock::WSAGetLastError()));
            }
            counter = counter % 120 + 1;
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}
