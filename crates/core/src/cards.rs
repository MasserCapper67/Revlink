//! Save cards: the Aime cards a player scans, and the profile each one
//! holds. Everything lives under the launcher's data folder:
//!
//! * `games/<game id>/aime.txt` is the card the game scans (20 digits);
//! * `title/cards.txt` lists the registered cards (`<number> <id>`);
//! * `title/idz-profiles/<id>.create` and `.save` hold a card's profile
//!   (Initial D); `title/wm-saves/<number>.json` holds it for Wangan
//!   Midnight. A card number can be used in both families: each keeps its
//!   own save under it, and the two never touch each other's files.
//!
//! Nothing here deletes a profile without keeping a copy first, and none
//! of it should run while a game is open (the game saves into the same
//! files); the launcher disables these actions while one runs.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use revlink_title::aimedb::CardStore;
use revlink_title::profile::{CREATE_LEN, SAVE_LEN};
use revlink_title::wm::{Store as WmStore, User as WmUser};

const NUMBER_LEN: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct CardInfo {
    /// The 20-digit card number.
    pub number: String,
    pub id: u32,
    pub profile: Option<ProfileInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileInfo {
    /// Whether the profile has been saved at least once after it was created.
    pub saved: bool,
    pub modified: Option<SystemTime>,
    /// A line about what the save holds, when the game's file says.
    pub summary: Option<String>,
}

/// Which saves a game keeps: the cards and their profiles differ by family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Initial D: profiles in `title/idz-profiles`, cards in `cards.txt`.
    Idz,
    /// Wangan Midnight: one JSON file per card in `title/wm-saves`.
    Wangan,
}

/// The file a Wangan export holds.
const WM_EXPORT: &str = "wangan.json";

fn wm_dir(data_root: &Path) -> PathBuf {
    title_dir(data_root).join("wm-saves")
}

fn wm_file(data_root: &Path, number: &str) -> PathBuf {
    wm_dir(data_root).join(format!("{number}.json"))
}

fn wm_info(data_root: &Path, number: &str) -> Option<ProfileInfo> {
    let path = wm_file(data_root, number);
    let user: WmUser = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    let cars = user.cars.len();
    let level = user.cars.iter().filter_map(|c| c.car.get("level").and_then(|v| v.as_u64())).max();
    let plays: u64 = user.cars.iter().filter_map(|c| c.state.get("play_count").and_then(|v| v.as_u64())).sum();
    let mut parts = vec![format!("{cars} car{}", if cars == 1 { "" } else { "s" })];
    if let Some(level) = level {
        parts.push(format!("level {level}"));
    }
    parts.push(format!("{plays} plays"));
    Some(ProfileInfo { saved: true, modified: std::fs::metadata(path).ok().and_then(|m| m.modified().ok()), summary: Some(parts.join(" · ")) })
}

fn wm_card(data_root: &Path, number: &str) -> CardInfo {
    let id = std::fs::read_to_string(wm_file(data_root, number))
        .ok()
        .and_then(|t| serde_json::from_str::<WmUser>(&t).ok())
        .map_or(0, |u| u.user_id);
    CardInfo { number: number.to_owned(), id, profile: wm_info(data_root, number) }
}

fn title_dir(data_root: &Path) -> PathBuf {
    data_root.join("title")
}

fn profiles_dir(data_root: &Path) -> PathBuf {
    title_dir(data_root).join("idz-profiles")
}

fn profile_file(data_root: &Path, id: u32, kind: &str) -> PathBuf {
    profiles_dir(data_root).join(format!("{id}.{kind}"))
}

fn invalid(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.to_owned())
}

/// A card number is 20 hexadecimal digits (in practice decimal ones).
pub fn is_valid_number(number: &str) -> bool {
    // Decimal only: the card reader the game talks to reads decimal access codes.
    number.len() == NUMBER_LEN && number.bytes().all(|b| b.is_ascii_digit())
}

