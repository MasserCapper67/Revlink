//! User settings, stored as TOML in the platform config directory.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub nickname: String,
    /// Folders whose subfolders are game dumps.
    pub game_dirs: Vec<PathBuf>,
    /// Lobby servers as `host:port`.
    pub servers: Vec<String>,
    pub last_server: Option<String>,
    /// Keyboard, pad or wheel settings.
    pub input: crate::input::InputConfig,
    /// Settings of single games (by game id), used instead of `input`.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub game_input: std::collections::BTreeMap<String, crate::input::InputConfig>,
    /// Window size and frame limit, written into the game's own settings file.
    pub display: crate::gameini::DisplaySettings,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            nickname: "Player".to_owned(),
            game_dirs: Vec::new(),
            servers: vec![format!("127.0.0.1:{}", crate::DEFAULT_PORT)],
            last_server: None,
            input: crate::input::InputConfig::default(),
            game_input: Default::default(),
            // The game's own file ships without a frame limit on some dumps
            // (it then runs too fast on a fast screen), so the limit is on.
            display: crate::gameini::DisplaySettings { window: None, frame_limit: Some(true), render: None },
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path}: {source}")]
    Parse { path: PathBuf, source: toml::de::Error },
    #[error("cannot encode settings: {0}")]
    Encode(#[from] toml::ser::Error),
}

impl Config {
    pub fn default_path() -> Option<PathBuf> {
        crate::oldname::folders().map(|f| f.config.join("config.toml"))
    }

    /// The controls for a game: its own settings, or, before it has any,
    /// what the older general settings give it.
    pub fn input_for(&self, game_id: &str) -> crate::input::InputConfig {
        self.game_input.get(game_id).cloned().unwrap_or_else(|| self.input.seeded_for(game_id))
    }

    /// The game's own settings, made on first use.
    pub fn game_input_mut(&mut self, game_id: &str) -> &mut crate::input::InputConfig {
        if !self.game_input.contains_key(game_id) {
            let seeded = self.input.seeded_for(game_id);
            self.game_input.insert(game_id.to_owned(), seeded);
        }
        self.game_input.get_mut(game_id).expect("just inserted")
    }

    /// Where per-game state, the Proton prefix and logs are kept.
    pub fn data_dir() -> Option<PathBuf> {
        crate::oldname::folders().map(|f| f.data.clone())
    }

    /// A missing file yields the defaults; a malformed one is an error so
    /// that settings are never silently discarded.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut cfg: Config = toml::from_str(&text).map_err(|source| ConfigError::Parse { path: path.to_owned(), source })?;
                for (id, input) in cfg.game_input.iter_mut() {
                    input.move_old_arcade_buttons(id);
                }
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Io { path: path.to_owned(), source }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |source| ConfigError::Io { path: path.to_owned(), source };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        // Written beside the file and renamed over it, so an interrupted
        // save cannot leave a truncated settings file.
        let temp = path.with_extension("toml.tmp");
        std::fs::write(&temp, toml::to_string_pretty(self)?).map_err(io)?;
        std::fs::rename(&temp, path).map_err(io)
    }
}

/// A path typed or pasted into a settings box: surrounding spaces and the
/// quotes Windows' "Copy as path" adds are dropped.
pub fn clean_path(text: &str) -> PathBuf {
    PathBuf::from(text.trim().trim_matches(|c| c == '"' || c == '\'').trim())
}

/// The `games/` folder that comes next to the launcher in a package
/// (`dist/make-linux-tar.sh`, `dist/make-windows-zip.sh`). It is searched
/// besides the folders in the settings, never written into them, so moving
/// the unpacked folder keeps working.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Bundled {
    pub games: Option<PathBuf>,
}

impl Bundled {
    /// What the package next to `exe_dir` holds.
    pub fn in_dir(exe_dir: &Path) -> Bundled {
        Bundled { games: Some(exe_dir.join("games")).filter(|d| d.is_dir()) }
    }

    /// What the package next to the running program holds.
    pub fn near_launcher() -> Bundled {
        std::env::current_exe().ok().and_then(|exe| exe.parent().map(Bundled::in_dir)).unwrap_or_default()
    }

