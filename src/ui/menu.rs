// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Pop-up menus as 0.39.0 draws them: the row and tab menus and Places. ↑↓ choose, Enter runs,
//! Esc closes, typing filters the entries, Delete removes one that can be removed (a favourite,
//! a saved server). A click outside closes the menu.

use super::App;
use super::commands::Cmd;
use eframe::egui::{self, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, pos2, vec2};
use std::rc::Rc;

pub type Act = Rc<dyn Fn(&mut App)>;

#[derive(Clone, Copy, PartialEq)]
pub enum Class {
    Normal,
    /// Muted label: not ready yet (a drive that isn't mounted).
    Off,
    /// Indented, small and muted: goes with the entry above (Eject, Disconnect).
    Sub,
}

pub struct Entry {
    pub label: String,
    /// The key, in small mono type on the right.
    pub key: String,
    /// Or what it is ("home", "mount", a path), small and muted on the right.
    pub kind: String,
    pub class: Class,
    pub tip: String,
    pub action: Act,
    pub delete: Option<Act>,
    /// A colour dot before the label (the file colour menu).
    pub swatch: Option<Color32>,
}

pub enum Line {
    Entry(Entry),
    Sep,
    Header(String),
}

pub struct Menu {
    pub lines: Vec<Line>,
    pub at: Pos2,
    /// The highlighted entry (an index into `lines`), moved with ↑↓.
    pub cur: Option<usize>,
    filter: String,
    /// The width when it opened, kept while filtering so the menu doesn't jump about.
    width: Option<f32>,
    size: Option<egui::Vec2>,
    /// Opened this frame: the click that opened it doesn't close it.
    fresh: bool,
    /// Opens upwards from `at` (over the command line).
    pub above: bool,
}

impl Menu {
    pub fn new(at: Pos2) -> Menu {
        Menu { lines: vec![], at, cur: None, filter: String::new(), width: None, size: None, fresh: true, above: false }
    }

    pub fn item(&mut self, label: &str, key: &str, action: impl Fn(&mut App) + 'static) -> &mut Entry {
        self.lines.push(Line::Entry(Entry {
            label: label.into(),
            key: key.into(),
            kind: String::new(),
            class: Class::Normal,
            tip: String::new(),
            action: Rc::new(action),
            delete: None,
            swatch: None,
        }));
        let Some(Line::Entry(e)) = self.lines.last_mut() else { unreachable!() };
        e
    }

    /// An entry that runs a command.
    pub fn cmd(&mut self, label: &str, key: &str, cmd: Cmd) -> &mut Entry {
        self.item(label, key, move |app| super::commands::run(app, cmd))
    }

    pub fn sep(&mut self) {
        self.lines.push(Line::Sep);
    }

    pub fn header(&mut self, text: &str) {
        self.lines.push(Line::Header(text.into()));
    }

    /// Highlights the first entry (for menus opened from the keyboard).
    pub fn first(mut self) -> Menu {
        self.cur = self.visible().into_iter().next();
        self
    }

    fn words(&self) -> Vec<String> {
        self.filter.to_lowercase().split_whitespace().map(str::to_string).collect()
    }

    /// The entries shown: all, or those matching the filter (a sub-entry goes with the one above).
    fn visible(&self) -> Vec<usize> {
        let words = self.words();
        let mut parent = true;
        let mut out = vec![];
        for (i, l) in self.lines.iter().enumerate() {
            let Line::Entry(e) = l else { continue };
            let show = if words.is_empty() {
                true
            } else if e.class == Class::Sub {
                parent
            } else {
                let text = format!("{} {}{}", e.label, e.key, e.kind).to_lowercase();
                words.iter().all(|w| text.contains(w))
            };
            if e.class != Class::Sub {
                parent = show;
            }
            if show {
                out.push(i);
            }
        }
        out
    }

    fn set_filter(&mut self, text: String) {
        self.filter = text;
        let filtering = !self.words().is_empty();
        self.cur = self.visible().into_iter().find(|&i| !filtering || !matches!(&self.lines[i], Line::Entry(e) if e.class == Class::Sub));
    }
}

/// Keys for the open menu, taken before the panels see them; runs what Enter or Delete chose.
pub fn handle_keys(app: &mut App, ctx: &egui::Context) {
    if let Some(act) = keys(app, ctx) {
        act(app);
    }
}

