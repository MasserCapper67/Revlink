//! Separate cabinet settings for each way of playing.
//!
//! A game keeps its operator settings (the F1 menu: battle mode, seat, ...)
//! in the emulated memory files `DEVICE/sram.bin` and `DEVICE/eeprom.bin`.
//! Playing alone and playing as seat 1 or seat 2 need different settings, so
//! each gets its own saved copy of that pair of files, kept in the
//! launcher's data folder, and the right one is put in place at launch.
//!
//! The exchange happens at launch, never at exit, so a game that is killed
//! or crashes loses nothing: a marker in `DEVICE` says which slot the files
//! there belong to, and at the next launch they are saved back to it first.
//!
//! Rules the code follows:
//! - A pair is copied as a whole: both files are staged first, then both are
//!   renamed into place. Staging flushes each file to disk.
//! - Before `DEVICE` is overwritten the marker says `loading:<slot>`; it is
//!   replaced by the slot name only when the copy is complete. A launch that
//!   finds `loading:` knows the files may be half copied and recovers from
//!   the saved slot instead of trusting them.
//! - Files that are found and about to be replaced are first copied into a
//!   uniquely named backup folder.
//! - An existing saved slot is never overwritten by a guess.
//! - Saved slots live in one folder per game folder. The lock on that folder
//!   is held for as long as the game runs, so a second start from the same
//!   folder is refused instead of swapping files under a running game.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The two files that make up a cabinet's settings and state.
const FILES: [&str; 2] = ["sram.bin", "eeprom.bin"];
/// Says which slot the files in `DEVICE` belong to.
const MARKER: &str = ".revlink-slot";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Slot {
    #[default]
    Solo,
    Seat1,
    Seat2,
}

impl Slot {
    pub fn name(self) -> &'static str {
        match self {
            Slot::Solo => "solo",
            Slot::Seat1 => "seat1",
            Slot::Seat2 => "seat2",
        }
    }

    fn parse(text: &str) -> Option<Slot> {
        [Slot::Solo, Slot::Seat1, Slot::Seat2].into_iter().find(|s| s.name() == text.trim())
    }

    /// The slot for seat `seat` of an online pair.
    pub fn for_seat(seat: u8) -> Slot {
        if seat >= 2 { Slot::Seat2 } else { Slot::Seat1 }
    }
}

/// What the marker in `DEVICE` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Label {
    None,
    Slot(Slot),
    /// A copy of this slot into `DEVICE` was started and not finished.
    Loading(Slot),
}

fn read_label(marker: &Path) -> Label {
    let Ok(text) = fs::read_to_string(marker) else { return Label::None };
    match text.trim().strip_prefix("loading:") {
        Some(name) => Slot::parse(name).map_or(Label::None, Label::Loading),
        None => Slot::parse(&text).map_or(Label::None, Label::Slot),
    }
}

/// What a launch did, for a message to the user.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The files in `DEVICE` already belong to the slot (or there is nothing
    /// to exchange yet).
    Unchanged,
    /// First use: the current files became this slot's, and a dated backup of
    /// them was made.
    Adopted,
    /// The saved settings of the slot were put in place. `from` is the slot
    /// that was in use, when known.
    Switched { from: Option<Slot>, to: Slot },
    /// The slot had nothing saved yet: it starts as a copy of the settings
    /// that were in use, and the user can change them in the F1 menu.
    SwitchedFresh { from: Slot, to: Slot },
}

#[derive(Debug, thiserror::Error)]
#[error("cabinet settings: {0}")]
pub struct CabinetError(String);

fn err(path: &Path, e: std::io::Error) -> CabinetError {
    CabinetError(format!("{}: {e}", path.display()))
}

/// Held while a game runs from its folder; dropping it lets another start
/// exchange the settings again.
#[derive(Debug)]
pub struct CabinetLock {
    store: PathBuf,
    file: fs::File,
}

impl CabinetLock {
    /// Records the process id of the game started under this lock, so that a
    /// launcher that died while the game kept running does not leave its
    /// folder open to another start.
    pub fn set_game(&self, pid: u32) {
        use std::io::Write;
        let _ = self.file.set_len(0);
        let _ = (&self.file).write_all(pid.to_string().as_bytes());
    }
}

