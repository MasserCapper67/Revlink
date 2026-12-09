//! The games revlink runs, described by us: what they are called, how
//! a dump of each is recognised, and which of our runners starts it.
//!
//! The ids are the names these games have always had here.
//! Settings (`[game_input.<id>]`), art files, card and data folders and
//! the game id of online rooms are keyed by them, so they never change.

/// Initial D Arcade Stage Zero Ver.2.
pub const IDZ_V2: &str = "IDZv2";
/// Initial D Arcade Stage Zero (the first version).
pub const IDZ: &str = "IDZ";
/// Wangan Midnight Maximum Tune 6RR.
pub const WANGAN_6RR: &str = "WMMT6RR";
/// Initial D THE ARCADE Season 5.
pub const IDAC_S5: &str = "IDTAS5";
/// F-Zero AX (Sega Triforce).
pub const FZERO_AX: &str = "FZeroAX";

/// Which of revlink's own runners starts a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    /// Initial D Zero: segatools' idzhook, our services (`runner::prepare_idz`).
    Idz,
    /// Wangan Midnight: our cabinet stand-in `wmhook` and game server.
    Wangan,
    /// Initial D THE ARCADE: segatools' idachook and our game server.
    Idac,
    /// A Sega Triforce disc image on our own Dolphin build.
    Triforce,
}

/// How a dump of the game is recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dump {
    /// A folder with the game's program. `required` are files that tell
    /// this game apart from others with the same program (paths with `/`,
    /// relative to the game folder).
    Folder { executable: &'static str, executable2: Option<&'static str>, required: &'static [&'static str] },
    /// A disc image, whatever its file name, recognised by its header
    /// (`triforce::find_image`).
    TriforceDisc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// The arcade hardware, shown under the name.
    pub platform: &'static str,
    pub genre: &'static str,
    pub runner: Runner,
    pub dump: Dump,
}

impl GameInfo {
    pub fn display_name(&self) -> &str {
        self.name
    }

    pub fn platform(&self) -> &str {
        self.platform
    }

    pub fn genre(&self) -> &str {
        self.genre
    }

    /// Wangan Midnight Maximum Tune 6RR: its own saves and 4-seat rooms.
    pub fn is_wangan(&self) -> bool {
        self.runner == Runner::Wangan
    }

    /// Initial D THE ARCADE (Season 5): offline only so far, and no saves
    /// of its own yet.
    pub fn is_idac(&self) -> bool {
        self.runner == Runner::Idac
    }

    /// A Triforce game: several cabinets of one link can run on one PC.
    pub fn is_triforce(&self) -> bool {
        self.runner == Runner::Triforce
    }
}

/// Every game revlink can run.
pub const GAMES: &[GameInfo] = &[
    GameInfo {
        id: IDZ_V2,
        name: "Initial D Arcade Stage Zero Ver.2",
        platform: "SEGA Nu",
        genre: "Racing",
        runner: Runner::Idz,
        // The course data Ver.2 added; the first version lacks it.
        dump: Dump::Folder {
            executable: "InitialD0_DX11_Nu.exe",
            executable2: Some("amdaemon.exe"),
            required: &["data/PATH/Default_PASS_odawaraF_01.dat", "data/PATH/Default_PASS_odawaraO_01.dat"],
        },
    },
    GameInfo {
        id: IDZ,
        name: "Initial D Arcade Stage Zero",
        platform: "SEGA Nu",
        genre: "Racing",
        runner: Runner::Idz,
        // The game writes playaccount.dat itself, so a Ver.2 folder has it
        // too after the first card; Ver.2 still wins (see `rank`).
        dump: Dump::Folder { executable: "InitialD0_DX11_Nu.exe", executable2: Some("amdaemon.exe"), required: &["playaccount.dat"] },
    },
    GameInfo {
        id: WANGAN_6RR,
        name: "Wangan Midnight Maximum Tune 6RR",
        platform: "Namco ES3B",
        genre: "Racing",
        runner: Runner::Wangan,
        dump: Dump::Folder { executable: "wmn6r.exe", executable2: None, required: &["Wg6Enma_Release_IDL0.dll", "hasp_windows_x64_30382.dll"] },
    },
    GameInfo {
        id: IDAC_S5,
        name: "Initial D THE ARCADE Season 5",
        platform: "SEGA ALLS",
        genre: "Racing",
        runner: Runner::Idac,
        // The time-release tables Season 5 added (Season 3 has neither).
        dump: Dump::Folder {
            executable: crate::idac::GAME_EXE_PATH,
            executable2: Some("App/DAC/AMDaemon/amdaemon.exe"),
            required: &[
                "App/DAC/WindowsNoEditor/GameProject/Content/IND/TimeReleaseDefault/TimeReleaseData_v0240.bin",
                "App/DAC/WindowsNoEditor/GameProject/Content/IND/TimeReleaseDefault/TimeReleaseData_v0260.bin",
            ],
        },
    },
    GameInfo { id: FZERO_AX, name: "F-Zero AX", platform: "SEGA Triforce", genre: "Racing", runner: Runner::Triforce, dump: Dump::TriforceDisc },
];

/// The game with this id.
pub fn get(id: &str) -> Option<&'static GameInfo> {
    GAMES.iter().find(|g| g.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_found() {
        for game in GAMES {
            assert_eq!(get(game.id), Some(game));
            assert_eq!(GAMES.iter().filter(|g| g.id == game.id).count(), 1);
        }
        assert_eq!(get("NoSuchGame"), None);
    }
}
