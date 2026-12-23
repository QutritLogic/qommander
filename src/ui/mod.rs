// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The native window (egui). It talks to the backend modules directly; their events arrive
//! through `crate::bus`.

mod analyzer;
mod audio;
mod audio_multi;
mod builtin_themes;
mod colors;
mod commands;
mod dialogs;
mod finders;
pub mod fmt;
mod jobs;
mod list;
pub mod pane;
mod servers;
pub mod settings;
mod style;
pub mod theme;
mod tools;
mod viewer;
mod docs;
mod rename;
mod usermenu;
mod cmdline;
mod dnd;
mod legal;
mod prefs;
mod widgets;
mod picklist;
mod menu;
mod music;
mod recorder;
#[cfg(test)]
mod apptests;

use crate::bus::{AppHandle, Event, Manager};
use commands::Cmd;
use dialogs::Dialog;
use eframe::egui::{self, Color32, Key, Modifiers, class::HasClasses};
use pane::{Pane, Row, Tab};
use settings::{Settings, Stored};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use theme::{Catalogue, Theme};

/// Work finished on another thread, to apply to the app.
type Done = Box<dyn FnOnce(&mut App) + Send>;

/// A message at the bottom of the window for a few seconds.
struct Toast {
    text: String,
    error: bool,
    until: Instant,
}

/// A toast kept after it fades, for the message history.
pub struct Message {
    pub text: String,
    pub error: bool,
    /// Seconds since the epoch.
    pub at: i64,
}

/// How many past messages the history keeps.
const MESSAGES_KEPT: usize = 100;

/// Options for loading a folder.
#[derive(Default, Clone)]
pub struct LoadOpts {
    /// Put the cursor on this name.
    pub focus: Option<String>,
    /// No message on failure.
    pub silent: bool,
    /// Don't add to the tab's history (back/forward).
    pub no_history: bool,
    /// Don't log in when the server isn't connected (already tried).
    pub no_login: bool,
    /// Back and Forward: where in the tab's history this folder is.
    pub hpos: Option<usize>,
}

