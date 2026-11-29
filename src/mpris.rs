// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The music player on the desktop, through MPRIS over D-Bus: Cinnamon's sound applet (and
//! GNOME's, KDE's, playerctl…) shows the playing track with its cover and buttons, and the
//! keyboard's media keys work.
//!
//! The page keeps the queue and tells this side what plays (`mpris_update`); what the desktop
//! asks for (play, next, seek, volume…) goes back to the page as an `mpris` event and takes
//! the same way as the music bar's buttons. Without a session bus there is simply no MPRIS.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const OBJECT: &str = "/org/mpris/MediaPlayer2";
const BUS_NAME: &str = "org.mpris.MediaPlayer2.qommander";

#[derive(Default)]
pub struct Mpris {
    conn: Mutex<Option<zbus::blocking::Connection>>,
    state: Arc<Mutex<Now>>,
}

/// What plays, as the page last told it.
#[derive(Default)]
struct Now {
    status: Status,
    track: Option<TrackNow>,
    /// Where it was at `at`; while playing, the position moves on from there.
    ms: u64,
    at: Option<Instant>,
    volume: f64,
    can_next: bool,
    can_prev: bool,
    can_seek: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Playing => "Playing",
            Status::Paused => "Paused",
            Status::Stopped => "Stopped",
        }
    }
}

#[derive(Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TrackNow {
    /// Its place in the queue: the track id, so the same file queued twice is two tracks.
    index: usize,
    path: String,
    title: String,
    artist: String,
    album: String,
    track: Option<u32>,
    duration_ms: u64,
    cover: bool,
    /// The cover as a file:// URL (worked out here, not sent by the page).
    #[serde(skip)]
    art: Option<String>,
}

impl TrackNow {
    /// Changed enough for the desktop to show it anew (the cover follows the path).
    fn same(&self, o: &TrackNow) -> bool {
        (self.index, &self.path, &self.title, &self.artist, &self.album, self.track, self.duration_ms)
            == (o.index, &o.path, &o.title, &o.artist, &o.album, o.track, o.duration_ms)
    }
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    /// "playing", "paused" or "stopped".
    status: String,
    track: Option<TrackNow>,
    ms: u64,
    volume: f64,
    can_next: bool,
    can_prev: bool,
    can_seek: bool,
    /// The position jumped (a seek, or back to the start): clients that move a slider by
    /// themselves are told.
    #[serde(default)]
    seeked: bool,
}

/// What the desktop asks the page to do.
#[derive(Serialize, Clone)]
#[serde(tag = "action", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Ask {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Relative, in milliseconds.
    Seek { offset_ms: i64 },
    /// Absolute, in milliseconds.
    SetPosition { ms: u64 },
    Volume { volume: f64 },
}

fn track_id(index: usize) -> ObjectPath<'static> {
    ObjectPath::try_from(format!("/se/qutrit/Qommander/track/{index}")).expect("a valid object path")
}

impl Now {
    fn position_ms(&self) -> u64 {
        let moved = match (self.status, self.at) {
            (Status::Playing, Some(at)) => at.elapsed().as_millis() as u64,
            _ => 0,
        };
        let ms = self.ms + moved;
        match &self.track {
            Some(t) if t.duration_ms > 0 => ms.min(t.duration_ms),
            _ => ms,
        }
    }

    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut m = HashMap::new();
        let Some(t) = &self.track else {
            // "No track": only the id, as the spec asks.
            m.insert("mpris:trackid".into(), owned(Value::from(ObjectPath::from_static_str_unchecked("/org/mpris/MediaPlayer2/TrackList/NoTrack"))));
            return m;
        };
        m.insert("mpris:trackid".into(), owned(Value::from(track_id(t.index))));
        if t.duration_ms > 0 {
            m.insert("mpris:length".into(), owned(Value::from(t.duration_ms as i64 * 1000)));
        }
        m.insert("xesam:title".into(), owned(Value::from(t.title.clone())));
        if !t.artist.is_empty() {
            m.insert("xesam:artist".into(), owned(Value::from(vec![t.artist.clone()])));
        }
        if !t.album.is_empty() {
            m.insert("xesam:album".into(), owned(Value::from(t.album.clone())));
        }
        if let Some(n) = t.track {
            m.insert("xesam:trackNumber".into(), owned(Value::from(n as i32)));
        }
        m.insert("xesam:url".into(), owned(Value::from(crate::music::file_uri(Path::new(&t.path)))));
        if let Some(art) = &t.art {
            m.insert("mpris:artUrl".into(), owned(Value::from(art.clone())));
        }
        m
    }
}

