//! Player profiles for Initial D Zero 2.30, kept on disk per Aime id.
//!
//! The game uploads a profile with `create_profile` (0xC0 bytes, once) and
//! `save_profile` (0x1190 bytes, after every change) and downloads it with
//! `load_profile` (0x1640 bytes). The two layouts differ, so the stored
//! request is converted field by field into a load reply.
//!
//! Field positions follow the minime reference server's version 2.10
//! layouts. Version 2.30 appended six more story rows after the six old
//! ones, which moves everything behind them: by 0x2D8 in the save request
//! (from 0x548) and by 0x2DC in the load reply (from 0x534). The layouts
//! have been checked against the game by loading a stored profile and
//! comparing the next save with the previous one.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Where profiles live; unset (as in unit tests) means none are kept.
pub static DIR: OnceLock<PathBuf> = OnceLock::new();

pub const CREATE_LEN: usize = 0xC0;
pub const SAVE_LEN: usize = 0x1190;
pub const LOAD_LEN: usize = 0x1640;

const SAVE_SPLICE: usize = 0x548;
const SAVE_SHIFT: usize = 0x2D8;
const LOAD_SPLICE: usize = 0x534;
const LOAD_SHIFT: usize = 0x2DC;

/// Measured with the layout probe: (reply offset, save offset, length) of
/// fields the game copies verbatim between the two messages.
const MEASURED: &[(usize, usize, usize)] = &[
    (0x002C, 0x01C4, 0x6),
    (0x0048, 0x0214, 0x28),
    (0x0084, 0x0244, 0x28),
    (0x00AC, 0x01CC, 0x4),
    (0x00BA, 0x01DA, 0xE),
    (0x00CC, 0x01EC, 0x10),
    (0x0202, 0x026C, 0x2),
    (0x0214, 0x01FC, 0x8),
    (0x0220, 0x0208, 0x2),
    (0x0258, 0x026E, 0x58),
    (0x02D2, 0x02E8, 0x4C),
    (0x034C, 0x0362, 0x38),
    (0x03C6, 0x03DC, 0x14),
    (0x040A, 0x0454, 0x2),
    (0x040C, 0x04CE, 0x2),
    (0x040E, 0x0548, 0x2),
    (0x0440, 0x0456, 0x2C),
    (0x04BA, 0x04D0, 0x14),
    (0x0534, 0x054A, 0x2C),
    (0x05AE, 0x05C4, 0x14),
    (0x0612, 0x063C, 0x2),
    (0x0614, 0x06B6, 0x2),
    (0x0616, 0x0730, 0x2),
    (0x0628, 0x063E, 0x14),
    (0x06A2, 0x06B8, 0x50),
    (0x071C, 0x0732, 0x14),
    (0x09B2, 0x0F2A, 0x2),
    (0x09B6, 0x0F28, 0x2),
    (0x09BA, 0x0006, 0x6),
    (0x09C0, 0x0022, 0x4),
    (0x09C4, 0x0030, 0x4),
    (0x09C8, 0x0A52, 0x2),
    (0x09CA, 0x0A54, 0x1), // home area
    (0x09D0, 0x0028, 0x4),
    (0x09DC, 0x0038, 0x4),
    (0x09E4, 0x0A58, 0x4),
    (0x09EA, 0x0A5E, 0x2),
    (0x0A08, 0x0A64, 0x2),
    (0x0A0A, 0x01BA, 0x4),
    (0x0A10, 0x0A68, 0x30),
    (0x0A60, 0x0AB8, 0x78),
    (0x0BA0, 0x0BF8, 0x50),
    (0x0D4C, 0x0D7C, 0x4),
    (0x0DA0, 0x0DC4, 0x4),
    (0x0DA6, 0x0DD4, 0x4),
    (0x0DB4, 0x0DD8, 0x2),
    (0x0DB8, 0x0040, 0x178),
    (0x1010, 0x0E50, 0x4),
];

/// Story rows: 2.10 had six, 2.30 has twelve of 0x7A bytes each.
const STORY_ROWS: usize = 12;
const STORY_ROW: usize = 0x7A;

fn path(id: u32, kind: &str) -> Option<PathBuf> {
    Some(DIR.get()?.join(format!("{id}.{kind}")))
}