fn luid(number: &str) -> Option<[u8; 10]> {
    if !is_valid_number(number) {
        return None;
    }
    let mut out = [0u8; 10];
    for (byte, pair) in out.iter_mut().zip(number.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

/// A new random card number, as a first-time player would get.
pub fn new_number() -> String {
    (0..NUMBER_LEN).map(|_| char::from(b'0' + rand::random_range(0..10u8))).collect()
}

/// Every card of `family` with its profile state. Wangan has no card
/// registry: its cards are the ones with a save, plus `reader` (the card in
/// its reader) even before its first login.
pub fn list(data_root: &Path, family: Family, reader: Option<&str>) -> Vec<CardInfo> {
    if family == Family::Wangan {
        let mut numbers: Vec<String> = std::fs::read_dir(wm_dir(data_root))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                (path.extension()? == "json").then(|| path.file_stem()?.to_str().map(str::to_owned)).flatten()
            })
            .filter(|n| is_valid_number(n))
            .collect();
        if let Some(r) = reader.filter(|r| is_valid_number(r)) {
            numbers.push(r.to_owned());
        }
        numbers.sort();
        numbers.dedup();
        return numbers.iter().map(|n| wm_card(data_root, n)).collect();
    }
    let text = std::fs::read_to_string(title_dir(data_root).join("cards.txt")).unwrap_or_default();
    let mut cards: Vec<CardInfo> = text
        .lines()
        .filter_map(|line| {
            let (number, id) = line.split_once(' ')?;
            let id: u32 = id.trim().parse().ok()?;
            is_valid_number(number).then(|| CardInfo { number: number.to_owned(), id, profile: profile_info(data_root, id) })
        })
        .collect();
    cards.sort_by_key(|c| c.id);
    cards
}

fn profile_info(data_root: &Path, id: u32) -> Option<ProfileInfo> {
    let create = profile_file(data_root, id, "create");
    if !create.is_file() {
        return None;
    }
    let save = std::fs::metadata(profile_file(data_root, id, "save")).ok();
    let modified = save.as_ref().or(std::fs::metadata(&create).ok().as_ref()).and_then(|m| m.modified().ok());
    Some(ProfileInfo { saved: save.is_some(), modified, summary: None })
}

/// The card `game_id` scans, if one has been made.
pub fn active(data_root: &Path, game_id: &str) -> Option<String> {
    let text = std::fs::read_to_string(data_root.join("games").join(game_id).join("aime.txt")).ok()?;
    let number = text.trim().to_ascii_lowercase();
    is_valid_number(&number).then_some(number)
}

/// Makes `number` the card `game_id` scans.
pub fn set_active(data_root: &Path, game_id: &str, number: &str) -> std::io::Result<()> {
    let number = &number.to_ascii_lowercase();
    if !is_valid_number(number) {
        return Err(invalid("a card number is 20 digits"));
    }
    let dir = data_root.join("games").join(game_id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("aime.txt"), format!("{number}\n"))
}

/// Whether the other family has something under this card number, so that
/// its picture (shared by number) must stay when this family deletes the card.
pub fn used_by_other_family(data_root: &Path, family: Family, number: &str) -> bool {
    match family {
        Family::Wangan => list(data_root, Family::Idz, None).iter().any(|c| c.number == number),
        Family::Idz => wm_file(data_root, number).is_file(),
    }
}

/// Registers `number` (if new) and returns its card.
pub fn register(data_root: &Path, family: Family, number: &str) -> std::io::Result<CardInfo> {
    // Cards are kept in lower case, as the card list writes them.
    let number = &number.to_ascii_lowercase();
    if family == Family::Wangan {
        // Wangan makes the player at the card's first login.
        if !is_valid_number(number) {
            return Err(invalid("a card number is 20 digits"));
        }
        return Ok(wm_card(data_root, number));
    }
    let l = luid(number).ok_or_else(|| invalid("a card number is 20 digits"))?;
    std::fs::create_dir_all(title_dir(data_root))?;
    let id = CardStore::open(&title_dir(data_root).join("cards.txt")).register(l)?;
    let id = u32::try_from(id).map_err(|_| invalid("card id out of range"))?;
    Ok(CardInfo { number: number.to_owned(), id, profile: profile_info(data_root, id) })
}