/// Whether the process id written in the lock file belongs to a live process
/// (only checked where /proc exists).
fn recorded_game_alive(path: &Path) -> bool {
    let pid = fs::read_to_string(path).ok().and_then(|t| t.trim().parse::<u32>().ok());
    pid.is_some_and(|p| Path::new("/proc").is_dir() && Path::new(&format!("/proc/{p}")).exists())
}

/// Takes the lock of `game_dir`'s saved slots under `store_root`.
pub fn lock(game_dir: &Path, store_root: &Path) -> Result<CabinetLock, CabinetError> {
    let store = store_for(game_dir, store_root);
    fs::create_dir_all(&store).map_err(|e| err(&store, e))?;
    let path = store.join(".lock");
    let file = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path).map_err(|e| err(&path, e))?;
    match file.try_lock() {
        Ok(()) if recorded_game_alive(&path) => Err(CabinetError("a game started from this folder is still running (its launcher is gone); close it first".into())),
        Ok(()) => Ok(CabinetLock { store, file }),
        Err(fs::TryLockError::WouldBlock) => Err(CabinetError("this game is already running from its folder (or is being started); close it first".into())),
        Err(fs::TryLockError::Error(e)) => Err(err(&path, e)),
    }
}

fn pair_in(dir: &Path) -> bool {
    FILES.iter().all(|f| dir.join(f).is_file())
}

fn tag() -> String {
    format!("{}.tmp", std::process::id())
}

/// Copies the pair from `from` into `to`: both files are staged under
/// temporary names (and flushed to disk) first, then both are renamed into
/// place. A failure removes what was staged.
fn copy_pair(from: &Path, to: &Path) -> Result<(), CabinetError> {
    fs::create_dir_all(to).map_err(|e| err(to, e))?;
    let tag = tag();
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    let cleanup = |staged: &[(PathBuf, PathBuf)], extra: &Path| {
        for (temp, _) in staged {
            let _ = fs::remove_file(temp);
        }
        let _ = fs::remove_file(extra);
    };
    for name in FILES {
        let temp = to.join(format!("{name}.{tag}"));
        // Windows only flushes a handle that can write.
        let result = fs::copy(from.join(name), &temp).and_then(|_| fs::OpenOptions::new().write(true).open(&temp)?.sync_all());
        if let Err(e) = result {
            cleanup(&staged, &temp);
            return Err(err(&temp, e));
        }
        staged.push((temp, to.join(name)));
    }
    for (i, (temp, dst)) in staged.iter().enumerate() {
        if let Err(e) = fs::rename(temp, dst) {
            cleanup(&staged[i..], temp);
            return Err(err(dst, e));
        }
    }
    Ok(())
}

/// A readable folder name for a game folder: its own name plus a hash of
/// its full path, so two folders of the same game never share saved slots.
fn folder_key(game_dir: &Path) -> String {
    let full = fs::canonicalize(game_dir).unwrap_or_else(|_| game_dir.to_path_buf());
    // FNV-1a: stable across Rust versions, unlike the standard hasher.
    let hash = full.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    let name: String = full.file_name().map_or(String::new(), |n| n.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric()).take(24).collect());
    format!("{name}-{:08x}", hash & 0xffff_ffff)
}

/// Where a game folder's saved slots are kept.
pub fn store_for(game_dir: &Path, store_root: &Path) -> PathBuf {
    store_root.join(folder_key(game_dir))
}

/// Copies whichever of the pair exist in `device` into a new, uniquely named
/// backup folder in `store`. Returns whether anything was copied.
fn backup_found(device: &Path, store: &Path) -> Result<bool, CabinetError> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    if !FILES.iter().any(|f| device.join(f).is_file()) {
        return Ok(false);
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = store.join(format!("backup-{stamp}-{}-{n}", std::process::id()));
        match fs::create_dir(&dir) {
            Ok(()) => break dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(err(&dir, e)),
        }
    };
    for name in FILES {
        if device.join(name).is_file() {
            fs::copy(device.join(name), dir.join(name)).map_err(|e| err(&dir, e))?;
        }
    }
    Ok(true)
}

