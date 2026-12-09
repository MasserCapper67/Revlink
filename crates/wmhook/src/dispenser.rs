//! The card dispenser the game expects on the I/O board's serial line.
//!
//! Frames, as the game's own parser reads them: `02`, command byte, length
//! (two bytes, big endian), data, a check byte (the low byte of the sum of
//! the command, length and data bytes), `03`. The game sends a request and
//! waits for a frame back; this answers with "ready, no faults".

use std::collections::VecDeque;

const STX: u8 = 0x02;
const ETX: u8 = 0x03;

/// First status byte: 0x20 is the base; bit 3 means cards are in stock
/// (without it the game reports the vendor as sold out); bits 2, 4 and 6
/// would mean a fault.
const STATUS_READY: u8 = 0x28;

pub struct Dispenser {
    pending: Vec<u8>,
    outgoing: VecDeque<u8>,
    /// What the game asked, for the log.
    pub seen: Vec<String>,
}

/// Builds a frame in the dispenser's format.
pub fn frame(command: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![STX, command, (data.len() >> 8) as u8, data.len() as u8];
    out.extend_from_slice(data);
    let sum = out[1..].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    out.push(sum);
    out.push(ETX);
    out
}

impl Dispenser {
    pub fn new() -> Dispenser {
        Dispenser { pending: Vec::new(), outgoing: VecDeque::new(), seen: Vec::new() }
    }

    /// Bytes the game wrote to the line.
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == STX && self.pending.is_empty() {
                self.pending.push(byte);
                continue;
            }
            if self.pending.is_empty() {
                continue;
            }
            self.pending.push(byte);
            // STX, command, length (2), data, check, ETX
            if self.pending.len() >= 4 {
                let length = ((self.pending[2] as usize) << 8) | self.pending[3] as usize;
                if self.pending.len() == 4 + length + 2 {
                    let request = std::mem::take(&mut self.pending);
                    self.answer(&request);
                }
            }
        }
    }

    fn answer(&mut self, request: &[u8]) {
        let command = request[1];
        let data = &request[4..request.len() - 2];
        self.seen.push(format!("dispenser request {:?} ({command:#04x}) data {data:02x?}", command as char));
        let reply = match command {
            // Status: first byte 1 = answer follows; second a flag byte
            // (bits 2, 4 and 6 mean a fault; see `STATUS_READY`); then two state
            // codes (0 = idle).
            0x32 => Some(frame(0x32, &[0x31, STATUS_READY, 0x30, 0x30])),
            // Reset / initialise: one byte, '1' = done ('0' is the failure code).
            0x30 => Some(frame(0x30, &[0x31])),
            _ => None,
        };
        if let Some(reply) = reply {
            self.outgoing.extend(reply);
        }
    }

    /// Up to `max` bytes for the game to read.
    pub fn read(&mut self, max: usize) -> Vec<u8> {
        let count = max.min(self.outgoing.len());
        self.outgoing.drain(..count).collect()
    }
}

impl Default for Dispenser {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_match_what_the_game_sends() {
        // The game's own status request, seen on the wire.
        assert_eq!(frame(0x32, &[0, 0][..0]), vec![0x02, 0x32, 0x00, 0x00, 0x32, 0x03]);
    }

    #[test]
    fn a_status_request_gets_a_status_reply() {
        let mut dispenser = Dispenser::new();
        dispenser.write(&[0x02, 0x32, 0x00, 0x00, 0x32, 0x03]);
        let reply = dispenser.read(256);
        assert_eq!(reply, frame(0x32, &[0x31, STATUS_READY, 0x30, 0x30]));
        assert!(dispenser.read(256).is_empty());
    }

    #[test]
    fn requests_split_across_writes_are_reassembled() {
        let mut dispenser = Dispenser::new();
        dispenser.write(&[0x02, 0x32]);
        dispenser.write(&[0x00, 0x00, 0x32, 0x03]);
        assert!(!dispenser.read(256).is_empty());
    }
}