/// Copies the card's profile into a new folder `<dest>/<number>`, readable
/// by [`import`]. Returns that folder.
pub fn export(data_root: &Path, family: Family, card: &CardInfo, dest: &Path) -> std::io::Result<PathBuf> {
    if dest.as_os_str().is_empty() {
        return Err(invalid("choose the folder to export to"));
    }
    if family == Family::Wangan {
        let save = wm_file(data_root, &card.number);
        if !save.is_file() {
            return Err(invalid("this card has no save yet"));
        }
        // Its own folder: the same number may be exported from Initial D too.
        let folder = dest.join(format!("wangan-{}", card.number));
        std::fs::create_dir_all(&folder)?;
        for old in [WM_EXPORT, "card.txt"] {
            let old = folder.join(old);
            if old.is_file() {
                std::fs::remove_file(old)?;
            }
        }
        std::fs::copy(&save, folder.join(WM_EXPORT))?;
        std::fs::write(folder.join("card.txt"), format!("{}\n", card.number))?;
        return Ok(folder);
    }
    let create = profile_file(data_root, card.id, "create");
    if !create.is_file() {
        return Err(invalid("this card has no profile yet"));
    }
    let folder = dest.join(&card.number);
    std::fs::create_dir_all(&folder)?;
    // A repeated export must not keep files of an older one.
    for old in ["profile.create", "profile.save", "card.txt"] {
        let old = folder.join(old);
        if old.is_file() {
            std::fs::remove_file(old)?;
        }
    }
    std::fs::copy(&create, folder.join("profile.create"))?;
    let save = profile_file(data_root, card.id, "save");
    if save.is_file() {
        std::fs::copy(&save, folder.join("profile.save"))?;
    }
    std::fs::write(folder.join("card.txt"), format!("{}\n", card.number))?;
    Ok(folder)
}

/// Adds the card in `folder` (made by [`export`]) with its profile. A card
/// that already has a profile is refused: delete it first, which keeps a copy.
pub fn import(data_root: &Path, family: Family, folder: &Path) -> std::io::Result<CardInfo> {
    if folder.as_os_str().is_empty() {
        return Err(invalid("choose the folder to import"));
    }
    let number = std::fs::read_to_string(folder.join("card.txt"))?.trim().to_ascii_lowercase();
    if !is_valid_number(&number) {
        return Err(invalid("card.txt does not hold a card number"));
    }
    let is_wangan = folder.join(WM_EXPORT).is_file();
    if is_wangan != (family == Family::Wangan) {
        return Err(invalid(if is_wangan {
            "this folder is a Wangan Midnight card; import it from a Wangan Midnight game's cards"
        } else {
            "this folder is an Initial D card; import it from an Initial D game's cards"
        }));
    }
    if family == Family::Wangan {
        return import_wangan(data_root, &number, &folder.join(WM_EXPORT));
    }
    let create = folder.join("profile.create");
    let save = folder.join("profile.save");
    // Files of the wrong size would not load in the game.
    let size_is = |path: &Path, len: usize| std::fs::metadata(path).is_ok_and(|m| m.len() == len as u64);
    if !size_is(&create, CREATE_LEN) {
        return Err(invalid("profile.create is missing or is not a profile file"));
    }
    if save.exists() && !size_is(&save, SAVE_LEN) {
        return Err(invalid("profile.save is not a profile file"));
    }
    let card = register(data_root, Family::Idz, &number)?;
    if card.profile.is_some() {
        return Err(invalid("this card already has a profile; delete it first (a copy is kept)"));
    }
    std::fs::create_dir_all(profiles_dir(data_root))?;
    std::fs::copy(&create, profile_file(data_root, card.id, "create"))?;
    if save.is_file() {
        std::fs::copy(&save, profile_file(data_root, card.id, "save"))?;
    }
    Ok(CardInfo { profile: profile_info(data_root, card.id), ..card })
}