fn write_atomic(target: &Path, data: &[u8]) {
    if let Some(dir) = target.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A name of its own per write: the create and save files of one card
    // may be written at the same moment.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.{serial}.tmp", std::process::id()));
    let tmp = target.with_file_name(name);
    if std::fs::write(&tmp, data).is_err() || std::fs::rename(&tmp, target).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Whether the card already has a profile.
pub fn exists(id: u32) -> bool {
    path(id, "create").is_some_and(|p| p.is_file())
}

pub fn store_create(id: u32, request: &[u8]) {
    if request.len() == CREATE_LEN {
        if let Some(p) = path(id, "create") {
            write_atomic(&p, request);
        }
    }
}

pub fn store_save(id: u32, request: &[u8]) {
    if request.len() == SAVE_LEN {
        if let Some(p) = path(id, "save") {
            write_atomic(&p, request);
        }
    }
}


/// Copy helper: 2.10 save offset to 2.10 load offset.
struct Map<'a> {
    save: &'a [u8],
    load: Vec<u8>,
}

impl Map<'_> {
    fn copy(&mut self, from: usize, to: usize, len: usize) {
        let from = if from >= SAVE_SPLICE { from + SAVE_SHIFT } else { from };
        let to = if to >= LOAD_SPLICE { to + LOAD_SHIFT } else { to };
        if from + len <= self.save.len() && to + len <= self.load.len() {
            self.load[to..to + len].copy_from_slice(&self.save[from..from + len]);
        }
    }

    fn put(&mut self, to: usize, bytes: &[u8]) {
        let to = if to >= LOAD_SPLICE { to + LOAD_SHIFT } else { to };
        self.load[to..to + bytes.len()].copy_from_slice(bytes);
    }
}

/// Builds the load reply for `id`, or `None` when it has no profile.
pub fn load(id: u32) -> Option<Vec<u8>> {
    let create = std::fs::read(path(id, "create")?).ok().filter(|c| c.len() == CREATE_LEN)?;
    // Before the first save the game has only told us about the new car
    // and character; the rest starts at zero.
    let save = path(id, "save")
        .and_then(|p| std::fs::read(p).ok())
        .filter(|s| s.len() == SAVE_LEN)
        .unwrap_or_else(|| blank_save(id, &create));
    Some(build(&create, &save))
}

/// The save a card has before its first one: only what the creation
/// request carries (id, car, character and the shop location).
fn blank_save(id: u32, create: &[u8]) -> Vec<u8> {
    let mut blank = vec![0u8; SAVE_LEN];
    blank[0x04..0x08].copy_from_slice(&id.to_le_bytes());
    blank[0xB80 + SAVE_SHIFT..0xBE0 + SAVE_SHIFT].copy_from_slice(&create[0x40..0xA0]);
    blank[0xA54] = create[0x34];
    blank
}

fn build(create: &[u8], save: &[u8]) -> Vec<u8> {
    let mut m = Map { save, load: vec![0u8; LOAD_LEN] };
    m.load[0..2].copy_from_slice(&0x0141u16.to_le_bytes());

    m.copy(0x04, 0x6DC, 4); // Aime id
    m.copy(0x08, 0x6E0, 4); // mileage
    m.copy(0x26, 0x6F0, 2); // level
    m.copy(0x28, 0x6F4, 4); // experience
    m.copy(0x780, 0x70C, 4); // driving points
    m.copy(0x784, 0x728, 4); // fame
    m.copy(0x34, 0x6FC, 4); // pack
    m.copy(0x776, 0x6EC, 2); // music
    m.copy(0x2C, 0xC57, 1); // aura
    m.copy(0x1B9, 0xC5A, 1); // paper cup
    m.copy(0x1BA, 0xC5B, 1); // gauges
    m.copy(0xDAE, 0x1184, 1); // driving style
    m.copy(0x42, 0xADE, 0xB4); // titles
    m.copy(0xAD0, 0xAA0, 0x24); // solo missions
    m.copy(0xB80, 0x128C, 0x60); // car (2.30: four bytes closer than in 2.10)
    m.copy(0x1D0, 0xB0, 2); // unlocked auras
    m.copy(0x1D4, 0xB4, 1); // cup
    m.copy(0x1D8, 0xB8, 4); // gauges
    m.copy(0x200, 0x218, 4); // last mileage reward
    m.copy(0x204, 0x21C, 2); // music unlocks
    m.copy(0x1FC, 0x214, 4); // free car ticket
    m.copy(0x38, 0x700, 8); // free continue ticket
    m.copy(0xC84, 0x105A, 6 * 2); // weekly missions
    m.copy(0xC90, 0x1068, 4); // weekly reset
    m.copy(0xD28, 0x10F8, 0x26); // stamps, as new ...
    m.copy(0xD28, 0x111E, 0x26); // ... and as seen
    m.copy(0xD74, 0x1144, 4 * 2); // selected stamps
    m.copy(0x7DC, 0x784, 20 * 2); // course plays
    m.copy(0xA84, 0xA54, 1); // story y
    m.copy(0xAA0, 0xA70, 2); // story x
    for row in 0..STORY_ROWS {
        // Rows are consecutive, so the splice does not apply to them.
        // The save request puts a two-byte chapter number in front of
        // each row's cells; the load reply has the cells only.
        let from = 0x26C + 2 + row * STORY_ROW;
        let to = 0x258 + row * STORY_ROW;
        m.load[to..to + STORY_ROW - 2].copy_from_slice(&save[from..from + STORY_ROW - 2]);
    }

    for &(to, from, len) in MEASURED {
        if from + len <= save.len() && to + len <= m.load.len() {
            m.load[to..to + len].copy_from_slice(&save[from..from + len]);
        }
    }

    // Name and character come from the creation request.
    let name = &create[0x1E..0x34];
    m.put(0x712, name);
    let mut chara = [0u8; 0x16];
    chara[..0x10].copy_from_slice(&create[0xA8..0xB8]);
    // Background and title swap places and the title moves.
    chara[0x10..0x12].copy_from_slice(&create[0xBA..0xBC]);
    chara[0x14..0x16].copy_from_slice(&create[0xB8..0xBA]);
    m.put(0xAC8, &chara);

    m.put(0xC60, &u32::MAX.to_le_bytes()); // no team
    probe_window(&mut m.load);
    probe_bytes(&mut m.load);
    let count = if save[0xB80 + SAVE_SHIFT..0xBE0 + SAVE_SHIFT].iter().any(|b| *b != 0) { 1u32 } else { 0 };
    let mut load = m.load;
    // 2.30 keeps the car count and selected car in front of the car.
    load[0x1288 + LOAD_SHIFT - 8..0x1288 + LOAD_SHIFT - 4].copy_from_slice(&count.to_le_bytes());
    load
}

