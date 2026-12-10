// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Preferences (Ctrl+,), laid out as the web window's: sections listed on the left, changes
//! applied at once, Cancel puts back what was there when the dialog opened.

use super::dialogs::{Dialog, Kind, Outcome};
use super::settings::Settings;
use super::style::{self, accent_soft};
use super::theme::Theme;
use super::widgets::{self, OFF};
use super::{App, fonts};
use eframe::egui::{self, Color32, FontId, Key, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const SECTIONS: [&str; 6] = ["Appearance", "Effects", "File list", "File colours", "Copy & move", "Programs"];
/// The section shown last, opened again next time.
static SECTION: AtomicUsize = AtomicUsize::new(0);

pub(super) const CONFLICTS: [(&str, &str); 5] = [
    ("older", "Overwrite older"),
    ("skip", "Skip existing"),
    ("overwrite", "Overwrite all"),
    ("rename", "Keep both (rename new)"),
    ("resume", "Resume (skip complete files, continue partial ones)"),
];
pub(super) const VERIFY: [(&str, &str); 4] = [("", "Off"), ("xxh3", "xxHash3 (fast)"), ("sha256", "SHA-256"), ("blake3", "BLAKE3")];
const PACK_INTO: [(&str, &str); 2] = [("other", "The other panel"), ("same", "This panel (next to the files)")];
const CURSOR_WIDTHS: [(&str, &str); 4] = [("1", "1 px"), ("1.5", "1.5 px"), ("2", "2 px"), ("3", "3 px")];
pub(super) const PROTON_MISSING: &str = "Proton Drive needs Proton’s proton-drive program. Download it from Proton, put it in ~/.local/bin (or choose it in Preferences → Programs), and sign in with “proton-drive auth login”.";
/// Settings kept in `rest` that Cancel puts back.
const REST_KEYS: [&str; 6] = ["cursorPhase", "phaseSpeed", "cursorWidth", "translucent", "opacity", "protonCli"];

pub struct Prefs {
    section: usize,
    original: Box<Settings>,
    /// The theme the list's cursor is on (a theme that can't be used is not applied).
    at: String,
    scroll: bool,
    terminal_default: Option<String>,
    proton_found: Option<String>,
    /// When the Proton program's name was last typed: it is looked for 0.4 s later.
    proton_typed: Option<Instant>,
}

pub fn dialog(app: &mut App) -> Dialog {
    let prefs = Prefs {
        section: SECTION.load(Ordering::Relaxed).min(SECTIONS.len() - 1),
        original: Box::new(app.settings.clone()),
        at: app.settings.theme.clone(),
        scroll: true,
        terminal_default: None,
        proton_found: None,
        proton_typed: None,
    };
    app.spawn(crate::system::default_terminal, |app, t| {
        if let Some(p) = prefs_of(app) {
            p.terminal_default = t;
        }
    });
    look_for_proton(app);
    Dialog { title: "Preferences".into(), kind: Kind::Preferences(Box::new(prefs)) }
}

fn prefs_of(app: &mut App) -> Option<&mut Prefs> {
    app.dialogs.iter_mut().find_map(|d| match &mut d.kind {
        Kind::Preferences(p) => Some(&mut **p),
        _ => None,
    })
}

fn look_for_proton(app: &mut App) {
    let cli = rest_str(app, "protonCli").trim().to_string();
    app.spawn(
        move || {
            let s = crate::proton::proton_status(Some(cli), true);
            match (s.installed, s.path) {
                (true, Some(path)) => format!("Found {path}{}", s.version.map(|v| format!(" ({v})")).unwrap_or_default()),
                _ => PROTON_MISSING.to_string(),
            }
        },
        |app, text| {
            if let Some(p) = prefs_of(app) {
                p.proton_found = Some(text);
            }
        },
    );
}

fn rest_bool(app: &App, key: &str, default: bool) -> bool {
    app.settings.rest.get(key).and_then(Value::as_bool).unwrap_or(default)
}
fn rest_f32(app: &App, key: &str, default: f32) -> f32 {
    app.settings.rest.get(key).and_then(Value::as_f64).map_or(default, |v| v as f32)
}
fn rest_str(app: &App, key: &str) -> String {
    app.settings.rest.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}
fn set_rest(app: &mut App, key: &str, v: impl Into<Value>) {
    app.settings.rest.insert(key.into(), v.into());
    app.save_soon();
}

/// The dialog's size: the stylesheet's wide dialog, min(1100 px, 92 %) × 86 % of the window.
pub fn size(ctx: &egui::Context) -> egui::Vec2 {
    let screen = ctx.content_rect().size();
    vec2(1100.0f32.min(screen.x * 0.92), screen.y * 0.86)
}

pub fn show(app: &mut App, ui: &mut Ui, p: &mut Prefs) -> Outcome {
    let theme = app.theme.clone();
    let body_h = (ui.available_height() - 40.0).max(100.0);
    let mut outcome = Outcome::Keep;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        nav(ui, p, &theme, body_h);
        ui.add_space(16.0);
        let w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(w, body_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_min_size(vec2(w, body_h));
            ui.set_max_width(w);
            ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
            outcome = match p.section {
                0 => appearance(app, ui, p, &theme),
                1 => effects(app, ui, &theme),
                2 => file_list(app, ui, &theme),
                3 => file_colours(app, ui, &theme),
                4 => transfer(app, ui, &theme),
                _ => programs(app, ui, p, &theme),
            };
        });
    });
    ui.add_space(10.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if ui.add(egui::Button::new("Close").with_class(style::PRIMARY)).clicked() {
            outcome = Outcome::Close;
        }
        if ui.button("Cancel").clicked() {
            cancel(app, &p.original);
            outcome = Outcome::Close;
        }
    });
    if matches!(outcome, Outcome::Keep) {
        if p.proton_typed.is_some_and(|t| t.elapsed().as_secs_f32() > 0.4) {
            p.proton_typed = None;
            look_for_proton(app);
        } else if p.proton_typed.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    outcome
}

