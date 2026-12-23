// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding things: Find files (Alt+F7, search.rs), Go to file / folder (Ctrl+G / Alt+C, fuzzy.rs),
//! popular folders (Alt+↓) and results panels (a tab that lists found paths).

use super::dialogs::{Dialog, Item, ItemAction, Kind, Outcome};
use super::{App, LoadOpts, fmt};
use crate::bus::Manager;
use eframe::egui::{self, Key, RichText, text::LayoutJob};
use serde_json::Value;

/// Rows shown in Find files; all hits are kept for "Results to panel".
const FIND_ROWS: usize = 10_000;
const FUZZY_LIMIT: u32 = 200;

pub struct Hit {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
}

pub struct Find {
    root: String,
    pattern: String,
    content: String,
    case_sensitive: bool,
    hidden: bool,
    hits: Vec<Hit>,
    cur: usize,
    running: Option<u64>,
    status: String,
    first: bool,
    /// Results came in since the last frame: keep the current row in view.
    scroll: bool,
    /// The widths the Size and Modified columns need, and how many results they were taken
    /// from: each is measured once, not on every frame.
    widths: (usize, f32, f32),
}

pub struct Fuzzy {
    dirs: bool,
    root: String,
    whole_disk: bool,
    id: Option<u64>,
    query: String,
    shown_query: Option<String>,
    hits: Vec<crate::fuzzy::Hit>,
    matched: u32,
    total: u32,
    scanning: bool,
    capped: bool,
    cur: usize,
    marked: Vec<String>,
    first: bool,
    last_ask: Option<std::time::Instant>,
    /// A query is being answered, on another thread.
    asking: bool,
    /// Enter, Ctrl+Enter and Alt+Enter pressed before the matches for what is typed had come.
    held: Option<(bool, bool, bool)>,
    boosts: Vec<(String, f64)>,
}

impl Drop for Fuzzy {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            FUZZY_CLOSE.with(|c| c.borrow_mut().push(id));
        }
    }
}

thread_local! {
    /// Fuzzy sessions to close (the dialog can't reach the app when it is dropped).
    static FUZZY_CLOSE: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn close_finished(app: &App) {
    let ids: Vec<u64> = FUZZY_CLOSE.with(|c| std::mem::take(&mut *c.borrow_mut()));
    for id in ids {
        crate::fuzzy::fuzzy_close(app.handle.state::<crate::fuzzy::Fuzzy>(), id);
    }
}

impl Find {
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }
}

pub fn find_dialog(app: &mut App) {
    if fmt::is_remote(&app.tab().path) {
        app.toast("Find files works on this computer only");
        return;
    }
    let f = Find {
        root: app.tab().real_dir(),
        pattern: app.settings.search.clone(),
        content: String::new(),
        case_sensitive: false,
        hidden: app.settings.show_hidden,
        hits: Vec::new(),
        cur: 0,
        running: None,
        status: String::new(),
        first: true,
        scroll: false,
        widths: Default::default(),
    };
    app.dialogs.push(Dialog { title: "Find files".into(), kind: Kind::Find(Box::new(f)) });
}

/// Search events go to the Find files dialog that started the search.
pub fn search_event(app: &mut App, name: &str, p: &Value) {
    let id = p["id"].as_u64();
    for d in &mut app.dialogs {
        let Kind::Find(f) = &mut d.kind else { continue };
        if f.running != id {
            continue;
        }
        if name == "search-result" {
            for h in p["hits"].as_array().into_iter().flatten() {
                f.hits.push(Hit {
                    path: h["path"].as_str().unwrap_or_default().into(),
                    is_dir: h["isDir"].as_bool().unwrap_or(false),
                    size: h["size"].as_u64().unwrap_or(0),
                    mtime: h["mtime"].as_i64().unwrap_or(0),
                });
            }
            let more = if f.hits.len() > FIND_ROWS { format!(" (the first {} shown)", fmt::thousands(FIND_ROWS as u64)) } else { String::new() };
            if let Some(cur) = p["current"].as_str().filter(|c| !c.is_empty()) {
                f.status = format!(
                    "Found {}{more} · scanned {} · {}",
                    fmt::thousands(f.hits.len() as u64),
                    fmt::thousands(p["scanned"].as_u64().unwrap_or(0)),
                    fmt::tilde(cur)
                );
            }
            f.scroll = true;
        } else {
            f.running = None;
            let found = p["found"].as_u64().unwrap_or(0);
            let stopped = p["cancelled"].as_bool().unwrap_or(false);
            f.status = format!("{} — {} found", if stopped { "Stopped" } else { "Done" }, fmt::thousands(found));
        }
    }
}

