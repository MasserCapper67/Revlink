//! Finds installed game dumps by matching folders against our own game
//! list (`games.rs`): the main program plus a few files that tell each
//! title apart.

use crate::games::{Dump, GAMES, GameInfo};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct InstalledGame {
    /// Our game id, e.g. `IDZv2` (`games.rs`).
    pub id: String,
    pub dir: PathBuf,
    pub executable: PathBuf,
    pub executable2: Option<PathBuf>,
    /// Other game ids that also matched this folder (Initial D Zero and
    /// Zero Ver.2 share their program).
    pub alternatives: Vec<String>,
}

/// Resolves a path of the game list inside `dir`.
fn rel(dir: &Path, p: &str) -> PathBuf {
    p.split(['/', '\\']).filter(|s| !s.is_empty()).fold(dir.to_owned(), |acc, s| acc.join(s))
}

/// The executable(s) of `game` found in `dir`, plus how many files it
/// requires (the more it requires, the more specific the match).
fn matches(dir: &Path, game: &GameInfo) -> Option<(PathBuf, Option<PathBuf>, usize)> {
    match game.dump {
        Dump::TriforceDisc => crate::triforce::find_image(dir).map(|image| (image, None, 0)),
        Dump::Folder { executable, executable2, required } => {
            let exe = rel(dir, executable);
            if !exe.is_file() || !required.iter().all(|f| rel(dir, f).is_file()) {
                return None;
            }
            let exe2 = executable2.map(|p| rel(dir, p)).filter(|p| p.is_file());
            Some((exe, exe2, required.len()))
        }
    }
}

/// Lower is better: the most specific match, then the id for stable
/// ordering.
///
/// Specificity matters because a game creates files as it runs. Initial D
/// Zero Ver.2 (two required data files) and the original Zero (only
/// `playaccount.dat`) both match a Ver.2 folder once the game has written
/// `playaccount.dat`; going by id alone, the match would flip to the
/// original after the first registration and start a new card and data
/// folder, so saved profiles would never be found again.
fn rank(game: &GameInfo, required: usize) -> (std::cmp::Reverse<usize>, &str) {
    (std::cmp::Reverse(required), game.id)
}

/// Identifies the game in a single folder, if any.
pub fn identify(dir: &Path) -> Option<InstalledGame> {
    let mut hits: Vec<(&GameInfo, PathBuf, Option<PathBuf>, usize)> =
        GAMES.iter().filter_map(|g| matches(dir, g).map(|(exe, exe2, required)| (g, exe, exe2, required))).collect();
    hits.sort_by(|a, b| rank(a.0, a.3).cmp(&rank(b.0, b.3)));
    let alternatives = hits.iter().skip(1).map(|h| h.0.id.to_owned()).collect();
    let (game, executable, executable2, _) = hits.into_iter().next()?;
    Some(InstalledGame { id: game.id.to_owned(), dir: dir.to_owned(), executable, executable2, alternatives })
}

/// Scans the immediate subfolders of each root.
pub fn scan(roots: &[PathBuf]) -> Vec<InstalledGame> {
    let mut found = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        found.extend(dirs.iter().filter_map(|d| identify(d)));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("revlink-identify-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Makes a folder that matches `id` as the game list describes it.
    fn dump_of(dir: &Path, id: &str) {
        let Dump::Folder { executable, executable2, required } = crate::games::get(id).unwrap().dump else { panic!("{id} is no folder") };
        for f in std::iter::once(executable).chain(executable2).chain(required.iter().copied()) {
            touch(dir, f);
        }
    }

    #[test]
    fn each_folder_game_is_found_with_its_programs() {
        for game in GAMES.iter().filter(|g| matches!(g.dump, Dump::Folder { .. })) {
            let dir = temp(game.id);
            dump_of(&dir, game.id);
            let found = identify(&dir).unwrap_or_else(|| panic!("{} not found", game.id));
            assert_eq!(found.id, game.id);
            let Dump::Folder { executable2, .. } = game.dump else { unreachable!() };
            assert_eq!(found.executable2.is_some(), executable2.is_some(), "{}", game.id);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A Ver.2 folder keeps being identified as Ver.2 after the game has
    /// created the file the original version asks for (which used to flip
    /// the match to the original, and with it the card and data folder).
    #[test]
    fn identification_does_not_change_when_the_game_writes_files() {
        let dir = temp("idz");
        dump_of(&dir, crate::games::IDZ_V2);
        assert_eq!(identify(&dir).unwrap().id, "IDZv2");
        touch(&dir, "playaccount.dat");
        let after = identify(&dir).unwrap();
        assert_eq!(after.id, "IDZv2");
        assert_eq!(after.alternatives, vec!["IDZ".to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f_zero_is_found_by_its_disc_header_whatever_the_file_name() {
        let dir = temp("fzero");
        let mut image = b"GFZJ8P".to_vec();
        image.resize(0x440, 0);
        std::fs::write(dir.join("my copy.iso"), &image).unwrap();
        assert_eq!(identify(&dir).unwrap().id, "FZeroAX");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn other_folders_match_nothing() {
        // Season 3 has the same program as Season 5 but not its tables.
        let dir = temp("season3");
        touch(&dir, crate::idac::GAME_EXE_PATH);
        touch(&dir, "App/DAC/AMDaemon/amdaemon.exe");
        assert!(identify(&dir).is_none());
        touch(&dir, "readme.txt");
        assert!(identify(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