use egui::class::HasClasses;

/// Puts back what was there when the dialog opened.
fn cancel(app: &mut App, o: &Settings) {
    if app.settings.theme != o.theme {
        app.set_theme(&o.theme.clone());
    }
    if (app.settings.zoom - o.zoom).abs() > 1e-3 {
        app.settings.zoom = o.zoom;
        app.ctx.set_zoom_factor(o.zoom);
    }
    let s = &mut app.settings;
    let relist = s.show_hidden != o.show_hidden || s.ext_in_name != o.ext_in_name;
    s.show_hidden = o.show_hidden;
    s.ext_in_name = o.ext_in_name;
    s.conflict = o.conflict.clone();
    s.verify = o.verify.clone();
    s.pack_into = o.pack_into.clone();
    s.terminal = o.terminal.clone();
    s.mkdir_enter = o.mkdir_enter;
    s.space_plays = o.space_plays;
    s.syntax_colors = o.syntax_colors;
    s.line_numbers = o.line_numbers;
    for k in REST_KEYS {
        match o.rest.get(k) {
            Some(v) => s.rest.insert(k.into(), v.clone()),
            None => s.rest.remove(k),
        };
    }
    let cli = s.rest.get("protonCli").and_then(Value::as_str).map(str::to_string);
    crate::proton::proton_status(cli, false);
    app.save_soon();
    if relist {
        app.refresh_all();
    }
}

fn nav(ui: &mut Ui, p: &mut Prefs, theme: &Theme, h: f32) {
    let (col, _) = ui.allocate_exact_size(vec2(150.0, h), Sense::hover());
    let painter = ui.painter();
    painter.vline(col.max.x - 0.5, col.y_range(), Stroke::new(1.0, theme.border));
    let mut y = col.min.y;
    for (i, name) in SECTIONS.iter().enumerate() {
        let r = Rect::from_min_size(pos2(col.min.x, y), vec2(137.0, 32.0));
        let resp = ui.interact(r, egui::Id::unique(("pref-nav", i)), Sense::click());
        if resp.clicked() && p.section != i {
            p.section = i;
            p.scroll = true;
            SECTION.store(i, Ordering::Relaxed);
        }
        let current = p.section == i;
        if current {
            ui.painter().rect_filled(r, 5.0, accent_soft(theme));
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 5.0, theme.hover);
        }
        let font = if current { fonts::semibold_at(13.0) } else { FontId::proportional(13.0) };
        ui.painter().text(pos2(r.min.x + 11.0, r.center().y), egui::Align2::LEFT_CENTER, *name, font, theme.text);
        y += 34.0;
    }
}

fn hint(ui: &mut Ui, text: &str, theme: &Theme) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(12.0).color(theme.muted)).wrap());
}

/// A hint with `code` pieces in the monospaced font.
fn hint_code(ui: &mut Ui, parts: &[(&str, bool)], theme: &Theme) {
    let mut job = egui::text::LayoutJob::default();
    for (text, code) in parts {
        let (font, color) = if *code { (FontId::monospace(12.5), theme.text) } else { (FontId::proportional(12.0), theme.muted) };
        job.append(text, 0.0, egui::TextFormat { font_id: font, color, line_height: Some(17.0), ..Default::default() });
    }
    job.wrap.max_width = ui.available_width();
    ui.add(egui::Label::new(job).wrap());
}

