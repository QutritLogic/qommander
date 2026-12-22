// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings and open tabs, kept in ~/.config/qommander/state.json. The keys are those the web
//! UI kept in its page storage up to 0.39, so its saved state carries over (see `migrate`).
//! Keys this version doesn't use yet are kept as they are.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub show_hidden: bool,
    pub conflict: String,
    pub verify: String,
    pub select_mask: String,
    pub search: String,
    pub theme: String,
    pub theme_favs: Vec<String>,
    pub zoom: f32,
    pub ext_in_name: bool,
    pub split: f32,
    pub favourites: Vec<Favourite>,
    pub terminal: String,
    pub visits: Map<String, Value>,
    pub file_colors: Vec<FileColor>,
    pub pack_into: String,
    pub unpack_into: String,
    pub mkdir_enter: bool,
    pub cmd_history: Vec<String>,
    pub syntax_colors: bool,
    pub line_numbers: bool,
    pub checksum_sum: String,
    pub space_plays: bool,
    /// Everything else, kept for the features still to come over from the web UI.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            show_hidden: false,
            conflict: "older".into(),
            verify: String::new(),
            select_mask: "*.*".into(),
            search: "*".into(),
            theme: "system".into(),
            theme_favs: Vec::new(),
            zoom: 1.0,
            ext_in_name: false,
            split: 0.5,
            favourites: Vec::new(),
            terminal: String::new(),
            visits: Map::new(),
            file_colors: Vec::new(),
            pack_into: "other".into(),
            unpack_into: "other".into(),
            mkdir_enter: true,
            cmd_history: Vec::new(),
            syntax_colors: true,
            line_numbers: true,
            checksum_sum: "sha256".into(),
            space_plays: true,
            rest: Map::new(),
        }
    }
}

/// A favourite folder and the name it shows under in Places. 0.39.0 keeps `{name, path}`;
/// early native test builds kept the bare path, which is still read.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(from = "FavouriteRepr")]
pub struct Favourite {
    pub name: String,
    pub path: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FavouriteRepr {
    Full { name: String, path: String },
    Path(String),
}

impl From<FavouriteRepr> for Favourite {
    fn from(r: FavouriteRepr) -> Self {
        match r {
            FavouriteRepr::Full { name, path } => Favourite { name, path },
            FavouriteRepr::Path(path) => {
                let name = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("/").to_string();
                Favourite { name, path }
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct FileColor {
    pub mask: String,
    pub color: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Sort {
    pub key: String,
    pub desc: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Sort { key: "name".into(), desc: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SavedTab {
    pub path: String,
    pub sort: Sort,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jump: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SavedPane {
    pub cur: usize,
    pub tabs: Vec<SavedTab>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Stored {
    pub settings: Settings,
    pub active: String,
    pub panes: Map<String, Value>,
}

impl Stored {
    pub fn pane(&self, id: &str) -> SavedPane {
        self.panes.get(id).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }
}

pub fn state_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("qommander").join("state.json")
}

pub fn load() -> Stored {
    let text = std::fs::read_to_string(state_file()).ok().or_else(migrate);
    text.map(|t| parse(&t)).unwrap_or_default()
}

/// Reads the state. A setting whose value this version can't read is left out (and logged),
/// rather than losing every other setting with it.
fn parse(text: &str) -> Stored {
    let Ok(mut v) = serde_json::from_str::<Value>(text) else {
        return Stored::default();
    };
    if let Some(Value::Object(settings)) = v.get_mut("settings") {
        let bad: Vec<String> = settings
            .iter()
            .filter(|(k, val)| {
                let one = Value::Object(Map::from_iter([((*k).clone(), (*val).clone())]));
                serde_json::from_value::<Settings>(one).is_err()
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in bad {
            eprintln!("qommander: setting {k} not understood, left out");
            settings.remove(&k);
        }
    }
    serde_json::from_value(v).unwrap_or_default()
}

/// Writes atomically: a crash mid-write never leaves half a file.
pub fn save(stored: &Stored) -> Result<(), String> {
    let path = state_file();
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.part");
    let text = serde_json::to_string_pretty(stored).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// One value of the web UI's page storage (see `migrate`).
pub fn read_web_key(key: &str) -> Option<String> {
    let dir = dirs::data_dir()?.join("se.qutrit.qommander").join("localstorage");
    let db = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "localstorage"))?;
    let conn = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let bytes: Vec<u8> = conn.query_row("SELECT value FROM ItemTable WHERE key = ?1", [key], |r| r.get(0)).ok()?;
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).ok()
}

/// The state the web UI (0.39 and older) kept in WebKitGTK's page storage: an SQLite file in
/// ~/.local/share/se.qutrit.qommander/localstorage, values stored as UTF-16. Read only.
fn migrate() -> Option<String> {
    let text = read_web_key("qommander-state").or_else(|| read_web_key("xcommander-state"))?;
    serde_json::from_str::<Value>(&text).ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_favourites_of_both_kinds_and_skips_bad_settings() {
        let s = parse(r#"{"settings":{"favourites":[{"name":"Music","path":"/home/u/Music"},"/srv/data/"],"zoom":"big","showHidden":true}}"#);
        assert_eq!(s.settings.favourites[0], Favourite { name: "Music".into(), path: "/home/u/Music".into() });
        assert_eq!(s.settings.favourites[1], Favourite { name: "data".into(), path: "/srv/data/".into() });
        assert!(s.settings.show_hidden, "a bad setting must not lose the others");
        assert_eq!(s.settings.zoom, 1.0);
        let out = serde_json::to_value(&s.settings).unwrap();
        assert_eq!(out["favourites"][0], serde_json::json!({"name": "Music", "path": "/home/u/Music"}));
    }

    #[test]
    fn keeps_unknown_keys() {
        let s: Stored = serde_json::from_str(r#"{"settings":{"showHidden":true,"musicVolume":0.5},"active":"right","panes":{"left":{"cur":1,"tabs":[{"path":"/a","sort":{"key":"size","desc":true}},{"path":"/b","sort":{"key":"name","desc":false},"pinned":true}]}}}"#).unwrap();
        assert!(s.settings.show_hidden);
        assert_eq!(s.settings.rest["musicVolume"], 0.5);
        let left = s.pane("left");
        assert_eq!(left.cur, 1);
        assert!(left.tabs[1].pinned);
        assert_eq!(left.tabs[0].sort.key, "size");
        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(back["settings"]["musicVolume"], 0.5);
        assert_eq!(s.pane("right").tabs.len(), 0);
    }
}
