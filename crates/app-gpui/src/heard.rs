//! How each person is heard here: their volume and whether they are muted, kept in the settings
//! under their chat key, so that two people of one name are apart and a new name changes nothing.
//! Someone whose key is not known (no chat with them yet) goes by their name, and so does what
//! versions before 0.6 kept (`voiceVolumes`, `voiceMuted`), until it is changed for a known key.

use crate::{set_setting, settings};
use serde_json::{Map, Value};
use std::sync::Mutex;

/// How one person is heard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Heard {
    /// Percent; 100: as they speak.
    pub volume: f64,
    pub muted: bool,
}

const AS_THEY_SPEAK: Heard = Heard { volume: 100.0, muted: false };

/// Everyone changed from "as they speak", as the settings hold them.
#[derive(Clone, Default)]
struct People {
    /// By key: {"volume", "muted"}. Kept also when as they speak: over what their name has.
    keys: Map<String, Value>,
    /// By name: percent.
    volumes: Map<String, Value>,
    /// By name.
    muted: Vec<String>,
}

const KEYS: &str = "voicePeople";
const VOLUMES: &str = "voiceVolumes";
const MUTED: &str = "voiceMuted";

impl People {
    fn read(s: &Map<String, Value>) -> Self {
        let map = |key: &str| s.get(key).and_then(Value::as_object).cloned().unwrap_or_default();
        let muted = s.get(MUTED).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect());
        Self { keys: map(KEYS), volumes: map(VOLUMES), muted: muted.unwrap_or_default() }
    }

    fn of(&self, key: Option<&str>, name: &str) -> Heard {
        if let Some(p) = key.and_then(|k| self.keys.get(k)) {
            let volume = p.get("volume").and_then(Value::as_f64).unwrap_or(AS_THEY_SPEAK.volume);
            return Heard { volume, muted: p.get("muted").and_then(Value::as_bool).unwrap_or(false) };
        }
        let volume = self.volumes.get(name).and_then(Value::as_f64).unwrap_or(AS_THEY_SPEAK.volume);
        Heard { volume, muted: self.muted.iter().any(|n| n == name) }
    }

    fn set(&mut self, key: Option<&str>, name: &str, h: Heard) {
        if let Some(k) = key {
            self.keys.insert(k.into(), serde_json::json!({ "volume": h.volume, "muted": h.muted }));
            return;
        }
        self.muted.retain(|n| n != name);
        if h.muted {
            self.muted.push(name.into());
        }
        if h.volume == AS_THEY_SPEAK.volume {
            self.volumes.remove(name);
        } else {
            self.volumes.insert(name.into(), h.volume.into());
        }
    }
}

/// Read from the settings once, then kept here (asked on every refresh tick).
static PEOPLE: Mutex<Option<People>> = Mutex::new(None);

/// How a person is heard; `key`: their chat key, where known (`core::devices::heard_as`).
pub(crate) fn of(key: Option<&str>, name: &str) -> Heard {
    PEOPLE.lock().unwrap().get_or_insert_with(|| People::read(&settings())).of(key, name)
}

pub(crate) fn save_volume(key: Option<&str>, name: &str, percent: f32) {
    save(key, name, |h| h.volume = percent.round() as f64);
}

pub(crate) fn save_muted(key: Option<&str>, name: &str, on: bool) {
    save(key, name, |h| h.muted = on);
}

fn save(key: Option<&str>, name: &str, change: impl FnOnce(&mut Heard)) {
    let now = {
        let mut all = PEOPLE.lock().unwrap();
        let p = all.get_or_insert_with(|| People::read(&settings()));
        let mut h = p.of(key, name);
        change(&mut h);
        p.set(key, name, h);
        p.clone()
    };
    if key.is_some() {
        return set_setting(KEYS, now.keys.into());
    }
    set_setting(VOLUMES, now.volumes.into());
    set_setting(MUTED, now.muted.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(volume: f64, muted: bool) -> Heard {
        Heard { volume, muted }
    }

    #[test]
    fn two_people_of_one_name_are_apart() {
        let mut p = People::default();
        p.set(Some("k1"), "Bob", heard(40.0, true));
        assert_eq!(p.of(Some("k1"), "Bob"), heard(40.0, true));
        assert_eq!(p.of(Some("k2"), "Bob"), AS_THEY_SPEAK);
        // Under a new name too; not someone else who took the old one and has no key here.
        assert_eq!(p.of(Some("k1"), "Robert"), heard(40.0, true));
        assert_eq!(p.of(None, "Bob"), AS_THEY_SPEAK);
    }

    #[test]
    fn what_was_kept_by_name_holds_until_changed() {
        let s = serde_json::json!({ "voiceVolumes": { "Bob": 60.0 }, "voiceMuted": ["Bob"] });
        let mut p = People::read(s.as_object().unwrap());
        assert_eq!(p.of(Some("k1"), "Bob"), heard(60.0, true));
        // Unmuted by hand: for that person, their volume as it was.
        p.set(Some("k1"), "Bob", heard(60.0, false));
        assert_eq!(p.of(Some("k1"), "Bob"), heard(60.0, false));
        // As they speak again: not back to what the name has.
        p.set(Some("k1"), "Bob", AS_THEY_SPEAK);
        assert_eq!(p.of(Some("k1"), "Bob"), AS_THEY_SPEAK);
        assert_eq!(p.of(None, "Bob"), heard(60.0, true));
    }

    #[test]
    fn it_reads_back_what_it_keeps() {
        let mut p = People::default();
        p.set(Some("k1"), "Bob", heard(150.0, false));
        p.set(None, "Ann", heard(20.0, true));
        p.set(None, "Eve", heard(20.0, true));
        p.set(None, "Eve", AS_THEY_SPEAK);
        let mut s = Map::new();
        s.insert(KEYS.into(), p.keys.clone().into());
        s.insert(VOLUMES.into(), p.volumes.clone().into());
        s.insert(MUTED.into(), p.muted.clone().into());
        let back = People::read(&s);
        assert_eq!((back.of(Some("k1"), "Bob"), back.of(None, "Ann")), (heard(150.0, false), heard(20.0, true)));
        assert!(back.muted == ["Ann"] && back.volumes.len() == 1);
    }
}