fn muted(theme: &Theme, text: &str, on: bool) -> egui::RichText {
    egui::RichText::new(text).size(12.0).color(if on { theme.muted } else { theme.muted.gamma_multiply(OFF) })
}

// ── Appearance ─────────────────────────────────────────────────────────

struct Entry {
    id: String,
    name: String,
    group: &'static str,
    fav: bool,
    bad: bool,
}

fn entries(app: &App) -> Vec<Entry> {
    let favs = &app.settings.theme_favs;
    let built = super::builtin_themes::BUILT_IN.iter().filter(|t| t.0 != "system-light").map(|t| {
        let name = if t.0 == "system" { "System (Mint light or dark)" } else { t.1 };
        (t.0.to_string(), name.to_string(), "Themes", false)
    });
    let user = app.themes.user.iter().map(|t| {
        let name = if t.error.is_some() { format!("{} (can’t be used)", t.name) } else { t.name.clone() };
        (t.id.clone(), name, if t.credit.is_some() { "More themes" } else { "Your themes" }, t.error.is_some())
    });
    let mut built: Vec<_> = built.collect();
    // The web window's order.
    const ORDER: [&str; 11] = ["system", "dracula", "catppuccin-mocha", "catppuccin-latte", "tokyo-night", "gruvbox-dark", "one-dark-pro", "rose-pine", "kanagawa", "everforest-dark", "solarized-dark"];
    built.sort_by_key(|t| ORDER.iter().position(|o| *o == t.0).unwrap_or(ORDER.len()));
    let all: Vec<_> = built.into_iter().chain(user).collect();
    let fav = all.iter().filter(|t| favs.contains(&t.0)).map(|t| Entry { id: t.0.clone(), name: t.1.clone(), group: "Favourites", fav: true, bad: t.3 });
    let rest = all.iter().filter(|t| !favs.contains(&t.0)).map(|t| Entry { id: t.0.clone(), name: t.1.clone(), group: t.2, fav: false, bad: t.3 });
    fav.chain(rest).collect()
}

fn toggle_fav(app: &mut App, id: &str) {
    let f = &mut app.settings.theme_favs;
    if let Some(i) = f.iter().position(|x| x == id) {
        f.remove(i);
    } else {
        f.push(id.to_string());
    }
    app.save_soon();
}

fn pick(app: &mut App, p: &mut Prefs, e: &Entry) {
    p.at = e.id.clone();
    p.scroll = true;
    if !e.bad {
        app.set_theme(&e.id);
    }
}

fn appearance(app: &mut App, ui: &mut Ui, p: &mut Prefs, theme: &Theme) -> Outcome {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(egui::RichText::new("Zoom").font(fonts::semibold_at(13.0)));
        ui.add_space(6.0);
        let b = |ui: &mut Ui, t: &str, tip: &str| ui.add(egui::Button::new(t).min_size(vec2(30.0, 26.0)).with_class(style::FRAMED)).on_hover_text(tip).clicked();
        if b(ui, "−", "Zoom out (Ctrl+−)") {
            super::commands::step_zoom(app, -1);
        }
        ui.add_space(4.0);
        ui.label(format!("{}%", (app.settings.zoom * 100.0).round()));
        ui.add_space(4.0);
        if b(ui, "+", "Zoom in (Ctrl++)") {
            super::commands::step_zoom(app, 1);
        }
        if b(ui, "Reset", "Actual size (Ctrl+0)") {
            super::commands::step_zoom(app, 0);
        }
    });
    let all = entries(app);
    if !all.iter().any(|e| e.id == p.at) {
        p.at = app.settings.theme.clone();
    }
    keys(app, ui, p, &all);
    let list_h = 420.0f32.min(ui.available_height() - 140.0).max(120.0);
    let w = ui.available_width();
    let (area, _) = ui.allocate_exact_size(vec2(w, list_h), Sense::hover());
    let list = Rect::from_min_size(area.min, vec2(260.0, list_h));
    let side = Rect::from_min_max(pos2(list.max.x + 14.0, area.min.y), pos2(area.max.x, area.max.y));
    theme_list(app, ui, p, theme, list, &all);
    let preview_h = preview(ui, side, &app.theme);
    if let Some(u) = app.themes.user.iter().find(|t| t.id == p.at) {
        let r = Rect::from_min_max(pos2(side.min.x, side.min.y + preview_h + 10.0), side.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        child.spacing_mut().item_spacing.y = 6.0;
        let from = u.credit.clone().unwrap_or_else(|| u.file.clone());
        child.add(egui::Label::new(egui::RichText::new(from).size(12.0).color(theme.muted)).wrap());
        if let Some(e) = &u.error {
            child.add(egui::Label::new(egui::RichText::new(e).size(12.0).color(theme.danger)).wrap());
        } else {
            for n in &u.notes {
                child.add(egui::Label::new(egui::RichText::new(n).size(12.0).color(theme.text)).wrap());
            }
        }
    }
    let mut outcome = Outcome::Keep;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if ui.button("Save current theme as…").clicked() {
            let name = format!("{} (mine)", if app.theme.name.is_empty() { "My theme" } else { &app.theme.name });
            app.dialogs.push(Dialog::ask("Save current theme as", "Name of the new theme", &name, save_theme));
        }
        if ui.button("Open themes folder").clicked() {
            match crate::themes::open_themes_folder() {
                Ok(dir) => {
                    let _ = crate::system::open_path(dir);
                }
                Err(e) => app.error(e),
            }
        }
    });
    ui.add_space(6.0);
    hint(
        ui,
        "↑ ↓ or a click changes the theme at once; F or ☆ makes it a favourite, at the top of the list. Your own themes are TOML files, or kitty terminal themes (.conf), in ~/.config/qommander/themes; a saved change shows at once. The user guide (Shift+F1) describes the format. Built-in palettes from P12 Librarian; theme credits in THIRD-PARTY-NOTICES.md.",
        theme,
    );
    let _ = &mut outcome;
    outcome
}