/// Study aid: `REVLINK_IDZ_PROBE_WIN=<from>-<to>` (hex, 2.30 reply
/// offsets) fills the still-empty bytes of that range with marker words,
/// so the next save shows where the game stores them.
fn probe_window(load: &mut [u8]) {
    let Ok(spec) = std::env::var("REVLINK_IDZ_PROBE_WIN") else { return };
    let Some((a, b)) = spec.split_once('-') else { return };
    let (Ok(a), Ok(b)) = (usize::from_str_radix(a, 16), usize::from_str_radix(b, 16)) else { return };
    for at in (a..b.min(load.len() - 1)).step_by(2) {
        if load[at] == 0 && load[at + 1] == 0 {
            load[at..at + 2].copy_from_slice(&(0x1000 + (at / 2) as u16).to_le_bytes());
        }
    }
}

/// Study aid for one-byte fields: `REVLINK_IDZ_PROBE_BYTES=<from>-<to>`
/// (hex reply offsets, at most 46 bytes) sets each still-empty byte to its
/// distance from `from` plus one, so a value the next save shows tells which
/// reply byte the game read it from (area numbers stop at 47, so small
/// markers survive range checks).
fn probe_bytes(load: &mut [u8]) {
    let Ok(spec) = std::env::var("REVLINK_IDZ_PROBE_BYTES") else { return };
    let Some((a, b)) = spec.split_once('-') else { return };
    let (Ok(a), Ok(b)) = (usize::from_str_radix(a, 16), usize::from_str_radix(b, 16)) else { return };
    for at in a..b.min(a.saturating_add(46)).min(load.len()) {
        if load[at] == 0 {
            load[at] = (at - a + 1) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aime_id_lands_where_the_game_reads_it() {
        let mut save = vec![0u8; SAVE_LEN];
        save[4..8].copy_from_slice(&4321u32.to_le_bytes());
        let create = vec![0u8; CREATE_LEN];
        let load = build(&create, &save);
        assert_eq!(load.len(), LOAD_LEN);
        assert_eq!(u32::from_le_bytes(load[0x9B8..0x9BC].try_into().unwrap()), 4321);
        assert_eq!(u16::from_le_bytes([load[0], load[1]]), 0x0141);
    }

    #[test]
    fn home_area_survives_a_reload() {
        let mut create = vec![0u8; CREATE_LEN];
        create[0x34] = 0x13;
        // Before the first save the creation request supplies it ...
        let first = blank_save(7, &create);
        assert_eq!(build(&create, &first)[0x9CA], 0x13);
        // ... and afterwards the saved value wins, even when it is zero.
        let mut save = vec![0u8; SAVE_LEN];
        save[0xA54] = 5;
        assert_eq!(build(&create, &save)[0x9CA], 5);
        assert_eq!(build(&create, &vec![0u8; SAVE_LEN])[0x9CA], 0);
    }
}
