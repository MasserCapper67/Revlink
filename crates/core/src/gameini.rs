//! Display settings in a game's own `initialD.ini` (window size, frame
//! limit) and `renderer.ini` (the size the 3D picture is drawn at).
//!
//! The file is Japanese text in Shift-JIS with CRLF line ends, and it is the
//! game's, not ours. So it is edited as bytes (never decoded and written
//! back), only the values the user chose are touched, the original is kept
//! beside it once, and the result is written to a temporary file and renamed
//! into place.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// The game's settings file inside its folder.
pub const GAME_INI: &str = "initialD.ini";
/// Its renderer settings: the frame buffers' sizes.
pub const RENDERER_INI: &str = "renderer.ini";
/// The untouched original, kept once next to the file.
pub const BACKUP_SUFFIX: &str = ".revlink-original";
/// The section the game's file keeps `SYNCMODE` in.
const SYNC_SECTION: &str = "DebugSetting";

#[derive(Debug, thiserror::Error)]
pub enum IniError {
    #[error("{0}")]
    Io(String),
    #[error("`{key}` was not found exactly once in [ {section} ] of the game's settings; it was left alone")]
    NotUnique { section: String, key: String },
    #[error("the value for `{key}` is not a plain number")]
    BadValue { key: String },
}

/// What the user wants changed. Everything defaults to "leave the file
/// alone".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplaySettings {
    /// Window size in pixels, both or neither.
    pub window: Option<(u32, u32)>,
    /// `Some(true)`: the game limits itself to its own frame rate
    /// (`SYNCMODE = 1`). `Some(false)`: no limit (`SYNCMODE = 0`).
    pub frame_limit: Option<bool>,
    /// The size the games draw their picture at, both or neither: Initial
    /// D's main and glare frame buffers (720p in the dump), Wangan
    /// Midnight's whole picture (1360 x 768 on the cabinet). `None` keeps
    /// each game's own.
    pub render: Option<(u32, u32)>,
}

impl DisplaySettings {
    pub fn is_default(&self) -> bool {
        self.window.is_none() && self.frame_limit.is_none() && self.render.is_none()
    }
}

/// Byte range of the number set for `key` in `[ section ]`. Refuses unless
/// the key occurs exactly once in that section outside comment lines, and
/// unless the value is a plain number (optionally followed by a comment).
fn find_number(bytes: &[u8], section: &str, key: &str) -> Result<(usize, usize), IniError> {
    let not_unique = || IniError::NotUnique { section: section.to_owned(), key: key.to_owned() };
    let mut in_section = false;
    let mut found: Option<(usize, usize)> = None;
    // A UTF-8 byte order mark before the first line is not part of it.
    let mut pos = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    while pos < bytes.len() {
        let end = bytes[pos..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |n| pos + n + 1);
        let line = &bytes[pos..end];
        let text = trim(line);
        if text.first() == Some(&b'[') {
            let name = text.iter().position(|&b| b == b']').map(|n| trim(&text[1..n]));
            in_section = name.is_some_and(|n| n.eq_ignore_ascii_case(section.as_bytes()));
        } else if in_section
            && text.first() != Some(&b';')
            && let Some(eq) = line.iter().position(|&b| b == b'=')
            && trim(&line[..eq]).eq_ignore_ascii_case(key.as_bytes())
        {
            if found.is_some() {
                return Err(not_unique());
            }
            let mut start = eq + 1;
            while line.get(start).is_some_and(|b| *b == b' ' || *b == b'\t') {
                start += 1;
            }
            let mut stop = start;
            while line.get(stop).is_some_and(|b| b.is_ascii_digit()) {
                stop += 1;
            }
            let rest = trim(&line[stop..]);
            if stop == start || !(rest.is_empty() || rest.first() == Some(&b';')) {
                return Err(IniError::BadValue { key: key.to_owned() });
            }
            found = Some((pos + start, pos + stop));
        }
        pos = end;
    }
    found.ok_or_else(not_unique)
}

/// Sets `key` to `value` in `[ section ]` and returns the new bytes. Only the
/// value changes: spacing, comments, line ends and every other byte stay.
pub fn set_number(bytes: &[u8], section: &str, key: &str, value: u32) -> Result<Vec<u8>, IniError> {
    let (start, stop) = find_number(bytes, section, key)?;
    let mut out = Vec::with_capacity(bytes.len() + 4);
    out.extend_from_slice(&bytes[..start]);
    out.extend_from_slice(value.to_string().as_bytes());
    out.extend_from_slice(&bytes[stop..]);
    Ok(out)
}