fn save_theme(app: &mut App, name: String) {
    let name = name.trim().to_string();
    if name.is_empty() {
        return;
    }
    match crate::themes::save_theme(name.clone(), app.theme.dark, app.theme.vars()) {
        Ok(id) => {
            app.reload_themes();
            app.set_theme(&id);
            if let Some(p) = prefs_of(app) {
                p.at = id.clone();
                p.scroll = true;
            }
            let file = app.themes.user.iter().find(|t| t.id == id).map_or(name, |t| t.file.clone());
            app.toast(format!("Saved as {file}: edit it, and the colours change as you save."));
        }
        Err(e) => app.error(e),
    }
}

/// The list's keys: they work while no text field has the keyboard.
fn keys(app: &mut App, ui: &Ui, p: &mut Prefs, all: &[Entry]) {
    if all.is_empty() || ui.ctx().memory(|m| m.focused().is_some()) || egui::Popup::is_any_open(ui.ctx()) {
        return;
    }
    let i = all.iter().position(|e| e.id == p.at).unwrap_or(0) as isize;
    let page = 16;
    let (to, fav) = ui.input_mut(|inp| {
        let mut to = None;
        for (k, j) in [(Key::ArrowDown, i + 1), (Key::ArrowUp, i - 1), (Key::Home, 0), (Key::End, all.len() as isize - 1), (Key::PageDown, i + page), (Key::PageUp, i - page)] {
            if inp.consume_key(egui::Modifiers::NONE, k) {
                to = Some(j);
            }
        }
        let fav = inp.consume_key(egui::Modifiers::NONE, Key::F) || inp.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "*"));
        (to, fav)
    });
    if fav {
        let id = all[i as usize].id.clone();
        toggle_fav(app, &id);
        p.scroll = true;
    } else if let Some(j) = to {
        pick(app, p, &all[j.clamp(0, all.len() as isize - 1) as usize]);
    }
}