fn owned(v: Value<'_>) -> OwnedValue {
    // Only values holding file descriptors can fail, and none here do.
    OwnedValue::try_from(v).expect("no file descriptors")
}

struct Root {
    app: AppHandle,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }

    /// Not offered (CanQuit is false): quitting goes through the window, which finishes a
    /// recording first.
    fn quit(&self) {}

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn can_raise(&self) -> bool {
        true
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn identity(&self) -> String {
        "Qommander".into()
    }
    /// The menu entry's name, for the icon.
    #[zbus(property(emits_changed_signal = "const"))]
    fn desktop_entry(&self) -> String {
        "qommander".into()
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct Player {
    app: AppHandle,
    state: Arc<Mutex<Now>>,
}

impl Player {
    fn ask(&self, ask: Ask) {
        let _ = self.app.emit("mpris", ask);
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.ask(Ask::Next);
    }
    fn previous(&self) {
        self.ask(Ask::Previous);
    }
    fn pause(&self) {
        self.ask(Ask::Pause);
    }
    fn play_pause(&self) {
        self.ask(Ask::PlayPause);
    }
    fn stop(&self) {
        self.ask(Ask::Stop);
    }
    fn play(&self) {
        self.ask(Ask::Play);
    }
    /// `offset` in microseconds, either way.
    fn seek(&self, offset: i64) {
        self.ask(Ask::Seek { offset_ms: offset / 1000 });
    }
    /// Ignored unless `track_id` is still the current track (the spec's guard against a
    /// slider dragged while the track changed).
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let now = self.state.lock().unwrap();
        let Some(t) = &now.track else { return };
        if track_id.as_str() != self::track_id(t.index).as_str() || position < 0 || (t.duration_ms > 0 && position as u64 / 1000 > t.duration_ms) {
            return;
        }
        drop(now);
        self.ask(Ask::SetPosition { ms: position as u64 / 1000 });
    }
    fn open_uri(&self, _uri: String) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported("Qommander plays files from its panels".into()))
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.state.lock().unwrap().status.as_str().into()
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn set_rate(&mut self, _rate: f64) {}
    #[zbus(property(emits_changed_signal = "const"))]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.state.lock().unwrap().metadata()
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.state.lock().unwrap().volume
    }
    #[zbus(property)]
    fn set_volume(&mut self, volume: f64) {
        self.ask(Ask::Volume { volume: volume.clamp(0.0, 1.0) });
    }
    /// Asked for when needed, never signalled (the spec's rule); `Seeked` tells of jumps.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.state.lock().unwrap().position_ms() as i64 * 1000
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.state.lock().unwrap().can_next
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.state.lock().unwrap().can_prev
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.state.lock().unwrap().track.is_some()
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.state.lock().unwrap().track.is_some()
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.state.lock().unwrap().can_seek
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;
}

/// Puts the player on the session bus (in the background: a slow or missing bus must not
/// hold up the window).
pub fn start(app: AppHandle) {
    std::thread::Builder::new()
        .name("mpris".into())
        .spawn(move || {
            let mpris = app.state::<Mpris>();
            match connect(&app, &mpris.state) {
                Ok(conn) => *mpris.conn.lock().unwrap() = Some(conn),
                Err(e) => eprintln!("Qommander: no MPRIS on the session bus ({e})"),
            }
        })
        .ok();
}

fn connect(app: &AppHandle, state: &Arc<Mutex<Now>>) -> zbus::Result<zbus::blocking::Connection> {
    // The usual name; a second Qommander on the same bus (another user's session can't be)
    // takes one of its own, as the spec allows.
    let names = [BUS_NAME.to_string(), format!("{BUS_NAME}.instance{}", std::process::id())];
    let mut last = None;
    for name in names {
        let built = zbus::blocking::connection::Builder::session()?
            .name(name)?
            .serve_at(OBJECT, Root { app: app.clone() })?
            .serve_at(OBJECT, Player { app: app.clone(), state: Arc::clone(state) })?
            .build();
        match built {
            Ok(conn) => return Ok(conn),
            Err(e) => last = Some(e),
        }
    }
    Err(last.expect("tried at least one name"))
}

