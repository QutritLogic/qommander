// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The music player, as in 0.39.0: for listening, apart from quick view (which is for samples).
//! It keeps playing while you browse and works through a queue. Alt+Enter plays the selection
//! (one file: the folder's music from there on), Alt+Q adds to the queue, Alt+M pauses,
//! Alt+N / Alt+B next and previous, Alt+Shift+Q shows the queue in the other panel and
//! Alt+Shift+M gives it the whole window. The sound comes from player.rs, which streams and goes
//! on to the next track by itself; this side keeps the queue and tells it what follows.
//! Playlists are .m3u8 files: Enter on one plays it, and the queue saves as one. The desktop's
//! sound applet and media keys work through mpris.rs.

use super::theme::Theme;
use super::{App, fmt};
use crate::bus::Manager;
use crate::music::Track;
use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, pos2, vec2};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The formats the player decodes (music.rs).
pub fn is_music(name: &str) -> bool {
    let n = name.to_lowercase();
    ["mp3", "flac", "ogg", "oga", "m4a", "aac", "wav", "aif", "aiff"].iter().any(|e| n.ends_with(&format!(".{e}")))
}

pub fn is_playlist(name: &str) -> bool {
    let n = name.to_lowercase();
    n.ends_with(".m3u") || n.ends_with(".m3u8")
}

/// A track in the queue; `id` tells apart the same file queued twice.
#[derive(Clone)]
pub struct QTrack {
    id: u64,
    t: Track,
}

/// The levels of what plays, from player.rs.
#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct Meter {
    #[serde(default)]
    peak: Vec<f32>,
    #[serde(default)]
    bands: Vec<f32>,
    momentary: Option<f64>,
    short_term: Option<f64>,
    integrated: Option<f64>,
}

/// The level meters' peak hold.
#[derive(Default)]
pub(super) struct Hold {
    peaks: Vec<f32>,
    held: Vec<Instant>,
    last: Option<Instant>,
}

#[derive(Default)]
pub struct Music {
    queue: Vec<QTrack>,
    index: usize,
    /// The engine has the current track (playing or paused).
    loaded: bool,
    paused: bool,
    ms: u64,
    failures: u32,
    /// Where Play continues when nothing is loaded (after a restart).
    resume_at: u64,
    session: u64,
    next_id: u64,
    /// Selected tracks in the queue (by id, so moves don't disturb it) and the queue's cursor.
    qsel: HashSet<u64>,
    qcursor: usize,
    /// Music mode: the queue's panel takes the whole window.
    pub full: bool,
    /// While the seek bar is dragged: where it is (0..1).
    seeking: Option<f32>,
    meter: Option<(Meter, Instant)>,
    bands: super::analyzer::Bands,
    hold: Hold,
    /// The cover of a track: its path and the picture (None: it has none, or not read yet).
    cover: Option<(String, Option<egui::TextureHandle>)>,
    /// The details of the current track (audio_info), for the panel under the queue.
    info: Option<(String, Option<Value>)>,
    /// Scroll the queue to the playing track at the next drawing.
    scroll_now: bool,
    /// A drag in the queue: the tracks moving, where it started, whether it moves yet, the drop place.
    drag: Option<(Vec<u64>, f32, bool, usize)>,
    /// What MPRIS was last told.
    mpris_sent: String,
    /// Saving: what was written of the queue, and when to write next.
    saved_sig: (u64, usize),
    save_at: Option<Instant>,
    saved_second: u64,
}

impl Music {
    pub fn active(&self) -> bool {
        !self.queue.is_empty()
    }
    fn cur(&self) -> Option<&Track> {
        self.queue.get(self.index).map(|q| &q.t)
    }
    fn playing(&self) -> bool {
        self.loaded && !self.paused
    }
    fn pos(&self) -> u64 {
        if self.loaded { self.ms } else { self.resume_at }
    }
    fn wrap(&mut self, tracks: Vec<Track>) -> Vec<QTrack> {
        tracks
            .into_iter()
            .map(|t| {
                self.next_id += 1;
                QTrack { id: self.next_id, t }
            })
            .collect()
    }
}

/// 3:07 or 1:02:05.
pub fn dur(ms: u64) -> String {
    let s = (ms as f64 / 1000.0).round() as u64;
    let (h, m) = (s / 3600, s % 3600 / 60);
    if h > 0 { format!("{h}:{m:02}:{:02}", s % 60) } else { format!("{m}:{:02}", s % 60) }
}

fn player(app: &App) -> crate::bus::State<'_, crate::player::Player> {
    app.handle.state::<crate::player::Player>()
}

// ── settings ───────────────────────────────────────────────────────────

fn setting_bool(app: &App, key: &str, default: bool) -> bool {
    app.settings.rest.get(key).and_then(Value::as_bool).unwrap_or(default)
}
fn setting_f32(app: &App, key: &str, default: f32) -> f32 {
    app.settings.rest.get(key).and_then(Value::as_f64).map_or(default, |v| v as f32)
}
fn set_setting(app: &mut App, key: &str, v: impl Into<Value>) {
    app.settings.rest.insert(key.into(), v.into());
    app.save_soon();
}
fn volume(app: &App) -> f32 {
    setting_f32(app, "musicVolume", 0.8).clamp(0.0, 1.0)
}

// ── playing ────────────────────────────────────────────────────────────

/// Tells the engine which track follows the current one.
fn sync_next(app: &App) {
    if app.music.loaded {
        crate::player::player_next(player(app), app.music.queue.get(app.music.index + 1).map(|q| q.t.path.clone()));
    }
}

pub fn play(app: &mut App, i: usize, from_ms: u64) {
    let m = &mut app.music;
    if i >= m.queue.len() {
        // The end of the queue: stay on the last track, ready to play it again.
        crate::player::player_stop(player(app));
        let m = &mut app.music;
        (m.loaded, m.paused, m.ms) = (false, true, 0);
        return;
    }
    (m.index, m.loaded, m.paused, m.ms, m.resume_at) = (i, true, false, from_ms, 0);
    m.session += 1;
    super::audio::stop_for_music(app);
    let m = &mut app.music;
    m.scroll_now = true;
    let (path, next) = (m.queue[i].t.path.clone(), m.queue.get(i + 1).map(|q| q.t.path.clone()));
    let session = m.session;
    crate::player::player_load(app.handle.clone(), player(app), session, path, next, from_ms, false);
    save(app);
}

/// Plays (or with `add`, queues) the music in `paths`: files, folders and playlists.
pub fn start(app: &mut App, paths: Vec<String>, add: bool, start_path: Option<String>) {
    if paths.iter().any(|p| fmt::is_remote(p)) || app.tab().archive.is_some() {
        app.error("The music player plays files on this computer: copy them here first.");
        return;
    }
    app.spawn(
        move || crate::music::music_tracks(paths),
        move |app, r| {
            let tracks = match r {
                Ok(t) => t,
                Err(e) => return app.error(e),
            };
            if tracks.is_empty() {
                return app.error("No music there: MP3, FLAC, Ogg, M4A, WAV or AIFF files, or .m3u playlists.");
            }
            if add {
                let was = app.music.queue.len();
                let n = tracks.len();
                let first = tracks[0].title.clone();
                let mut q = app.music.wrap(tracks);
                app.music.queue.append(&mut q);
                app.toast(if n == 1 { format!("Added “{first}” to the queue") } else { format!("Added {n} tracks to the queue") });
                // Nothing playing (or the queue had run out): start with what was added.
                if !app.music.loaded {
                    play(app, was, 0);
                } else {
                    sync_next(app);
                    save(app);
                }
                return;
            }
            let at = start_path.and_then(|p| tracks.iter().position(|t| t.path == p)).unwrap_or(0);
            app.music.queue = app.music.wrap(tracks);
            app.music.qsel.clear();
            app.music.failures = 0;
            app.music.qcursor = at;
            play(app, at, 0);
        },
    );
}

/// Alt+Enter (Alt+Q with `add`): the selection, or with one music file under the cursor, the
/// folder's music from it on.
pub fn play_selection(app: &mut App, add: bool) {
    let t = app.tab();
    let rows = t.targets();
    let Some(first) = rows.first() else { return };
    if !add && t.selected.is_empty() && !first.is_dir && is_music(&first.name) {
        let files: Vec<String> =
            (0..t.len()).map(|i| t.row(i)).filter(|r| !r.up && !r.is_dir && is_music(&r.name)).map(|r| t.full(&r.name)).collect();
        let at = t.full(&first.name);
        return start(app, files, false, Some(at));
    }
    let paths: Vec<String> = rows.iter().filter(|r| !r.up).map(|r| t.full(&r.name)).collect();
    start(app, paths, add, None);
}

fn set_paused(app: &mut App, paused: bool) {
    if !app.music.loaded || app.music.paused == paused {
        return;
    }
    app.music.paused = paused;
    if !paused {
        super::audio::stop_for_music(app);
    }
    crate::player::player_pause(player(app), paused);
    save(app);
}

/// Quick view plays a sample: the music pauses (and stays paused).
pub fn pause_for_preview(app: &mut App) {
    set_paused(app, true);
}

pub fn toggle(app: &mut App) {
    if app.music.queue.is_empty() && !bring_back(app) {
        return app.toast("Nothing to play: Alt+Enter plays the selected music, Alt+Q queues it");
    }
    if !app.music.loaded {
        let (i, at) = (app.music.index, app.music.resume_at);
        return play(app, i, at);
    }
    let p = !app.music.paused;
    set_paused(app, p);
}