fn start_search(app: &mut App, f: &mut Find) {
    if let Some(id) = f.running.take() {
        crate::jobs::cancel_job(id, app.handle.state::<crate::jobs::Jobs>());
    }
    app.settings.search = f.pattern.clone();
    app.save_soon();
    f.hits.clear();
    f.widths = Default::default();
    f.cur = 0;
    f.status = "Searching…".into();
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    match crate::search::start_search(app.handle.clone(), jobs, f.root.clone(), f.pattern.clone(), f.content.clone(), f.case_sensitive, f.hidden) {
        Ok(id) => f.running = Some(id),
        Err(e) => f.status = e,
    }
}

pub fn draw_find(app: &mut App, ui: &mut egui::Ui, f: &mut Find) -> Outcome {
    let theme = app.theme.clone();
    let mut enter_field = false;
    ui.spacing_mut().item_spacing.y = 8.0;
    // Four columns, 8 px apart: the three fields with their labels, then the two check boxes.
    let col_w = (ui.available_width() - 24.0) / 4.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 3.0);
        let field = |ui: &mut egui::Ui, label: &str, value: &mut String, focus: bool| {
            ui.allocate_ui_with_layout(egui::vec2(col_w, 48.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(col_w);
                super::dialogs::field_label(ui, label, &theme);
                let r = ui.add(egui::TextEdit::singleline(value).desired_width(col_w));
                if focus {
                    r.request_focus();
                }
                r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
            })
            .inner
        };
        enter_field |= field(ui, "Search in", &mut f.root, false);
        let first = std::mem::take(&mut f.first);
        enter_field |= field(ui, "File name(s) — *.rs;*.toml", &mut f.pattern, first);
        enter_field |= field(ui, "Containing text", &mut f.content, false);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            super::widgets::check(ui, &mut f.case_sensitive, "Case sensitive", &theme);
            super::widgets::check(ui, &mut f.hidden, "Include hidden", &theme);
        });
    });
    if enter_field {
        start_search(app, f);
    }
    let shown = f.hits.len().min(FIND_ROWS);
    let (down, up, enter, f3, esc) = ui.input(|i| {
        (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::F3), i.key_pressed(Key::Escape))
    });
    let typing = ui.ctx().memory(|m| m.focused().is_some());
    if shown > 0 && (down || up) {
        ui.ctx().memory_mut(|m| m.stop_text_input());
        f.cur = (f.cur as isize + if down { 1 } else { -1 }).clamp(0, shown as isize - 1) as usize;
        f.scroll = true;
    }
    let mut go = false;
    // The results: a table on the panel colour with a header row (Path, Size, Modified); the
    // path takes what the other two leave and loses its start when it doesn't fit.
    let row_h = 22.0;
    let font = egui::FontId::proportional(13.0);
    let measure = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme.text).size().x;
    let (measured, mut size_w, mut date_w) = f.widths;
    if measured == 0 {
        (size_w, date_w) = (measure("Size"), measure("Modified"));
    }
    for h in &f.hits[measured.min(shown)..shown] {
        if !h.is_dir {
            size_w = size_w.max(measure(&fmt::size(h.size)));
        }
        date_w = date_w.max(measure(&fmt::date(h.mtime)));
    }
    f.widths = (shown, size_w, date_w);
    let (size_w, date_w) = (size_w + 16.0, date_w + 16.0);
    ui.add_space(-2.0);
    let table_h = (ui.available_height() - 17.0 - 8.0 - 10.0 - 28.0).max(120.0);
    let (outer, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), table_h), egui::Sense::hover());
    ui.painter().rect(outer, 6.0, theme.bg, egui::Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let inner = outer.shrink(1.0);
    let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    tui.set_clip_rect(inner);
    let cols = |r: egui::Rect| {
        let date_x = r.max.x - date_w;
        let size_x = date_x - size_w;
        (r.min.x, size_x, date_x)
    };
    // Header.
    let head = egui::Rect::from_min_size(inner.min, egui::vec2(inner.width(), row_h));
    tui.painter().rect_filled(head, egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, theme.alt);
    let (px, sx, dx) = cols(head);
    for (x, t) in [(px, "Path"), (sx, "Size"), (dx, "Modified")] {
        tui.painter().text(egui::pos2(x + 8.0, head.center().y), egui::Align2::LEFT_CENTER, t, font.clone(), theme.muted);
    }
    tui.spacing_mut().item_spacing.y = 0.0;
    tui.advance_cursor_after_rect(head);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(&mut tui, row_h, shown, |ui, range| {
        for i in range {
            let h = &f.hits[i];
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::click());
            if i == f.cur {
                ui.painter().rect_filled(rect, 0.0, super::style::accent_soft(&theme));
                if f.scroll {
                    ui.scroll_to_rect(rect, None);
                }
            }
            let (px, sx, dx) = cols(rect);
            let p = ui.painter_at(rect);
            let name = format!("{}{}", h.path, if h.is_dir { "/" } else { "" });
            let g = start_ellipsis(ui, &name, font.clone(), theme.text, sx - px - 16.0);
            p.galley(egui::pos2(px + 8.0, rect.center().y - g.size().y / 2.0), g, theme.text);
            if !h.is_dir {
                p.text(egui::pos2(sx + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, fmt::size(h.size), font.clone(), theme.text);
            }
            p.text(egui::pos2(dx + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, fmt::date(h.mtime), font.clone(), theme.text);
            if resp.clicked() {
                f.cur = i;
            }
            if resp.double_clicked() {
                f.cur = i;
                go = true;
            }
        }
    });
    f.scroll = false;
    let status = if f.status.is_empty() { "Enter starts the search · ↑↓ choose · Enter go to file · F3 view · Esc stop/close" } else { f.status.as_str() };
    ui.add(egui::Label::new(RichText::new(status).size(12.0).color(theme.muted)).truncate());
    let mut out = Outcome::Keep;
    let mut to_panel = false;
    let mut view = f3;
    ui.add_space(10.0 - 8.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if ui.button("Close").clicked() {
            out = Outcome::Close;
        }
        if ui.button("Results to panel").clicked() && !f.hits.is_empty() {
            to_panel = true;
        }
        if ui.button("Go to file").clicked() {
            go = true;
        }
        if ui.button("View").clicked() {
            view = true;
        }
        if ui.button("Stop").clicked()
            && let Some(id) = f.running
        {
            crate::jobs::cancel_job(id, app.handle.state::<crate::jobs::Jobs>());
        }
        if ui.button("Start").clicked() {
            start_search(app, f);
        }
    });
    if enter && !typing && shown > 0 {
        go = true;
    }
    if esc && f.running.is_some() {
        if let Some(id) = f.running {
            crate::jobs::cancel_job(id, app.handle.state::<crate::jobs::Jobs>());
        }
        return Outcome::Keep;
    }
    if view && let Some(h) = f.hits.get(f.cur).filter(|h| !h.is_dir) {
        super::viewer::open_path(app, h.path.clone());
        return Outcome::Close;
    }
    if go && let Some(h) = f.hits.get(f.cur) {
        let (dir, name) = (fmt::parent(&h.path), fmt::base_name(&h.path).to_string());
        if let Some(id) = f.running.take() {
            crate::jobs::cancel_job(id, app.handle.state::<crate::jobs::Jobs>());
        }
        return Outcome::Then(Box::new(move |app| {
            let a = app.active;
            app.load_dir(a, dir, LoadOpts { focus: Some(name), ..Default::default() });
        }));
    }
    if to_panel {
        let paths: Vec<String> = f.hits.iter().map(|h| h.path.clone()).collect();
        if let Some(id) = f.running.take() {
            crate::jobs::cancel_job(id, app.handle.state::<crate::jobs::Jobs>());
        }
        return Outcome::Then(Box::new(move |app| open_results(app, paths)));
    }
    if matches!(out, Outcome::Close)
        && let Some(id) = f.running.take()
    {
        crate::jobs::cancel_job(id, app.handle.state::<crate::jobs::Jobs>());
    }
    out
}