fn theme_list(app: &mut App, ui: &mut Ui, p: &mut Prefs, theme: &Theme, r: Rect, all: &[Entry]) {
    let painter = ui.painter();
    painter.rect_filled(r.expand(2.0), 8.0, accent_soft(theme));
    painter.rect_filled(r, 6.0, theme.pane);
    painter.rect_stroke(r, 6.0, Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
    let inner = r.shrink(5.0);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    let has_favs = all.first().is_some_and(|e| e.fav);
    let mut clicked: Option<(usize, bool)> = None;
    let scroll = std::mem::take(&mut p.scroll);
    egui::ScrollArea::vertical().id_salt("theme-list").auto_shrink([false, false]).max_height(inner.height()).show(&mut child, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let w = ui.available_width();
        for (i, e) in all.iter().enumerate() {
            let new_group = i == 0 || all[i - 1].group != e.group;
            let mut head_rect = None;
            if new_group && (e.group != "Themes" || has_favs) {
                let (hr, _) = ui.allocate_exact_size(vec2(w, 23.0), Sense::hover());
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &e.group.to_uppercase(),
                    0.0,
                    egui::TextFormat { font_id: FontId::proportional(11.0), color: theme.muted, extra_letter_spacing: 0.44, ..Default::default() },
                );
                let g = ui.painter().layout_job(job);
                ui.painter().galley(pos2(hr.min.x + 8.0, hr.max.y - 2.0 - g.size().y), g, theme.muted);
                head_rect = Some(hr);
            }
            let (row, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
            let on = e.id == p.at;
            let star = Rect::from_min_max(pos2(row.max.x - 26.0, row.min.y), row.max);
            let star_hover = resp.hover_pos().is_some_and(|h| star.contains(h));
            if on {
                ui.painter().rect_filled(row, 4.0, theme.accent);
            } else if resp.hovered() {
                ui.painter().rect_filled(row, 4.0, theme.hover);
            }
            let color = if on { theme.on_accent } else if e.bad { theme.muted } else { theme.text };
            let name = ui.painter().layout(e.name.clone(), FontId::proportional(13.0), color, f32::INFINITY);
            ui.painter().with_clip_rect(row.with_max_x(star.min.x)).galley(pos2(row.min.x + 8.0, row.center().y - name.size().y / 2.0), name, color);
            let star_alpha = if e.fav || star_hover { 1.0 } else if on || resp.hovered() { 0.55 } else { 0.0 };
            if star_alpha > 0.0 {
                let c = if e.fav && !on { theme.selected } else { color };
                let glyph = if e.fav { "★" } else { "☆" };
                ui.painter().text(pos2(star.center().x, row.center().y), egui::Align2::CENTER_CENTER, glyph, FontId::proportional(13.0), c.gamma_multiply(star_alpha));
            }
            if resp.clicked() {
                clicked = Some((i, star_hover));
            }
            if on && scroll {
                let target = head_rect.map_or(row, |h| h.union(row));
                ui.scroll_to_rect(target, None);
            }
        }
    });
    if let Some((i, star)) = clicked {
        if star {
            toggle_fav(app, &all[i].id.clone());
        } else {
            pick(app, p, &all[i]);
        }
    }
}

