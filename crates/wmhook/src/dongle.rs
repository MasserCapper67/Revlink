//! The contents of the stand-in dongle. Platform independent so it can be
//! tested anywhere.

/// Size of the data area the game reads from the dongle.
pub const SIZE: usize = 0xD40;

/// Serial of a cabinet's dongle (12 digits) as the game reads it. The 6RR
/// build checks (found by reading its validator): digits 1-4 are `2850`;
/// digit 5 is the region (0 accepts any); digit 6 is 1, 3, 4 or 5; and
/// digits 7-12 as a number, divided by 10000, are 50 (a cabinet) or 99.
pub const SERIAL: &[u8; 12] = b"285003500001";

/// The serial in use: [`SERIAL`], or the 12 digits in `REVLINK_DONGLE_SERIAL`
/// (for trying the other cabinet modes).
pub fn serial() -> [u8; 12] {
    if let Ok(text) = std::env::var("REVLINK_DONGLE_SERIAL") {
        if let Ok(bytes) = <[u8; 12]>::try_from(text.as_bytes()) {
            return bytes;
        }
    }
    *SERIAL
}

/// Whether `serial` passes the game's own checks (see [`SERIAL`]).
pub fn serial_accepted(serial: &[u8; 12]) -> bool {
    let digits: Option<Vec<u32>> = serial.iter().map(|c| (*c as char).to_digit(10)).collect();
    let Some(d) = digits else { return false };
    let first_four = d[0] * 1000 + d[1] * 100 + d[2] * 10 + d[3];
    let group = d[6..].iter().fold(0, |n, x| n * 10 + x) / 10_000;
    first_four == 2850 && [1, 3, 4, 5].contains(&d[5]) && (group == 50 || group == 99)
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b))
}

/// Builds the dongle data area: a small header, then the serial at 0xD00
/// followed by a checksum and its complement at 0xD3E and 0xD3F.
pub fn image(serial: &[u8; 12]) -> [u8; SIZE] {
    let mut data = [0u8; SIZE];
    for base in [0x00usize, 0x10] {
        // Two identical records: 01 at +0x13 / +0x23, 0A, 04, then 3B 6B 40 87.
        data[base] = 0x01;
        data[base + 0x13] = 0x01;
        data[base + 0x17] = 0x0A;
        data[base + 0x1B] = 0x04;
        data[base + 0x1C..base + 0x20].copy_from_slice(&[0x3B, 0x6B, 0x40, 0x87]);
    }
    data[0x00] = 0x01;
    data[0xD00..0xD0C].copy_from_slice(serial);
    let sum = checksum(&data[0xD00..0xD00 + 62]);
    data[0xD3E] = sum;
    data[0xD3F] = sum ^ 0xFF;
    data
}

/// Copies up to `length` bytes starting at `offset` into `out`, clamped to
/// the data area. Returns how many bytes were copied.
pub fn read(data: &[u8; SIZE], offset: usize, length: usize, out: &mut [u8]) -> usize {
    let start = offset.min(SIZE);
    let count = length.min(SIZE - start).min(out.len());
    out[..count].copy_from_slice(&data[start..start + count]);
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_and_checksum_are_in_place() {
        let data = image(SERIAL);
        assert_eq!(&data[0xD00..0xD0C], SERIAL);
        assert_eq!(data[0xD3F], data[0xD3E] ^ 0xFF);
        assert_eq!(data[0xD3E], checksum(&data[0xD00..0xD00 + 62]));
    }

    #[test]
    fn our_serial_passes_the_games_rules() {
        assert!(serial_accepted(SERIAL));
        assert!(!serial_accepted(b"280813401138"));
        assert!(!serial_accepted(b"285001400001"));
        assert!(!serial_accepted(b"28500150000x"));
        assert!(serial_accepted(b"285013990002"));
    }

    #[test]
    fn reads_are_clamped() {
        let data = image(SERIAL);
        let mut out = [0u8; 16];
        assert_eq!(read(&data, 0xD00, 12, &mut out), 12);
        assert_eq!(&out[..12], SERIAL);
        assert_eq!(read(&data, SIZE - 4, 100, &mut out), 4);
        assert_eq!(read(&data, SIZE + 10, 4, &mut out), 0);
        assert_eq!(read(&data, 0, 100, &mut out[..3]), 3);
    }
}