/// The number currently set for `key` in `[ section ]`, if it is there once.
pub fn get_number(bytes: &[u8], section: &str, key: &str) -> Option<u32> {
    let (start, stop) = find_number(bytes, section, key).ok()?;
    std::str::from_utf8(&bytes[start..stop]).ok()?.parse().ok()
}

fn trim(mut s: &[u8]) -> &[u8] {
    while s.first().is_some_and(u8::is_ascii_whitespace) {
        s = &s[1..];
    }
    while s.last().is_some_and(u8::is_ascii_whitespace) {
        s = &s[..s.len() - 1];
    }
    s
}

/// Applies `settings` to the game folder's `initialD.ini`. Values the user
/// has not chosen are left as they are, except a value this launcher wrote
/// earlier (recorded in `initialD.ini.revlink-applied`) that still has
/// that value: it goes back to the original kept in the backup. A value
/// that cannot be found or edited is skipped and the first such problem is
/// returned after the others were applied. Does nothing for default settings
/// that changed nothing, or for a folder without the file. The original is
/// copied to `initialD.ini.revlink-original` the first time and never
/// replaced. Returns whether the file was rewritten.
pub fn apply(game_dir: &Path, settings: &DisplaySettings) -> Result<bool, IniError> {
    let (width, height) = settings.window.map_or((None, None), |(w, h)| (Some(w), Some(h)));
    let game = apply_file(
        game_dir,
        GAME_INI,
        &[
            ("Graphics", "Width", "Width", width),
            ("Graphics", "Height", "Height", height),
            (SYNC_SECTION, "SYNCMODE", "SYNCMODE", settings.frame_limit.map(u32::from)),
        ],
    );
    // Same bounds as the Wangan hook: anything else is left alone.
    let render = settings.render.filter(|&(w, h)| (640..=7680).contains(&w) && (360..=4320).contains(&h));
    let (rw, rh) = render.map_or((None, None), |(w, h)| (Some(w), Some(h)));
    let renderer = apply_file(
        game_dir,
        RENDERER_INI,
        &[
            ("FRAME_BUFFER_MAIN", "Width", "FRAME_BUFFER_MAIN.Width", rw),
            ("FRAME_BUFFER_MAIN", "Height", "FRAME_BUFFER_MAIN.Height", rh),
            // The glow pass works on a copy of the main picture's size.
            ("FRAME_BUFFER_GLARE", "Width", "FRAME_BUFFER_GLARE.Width", rw),
            ("FRAME_BUFFER_GLARE", "Height", "FRAME_BUFFER_GLARE.Height", rh),
        ],
    );
    Ok(game? | renderer?)
}

/// [`apply`] for one file: `(section, key, label in the record, chosen
/// value)` per setting.
fn apply_file(game_dir: &Path, file: &str, steps: &[(&str, &str, &str, Option<u32>)]) -> Result<bool, IniError> {
    let path = game_dir.join(file);
    let backup = backup_path(&path);
    let record = record_path(&path);
    let io = |p: &Path, e: std::io::Error| IniError::Io(format!("{}: {e}", p.display()));
    // A backup that is empty was not written completely: not trusted.
    let saved = fs::read(&backup).ok().filter(|b| !b.is_empty());
    let recorded = fs::read_to_string(&record).unwrap_or_default();
    if steps.iter().all(|s| s.3.is_none()) && recorded.trim().is_empty() {
        return Ok(false);
    }
    if saved.is_none() && !recorded.trim().is_empty() {
        return Err(IniError::Io(format!(
            "{} has changes made by this launcher but its original copy is missing; left alone (delete {} to start over)",
            path.display(),
            record.display()
        )));
    }
    let original = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io(&path, e)),
    };
    let mut bytes = original.clone();
    let mut first_problem = None;
    let mut written = Vec::new();
    for &(section, key, label, chosen) in steps {
        let earlier = recorded.lines().find_map(|l| l.strip_prefix(&format!("{label}="))).and_then(|v| v.trim().parse::<u32>().ok());
        let target = match chosen {
            Some(v) => Some(v),
            // Not chosen: undo only our own earlier change.
            None => earlier
                .filter(|e| get_number(&bytes, section, key) == Some(*e))
                .and_then(|_| saved.as_ref().and_then(|b| get_number(b, section, key))),
        };
        match target {
            Some(v) => match set_number(&bytes, section, key, v) {
                Ok(next) => {
                    bytes = next;
                    // Remember it only while it differs from the original.
                    if saved.as_ref().is_none_or(|b| get_number(b, section, key) != Some(v)) {
                        written.push(format!("{label}={v}"));
                    }
                }
                Err(e) => {
                    first_problem.get_or_insert(e);
                    if let Some(e) = earlier {
                        written.push(format!("{label}={e}"));
                    }
                }
            },
            None => {
                if let Some(e) = earlier {
                    written.push(format!("{label}={e}"));
                }
            }
        }
    }
    let changed = bytes != original;
    if changed {
        if saved.is_none() {
            write_whole(&backup, &original).map_err(|e| io(&backup, e))?;
        }
        write_whole(&path, &bytes).map_err(|e| io(&path, e))?;
    }
    let text = written.join("\n");
    if text != recorded.trim() {
        if text.is_empty() {
            let _ = fs::remove_file(&record);
        } else {
            write_whole(&record, text.as_bytes()).map_err(|e| io(&record, e))?;
        }
    }
    match first_problem {
        Some(e) => Err(e),
        None => Ok(changed),
    }
}