/// The page's word on what plays. Only what changed is signalled to the desktop.
#[tauri::command(async)]
pub fn mpris_update(mpris: State<Mpris>, update: Update) {
    let status = match update.status.as_str() {
        "playing" => Status::Playing,
        "paused" => Status::Paused,
        _ => Status::Stopped,
    };
    let mut track = update.track;
    // The cover is found (and written out) only when the track changes, outside the lock.
    let old_track = mpris.state.lock().unwrap().track.clone();
    let track_changed = match (&old_track, &track) {
        (Some(a), Some(b)) => !a.same(b),
        (None, None) => false,
        _ => true,
    };
    if let Some(t) = &mut track {
        t.art = match &old_track {
            Some(o) if o.path == t.path => o.art.clone(),
            _ => dirs::cache_dir().and_then(|c| art_url(t, &c.join("qommander").join("mpris"))),
        };
    }
    let mut changed = Changed::default();
    let position_us;
    {
        let mut now = mpris.state.lock().unwrap();
        changed.status = now.status != status;
        changed.metadata = track_changed || now.track.as_ref().map(|t| &t.art) != track.as_ref().map(|t| &t.art);
        changed.volume = (now.volume - update.volume).abs() > 1e-4;
        changed.can = (now.can_next, now.can_prev, now.can_seek, now.track.is_some())
            != (update.can_next, update.can_prev, update.can_seek, track.is_some());
        *now = Now {
            status,
            track,
            ms: update.ms,
            at: Some(Instant::now()),
            volume: update.volume,
            can_next: update.can_next,
            can_prev: update.can_prev,
            can_seek: update.can_seek,
        };
        position_us = now.position_ms() as i64 * 1000;
    }
    let Some(conn) = mpris.conn.lock().unwrap().clone() else { return };
    let Ok(iface) = conn.object_server().interface::<_, Player>(OBJECT) else { return };
    let emitter = iface.signal_emitter().clone();
    let player = iface.get();
    zbus::block_on(async {
        if changed.status {
            let _ = player.playback_status_changed(&emitter).await;
        }
        if changed.metadata {
            let _ = player.metadata_changed(&emitter).await;
        }
        if changed.volume {
            let _ = player.volume_changed(&emitter).await;
        }
        if changed.can {
            let _ = player.can_go_next_changed(&emitter).await;
            let _ = player.can_go_previous_changed(&emitter).await;
            let _ = player.can_play_changed(&emitter).await;
            let _ = player.can_pause_changed(&emitter).await;
            let _ = player.can_seek_changed(&emitter).await;
        }
        if update.seeked {
            let _ = Player::seeked(&emitter, position_us).await;
        }
    });
}

#[derive(Default)]
struct Changed {
    status: bool,
    metadata: bool,
    volume: bool,
    can: bool,
}

/// Sent for a track without a cover. Leaving the cover out, as MPRIS allows, isn't enough:
/// Cinnamon's sound applet (6.6) then keeps showing the previous track's picture in its menu.
const NO_COVER: &[u8] = include_bytes!("../resources/no-cover.png");

/// The cover as a file:// URL: the picture in the file's tags, written to the cache (the
/// desktop reads art from files only), else a cover image beside the track, else `NO_COVER`.
fn art_url(t: &TrackNow, cache: &Path) -> Option<String> {
    let path = Path::new(&t.path);
    if t.cover
        && let Some((mime, data)) = crate::music::cover_picture(path)
        && let Some(file) = write_art(cache, &t.path, &mime, &data)
    {
        return Some(crate::music::file_uri(&file));
    }
    if let Some(f) = path.parent().and_then(folder_art) {
        return Some(crate::music::file_uri(&f));
    }
    // One name for every coverless track: the same picture, read once.
    write_art(cache, "\0no-cover", "image/png", NO_COVER).map(|f| crate::music::file_uri(&f))
}

