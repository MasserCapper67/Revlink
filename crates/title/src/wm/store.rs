//! Saved players, one JSON file per card.
//!
//! A card is named by its 20-digit access code. A file holds the player's
//! ids, cars and tutorial progress; game messages inside it (a car, its
//! settings, the totals the game reads back) are kept as JSON of the
//! message itself, so the file does not depend on how the game numbers its
//! fields.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CarRecord {
    pub car_id: u32,
    /// The `Car` message.
    pub car: Value,
    /// The `CarSetting` message.
    pub setting: Value,
    /// A partial `LoadCarResponse`: totals, scores and progress.
    pub state: Value,
    /// `CarItem` messages the car owns.
    pub items: Vec<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub access_code: String,
    pub chip_id: String,
    pub user_id: u32,
    pub cars: Vec<CarRecord>,
    /// Numbers of the tutorials already shown.
    pub tutorials: Vec<i32>,
}

impl User {
    pub fn car_mut(&mut self, car_id: u32) -> Option<&mut CarRecord> {
        self.cars.iter_mut().find(|c| c.car_id == car_id)
    }
}

pub struct Store {
    dir: PathBuf,
    /// Writers take turns; the game sends requests one at a time anyway.
    lock: Mutex<()>,
}

/// The digits of an access code, which is all a file name may be made of.
pub fn card_key(access_code: &str) -> Option<String> {
    let digits: String = access_code.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty() && digits.len() <= 32).then_some(digits)
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Store> {
        std::fs::create_dir_all(dir)?;
        Ok(Store { dir: dir.to_owned(), lock: Mutex::new(()) })
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    pub fn all(&self) -> Vec<User> {
        let mut users = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                if entry.path().extension().is_some_and(|e| e == "json")
                    && let Ok(text) = std::fs::read_to_string(entry.path())
                    && let Ok(user) = serde_json::from_str::<User>(&text)
                {
                    users.push(user);
                }
            }
        }
        users
    }

    pub fn by_card(&self, access_code: &str) -> Option<User> {
        let text = std::fs::read_to_string(self.path(&card_key(access_code)?)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn by_user(&self, user_id: u32) -> Option<User> {
        self.all().into_iter().find(|u| u.user_id == user_id)
    }

    pub fn by_car(&self, car_id: u32) -> Option<User> {
        self.all().into_iter().find(|u| u.cars.iter().any(|c| c.car_id == car_id))
    }

    /// An id nobody uses yet. The game keeps ids in 31 bits.
    pub fn new_id(&self) -> u32 {
        let users = self.all();
        loop {
            let id = rand::random_range(1 << 20..1u32 << 31);
            if !users.iter().any(|u| u.user_id == id || u.cars.iter().any(|c| c.car_id == id)) {
                return id;
            }
        }
    }

    /// Writes the player's file, through a temporary one so a crash never
    /// leaves half a profile.
    pub fn save(&self, user: &User) -> std::io::Result<()> {
        let key = card_key(&user.access_code).ok_or_else(|| std::io::Error::other("no access code"))?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.path(&key);
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(user).map_err(std::io::Error::other)?)?;
        std::fs::rename(temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("revlink-wmstore-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn saves_and_finds_players() {
        let dir = scratch("a");
        let store = Store::open(&dir).unwrap();
        assert!(store.by_card("30764352518498791337").is_none());
        let mut user = User { access_code: "30764352518498791337".into(), user_id: store.new_id(), ..Default::default() };
        user.cars.push(CarRecord { car_id: store.new_id(), ..Default::default() });
        store.save(&user).unwrap();
        assert_eq!(store.by_card("3076 4352 5184 9879 1337"), Some(user.clone()));
        assert_eq!(store.by_user(user.user_id), Some(user.clone()));
        assert_eq!(store.by_car(user.cars[0].car_id), Some(user.clone()));
        assert!(store.by_car(1).is_none());
        // No leftovers from the atomic write.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_cards_without_digits() {
        assert_eq!(card_key("../etc"), None);
        assert_eq!(card_key("12ab34").as_deref(), Some("1234"));
        let dir = scratch("b");
        let store = Store::open(&dir).unwrap();
        assert!(store.save(&User::default()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ids_stay_in_31_bits() {
        let dir = scratch("c");
        let store = Store::open(&dir).unwrap();
        for _ in 0..50 {
            let id = store.new_id();
            assert!((1 << 20..1u32 << 31).contains(&id));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