pub struct App {
    pub handle: AppHandle,
    events: Receiver<Event>,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    ctx: egui::Context,
    pub settings: Settings,
    pub panes: [Pane; 2],
    pub active: usize,
    pub theme: Theme,
    color_rules: colors::Rules,
    themes: Catalogue,
    system_dark: bool,
    toasts: Vec<Toast>,
    /// Every toast of this session, oldest first, and how many errors came since the history
    /// was last opened (shown as a mark in the toolbar).
    pub messages: Vec<Message>,
    pub unseen_errors: usize,
    pub dialogs: Vec<Dialog>,
    /// The open pop-up menu (row, tab, Places).
    pub menu: Option<menu::Menu>,
    pub music: music::Music,
    pub rec: recorder::Rec,
    /// Where Places opens for each panel: under its ☰ button, under its path.
    pub anchors: [[egui::Pos2; 2]; 2],
    pub viewer: Option<viewer::Viewer>,
    pub quick: viewer::Quick,
    /// The desktop wants animations (the phasing cursor).
    pub animations: bool,
    pub audio: Option<audio::AudioView>,
    pub multi: Option<audio_multi::Multi>,
    /// The selected file shown in full instead of the stacked view: (the selection's key, path).
    pub audio_focus: Option<(String, String)>,
    /// Where to carry on playing in that full view.
    pub audio_resume: Option<f64>,
    pub jobs: jobs::JobList,
    /// Work on files under way that isn't a job (a delete, a multi-rename).
    pub working: Vec<String>,
    cmdline: String,
    /// Rows or a tab being dragged.
    pub drag: Option<dnd::Drag>,
    /// Files copied (false) or cut (true) with Ctrl+C / Ctrl+X, to paste with Ctrl+V.
    pub clip: Option<(bool, Vec<String>)>,
    /// Where ↑↓ are in the command line history (its length: past the newest).
    cmd_pos: usize,
    /// Where to put the command line's caret next frame (in chars).
    cmd_caret: Option<usize>,
    cmd_focus: bool,
    /// When state was last changed and not yet saved.
    dirty: Option<Instant>,
    /// Pending folder reloads from watchers: pane and when.
    reload_at: [Option<Instant>; 2],
    /// When to load the fonts again after Omarchy's font changed (once its file is written).
    fonts_at: Option<Instant>,
    load_tokens: u64,
    /// The D-Bus connection that keeps this the only Qommander (see `crate::instance`).
    _instance: Option<zbus::blocking::Connection>,
    title: String,
    quit: bool,
    /// Commands from keys taken before egui saw them (Tab).
    pending: Vec<Cmd>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext,
        handle: AppHandle,
        events: Receiver<Event>,
        start: Option<crate::system::StartPath>,
        instance: Option<zbus::blocking::Connection>,
    ) -> App {
        let ctx = cc.egui_ctx.clone();
        handle.attach(ctx.clone());
        // The fonts and the desktop's settings are asked of other programs: all at the same time.
        let (system_dark, animations) = std::thread::scope(|s| {
            let dark = s.spawn(theme::desktop_is_dark);
            let animations = s.spawn(theme::animations_enabled);
            install_fonts(&ctx);
            (dark.join().unwrap_or(true), animations.join().unwrap_or(true))
        });
        let stored = settings::load();
        let settings = stored.settings.clone();
        let themes = Catalogue::load();
        let theme = themes.theme(&settings.theme, system_dark);
        let saved_pane = |id: &str| {
            let s = stored.pane(id);
            Pane::new(if id == "left" { "left" } else { "right" }, s.tabs.iter().map(Tab::from_saved).collect(), s.cur)
        };
        let panes = [saved_pane("left"), saved_pane("right")];
        let active = usize::from(stored.active == "right");
        let (done_tx, done_rx) = channel();
        let mut app = App {
            handle,
            events,
            done_tx,
            done_rx,
            ctx: ctx.clone(),
            settings,
            panes,
            active,
            theme,
            color_rules: colors::Rules::new(&stored.settings.file_colors),
            themes,
            system_dark,
            toasts: Vec::new(),
            messages: Vec::new(),
            unseen_errors: 0,
            dialogs: Vec::new(),
            menu: None,
            music: music::Music::default(),
            rec: recorder::Rec::default(),
            anchors: [[egui::Pos2::ZERO; 2]; 2],
            viewer: None,
            quick: viewer::Quick::default(),
            animations,
            audio: None,
            multi: None,
            audio_focus: None,
            audio_resume: None,
            jobs: jobs::JobList::default(),
            working: Vec::new(),
            cmdline: String::new(),
            drag: None,
            clip: None,
            cmd_pos: 0,
            cmd_caret: None,
            cmd_focus: false,
            dirty: None,
            reload_at: [None, None],
            fonts_at: None,
            load_tokens: 0,
            _instance: instance,
            title: String::new(),
            quit: false,
            pending: Vec::new(),
        };
        app.apply_theme();
        ctx.set_zoom_factor(app.settings.zoom.clamp(0.67, 2.5));
        // A folder given on the command line replaces the active panel's tab (or opens beside a pinned one).
        let mut focus = None;
        if let Some(start) = start {
            let p = &mut app.panes[active];
            if p.tab().pinned {
                let sort = p.tab().sort.clone();
                p.tabs.insert(p.cur + 1, Tab::new(&start.dir, sort));
                p.cur += 1;
            } else {
                p.tab_mut().path = start.dir;
            }
            focus = start.focus;
        }
        for i in 0..2 {
            let path = app.panes[i].tab().path.clone();
            let opts = LoadOpts { focus: if i == active { focus.clone() } else { None }, silent: true, ..Default::default() };
            app.load_dir_or_home(i, path, opts);
        }
        music::init(&mut app);
        crate::system::set_terminal_pref(&app.settings.terminal);
        // The transparent window of 0.39.0 is gone: its settings are dropped.
        for k in ["translucent", "opacity"] {
            app.settings.rest.remove(k);
        }
        legal::check_disclaimer(&mut app);
        if let Some(w) = stored.warning {
            app.error(w);
        }
        app
    }

    // ── background work ────────────────────────────────────────────────

    /// Runs `work` on a thread and `then` with its result on the UI thread.
    pub fn spawn<R: Send + 'static>(&self, work: impl FnOnce() -> R + Send + 'static, then: impl FnOnce(&mut App, R) + Send + 'static) {
        let tx = self.done_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = work();
            let _ = tx.send(Box::new(move |app: &mut App| then(app, r)));
            ctx.request_repaint();
        });
    }

    /// Runs `work` on each of `items` on at most `threads` threads, handing each result to `then`
    /// on the window's thread as it comes.
    pub fn spawn_each<I: Send + 'static, R: Send + 'static>(
        &self,
        items: Vec<I>,
        threads: usize,
        work: impl Fn(&I) -> R + Send + Sync + 'static,
        then: impl Fn(&mut App, I, R) + Send + Sync + 'static,
    ) {
        let n = threads.min(items.len());
        let todo = Arc::new(std::sync::Mutex::new(VecDeque::from(items)));
        let (work, then) = (Arc::new(work), Arc::new(then));
        for _ in 0..n {
            let (todo, work, then) = (todo.clone(), work.clone(), then.clone());
            let (tx, ctx) = (self.done_tx.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let next = || todo.lock().unwrap().pop_front();
                while let Some(item) = next() {
                    let r = work(&item);
                    let then = then.clone();
                    let _ = tx.send(Box::new(move |app: &mut App| then(app, item, r)));
                    ctx.request_repaint();
                }
            });
        }
    }

    /// `spawn` for work that changes files and takes a while: quitting asks about it too.
    pub fn spawn_work<R: Send + 'static>(&mut self, what: String, work: impl FnOnce() -> R + Send + 'static, then: impl FnOnce(&mut App, R) + Send + 'static) {
        self.working.push(what.clone());
        self.spawn(work, move |app, r| {
            if let Some(i) = app.working.iter().position(|w| *w == what) {
                app.working.remove(i);
            }
            then(app, r);
        });
    }

    /// Whether quitting now would cut something off.
    pub fn busy(&self) -> bool {
        self.jobs.busy() || !self.working.is_empty()
    }

    /// What "When done" reports.
    fn when_done(&mut self, p: &serde_json::Value) {
        if let Some(text) = p["say"].as_str() {
            if p["error"].as_bool().unwrap_or(false) {
                self.error(text.to_string());
            } else {
                self.toast(text.to_string());
            }
        }
        if let Some(mount) = p["leave"].as_str() {
            for pi in 0..2 {
                if std::path::Path::new(&self.panes[pi].tab().path).starts_with(mount) {
                    self.load_dir(pi, "~".into(), LoadOpts::default());
                }
            }
        }
        if p["counting"].as_bool().unwrap_or(false) && !self.dialogs.iter().any(|d| matches!(d.kind, dialogs::Kind::Countdown)) {
            self.dialogs.push(dialogs::Dialog::countdown());
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), false, 3000);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), true, 6000);
    }

    fn push_toast(&mut self, text: String, error: bool, ms: u64) {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        self.messages.push(Message { text: text.clone(), error, at });
        if self.messages.len() > MESSAGES_KEPT {
            self.messages.remove(0);
        }
        self.unseen_errors += error as usize;
        self.toasts.push(Toast { text, error, until: Instant::now() + Duration::from_millis(ms) });
    }

    pub fn save_soon(&mut self) {
        self.dirty.get_or_insert_with(Instant::now);
    }

    fn save_now(&mut self) {
        self.dirty = None;
        let mut panes = serde_json::Map::new();
        for p in &self.panes {
            let saved = settings::SavedPane { cur: p.cur, tabs: p.tabs.iter().map(Tab::saved).collect() };
            panes.insert(p.id.into(), serde_json::to_value(saved).unwrap_or_default());
        }
        let stored = Stored { settings: self.settings.clone(), active: self.panes[self.active].id.into(), panes, warning: None };
        if let Err(e) = settings::save(&stored) {
            self.error(format!("Qommander couldn't save its settings and tabs: {e}"));
        }
    }

    // ── panes ──────────────────────────────────────────────────────────

    pub fn pane(&self) -> &Pane {
        &self.panes[self.active]
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.active]
    }

    /// Where a pop-up for panel `pi` opens: under its path (from the keyboard) or its ☰ button.
    pub fn menu_anchor(&self, pi: usize, from_keys: bool) -> egui::Pos2 {
        self.anchors[pi][if from_keys { 1 } else { 0 }]
    }

    pub fn tab(&self) -> &Tab {
        self.pane().tab()
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        self.pane_mut().tab_mut()
    }

    pub fn other(&self) -> usize {
        1 - self.active
    }

    pub fn set_active(&mut self, i: usize) {
        if self.active != i {
            if self.panes[i].quick_view {
                self.panes[i].quick_view = false;
            }
            // The recorder's panel stays the recorder while it records; the other panel stays active.
            if self.panes[i].recorder && !recorder::close(self) {
                return;
            }
            self.active = i;
            self.save_soon();
        }
    }

    /// Loads `path` into pane `pi`'s current tab, in the background.
    pub fn load_dir(&mut self, pi: usize, path: String, opts: LoadOpts) {
        self.load_dir_then(pi, path, opts, |_, _| {});
    }

    /// A folder that can't be read at start (gone, unmounted) opens the home folder instead.
    fn load_dir_or_home(&mut self, pi: usize, path: String, opts: LoadOpts) {
        self.load_dir_then(pi, path, opts, move |app, ok| {
            if !ok {
                app.load_dir(pi, "~".into(), LoadOpts::default());
            }
        });
    }

    pub fn load_dir_then(&mut self, pi: usize, path: String, opts: LoadOpts, then: impl FnOnce(&mut App, bool) + Send + 'static) {
        self.load_tokens += 1;
        let token = self.load_tokens;
        let tab = self.panes[pi].tab_mut();
        tab.load_seq += 1;
        tab.going = opts.hpos;
        let (seq, tab_id) = (tab.load_seq, tab.id);
        let list = tab.list.clone().filter(|_| path == tab.path);
        tab.reading = Some((Instant::now(), token, 0, path.clone()));
        let (handle, hidden) = (self.handle.clone(), self.settings.show_hidden);
        let p2 = path.clone();
        self.spawn(
            move || match list {
                Some(paths) => Ok(crate::fsops::Listing {
                    entries: crate::fuzzy::stat_paths(p2.clone(), paths.clone())?,
                    path: p2,
                    free: None,
                    archive: None,
                    web_only: Vec::new(),
                })
                .map(|l| (l, Some(paths))),
                None => crate::fsops::list_dir(handle, p2, hidden, Some(token)).map(|l| (l, None)),
            },
            move |app, res| {
                // A server that isn't connected (or Proton wanting a sign-in): log in, then list again.
                if let Err(e) = &res
                    && !opts.no_login
                    && servers::needs_login(e)
                    && app.panes[pi].tabs.iter().any(|t| t.id == tab_id && t.load_seq == seq)
                {
                    if let Some(t) = app.panes[pi].tabs.iter_mut().find(|t| t.id == tab_id) {
                        t.reading = None;
                    }
                    let opts = LoadOpts { no_login: true, ..opts };
                    let p = path.clone();
                    servers::login(app, &path, e, move |app, ok| {
                        if ok {
                            app.load_dir_then(pi, p, opts, then);
                        } else {
                            then(app, false);
                        }
                    });
                    return;
                }
                let ok = app.take_listing(pi, tab_id, seq, &path, res, &opts);
                if let Some(ok) = ok {
                    then(app, ok);
                }
            },
        );
    }

    /// Applies a finished listing; None when a newer load of the tab overtook it.
    fn take_listing(
        &mut self,
        pi: usize,
        tab_id: u64,
        seq: u64,
        path: &str,
        res: Result<(crate::fsops::Listing, Option<Vec<String>>), String>,
        opts: &LoadOpts,
    ) -> Option<bool> {
        let pane = &mut self.panes[pi];
        let ti = pane.tabs.iter().position(|t| t.id == tab_id)?;
        if pane.tabs[ti].load_seq != seq {
            return None;
        }
        pane.tabs[ti].reading = None;
        let owed = std::mem::take(&mut pane.tabs[ti].refresh_owed);
        let current = ti == pane.cur;
        let (listing, list) = match res {
            Ok(l) => l,
            Err(e) => {
                if !opts.silent {
                    self.error(e);
                }
                if owed && current {
                    self.refresh(pi);
                }
                let _ = path;
                return Some(false);
            }
        };
        let rows: Vec<Row> = listing.entries.into_iter().map(Row::from_entry).collect();
        // A pinned tab stays where it is: going elsewhere opens a new tab next to it.
        let mut ti = ti;
        if pane.tabs[ti].pinned && !pane.tabs[ti].path.is_empty() && listing.path != pane.tabs[ti].path {
            let mut next = Tab::new("", pane.tabs[ti].sort.clone());
            // Back and Forward go on from the new tab.
            if opts.hpos.is_some() {
                next.history = pane.tabs[ti].history.clone();
            }
            pane.tabs.insert(ti + 1, next);
            ti += 1;
            pane.cur = ti;
        }
        let tab = &mut pane.tabs[ti];
        let changed = listing.path != tab.path && listing.archive.is_none();
        tab.list = list;
        tab.take_listing(listing.path.clone(), rows, listing.free, listing.archive, opts.focus.clone(), !opts.no_history);
        // Only now that it is shown: a folder that is gone leaves the position where it was.
        if let Some(p) = opts.hpos {
            tab.hpos = p;
        }
        if changed && !opts.silent {
            self.record_visit(&listing.path);
        }
        let watched = self.panes[pi].watched.clone();
        if ti == self.panes[pi].cur && watched.as_deref() != Some(&listing.path) {
            self.panes[pi].watched = Some(listing.path.clone());
            let watchers = self.handle.state::<crate::watch::Watchers>();
            let _ = crate::watch::watch_dir(self.handle.clone(), watchers, self.panes[pi].id.into(), listing.path);
        }
        self.quick.stale = true;
        self.save_soon();
        Some(true)
    }

    pub fn refresh(&mut self, pi: usize) {
        let tab = self.panes[pi].tab_mut();
        // Reading the folder shown would overtake the one being opened, and drop it.
        if tab.reading.as_ref().is_some_and(|r| r.3 != tab.path) {
            tab.refresh_owed = true;
            return;
        }
        let path = tab.path.clone();
        self.load_dir(pi, path, LoadOpts { silent: true, no_history: true, ..Default::default() });
    }

    /// Gives up on the folder being read (Esc) and stays in the one shown; false when there is
    /// nothing to give up on. A quick refresh doesn't count: it shows nothing to stop.
    pub fn stop_waiting(&mut self) -> bool {
        let pi = self.active;
        let tab = self.tab_mut();
        let Some(r) = &tab.reading else { return false };
        if r.3 == tab.path && r.0.elapsed() < Duration::from_millis(700) {
            return false;
        }
        tab.load_seq += 1;
        tab.reading = None;
        if std::mem::take(&mut tab.refresh_owed) {
            self.refresh(pi);
        }
        true
    }

    pub fn refresh_all(&mut self) {
        self.refresh(0);
        self.refresh(1);
    }

    /// Refreshes the panels showing `dir` (or both).
    pub fn refresh_showing(&mut self, dirs: &[String]) {
        for i in 0..2 {
            if dirs.is_empty() || dirs.iter().any(|d| *d == self.panes[i].tab().path) {
                self.refresh(i);
            }
        }
    }

    /// Visits as the web UI kept them: path → [count, time in ms]. Popular folders rank by them.
    fn record_visit(&mut self, path: &str) {
        let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
        if path == "/" || path == home || fmt::is_remote(path) {
            return;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let n = self.settings.visits.get(path).and_then(|v| v.get(0)).and_then(|n| n.as_u64()).unwrap_or(0);
        self.settings.visits.insert(path.to_string(), serde_json::json!([n + 1, now]));
        if self.settings.visits.len() > 300 {
            let mut all: Vec<(String, f64)> = self.settings.visits.iter().map(|(k, v)| (k.clone(), frecency(v, now))).collect();
            all.sort_by(|a, b| a.1.total_cmp(&b.1));
            let excess = all.len() - 300;
            for (k, _) in all.into_iter().take(excess) {
                self.settings.visits.remove(&k);
            }
        }
    }

    // ── theme ──────────────────────────────────────────────────────────

    pub fn set_theme(&mut self, id: &str) {
        self.settings.theme = id.to_string();
        self.theme = self.themes.theme(id, self.system_dark);
        self.apply_theme();
        self.save_soon();
    }

    fn apply_theme(&self) {
        let theme = if self.theme.dark { egui::Theme::Dark } else { egui::Theme::Light };
        self.ctx.set_theme(theme);
        let mut style = (*self.ctx.global_style()).clone();
        style.visuals = self.theme.visuals();
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size.y = 22.0;
        style.interaction.selectable_labels = false;
        // Scrollbars as 0.39.0's overlay ones: a 3 px thumb (8 px under the pointer) 3 px in
        // from the edge, over the content, no trough and no fade at the ends.
        style.spacing.scroll = egui::style::ScrollStyle {
            floating_width: 3.0,
            bar_width: 8.0,
            bar_outer_margin: 3.0,
            bar_inner_margin: 3.0,
            handle_min_length: 28.0,
            active_handle_opacity: 0.14,
            interact_handle_opacity: 0.3,
            active_background_opacity: 0.0,
            interact_background_opacity: 0.0,
            fade: egui::style::ScrollFadeStyle { strength: 0.0, size: 0.0 },
            ..egui::style::ScrollStyle::floating()
        };
        use egui::{FontFamily, FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(17.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
        ]
        .into();
        self.ctx.all_styles_mut(|s| *s = style.clone());
        style::install(&self.ctx, &self.theme);
    }

    pub fn theme_names(&self) -> Vec<(String, String)> {
        self.themes.names()
    }

    pub fn reload_themes(&mut self) {
        self.themes = Catalogue::load();
        self.theme = self.themes.theme(&self.settings.theme, self.system_dark);
        self.apply_theme();
    }

    pub fn set_zoom(&mut self, z: f32) {
        let z = z.clamp(0.67, 2.5);
        self.settings.zoom = z;
        self.ctx.set_zoom_factor(z);
        self.toast(format!("Zoom {}%", (z * 100.0).round()));
        self.save_soon();
    }

    /// File colour for a name from the user's rules; folders are never coloured.
    pub fn file_color(&self, r: &Row) -> Option<Color32> {
        if r.is_dir {
            return None;
        }
        match self.color_rules.color_of(&r.name) {
            None | Some("none") => None,
            Some(c) => self.theme.file_color(c),
        }
    }

    /// The file colour rules changed (the editor saved them).
    pub fn colors_changed(&mut self) {
        self.color_rules = colors::Rules::new(&self.settings.file_colors);
        self.save_soon();
    }

    // ── events from the backend ────────────────────────────────────────

    fn handle_event(&mut self, e: Event) {
        match e.name.as_str() {
            "dir-changed" => {
                let pi = usize::from(e.payload.as_str() == Some("right"));
                self.reload_at[pi].get_or_insert(Instant::now() + Duration::from_millis(250));
            }
            "list-progress" => {
                let token = e.payload["token"].as_u64().unwrap_or(0);
                let count = e.payload["count"].as_u64().unwrap_or(0);
                for p in &mut self.panes {
                    for t in &mut p.tabs {
                        if let Some(r) = t.reading.as_mut().filter(|r| r.1 == token) {
                            r.2 = count;
                        }
                    }
                }
            }
            "job-progress" => self.jobs.progress(&e.payload),
            "job-ask" => self.jobs.ask(&e.payload),
            "job-done" => {
                let refresh = self.jobs.done(&e.payload);
                if let Some(d) = refresh {
                    self.job_finished(d);
                }
            }
            "when-done" => self.when_done(&e.payload),
            "themes-changed" => self.reload_themes(),
            "fonts-changed" => self.fonts_at = Some(Instant::now() + Duration::from_millis(300)),
            "player-track" | "player-position" | "player-ended" | "player-error" | "player-meter" | "mpris" => music::event(self, &e.name, &e.payload),
            "rec-meter" | "rec-ended" => recorder::event(self, &e.name, &e.payload),
            "search-result" | "search-done" => finders::search_event(self, &e.name, &e.payload),
            "remote-edit" => servers::remote_edit_event(self, &e.payload),
            "checksum-progress" | "checksum-done" => tools::checksum_event(self, &e.name, &e.payload),
            "open-path" => {
                let dir = e.payload["dir"].as_str().unwrap_or("~").to_string();
                let focus = e.payload["focus"].as_str().map(str::to_string);
                commands::add_tab(self);
                let a = self.active;
                self.load_dir(a, dir, LoadOpts { focus, ..Default::default() });
                self.raise();
            }
            "window" => self.raise(),
            _ => {}
        }
    }

    fn raise(&self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn job_finished(&mut self, d: jobs::Finished) {
        if !d.failed.is_empty() {
            jobs::failures_dialog(self, d);
        } else if d.cancelled {
            self.toast(format!("{} cancelled", d.title));
        } else {
            self.toast(d.summary);
        }
        self.refresh_all();
    }

    // ── keys ───────────────────────────────────────────────────────────

    /// Keys for the panels, when no dialog or text field has them.
    fn panel_keys(&mut self, ctx: &egui::Context) -> Vec<Cmd> {
        let mut cmds = Vec::new();
        let typing = ctx.memory(|m| m.focused().is_some()) && ctx.egui_wants_keyboard_input();
        // An open menu takes the keys (Esc closes it).
        if typing || !self.dialogs.is_empty() || self.viewer.is_some() || self.menu.is_some() || egui::Popup::is_any_open(ctx) {
            return cmds;
        }
        if self.pane().queue_view {
            return music::queue_keys(self, ctx);
        }
        let events = ctx.input(|i| i.events.clone());
        let mut consumed = Vec::new();
        for ev in &events {
            match ev {
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    // Quick search takes some keys first.
                    if let Some(qs) = self.pane().qs.clone() {
                        match key {
                            Key::Escape => {
                                self.pane_mut().qs = None;
                                consumed.push((*key, *modifiers));
                                continue;
                            }
                            Key::Backspace => {
                                let mut t = qs;
                                t.pop();
                                self.quick_search(t, 0, 1);
                                consumed.push((*key, *modifiers));
                                continue;
                            }
                            Key::ArrowDown | Key::ArrowUp if modifiers.is_none() => {
                                let dir = if *key == Key::ArrowDown { 1 } else { -1 };
                                let from = (self.tab().cursor as isize + dir) as usize;
                                self.quick_search(qs, from, dir);
                                consumed.push((*key, *modifiers));
                                continue;
                            }
                            // A letter comes as a key and as text: only keys that do something
                            // else (commands, Ctrl/Alt) end the search.
                            _ => {
                                let plain = !(modifiers.ctrl || modifiers.alt || modifiers.command);
                                // A space is part of a name: it comes as text too.
                                if plain && *key == Key::Space {
                                    consumed.push((*key, *modifiers));
                                    continue;
                                }
                                if !plain || commands::for_key(*key, *modifiers).is_some() {
                                    self.pane_mut().qs = None;
                                }
                            }
                        }
                    }
                    if let Some(cmd) = commands::for_key(*key, *modifiers) {
                        cmds.push(cmd);
                        consumed.push((*key, *modifiers));
                    }
                }
                // Ctrl+C, Ctrl+X and Ctrl+V come as these, not as keys.
                egui::Event::Copy => cmds.push(Cmd::ClipCopy),
                egui::Event::Cut => cmds.push(Cmd::ClipCut),
                egui::Event::Paste(_) | egui::Event::PasteImage(_) => cmds.push(Cmd::ClipPaste),
                egui::Event::Text(t) => {
                    let mods = ctx.input(|i| i.modifiers);
                    if mods.ctrl || mods.alt || mods.command {
                        continue;
                    }
                    match t.as_str() {
                        "+" if self.pane().qs.is_none() => cmds.push(Cmd::SelectPattern),
                        "-" if self.pane().qs.is_none() => cmds.push(Cmd::DeselectPattern),
                        "*" if self.pane().qs.is_none() => cmds.push(Cmd::InvertSel),
                        " " if self.pane().qs.is_none() => {}
                        _ => {
                            let text = format!("{}{t}", self.pane().qs.clone().unwrap_or_default());
                            let from = self.tab().cursor;
                            self.quick_search(text, from, 1);
                        }
                    }
                }
                _ => {}
            }
        }
        ctx.input_mut(|i| {
            for (k, m) in consumed {
                i.consume_key(m, k);
            }
        });
        cmds
    }

    fn quick_search(&mut self, text: String, from: usize, dir: isize) {
        let found = self.tab().quick_find(&text, from, dir);
        if let Some(i) = found {
            self.tab_mut().set_cursor(i as isize);
            self.quick.stale = true;
        }
        self.pane_mut().qs = Some(text);
        self.pane_mut().qs_miss = found.is_none();
    }

    // ── layout ─────────────────────────────────────────────────────────

    fn toolbar(&mut self, ui: &mut egui::Ui, cmds: &mut Vec<Cmd>) {
        let border = self.theme.border;
        // The stylesheet's .sep: 1 × 18 px, 6 px either side.
        let sep = |ui: &mut egui::Ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(13.0, 18.0), egui::Sense::hover());
            ui.painter().vline(r.center().x.round() + 0.5, r.y_range(), egui::Stroke::new(1.0, border));
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let b = |ui: &mut egui::Ui, text: &str, tip: &str, cmd: Cmd, cmds: &mut Vec<Cmd>| {
                if ui.button(text).on_hover_text(tip).clicked() {
                    cmds.push(cmd);
                }
            };
            b(ui, "⟳", "Refresh (Ctrl+R)", Cmd::Refresh, cmds);
            let hidden = self.settings.show_hidden;
            let dot = egui::Button::new("Hidden").with_class_if(style::ON, hidden);
            if ui.add(dot).on_hover_text("Show hidden files (Ctrl+H)").clicked() {
                cmds.push(Cmd::ToggleHidden);
            }
            sep(ui);
            b(ui, "←", "Back (Alt+←)", Cmd::Back, cmds);
            b(ui, "→", "Forward (Alt+→)", Cmd::Forward, cmds);
            b(ui, "↑", "Parent folder (Backspace)", Cmd::Parent, cmds);
            b(ui, "⌂", "Home folder (Ctrl+`)", Cmd::Home, cmds);
            sep(ui);
            b(ui, "Find", "Find files (Ctrl+Shift+F / Alt+F7)", Cmd::Search, cmds);
            b(ui, "Multi-rename…", "Rename several files by a pattern (Ctrl+M)", Cmd::MultiRename, cmds);
            b(ui, "Compare", "Compare folders (Shift+F2)", Cmd::Compare, cmds);
            // A toggle, shown on while either panel shows quick view.
            let qv = self.panes.iter().any(|p| p.quick_view);
            if ui.add(egui::Button::new("Quick view").with_class_if(style::ON, qv)).on_hover_text("Quick view (Ctrl+Q)").clicked() {
                cmds.push(Cmd::QuickView);
            }
            b(ui, "⇄", "Swap panels (Ctrl+U)", Cmd::Swap, cmds);
            sep(ui);
            // The recorder: a red dot, filled while it records, the button on while it's open.
            let (rec_open, recording, rec_tip) = recorder::fkey(self);
            // The dot is always red; the word turns red too while it records.
            let mut job = egui::text::LayoutJob::default();
            let font = egui::FontId::proportional(13.0);
            job.append("● ", 0.0, egui::TextFormat::simple(font.clone(), self.theme.danger));
            let (word, col) = if recording { ("Recording", self.theme.danger) } else { ("Recorder", self.theme.text) };
            job.append(word, 0.0, egui::TextFormat::simple(font, col));
            let rec = egui::Button::new(job).with_class_if(style::ON, rec_open);
            if ui.add(rec).on_hover_text(rec_tip).clicked() {
                cmds.push(Cmd::Recorder);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                b(ui, "?", "Commands and keyboard shortcuts (F1)", Cmd::Help, cmds);
                b(ui, "Preferences", "Preferences: themes, zoom, file list, file colours, copy defaults (Ctrl+,)", Cmd::Preferences, cmds);
                // Errors fade after a few seconds; this mark stays until the history is opened.
                if self.unseen_errors > 0 {
                    let n = self.unseen_errors;
                    let text = egui::RichText::new(format!("⚠ {n}")).color(self.theme.danger);
                    let tip = if n == 1 { "1 error since you last looked: show messages".to_string() } else { format!("{n} errors since you last looked: show messages") };
                    if ui.button(text).on_hover_text(tip).clicked() {
                        cmds.push(Cmd::Messages);
                    }
                }
            });
        });
    }

    fn fkeys(&mut self, ui: &mut egui::Ui, cmds: &mut Vec<Cmd>) {
        let keys = [
            ("F2", "Rename", "Rename (F2)", Cmd::Rename),
            ("F3", "View", "View (F3)", Cmd::View),
            ("F4", "Edit", "Edit (F4)", Cmd::Edit),
            ("F5", "Copy", "Copy to the other panel (F5)", Cmd::Copy),
            ("F6", "Move", "Move to the other panel, or rename (F6)", Cmd::Move),
            ("F7", "New folder", "New folder (F7)", Cmd::MkDir),
            ("F8", "Trash", "Move to Trash (F8); Shift+F8 deletes permanently", Cmd::Delete),
            ("F9", "Terminal", "Terminal here (F9)", Cmd::Terminal),
            ("F10", "Exit", "Exit (F10)", Cmd::Quit),
        ];
        let t = self.theme.clone();
        // A grid of equal buttons 4 px apart, each "<kbd>F3</kbd> View" centred.
        let gap = 4.0;
        let n = keys.len() as f32;
        let full = ui.available_width();
        let w = ((full - gap * (n - 1.0)) / n).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (k, label, tip, cmd) in keys {
                let resp = ui.add_sized([w, 26.0], egui::Button::new("").with_class(style::BOXED)).on_hover_text(tip);
                // Its text is painted, so screen readers get the name here.
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{label} ({k})")));
                // The key in its little box (the stylesheet's kbd), then the name.
                let kbd_font = egui::FontId::monospace(11.0);
                let kg = ui.painter().layout_no_wrap(k.to_string(), kbd_font, t.muted);
                let lg = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::proportional(13.0), t.text);
                let kw = kg.size().x + 8.0;
                let total = kw + 4.0 + lg.size().x;
                let x0 = (resp.rect.center().x - total / 2.0).round();
                let cy = resp.rect.center().y;
                let kr = egui::Rect::from_min_size(egui::pos2(x0, (cy - 8.0).round()), egui::vec2(kw, 16.0));
                ui.painter().rect_stroke(kr, 4.0, egui::Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
                ui.painter().galley(egui::pos2(kr.min.x + 4.0, kr.center().y - kg.size().y / 2.0), kg, t.muted);
                ui.painter().galley(egui::pos2(kr.max.x + 4.0, cy - lg.size().y / 2.0), lg, t.text);
                if resp.clicked() {
                    cmds.push(cmd);
                }
            }
        });
    }

    fn command_line(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // The folder, cut from the left when long (at most 40 % of the width).
            let path = format!("{}>", fmt::tilde(&self.tab().path));
            let font = egui::FontId::monospace(13.0);
            let max = ui.available_width() * 0.4;
            let mut shown = path.clone();
            while ui.painter().layout_no_wrap(shown.clone(), font.clone(), self.theme.muted).size().x > max && shown.chars().count() > 2 {
                shown = format!("…{}", shown.chars().skip(2).collect::<String>());
            }
            ui.label(egui::RichText::new(shown).font(font.clone()).color(self.theme.muted)).on_hover_text(path);
            let id = egui::Id::unique("qommander-cmdline");
            // Keys the line takes before the text field sees them: ↑↓ history, Tab completes
            // (or goes back to the panels when the line is empty), Alt+H the history list, Esc
            // clears and goes back to the panels.
            if ui.memory(|m| m.has_focus(id)) && self.menu.is_none() {
                let none = egui::Modifiers::NONE;
                let (up, down, tab, back_tab, hist, esc) = ui.input_mut(|i| {
                    (
                        i.consume_key(none, Key::ArrowUp),
                        i.consume_key(none, Key::ArrowDown),
                        i.consume_key(none, Key::Tab),
                        i.consume_key(egui::Modifiers::SHIFT, Key::Tab),
                        i.consume_key(egui::Modifiers::ALT, Key::H),
                        i.consume_key(none, Key::Escape),
                    )
                });
                if hist {
                    // Alt+H comes as text too; it isn't typed.
                    ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t.eq_ignore_ascii_case("h"))));
                }
                if up || down {
                    cmdline::step(self, if up { -1 } else { 1 });
                }
                if tab && !self.cmdline.trim().is_empty() {
                    let caret = egui::TextEdit::load_state(ui.ctx(), id)
                        .and_then(|s| s.cursor.char_range())
                        .map_or(self.cmdline.chars().count(), |r| r.primary.index.into());
                    let at = egui::pos2(ui.cursor().min.x, ui.max_rect().min.y);
                    cmdline::complete(self, caret, at);
                } else if tab || back_tab || esc {
                    if esc {
                        self.cmdline.clear();
                    }
                    ui.memory_mut(|m| m.surrender_focus(id));
                }
                if hist {
                    cmdline::history(self);
                }
            }
            let edit = egui::TextEdit::singleline(&mut self.cmdline)
                .id(id)
                // Tab and Esc stay with the line (completion, clearing) instead of moving focus.
                .event_filter(egui::EventFilter { tab: true, escape: true, horizontal_arrows: true, vertical_arrows: true })
                .font(font)
                .hint_text("Run a command in this folder (Ctrl+E)")
                .desired_width(f32::INFINITY);
            let r = ui.add(edit);
            if self.cmd_focus {
                r.request_focus();
                self.cmd_focus = false;
            }
            if let Some(c) = self.cmd_caret.take()
                && let Some(mut s) = egui::TextEdit::load_state(ui.ctx(), id)
            {
                s.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(c))));
                s.store(ui.ctx(), id);
            }
            if r.gained_focus() && self.cmdline.is_empty() {
                self.cmd_pos = self.settings.cmd_history.len();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let line = std::mem::take(&mut self.cmdline);
                commands::run_command_line(self, line);
                self.cmd_pos = self.settings.cmd_history.len();
            }
        });
    }

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
        if self.toasts.is_empty() {
            return;
        }
        let soonest = self.toasts.iter().map(|t| t.until).min().unwrap();
        ctx.request_repaint_after(soonest - now);
        // The stylesheet's #toasts: centred, 84 px above the window's bottom, 6 px apart; each
        // padded 7 × 14 px, at most 70 % of the window wide, a red border for an error.
        let max_w = ctx.content_rect().width() * 0.7 - 30.0;
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -84.0])
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    for t in &self.toasts {
                        egui::Frame::new()
                            .fill(self.theme.elev)
                            .stroke(egui::Stroke::new(1.0, if t.error { self.theme.danger } else { self.theme.border }))
                            .corner_radius(8)
                            .inner_margin(egui::Margin { left: 14, right: 14, top: 9, bottom: 9 })
                            .shadow(egui::epaint::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(89) })
                            .show(ui, |ui| {
                                let natural = ui.painter().layout_no_wrap(t.text.clone(), egui::FontId::proportional(13.0), Color32::WHITE).size().x;
                                ui.set_max_width(natural.min(max_w) + 1.0);
                                ui.add(egui::Label::new(egui::RichText::new(&t.text).color(self.theme.text)).wrap());
                            });
                    }
                });
            });
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = format!("Qommander — {}", self.tab().path);
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::notice::set_focused(ui.ctx().input(|i| i.focused));
        let ctx = ui.ctx().clone();
        while let Ok(e) = self.events.try_recv() {
            self.handle_event(e);
        }
        while let Ok(done) = self.done_rx.try_recv() {
            done(self);
        }
        finders::close_finished(self);
        servers::finish_dropped(self);
        let now = Instant::now();
        if let Some(at) = self.fonts_at {
            if at <= now {
                self.fonts_at = None;
                install_fonts(&ctx);
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        for pi in 0..2 {
            if let Some(at) = self.reload_at[pi] {
                if at <= now {
                    self.reload_at[pi] = None;
                    self.refresh(pi);
                } else {
                    ctx.request_repaint_after(at - now);
                }
            }
        }

        // Zoom keys work everywhere.
        let zoom = ctx.input_mut(|i| {
            if i.consume_key(Modifiers::CTRL, Key::Plus) || i.consume_key(Modifiers::CTRL, Key::Equals) {
                Some(1)
            } else if i.consume_key(Modifiers::CTRL, Key::Minus) {
                Some(-1)
            } else if i.consume_key(Modifiers::CTRL, Key::Num0) {
                Some(0)
            } else {
                None
            }
        });
        if let Some(d) = zoom {
            commands::step_zoom(self, d);
        }

        let mut cmds = std::mem::take(&mut self.pending);
        // Esc closes the Transfers window before it means anything to the panels.
        if self.jobs.window && self.dialogs.is_empty() && self.menu.is_none() && !egui::Popup::is_any_open(&ctx) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.jobs.window = false;
        }
        menu::handle_keys(self, &ctx);
        cmds.extend(self.panel_keys(&ctx));

        // The stylesheet's #toolbar (padding 4 × 8, a border below), #fkeys (0 6 6), #cmdline
        // (0 8 4) and #panes (padding 6).
        let bg = self.theme.bg;
        let bar = move |m: egui::Margin| egui::Frame::new().fill(bg).inner_margin(m);
        let border = self.theme.border;
        let top =
            egui::Panel::top("toolbar").show_separator_line(false).frame(bar(egui::Margin { left: 8, right: 8, top: 4, bottom: 5 })).show(ui, |ui| {
                self.toolbar(ui, &mut cmds);
            });
        let r = top.response.rect;
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, egui::Stroke::new(1.0, border));
        // Music mode: the queue's panel takes the window, the command line and keys step aside.
        let full = self.music.full && self.panes.iter().any(|p| p.queue_view);
        if !full {
            egui::Panel::bottom("fkeys").show_separator_line(false).frame(bar(egui::Margin { left: 6, right: 6, top: 0, bottom: 6 })).show(ui, |ui| {
                self.fkeys(ui, &mut cmds);
            });
            egui::Panel::bottom("cmdline").show_separator_line(false).frame(bar(egui::Margin { left: 8, right: 8, top: 0, bottom: 4 })).show(ui, |ui| {
                self.command_line(ui);
            });
        }
        // The music bar (#music), above the command line: margin 0 8 6 (8 below in music mode).
        let mut music_top = None;
        if self.music.active() {
            let m = egui::Margin { left: 8, right: 8, top: 0, bottom: if full { 8 } else { 6 } };
            let r = egui::Panel::bottom("music").show_separator_line(false).frame(bar(m)).show(ui, |ui| {
                music::bar(self, ui);
            });
            music_top = Some(r.response.rect.top());
        }
        egui::CentralPanel::default().frame(bar(egui::Margin::same(6))).show(ui, |ui| {
            list::draw_panes(self, ui, &mut cmds);
        });
        viewer::draw_viewer(self, &ctx);

        jobs::draw(self, &ctx, music_top);
        menu::draw(self, &ctx);
        dialogs::draw(self, &ctx, &mut cmds);
        self.draw_toasts(&ctx);

        for cmd in cmds {
            commands::run(self, cmd);
        }
        if self.quick.stale {
            viewer::update_quick(self);
        }
        self.update_title(&ctx);
        music::sync_mpris(self, false);
        music::flush(self, false);

        if let Some(t) = self.dirty
            && t.elapsed() > Duration::from_millis(400)
        {
            self.save_now();
        } else if self.dirty.is_some() {
            ctx.request_repaint_after(Duration::from_millis(450));
        }
        // The window's close button, or the desktop asking it to close.
        if !self.quit && self.busy() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            commands::ask_quit(self);
            self.raise();
            ctx.request_repaint();
        }
        if self.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Reading cards animate while a folder loads.
        if self.panes.iter().any(|p| p.tab().reading.is_some()) || self.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Tab belongs to the panels (switch panel, Ctrl+Tab next tab), not to egui's focus moves,
    /// unless a dialog or text field has the keyboard.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let typing = ctx.memory(|m| m.focused().is_some());
        if typing || !self.dialogs.is_empty() || self.viewer.is_some() {
            return;
        }
        raw.events.retain(|e| match e {
            egui::Event::Key { key: Key::Tab, pressed, modifiers, .. } => {
                if *pressed && let Some(cmd) = commands::for_key(Key::Tab, *modifiers) {
                    self.pending.push(cmd);
                }
                false
            }
            _ => true,
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.handle.state::<crate::clip::Clip>().stop_and_wait(std::time::Duration::from_millis(250));
        music::exit(self);
        self.save_now();
        self.handle.state::<crate::recorder::Recorder>().shut();
        self.handle.state::<crate::player::Player>().shut();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Gamma-space values, premultiplied, as eframe paints them.
        let bg = self.theme.bg;
        bg.to_normalized_gamma_f32()
    }
}