/// `<cache>/cover-<hash>.<ext>` (cache is ~/.cache/qommander/mpris), the only file there: the
/// one before goes.
fn write_art(dir: &Path, track: &str, mime: &str, data: &[u8]) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let ext = match mime {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/webp" => "webp",
        _ => "jpg",
    };
    // A name per track: applets cache pictures by URL.
    let name = format!("cover-{:016x}.{ext}", xxhash_rust::xxh3::xxh3_64(track.as_bytes()));
    let file = dir.join(&name);
    if !file.exists() {
        let tmp = dir.join(format!(".{name}.part"));
        std::fs::write(&tmp, data).ok()?;
        std::fs::rename(&tmp, &file).ok()?;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_name() != name.as_str() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    Some(file)
}

/// cover.jpg, folder.png, front.jpg… beside the track (any case).
fn folder_art(dir: &Path) -> Option<PathBuf> {
    const STEMS: &[&str] = &["cover", "folder", "front", "album", "albumart"];
    const EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];
    let mut found: Vec<(usize, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let stem = p.file_stem()?.to_str()?.to_lowercase();
            let ext = p.extension()?.to_str()?.to_lowercase();
            let rank = STEMS.iter().position(|s| *s == stem)?;
            (EXTS.contains(&ext.as_str()) && p.is_file()).then_some((rank, p))
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(index: usize, duration_ms: u64) -> TrackNow {
        TrackNow { index, path: "/m/a b.flac".into(), title: "A".into(), artist: "X".into(), album: String::new(), track: Some(3), duration_ms, cover: false, art: None }
    }

    #[test]
    fn position_moves_only_while_playing_and_stops_at_the_end() {
        let at = Some(Instant::now() - std::time::Duration::from_millis(500));
        let mut now = Now { status: Status::Paused, track: Some(track(0, 10_000)), ms: 1000, at, ..Now::default() };
        assert_eq!(now.position_ms(), 1000);
        now.status = Status::Playing;
        assert!((1500..1700).contains(&now.position_ms()));
        now.ms = 9_900;
        assert_eq!(now.position_ms(), 10_000);
    }

    #[test]
    fn metadata_has_the_spec_keys() {
        let now = Now { track: Some(track(4, 2000)), ..Now::default() };
        let m = now.metadata();
        assert_eq!(m.len(), 6); // trackid, length, title, artist, trackNumber, url (no album, no art)
        assert_eq!(i64::try_from(&m["mpris:length"]).unwrap(), 2_000_000);
        assert_eq!(<&str>::try_from(&m["xesam:url"]).unwrap(), "file:///m/a%20b.flac");
        assert_eq!(*m["mpris:trackid"], Value::from(track_id(4)));
        let empty = Now::default().metadata();
        assert_eq!(empty.len(), 1);
    }

    #[test]
    fn a_track_without_a_cover_gets_the_placeholder() {
        let base = std::env::temp_dir().join(format!("qommander-mpris-nocover-{}", std::process::id()));
        let (music, cache) = (base.join("music"), base.join("cache"));
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("cover-0000000000000001.jpg"), b"the cover before").unwrap();
        let mut t = track(0, 1000);
        t.path = music.join("a.flac").to_string_lossy().into_owned();
        let url = art_url(&t, &cache).expect("a placeholder");
        let files: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(files.len(), 1, "the cover before is gone");
        assert_eq!(url, crate::music::file_uri(&files[0]));
        assert_eq!(std::fs::read(&files[0]).unwrap(), NO_COVER);
        // The same URL for the next coverless track; a folder cover still wins.
        assert_eq!(art_url(&t, &cache).unwrap(), url);
        std::fs::write(music.join("cover.jpg"), b"jpg").unwrap();
        assert_eq!(art_url(&t, &cache).unwrap(), crate::music::file_uri(&music.join("cover.jpg")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn folder_art_prefers_cover_over_folder() {
        let dir = std::env::temp_dir().join(format!("qommander-mpris-art-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["Folder.JPG", "cover.png", "notes.txt"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        assert_eq!(folder_art(&dir), Some(dir.join("cover.png")));
        std::fs::remove_file(dir.join("cover.png")).unwrap();
        assert_eq!(folder_art(&dir), Some(dir.join("Folder.JPG")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