fn keys(app: &mut App, ctx: &egui::Context) -> Option<Act> {
    let m = app.menu.as_mut()?;
    let events = ctx.input(|i| i.events.clone());
    let mut run = None;
    let mut close = false;
    for ev in &events {
        match ev {
            egui::Event::Key { key, pressed: true, .. } => {
                let vis = m.visible();
                let step = match key {
                    Key::ArrowDown => 1,
                    Key::ArrowUp => -1,
                    _ => 0,
                };
                if step != 0 && !vis.is_empty() {
                    let at = m.cur.and_then(|c| vis.iter().position(|&i| i == c));
                    let n = vis.len() as isize;
                    let next = match at {
                        Some(p) => (p as isize + step).rem_euclid(n),
                        None if step > 0 => 0,
                        None => n - 1,
                    };
                    m.cur = Some(vis[next as usize]);
                    continue;
                }
                match key {
                    Key::Enter => {
                        if let Some(Line::Entry(e)) = m.cur.and_then(|c| m.lines.get(c)) {
                            run = Some(e.action.clone());
                            close = true;
                        }
                    }
                    Key::Escape => close = true,
                    Key::Delete => {
                        if let Some(Line::Entry(e)) = m.cur.and_then(|c| m.lines.get(c))
                            && let Some(d) = &e.delete
                        {
                            run = Some(d.clone());
                            close = true;
                        }
                    }
                    Key::Backspace if !m.filter.is_empty() => {
                        let mut f = m.filter.clone();
                        f.pop();
                        m.set_filter(f);
                    }
                    _ => {}
                }
            }
            egui::Event::Text(t) if !(m.filter.is_empty() && t == " ") => {
                let f = format!("{}{t}", m.filter);
                m.set_filter(f);
            }
            _ => {}
        }
    }
    // The menu has the keys: nothing else sees them this frame.
    ctx.input_mut(|i| {
        i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
        i.keys_down.clear();
    });
    if close {
        app.menu = None;
    }
    run
}

/// Draws the open menu, and runs what was picked.
pub fn draw(app: &mut App, ctx: &egui::Context) {
    if app.menu.is_none() {
        return;
    }
    let Some(m) = app.menu.as_mut() else { return };
    let theme = app.theme.clone();
    let screen = ctx.content_rect();
    // Kept inside the window, as 0.39.0 does: 6 px from its edges.
    let mut at = m.at;
    if m.above {
        // Its height is known after the first frame, drawn out of sight.
        at.y = m.size.map_or(screen.max.y + 50.0, |s| m.at.y - s.y - 4.0);
        if m.size.is_none() {
            ctx.request_repaint();
        }
    }
    if let Some(size) = m.size {
        at.x = at.x.min(screen.max.x - size.x - 6.0).max(screen.min.x + 6.0);
        at.y = at.y.min(screen.max.y - size.y - 6.0).max(screen.min.y + 6.0);
    }
    let visible = m.visible();
    let filtering = !m.words().is_empty();
    let mut picked: Option<Act> = None;
    let mut hovered_any = false;
    let area = egui::Area::new(egui::Id::unique("qommander-menu")).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
        super::widgets::menu_frame(&theme).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let max_h = screen.height() - 12.0 - 10.0;
            let content_h: f32 = m
                .lines
                .iter()
                .enumerate()
                .map(|(i, l)| match l {
                    Line::Sep if !filtering => 9.0,
                    Line::Header(_) if !filtering => 19.0,
                    Line::Entry(_) if visible.contains(&i) => 26.0,
                    _ => 0.0,
                })
                .sum::<f32>()
                + if m.filter.is_empty() { 0.0 } else { 27.0 };
            let h = content_h.min(max_h);
            egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h).show(ui, |ui| {
                // The width: the widest entry, at least 200 px with the frame.
                let width = *m.width.get_or_insert_with(|| {
                    let mut w: f32 = 192.0;
                    for l in &m.lines {
                        if let Line::Entry(e) = l {
                            w = w.max(entry_width(ui, e));
                        }
                    }
                    w
                });
                ui.set_width(width);
                if !m.filter.is_empty() {
                    let text = if visible.is_empty() { format!("Filter: {} (nothing matches)", m.filter) } else { format!("Filter: {}", m.filter) };
                    let (r, _) = ui.allocate_exact_size(vec2(width, 23.0), Sense::hover());
                    ui.painter().text(pos2(r.min.x + 10.0, r.center().y - 0.5), egui::Align2::LEFT_CENTER, text, FontId::proportional(12.0), theme.accent);
                    ui.painter().hline(r.x_range(), r.max.y - 0.5, Stroke::new(1.0, theme.border));
                    ui.add_space(4.0);
                }
                for (i, l) in m.lines.iter().enumerate() {
                    match l {
                        Line::Sep if !filtering => {
                            let (r, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
                            ui.painter().hline((r.min.x + 2.0)..=(r.max.x - 2.0), r.center().y, Stroke::new(1.0, theme.border));
                        }
                        Line::Header(h) if !filtering => {
                            let (r, _) = ui.allocate_exact_size(vec2(width, 19.0), Sense::hover());
                            let job = spaced(&h.to_uppercase(), theme.muted);
                            let g = ui.painter().layout_job(job);
                            ui.painter().galley(pos2(r.min.x + 10.0, r.center().y - g.size().y / 2.0), g, theme.muted);
                        }
                        Line::Entry(e) if visible.contains(&i) => {
                            let (r, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
                            let resp = if e.tip.is_empty() { resp } else { resp.on_hover_text(&e.tip) };
                            let hot = resp.hovered() || m.cur == Some(i);
                            hovered_any |= resp.hovered();
                            paint_entry(ui, r, e, hot, &theme);
                            if resp.clicked() {
                                picked = Some(e.action.clone());
                            }
                        }
                        _ => {}
                    }
                }
            });
        });
    });
    m.size = Some(area.response.rect.size());
    let fresh = std::mem::take(&mut m.fresh);
    // A click elsewhere closes the menu (and still does what it does there).
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p)));
    if picked.is_some() || (outside && !fresh) {
        app.menu = None;
    }
    if let Some(act) = picked {
        act(app);
    }
}