/// A small panel in the theme's colours, since the dialog covers the real ones. Returns its height.
fn preview(ui: &mut Ui, r: Rect, t: &Theme) -> f32 {
    let h = 409.0;
    let r = Rect::from_min_size(r.min, vec2(r.width(), h));
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 6.0, t.bg);
    p.rect_stroke(r, 6.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    let x0 = r.min.x + 7.0;
    let x1 = r.max.x - 7.0;
    let mut y = r.min.y + 7.0;
    let f12 = FontId::proportional(12.0);
    let text = |at: egui::Pos2, s: &str, font: FontId, c: Color32| p.text(at, egui::Align2::LEFT_CENTER, s, font, c);
    // Tabs.
    let tab_w = p.layout_no_wrap("Projects".into(), f12.clone(), t.text).size().x + 20.0;
    p.rect_filled(Rect::from_min_size(pos2(x0, y), vec2(tab_w, 20.0)), egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, t.pane);
    text(pos2(x0 + 10.0, y + 10.0), "Projects", f12.clone(), t.text);
    text(pos2(x0 + tab_w + 12.0, y + 10.0), "Music", f12.clone(), t.muted);
    y += 20.0;
    // Path.
    let path = Rect::from_min_max(pos2(x0, y), pos2(x1, y + 22.0));
    p.rect_filled(path, 4.0, t.pane);
    p.rect_stroke(path, 4.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    text(pos2(x0 + 9.0, y + 11.0), "~/Projects", f12.clone(), t.text);
    y += 26.0;
    // Columns: 1fr 44 64 84, gap 6, padded 8.
    let (cx0, cx1) = (x0 + 8.0, x1 - 8.0);
    let date_x = cx1 - 84.0;
    let size_r = date_x - 6.0;
    let ext_x = size_r - 64.0 - 6.0 - 44.0;
    let head = Rect::from_min_max(pos2(x0, y), pos2(x1, y + 20.0));
    p.rect_filled(head, 3.0, t.alt);
    text(pos2(cx0, y + 10.0), "Name ▲", f12.clone(), t.accent);
    text(pos2(ext_x, y + 10.0), "Ext", f12.clone(), t.muted);
    p.text(pos2(size_r, y + 10.0), egui::Align2::RIGHT_CENTER, "Size", f12.clone(), t.muted);
    text(pos2(date_x, y + 10.0), "Modified", f12.clone(), t.muted);
    y += 20.0;
    // (kind, name, ext, size, date, file colour): kind 0 up, 1 dir, 2 cursor dir, 3 selected, 4 coloured, 5 link, 6 plain.
    let rows: [(u8, &str, &str, &str, &str, usize); 10] = [
        (0, "..", "", "", "", 0),
        (1, "website", "", "<DIR>", "2026-12-01", 0),
        (2, "sample-tools", "", "<DIR>", "2026-12-08", 0),
        (3, "mix-final", "wav", "48 MB", "2026-12-06", 0),
        (3, "mix-draft", "wav", "47 MB", "2026-12-05", 0),
        (4, "mint-22.3", "iso", "2.9 GB", "2026-11-20", 1),
        (4, "cover", "jpg", "1.2 MB", "2026-11-18", 5),
        (4, "backup", "zip", "310 MB", "2026-11-02", 0),
        (5, "latest → v0.38.0", "", "link", "2026-12-08", 0),
        (6, "notes", "md", "6 KB", "2026-10-30", 0),
    ];
    for (kind, name, ext, size, date, fc) in rows {
        let row = Rect::from_min_max(pos2(x0, y), pos2(x1, y + 21.0));
        p.rect_filled(row, 0.0, t.pane);
        if kind == 2 {
            p.rect_filled(row, 3.0, accent_soft(t));
            p.rect_stroke(row, 3.0, Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        }
        let cy = y + 10.5;
        let fcol = t.palette[fc];
        let (name_c, name_f, ext_c) = match kind {
            0..=2 => (t.text, fonts::medium_at(12.0), t.muted),
            3 => (t.selected, fonts::semibold_at(12.0), t.selected),
            4 => (fcol, f12.clone(), fcol),
            5 => (t.link, f12.clone(), t.muted),
            _ => (t.text, f12.clone(), t.muted),
        };
        let icon_c = match kind {
            0..=2 => t.accent,
            4 => fcol,
            _ => t.muted,
        };
        super::list::paint_kind(&p, Rect::from_min_size(pos2(cx0, cy - 8.0), vec2(16.0, 16.0)), kind == 0, kind <= 2, icon_c);
        if kind == 5 {
            let g = super::list::galley_italic(ui, name, f12.clone(), name_c, ext_x - cx0 - 28.0);
            p.galley(pos2(cx0 + 22.0, cy - g.size().y / 2.0), g, name_c);
        } else {
            text(pos2(cx0 + 22.0, cy), name, name_f, name_c);
        }
        text(pos2(ext_x, cy), ext, if kind == 3 { fonts::semibold_at(12.0) } else { f12.clone() }, ext_c);
        let (size_c, size_f) = if kind == 3 { (t.selected, fonts::semibold_at(12.0)) } else { (t.text, f12.clone()) };
        p.text(pos2(size_r, cy), egui::Align2::RIGHT_CENTER, size, size_f, size_c);
        text(pos2(date_x, cy), date, f12.clone(), t.muted);
        y += 21.0;
    }
    let status = Rect::from_min_max(pos2(x0, y), pos2(x1, y + 22.0));
    p.rect_filled(status, 0.0, t.pane);
    p.hline(status.x_range(), y + 0.5, Stroke::new(1.0, t.border));
    text(pos2(cx0, y + 11.5), "95 MB in 2 / 9 files selected", f12.clone(), t.muted);
    y += 29.0;
    // Code, in the syntax colours.
    let code = Rect::from_min_max(pos2(x0, y), pos2(x1, y + 63.0));
    p.rect_filled(code, 4.0, t.pane);
    p.rect_stroke(code, 4.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    let [_, orange, green, cyan, blue, purple, pink] = t.palette;
    let lines: [&[(&str, Color32, bool)]; 3] = [
        &[("def ", purple, false), ("loudness", blue, false), ("(", t.text, false), ("path", pink, false), (": ", t.text, false), ("str", cyan, false), (") -> ", t.text, false), ("float", cyan, false), (":", t.text, false)],
        &[("    ", t.text, false), ("# integrated, EBU R128", t.muted, true)],
        &[("    ", t.text, false), ("return ", purple, false), ("measure(path, ", t.text, false), ("\"lufs\"", green, false), (", gate=", t.text, false), ("-70.0", orange, false), (")", t.text, false)],
    ];
    for (i, parts) in lines.iter().enumerate() {
        let mut job = egui::text::LayoutJob::default();
        for (s, c, italic) in *parts {
            job.append(s, 0.0, egui::TextFormat { font_id: FontId::monospace(11.5), color: *c, italics: *italic, ..Default::default() });
        }
        let g = ui.painter().layout_job(job);
        p.galley(pos2(x0 + 9.0, y + 7.0 + i as f32 * 16.7 + (16.7 - g.size().y) / 2.0), g, t.text);
    }
    y += 69.0;
    // Buttons and results.
    let btn = |x: f32, label: &str, primary: bool| -> f32 {
        let g = p.layout_no_wrap(label.into(), f12.clone(), t.text);
        let b = Rect::from_min_size(pos2(x, y), vec2(g.size().x + 26.0, 22.0));
        p.rect_filled(b, 4.0, if primary { t.accent } else { t.elev });
        p.rect_stroke(b, 4.0, Stroke::new(1.0, if primary { t.accent } else { t.border }), egui::StrokeKind::Inside);
        p.text(b.center(), egui::Align2::CENTER_CENTER, label, f12.clone(), if primary { t.on_accent } else { t.text });
        b.max.x
    };
    let after = btn(x0, "Copy", true);
    btn(after + 6.0, "Cancel", false);
    let failed = p.layout_no_wrap("1 failed".into(), f12.clone(), t.danger);
    let fx = x1 - failed.size().x;
    p.galley(pos2(fx, y + 11.0 - failed.size().y / 2.0), failed, t.danger);
    p.text(pos2(fx - 6.0, y + 11.0), egui::Align2::RIGHT_CENTER, "✓ Verified", f12.clone(), t.ok);
    h
}

// ── the other sections ─────────────────────────────────────────────────

fn effects(app: &mut App, ui: &mut Ui, theme: &Theme) -> Outcome {
    let mut on = rest_bool(app, "translucent", false);
    if widgets::check(ui, &mut on, "Transparent window: the desktop shows through the background, text stays solid", theme).changed() {
        set_rest(app, "translucent", on);
    }
    options_row(ui, |ui| {
        ui.label(muted(theme, "Opacity", on));
        ui.label(muted(theme, "clear", on));
        let mut v = rest_f32(app, "opacity", 0.85);
        if widgets::slider(ui, &mut v, 0.4, 0.95, 0.05, 180.0, on).changed() {
            set_rest(app, "opacity", (v as f64 * 100.0).round() / 100.0);
        }
        ui.label(muted(theme, "solid", on));
        let c = if on { theme.text } else { theme.text.gamma_multiply(OFF) };
        ui.label(egui::RichText::new(format!("{} %", (v * 100.0).round())).size(12.0).color(c));
    });
    hint(ui, "Transparency needs a desktop that composites windows (Cinnamon does). Dialogs and menus stay solid.", theme);
    Outcome::Keep
}

/// The options under a check box: 24 px in, 33 px high (as high as a drop-down list).
fn options_row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let w = ui.available_width();
    ui.allocate_ui_with_layout(vec2(w, 33.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_height(33.0);
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_space(24.0);
        add(ui);
    });
}

fn file_list(app: &mut App, ui: &mut Ui, theme: &Theme) -> Outcome {
    let mut relist = false;
    let mut redraw = false;
    {
        let s = &mut app.settings;
        relist |= widgets::check(ui, &mut s.ext_in_name, "Show extensions in file names (omarchy.iso) instead of an Ext column", theme).changed();
        relist |= widgets::check(ui, &mut s.show_hidden, "Show hidden files (Ctrl+H)", theme).changed();
        redraw |= widgets::check(ui, &mut s.mkdir_enter, "Open a new folder after making it (F7)", theme).changed();
        redraw |= widgets::check(ui, &mut s.space_plays, "Space plays and pauses audio while quick view shows it (Insert still selects)", theme).changed();
        redraw |= widgets::check(ui, &mut s.syntax_colors, "Syntax colours for code in quick view and F3 (Python, Rust, shell, JSON: about 200 languages)", theme).changed();
        redraw |= widgets::check(ui, &mut s.line_numbers, "Line numbers for text in quick view and F3 (L switches them in F3)", theme).changed();
    }
    let mut phase = rest_bool(app, "cursorPhase", true);
    if widgets::check(ui, &mut phase, "Phasing cursor: the outline fades in and out", theme).changed() {
        set_rest(app, "cursorPhase", phase);
    }
    options_row(ui, |ui| {
        ui.label(muted(theme, "Speed", phase));
        ui.label(muted(theme, "fast", phase));
        let mut v = rest_f32(app, "phaseSpeed", 0.9);
        if widgets::slider(ui, &mut v, 0.4, 3.0, 0.1, 180.0, phase).changed() {
            set_rest(app, "phaseSpeed", (v as f64 * 10.0).round() / 10.0);
        }
        ui.label(muted(theme, "slow", phase));
        let c = if phase { theme.text } else { theme.text.gamma_multiply(OFF) };
        ui.add_sized(vec2(64.0, 18.0), egui::Label::new(egui::RichText::new(format!("{:.1} s / pulse", v * 2.0)).size(12.0).color(c)));
        ui.label(muted(theme, "Outline", true));
        let w = rest_f32(app, "cursorWidth", 1.0);
        let mut value = CURSOR_WIDTHS.iter().map(|o| o.0).find(|v| (v.parse::<f32>().unwrap_or(0.0) - w).abs() < 0.01).unwrap_or("1").to_string();
        if widgets::select(ui, "cursor-width", &mut value, &CURSOR_WIDTHS, 77.0) {
            set_rest(app, "cursorWidth", value.parse::<f64>().unwrap_or(1.0));
        }
    });
    if relist {
        app.save_soon();
        app.refresh_all();
    } else if redraw {
        app.save_soon();
        app.quick.stale = true;
    }
    Outcome::Keep
}

fn file_colours(app: &mut App, ui: &mut Ui, theme: &Theme) -> Outcome {
    hint(ui, "Colour files by name, such as disk images in orange. Rules use your theme's colours, so they stay readable when you change theme.", theme);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if app.settings.file_colors.is_empty() {
            hint(ui, "No rules yet.", theme);
        }
        for r in &app.settings.file_colors {
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
            if let Some(c) = (r.color != "none").then(|| app.theme.file_color(&r.color)).flatten() {
                ui.painter().circle_filled(pos2(row.min.x + 6.0, row.center().y), 6.0, c);
            }
            ui.painter().text(pos2(row.min.x + 20.0, row.center().y), egui::Align2::LEFT_CENTER, &r.mask, FontId::monospace(12.0), theme.text);
        }
    });
    if ui.button("Edit file colours…").clicked() {
        super::colors::dialog(app);
    }
    Outcome::Keep
}