fn record_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(".revlink-applied");
    path.with_file_name(name)
}

/// Writes `bytes` to a temporary file next to `path`, flushes it to disk and
/// renames it into place, so the file is never half written.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = path.with_file_name(name);
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        std::io::Write::write_all(&mut file, bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(BACKUP_SUFFIX);
    path.with_file_name(name)
}

/// Puts the originals back (where a backup exists) and removes the backups.
pub fn restore(game_dir: &Path) -> Result<bool, IniError> {
    let game = restore_file(game_dir, GAME_INI);
    let renderer = restore_file(game_dir, RENDERER_INI);
    Ok(game? | renderer?)
}

fn restore_file(game_dir: &Path, file: &str) -> Result<bool, IniError> {
    let path = game_dir.join(file);
    let backup = backup_path(&path);
    match fs::metadata(&backup) {
        Err(_) => return Ok(false),
        Ok(m) if m.len() == 0 => return Err(IniError::Io(format!("{} is empty, so it was not used", backup.display()))),
        Ok(_) => {}
    }
    fs::rename(&backup, &path).map_err(|e| IniError::Io(format!("{}: {e}", backup.display())))?;
    let _ = fs::remove_file(record_path(&path));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shift-JIS bytes inside comments must survive untouched.
    const SAMPLE: &[u8] = b";; \x83\x4f\x83\x89\r\n[ Graphics ]\r\n;; Width = 1\r\nFullScreen = 0\r\nWidth  = 2560\r\nHeight = 1440\r\n\r\n[ Network ]\r\nWidth = 7\r\n[ DebugSetting ]\r\nSYNCMODE = 0\r\n";

    #[test]
    fn changes_only_the_digits() {
        let out = set_number(SAMPLE, "Graphics", "Width", 1600).unwrap();
        assert_eq!(out.len(), SAMPLE.len());
        let changed: Vec<usize> = (0..out.len()).filter(|&i| out[i] != SAMPLE[i]).collect();
        // Only digits inside the four-character number differ.
        assert!(!changed.is_empty() && changed.last().unwrap() - changed.first().unwrap() < 4);
        assert!(String::from_utf8_lossy(&out).contains("Width  = 1600\r\n"));
        // Other sections and comment lines are not touched.
        assert!(String::from_utf8_lossy(&out).contains(";; Width = 1\r\n"));
        assert!(String::from_utf8_lossy(&out).contains("[ Network ]\r\nWidth = 7\r\n"));
        // The Shift-JIS comment bytes are intact.
        assert!(out.starts_with(b";; \x83\x4f\x83\x89"));
    }

    #[test]
    fn length_may_change_with_the_number() {
        let out = set_number(SAMPLE, "Graphics", "Height", 900).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("Height = 900\r\n"));
    }

    #[test]
    fn refuses_missing_duplicate_and_odd_values() {
        assert!(matches!(set_number(SAMPLE, "Graphics", "Depth", 1), Err(IniError::NotUnique { .. })));
        assert!(matches!(set_number(SAMPLE, "Missing", "Width", 1), Err(IniError::NotUnique { .. })));
        let twice = b"[ Graphics ]\r\nWidth = 1\r\nWidth = 2\r\n";
        assert!(matches!(set_number(twice, "Graphics", "Width", 3), Err(IniError::NotUnique { .. })));
        let odd = b"[ Graphics ]\r\nWidth = abc\r\n";
        assert!(matches!(set_number(odd, "Graphics", "Width", 3), Err(IniError::BadValue { .. })));
    }

    #[test]
    fn reads_a_number() {
        assert_eq!(get_number(SAMPLE, "Graphics", "Width"), Some(2560));
        assert_eq!(get_number(SAMPLE, "Graphics", "Nope"), None);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rl-gameini-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn apply_backs_up_once_and_restores() {
        let dir = temp_dir("apply");
        fs::write(dir.join(GAME_INI), SAMPLE).unwrap();
        let settings = DisplaySettings { window: Some((1280, 720)), frame_limit: Some(true), render: None };
        assert!(apply(&dir, &settings).unwrap());
        let now = fs::read(dir.join(GAME_INI)).unwrap();
        assert!(String::from_utf8_lossy(&now).contains("Width  = 1280"));
        assert!(String::from_utf8_lossy(&now).contains("SYNCMODE = 1"));
        assert_eq!(fs::read(backup_path(&dir.join(GAME_INI))).unwrap(), SAMPLE);
        // A second change keeps the first backup.
        apply(&dir, &DisplaySettings { window: Some((800, 450)), frame_limit: None, render: None }).unwrap();
        assert_eq!(fs::read(backup_path(&dir.join(GAME_INI))).unwrap(), SAMPLE);
        assert!(restore(&dir).unwrap());
        assert_eq!(fs::read(dir.join(GAME_INI)).unwrap(), SAMPLE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn choosing_the_games_own_values_puts_the_original_back() {
        let dir = temp_dir("back");
        fs::write(dir.join(GAME_INI), SAMPLE).unwrap();
        apply(&dir, &DisplaySettings { window: Some((1280, 720)), frame_limit: Some(true), render: None }).unwrap();
        // Back to "the game's own size" and no change to the limit.
        assert!(apply(&dir, &DisplaySettings { window: None, frame_limit: Some(true), render: None }).unwrap());
        let now = fs::read(dir.join(GAME_INI)).unwrap();
        assert_eq!(get_number(&now, "Graphics", "Width"), Some(2560));
        assert_eq!(get_number(&now, "Graphics", "Height"), Some(1440));
        assert_eq!(get_number(&now, "DebugSetting", "SYNCMODE"), Some(1));
        // Everything default restores the rest too.
        apply(&dir, &DisplaySettings::default()).unwrap();
        assert_eq!(fs::read(dir.join(GAME_INI)).unwrap(), SAMPLE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_backup_is_not_trusted_or_restored() {
        let dir = temp_dir("emptybackup");
        fs::write(dir.join(GAME_INI), SAMPLE).unwrap();
        fs::write(backup_path(&dir.join(GAME_INI)), b"").unwrap();
        assert!(apply(&dir, &DisplaySettings { window: Some((800, 450)), frame_limit: None, render: None }).unwrap());
        // The backup was written again from the original file.
        assert_eq!(fs::read(backup_path(&dir.join(GAME_INI))).unwrap(), SAMPLE);
        fs::write(backup_path(&dir.join(GAME_INI)), b"").unwrap();
        assert!(restore(&dir).is_err());
        assert_ne!(fs::read(dir.join(GAME_INI)).unwrap().len(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_users_own_edit_is_not_undone() {
        let dir = temp_dir("ownedit");
        fs::write(dir.join(GAME_INI), SAMPLE).unwrap();
        apply(&dir, &DisplaySettings { window: None, frame_limit: Some(true), render: None }).unwrap();
        let by_hand = set_number(&fs::read(dir.join(GAME_INI)).unwrap(), "Graphics", "Width", 1920).unwrap();
        fs::write(dir.join(GAME_INI), by_hand).unwrap();
        apply(&dir, &DisplaySettings { window: None, frame_limit: Some(true), render: None }).unwrap();
        let now = fs::read(dir.join(GAME_INI)).unwrap();
        assert_eq!(get_number(&now, "Graphics", "Width"), Some(1920));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_key_does_not_block_the_others() {
        let dir = temp_dir("missing");
        fs::write(dir.join(GAME_INI), b"[ Graphics ]\r\nWidth = 2560\r\nHeight = 1440\r\n").unwrap();
        let result = apply(&dir, &DisplaySettings { window: Some((1280, 720)), frame_limit: Some(true), render: None });
        assert!(result.is_err());
        let now = fs::read(dir.join(GAME_INI)).unwrap();
        assert_eq!(get_number(&now, "Graphics", "Width"), Some(1280));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn our_changes_without_the_original_copy_are_never_taken_for_the_original() {
        let dir = temp_dir("nobackup");
        fs::write(dir.join(GAME_INI), SAMPLE).unwrap();
        apply(&dir, &DisplaySettings { window: Some((1280, 720)), frame_limit: None, render: None }).unwrap();
        fs::remove_file(backup_path(&dir.join(GAME_INI))).unwrap();
        assert!(apply(&dir, &DisplaySettings { window: Some((1600, 900)), frame_limit: None, render: None }).is_err());
        assert!(!backup_path(&dir.join(GAME_INI)).exists());
        assert!(apply(&dir, &DisplaySettings::default()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_the_first_section() {
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(b"[ Graphics ]\r\nWidth = 5\r\n");
        assert_eq!(get_number(&bom, "Graphics", "Width"), Some(5));
    }

    #[test]
    fn default_settings_and_missing_file_do_nothing() {
        let dir = temp_dir("noop");
        assert!(!apply(&dir, &DisplaySettings::default()).unwrap());
        assert!(!apply(&dir, &DisplaySettings { window: Some((1, 1)), frame_limit: None, render: None }).unwrap());
        assert!(!dir.join(GAME_INI).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    const RENDERER: &[u8] = b"[ FRAME_BUFFER_MAIN ]\r\nWidth\t\t\t=1280\r\nHeight\t\t\t=720\r\nMultiSample\t\t= 0\r\n\r\n[ FRAME_BUFFER_SHADOW ]\r\nWidth\t\t\t= 512\r\nHeight\t\t\t= 512\r\n\r\n[ FRAME_BUFFER_GLARE ]\r\nWidth\t\t\t=1280\r\nHeight\t\t\t=720\r\n";

    #[test]
    fn the_render_size_sets_the_main_and_glare_buffers_and_goes_back() {
        let dir = temp_dir("renderer");
        fs::write(dir.join(GAME_INI), SAMPLE).unwrap();
        fs::write(dir.join(RENDERER_INI), RENDERER).unwrap();
        let big = DisplaySettings { render: Some((1920, 1080)), ..DisplaySettings::default() };
        assert!(apply(&dir, &big).unwrap());
        let now = fs::read(dir.join(RENDERER_INI)).unwrap();
        assert_eq!(get_number(&now, "FRAME_BUFFER_MAIN", "Width"), Some(1920));
        assert_eq!(get_number(&now, "FRAME_BUFFER_MAIN", "Height"), Some(1080));
        assert_eq!(get_number(&now, "FRAME_BUFFER_GLARE", "Width"), Some(1920));
        assert_eq!(get_number(&now, "FRAME_BUFFER_GLARE", "Height"), Some(1080));
        // Other buffers and the game's own settings file are untouched.
        assert_eq!(get_number(&now, "FRAME_BUFFER_SHADOW", "Width"), Some(512));
        assert_eq!(fs::read(dir.join(GAME_INI)).unwrap(), SAMPLE);
        assert_eq!(fs::read(backup_path(&dir.join(RENDERER_INI))).unwrap(), RENDERER);
        // Back to the game's own size: our change is undone, byte for byte.
        apply(&dir, &DisplaySettings::default()).unwrap();
        assert_eq!(fs::read(dir.join(RENDERER_INI)).unwrap(), RENDERER);
        // And restore puts the original back and drops the backup.
        apply(&dir, &big).unwrap();
        assert!(restore(&dir).unwrap());
        assert_eq!(fs::read(dir.join(RENDERER_INI)).unwrap(), RENDERER);
        assert!(!backup_path(&dir.join(RENDERER_INI)).exists());
    }
}