/// The folder all `paths` are in.
fn common_dir(paths: &[String]) -> String {
    let mut common: Option<Vec<&str>> = None;
    for p in paths {
        let parts: Vec<&str> = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("").split('/').collect();
        common = Some(match common {
            None => parts,
            Some(c) => c.iter().zip(&parts).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect(),
        });
    }
    let joined = common.unwrap_or_default().join("/");
    if joined.is_empty() { "/".into() } else { joined }
}

/// A new tab that lists `paths` (found files), named relative to the folder they share.
pub fn open_results(app: &mut App, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let root = common_dir(&paths);
    let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
    let rel: Vec<String> = paths.iter().map(|p| p.strip_prefix(&prefix).unwrap_or(p).to_string()).collect();
    let a = app.active;
    let sort = app.tab().sort.clone();
    let p = app.pane_mut();
    let mut t = super::pane::Tab::new(&root, sort);
    t.list = Some(rel);
    p.tabs.insert(p.cur + 1, t);
    p.cur += 1;
    p.watched = None;
    app.load_dir(a, root, LoadOpts { no_history: false, ..Default::default() });
    app.save_soon();
}

/// Folders you go to most, here and (through zoxide) in the shell: path and score, best first.
pub fn frequent_folders(app: &App) -> Vec<(String, f64)> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut scores: std::collections::HashMap<String, f64> = crate::system::zoxide_dirs().into_iter().collect();
    let visited: Vec<String> = app.settings.visits.keys().cloned().collect();
    for p in crate::system::existing_dirs(visited) {
        let s = super::frecency(&app.settings.visits[&p], now);
        *scores.entry(p).or_insert(0.0) += s;
    }
    let hidden: Vec<String> = app.settings.rest.get("popularHidden").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    let mut v: Vec<(String, f64)> = scores.into_iter().filter(|(p, _)| !hidden.contains(p) && *p != home && p != "/").collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