    /// The configured game folders plus the packed one, once.
    pub fn game_dirs(&self, configured: &[PathBuf]) -> Vec<PathBuf> {
        let mut dirs = configured.to_vec();
        if let Some(games) = &self.games
            && !dirs.iter().any(|d| same_dir(d, games))
        {
            dirs.push(games.clone());
        }
        dirs
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_paths_are_cleaned() {
        assert_eq!(clean_path("  \"C:\\Games\\Arcade\"  "), PathBuf::from("C:\\Games\\Arcade"));
        assert_eq!(clean_path("'/home/x/games'"), PathBuf::from("/home/x/games"));
    }

    /// Settings saved by versions that read another launcher's data folder load
    /// as before; the old entry is ignored.
    #[test]
    fn old_settings_with_a_stock_data_dir_still_load() {
        let cfg: Config = toml::from_str("nickname = \"Tak\"\nstock_data_dir = \"/old/stock\"\ngame_dirs = [\"/g\"]\n").unwrap();
        assert_eq!(cfg.nickname, "Tak");
        assert_eq!(cfg.game_dirs, vec![PathBuf::from("/g")]);
    }

    #[test]
    fn packed_folders_are_found_and_added_once() {
        let dir = std::env::temp_dir().join(format!("revlink-bundled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Nothing packed: nothing added.
        assert_eq!(Bundled::in_dir(&dir), Bundled::default());
        assert_eq!(Bundled::in_dir(&dir).game_dirs(&["/g".into()]), vec![PathBuf::from("/g")]);
        std::fs::create_dir_all(dir.join("games")).unwrap();
        let bundled = Bundled::in_dir(&dir);
        assert_eq!(bundled.games, Some(dir.join("games")));
        assert_eq!(bundled.game_dirs(&["/g".into()]), vec![PathBuf::from("/g"), dir.join("games")]);
        // Already in the settings (spelled differently): not listed twice.
        let spelled = dir.join("games/../games");
        assert_eq!(bundled.game_dirs(std::slice::from_ref(&spelled)), vec![spelled.clone()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn round_trip_and_missing_file() {
        let dir = std::env::temp_dir().join(format!("revlink-cfg-{}", std::process::id()));
        let path = dir.join("nested").join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let cfg = Config { nickname: "Tak".into(), game_dirs: vec!["/g".into()], ..Default::default() };
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
        std::fs::write(&path, "nickname = [").unwrap();
        assert!(Config::load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn controls_are_per_game_with_the_general_ones_as_fallback() {
        let mut cfg = Config::default();
        cfg.input.wheel.start = 5;
        assert_eq!(cfg.input_for("FZeroAX").wheel.start, 5);
        let mut own = cfg.input.clone();
        own.wheel.start = 9;
        cfg.game_input.insert("FZeroAX".into(), own);
        assert_eq!(cfg.input_for("FZeroAX").wheel.start, 9);
        assert_eq!(cfg.input_for("Other").wheel.start, 5);
        // A game made on first use starts from the general settings and keeps its own after.
        cfg.game_input_mut("Third").wheel.start = 3;
        assert_eq!(cfg.input_for("Third").wheel.start, 3);
        assert_eq!(cfg.input.wheel.start, 5);
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), cfg);
    }

    #[test]
    fn f_zero_ax_takes_its_old_wheel_buttons_as_cabinet_buttons() {
        let mut cfg = Config::default();
        cfg.input.wheel.up = 11;
        cfg.input.wheel.right = 14;
        cfg.input.wheel.left = 12;
        cfg.input.wheel.view_change = 2;
        let own = cfg.input_for("FZeroAX");
        assert_eq!((own.arcade.boost.button, own.arcade.handle_up.button, own.arcade.handle_down.button, own.arcade.view1.button), (11, 14, 12, 2));
        // Other games are not touched.
        assert_eq!(cfg.input_for("Other").arcade, cfg.input.arcade);
    }

    #[test]
    fn a_file_without_game_settings_keeps_loading_and_saving_the_same() {
        let cfg: Config = toml::from_str("nickname = \"A\"
[input]
device = \"wheel\"
").unwrap();
        assert!(cfg.game_input.is_empty());
        assert!(!toml::to_string_pretty(&cfg).unwrap().contains("game_input"));
    }
}