/// Adds a Wangan save. The player ids in it must be unused here: the game
/// server finds players by id too, so a clash would load someone else's car.
fn import_wangan(data_root: &Path, number: &str, file: &Path) -> std::io::Result<CardInfo> {
    let user: WmUser = serde_json::from_str(&std::fs::read_to_string(file)?).map_err(|_| invalid("wangan.json is not a Wangan Midnight save"))?;
    if user.access_code.chars().filter(char::is_ascii_digit).collect::<String>() != number {
        return Err(invalid("the save in wangan.json belongs to another card than card.txt names"));
    }
    if wm_file(data_root, number).exists() {
        return Err(invalid("this card already has a save; delete it first (a copy is kept)"));
    }
    let car_ids: Vec<u32> = user.cars.iter().map(|c| c.car_id).collect();
    // 0 means "nothing" to the game; ids must be distinct within the save.
    if user.user_id == 0 || car_ids.contains(&0) || car_ids.contains(&user.user_id) || (1..car_ids.len()).any(|i| car_ids[..i].contains(&car_ids[i])) {
        return Err(invalid("this save has missing or repeated player or car ids"));
    }
    let store = WmStore::open(&wm_dir(data_root))?;
    // Players and cars are looked up by id across every save, so no id may
    // already be in use here, as a player or as a car.
    let taken = store.all().iter().any(|u| u.user_id == user.user_id || car_ids.contains(&u.user_id) || u.cars.iter().any(|c| c.car_id == user.user_id || car_ids.contains(&c.car_id)));
    if taken {
        return Err(invalid("a player or car in this save has the same id as one already here, so it cannot be added"));
    }
    store.save(&user)?;
    Ok(wm_card(data_root, number))
}

fn timestamp() -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    secs.to_string()
}

/// Removes a card's profile after copying it to
/// `title/profile-backups/<time>-<id>/`; returns that folder. The card stays
/// registered, so scanning it again starts a new profile.
pub fn delete_profile(data_root: &Path, family: Family, card: &CardInfo) -> std::io::Result<PathBuf> {
    let parent = title_dir(data_root).join("profile-backups");
    std::fs::create_dir_all(&parent)?;
    // Named apart from Initial D's `<time>-<id>`.
    let tag = if family == Family::Wangan { format!("wm-{}", card.number) } else { card.id.to_string() };
    // A folder of its own every time, even for two deletes in one second.
    let mut backup = parent.join(format!("{}-{tag}", timestamp()));
    let mut n = 1;
    while std::fs::create_dir(&backup).is_err() {
        n += 1;
        backup = parent.join(format!("{}-{tag}-{n}", timestamp()));
        if n > 1000 {
            return Err(invalid("could not make a backup folder"));
        }
    }
    if family == Family::Wangan {
        let save = wm_file(data_root, &card.number);
        if save.is_file() {
            std::fs::copy(&save, backup.join(WM_EXPORT))?;
        }
        std::fs::write(backup.join("card.txt"), format!("{}\n", card.number))?;
        if save.is_file() {
            std::fs::remove_file(save)?;
        }
        return Ok(backup);
    }
    for kind in ["create", "save"] {
        let file = profile_file(data_root, card.id, kind);
        if file.is_file() {
            std::fs::copy(&file, backup.join(format!("profile.{kind}")))?;
        }
    }
    std::fs::write(backup.join("card.txt"), format!("{}\n", card.number))?;
    // Only after the copy succeeded.
    for kind in ["save", "create"] {
        let file = profile_file(data_root, card.id, kind);
        if file.is_file() {
            std::fs::remove_file(file)?;
        }
    }
    Ok(backup)
}

/// What deleting a card did besides removing it.
#[derive(Debug, Default, PartialEq)]
pub struct Deleted {
    /// Where the profile was copied before it was removed, if it had one.
    pub backup: Option<PathBuf>,
    /// The card put in the reader in its place, if it was in a reader.
    pub replacement: Option<String>,
}