/// The palette's "Resume last played": brings a closed player back, or lets a paused one go on.
pub fn resume(app: &mut App) {
    if !app.music.playing() {
        toggle(app);
    }
}

/// The queue the player was closed with, the track and the place in it. False if there is none.
fn bring_back(app: &mut App) -> bool {
    let saved = std::fs::read_to_string(music_file(LAST)).ok().and_then(|t| serde_json::from_str(&t).ok());
    saved.is_some_and(|s| restore(&mut app.music, &s))
}

pub fn next(app: &mut App) {
    if !app.music.queue.is_empty() {
        let i = app.music.index + 1;
        play(app, i, 0);
    }
}

pub fn prev(app: &mut App) {
    let m = &app.music;
    if m.queue.is_empty() {
        return;
    }
    // As players do: the first seconds go to the previous track, later ones back to the start.
    if m.ms > 3000 || m.index == 0 {
        if m.loaded {
            seek(app, 0);
        } else {
            let i = m.index;
            play(app, i, 0);
        }
        return;
    }
    let i = m.index - 1;
    play(app, i, 0);
}

/// Jumps to `ms` in the current track (or, not loaded, where Play will start).
fn seek(app: &mut App, ms: u64) {
    if app.music.loaded {
        crate::player::player_seek(player(app), ms);
        app.music.ms = ms;
    } else {
        app.music.resume_at = ms;
    }
    sync_mpris(app, true);
}

pub fn close(app: &mut App) {
    // Kept, so that closing isn't forgetting.
    if !app.music.queue.is_empty() {
        write_state(LAST, &snapshot(&app.music).1);
    }
    crate::player::player_stop(player(app));
    let m = &mut app.music;
    m.queue.clear();
    m.qsel.clear();
    (m.index, m.loaded, m.paused, m.ms, m.resume_at, m.full) = (0, false, true, 0, 0, false);
    m.cover = None;
    m.info = None;
    for p in &mut app.panes {
        p.queue_view = false;
    }
    save(app);
}

// ── the queue ──────────────────────────────────────────────────────────

/// Alt+Shift+Q: the queue in the other panel, or away.
pub fn toggle_queue(app: &mut App, on: Option<bool>) {
    let open = app.panes.iter().position(|p| p.queue_view);
    let want = on.unwrap_or(open.is_none());
    if !want {
        app.music.full = false;
        if let Some(i) = open {
            app.panes[i].queue_view = false;
        }
        return;
    }
    if open.is_some() {
        return;
    }
    if app.music.queue.is_empty() {
        return app.toast("The queue is empty: Alt+Q adds the selected music");
    }
    let o = app.other();
    if app.panes[o].recorder && !super::recorder::close(app) {
        return;
    }
    app.panes[o].quick_view = false;
    app.panes[o].queue_view = true;
    app.music.scroll_now = true;
}

/// Alt+Shift+M: music mode, the queue's panel in the whole window; Esc comes back.
pub fn toggle_full(app: &mut App) {
    let on = !app.music.full;
    if on && !app.panes.iter().any(|p| p.queue_view) {
        toggle_queue(app, Some(true));
    }
    let Some(pi) = app.panes.iter().position(|p| p.queue_view) else { return };
    app.music.full = on;
    if on {
        app.set_active(pi);
    }
}

/// The music player's analysis that can be switched off: spectrum (`npSpectrum`) or levels.
pub fn toggle_analysis(app: &mut App, spectrum: bool) {
    let (key, label) = if spectrum { ("npSpectrum", "Spectrum") } else { ("npLevels", "Levels") };
    let on = !setting_bool(app, key, true);
    set_setting(app, key, on);
    send_analysis(app);
    app.toast(format!("{label} {}", if on { "shown" } else { "hidden" }));
}

fn send_analysis(app: &App) {
    crate::player::player_analysis(player(app), setting_bool(app, "npSpectrum", true), setting_bool(app, "npLevels", true));
}

/// Moves `ids` (in queue order) so they stand together before position `at` of the queue as it
/// was; the playing track and the cursor stay on their tracks.
fn move_tracks(app: &mut App, ids: &[u64], at: usize) {
    let m = &mut app.music;
    let set: HashSet<u64> = ids.iter().copied().collect();
    let (playing, cursor) = (m.queue.get(m.index).map(|q| q.id), m.queue.get(m.qcursor).map(|q| q.id));
    let moving: Vec<QTrack> = m.queue.iter().filter(|q| set.contains(&q.id)).cloned().collect();
    let before: Vec<QTrack> = m.queue[..at.min(m.queue.len())].iter().filter(|q| !set.contains(&q.id)).cloned().collect();
    let after: Vec<QTrack> = m.queue[at.min(m.queue.len())..].iter().filter(|q| !set.contains(&q.id)).cloned().collect();
    m.queue = [before, moving, after].concat();
    let find = |id: Option<u64>, q: &[QTrack]| id.and_then(|id| q.iter().position(|t| t.id == id)).unwrap_or(0);
    m.index = find(playing, &m.queue);
    m.qcursor = find(cursor, &m.queue);
    sync_next(app);
    save(app);
}

/// Removes tracks; the playing one, if among them, is followed by the next left.
fn remove_tracks(app: &mut App, ids: &HashSet<u64>) {
    if ids.is_empty() {
        return;
    }
    let m = &mut app.music;
    let playing = m.queue.get(m.index).map(|q| q.id);
    let was = m.playing();
    let next_at = m.queue[..m.index].iter().filter(|q| !ids.contains(&q.id)).count();
    let cursor_at = m.queue[..m.qcursor.min(m.queue.len())].iter().filter(|q| !ids.contains(&q.id)).count();
    m.queue.retain(|q| !ids.contains(&q.id));
    m.qsel.retain(|id| !ids.contains(id));
    if m.queue.is_empty() {
        return close(app);
    }
    m.qcursor = cursor_at.min(m.queue.len() - 1);
    if playing.is_some_and(|p| ids.contains(&p)) {
        m.index = next_at.min(m.queue.len() - 1);
        if was {
            let i = m.index;
            return play(app, i, 0);
        }
        crate::player::player_stop(player(app));
        let m = &mut app.music;
        (m.loaded, m.paused, m.ms, m.resume_at) = (false, true, 0, 0);
    } else {
        m.index = m.queue.iter().position(|q| Some(q.id) == playing).unwrap_or(0);
    }
    if ids.len() > 1 {
        app.toast(format!("Removed {} tracks from the queue", ids.len()));
    }
    sync_next(app);
    save(app);
}

fn remove_one(app: &mut App, i: usize) {
    if let Some(q) = app.music.queue.get(i) {
        let ids = HashSet::from([q.id]);
        remove_tracks(app, &ids);
    }
}

fn move_one(app: &mut App, from: usize, to: usize) {
    if to >= app.music.queue.len() {
        return;
    }
    let id = app.music.queue[from].id;
    move_tracks(app, &[id], if to > from { to + 1 } else { to });
    app.music.qcursor = to;
}

/// Writes the queue as an .m3u8 playlist into the folder of the panel beside the queue.
fn save_playlist(app: &mut App) {
    let pi = if app.pane().queue_view { app.other() } else { app.active };
    let t = app.panes[pi].tab();
    if fmt::is_remote(&t.path) || t.archive.is_some() {
        return app.error("Playlists are saved into a folder on this computer: open one in the active panel");
    }
    let dir = t.path.clone();
    let names: HashSet<String> = (0..t.len()).map(|i| t.row(i).name.clone()).collect();
    let label = format!("File name, in {}", fmt::tilde(&dir));
    let d = super::dialogs::Dialog::ask_select("Save the queue as a playlist", &label, "Playlist.m3u8", Some("Playlist".len()), move |app, name| {
        let mut name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if !is_playlist(&name) {
            name.push_str(".m3u8");
        }
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        let exists = names.contains(&name);
        let shown = name.clone();
        let write = move |app: &mut App| {
            let tracks: Vec<Track> = app.music.queue.iter().map(|q| q.t.clone()).collect();
            match crate::music::music_save_playlist(path.clone(), tracks) {
                Ok(()) => {
                    app.toast(format!("Saved {name}: Enter on it plays it"));
                    app.load_dir(pi, dir.clone(), super::LoadOpts { focus: Some(name.clone()), ..Default::default() });
                }
                Err(e) => app.error(e),
            }
        };
        if exists {
            let text = format!("{shown} already exists. Replace it?");
            app.dialogs.push(super::dialogs::Dialog::confirm("Replace the playlist?", &text, "Replace", true, write));
        } else {
            write(app);
        }
    });
    app.dialogs.push(d);
}

// ── events from the player and the desktop ─────────────────────────────