fn labelled(ui: &mut Ui, theme: &Theme, label: &str, w: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(w, 52.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(egui::RichText::new(label).size(12.0).color(theme.muted));
        add(ui);
    });
}

fn transfer(app: &mut App, ui: &mut Ui, theme: &Theme) -> Outcome {
    hint(ui, "Defaults for the copy and move dialog (F5 / F6). The dialog also remembers what you chose last.", theme);
    let w = (ui.available_width() - 8.0) / 2.0;
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        ui.horizontal_top(|ui| {
            labelled(ui, theme, "When a file already exists:", w, |ui| changed |= widgets::select(ui, "conflict", &mut app.settings.conflict, &CONFLICTS, w));
            labelled(ui, theme, "Verify after copying:", w, |ui| changed |= widgets::select(ui, "verify", &mut app.settings.verify, &VERIFY, w));
        });
        labelled(ui, theme, "Pack archives into (Alt+P):", w, |ui| changed |= widgets::select(ui, "pack-into", &mut app.settings.pack_into, &PACK_INTO, w));
    });
    if changed {
        app.save_soon();
    }
    Outcome::Keep
}

fn programs(app: &mut App, ui: &mut Ui, p: &mut Prefs, theme: &Theme) -> Outcome {
    let w = ui.available_width();
    let placeholder = p.terminal_default.as_ref().map_or("System default".to_string(), |t| format!("System default: {t}"));
    labelled_field(ui, theme, "Terminal (F9)", w, |ui| {
        if ui.add(egui::TextEdit::singleline(&mut app.settings.terminal).hint_text(placeholder).desired_width(w)).changed() {
            app.save_soon();
        }
    });
    hint_code(
        ui,
        &[
            ("Leave empty to use the terminal chosen in System Settings → Preferred Applications. A command is run through sh in the panel's folder, so it may have options, e.g. ", false),
            ("kitty --single-instance", true),
            (".", false),
        ],
        theme,
    );
    let mut cli = rest_str(app, "protonCli");
    let mut typed = false;
    labelled_field(ui, theme, "Proton Drive program", w, |ui| {
        typed = ui.add(egui::TextEdit::singleline(&mut cli).hint_text("proton-drive, found by itself").desired_width(w)).changed();
    });
    if typed {
        p.proton_typed = Some(Instant::now());
        set_rest(app, "protonCli", cli);
    }
    hint(ui, p.proton_found.as_deref().unwrap_or("Looking for Proton’s proton-drive program…"), theme);
    hint_code(
        ui,
        &[
            ("Proton Drive opens in a panel through Proton’s own command-line program, which keeps your login (it signs in through the browser). Leave empty to find ", false),
            ("proton-drive", true),
            (" on your PATH or in ", false),
            ("~/.local/bin", true),
            (".", false),
        ],
        theme,
    );
    Outcome::Keep
}

fn labelled_field(ui: &mut Ui, theme: &Theme, label: &str, w: f32, add: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(egui::RichText::new(label).size(12.0).color(theme.muted));
        add(ui);
    });
}
