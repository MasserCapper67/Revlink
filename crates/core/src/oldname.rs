//! Until it went public (2026-12-09) this project had another name. What
//! it saved under that name is moved over once: the settings and data
//! folders, and the files it placed in game folders.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const OLD: &str = "teknolibre";
const NEW: &str = "revlink";

/// The settings and data folders.
pub struct Folders {
    pub config: PathBuf,
    pub data: PathBuf,
}

/// The settings and data folders, moved from the old name on first use. A
/// folder that cannot be moved (a game still running from it on Windows)
/// is used where it is and moved on a later start. When the new folder
/// exists already (a firmware file put there by hand before the first
/// start), what it lacks is moved into it.
pub fn folders() -> Option<&'static Folders> {
    static FOLDERS: OnceLock<Option<Folders>> = OnceLock::new();
    FOLDERS
        .get_or_init(|| {
            let new = directories::ProjectDirs::from("", "", NEW)?;
            let Some(old) = directories::ProjectDirs::from("", "", OLD) else {
                return Some(Folders { config: new.config_dir().to_owned(), data: new.data_dir().to_owned() });
            };
            let pick = |old: &Path, new: &Path| match move_folder(old, new) {
                Ok(()) => new.to_owned(),
                // Another program of ours starting at the same moment may
                // have moved it first.
                Err(_) if !old.exists() && new.is_dir() => new.to_owned(),
                Err(e) => {
                    eprintln!("could not move {} to {}: {e}", old.display(), new.display());
                    old.to_owned()
                }
            };
            Some(Folders { config: pick(old.config_dir(), new.config_dir()), data: pick(old.data_dir(), new.data_dir()) })
        })
        .as_ref()
}

/// Moves `old` to `new`. If `new` exists already, moves each entry of
/// `old` that `new` lacks and leaves the rest (nothing is overwritten);
/// `old` is removed once empty. On Windows both folders sit in one folder
/// named after the program, which is removed once empty too.
fn move_folder(old: &Path, new: &Path) -> io::Result<()> {
    if !old.is_dir() {
        return Ok(());
    }
    if new.exists() {
        for entry in fs::read_dir(old)? {
            let entry = entry?;
            let target = new.join(entry.file_name());
            if target.exists() {
                eprintln!("kept {}: {} exists already", entry.path().display(), target.display());
            } else {
                fs::rename(entry.path(), target)?;
            }
        }
        let _ = fs::remove_dir(old);
    } else {
        if let Some(parent) = new.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(old, new)?;
    }
    if let Some(parent) = old.parent().filter(|p| p.file_name().is_some_and(|n| n == OLD)) {
        let _ = fs::remove_dir(parent);
    }
    Ok(())
}

/// Renames what an older version placed in `game_dir` under the old name:
/// the list of our files (and the files on it), the saved originals of the
/// game's own settings files and the cabinet marker. Must run before any
/// of them is read: an original not found would be taken from the changed
/// file.
pub fn move_game_files(game_dir: &Path) -> io::Result<()> {
    let old_list = game_dir.join(format!("{OLD}-files.txt"));
    let new_list = game_dir.join(format!("{NEW}-files.txt"));
    if old_list.is_file() && !new_list.exists() {
        let mut names = Vec::new();
        for name in fs::read_to_string(&old_list)?.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let renamed = name.replace(OLD, NEW);
            let (from, to) = (game_dir.join(name), game_dir.join(&renamed));
            if renamed == name {
                names.push(renamed);
            } else if !to.exists() {
                if from.exists() {
                    fs::rename(&from, &to)?;
                }
                names.push(renamed);
            } else if from.exists() {
                // A file of that name that is not ours: ours stays ours
                // under the old name, the other one is left alone.
                names.push(name.to_owned());
            }
        }
        // Written whole before the old list goes, so a crash in between
        // leaves one complete list.
        let temp = game_dir.join(format!("{NEW}-files.txt.tmp"));
        fs::write(&temp, names.join("\n") + "\n")?;
        fs::rename(&temp, &new_list)?;
        fs::remove_file(&old_list)?;
    }
    for entry in fs::read_dir(game_dir)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        if [format!(".{OLD}-original"), format!(".{OLD}-applied")].iter().any(|suffix| name.ends_with(suffix.as_str())) {
            rename_if_free(&game_dir.join(name), &game_dir.join(name.replace(OLD, NEW)))?;
        }
    }
    let device = game_dir.join("DEVICE");
    rename_if_free(&device.join(format!(".{OLD}-slot")), &device.join(format!(".{NEW}-slot")))
}