fn spaced(text: &str, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(text, 0.0, egui::TextFormat { font_id: super::fonts::semibold_at(11.0), color, extra_letter_spacing: 0.55, ..Default::default() });
    job
}

fn entry_width(ui: &egui::Ui, e: &Entry) -> f32 {
    let p = ui.painter();
    let (font, pad) = if e.class == Class::Sub { (FontId::proportional(12.0), 28.0) } else { (FontId::proportional(13.0), 10.0) };
    let lw = p.layout_no_wrap(e.label.clone(), font, Color32::WHITE).size().x;
    let rw = if !e.key.is_empty() {
        p.layout_no_wrap(e.key.clone(), FontId::monospace(11.0), Color32::WHITE).size().x + 8.0
    } else if !e.kind.is_empty() {
        p.layout_no_wrap(e.kind.clone(), FontId::proportional(11.0), Color32::WHITE).size().x
    } else {
        0.0
    };
    let dot = if e.swatch.is_some() { 20.0 } else { 0.0 };
    pad + dot + lw + if rw > 0.0 { 18.0 + rw } else { 0.0 } + 10.0
}

fn paint_entry(ui: &egui::Ui, r: Rect, e: &Entry, hot: bool, theme: &super::theme::Theme) {
    let p = ui.painter();
    if hot {
        p.rect_filled(r, 5.0, super::style::accent_soft(theme));
    }
    let cy = r.center().y;
    let (font, x, color) = match e.class {
        Class::Sub => (FontId::proportional(12.0), r.min.x + 28.0, if hot { theme.text } else { theme.muted }),
        Class::Off => (FontId::proportional(13.0), r.min.x + 10.0, theme.muted),
        Class::Normal => (FontId::proportional(13.0), r.min.x + 10.0, theme.text),
    };
    // A 12 px dot, 8 px before the label.
    let x = match e.swatch {
        Some(c) => {
            p.circle_filled(pos2(x + 6.0, cy), 6.0, c);
            x + 20.0
        }
        None => x,
    };
    let g = p.layout_no_wrap(e.label.clone(), font, color);
    p.galley(pos2(x, cy - g.size().y / 2.0), g, color);
    if !e.key.is_empty() {
        let g = p.layout_no_wrap(e.key.clone(), FontId::monospace(11.0), theme.muted);
        p.galley(pos2(r.max.x - 14.0 - g.size().x, cy - g.size().y / 2.0), g, theme.muted);
    } else if !e.kind.is_empty() {
        let g = p.layout_no_wrap(e.kind.clone(), FontId::proportional(11.0), theme.muted);
        p.galley(pos2(r.max.x - 10.0 - g.size().x, cy - g.size().y / 2.0), g, theme.muted);
    }
}