pub fn popular_dialog(app: &mut App) {
    let folders = frequent_folders(app);
    let top = folders.first().map_or(1.0, |f| f.1.max(1e-9));
    let items: Vec<Item> = folders
        .into_iter()
        .take(100)
        .map(|(p, score)| Item {
            bar: Some((score / top) as f32),
            look: super::dialogs::Look::Path,
            delete: Some(std::rc::Rc::new({
                let p = p.clone();
                move |app: &mut App| hide_popular(app, &p)
            })),
            ..Item::new("", fmt::base_name(&p), &fmt::tilde(&fmt::parent(&p)), ItemAction::Go(p.clone()))
        })
        .collect();
    let d = Dialog::pick(
        "Popular folders",
        "Type part of a path, e.g. “dev lib”",
        "Ranked by how often and how recently you go there, in Qommander and (through zoxide) in the shell. Enter opens, Ctrl+Enter opens in a new tab, Delete hides a folder from this list.",
        items,
    );
    app.dialogs.push(d);
}

/// Hides a folder from Popular folders (Delete in that list).
pub fn hide_popular(app: &mut App, path: &str) {
    let mut hidden: Vec<String> = app.settings.rest.get("popularHidden").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    hidden.push(path.to_string());
    app.settings.rest.insert("popularHidden".into(), serde_json::json!(hidden));
    app.settings.visits.remove(path);
    app.save_soon();
}

pub fn fuzzy_dialog(app: &mut App, dirs: bool) {
    let what = if dirs { "Go to folder" } else { "Go to file" };
    if fmt::is_remote(&app.tab().path) {
        app.toast(format!("{what} works on this computer only"));
        return;
    }
    let boosts = if dirs { frequent_folders(app) } else { Vec::new() };
    let mut f = Fuzzy {
        dirs,
        root: app.tab().real_dir(),
        whole_disk: false,
        id: None,
        query: String::new(),
        shown_query: None,
        hits: Vec::new(),
        matched: 0,
        total: 0,
        scanning: true,
        capped: false,
        cur: 0,
        marked: Vec::new(),
        first: true,
        last_ask: None,
        asking: false,
        held: None,
        boosts,
    };
    open_fuzzy(app, &mut f);
    app.dialogs.push(Dialog { title: what.into(), kind: Kind::Fuzzy(Box::new(f)) });
}