pub fn event(app: &mut App, name: &str, p: &Value) {
    let session = p["session"].as_u64().unwrap_or(0);
    let path = p["path"].as_str().unwrap_or_default();
    let cur_is = |app: &App| app.music.cur().is_some_and(|t| t.path == path);
    match name {
        "player-track" if session == app.music.session => {
            // The engine went on to the next track by itself (or started the one asked for),
            // looked up from the current track on, so a queue reordered just then still finds it.
            if !cur_is(app) {
                let m = &mut app.music;
                let i = m
                    .queue
                    .iter()
                    .enumerate()
                    .position(|(k, q)| k > m.index && q.t.path == path)
                    .or_else(|| m.queue.iter().position(|q| q.t.path == path));
                if let Some(i) = i {
                    (m.index, m.ms) = (i, 0);
                    m.scroll_now = true;
                }
            }
            let d = p["durationMs"].as_u64().unwrap_or(0);
            let m = &mut app.music;
            if let Some(q) = m.queue.get_mut(m.index).filter(|q| q.t.path == path && d > 0) {
                q.t.duration_ms = d;
            }
            m.failures = 0;
            sync_next(app);
            save(app);
        }
        "player-position" if session == app.music.session && cur_is(app) => {
            let ms = p["ms"].as_u64().unwrap_or(0);
            app.music.ms = ms;
            // Now and then, so quitting mid-song continues from about there.
            let s = ms / 1000;
            if !p["paused"].as_bool().unwrap_or(false) && s.is_multiple_of(15) && s != app.music.saved_second {
                app.music.saved_second = s;
                save(app);
            }
        }
        "player-ended" if session == app.music.session => {
            let m = &mut app.music;
            (m.loaded, m.paused, m.ms) = (false, true, 0);
            save(app);
        }
        "player-error" if session == app.music.session => {
            let m = &app.music;
            let i = [m.index, m.index + 1]
                .into_iter()
                .find(|&k| m.queue.get(k).is_some_and(|q| q.t.path == path))
                .or_else(|| m.queue.iter().position(|q| q.t.path == path));
            let title = i.and_then(|i| m.queue.get(i)).map_or_else(|| fmt::base_name(path).to_string(), |q| q.t.title.clone());
            app.error(format!("{title}: {}", p["error"].as_str().unwrap_or("can't play")));
            // A few unplayable files are skipped; a whole queue of them stops.
            app.music.failures += 1;
            match i {
                Some(i) if app.music.failures < 3 => play(app, i + 1, 0),
                _ => {
                    let m = &mut app.music;
                    (m.failures, m.loaded, m.paused) = (0, false, true);
                }
            }
        }
        "player-meter" if session == app.music.session && cur_is(app) => {
            if let Ok(m) = serde_json::from_value::<Meter>(p.clone()) {
                app.music.meter = Some((m, Instant::now()));
            }
        }
        // While the quick view plays a sample, the desktop shows that and its buttons stop it.
        "mpris" if super::audio::now_playing(app).is_some() => {
            if matches!(p["action"].as_str(), Some("pause" | "playPause" | "stop")) {
                super::audio::toggle_play(app);
            }
        }
        "mpris" => {
            let d = app.music.cur().map_or(0, |t| t.duration_ms);
            match p["action"].as_str().unwrap_or_default() {
                "play" if app.music.loaded => set_paused(app, false),
                "play" | "playPause" => toggle(app),
                "pause" => set_paused(app, true),
                // Stop: paused at the start (the queue stays, as with the music bar).
                "stop" => {
                    set_paused(app, true);
                    seek(app, 0);
                }
                "next" => next(app),
                "previous" => prev(app),
                "seek" => {
                    let to = app.music.pos() as i64 + p["offsetMs"].as_i64().unwrap_or(0);
                    // Past the end goes to the next track, as the spec says.
                    if d > 0 && to >= d as i64 { next(app) } else { seek(app, to.max(0) as u64) }
                }
                "setPosition" => seek(app, p["ms"].as_u64().unwrap_or(0)),
                "volume" => {
                    let v = p["volume"].as_f64().unwrap_or(0.8).clamp(0.0, 1.0);
                    set_setting(app, "musicVolume", v);
                    crate::player::player_volume(player(app), v as f32);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Tells the desktop what plays, when something it shows changed (or with `seeked`, a jump).
pub fn sync_mpris(app: &mut App, seeked: bool) {
    // A sample playing in the quick view is what the desktop shows meanwhile: its name, no cover
    // and no next or previous; the paused music comes back when it stops.
    if let Some((path, at, len)) = super::audio::now_playing(app) {
        let title = path.rsplit('/').next().unwrap_or(&path).to_string();
        let update = json!({
            "status": "playing", "volume": volume(app), "canNext": false, "canPrev": false, "canSeek": false,
            "track": {"index": usize::MAX, "path": path, "title": title, "artist": "Quick view", "album": "", "track": null,
                      "durationMs": (len * 1000.0) as u64, "cover": false},
        });
        let sig = update.to_string();
        if sig != app.music.mpris_sent {
            let mut full = update;
            full["ms"] = json!((at * 1000.0) as u64);
            full["seeked"] = json!(true);
            app.music.mpris_sent = sig;
            if let Ok(u) = serde_json::from_value::<crate::mpris::Update>(full) {
                crate::mpris::mpris_update(app.handle.state::<crate::mpris::Mpris>(), u);
            }
        }
        return;
    }
    let m = &app.music;
    let t = m.cur();
    let status = if m.queue.is_empty() {
        "stopped"
    } else if m.playing() {
        "playing"
    } else {
        "paused"
    };
    let track = t.map(|t| {
        json!({"index": m.index, "path": t.path, "title": t.title, "artist": t.artist, "album": t.album, "track": t.track, "durationMs": t.duration_ms, "cover": t.cover})
    });
    let update = json!({
        "status": status, "track": track, "volume": volume(app),
        "canNext": m.index + 1 < m.queue.len(), "canPrev": !m.queue.is_empty(), "canSeek": t.is_some_and(|t| t.duration_ms > 0),
    });
    let sig = update.to_string();
    if sig == m.mpris_sent && !seeked {
        return;
    }
    let mut full = update;
    full["ms"] = json!(m.pos());
    full["seeked"] = json!(seeked);
    app.music.mpris_sent = sig;
    if let Ok(u) = serde_json::from_value::<crate::mpris::Update>(full) {
        crate::mpris::mpris_update(app.handle.state::<crate::mpris::Mpris>(), u);
    }
}

// ── saving the queue ───────────────────────────────────────────────────
// The queue and where it was, so it is there again after a restart (paused), in files of its
// own: the queue is written only when it changed, the place in it at most every few seconds.
// At most 5000 tracks are kept: those around the current one.

fn music_file(name: &str) -> PathBuf {
    super::settings::state_file().with_file_name(name)
}

fn save(app: &mut App) {
    app.music.save_at.get_or_insert(Instant::now() + Duration::from_secs(2));
}

/// The queue as it was when the player was last closed.
const LAST: &str = "music-last.json";

fn write_state(name: &str, v: &Value) {
    let path = music_file(name);
    let tmp = path.with_extension("part");
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// The part of the queue that is kept (and where it starts), as it is saved.
fn snapshot(m: &Music) -> (usize, Value) {
    let from = m.index.saturating_sub(2500).min(m.queue.len().saturating_sub(5000));
    let tracks: Vec<&Track> = m.queue[from..(from + 5000).min(m.queue.len())].iter().map(|q| &q.t).collect();
    (from, json!({"queue": tracks, "index": m.index - from, "atMs": m.pos()}))
}

/// Takes up a saved queue, paused at the place in it. False if it holds no tracks.
fn restore(m: &mut Music, s: &Value) -> bool {
    let tracks: Vec<Track> = serde_json::from_value(s["queue"].clone()).unwrap_or_default();
    if tracks.is_empty() {
        return false;
    }
    let n = tracks.len();
    m.queue = m.wrap(tracks);
    m.index = (s["index"].as_u64().unwrap_or(0) as usize).min(n - 1);
    m.qcursor = m.index;
    m.resume_at = s["atMs"].as_u64().unwrap_or(0);
    (m.loaded, m.paused) = (false, true);
    true
}

/// Writes what changed when its time has come (`now`: at once, on quitting).
pub fn flush(app: &mut App, now: bool) {
    let Some(at) = app.music.save_at else { return };
    if !now && at > Instant::now() {
        app.ctx.request_repaint_after(at - Instant::now());
        return;
    }
    app.music.save_at = None;
    let m = &mut app.music;
    if m.queue.is_empty() {
        if m.saved_sig != (0, usize::MAX) {
            write_state("music.json", &Value::Null);
            write_state("music-at.json", &Value::Null);
            m.saved_sig = (0, usize::MAX);
        }
        return;
    }
    let from = m.index.saturating_sub(2500).min(m.queue.len().saturating_sub(5000));
    let kept = &m.queue[from..(from + 5000).min(m.queue.len())];
    // A cheap fingerprint of the paths (FNV-1a), instead of writing them all every time.
    let mut h: u64 = 0xcbf29ce484222325;
    for q in kept {
        for b in q.t.path.bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
    }
    let sig = (h ^ kept.len() as u64, from);
    let at = json!({"index": m.index - from, "atMs": m.pos()});
    if sig != m.saved_sig {
        write_state("music.json", &snapshot(m).1);
        m.saved_sig = sig;
    }
    write_state("music-at.json", &at);
}

/// The queue saved at the last quit, here or (the first time) by the web version.
fn load_saved() -> Option<Value> {
    let read = |name: &str| std::fs::read_to_string(music_file(name)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let (mut m, at) = match read("music.json") {
        Some(m) => (m, read("music-at.json")),
        None => {
            let web = |k: &str| super::settings::read_web_key(k).and_then(|t| serde_json::from_str::<Value>(&t).ok());
            (web("qommander-music")?, web("qommander-music-at"))
        }
    };
    let n = m["queue"].as_array()?.len();
    if let Some(at) = at.filter(|a| a["index"].as_u64().is_some_and(|i| (i as usize) < n)) {
        m["index"] = at["index"].clone();
        m["atMs"] = at["atMs"].clone();
    }
    Some(m)
}

/// At start: the volume and analysis to the engine, and the queue from last time (paused).
pub fn init(app: &mut App) {
    crate::player::player_volume(player(app), volume(app));
    send_analysis(app);
    let saved = load_saved().or_else(|| app.settings.rest.get("music").cloned().filter(|v| v["queue"].is_array()));
    app.settings.rest.remove("music");
    if let Some(s) = saved {
        restore(&mut app.music, &s);
    }
}

// ── keys in the queue ──────────────────────────────────────────────────

/// Commands that still make sense with the queue's panel active; the others act on files.
fn queue_command(c: super::commands::Cmd) -> bool {
    use super::commands::Cmd::*;
    matches!(
        c,
        SwitchPane
            | MusicToggle
            | MusicResume
            | MusicNext
            | MusicPrev
            | MusicQueue
            | MusicFull
            | MusicSpectrum
            | MusicLevels
            | Quit
            | Help
            | UserGuide
            | Preferences
            | Recorder
            | RecRecord
            | RecStop
    )
}

/// Keys while the queue's panel is active: like a file list, Enter plays. Returns the commands
/// to run; every other key is taken.
pub fn queue_keys(app: &mut App, ctx: &egui::Context) -> Vec<super::commands::Cmd> {
    let mut cmds = Vec::new();
    let n = app.music.queue.len();
    let events = ctx.input(|i| i.events.clone());
    let mut taken = Vec::new();
    for ev in events {
        let egui::Event::Key { key, pressed: true, modifiers: mods, .. } = ev else { continue };
        if n == 0 {
            break;
        }
        let c = app.music.qcursor.min(n - 1);
        let page = 12;
        let go = |app: &mut App, i: isize| {
            app.music.qcursor = i.clamp(0, n as isize - 1) as usize;
        };
        let plain = mods.is_none();
        let sel: Vec<u64> = app.music.queue.iter().filter(|q| app.music.qsel.contains(&q.id)).map(|q| q.id).collect();
        let id = app.music.queue[c].id;
        let mut handled = true;
        match key {
            Key::Insert if plain => {
                if !app.music.qsel.remove(&id) {
                    app.music.qsel.insert(id);
                }
                go(app, c as isize + 1);
            }
            Key::ArrowUp | Key::ArrowDown if mods.shift && !mods.alt => {
                let d = if key == Key::ArrowUp { -1 } else { 1 };
                app.music.qsel.insert(id);
                go(app, c as isize + d);
                let id2 = app.music.queue[app.music.qcursor].id;
                app.music.qsel.insert(id2);
            }
            Key::ArrowUp | Key::ArrowDown if mods.alt => {
                // Alt+↑↓ moves the selection as a block, or the track under the cursor.
                let ids = if sel.is_empty() { vec![id] } else { sel };
                let idx: Vec<usize> = ids.iter().filter_map(|i| app.music.queue.iter().position(|q| q.id == *i)).collect();
                let (lo, hi) = (*idx.iter().min().unwrap(), *idx.iter().max().unwrap());
                let at = if key == Key::ArrowUp { lo.checked_sub(1) } else { Some(hi + 2).filter(|&a| a <= n) };
                if let Some(at) = at {
                    move_tracks(app, &ids, at);
                }
            }
            Key::A if mods.ctrl || mods.command => {
                let all: Vec<u64> = app.music.queue.iter().map(|q| q.id).collect();
                app.music.qsel.extend(all);
            }
            Key::ArrowUp if plain => go(app, c as isize - 1),
            Key::ArrowDown if plain => go(app, c as isize + 1),
            Key::PageUp if plain => go(app, c as isize - page),
            Key::PageDown if plain => go(app, c as isize + page),
            Key::Home if plain => go(app, 0),
            Key::End if plain => go(app, n as isize - 1),
            Key::Enter if plain => play(app, c, 0),
            Key::Space if plain => toggle(app),
            Key::Delete if plain => {
                if sel.is_empty() {
                    remove_one(app, c);
                } else {
                    remove_tracks(app, &sel.into_iter().collect());
                }
            }
            Key::Escape if plain => {
                if !app.music.qsel.is_empty() {
                    app.music.qsel.clear();
                } else if app.music.full {
                    app.music.full = false;
                } else {
                    let o = app.other();
                    app.set_active(o);
                }
            }
            _ => handled = false,
        }
        if !handled && let Some(cmd) = super::commands::for_key(key, mods) {
            // In music mode the file panel is hidden: Tab has nowhere to go.
            if queue_command(cmd) && !(app.music.full && cmd == super::commands::Cmd::SwitchPane) {
                cmds.push(cmd);
            }
        }
        taken.push((key, mods));
    }
    ctx.input_mut(|i| {
        for (k, m) in taken {
            i.consume_key(m, k);
        }
        i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
    });
    cmds
}

// ── drawing ────────────────────────────────────────────────────────────

fn icon(p: &egui::Painter, c: Pos2, what: &str, color: Color32, s: f32) {
    // The 16-unit drawings of 0.39.0's icons, scaled to `s` px.
    let k = s / 16.0;
    let at = |x: f32, y: f32| pos2(c.x + (x - 8.0) * k, c.y + (y - 8.0) * k);
    let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_max(at(x, y), at(x + w, y + h));
    let tri = |pts: [(f32, f32); 3]| egui::Shape::convex_polygon(pts.iter().map(|&(x, y)| at(x, y)).collect(), color, Stroke::NONE);
    match what {
        "play" => {
            p.add(tri([(4.5, 2.9), (13.75, 8.0), (4.5, 13.1)]));
        }
        "pause" => {
            p.rect_filled(r(3.5, 2.5, 3.2, 11.0), 0.8 * k, color);
            p.rect_filled(r(9.3, 2.5, 3.2, 11.0), 0.8 * k, color);
        }
        "prev" => {
            p.rect_filled(r(2.5, 3.0, 2.0, 10.0), 0.6 * k, color);
            p.add(tri([(13.5, 3.3), (5.3, 8.0), (13.5, 12.7)]));
        }
        "next" => {
            p.rect_filled(r(11.5, 3.0, 2.0, 10.0), 0.6 * k, color);
            p.add(tri([(2.5, 3.3), (10.7, 8.0), (2.5, 12.7)]));
        }
        "expand" | "collapse" => {
            let st = Stroke::new(1.6 * k, color);
            let lines: &[[(f32, f32); 2]] = if what == "expand" {
                &[
                    [(9.5, 2.5), (13.5, 2.5)],
                    [(13.5, 2.5), (13.5, 6.5)],
                    [(13.5, 2.5), (9.0, 7.0)],
                    [(6.5, 13.5), (2.5, 13.5)],
                    [(2.5, 13.5), (2.5, 9.5)],
                    [(2.5, 13.5), (7.0, 9.0)],
                ]
            } else {
                &[
                    [(13.0, 7.0), (9.0, 7.0)],
                    [(9.0, 7.0), (9.0, 3.0)],
                    [(9.0, 7.0), (13.5, 2.5)],
                    [(3.0, 9.0), (7.0, 9.0)],
                    [(7.0, 9.0), (7.0, 13.0)],
                    [(7.0, 9.0), (2.5, 13.5)],
                ]
            };
            for l in lines {
                p.line_segment([at(l[0].0, l[0].1), at(l[1].0, l[1].1)], st);
            }
        }
        "fold" | "unfold" => {
            let (a, b, c2) = if what == "fold" { ((3.9, 6.3), (8.0, 10.4), (12.1, 6.3)) } else { ((3.9, 9.7), (8.0, 5.6), (12.1, 9.7)) };
            let st = Stroke::new(2.0 * k, color);
            p.line_segment([at(a.0, a.1), at(b.0, b.1)], st);
            p.line_segment([at(b.0, b.1), at(c2.0, c2.1)], st);
        }
        _ => {}
    }
}

/// A transparent button that frames itself under the pointer (`.m-ctl button`).
fn icon_button(ui: &mut egui::Ui, size: egui::Vec2, tip: &str, theme: &Theme, paint: impl FnOnce(&egui::Painter, Rect, Color32)) -> bool {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.painter().rect(r, 5.0, theme.hover, Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    }
    paint(ui.painter(), r, theme.text);
    resp.on_hover_text(tip).clicked()
}

/// A range input in the accent colour, as WebKit draws `<input type=range>` with accent-color.
/// Returns the value while dragged and whether the drag (or click) ended.
fn range(ui: &mut egui::Ui, value: f32, width: f32, theme: &Theme, tip: &str) -> (Option<f32>, bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click_and_drag());
    let knob = 8.0;
    let (x0, x1) = (rect.min.x + knob, rect.max.x - knob);
    let mut v = None;
    if (resp.dragged() || resp.clicked() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        v = Some(((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0));
    }
    let t = v.unwrap_or(value).clamp(0.0, 1.0);
    let x = x0 + t * (x1 - x0);
    let y = rect.center().y;
    let p = ui.painter();
    p.rect_filled(Rect::from_min_max(pos2(rect.min.x, y - 2.5), pos2(rect.max.x, y + 2.5)), 2.5, Color32::from_rgb(0x5a, 0x5a, 0x5a));
    p.rect_filled(Rect::from_min_max(pos2(rect.min.x, y - 2.5), pos2(x, y + 2.5)), 2.5, theme.accent);
    let thumb = if resp.hovered() || resp.dragged() { Color32::from_rgb(0xe4, 0xe4, 0xe4) } else { Color32::from_rgb(0xd0, 0xd0, 0xd0) };
    p.circle_filled(pos2(x, y), knob, thumb);
    let done = resp.drag_stopped() || resp.clicked();
    if !tip.is_empty() {
        resp.on_hover_text(tip);
    }
    (v, done)
}

/// The cover of the current track as a texture (read on a worker thread once per track).
fn cover(app: &mut App) -> Option<egui::TextureHandle> {
    let t = app.music.cur()?.clone();
    if app.music.cover.as_ref().is_some_and(|(p, _)| *p == t.path) {
        return app.music.cover.as_ref().and_then(|c| c.1.clone());
    }
    app.music.cover = Some((t.path.clone(), None));
    if t.cover {
        let path = t.path.clone();
        app.spawn(
            move || {
                let (_, bytes) = crate::music::cover_picture(std::path::Path::new(&path))?;
                let img = image::load_from_memory(&bytes).ok()?.thumbnail(512, 512).to_rgba8();
                Some(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
            },
            move |app, img| {
                if let (Some(img), Some(c)) = (img, app.music.cover.as_mut().filter(|c| c.0 == t.path)) {
                    c.1 = Some(app.ctx.load_texture(format!("cover:{}", t.path), img, egui::TextureOptions::LINEAR));
                }
            },
        );
    }
    None
}

/// Paints a cover (cropped to fill, as object-fit: cover) or the note on accent-soft.
fn paint_cover(p: &egui::Painter, r: Rect, radius: f32, tex: Option<&egui::TextureHandle>, theme: &Theme, note: f32) {
    p.rect_filled(r, radius, super::style::accent_soft(theme));
    match tex {
        Some(t) => {
            let [w, h] = t.resolution().map(|v| v as f32);
            let s = (r.width() / w).max(r.height() / h);
            let (cw, ch) = (r.width() / (w * s), r.height() / (h * s));
            let uv = Rect::from_min_max(pos2((1.0 - cw) / 2.0, (1.0 - ch) / 2.0), pos2((1.0 + cw) / 2.0, (1.0 + ch) / 2.0));
            p.add(egui::Shape::Rect(egui::epaint::RectShape::filled(r, radius, Color32::WHITE).with_texture(t.id(), uv)));
        }
        None => {
            p.text(r.center(), Align2::CENTER_CENTER, "♪", FontId::proportional(note), theme.accent);
        }
    }
}

/// The music bar above the command line (#music): cover, title, ⏮ ⏯ ⏭, time, seek bar,
/// length, volume, the queue button and ✕.
pub fn bar(app: &mut App, ui: &mut egui::Ui) {
    let theme = app.theme.clone();
    let tex = cover(app);
    let m = &app.music;
    let playing = m.playing();
    let rect = ui.available_rect_before_wrap();
    let rect = Rect::from_min_size(rect.min, vec2(rect.width(), 54.0));
    ui.allocate_rect(rect, Sense::hover());
    let p = ui.painter().clone();
    let border = if playing { super::theme::mix(theme.border, theme.accent, 0.45) } else { theme.border };
    p.rect(rect, 8.0, theme.pane, Stroke::new(1.0, border), egui::StrokeKind::Inside);
    let inner = Rect::from_min_max(pos2(rect.min.x + 7.0, rect.min.y + 7.0), pos2(rect.max.x - 11.0, rect.max.y - 7.0));
    let f12 = FontId::proportional(12.0);
    let t = m.cur().cloned();
    let d = t.as_ref().map_or(0, |t| t.duration_ms);
    let pos = match m.seeking {
        Some(f) => (f as f64 * d as f64) as u64,
        None => m.pos(),
    };
    let time = dur(pos);
    let length = dur(d);
    let count = format!("☰ {}/{}", m.index + 1, m.queue.len());
    let w_of = |s: &str, f: &FontId| p.layout_no_wrap(s.to_string(), f.clone(), theme.text).size().x;
    let (tw, dw) = (w_of(&time, &f12).max(w_of("0:00", &f12)), w_of(&length, &f12));
    let qw = w_of(&count, &f12) + 14.0;
    let gap = 10.0;
    let fixed = 40.0 + 94.0 + tw + dw + 90.0 + qw + 30.0 + gap * 8.0;
    let rest = (inner.width() - fixed).max(200.0);
    let (info_w, seek_w) = {
        let info = (rest * 1.2 / 3.2).max(120.0);
        (info, (rest - info).max(80.0))
    };
    let mut x = inner.min.x;
    let cy = inner.center().y;
    let mut col = |w: f32| {
        let r = Rect::from_min_max(pos2(x, inner.min.y), pos2(x + w, inner.max.y));
        x += w + gap;
        r
    };
    // Cover, 40 × 40.
    paint_cover(&p, col(40.0), 5.0, tex.as_ref(), &theme, 18.0);
    // Title and what it is.
    let info = col(info_w);
    let (title, sub) = match &t {
        Some(t) => {
            let sub = [t.artist.as_str(), t.album.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
            (t.title.clone(), if sub.is_empty() { fmt::base_name(&fmt::parent(&t.path)).to_string() } else { sub })
        }
        None => ("Queue".to_string(), String::new()),
    };
    let g = super::list::galley(ui, &title, super::fonts::semibold_at(12.0), theme.text, info.width());
    p.galley(pos2(info.min.x, cy - g.size().y), g, theme.text);
    let g = super::list::galley(ui, &sub, f12.clone(), theme.muted, info.width());
    p.galley(pos2(info.min.x, cy), g, theme.muted);
    if let Some(t) = &t {
        ui.interact(info, ui.scope_id().with("m-info"), Sense::hover()).on_hover_text(&t.path);
    }
    // ⏮ ⏯ ⏭, 30 × 28, 2 apart.
    let ctl = col(94.0);
    let mut act = None;
    let mut cui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_center_size(ctl.center(), vec2(94.0, 28.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    cui.spacing_mut().item_spacing.x = 2.0;
    let sz = vec2(30.0, 28.0);
    if icon_button(&mut cui, sz, "Previous (Alt+B)", &theme, |p, r, c| icon(p, r.center(), "prev", c, 14.0)) {
        act = Some("prev");
    }
    if icon_button(&mut cui, sz, "Play / pause (Alt+M)", &theme, |p, r, _| {
        icon(p, r.center(), if playing { "pause" } else { "play" }, theme.accent, 16.0)
    }) {
        act = Some("toggle");
    }
    if icon_button(&mut cui, sz, "Next (Alt+N)", &theme, |p, r, c| icon(p, r.center(), "next", c, 14.0)) {
        act = Some("next");
    }
    let tr = col(tw);
    p.text(pos2(tr.max.x, cy), Align2::RIGHT_CENTER, &time, f12.clone(), theme.muted);
    let sr = col(seek_w);
    let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(sr.center(), vec2(seek_w, 20.0))));
    let frac = if d > 0 { pos as f32 / d as f32 } else { 0.0 };
    let (v, done) = range(&mut sui, frac, seek_w, &theme, "");
    let dr = col(dw);
    p.text(pos2(dr.min.x, cy), Align2::LEFT_CENTER, &length, f12.clone(), theme.muted);
    let vr = col(90.0);
    let mut vui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(vr.center(), vec2(90.0, 20.0))));
    let (vol, _) = range(&mut vui, volume(app), 90.0, &theme, "Volume");
    let qr = col(qw);
    let mut qui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(qr.center(), vec2(qw, 24.0))));
    let on = app.panes.iter().any(|p| p.queue_view);
    let (r, resp) = qui.allocate_exact_size(vec2(qw, 24.0), Sense::click());
    if resp.hovered() || on {
        p.rect(
            r,
            5.0,
            if resp.hovered() { theme.hover } else { Color32::TRANSPARENT },
            Stroke::new(1.0, if on { theme.accent } else { theme.border }),
            egui::StrokeKind::Inside,
        );
    }
    p.text(r.center(), Align2::CENTER_CENTER, &count, f12.clone(), theme.text);
    if resp.on_hover_text("Queue (Alt+Shift+Q)").clicked() {
        act = Some("queue");
    }
    let xr = col(30.0);
    let mut xui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(xr.center(), vec2(30.0, 24.0))));
    if icon_button(&mut xui, vec2(30.0, 24.0), "Stop and close the player (Alt+M brings it back)", &theme, |p, r, c| {
        p.text(r.center(), Align2::CENTER_CENTER, "✕", f12.clone(), c);
    }) {
        act = Some("close");
    }
    // Dragging the seek bar shows where it goes; letting go jumps there.
    match v {
        Some(f) if !done => app.music.seeking = Some(f),
        Some(f) => {
            app.music.seeking = None;
            seek(app, (f as f64 * d as f64) as u64);
        }
        None => app.music.seeking = None,
    }
    if let Some(v) = vol {
        set_setting(app, "musicVolume", (v * 100.0).round() / 100.0);
        crate::player::player_volume(player(app), v);
    }
    match act {
        Some("prev") => prev(app),
        Some("toggle") => toggle(app),
        Some("next") => next(app),
        Some("queue") => toggle_queue(app, None),
        Some("close") => close(app),
        _ => {}
    }
    if app.music.playing() {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
}

/// The queue's status line.
pub fn queue_status(app: &App) -> String {
    let m = &app.music;
    let total: u64 = m.queue.iter().map(|q| q.t.duration_ms).sum();
    let sel = m.qsel.len();
    format!("Queue: {} tracks, {}", m.queue.len(), dur(total))
        + &if sel > 0 {
            format!(" · {sel} selected: Delete removes them, drag or Alt+↑↓ moves them")
        } else {
            " · Enter or double-click plays · Ctrl/Shift+click or Insert selects · drag to reorder · Delete removes".to_string()
        }
}

/// The queue in a panel: a head (count, Save as playlist…, Clear, music mode, ✕), the list,
/// and under a handle the playing track's details, spectrum and levels.
pub fn draw_queue(app: &mut App, ui: &mut egui::Ui, pi: usize) {
    if app.music.queue.is_empty() {
        app.panes[pi].queue_view = false;
        app.music.full = false;
        return;
    }
    let theme = app.theme.clone();
    let active = app.active == pi;
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    let f12 = FontId::proportional(12.0);
    let f13 = FontId::proportional(13.0);
    // The head: 8 × 10 padding, a border below.
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), 41.0));
    p.hline(head.x_range(), head.max.y - 0.5, Stroke::new(1.0, theme.border));
    let total: u64 = app.music.queue.iter().map(|q| q.t.duration_ms).sum();
    let n = app.music.queue.len();
    let mut hui =
        ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(vec2(10.0, 8.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    hui.spacing_mut().item_spacing.x = 10.0;
    hui.label(RichText::new("Queue").font(super::fonts::semibold_at(13.0)).color(theme.text));
    hui.label(RichText::new(format!("{n} {} · {}", if n == 1 { "track" } else { "tracks" }, dur(total))).size(12.0).color(theme.muted));
    let mut act = None;
    hui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if ui.button("✕").on_hover_text("Close the queue (Alt+Shift+Q)").clicked() {
            act = Some("hide");
        }
        let full = app.music.full;
        let tip = if full { "Back to the file panels (Esc or Alt+Shift+M)" } else { "Music player: the queue in the whole window (Alt+Shift+M)" };
        if icon_button(ui, vec2(28.0, 25.0), tip, &theme, |p, r, c| icon(p, r.center(), if full { "collapse" } else { "expand" }, c, 14.0)) {
            act = Some("full");
        }
        if ui.button("Clear").clicked() {
            act = Some("clear");
        }
        if ui.button("Save as playlist…").clicked() {
            act = Some("save");
        }
    });
    let body = Rect::from_min_max(pos2(rect.min.x, head.max.y), rect.max);
    let folded = setting_bool(app, "npFolded", false);
    let split = setting_f32(app, "queueSplit", 0.5).clamp(0.15, 0.85);
    let list_h = if folded { body.height() - 32.0 } else { (body.height() * split).round() };
    let list_r = Rect::from_min_size(body.min, vec2(body.width(), list_h));
    queue_list(app, ui, list_r, active, &theme);
    let np = Rect::from_min_max(pos2(body.min.x, list_r.max.y), body.max);
    if folded {
        p.hline(np.x_range(), np.min.y + 0.5, Stroke::new(1.0, theme.border));
        p.text(pos2(np.min.x + 10.0, np.center().y), Align2::LEFT_CENTER, "Details, spectrum and levels", f12.clone(), theme.muted);
    } else {
        // The handle: 7 px, a border above and a 36 × 3 grip.
        let h = Rect::from_min_size(np.min, vec2(np.width(), 7.0));
        let resp = ui
            .interact(h, ui.scope_id().with("q-split"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text("Drag to share the space between the queue and the details");
        p.hline(h.x_range(), h.min.y + 0.5, Stroke::new(1.0, theme.border));
        let grip = if resp.hovered() || resp.dragged() { theme.accent } else { theme.border };
        p.rect_filled(Rect::from_center_size(h.center(), vec2(36.0, 3.0)), 0.0, grip.gamma_multiply(0.8));
        if resp.dragged()
            && let Some(y) = resp.interact_pointer_pos().map(|p| p.y)
        {
            set_setting(app, "queueSplit", (((y - body.min.y) / body.height()).clamp(0.15, 0.85) * 100.0).round() / 100.0);
        }
        let d = Rect::from_min_max(pos2(np.min.x, h.max.y), np.max).shrink(10.0);
        details(app, ui, d, &theme);
    }
    // The fold button at the details' upper right.
    let fold = Rect::from_min_size(pos2(np.max.x - 32.0, np.min.y + if folded { 4.0 } else { 6.0 }), vec2(26.0, 24.0));
    let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(fold));
    let label = if folded { "Show the details, spectrum and levels" } else { "Fold the details away" };
    if icon_button(&mut fui, fold.size(), label, &theme, |p, r, _| icon(p, r.center(), if folded { "unfold" } else { "fold" }, theme.muted, 14.0)) {
        act = Some("fold");
    }
    if !folded {
        // Spectrum and Levels switches, left of the fold button.
        let mut x = fold.min.x - 4.0;
        for (key, label, which) in [("npLevels", "Levels", "lev"), ("npSpectrum", "Spectrum", "spec")] {
            let on = setting_bool(app, key, true);
            let w = p.layout_no_wrap(label.into(), FontId::proportional(11.0), theme.text).size().x + 18.0;
            let r = Rect::from_min_size(pos2(x - w, np.min.y + 14.0), vec2(w, 20.0));
            x -= w + 4.0;
            let resp = ui.interact(r, ui.scope_id().with(which), Sense::click());
            let stroke = if on {
                theme.accent
            } else if resp.hovered() {
                theme.border
            } else {
                Color32::TRANSPARENT
            };
            p.rect(r, 5.0, if resp.hovered() { theme.hover } else { Color32::TRANSPARENT }, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
            p.text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.0), if on { theme.accent } else { theme.muted });
            if resp.on_hover_text(format!("{} the {}", if on { "Hide" } else { "Show" }, label.to_lowercase())).clicked() {
                act = Some(which);
            }
        }
    }
    let _ = f13;
    match act {
        Some("hide") => toggle_queue(app, Some(false)),
        Some("clear") => close(app),
        Some("save") => save_playlist(app),
        Some("full") => toggle_full(app),
        Some("fold") => set_setting(app, "npFolded", !folded),
        Some("spec") => toggle_analysis(app, true),
        Some("lev") => toggle_analysis(app, false),
        _ => {}
    }
}

/// A queue row: 3 px padding around a 19 px button line (.q-list li).
const Q_ROW: f32 = 26.0;

fn queue_list(app: &mut App, ui: &mut egui::Ui, r: Rect, active: bool, theme: &Theme) {
    let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(r));
    lui.set_clip_rect(r);
    let n = app.music.queue.len();
    let mut scroll = egui::ScrollArea::vertical().id_salt("queue").auto_shrink([false, false]);
    if std::mem::take(&mut app.music.scroll_now) {
        let y = (app.music.index as f32 * Q_ROW + 4.0 - r.height() / 2.0 + Q_ROW / 2.0).max(0.0);
        scroll = scroll.vertical_scroll_offset(y);
    }
    let mut act: Option<(&str, usize)> = None;
    let f13 = FontId::proportional(13.0);
    let num_w = 13.0 * 3.2;
    let now_playing = app.music.playing();
    let time = ui.input(|i| i.time);
    let dragging = app.music.drag.as_ref().is_some_and(|d| d.2);
    let mut drop_at = None;
    let out = scroll.show_viewport(&mut lui, |ui, vp| {
        ui.set_height(n as f32 * Q_ROW + 8.0);
        let top = ui.min_rect().min.y;
        let first = ((vp.min.y - 4.0) / Q_ROW).floor().max(0.0) as usize;
        let last = (((vp.max.y - 4.0) / Q_ROW).ceil() as usize + 1).min(n);
        let ptr = ui.input(|i| i.pointer.latest_pos());
        for i in first..last {
            let q = &app.music.queue[i];
            let row = Rect::from_min_size(pos2(r.min.x, top + 4.0 + i as f32 * Q_ROW), vec2(r.width(), Q_ROW));
            let resp = ui.interact(row, ui.scope_id().with(("q", q.id)), Sense::click_and_drag());
            let p = ui.painter();
            let now = i == app.music.index;
            let sel = app.music.qsel.contains(&q.id);
            if now {
                p.rect_filled(row, 0.0, super::style::accent_soft(theme));
                p.rect_filled(Rect::from_min_size(row.min, vec2(3.0, Q_ROW)), 0.0, theme.accent);
            } else if !dragging && ptr.is_some_and(|p| row.contains(p)) && ui.rect_contains_pointer(r) {
                p.rect_filled(row, 0.0, theme.hover);
            }
            if active && i == app.music.qcursor {
                p.rect_stroke(row, 0.0, Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
            }
            let cy = row.center().y;
            let (num_c, title_c, muted_c) = if sel {
                (theme.selected, theme.selected, theme.selected)
            } else if now {
                (theme.accent, theme.accent, theme.muted)
            } else {
                (theme.muted, theme.text, theme.muted)
            };
            let nx = row.min.x + 10.0 + num_w;
            if now && now_playing {
                // Three bars bouncing like a meter.
                for (k, (period, delay)) in [(0.9, 0.0), (0.75, -0.3), (1.05, -0.55)].iter().enumerate() {
                    let ph = ((time + delay) / period * std::f64::consts::TAU).sin() * 0.5 + 0.5;
                    let h = 12.0 * (0.3 + 0.7 * ph as f32);
                    let x = nx - 13.0 + k as f32 * 5.0;
                    p.rect_filled(Rect::from_min_max(pos2(x, cy + 6.0 - h), pos2(x + 3.0, cy + 6.0)), 1.0, theme.accent);
                }
                ui.ctx().request_repaint_after(Duration::from_millis(33));
            } else if now {
                icon(p, pos2(nx - 6.0, cy), "pause", num_c, 12.0);
            } else {
                p.text(pos2(nx, cy), Align2::RIGHT_CENTER, (i + 1).to_string(), f13.clone(), num_c);
            }
            // Buttons ↑ ↓ ✕ at the right (shown under the pointer), then the length.
            let (bw, bgap) = (22.0, 2.0);
            let bx = row.max.x - 10.0 - 3.0 * bw - 2.0 * bgap;
            let over = !dragging && ptr.is_some_and(|p| row.contains(p)) && ui.rect_contains_pointer(r);
            for (k, (label, what, tip)) in
                [("↑", "up", "Earlier"), ("↓", "down", "Later"), ("✕", "remove", "Remove from the queue")].iter().enumerate()
            {
                if !over {
                    continue;
                }
                let b = Rect::from_min_size(pos2(bx + k as f32 * (bw + bgap), cy - 9.5), vec2(bw, 19.0));
                let br = ui.interact(b, ui.scope_id().with(("qb", q.id, k)), Sense::click());
                if br.hovered() {
                    p.rect(b, 5.0, theme.hover, Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
                }
                p.text(b.center(), Align2::CENTER_CENTER, *label, f13.clone(), theme.text);
                if br.on_hover_text(*tip).clicked() {
                    act = Some((what, i));
                }
            }
            let d = dur(q.t.duration_ms);
            let dw = p.layout_no_wrap(d.clone(), f13.clone(), muted_c).size().x;
            p.text(pos2(bx - 8.0, cy), Align2::RIGHT_CENTER, &d, f13.clone(), muted_c);
            // Title in bold, the artist muted after it.
            let tx = nx + 8.0;
            let tw = (bx - 8.0 - dw - 8.0 - tx).max(10.0);
            let mut job = egui::text::LayoutJob::default();
            job.append(&q.t.title, 0.0, egui::TextFormat { font_id: super::fonts::semibold_at(13.0), color: title_c, ..Default::default() });
            if !q.t.artist.is_empty() {
                job.append(&format!(" {}", q.t.artist), 0.0, egui::TextFormat { font_id: f13.clone(), color: muted_c, ..Default::default() });
            }
            job.wrap = egui::text::TextWrapping { max_width: tw, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            let g = ui.fonts_mut(|f| f.layout_job(job));
            p.galley(pos2(tx, cy - g.size().y / 2.0), g, title_c);
            // Clicks: the cursor, Ctrl and Shift select, a double-click plays, a drag moves.
            if resp.double_clicked() {
                act = Some(("play", i));
            } else if resp.clicked() || resp.drag_started() {
                act = Some(("press", i));
            }
            let resp = resp.on_hover_text(&q.t.path);
            let _ = resp;
            if dragging && let Some(ptr) = ptr {
                if ptr.y >= row.min.y && ptr.y < row.center().y {
                    drop_at = Some((i, row.min.y));
                } else if ptr.y >= row.center().y && ptr.y < row.max.y {
                    drop_at = Some((i + 1, row.max.y));
                }
            }
        }
        if let Some((_, y)) = drop_at {
            let line = Rect::from_min_max(pos2(r.min.x + 6.0, y - 1.0), pos2(r.max.x - 6.0, y + 1.0));
            ui.painter().rect_filled(line, 1.0, theme.accent);
        }
    });
    let _ = out;
    // Mouse: press puts the cursor (Ctrl toggles, Shift selects to it) and may start a drag.
    let mods = ui.input(|i| i.modifiers);
    match act {
        Some(("press", i)) => {
            let id = app.music.queue[i].id;
            if mods.shift {
                let from = app.music.qcursor.min(n - 1);
                let ids: Vec<u64> = app.music.queue[from.min(i)..=from.max(i)].iter().map(|q| q.id).collect();
                app.music.qsel.extend(ids);
            } else if (mods.ctrl || mods.command) && !app.music.qsel.remove(&id) {
                app.music.qsel.insert(id);
            }
            app.music.qcursor = i;
            let pane = app.panes.iter().position(|p| p.queue_view).unwrap_or(app.active);
            app.set_active(pane);
            if !(mods.shift || mods.ctrl) && ui.input(|i| i.pointer.primary_down()) {
                let moving: Vec<u64> = if app.music.qsel.contains(&id) {
                    app.music.queue.iter().filter(|q| app.music.qsel.contains(&q.id)).map(|q| q.id).collect()
                } else {
                    vec![id]
                };
                let y = ui.input(|i| i.pointer.press_origin().map_or(0.0, |p| p.y));
                app.music.drag = Some((moving, y, false, 0));
            }
        }
        Some(("play", i)) => play(app, i, 0),
        Some(("up", i)) => {
            app.music.qcursor = i;
            move_one(app, i, i.wrapping_sub(1));
        }
        Some(("down", i)) => {
            app.music.qcursor = i;
            move_one(app, i, i + 1);
        }
        Some(("remove", i)) => remove_one(app, i),
        _ => {}
    }
    // A drag moves once it has gone 5 px; letting go drops the tracks there.
    if let Some((ids, y0, moving, _)) = app.music.drag.clone() {
        let (down, py) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos().map_or(y0, |p| p.y)));
        if down {
            if !moving && (py - y0).abs() >= 5.0 {
                app.music.drag = Some((ids, y0, true, 0));
            }
            ui.ctx().request_repaint();
        } else {
            app.music.drag = None;
            if moving && let Some((at, _)) = drop_at {
                move_tracks(app, &ids, at);
            }
        }
    }
}

/// Under the queue: cover, title, format and tags of the playing track; spectrum and levels.
fn details(app: &mut App, ui: &mut egui::Ui, r: Rect, theme: &Theme) {
    let Some(t) = app.music.cur().cloned() else { return };
    if app.music.info.as_ref().is_none_or(|i| i.0 != t.path) {
        app.music.info = Some((t.path.clone(), None));
        let path = t.path.clone();
        app.spawn(
            move || crate::audioinfo::audio_info(path).ok().and_then(|i| serde_json::to_value(i).ok()),
            move |app, info| {
                if let Some(i) = app.music.info.as_mut().filter(|i| i.0 == t.path) {
                    i.1 = info;
                }
            },
        );
    }
    let tex = cover(app);
    let p = ui.painter_at(r);
    let full = app.music.full;
    let spectrum = setting_bool(app, "npSpectrum", true);
    let levels = setting_bool(app, "npLevels", true);
    let meters_h = if spectrum || levels { if full { 150.0 } else { 110.0 } } else { 0.0 };
    let top = Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - if meters_h > 0.0 { meters_h + 10.0 } else { 0.0 }));
    // The cover: as tall as the row, at most 170 (260 in music mode) and 30 % (24 %) wide.
    let side = top.height().min(if full { 260.0 } else { 170.0 }).min(r.width() * if full { 0.24 } else { 0.30 }).max(0.0);
    let cr = Rect::from_min_size(top.min, vec2(side, side));
    if side > 8.0 {
        p.add(egui::epaint::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(64) }.as_shape(cr, 8.0));
        paint_cover(&p, cr, 8.0, tex.as_ref(), theme, 40.0);
    }
    let ix = cr.max.x + if side > 8.0 { 14.0 } else { 0.0 };
    let iw = (top.max.x - ix).max(10.0);
    let mut y = top.min.y;
    let title_size = if full { 20.0 } else { 16.0 };
    let g = super::list::galley(ui, &t.title, super::fonts::semibold_at(title_size), theme.text, (iw - 150.0).max(20.0));
    let gh = g.size().y;
    p.galley(pos2(ix, y), g, theme.text);
    y += gh + 1.0;
    let sub = [t.artist.as_str(), t.album.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
    let g = super::list::galley(ui, &sub, FontId::proportional(13.0), theme.muted, iw);
    y += g.size().y.max(17.0);
    p.galley(pos2(ix, y - g.size().y.max(17.0)), g, theme.muted);
    let info = app.music.info.as_ref().and_then(|i| i.1.clone());
    if let Some(info) = info {
        let s = |k: &str| info[k].as_str().unwrap_or_default().to_string();
        let n = |k: &str| info[k].as_u64().unwrap_or(0);
        let (container, codec) = (s("container"), s("codec"));
        let khz = |r: u64| {
            let k = r as f64 / 1000.0;
            if (k - k.round()).abs() < 0.05 { format!("{} kHz", k.round()) } else { format!("{k:.1} kHz") }
        };
        let ch = match n("channels") {
            0 => String::new(),
            1 => "mono".into(),
            2 => "stereo".into(),
            c => format!("{c} channels"),
        };
        let tech: Vec<String> = [
            if !codec.is_empty() && codec != container { format!("{container} · {codec}") } else { container },
            if info["lossless"].as_bool().unwrap_or(false) { "lossless".into() } else { String::new() },
            if n("bitDepth") > 0 { format!("{}-bit", n("bitDepth")) } else { String::new() },
            if n("sampleRate") > 0 { khz(n("sampleRate")) } else { String::new() },
            ch,
            if n("bitrate") > 0 { format!("{} kbps", fmt::thousands(n("bitrate"))) } else { String::new() },
            if n("durationMs") > 0 { dur(n("durationMs")) } else { String::new() },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        y += 4.0;
        let g = super::list::galley(ui, &tech.join(" · "), FontId::proportional(12.0), theme.accent, iw);
        p.galley(pos2(ix, y), g, theme.accent);
        y += 17.0 + 6.0;
        // The tags: label and value in two columns, grouped.
        let rows = info["rows"].as_array().cloned().unwrap_or_default();
        let f12 = FontId::proportional(12.0);
        let lw =
            rows.iter().map(|r| p.layout_no_wrap(r[1].as_str().unwrap_or_default().into(), f12.clone(), theme.muted).size().x).fold(0.0, f32::max);
        let mut group = String::new();
        for row in rows {
            if y + 17.0 > top.max.y {
                break;
            }
            let g0 = row[0].as_str().unwrap_or_default();
            if g0 != group {
                group = g0.to_string();
                y += 6.0;
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &group.to_uppercase(),
                    0.0,
                    egui::TextFormat {
                        font_id: super::fonts::semibold_at(11.0),
                        color: theme.text,
                        extra_letter_spacing: 0.44,
                        ..Default::default()
                    },
                );
                let g = ui.fonts_mut(|f| f.layout_job(job));
                p.galley(pos2(ix, y), g, theme.text);
                y += 17.0;
                if y + 17.0 > top.max.y {
                    break;
                }
            }
            p.text(pos2(ix, y), Align2::LEFT_TOP, row[1].as_str().unwrap_or_default(), f12.clone(), theme.muted);
            let v = row[2].as_str().unwrap_or_default();
            let g = super::list::galley(ui, v, f12.clone(), theme.text, (iw - lw - 12.0).max(10.0));
            p.galley(pos2(ix + lw + 12.0, y), g, theme.text);
            y += 17.0;
        }
    }
    if meters_h <= 0.0 {
        return;
    }
    // Spectrum on the left, levels and loudness on the right (at least 180 px, 40 %).
    let mr = Rect::from_min_max(pos2(r.min.x, r.max.y - meters_h), r.max);
    let fresh = app.music.meter.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_millis(250)).map(|(m, _)| m.clone());
    let side_w = if spectrum && levels { (mr.width() * 0.4).max(180.0) } else { mr.width() };
    let mut busy = fresh.is_some();
    if spectrum {
        let sr = Rect::from_min_max(mr.min, pos2(if levels { mr.max.x - side_w - 12.0 } else { mr.max.x }, mr.max.y));
        let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(sr));
        let bands = fresh.as_ref().map(|m| m.bands.clone()).filter(|b| !b.is_empty());
        busy |= app.music.bands.show(&mut sui, theme, bands.as_deref(), sr.height());
    }
    if levels {
        let side = Rect::from_min_max(pos2(mr.max.x - side_w, mr.min.y), mr.max);
        let lh = if full { 56.0 } else { 44.0 };
        let loud_h = 15.0;
        let lr = Rect::from_min_size(pos2(side.min.x, side.max.y - loud_h - 6.0 - lh), vec2(side.width(), lh));
        let channels = app.music.meter.as_ref().map_or(2, |(m, _)| m.peak.len().max(1));
        let peak = fresh.as_ref().map_or(vec![0.0; channels], |m| m.peak.clone());
        busy |= meters(&p, lr, &mut app.music.hold, &peak, theme);
        let lu = |v: Option<f64>| match v {
            Some(v) if v >= -70.0 => format!("{v:.1}"),
            _ => "—".into(),
        };
        if let Some((m, _)) = &app.music.meter {
            let text = format!("M {} · S {} · I {} LUFS", lu(m.momentary), lu(m.short_term), lu(m.integrated));
            let g = super::list::galley(ui, &text, FontId::proportional(11.0), theme.muted, side.width());
            p.galley(pos2(side.min.x, side.max.y - loud_h), g, theme.muted);
            ui.interact(
                Rect::from_min_size(pos2(side.min.x, side.max.y - loud_h), vec2(side.width(), loud_h)),
                ui.scope_id().with("loud"),
                Sense::hover(),
            )
            .on_hover_text("Loudness after EBU R128: momentary (0.4 s), short-term (3 s), and integrated over this track so far");
        }
    }
    if busy {
        ui.ctx().request_repaint();
    }
}