/// Places (☰, Ctrl+D) for panel `pi`: favourites, the folders and drives, servers, Proton Drive.
pub fn places(app: &mut App, pi: usize, at: Pos2, from_keys: bool) {
    let mut m = Menu::new(at);
    let go = move |path: String| {
        move |app: &mut App| {
            app.set_active(pi);
            app.load_dir(pi, path.clone(), super::LoadOpts::default());
        }
    };
    for f in &app.settings.favourites {
        let at = super::fmt::tilde(&f.path);
        let n = at.chars().count();
        let kind = if n > 48 { format!("…{}", at.chars().skip(n - 47).collect::<String>()) } else { at };
        let path = f.path.clone();
        let e = m.item(&format!("★ {}", f.name), "", go(f.path.clone()));
        e.kind = kind;
        e.delete = Some(Rc::new(move |app: &mut App| {
            app.settings.favourites.retain(|f| f.path != path);
            app.save_soon();
            let at = app.menu_anchor(pi, true);
            places(app, pi, at, true);
        }));
    }
    let here = app.panes[pi].tab().path.clone();
    let fav = app.settings.favourites.iter().any(|f| f.path == here);
    m.item(if fav { "Remove this folder from favourites" } else { "Add this folder to favourites…" }, "Ctrl+B", move |app| {
        app.set_active(pi);
        super::commands::run(app, Cmd::Favourite);
    });
    m.sep();
    let mut last: Option<char> = None;
    for p in crate::system::list_places() {
        // "File System" (/) heads the folders; the other drives get a group of their own.
        let group = if p.kind == "bookmark" {
            'b'
        } else if (p.kind == "drive" && p.path != "/") || p.kind == "volume" {
            'd'
        } else {
            'f'
        };
        if last.is_some() && last != Some(group) {
            m.sep();
        }
        if group == 'd' && last != Some('d') {
            m.header("Drives");
        }
        last = Some(group);
        if p.kind == "volume" {
            let label = format!("{} {}", if p.encrypted { "🔒" } else { "○" }, p.name);
            let place = p.clone();
            let e = m.item(&label, "", move |app| mount(app, pi, place.clone()));
            e.kind = format!("{} · {}", p.detail, if p.encrypted { "locked, Enter unlocks" } else { "not mounted, Enter mounts" });
            e.class = Class::Off;
            e.tip = p.device.clone().unwrap_or_default();
            continue;
        }
        if p.kind == "drive" && p.path != "/" {
            let e = m.item(&format!("● {}", p.name), "", go(p.path.clone()));
            e.kind = if p.detail.is_empty() { p.path.clone() } else { p.detail.clone() };
            e.tip = match &p.device {
                Some(d) => format!("{} ({d})", p.path),
                None => p.path.clone(),
            };
            if p.device.is_some() {
                let place = p.clone();
                let label = if p.removable { "⏏ Eject (safe to unplug after)" } else { "⏏ Unmount" };
                m.item(label, "", move |app| eject(app, place.clone())).class = Class::Sub;
            }
            continue;
        }
        let kind = match p.kind {
            "drive" => p.path.clone(),
            "home" => "home".into(),
            "trash" => "trash".into(),
            "bookmark" => "bookmark".into(),
            _ => String::new(),
        };
        m.item(&p.name, "", go(p.path.clone())).kind = kind;
    }
    super::servers::place_lines(app, &mut m, pi);
    app.menu = Some(if from_keys { m.first() } else { m });
}

/// Mounts a drive (asking for the passphrase of a locked one), then opens it in panel `pi`.
fn mount(app: &mut App, pi: usize, place: crate::system::Place) {
    let Some(device) = place.device.clone() else { return };
    let name = place.name.clone();
    let then = move |app: &mut App, r: Result<String, String>| match r {
        Ok(path) => {
            app.set_active(pi);
            app.load_dir(pi, path, super::LoadOpts::default());
        }
        Err(e) => app.error(e),
    };
    if place.encrypted {
        let d = super::dialogs::Dialog::ask_secret(&format!("Unlock {name}"), &format!("Passphrase for {device}"), move |app, pass| {
            app.toast(format!("Unlocking {name}…"));
            let dev = device.clone();
            app.spawn(
                move || crate::system::unlock_volume(dev, pass).and_then(crate::system::mount_volume),
                then,
            );
        });
        app.dialogs.push(d);
        return;
    }
    app.toast(format!("Mounting {name}…"));
    app.spawn(move || crate::system::mount_volume(device), then);
}

/// Unmounts (and for a USB stick or card, powers off) a drive. Panels inside it go home first.
fn eject(app: &mut App, place: crate::system::Place) {
    let Some(device) = place.device.clone() else { return };
    let inside = |p: &str| p == place.path || p.starts_with(&format!("{}/", place.path));
    for pi in 0..2 {
        if inside(&app.panes[pi].tab().path) {
            app.load_dir(pi, "~".into(), super::LoadOpts::default());
        }
    }
    let msg = if place.removable { format!("{} can be removed safely", place.name) } else { format!("Unmounted {}", place.name) };
    app.spawn(
        move || crate::system::eject_volume(device),
        move |app, r| match r {
            Ok(()) => app.toast(msg.clone()),
            Err(e) => app.error(e),
        },
    );
}
