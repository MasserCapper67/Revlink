//! A JVS (JAMMA Video Standard) I/O board, as the game's I/O library sees it
//! over a serial line. The protocol is the public arcade standard: frames
//! of `E0, node, length, data..., checksum` with `D0` escaping, and the host
//! reads the board's identity, features and inputs with numbered commands.
//!
//! This is the board's side only: bytes the game sent go in, the frames
//! the board answers with come out. Inputs read as "nothing pressed".

const SYNC: u8 = 0xE0;
const ESCAPE: u8 = 0xD0;

const STATUS_OK: u8 = 1;
const STATUS_UNKNOWN_COMMAND: u8 = 2;
const STATUS_BAD_SUM: u8 = 3;
const REPORT_OK: u8 = 1;

/// What the board announces about itself.
pub struct Identity {
    pub name: &'static str,
    /// (players, buttons per player)
    pub switches: (u8, u8),
    pub coin_slots: u8,
    pub analog_channels: u8,
    pub outputs: u8,
    /// Analog channel values (16 bits each, sent most significant byte first).
    pub analog: [u16; 8],
}

pub const CYBER_LEAD: Identity = Identity { name: "I/O CYBER LEAD;Ver1.00;JPN", switches: (2, 16), coin_slots: 2, analog_channels: 8, outputs: 20, analog: [0x8700, 0, 0, 0, 0, 0, 0, 0] };

/// What the cabinet's controls read right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    /// The system byte in front of the player switches (bit 7 = test).
    pub system: u8,
    /// Player 1 switch bytes.
    pub switches: [u8; 2],
    /// Analog channels, 16 bits each.
    pub analog: [u16; 8],
}

impl Inputs {
    /// Reads `key=value` words: `sys=80`, `sw=4000` (hex bytes of the player
    /// switches) and `an=8000,ffff,0` (hex channels). Unknown words are
    /// ignored, so a half-written file does no harm.
    pub fn parse(text: &str, start: Inputs) -> Inputs {
        let mut inputs = start;
        for word in text.split_whitespace() {
            let Some((key, value)) = word.split_once('=') else { continue };
            match key {
                "sys" => inputs.system = u8::from_str_radix(value, 16).unwrap_or(inputs.system),
                "sw" => {
                    if let Ok(bits) = u16::from_str_radix(value, 16) {
                        inputs.switches = bits.to_be_bytes();
                    }
                }
                "an" => {
                    for (slot, part) in inputs.analog.iter_mut().zip(value.split(',')) {
                        if let Ok(channel) = u16::from_str_radix(part, 16) {
                            *slot = channel;
                        }
                    }
                }
                _ => {}
            }
        }
        inputs
    }
}

pub struct Board {
    /// The controls, as the next poll will report them.
    pub inputs: Inputs,
    identity: Identity,
    address: Option<u8>,
    frame: Vec<u8>,
    in_frame: bool,
    escaped: bool,
    /// Human-readable record of each command seen, for the log.
    pub seen: Vec<String>,
}

impl Board {
    pub fn new(identity: Identity) -> Board {
        let inputs = Inputs { analog: identity.analog, ..Inputs::default() };
        Board { inputs, identity, address: None, frame: Vec::new(), in_frame: false, escaped: false, seen: Vec::new() }
    }