/// Peak meters per channel, −60 to 0 dBFS, green-to-orange-to-red zones and a held peak line,
/// as the recorder and 0.39.0's music player draw them. Returns whether a peak still shows.
pub(super) fn meters(p: &egui::Painter, r: Rect, st: &mut Hold, peak: &[f32], theme: &Theme) -> bool {
    const FLOOR: f32 = -60.0;
    let now = Instant::now();
    let dt = st.last.map_or(0.0, |l| now.duration_since(l).as_secs_f32().min(0.1));
    st.last = Some(now);
    let channels = peak.len().max(1);
    st.peaks.resize(channels, FLOOR);
    st.held.resize(channels, now);
    let (label_w, scale_h) = (22.0, 12.0);
    let bar_h = (r.height() - scale_h) / channels as f32 - 2.0;
    let x = |db: f32| r.min.x + label_w + (db - FLOOR) / -FLOOR * (r.width() - label_w);
    let f9 = FontId::proportional(9.0);
    for (c, &pk) in peak.iter().enumerate() {
        let db = if pk > 0.0 { (20.0 * pk.log10()).max(FLOOR) } else { FLOOR };
        if db >= st.peaks[c] {
            st.peaks[c] = db;
            st.held[c] = now;
        } else if now.duration_since(st.held[c]).as_millis() > 1500 {
            st.peaks[c] = (st.peaks[c] - 20.0 * dt).max(FLOOR);
        }
        let y = r.min.y + c as f32 * (bar_h + 2.0);
        p.rect_filled(Rect::from_min_max(pos2(x(FLOOR), y), pos2(r.max.x, y + bar_h)), 0.0, theme.bg);
        for (from, to, color) in [(FLOOR, -12.0, theme.accent), (-12.0, -1.0, theme.palette[1]), (-1.0, 0.0, theme.danger)] {
            if db <= from {
                break;
            }
            p.rect_filled(Rect::from_min_max(pos2(x(from), y), pos2(x(db.min(to)), y + bar_h)), 0.0, color);
        }
        if st.peaks[c] > FLOOR {
            let px = x(st.peaks[c]).round();
            p.rect_filled(
                Rect::from_min_max(pos2(px - 1.0, y), pos2(px + 1.0, y + bar_h)),
                0.0,
                if st.peaks[c] > -1.0 { theme.danger } else { theme.text },
            );
        }
        let label = if channels == 2 { ["L", "R"][c].to_string() } else { (c + 1).to_string() };
        p.text(pos2(r.min.x + 4.0, y + bar_h / 2.0), Align2::LEFT_CENTER, label, f9.clone(), theme.muted);
    }
    let narrow = r.width() < 300.0;
    let marks: &[f32] = if narrow { &[-60.0, -36.0, -18.0, -6.0, 0.0] } else { &[-60.0, -48.0, -36.0, -24.0, -18.0, -12.0, -6.0, 0.0] };
    for &db in marks {
        let (align, text) = if db == 0.0 {
            (Align2::RIGHT_TOP, if narrow { "0".to_string() } else { "0 dBFS".to_string() })
        } else if db == FLOOR {
            (Align2::LEFT_TOP, format!("{db}"))
        } else {
            (Align2::CENTER_TOP, format!("{db}"))
        };
        p.text(pos2(x(db), r.max.y - scale_h + 2.0), align, text, f9.clone(), theme.muted);
    }
    st.peaks.iter().any(|&p| p > FLOOR)
}