/// Deletes a card: its profile (copied to `title/profile-backups` first),
/// its place in the reader, and its entry in the card list, in that order,
/// stopping at the first failure so nothing is half-forgotten. A reader that
/// held the card gets another card, or none when no other is left (the next
/// launch then makes a fresh one).
pub fn delete_card(data_root: &Path, family: Family, card: &CardInfo, own_family_games: &[String]) -> std::io::Result<Deleted> {
    let luid = luid(&card.number).ok_or_else(|| invalid("a card number is 20 digits"))?;
    let mut done = Deleted::default();
    let has_profile = match family {
        Family::Idz => profile_info(data_root, card.id).is_some(),
        Family::Wangan => wm_file(data_root, &card.number).is_file(),
    };
    if has_profile {
        done.backup = Some(delete_profile(data_root, family, card)?);
    }
    let replacement = list(data_root, family, None).into_iter().find(|c| c.number != card.number).map(|c| c.number);
    if let Ok(games) = std::fs::read_dir(data_root.join("games")) {
        for game in games.flatten() {
            // Only readers of games known to be of this family change: a
            // reader of the other family (or of a game not installed any
            // more) keeps its card, which is not this card's save.
            if !game.file_name().to_str().is_some_and(|id| own_family_games.iter().any(|o| o == id)) {
                continue;
            }
            let file = game.path().join("aime.txt");
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            if text.trim().to_ascii_lowercase() != card.number.to_ascii_lowercase() {
                continue;
            }
            match &replacement {
                Some(other) => std::fs::write(&file, format!("{other}\n"))?,
                None => std::fs::remove_file(&file)?,
            }
            done.replacement = replacement.clone();
        }
    }
    if family == Family::Idz {
        CardStore::open(&title_dir(data_root).join("cards.txt")).remove(&luid)?;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("revlink-cards-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn create_data() -> Vec<u8> {
        vec![1u8; CREATE_LEN]
    }

    fn save_data() -> Vec<u8> {
        vec![2u8; SAVE_LEN]
    }

    fn with_profile(root: &Path, number: &str) -> CardInfo {
        let card = register(root, Family::Idz, number).unwrap();
        std::fs::create_dir_all(profiles_dir(root)).unwrap();
        std::fs::write(profile_file(root, card.id, "create"), create_data()).unwrap();
        std::fs::write(profile_file(root, card.id, "save"), save_data()).unwrap();
        CardInfo { profile: profile_info(root, card.id), ..card }
    }

    #[test]
    fn numbers_are_checked() {
        assert!(is_valid_number("12345678901234567890"));
        assert!(!is_valid_number("1234"));
        assert!(!is_valid_number("1234567890123456789g"));
        assert_eq!(new_number().len(), 20);
        assert!(is_valid_number(&new_number()));
    }

    #[test]
    fn registering_lists_and_activating() {
        let s = Scratch::new("list");
        let first = register(&s.0, Family::Idz, "11111111111111111111").unwrap();
        let second = register(&s.0, Family::Idz, "22222222222222222222").unwrap();
        assert_eq!(register(&s.0, Family::Idz, "11111111111111111111").unwrap().id, first.id);
        assert!(second.id > first.id);
        let cards = list(&s.0, Family::Idz, None);
        assert_eq!(cards.len(), 2);
        assert!(cards.iter().all(|c| c.profile.is_none()));
        assert_eq!(active(&s.0, "IDZ"), None);
        set_active(&s.0, "IDZ", "22222222222222222222").unwrap();
        assert_eq!(active(&s.0, "IDZ").as_deref(), Some("22222222222222222222"));
        assert!(set_active(&s.0, "IDZ", "nope").is_err());
    }

    #[test]
    fn export_then_import_on_another_install() {
        let a = Scratch::new("export-a");
        let b = Scratch::new("export-b");
        let card = with_profile(&a.0, "33333333333333333333");
        assert!(card.profile.as_ref().unwrap().saved);
        let folder = export(&a.0, Family::Idz, &card, &a.0.join("out")).unwrap();
        let imported = import(&b.0, Family::Idz, &folder).unwrap();
        assert_eq!(imported.number, card.number);
        assert_eq!(std::fs::read(profile_file(&b.0, imported.id, "save")).unwrap(), save_data());
        // A second import would overwrite: refused.
        assert!(import(&b.0, Family::Idz, &folder).is_err());
    }

    #[test]
    fn delete_keeps_a_copy_and_the_card_starts_over() {
        let s = Scratch::new("delete");
        let card = with_profile(&s.0, "44444444444444444444");
        let backup = delete_profile(&s.0, Family::Idz, &card).unwrap();
        assert_eq!(std::fs::read(backup.join("profile.save")).unwrap(), save_data());
        assert_eq!(std::fs::read(backup.join("profile.create")).unwrap(), create_data());
        let after = list(&s.0, Family::Idz, None);
        assert_eq!(after.len(), 1);
        assert!(after[0].profile.is_none());
        // The backup can be imported back.
        let restored = import(&s.0, Family::Idz, &backup).unwrap();
        assert!(restored.profile.is_some());
    }

    #[test]
    fn deleting_a_card_removes_it_everywhere_and_can_be_restored() {
        let s = Scratch::new("delete-card");
        let keep = register(&s.0, Family::Idz, "11111111111111111111").unwrap();
        let gone = with_profile(&s.0, "77777777777777777777");
        set_active(&s.0, "IDZ", &gone.number).unwrap();
        set_active(&s.0, "OTHER", &keep.number).unwrap();
        let done = delete_card(&s.0, Family::Idz, &gone, &["IDZ".to_owned(), "OTHER".to_owned()]).unwrap();
        // Gone from the list; the reader that held it took the other card.
        assert_eq!(list(&s.0, Family::Idz, None).iter().map(|c| c.number.clone()).collect::<Vec<_>>(), vec![keep.number.clone()]);
        assert_eq!(active(&s.0, "IDZ"), Some(keep.number.clone()));
        assert_eq!(active(&s.0, "OTHER"), Some(keep.number.clone()));
        assert_eq!(done.replacement, Some(keep.number.clone()));
        // It survives a reload of the list, and its profile left a copy.
        assert!(!std::fs::read_to_string(title_dir(&s.0).join("cards.txt")).unwrap().contains("7777"));
        let backup = done.backup.expect("a profile was backed up");
        // Importing the backup brings back the card and its profile.
        let restored = import(&s.0, Family::Idz, &backup).unwrap();
        assert_eq!(restored.number, gone.number);
        assert!(restored.profile.as_ref().unwrap().saved);
        assert_eq!(std::fs::read(profile_file(&s.0, restored.id, "save")).unwrap(), save_data());
    }

    #[test]
    fn the_last_card_leaves_the_reader_empty() {
        let s = Scratch::new("delete-last");
        let only = register(&s.0, Family::Idz, "88888888888888888888").unwrap();
        set_active(&s.0, "IDZ", &only.number).unwrap();
        let done = delete_card(&s.0, Family::Idz, &only, &["IDZ".to_owned()]).unwrap();
        assert_eq!(done, Deleted::default());
        assert_eq!(active(&s.0, "IDZ"), None);
        assert!(list(&s.0, Family::Idz, None).is_empty());
    }

    #[test]
    fn a_new_card_reusing_a_freed_id_has_no_profile() {
        let s = Scratch::new("delete-reuse");
        let low = register(&s.0, Family::Idz, "11111111111111111111").unwrap();
        let high = with_profile(&s.0, "99999999999999999999");
        delete_card(&s.0, Family::Idz, &high, &[]).unwrap();
        let fresh = register(&s.0, Family::Idz, "12121212121212121212").unwrap();
        assert_eq!(fresh.id, high.id, "the freed id is handed out again");
        assert!(fresh.profile.is_none(), "but nothing of the old card comes with it");
        assert!(fresh.id > low.id);
    }

    #[test]
    fn export_needs_a_profile() {
        let s = Scratch::new("noprofile");
        let card = register(&s.0, Family::Idz, "55555555555555555555").unwrap();
        assert!(export(&s.0, Family::Idz, &card, &s.0.join("out")).is_err());
    }

    #[test]
    fn two_deletes_in_one_second_keep_both_backups() {
        let s = Scratch::new("twice");
        let card = with_profile(&s.0, "66666666666666666666");
        let first = delete_profile(&s.0, Family::Idz, &card).unwrap();
        std::fs::write(profile_file(&s.0, card.id, "create"), vec![9u8; CREATE_LEN]).unwrap();
        let second = delete_profile(&s.0, Family::Idz, &card).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first.join("profile.create")).unwrap(), create_data());
        assert_eq!(std::fs::read(second.join("profile.create")).unwrap(), vec![9u8; CREATE_LEN]);
    }

    #[test]
    fn re_export_leaves_nothing_of_the_old_one() {
        let s = Scratch::new("reexport");
        let card = with_profile(&s.0, "77777777777777777777");
        let out = s.0.join("out");
        export(&s.0, Family::Idz, &card, &out).unwrap();
        // The profile is replaced by one that was never saved.
        std::fs::remove_file(profile_file(&s.0, card.id, "save")).unwrap();
        let folder = export(&s.0, Family::Idz, &card, &out).unwrap();
        assert!(!folder.join("profile.save").exists());
    }

    #[test]
    fn import_refuses_wrong_sizes_and_empty_paths() {
        let s = Scratch::new("badimport");
        let folder = s.0.join("bad");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("card.txt"), "88888888888888888888\n").unwrap();
        std::fs::write(folder.join("profile.create"), b"x").unwrap();
        assert!(import(&s.0, Family::Idz, &folder).is_err());
        std::fs::write(folder.join("profile.create"), create_data()).unwrap();
        std::fs::write(folder.join("profile.save"), b"short").unwrap();
        assert!(import(&s.0, Family::Idz, &folder).is_err());
        assert!(import(&s.0, Family::Idz, Path::new("")).is_err());
        std::fs::remove_file(folder.join("profile.save")).unwrap();
        assert!(import(&s.0, Family::Idz, &folder).is_ok());
    }

    #[test]
    fn only_decimal_numbers_are_accepted() {
        let s = Scratch::new("case");
        assert!(register(&s.0, Family::Idz, "ABCDEF0123456789ABCD").is_err());
        assert!(set_active(&s.0, "IDZ", "abcdef0123456789abcd").is_err());
        assert!(register(&s.0, Family::Idz, "01234567890123456789").is_ok());
    }

    fn wm_save(root: &Path, number: &str, user_id: u32, car_id: u32) {
        let user = WmUser {
            access_code: number.to_owned(),
            user_id,
            cars: vec![revlink_title::wm::CarRecord { car_id, car: serde_json::json!({"level": 7}), state: serde_json::json!({"play_count": 3}), ..Default::default() }],
            ..Default::default()
        };
        WmStore::open(&wm_dir(root)).unwrap().save(&user).unwrap();
    }

    #[test]
    fn wangan_cards_are_the_saves_and_the_reader() {
        let s = Scratch::new("wm-list");
        wm_save(&s.0, "12121212121212121212", 11, 21);
        // The Initial D registry does not show up, nor does Wangan show in it.
        register(&s.0, Family::Idz, "99999999999999999999").unwrap();
        let cards = list(&s.0, Family::Wangan, Some("34343434343434343434"));
        assert_eq!(cards.iter().map(|c| c.number.as_str()).collect::<Vec<_>>(), ["12121212121212121212", "34343434343434343434"]);
        assert_eq!(cards[0].profile.as_ref().unwrap().summary.as_deref(), Some("1 car · level 7 · 3 plays"));
        assert!(cards[1].profile.is_none());
        assert_eq!(list(&s.0, Family::Idz, None).len(), 1);
    }

    #[test]
    fn wangan_export_and_import_round_trip() {
        let a = Scratch::new("wm-a");
        let b = Scratch::new("wm-b");
        wm_save(&a.0, "12121212121212121212", 11, 21);
        let card = wm_card(&a.0, "12121212121212121212");
        let folder = export(&a.0, Family::Wangan, &card, &a.0.join("out")).unwrap();
        let imported = import(&b.0, Family::Wangan, &folder).unwrap();
        assert_eq!(imported.profile.unwrap().summary.as_deref(), Some("1 car · level 7 · 3 plays"));
        assert!(import(&b.0, Family::Wangan, &folder).is_err(), "an existing save is not replaced");
        // The other game's cards refuse it, and the other way round.
        assert!(import(&b.0, Family::Idz, &folder).unwrap_err().to_string().contains("Wangan"));
        // An Initial D folder is refused by Wangan.
        let idz = with_profile(&a.0, "12121212121212121212");
        let idz_folder = export(&a.0, Family::Idz, &idz, &a.0.join("out")).unwrap();
        assert!(import(&b.0, Family::Wangan, &idz_folder).unwrap_err().to_string().contains("Initial D"));
        // Both exports of one number live side by side and both still import.
        assert!(folder.join(WM_EXPORT).is_file() && idz_folder.join("profile.create").is_file());
        assert!(import(&b.0, Family::Idz, &idz_folder).is_ok());
    }

    #[test]
    fn wangan_import_refuses_ids_already_in_use() {
        let a = Scratch::new("wm-clash-a");
        let b = Scratch::new("wm-clash-b");
        wm_save(&a.0, "12121212121212121212", 11, 21);
        let folder = export(&a.0, Family::Wangan, &wm_card(&a.0, "12121212121212121212"), &a.0.join("out")).unwrap();
        wm_save(&b.0, "56565656565656565656", 11, 99);
        let clash = |r: std::io::Result<CardInfo>| r.unwrap_err().to_string();
        assert!(clash(import(&b.0, Family::Wangan, &folder)).contains("same id"));
        assert!(!wm_file(&b.0, "12121212121212121212").exists());
        // A save for another card whose car id clashes is refused too.
        let c = Scratch::new("wm-clash-c");
        wm_save(&c.0, "56565656565656565656", 12, 21);
        assert!(clash(import(&c.0, Family::Wangan, &folder)).contains("same id"));
        // A player id that is a car id here is refused too (the lookups are by id only).
        let d = Scratch::new("wm-clash-d");
        wm_save(&d.0, "56565656565656565656", 12, 11);
        assert!(clash(import(&d.0, Family::Wangan, &folder)).contains("same id"));
        // Missing ids are refused.
        let e = Scratch::new("wm-clash-e");
        wm_save(&e.0, "12121212121212121212", 0, 5);
        let zero = export(&e.0, Family::Wangan, &wm_card(&e.0, "12121212121212121212"), &e.0.join("out")).unwrap();
        assert!(clash(import(&Scratch::new("wm-clash-f").0, Family::Wangan, &zero)).contains("missing or repeated"));
    }

    #[test]
    fn deleting_a_wangan_card_keeps_a_copy_and_leaves_initial_d_alone() {
        let s = Scratch::new("wm-delete");
        wm_save(&s.0, "12121212121212121212", 11, 21);
        wm_save(&s.0, "34343434343434343434", 12, 22);
        set_active(&s.0, "WMMT6RR", "12121212121212121212").unwrap();
        // An Initial D reader holding the same number, a game that is not
        // installed any more, and the same card in the Initial D registry.
        set_active(&s.0, "IDZv2", "12121212121212121212").unwrap();
        set_active(&s.0, "IDZ_GONE", "12121212121212121212").unwrap();
        let idz = with_profile(&s.0, "12121212121212121212");
        assert!(used_by_other_family(&s.0, Family::Wangan, "12121212121212121212"));
        let card = wm_card(&s.0, "12121212121212121212");
        let done = delete_card(&s.0, Family::Wangan, &card, &["WMMT6RR".to_owned()]).unwrap();
        let backup = done.backup.unwrap();
        assert!(backup.join(WM_EXPORT).is_file());
        assert!(backup.file_name().unwrap().to_str().unwrap().contains("-wm-"));
        assert!(!wm_file(&s.0, "12121212121212121212").exists());
        assert_eq!(active(&s.0, "WMMT6RR").as_deref(), Some("34343434343434343434"));
        assert_eq!(active(&s.0, "IDZv2").as_deref(), Some("12121212121212121212"));
        assert_eq!(active(&s.0, "IDZ_GONE").as_deref(), Some("12121212121212121212"));
        // And the Initial D registry and profile were not touched.
        let still = list(&s.0, Family::Idz, None);
        assert_eq!(still.len(), 1);
        assert!(still[0].profile.is_some() && still[0].id == idz.id);
    }
}