    /// Feeds bytes from the game; returns the frames to send back.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut replies = Vec::new();
        for &byte in bytes {
            if byte == SYNC {
                self.frame.clear();
                self.in_frame = true;
                self.escaped = false;
                continue;
            }
            if !self.in_frame {
                continue;
            }
            let byte = if self.escaped {
                self.escaped = false;
                byte.wrapping_add(1)
            } else if byte == ESCAPE {
                self.escaped = true;
                continue;
            } else {
                byte
            };
            self.frame.push(byte);
            // node, length, then `length` more bytes (data and checksum)
            if self.frame.len() >= 2 && self.frame.len() == 2 + self.frame[1] as usize {
                self.in_frame = false;
                let frame = std::mem::take(&mut self.frame);
                if let Some(reply) = self.handle(&frame) {
                    replies.push(reply);
                }
            }
        }
        replies
    }

    fn handle(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        let node = frame[0];
        let (&checksum, body) = frame.split_last()?;
        let sum = body.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        let mine = node == 0xFF || Some(node) == self.address;
        if !mine {
            return None;
        }
        if sum != checksum {
            return Some(encode(STATUS_BAD_SUM, &[]));
        }
        let data = &frame[2..frame.len() - 1];
        let mut report = Vec::new();
        let mut status = STATUS_OK;
        let mut at = 0;
        let mut broadcast_only = false;
        while at < data.len() {
            let command = data[at];
            let arguments = &data[at + 1..];
            let (used, ok) = match command {
                0xF0 => {
                    self.address = None;
                    broadcast_only = true;
                    (1, true)
                }
                0xF1 => {
                    self.address = arguments.first().copied();
                    report.push(REPORT_OK);
                    (1, true)
                }
                0x10 => {
                    report.push(REPORT_OK);
                    report.extend_from_slice(self.identity.name.as_bytes());
                    report.push(0);
                    (0, true)
                }
                0x11 => {
                    report.extend_from_slice(&[REPORT_OK, 0x13]);
                    (0, true)
                }
                0x12 => {
                    report.extend_from_slice(&[REPORT_OK, 0x30]);
                    (0, true)
                }
                0x13 => {
                    report.extend_from_slice(&[REPORT_OK, 0x10]);
                    (0, true)
                }
                0x14 => {
                    let i = &self.identity;
                    report.push(REPORT_OK);
                    report.extend_from_slice(&[0x01, i.switches.0, i.switches.1, 0]);
                    report.extend_from_slice(&[0x02, i.coin_slots, 0, 0]);
                    report.extend_from_slice(&[0x03, i.analog_channels, 16, 0]);
                    report.extend_from_slice(&[0x12, i.outputs, 0, 0]);
                    report.push(0);
                    (0, true)
                }
                0x15 => {
                    report.push(REPORT_OK);
                    (1, true)
                }
                0x20 => {
                    let players = arguments.first().copied().unwrap_or(0) as usize;
                    let bytes = arguments.get(1).copied().unwrap_or(0) as usize;
                    report.push(REPORT_OK);
                    report.push(self.inputs.system);
                    for index in 0..players * bytes {
                        // Only player 1 has controls.
                        report.push(if index < bytes { self.inputs.switches.get(index).copied().unwrap_or(0) } else { 0 });
                    }
                    (2, true)
                }
                0x21 => {
                    let slots = arguments.first().copied().unwrap_or(0) as usize;
                    report.push(REPORT_OK);
                    report.extend(std::iter::repeat_n(0, slots * 2));
                    (1, true)
                }
                0x22 => {
                    let channels = arguments.first().copied().unwrap_or(0) as usize;
                    report.push(REPORT_OK);
                    for channel in 0..channels {
                        let value = self.inputs.analog.get(channel).copied().unwrap_or(0);
                        report.extend_from_slice(&value.to_be_bytes());
                    }
                    (1, true)
                }
                0x30 | 0x31 => {
                    report.push(REPORT_OK);
                    (3, true)
                }
                0x32 => {
                    let count = arguments.first().copied().unwrap_or(0) as usize;
                    report.push(REPORT_OK);
                    (1 + count, true)
                }
                // Vendor extension (sub-command, two arguments), sent with every
                // poll; accepted with a plain "ok" report.
                0x70 if arguments.first() == Some(&0x15) && arguments.len() >= 3 => {
                    report.push(REPORT_OK);
                    (3, true)
                }
                other => {
                    self.seen.push(format!("unknown JVS command {other:#04x}, data {:02x?}", &data[at..data.len().min(at + 24)]));
                    status = STATUS_UNKNOWN_COMMAND;
                    (data.len(), false)
                }
            };
            if ok {
                self.seen.push(format!("JVS command {command:#04x} args {:02x?}", &arguments[..used.min(arguments.len())]));
            }
            at += 1 + used;
        }
        if broadcast_only && report.is_empty() {
            return None;
        }
        Some(encode(status, &report))
    }
}

