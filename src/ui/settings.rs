// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings and open tabs, kept in ~/.config/qommander/state.json. The keys are those the web
//! UI kept in its page storage up to 0.39, so its saved state carries over (see `migrate`).
//! Keys this version doesn't use yet are kept as they are.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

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
    /// Something to tell the user about reading the file.
    #[serde(skip)]
    pub warning: Option<String>,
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
    load_from(&state_file(), migrate)
}

/// Reads `path`, or what `earlier` versions left when there is none. A file that can't be read
/// is put aside first: the defaults used instead are saved over it.
fn load_from(path: &Path, earlier: impl FnOnce() -> Option<String>) -> Stored {
    let read = match std::fs::read(path) {
        Ok(bytes) => std::str::from_utf8(&bytes).ok().and_then(parse),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return earlier().and_then(|t| parse(&t)).unwrap_or_default(),
        Err(_) => None,
    };
    read.unwrap_or_else(|| {
        let aside = (1..)
            .map(|n| path.with_extension(if n == 1 { "json.bad".into() } else { format!("json.bad{n}") }))
            .find(|p| p.symlink_metadata().is_err())
            .expect("some name is free");
        let kept = match std::fs::rename(path, &aside) {
            Ok(()) => format!("it is kept as {}", aside.display()),
            Err(e) => format!("and it couldn't be put aside: {e}"),
        };
        let warning = format!("The settings in {} couldn't be read, so the defaults are used; {kept}", path.display());
        eprintln!("qommander: {warning}");
        Stored { warning: Some(warning), ..Default::default() }
    })
}

/// Reads the state. A setting whose value this version can't read is left out (and logged),
/// rather than losing every other setting with it.
fn parse(text: &str) -> Option<Stored> {
    let mut v = serde_json::from_str::<Value>(text).ok()?;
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
    serde_json::from_value(v).ok()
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
        let s = parse(r#"{"settings":{"favourites":[{"name":"Music","path":"/home/u/Music"},"/srv/data/"],"zoom":"big","showHidden":true}}"#)
        .unwrap();
        assert_eq!(s.settings.favourites[0], Favourite { name: "Music".into(), path: "/home/u/Music".into() });
        assert_eq!(s.settings.favourites[1], Favourite { name: "data".into(), path: "/srv/data/".into() });
        assert!(s.settings.show_hidden, "a bad setting must not lose the others");
        assert_eq!(s.settings.zoom, 1.0);
        let out = serde_json::to_value(&s.settings).unwrap();
        assert_eq!(out["favourites"][0], serde_json::json!({"name": "Music", "path": "/home/u/Music"}));
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("qommander-state-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("state.json");
        assert!(load_from(&state, || None).warning.is_none(), "no file is no fault");
        for (i, bad) in ["{\"settings\":{\"favourites\":[", "[1]"].into_iter().enumerate() {
            std::fs::write(&state, bad).unwrap();
            assert!(load_from(&state, || None).warning.is_some());
            let aside = dir.join(if i == 0 { "state.json.bad" } else { "state.json.bad2" });
            assert_eq!(std::fs::read_to_string(aside).unwrap(), bad);
            assert!(!state.exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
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