fn open_fuzzy(app: &mut App, f: &mut Fuzzy) {
    if let Some(id) = f.id.take() {
        crate::fuzzy::fuzzy_close(app.handle.state::<crate::fuzzy::Fuzzy>(), id);
    }
    let fz = app.handle.state::<crate::fuzzy::Fuzzy>();
    match crate::fuzzy::fuzzy_open(fz, f.root.clone(), f.dirs, app.settings.show_hidden, f.whole_disk, f.boosts.clone()) {
        Ok(id) => f.id = Some(id),
        Err(e) => app.error(e),
    }
    f.hits.clear();
    f.shown_query = None;
    f.last_ask = None;
    f.asking = false;
    f.held = None;
    f.scanning = true;
}

/// Asks for the matches of what is typed, on another thread: ranking a few hundred thousand
/// names takes long enough to be felt. One question at a time; the next follows the answer.
fn ask_fuzzy(app: &App, f: &mut Fuzzy) {
    let Some(id) = f.id else { return };
    let changed = f.shown_query.as_deref() != Some(&f.query);
    let due = f.last_ask.is_none_or(|t| t.elapsed().as_millis() >= 150);
    if f.asking || (!changed && !(f.scanning && due)) {
        return;
    }
    f.asking = true;
    let (handle, query) = (app.handle.clone(), f.query.clone());
    app.spawn(
        move || {
            let page = crate::fuzzy::fuzzy_query(handle.state::<crate::fuzzy::Fuzzy>(), id, query.clone(), FUZZY_LIMIT);
            (query, page)
        },
        move |app, (query, page)| {
            let f = app.dialogs.iter_mut().find_map(|d| match &mut d.kind {
                Kind::Fuzzy(f) if f.id == Some(id) => Some(f),
                _ => None,
            });
            let Some(f) = f else { return };
            f.asking = false;
            let Ok(p) = page else {
                f.id = None;
                return;
            };
            // The same question again, as names come in: the cursor stays on its file.
            let keep = (f.shown_query.as_ref() == Some(&query)).then(|| f.hits.get(f.cur).map(|h| h.path.clone())).flatten();
            f.hits = p.hits;
            f.matched = p.matched;
            f.total = p.total;
            f.scanning = p.scanning;
            f.capped = p.capped;
            f.cur = keep.and_then(|k| f.hits.iter().position(|h| h.path == k)).unwrap_or(0);
            f.shown_query = Some(query);
            f.last_ask = Some(std::time::Instant::now());
        },
    );
}

/// `text` with the matched characters bold and the folder part dimmed.
fn fuzzy_job(theme: &super::theme::Theme, marked: bool, text: &str, indices: &[u32]) -> LayoutJob {
    let chars: Vec<char> = text.chars().collect();
    let cut = chars[..chars.len().saturating_sub(1)].iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);
    let mut job = LayoutJob::default();
    let font = egui::FontId::proportional(13.0);
    if marked {
        job.append("● ", 0.0, egui::TextFormat::simple(font.clone(), theme.selected));
    }
    for (i, c) in chars.iter().enumerate() {
        let hit = indices.contains(&(i as u32));
        let color = if hit {
            theme.accent
        } else if i < cut {
            theme.muted
        } else {
            theme.text
        };
        let mut f = egui::TextFormat::simple(font.clone(), color);
        if hit {
            f.underline = egui::Stroke::new(1.0, theme.accent);
        }
        job.append(&c.to_string(), 0.0, f);
    }
    job
}