fn rename_if_free(from: &Path, to: &Path) -> io::Result<()> {
    if from.exists() && !to.exists() { fs::rename(from, to) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{NEW}-oldname-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn folders_move_once_and_never_over_new_ones() {
        let root = temp("folders");
        let (old, new) = (root.join(OLD).join("data"), root.join(NEW).join("data"));
        fs::create_dir_all(old.join("title")).unwrap();
        fs::write(old.join("title/save.bin"), "save").unwrap();
        move_folder(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(new.join("title/save.bin")).unwrap(), "save");
        assert!(!root.join(OLD).exists(), "the emptied program folder is removed");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_a_new_folder_lacks_is_moved_into_it() {
        let root = temp("merge");
        let (old, new) = (root.join(OLD), root.join(NEW));
        fs::create_dir_all(old.join("title")).unwrap();
        fs::write(old.join("title/save.bin"), "save").unwrap();
        fs::create_dir_all(old.join("bios")).unwrap();
        fs::write(old.join("bios/old.gcm"), "old").unwrap();
        // The firmware put into the new folder before the first start.
        fs::create_dir_all(new.join("bios")).unwrap();
        fs::write(new.join("bios/segaboot.gcm"), "new").unwrap();
        move_folder(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(new.join("title/save.bin")).unwrap(), "save");
        assert_eq!(fs::read_to_string(new.join("bios/segaboot.gcm")).unwrap(), "new");
        assert!(old.join("bios/old.gcm").exists(), "nothing is overwritten");
        assert!(!old.join("title").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_of_the_new_name_that_is_not_ours_is_left_alone() {
        let game = temp("foreign");
        fs::write(game.join(format!("{OLD}-files.txt")), format!("config_{OLD}.json\n")).unwrap();
        fs::write(game.join(format!("config_{OLD}.json")), "ours").unwrap();
        fs::write(game.join(format!("config_{NEW}.json")), "someone else's").unwrap();
        move_game_files(&game).unwrap();
        assert_eq!(fs::read_to_string(game.join(format!("{NEW}-files.txt"))).unwrap(), format!("config_{OLD}.json\n"));
        assert_eq!(fs::read_to_string(game.join(format!("config_{NEW}.json"))).unwrap(), "someone else's");
        fs::remove_dir_all(&game).unwrap();
    }

    #[test]
    fn game_files_are_renamed_and_originals_kept() {
        let game = temp("game");
        let daemon = game.join("App/DAC/AMDaemon");
        fs::create_dir_all(&daemon).unwrap();
        fs::create_dir_all(game.join("DEVICE")).unwrap();
        fs::write(game.join(format!("{OLD}-files.txt")), format!("segatools.ini\nApp/DAC/AMDaemon/config_{OLD}.json\n")).unwrap();
        fs::write(game.join("segatools.ini"), "ini").unwrap();
        fs::write(daemon.join(format!("config_{OLD}.json")), "{}").unwrap();
        fs::write(game.join(format!("initialD.ini.{OLD}-original")), "the game's own").unwrap();
        fs::write(game.join(format!("initialD.ini.{OLD}-applied")), "ours").unwrap();
        fs::write(game.join(format!("DEVICE/.{OLD}-slot")), "solo").unwrap();

        move_game_files(&game).unwrap();
        assert_eq!(fs::read_to_string(game.join(format!("{NEW}-files.txt"))).unwrap(), format!("segatools.ini\nApp/DAC/AMDaemon/config_{NEW}.json\n"));
        assert!(!game.join(format!("{OLD}-files.txt")).exists());
        assert!(daemon.join(format!("config_{NEW}.json")).is_file());
        assert_eq!(fs::read_to_string(game.join(format!("initialD.ini.{NEW}-original"))).unwrap(), "the game's own");
        assert!(game.join(format!("initialD.ini.{NEW}-applied")).is_file());
        assert_eq!(fs::read_to_string(game.join(format!("DEVICE/.{NEW}-slot"))).unwrap(), "solo");

        // A second start changes nothing.
        move_game_files(&game).unwrap();
        assert_eq!(fs::read_dir(&game).unwrap().count(), 6);
        fs::remove_dir_all(&game).unwrap();
    }
}