/// A visit's weight: its count, more for recent ones (zoxide's rule).
pub fn frecency(v: &serde_json::Value, now_ms: u64) -> f64 {
    let n = v.get(0).and_then(|n| n.as_f64()).unwrap_or(0.0);
    let t = v.get(1).and_then(|t| t.as_u64()).unwrap_or(0);
    let hours = now_ms.saturating_sub(t) as f64 / 3_600_000.0;
    n * if hours < 1.0 {
        4.0
    } else if hours < 24.0 {
        2.0
    } else if hours < 24.0 * 7.0 {
        0.5
    } else {
        0.25
    }
}

/// The desktop's fonts (Ubuntu or Noto Sans, DejaVu Sans Mono), with symbol and emoji fonts
/// behind them for arrows and the like. Falls back to egui's own when fontconfig finds none.
fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::{FontTweak, VariationCoords};
    let find = |pattern: &str| -> Option<Vec<u8>> {
        let out = std::process::Command::new("fc-match").args(["-f", "%{file}", pattern]).output().ok()?;
        std::fs::read(String::from_utf8(out.stdout).ok()?.trim()).ok()
    };
    // fc-match always answers, with a stand-in when the font is missing (Noto Sans on Arch):
    // only a font of this family counts.
    let find_family = |pattern: &str, family: &str| -> Option<Vec<u8>> {
        let out = std::process::Command::new("fc-match").args(["-f", "%{family}\n%{file}", pattern]).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let (fam, file) = text.split_once('\n')?;
        fam.split(',').any(|f| f.trim() == family).then(|| std::fs::read(file.trim()).ok()).flatten()
    };
    // Else the copies the packages bring (packaging/fonts), next to the binary's share folder.
    let packaged = |file: &str| -> Option<Vec<u8>> {
        let exe = std::env::current_exe().ok()?;
        let local = exe.parent()?.parent()?.join("share/qommander/fonts").join(file);
        std::fs::read(local).or_else(|_| std::fs::read(std::path::Path::new("/usr/share/qommander/fonts").join(file))).ok()
    };
    let outline = |pattern: &str| -> Option<Vec<u8>> {
        let out = std::process::Command::new("fc-match").args(["-f", "%{outline}\n%{file}", pattern]).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let (outline, file) = text.split_once('\n')?;
        (outline.trim() == "True").then(|| std::fs::read(file.trim()).ok()).flatten()
    };
    let omarchy = crate::themes::is_omarchy();
    // The web window's fonts: Ubuntu (variable: one file, the weight chosen per family) and
    // Ubuntu Mono, with DejaVu and Noto for the symbols they lack. Each lookup runs a program,
    // so they run at the same time.
    let (sans, mono, others) = std::thread::scope(|s| {
        let sans = s.spawn(|| {
            find_family("Ubuntu:style=Regular", "Ubuntu").or_else(|| packaged("Ubuntu[wdth,wght].ttf"))
                // Last, the system's own sans-serif (asking for Ubuntu gets an odd stand-in, e.g. a maths font).
                .or_else(|| find("sans-serif"))
        });
        // On Omarchy, the desktop's monospace font (omarchy-font-set), as its terminals and bar use;
        // not a bitmap font (Terminus), which egui loads but draws nothing with. (True: its weight
        // is left as it is.)
        let mono = s.spawn(|| match omarchy.then(|| outline("monospace")).flatten() {
            Some(data) => Some((data, true)),
            None => find_family("Ubuntu Mono:style=Regular", "Ubuntu Mono")
                .or_else(|| packaged("UbuntuMono[wght].ttf"))
                .or_else(|| find("DejaVu Sans Mono"))
                .map(|data| (data, false)),
        });
        let find = &find;
        let others: Vec<_> = [("dejavu", "DejaVu Sans"), ("dejavu-mono", "DejaVu Sans Mono"), ("symbols", "Noto Sans Symbols2"), ("math", "Noto Sans Math")]
            .map(|(name, pattern)| (name, s.spawn(move || find(pattern))))
            .into();
        let others: Vec<_> = others.into_iter().map(|(name, found)| (name, found.join().ok().flatten())).collect();
        (sans.join().ok().flatten(), mono.join().ok().flatten(), others)
    });
    let mut fonts = egui::FontDefinitions::default();
    let at = |weight: f32| FontTweak { coords: VariationCoords::new([("wght", weight)]), ..Default::default() };
    for (name, weight) in [("sans", 400.0), ("sans-medium", 500.0), ("sans-semibold", 600.0), ("sans-bold", 700.0)] {
        if let Some(data) = &sans {
            fonts.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(data.clone()).tweak(at(weight))));
        }
    }
    if let Some((data, desktop)) = mono {
        let data = egui::FontData::from_owned(data);
        fonts.font_data.insert("mono".into(), std::sync::Arc::new(if desktop { data } else { data.tweak(at(400.0)) }));
    }
    for (name, data) in others {
        if let Some(data) = data {
            fonts.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(data)));
        }
    }
    let have: std::collections::HashSet<String> = fonts.font_data.keys().cloned().collect();
    let defaults_sans = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let defaults_mono = fonts.families.get(&egui::FontFamily::Monospace).cloned().unwrap_or_default();
    let chain = |first: &[&str], defaults: &[String]| -> Vec<String> {
        first.iter().filter(|n| have.contains(**n)).map(|s| s.to_string()).chain(defaults.iter().cloned()).collect()
    };
    let rest = ["dejavu", "symbols", "math"];
    fonts.families.insert(egui::FontFamily::Proportional, chain(&[&["sans"][..], &rest].concat(), &defaults_sans));
    fonts.families.insert(fonts::medium(), chain(&[&["sans-medium"][..], &rest].concat(), &defaults_sans));
    fonts.families.insert(fonts::semibold(), chain(&[&["sans-semibold"][..], &rest].concat(), &defaults_sans));
    fonts.families.insert(fonts::bold(), chain(&[&["sans-bold"][..], &rest].concat(), &defaults_sans));
    fonts.families.insert(egui::FontFamily::Monospace, chain(&["mono", "dejavu-mono", "symbols"], &defaults_mono));
    ctx.set_fonts(fonts);
}

/// Font families besides the two built in: Ubuntu at weights 500, 600 and 700.
pub mod fonts {
    use eframe::egui::{FontFamily, FontId};
    pub fn medium() -> FontFamily {
        FontFamily::Name("medium".into())
    }
    pub fn bold() -> FontFamily {
        FontFamily::Name("bold".into())
    }
    pub fn semibold() -> FontFamily {
        FontFamily::Name("semibold".into())
    }
    /// Text at `size` in weight 600 (the stylesheet's headings, current items, selected names).
    pub fn semibold_at(size: f32) -> FontId {
        FontId::new(size, semibold())
    }
    /// Text at `size` in weight 600–700 (the stylesheet's bold and semibold).
    pub fn bold_at(size: f32) -> FontId {
        FontId::new(size, bold())
    }
    pub fn medium_at(size: f32) -> FontId {
        FontId::new(size, medium())
    }
}