pub fn draw_fuzzy(app: &mut App, ui: &mut egui::Ui, f: &mut Fuzzy) -> Outcome {
    let theme = app.theme.clone();
    let hint =
        if f.dirs { "Type part of a folder path, e.g. “dev lib”" } else { "Type letters of the name, e.g. “qcmdrs” finds qommander/cmd.rs" };
    // Tab marks: taken before the text field would move the focus.
    let (tab, shift_tab) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, Key::Tab), i.consume_key(egui::Modifiers::SHIFT, Key::Tab)));
    let r = ui.add(egui::TextEdit::singleline(&mut f.query).hint_text(hint).desired_width(f32::INFINITY));
    if f.first || tab || shift_tab {
        r.request_focus();
        f.first = false;
    }
    let toggle_scope = ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, Key::D));
    if toggle_scope {
        f.whole_disk = !f.whole_disk;
        open_fuzzy(app, f);
    }
    ask_fuzzy(app, f);
    if f.scanning {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    let scope = if f.whole_disk { "the whole computer".to_string() } else { fmt::tilde(&f.root) };
    let count = format!(
        "{} of {}{}{}",
        fmt::thousands(f.matched as u64),
        fmt::thousands(f.total as u64),
        if f.scanning { " · still reading names…" } else { "" },
        if f.capped { " · stopped at the limit" } else { "" }
    );
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("In {scope}")).size(11.5).color(theme.muted));
        if ui.small_button(if f.whole_disk { "Search only this folder (Ctrl+D)" } else { "Search the whole computer (Ctrl+D)" }).clicked() {
            f.whole_disk = !f.whole_disk;
            open_fuzzy(app, f);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(count).size(11.5).color(theme.muted)));
    });
    let (down, up, pgdn, pgup, enter, alt_enter, ctrl_enter) = ui.input(|i| {
        (
            i.key_pressed(Key::ArrowDown),
            i.key_pressed(Key::ArrowUp),
            i.key_pressed(Key::PageDown),
            i.key_pressed(Key::PageUp),
            i.key_pressed(Key::Enter) && i.modifiers.is_none(),
            i.key_pressed(Key::Enter) && i.modifiers.alt,
            i.key_pressed(Key::Enter) && i.modifiers.ctrl,
        )
    });
    // Enter typed faster than the names are matched acts once the matches are those of what
    // was typed, not on those shown a moment before.
    let (enter, alt_enter, ctrl_enter) = if f.id.is_some() && f.shown_query.as_deref() != Some(&f.query) {
        if enter || alt_enter || ctrl_enter {
            f.held = Some((enter, alt_enter, ctrl_enter));
        }
        (false, false, false)
    } else {
        f.held.take().unwrap_or((enter, alt_enter, ctrl_enter))
    };
    let n = f.hits.len();
    let step: isize = if down {
        1
    } else if up {
        -1
    } else if pgdn {
        12
    } else if pgup {
        -12
    } else {
        0
    };
    if n > 0 && step != 0 {
        f.cur = (f.cur as isize + step).clamp(0, n as isize - 1) as usize;
    }
    if (tab || shift_tab)
        && let Some(h) = f.hits.get(f.cur)
    {
        if let Some(i) = f.marked.iter().position(|m| *m == h.path) {
            f.marked.remove(i);
        } else {
            f.marked.push(h.path.clone());
        }
        let s: isize = if shift_tab { -1 } else { 1 };
        f.cur = (f.cur as isize + s).clamp(0, n.max(1) as isize - 1) as usize;
    }
    ui.add_space(4.0);
    let mut picked: Option<usize> = None;
    egui::ScrollArea::vertical().max_height(400.0).min_scrolled_height(400.0).auto_shrink([false, false]).show(ui, |ui| {
        for (i, h) in f.hits.iter().enumerate() {
            let current = i == f.cur;
            let text = format!("{}{}", h.text, if h.is_dir && !h.text.ends_with('/') { "/" } else { "" });
            let job = fuzzy_job(&theme, f.marked.contains(&h.path), &text, &h.indices);
            let resp = ui.add(egui::Label::new(job).truncate().sense(egui::Sense::click()));
            if current {
                ui.painter().rect_stroke(
                    resp.rect.expand2(egui::vec2(4.0, 1.0)),
                    3.0,
                    egui::Stroke::new(1.0, theme.accent),
                    egui::StrokeKind::Inside,
                );
                if step != 0 || tab || shift_tab {
                    resp.scroll_to_me(None);
                }
            }
            if resp.clicked() {
                picked = Some(i);
            }
        }
        if f.hits.is_empty() && !f.scanning {
            ui.label(RichText::new("Nothing matches").color(theme.muted));
        }
    });
    ui.add_space(4.0);
    let what = if f.dirs { "opens the folder" } else { "goes to the file" };
    ui.label(
        RichText::new(format!(
            "Enter {what} · Ctrl+Enter {} · Tab marks · Alt+Enter puts the marked (or all) in a results panel · 'exact ^start !not, masks like *.wav",
            if f.dirs { "opens it in a new tab" } else { "opens it in its program" }
        ))
        .size(11.5)
        .color(theme.muted),
    );
    ui.add_space(6.0);
    let mut out = Outcome::Keep;
    let mut to_panel = alt_enter;
    ui.horizontal(|ui| {
        if ui.button("Results to panel").clicked() {
            to_panel = true;
        }
        if ui.button("Close").clicked() {
            out = Outcome::Close;
        }
    });
    if to_panel {
        let paths: Vec<String> = if f.marked.is_empty() { f.hits.iter().map(|h| h.path.clone()).collect() } else { f.marked.clone() };
        return Outcome::Then(Box::new(move |app| open_results(app, paths)));
    }
    if enter || ctrl_enter {
        picked = picked.or(Some(f.cur));
    }
    if let Some(i) = picked
        && let Some(h) = f.hits.get(i)
    {
        let (path, is_dir, dirs) = (h.path.clone(), h.is_dir, f.dirs);
        return Outcome::Then(Box::new(move |app| {
            let a = app.active;
            if is_dir || dirs {
                if ctrl_enter {
                    super::commands::add_tab(app);
                }
                app.load_dir(a, path, LoadOpts::default());
            } else if ctrl_enter {
                if let Err(e) = crate::system::open_path(path) {
                    app.error(e);
                }
            } else {
                let (dir, name) = (fmt::parent(&path), fmt::base_name(&path).to_string());
                app.load_dir(a, dir, LoadOpts { focus: Some(name), ..Default::default() });
            }
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "builds a real App: see ui/apptests.rs"]
    fn app_enter_waits_for_the_matches_of_what_was_typed() {
        use crate::ui::apptests::{Dir, app, pump, text};
        use crate::ui::dialogs;
        let ctx = egui::Context::default();
        let dir = Dir::new("fuzzy");
        dir.file("aaa.txt", "x");
        dir.file("zebra.txt", "x");
        let mut a = app(&ctx);
        a.active = 0;
        a.load_dir(0, text(&dir.0), LoadOpts::default());
        pump(&mut a);
        fuzzy_dialog(&mut a, false);
        let frame = |a: &mut App, key: Option<Key>| {
            let events = key.into_iter().map(|key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }).collect();
            let mut cmds = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| dialogs::draw(a, &ui.ctx().clone(), &mut cmds));
            out.textures_delta.clear();
        };
        // The matches for nothing typed: aaa.txt first.
        for _ in 0..3 {
            frame(&mut a, None);
            pump(&mut a);
        }
        // Typed and Enter at once: the matches shown are still the old ones.
        for d in &mut a.dialogs {
            if let Kind::Fuzzy(f) = &mut d.kind {
                f.query = "zeb".into();
            }
        }
        frame(&mut a, Some(Key::Enter));
        assert_eq!(a.dialogs.len(), 1, "waits");
        pump(&mut a);
        frame(&mut a, None);
        pump(&mut a);
        assert!(a.dialogs.is_empty());
        let t = a.tab();
        assert_eq!(t.rows().nth(t.cursor).map(|r| r.name.as_str()), Some("zebra.txt"));
    }

    #[test]
    fn common_folder() {
        assert_eq!(common_dir(&["/a/b/c.txt".into(), "/a/b/d/e.txt".into()]), "/a/b");
        assert_eq!(common_dir(&["/a/x".into(), "/b/y".into()]), "/");
        assert_eq!(common_dir(&["/a/b/c.txt".into()]), "/a/b");
    }
}

/// `text` in one line; when it is too wide, its start gives way to "…" (a path keeps its name).
fn start_ellipsis(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let g = ui.painter().layout_no_wrap(text.to_string(), font.clone(), color);
    if g.size().x <= width {
        return g;
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        let t: String = std::iter::once('…').chain(chars[mid..].iter().copied()).collect();
        if ui.painter().layout_no_wrap(t, font.clone(), color).size().x <= width {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let t: String = std::iter::once('…').chain(chars[lo..].iter().copied()).collect();
    ui.painter().layout_no_wrap(t, font, color)
}