/// Makes the files in `game_dir/DEVICE` the ones for `wanted`. `lock` proves
/// that no other start is exchanging or running this game's settings.
pub fn switch(lock: &CabinetLock, game_dir: &Path, wanted: Slot) -> Result<Outcome, CabinetError> {
    let store = &lock.store;
    let device = game_dir.join("DEVICE");
    fs::create_dir_all(&device).map_err(|e| err(&device, e))?;
    let marker = device.join(MARKER);
    let slot_dir = |slot: Slot| store.join(slot.name());
    let label = read_label(&marker);
    let device_ok = pair_in(&device);
    let target_ok = pair_in(&slot_dir(wanted));
    let write_marker = |text: &str| fs::write(&marker, text).map_err(|e| err(&marker, e));
    let set_marker = |slot: Slot| write_marker(slot.name());
    // Puts the saved `slot` into `DEVICE`, marking the files as unfinished
    // until the copy is complete.
    let load = |slot: Slot| -> Result<(), CabinetError> {
        write_marker(&format!("loading:{}", slot.name()))?;
        copy_pair(&slot_dir(slot), &device)
    };

    if let Label::Loading(source) = label {
        // An earlier copy into DEVICE did not finish: the files (whole or
        // partial) may be a mix. Keep them, then rebuild from a saved slot.
        backup_found(&device, store)?;
        if target_ok {
            load(wanted)?;
        } else if pair_in(&slot_dir(source)) {
            // The new slot starts as a copy of what was being loaded.
            load(source)?;
            copy_pair(&device, &slot_dir(wanted))?;
        } else if device_ok {
            // Nothing trustworthy is saved: continue with what is there.
            copy_pair(&device, &slot_dir(wanted))?;
        }
        set_marker(wanted)?;
        return Ok(Outcome::Switched { from: Some(source), to: wanted });
    }

    if !device_ok {
        let any_file = FILES.iter().any(|f| device.join(f).exists());
        if target_ok {
            // The saved slot is the best copy there is; keep any stray file first.
            backup_found(&device, store)?;
            load(wanted)?;
            set_marker(wanted)?;
            let from = match label {
                Label::Slot(s) => Some(s),
                Label::None | Label::Loading(_) => None,
            };
            return Ok(Outcome::Switched { from, to: wanted });
        }
        // Nothing saved for this slot. An empty folder carries no data, so
        // it takes the slot's label; a partial pair keeps the one it has.
        if !any_file {
            set_marker(wanted)?;
        }
        return Ok(Outcome::Unchanged);
    }

    match label {
        Label::Slot(slot) if slot == wanted => Ok(Outcome::Unchanged),
        Label::Slot(from) => {
            // Save what the game left for the slot that was in use.
            copy_pair(&device, &slot_dir(from))?;
            if target_ok {
                load(wanted)?;
                set_marker(wanted)?;
                Ok(Outcome::Switched { from: Some(from), to: wanted })
            } else {
                // Start the new slot as a copy of the files in use.
                copy_pair(&device, &slot_dir(wanted))?;
                set_marker(wanted)?;
                Ok(Outcome::SwitchedFresh { from, to: wanted })
            }
        }
        Label::Loading(_) => unreachable!("handled above"),
        Label::None => {
            // No label: unknown files. Keep a copy first, always.
            backup_found(&device, store)?;
            if target_ok {
                // A saved slot is older but known: it wins over the guess.
                load(wanted)?;
                set_marker(wanted)?;
                Ok(Outcome::Switched { from: None, to: wanted })
            } else {
                copy_pair(&device, &slot_dir(wanted))?;
                set_marker(wanted)?;
                Ok(Outcome::Adopted)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder that is removed when the test ends.
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup(tag: &str) -> (Temp, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("rl-cabinet-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let game = root.join("game");
        fs::create_dir_all(game.join("DEVICE")).unwrap();
        let store = root.join("store");
        (Temp(root), game, store)
    }

    /// One launch: takes the lock, switches, releases (a game would hold it).
    fn go(game: &Path, store: &Path, slot: Slot) -> Result<Outcome, CabinetError> {
        let held = lock(game, store)?;
        switch(&held, game, slot)
    }

    fn write_pair(game: &Path, tag: &str) {
        fs::write(game.join("DEVICE/sram.bin"), format!("sram-{tag}")).unwrap();
        fs::write(game.join("DEVICE/eeprom.bin"), format!("eeprom-{tag}")).unwrap();
    }

    fn read(game: &Path) -> (String, String) {
        (fs::read_to_string(game.join("DEVICE/sram.bin")).unwrap(), fs::read_to_string(game.join("DEVICE/eeprom.bin")).unwrap())
    }

    fn saved(game: &Path, store: &Path, slot: Slot) -> String {
        fs::read_to_string(store_for(game, store).join(slot.name()).join("sram.bin")).unwrap()
    }

    fn marker(game: &Path) -> String {
        fs::read_to_string(game.join("DEVICE/.revlink-slot")).unwrap()
    }

    fn backups(game: &Path, store: &Path) -> Vec<PathBuf> {
        fs::read_dir(store_for(game, store)).unwrap().filter_map(Result::ok).map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("backup-")).collect()
    }

    #[test]
    fn no_files_yet_labels_the_empty_folder_only() {
        let (_t, game, store) = setup("none");
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Unchanged);
        assert_eq!(marker(&game), "solo");
    }

    #[test]
    fn first_use_adopts_and_backs_up() {
        let (_t, game, store) = setup("adopt");
        write_pair(&game, "orig");
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Adopted);
        assert_eq!(saved(&game, &store, Slot::Solo), "sram-orig");
        assert_eq!(backups(&game, &store).len(), 1);
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Unchanged);
    }

    #[test]
    fn each_slot_keeps_its_own_settings_round_trip() {
        let (_t, game, store) = setup("trip");
        write_pair(&game, "solo1");
        go(&game, &store, Slot::Solo).unwrap();
        assert_eq!(go(&game, &store, Slot::Seat1).unwrap(), Outcome::SwitchedFresh { from: Slot::Solo, to: Slot::Seat1 });
        assert_eq!(read(&game), ("sram-solo1".into(), "eeprom-solo1".into()));
        write_pair(&game, "seat1-set");
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Switched { from: Some(Slot::Seat1), to: Slot::Solo });
        assert_eq!(read(&game), ("sram-solo1".into(), "eeprom-solo1".into()));
        assert_eq!(go(&game, &store, Slot::Seat1).unwrap(), Outcome::Switched { from: Some(Slot::Solo), to: Slot::Seat1 });
        assert_eq!(read(&game), ("sram-seat1-set".into(), "eeprom-seat1-set".into()));
    }

    #[test]
    fn a_game_that_was_killed_loses_nothing() {
        let (_t, game, store) = setup("kill");
        write_pair(&game, "a");
        go(&game, &store, Slot::Solo).unwrap();
        write_pair(&game, "a-later");
        go(&game, &store, Slot::Seat2).unwrap();
        go(&game, &store, Slot::Solo).unwrap();
        assert_eq!(read(&game), ("sram-a-later".into(), "eeprom-a-later".into()));
    }

    #[test]
    fn a_failed_load_leaves_a_marker_that_recovers_from_the_saved_slot() {
        let (_t, game, store) = setup("fail");
        write_pair(&game, "solo");
        go(&game, &store, Slot::Solo).unwrap();
        go(&game, &store, Slot::Seat1).unwrap();
        write_pair(&game, "seat1");
        go(&game, &store, Slot::Solo).unwrap();
        write_pair(&game, "solo-later");
        // Make the second staged file of the load fail.
        let blocker = game.join(format!("DEVICE/eeprom.bin.{}", tag()));
        fs::create_dir_all(&blocker).unwrap();
        assert!(go(&game, &store, Slot::Seat1).is_err());
        assert_eq!(marker(&game), "loading:seat1");
        // Nothing saved was lost, and the staged file was cleaned up.
        assert_eq!(saved(&game, &store, Slot::Seat1), "sram-seat1");
        assert_eq!(saved(&game, &store, Slot::Solo), "sram-solo-later");
        assert!(!game.join(format!("DEVICE/sram.bin.{}", tag())).exists());
        fs::remove_dir_all(&blocker).unwrap();
        // Even into a slot with nothing saved, the half-loaded files are not
        // trusted: the new slot is rebuilt from the slot being loaded.
        assert_eq!(go(&game, &store, Slot::Seat2).unwrap(), Outcome::Switched { from: Some(Slot::Seat1), to: Slot::Seat2 });
        assert_eq!(read(&game), ("sram-seat1".into(), "eeprom-seat1".into()));
        assert_eq!(saved(&game, &store, Slot::Seat2), "sram-seat1");
        assert_eq!(saved(&game, &store, Slot::Solo), "sram-solo-later");
        assert!(!backups(&game, &store).is_empty());
    }

    #[test]
    fn a_half_loaded_device_is_rebuilt_even_when_the_wanted_slot_has_nothing_saved() {
        let (_t, game, store) = setup("halfload");
        write_pair(&game, "solo");
        go(&game, &store, Slot::Solo).unwrap();
        go(&game, &store, Slot::Seat1).unwrap();
        write_pair(&game, "seat1");
        go(&game, &store, Slot::Solo).unwrap();
        // An interrupted load of seat1 left only one file.
        fs::write(game.join("DEVICE/.revlink-slot"), "loading:seat1").unwrap();
        fs::remove_file(game.join("DEVICE/eeprom.bin")).unwrap();
        fs::write(game.join("DEVICE/sram.bin"), "half").unwrap();
        assert_eq!(go(&game, &store, Slot::Seat2).unwrap(), Outcome::Switched { from: Some(Slot::Seat1), to: Slot::Seat2 });
        assert_eq!(read(&game), ("sram-seat1".into(), "eeprom-seat1".into()));
        assert_eq!(marker(&game), "seat2");
    }

    #[test]
    fn a_game_whose_launcher_died_still_blocks_its_folder() {
        let (_t, game, store) = setup("orphan");
        let held = lock(&game, &store).unwrap();
        held.set_game(std::process::id());
        drop(held);
        // The recorded process (this test) is alive, so the folder stays closed.
        if Path::new("/proc").is_dir() {
            assert!(lock(&game, &store).is_err());
        }
        let held = fs::OpenOptions::new().write(true).open(store_for(&game, &store).join(".lock")).unwrap();
        held.set_len(0).unwrap();
        assert!(lock(&game, &store).is_ok());
    }

    #[test]
    fn a_missing_marker_never_overwrites_a_saved_slot() {
        let (_t, game, store) = setup("nomarker");
        write_pair(&game, "solo");
        go(&game, &store, Slot::Solo).unwrap();
        go(&game, &store, Slot::Seat1).unwrap();
        write_pair(&game, "seat1");
        go(&game, &store, Slot::Solo).unwrap();
        fs::remove_file(game.join("DEVICE/.revlink-slot")).unwrap();
        write_pair(&game, "unknown");
        assert_eq!(go(&game, &store, Slot::Seat1).unwrap(), Outcome::Switched { from: None, to: Slot::Seat1 });
        assert_eq!(read(&game), ("sram-seat1".into(), "eeprom-seat1".into()));
        assert!(backups(&game, &store).iter().any(|b| fs::read_to_string(b.join("sram.bin")).is_ok_and(|s| s == "sram-unknown")));
    }

    #[test]
    fn two_backups_in_one_second_do_not_share_a_folder() {
        let (_t, game, store) = setup("twobackups");
        write_pair(&game, "one");
        let held = lock(&game, &store).unwrap();
        let dir = held.store.clone();
        assert!(backup_found(&game.join("DEVICE"), &dir).unwrap());
        write_pair(&game, "two");
        assert!(backup_found(&game.join("DEVICE"), &dir).unwrap());
        let found = backups(&game, &store);
        assert_eq!(found.len(), 2);
        let texts: Vec<String> = found.iter().map(|b| fs::read_to_string(b.join("sram.bin")).unwrap()).collect();
        assert!(texts.contains(&"sram-one".to_owned()) && texts.contains(&"sram-two".to_owned()));
    }

    #[test]
    fn a_partial_pair_is_backed_up_and_not_relabelled_without_a_saved_slot() {
        let (_t, game, store) = setup("partial");
        write_pair(&game, "seat1");
        go(&game, &store, Slot::Seat1).unwrap();
        fs::remove_file(game.join("DEVICE/eeprom.bin")).unwrap();
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Unchanged);
        assert_eq!(marker(&game), "seat1");
    }

    #[test]
    fn a_partial_pair_is_kept_in_a_backup_before_a_saved_slot_replaces_it() {
        let (_t, game, store) = setup("partialsaved");
        write_pair(&game, "solo");
        go(&game, &store, Slot::Solo).unwrap();
        go(&game, &store, Slot::Seat1).unwrap();
        fs::write(game.join("DEVICE/sram.bin"), "sram-seat1-newest").unwrap();
        fs::remove_file(game.join("DEVICE/eeprom.bin")).unwrap();
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Switched { from: Some(Slot::Seat1), to: Slot::Solo });
        assert!(backups(&game, &store).iter().any(|b| fs::read_to_string(b.join("sram.bin")).is_ok_and(|s| s == "sram-seat1-newest")));
    }

    #[test]
    fn an_empty_device_takes_the_label_of_the_slot_launched() {
        let (_t, game, store) = setup("emptylabel");
        write_pair(&game, "seat2");
        go(&game, &store, Slot::Seat2).unwrap();
        fs::remove_file(game.join("DEVICE/sram.bin")).unwrap();
        fs::remove_file(game.join("DEVICE/eeprom.bin")).unwrap();
        // Solo has nothing saved: the empty folder is labelled solo, so the
        // files the game makes next are not taken for seat 2's.
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Unchanged);
        assert_eq!(marker(&game), "solo");
        write_pair(&game, "made-by-solo");
        assert_eq!(go(&game, &store, Slot::Seat2).unwrap(), Outcome::Switched { from: Some(Slot::Solo), to: Slot::Seat2 });
        assert_eq!(read(&game), ("sram-seat2".into(), "eeprom-seat2".into()));
    }

    #[test]
    fn an_empty_device_with_a_saved_slot_restores_it() {
        let (_t, game, store) = setup("empty");
        write_pair(&game, "solo");
        go(&game, &store, Slot::Solo).unwrap();
        fs::remove_file(game.join("DEVICE/sram.bin")).unwrap();
        fs::remove_file(game.join("DEVICE/eeprom.bin")).unwrap();
        assert_eq!(go(&game, &store, Slot::Solo).unwrap(), Outcome::Switched { from: Some(Slot::Solo), to: Slot::Solo });
        assert_eq!(read(&game), ("sram-solo".into(), "eeprom-solo".into()));
    }

    #[test]
    fn folders_of_the_same_game_keep_separate_slots() {
        let (_t, game_a, store) = setup("two");
        let game_b = game_a.parent().unwrap().join("game-b");
        fs::create_dir_all(game_b.join("DEVICE")).unwrap();
        write_pair(&game_a, "a");
        write_pair(&game_b, "b");
        go(&game_a, &store, Slot::Solo).unwrap();
        go(&game_b, &store, Slot::Seat1).unwrap();
        go(&game_a, &store, Slot::Seat1).unwrap();
        assert_eq!(read(&game_a), ("sram-a".into(), "eeprom-a".into()));
        assert_eq!(read(&game_b), ("sram-b".into(), "eeprom-b".into()));
    }

    #[test]
    fn a_running_game_blocks_a_second_start_from_its_folder() {
        let (_t, game, store) = setup("lock");
        write_pair(&game, "a");
        let running = lock(&game, &store).unwrap();
        assert!(lock(&game, &store).is_err());
        drop(running);
        assert!(lock(&game, &store).is_ok());
    }
}
