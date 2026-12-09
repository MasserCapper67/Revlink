//! The card the reader stand-in presents to the game.
//!
//! The game asks the reader library to wait for a touch and gets back a
//! 0xA8-byte record. Its own accessors read a chip id string at 0x2C, the
//! access code string at 0x50, a 16-bit card type at 0x84 and a region byte
//! at 0x86; a dword at 0x68 equal to 0x800 marks a phone instead of a card.

/// Size of the record the game copies out of the touch callback.
pub const RECORD: usize = 0xA8;
const CHIP_ID: usize = 0x2C;
const ACCESS_CODE: usize = 0x50;

/// The 20 digits of an access code, ignoring spaces and dashes.
pub fn access_code(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (digits.len() == 20 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// A chip id for an access code: 32 hex digits, always the same for the
/// same card. Real cards carry an unrelated id; the game only passes it on.
pub fn chip_id(access_code: &str) -> String {
    let mut out = String::with_capacity(32);
    for seed in [0xCBF2_9CE4_8422_2325u64, 0x8422_2325_CBF2_9CE4] {
        let mut hash = seed;
        for byte in access_code.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
        out.push_str(&format!("{hash:016X}"));
    }
    out
}

/// The touch record for a card.
pub fn record(access_code: &str) -> [u8; RECORD] {
    let mut record = [0u8; RECORD];
    let chip = chip_id(access_code);
    record[CHIP_ID..CHIP_ID + chip.len()].copy_from_slice(chip.as_bytes());
    let code = &access_code.as_bytes()[..access_code.len().min(20)];
    record[ACCESS_CODE..ACCESS_CODE + code.len()].copy_from_slice(code);
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_codes_are_twenty_digits() {
        assert_eq!(access_code(" 3076-4352 5184 9879 1337\n").as_deref(), Some("30764352518498791337"));
        assert_eq!(access_code("1234"), None);
        assert_eq!(access_code("3076435251849879133x"), None);
    }

    #[test]
    fn record_holds_the_strings_where_the_game_reads_them() {
        let record = record("30764352518498791337");
        assert_eq!(&record[0x50..0x64], b"30764352518498791337");
        assert_eq!(record[0x64], 0);
        let chip = chip_id("30764352518498791337");
        assert_eq!(chip.len(), 32);
        assert_eq!(&record[0x2C..0x4C], chip.as_bytes());
        assert_eq!(record[0x4C], 0);
        assert_eq!(chip, chip_id("30764352518498791337"));
        assert_ne!(chip, chip_id("30764352518498791338"));
    }
}