pub fn exit(app: &mut App) {
    // The place in the track too: while playing it is saved only every 15 s.
    save(app);
    flush(app, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_queue_comes_back_where_it_was() {
        let mut m = Music::default();
        let tracks = [1, 2, 3].map(|n| Track { path: format!("/m/{n}.flac"), title: n.to_string(), artist: String::new(), album: String::new(), track: None, disc: None, duration_ms: 200_000, cover: false }).to_vec();
        m.queue = m.wrap(tracks);
        (m.index, m.loaded, m.ms) = (1, true, 83_000);
        let saved = snapshot(&m).1;
        let mut back = Music::default();
        assert!(restore(&mut back, &saved));
        assert_eq!((back.queue.len(), back.index, back.pos(), back.playing()), (3, 1, 83_000, false));
        assert_eq!(back.cur().unwrap().path, "/m/2.flac");
        assert!(!restore(&mut back, &Value::Null));
    }

    #[test]
    fn times_and_kinds() {
        assert_eq!(dur(0), "0:00");
        assert_eq!(dur(187_400), "3:07");
        assert_eq!(dur(3_725_000), "1:02:05");
        assert!(is_music("a.FLAC") && is_music("b.mp3") && !is_music("c.opus") && !is_music("flac"));
        assert!(is_playlist("Mix.M3U8") && is_playlist("x.m3u") && !is_playlist("x.m3u9"));
    }
}