/// Builds a frame to the host (node 0): sync, node, length, status, report, checksum.
pub fn encode(status: u8, report: &[u8]) -> Vec<u8> {
    let mut body = vec![0x00, (report.len() + 2) as u8, status];
    body.extend_from_slice(report);
    let checksum = body.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    body.push(checksum);
    let mut frame = vec![SYNC];
    for byte in body {
        if byte == SYNC || byte == ESCAPE {
            frame.push(ESCAPE);
            frame.push(byte.wrapping_sub(1));
        } else {
            frame.push(byte);
        }
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(node: u8, data: &[u8]) -> Vec<u8> {
        let mut body = vec![node, (data.len() + 1) as u8];
        body.extend_from_slice(data);
        let sum = body.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        body.push(sum);
        let mut out = vec![SYNC];
        for b in body {
            if b == SYNC || b == ESCAPE {
                out.extend_from_slice(&[ESCAPE, b.wrapping_sub(1)]);
            } else {
                out.push(b);
            }
        }
        out
    }

    #[test]
    fn reset_is_silent_and_address_assignment_is_acknowledged() {
        let mut board = Board::new(CYBER_LEAD);
        assert!(board.feed(&request(0xFF, &[0xF0, 0xD9])).is_empty());
        let reply = board.feed(&request(0xFF, &[0xF1, 0x01]));
        assert_eq!(reply, vec![encode(STATUS_OK, &[REPORT_OK])]);
    }

    #[test]
    fn identity_is_read_once_addressed() {
        let mut board = Board::new(CYBER_LEAD);
        board.feed(&request(0xFF, &[0xF1, 0x01]));
        let reply = board.feed(&request(0x01, &[0x10]));
        assert_eq!(reply.len(), 1);
        let text = String::from_utf8_lossy(&reply[0]);
        assert!(text.contains("I/O CYBER LEAD"));
        assert!(board.feed(&request(0x02, &[0x10])).is_empty(), "other nodes are not ours");
    }

    #[test]
    fn inputs_read_as_unpressed_with_the_requested_sizes() {
        let mut board = Board::new(CYBER_LEAD);
        board.feed(&request(0xFF, &[0xF1, 0x01]));
        let reply = board.feed(&request(0x01, &[0x20, 0x02, 0x02, 0x21, 0x02]));
        // status, [report, test byte, 4 switch bytes], [report, 4 coin bytes]
        assert_eq!(reply, vec![encode(STATUS_OK, &[1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0])]);
    }

    #[test]
    fn a_bad_checksum_is_reported() {
        let mut board = Board::new(CYBER_LEAD);
        let mut bad = request(0xFF, &[0x10]);
        let last = bad.len() - 1;
        bad[last] = bad[last].wrapping_add(1);
        assert_eq!(board.feed(&bad), vec![encode(STATUS_BAD_SUM, &[])]);
    }

    #[test]
    fn frames_split_across_reads_are_reassembled() {
        let mut board = Board::new(CYBER_LEAD);
        let frame = request(0xFF, &[0xF1, 0x01]);
        let (a, b) = frame.split_at(3);
        assert!(board.feed(a).is_empty());
        assert_eq!(board.feed(b).len(), 1);
    }

    #[test]
    fn inputs_parse_and_reach_the_reports() {
        let inputs = Inputs::parse("sys=80 sw=4002 an=8000,ffff junk nothing=1", Inputs::default());
        assert_eq!(inputs.system, 0x80);
        assert_eq!(inputs.switches, [0x40, 0x02]);
        assert_eq!(&inputs.analog[..3], &[0x8000, 0xFFFF, 0]);
        // A bad value keeps what was there.
        assert_eq!(Inputs::parse("sys=zz", inputs).system, 0x80);
    }
}
