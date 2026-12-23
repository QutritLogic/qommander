// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Drawing the two panels: tab bar, path bar, filter bar, column heads, the file list and the
//! status line. The list paints only the rows in view, so folders of any size scroll smoothly.

use super::commands::{self, Cmd};
use super::pane::{FilterMode, Row};
use super::theme::{Theme, mix};
use super::{App, LoadOpts, fmt};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, class::HasClasses, pos2, vec2};
use std::collections::HashMap;
use std::sync::Arc;

pub const ROW_H: f32 = 22.0;
const PAD: f32 = 10.0;
const GAP: f32 = 8.0;

/// Both panels side by side, with the splitter between them.
pub fn draw_panes(app: &mut App, ui: &mut egui::Ui, cmds: &mut Vec<Cmd>) {
    let full = ui.available_rect_before_wrap();
    // Music mode: only the queue's panel, over the whole width.
    if app.music.full
        && let Some(pi) = app.panes.iter().position(|p| p.queue_view)
    {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(full).id_salt(("pane", pi)));
        draw_pane(app, &mut child, pi, cmds);
        ui.allocate_rect(full, Sense::hover());
        return;
    }
    let split = app.settings.split.clamp(0.15, 0.85);
    let gap = 6.0;
    let left_w = ((full.width() - gap) * split).round();
    let left = Rect::from_min_size(full.min, vec2(left_w, full.height()));
    let right = Rect::from_min_max(pos2(left.max.x + gap, full.min.y), full.max);
    let splitter = Rect::from_min_max(pos2(left.max.x, full.min.y), pos2(right.min.x, full.max.y));

    let id = ui.scope_id().with("splitter");
    let resp = ui.interact(splitter, id, Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if resp.hovered() || resp.dragged() {
        ui.painter().rect_filled(splitter.shrink2(vec2(1.0, 0.0)), 2.0, mix(app.theme.accent, app.theme.bg, 0.7));
    }
    if resp.dragged()
        && let Some(p) = resp.interact_pointer_pos()
    {
        app.settings.split = ((p.x - full.min.x) / full.width()).clamp(0.15, 0.85);
        app.save_soon();
    }
    if resp.double_clicked() {
        app.settings.split = 0.5;
        app.save_soon();
    }

    super::dnd::begin_frame(app);
    for (pi, rect) in [(0, left), (1, right)] {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(("pane", pi)));
        draw_pane(app, &mut child, pi, cmds);
    }
    super::dnd::end_frame(app, ui.ctx());
    ui.allocate_rect(full, Sense::hover());
}

fn draw_pane(app: &mut App, ui: &mut egui::Ui, pi: usize, cmds: &mut Vec<Cmd>) {
    let theme = app.theme.clone();
    let active = app.active == pi;
    let rect = ui.max_rect();
    let full = app.music.full && app.panes[pi].queue_view;
    let frame = if active && !full { theme.accent } else { theme.border };
    ui.painter().rect(rect, 8.0, theme.pane, Stroke::new(1.0, frame), egui::StrokeKind::Inside);
    // Any click in the panel makes it the active one (quick view excepted: it shows the other's file).
    if ui.rect_contains_pointer(rect) && ui.input(|i| i.pointer.any_pressed()) && !app.panes[pi].quick_view && !app.panes[pi].recorder {
        app.set_active(pi);
    }
    let inner = rect.shrink(1.0);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    ui.set_clip_rect(inner);
    ui.spacing_mut().item_spacing.y = 0.0;

    if !full {
        tab_bar(app, &mut ui, pi, &theme);
        path_bar(app, &mut ui, pi, &theme);
    }
    if app.panes[pi].queue_view {
        let avail = ui.available_rect_before_wrap();
        let status_h = 22.0;
        let list_rect = Rect::from_min_max(avail.min, pos2(avail.max.x, avail.max.y - status_h));
        let status_rect = Rect::from_min_max(pos2(avail.min.x, avail.max.y - status_h), avail.max);
        // Inside 0.39.0's .qview, padded 10 px.
        let mut q = ui.new_child(egui::UiBuilder::new().max_rect(list_rect.shrink(10.0)));
        q.set_clip_rect(list_rect);
        super::music::draw_queue(app, &mut q, pi);
        status_line(&ui, status_rect, &theme, &super::music::queue_status(app));
        return;
    }
    if app.panes[pi].recorder {
        let avail = ui.available_rect_before_wrap();
        let status_h = 22.0;
        let body = Rect::from_min_max(avail.min, pos2(avail.max.x, avail.max.y - status_h));
        let status_rect = Rect::from_min_max(pos2(avail.min.x, avail.max.y - status_h), avail.max);
        let mut q = ui.new_child(egui::UiBuilder::new().max_rect(body.shrink(10.0)).layout(egui::Layout::top_down(egui::Align::Min)));
        q.set_clip_rect(body);
        super::recorder::draw(app, &mut q, pi);
        status_line(&ui, status_rect, &theme, &super::recorder::status(app));
        return;
    }
    if app.panes[pi].filter_open || app.panes[pi].filter_editing || !app.panes[pi].tab().filter.is_empty() {
        filter_bar(app, &mut ui, pi, &theme);
    }
    // Status line at the bottom, list in between.
    let status_h = 22.0;
    let avail = ui.available_rect_before_wrap();
    let list_rect = Rect::from_min_max(avail.min, pos2(avail.max.x, avail.max.y - status_h));
    let status_rect = Rect::from_min_max(pos2(avail.min.x, avail.max.y - status_h), avail.max);
    if app.panes[pi].quick_view {
        // 0.39.0's .qview: padded 10 px; text inside it is padded again, as its pre is.
        let mut q = ui.new_child(egui::UiBuilder::new().max_rect(list_rect.shrink(10.0)));
        q.set_clip_rect(list_rect);
        super::viewer::draw_quick(app, &mut q);
        status_line(&ui, status_rect, &theme, &super::viewer::quick_status(app));
    } else {
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(list_rect));
        file_list(app, &mut l, pi, &theme, cmds);
        let t = app.panes[pi].tab();
        let s = t.totals();
        let mut text = status_text(&s);
        if s[6] > 0 {
            text.push_str(&format!(" · {} hidden by the filter", s[6]));
        }
        status_line(&ui, status_rect, &theme, &text);
    }
    if let Some(qs) = &app.panes[pi].qs {
        quick_search_box(&ui, rect, qs, app.panes[pi].qs_miss, &theme);
    }
}

/// The quick search box, as 0.39.0 draws it: at the panel's lower left, framed in the accent,
/// "Find:" and what was typed (red when nothing matches).
fn quick_search_box(ui: &egui::Ui, pane: Rect, text: &str, miss: bool, theme: &Theme) {
    let p = ui.painter();
    let font = FontId::proportional(13.0);
    let g1 = p.layout_no_wrap("Find:".into(), font.clone(), theme.muted);
    let g2 = p.layout_no_wrap(text.to_string(), font, if miss { theme.danger } else { theme.text });
    let w = 8.0 + g1.size().x + 6.0 + g2.size().x + 8.0 + 2.0;
    let h = 18.0 + 8.0 + 2.0;
    let r = Rect::from_min_size(pos2(pane.min.x + 11.0, pane.max.y - 31.0 - h), vec2(w, h));
    let shadow = egui::epaint::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(89) };
    p.add(shadow.as_shape(r, 6.0));
    p.rect(r, 6.0, theme.elev, Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
    let y = r.center().y - g1.size().y / 2.0;
    let x2 = r.min.x + 9.0 + g1.size().x + 6.0;
    p.galley(pos2(r.min.x + 9.0, y), g1, theme.muted);
    p.galley(pos2(x2, y), g2, theme.text);
}

fn status_line(ui: &egui::Ui, rect: Rect, theme: &Theme, text: &str) {
    let p = ui.painter_at(rect);
    p.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, theme.border));
    let g = galley(ui, text, FontId::proportional(11.5), theme.muted, rect.width() - 2.0 * PAD);
    p.galley(pos2(rect.min.x + PAD, rect.center().y - g.size().y / 2.0), g, theme.muted);
}

/// Like `galley`, slanted (symbolic links).
pub(super) fn galley_italic(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job =
        egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat { font_id: font, color, italics: true, ..Default::default() });
    job.wrap = egui::text::TextWrapping { max_width: max_w.max(1.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.fonts_mut(|f| f.layout_job(job))
}

/// One line of text, cut with … to fit `max_w`.
pub fn galley(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: max_w.max(1.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.fonts_mut(|f| f.layout_job(job))
}

fn tab_bar(app: &mut App, ui: &mut egui::Ui, pi: usize, theme: &Theme) {
    let h = 28.0;
    let (rect, bar) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    ui.painter().rect_filled(rect, CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 }, theme.alt);
    let font = FontId::proportional(13.0);
    let mut x = rect.min.x + 4.0;
    let mut action: Option<(usize, &str)> = None;
    let mut menu_for: Option<(usize, Pos2, bool)> = None;
    let mut drag_tab: Option<usize> = None;
    let mut rects: Vec<Rect> = Vec::new();
    let n = app.panes[pi].tabs.len();
    for i in 0..n {
        let t = &app.panes[pi].tabs[i];
        let label = if let Some(l) = &t.list {
            format!("Results ({})", l.len())
        } else {
            let b = fmt::base_name(&t.path);
            if b.is_empty() { "/".to_string() } else { b.to_string() }
        };
        // 0.39.0's "📌 " at 10 px came from the colour emoji font, which egui can't draw: the pin
        // is painted instead, in the same room.
        let pin_w = if t.pinned { 13.0 } else { 0.0 };
        let current = i == app.panes[pi].cur;
        // The tab being dragged: at half opacity (0.39.0's .tab.dragging).
        let dim = |c: Color32| if super::dnd::dragging_tab(app, pi, i) { c.gamma_multiply(0.5) } else { c };
        let color = dim(if current { theme.text } else { theme.muted });
        let g = galley(ui, &label, font.clone(), color, 160.0);
        let w = g.size().x + 20.0 + pin_w;
        let r = Rect::from_min_size(pos2(x, rect.min.y + 4.0), vec2(w, h - 4.0));
        if r.min.x > rect.max.x {
            break;
        }
        let resp = ui.interact(r, ui.scope_id().with(("tab", pi, t.id)), Sense::click_and_drag());
        if current {
            ui.painter().rect_filled(r, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, dim(theme.pane));
        } else if resp.hovered() && !super::dnd::dragging_tab_any(app) {
            ui.painter().rect_filled(r, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, theme.hover);
        }
        if resp.drag_started() {
            drag_tab = Some(i);
        }
        rects.push(r);
        if pin_w > 0.0 {
            paint_pin(ui.painter(), pos2(r.min.x + 10.0, r.center().y - 5.0), dim(Color32::WHITE));
        }
        ui.painter().galley(pos2(r.min.x + 10.0 + pin_w, r.center().y - g.size().y / 2.0), g, color);
        let resp = resp.on_hover_text(format!("{}{}", t.path, if t.pinned { " (pinned)" } else { "" }));
        if resp.double_clicked() {
            action = Some((i, "dup"));
        } else if resp.clicked() {
            action = Some((i, "switch"));
        } else if resp.middle_clicked() {
            action = Some((i, "close"));
        }
        let pinned = app.panes[pi].tabs[i].pinned;
        if resp.secondary_clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            menu_for = Some((i, p, pinned));
        }
        x += w + 2.0;
    }
    if bar.double_clicked() {
        action = Some((app.panes[pi].cur, "dup"));
    }
    // A tab dragged over this bar (or 12 px above or below it): before the first tab whose middle
    // is right of the pointer, marked with a 2 px accent line (.tab.drop-before / .drop-after).
    if super::dnd::dragging_tab_any(app)
        && let Some(p) = ui.ctx().pointer_latest_pos()
        && p.x >= rect.min.x
        && p.x <= rect.max.x
        && p.y >= rect.min.y - 12.0
        && p.y <= rect.max.y + 12.0
    {
        let at = rects.iter().position(|r| p.x < r.center().x).unwrap_or(rects.len());
        if !super::dnd::tab_stays(app, pi, at) {
            let line = |x: f32, r: Rect| Rect::from_min_max(pos2(x, r.min.y), pos2(x + 2.0, r.max.y));
            let mark = match (rects.get(at), rects.last()) {
                (Some(r), _) => Some(line(r.min.x, *r)),
                (None, Some(r)) => Some(line(r.max.x - 2.0, *r)),
                _ => None,
            };
            if let Some(m) = mark {
                ui.painter().rect_filled(m, 0.0, theme.accent);
            }
            if let Some(d) = &mut app.drag {
                d.drop = Some(super::dnd::Drop::Tab { pane: pi, at });
            }
        }
    }
    if let Some(i) = drag_tab {
        // As in 0.39.0, pressing a tab makes it the current one; then it is dragged.
        tab_action(app, pi, i, "switch");
        super::dnd::start_tab(app, pi, i);
    }
    if let Some((i, at, pinned)) = menu_for {
        let mut m = super::menu::Menu::new(at);
        let act = move |what: &'static str| move |app: &mut App| tab_action(app, pi, i, what);
        m.item("New tab", "Ctrl+T", act("dup"));
        m.item(if pinned { "Unpin tab" } else { "Pin tab" }, "", act("pin"));
        m.item("Set jump-back point here", "Ctrl+Shift+J", act("jump"));
        m.sep();
        m.item("Close tab", "Ctrl+W", act("close"));
        m.item("Close other tabs", "", act("others"));
        m.item("Reopen closed tab", "Ctrl+Shift+T", act("reopen"));
        app.menu = Some(m);
    }
    if let Some((i, what)) = action {
        tab_action(app, pi, i, what);
    }
}

/// A red pushpin in a 10 × 10 px box at `at` (top left), leaning like the emoji: the needle to
/// the bottom left, the head to the top right. `tint` is white, or dimmed for a dragged tab.
fn paint_pin(p: &egui::Painter, at: Pos2, tint: Color32) {
    let k = |c: Color32| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), tint.a());
    let o = at.to_vec2();
    p.line_segment([pos2(0.8, 9.2) + o, pos2(4.6, 5.4) + o], Stroke::new(1.3, k(Color32::from_rgb(0x9e, 0xa7, 0xb0))));
    // The body: a short wide disc across the needle, then the round head.
    p.line_segment([pos2(2.6, 4.2) + o, pos2(5.8, 7.4) + o], Stroke::new(2.2, k(Color32::from_rgb(0xb7, 0x1c, 0x1c))));
    p.circle_filled(pos2(6.6, 3.4) + o, 2.9, k(Color32::from_rgb(0xe5, 0x39, 0x35)));
    p.circle_filled(pos2(5.9, 2.6) + o, 0.9, k(Color32::from_rgb(0xff, 0x8a, 0x80)));
}

/// What a click or the tab menu does to tab `i` of panel `pi`.
fn tab_action(app: &mut App, pi: usize, i: usize, what: &str) {
    app.set_active(pi);
    match what {
        "close" => commands::close_tab(app, pi, i),
        _ => {
            let p = &mut app.panes[pi];
            if p.cur != i {
                p.cur = i;
                p.watched = None;
                p.qs = None;
                app.refresh(pi);
                app.save_soon();
            }
            match what {
                "dup" => commands::run(app, Cmd::NewTab),
                "pin" => commands::run(app, Cmd::TogglePin),
                "others" => commands::run(app, Cmd::CloseOtherTabs),
                "jump" => commands::run(app, Cmd::SetJumpPoint),
                "reopen" => commands::run(app, Cmd::ReopenTab),
                _ => {}
            }
        }
    }
}

fn path_bar(app: &mut App, ui: &mut egui::Ui, pi: usize, theme: &Theme) {
    let free = {
        let t = app.panes[pi].tab();
        if t.list.is_some() {
            "results".to_string()
        } else if t.archive.is_some() {
            "archive · read-only".to_string()
        } else {
            t.free.map(|f| format!("{} free", fmt::size(f))).unwrap_or_default()
        }
    };
    let mut go: Option<String> = None;
    let mut places = false;
    egui::Frame::new().inner_margin(egui::Margin::same(4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let b = ui.add(egui::Button::new("☰").with_class(super::style::SLIM)).on_hover_text("Places, favourites & mounts (Ctrl+D)");
            app.anchors[pi][0] = b.rect.left_bottom() + egui::vec2(0.0, 2.0);
            if b.clicked() {
                places = true;
            }
            let free_w = if free.is_empty() { 0.0 } else { galley(ui, &free, FontId::proportional(11.0), theme.muted, 300.0).size().x + 8.0 };
            let id = ui.scope_id().with(("path", pi));
            let pane = &mut app.panes[pi];
            let mut text = pane.path_edit.clone().unwrap_or_else(|| pane.tab().path.clone());
            let edit = egui::TextEdit::singleline(&mut text).id(id).font(egui::TextStyle::Monospace).desired_width(ui.available_width() - free_w);
            let r = ui.add(edit);
            app.anchors[pi][1] = r.rect.left_bottom() + egui::vec2(0.0, 2.0);
            if pane.path_edit.is_some() && !r.has_focus() && !r.lost_focus() && pane.path_focus {
                r.request_focus();
                pane.path_focus = false;
            }
            if r.has_focus() || r.changed() {
                pane.path_edit = Some(text);
            }
            if r.lost_focus() {
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = pane.path_edit.take().map(|t| if t.trim().is_empty() { "/".into() } else { t.trim().to_string() });
                } else {
                    pane.path_edit = None;
                }
            }
            if !free.is_empty() {
                ui.label(egui::RichText::new(&free).size(11.0).color(theme.muted));
            }
        });
    });
    if places {
        app.set_active(pi);
        let at = app.menu_anchor(pi, false);
        super::menu::places(app, pi, at, true);
    }
    if let Some(p) = go {
        app.set_active(pi);
        app.load_dir(pi, p, LoadOpts::default());
    }
}

/// The filter bar under the path, as 0.39.0 draws it: on the soft accent, the mode (Types or
/// Name, a click switches), the field and ✕; for types, a chip for each file type in the folder
/// (most common first) that adds or removes it.
fn filter_bar(app: &mut App, ui: &mut egui::Ui, pi: usize, theme: &Theme) {
    let tab = app.panes[pi].tab();
    let types = tab.filter_mode == FilterMode::Types;
    // Chips: the folder's file types, most common first, 16 at most.
    let mut chips: Vec<(String, usize)> = vec![];
    if types {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for r in tab.raw.iter().filter(|r| !r.is_dir && !r.up) {
            if let Some((_, ext)) = r.name.rsplit_once('.').filter(|(stem, e)| !stem.is_empty() && !e.is_empty()) {
                *counts.entry(ext.to_lowercase()).or_default() += 1;
            }
        }
        chips = counts.into_iter().collect();
        chips.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        chips.truncate(16);
    }
    let token_ext = |t: &str| t.trim_start_matches('*').trim_start_matches('.').to_lowercase();
    let tokens = |f: &str| f.split([' ', ',', ';']).filter(|t| !t.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let on: Vec<String> = tokens(&tab.filter).iter().map(|t| token_ext(t)).collect();
    let soft = super::style::accent_soft(theme);
    let full = ui.available_rect_before_wrap();
    let mut changed = false;
    let mut close: Option<bool> = None;
    let mut chip_hit: Option<String> = None;
    let resp = egui::Frame::new().fill(soft).inner_margin(egui::Margin { left: 4, right: 4, top: 3, bottom: 4 }).show(ui, |ui| {
        ui.set_width(full.width() - 8.0);
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        ui.horizontal(|ui| {
            let pane = &mut app.panes[pi];
            let opening = std::mem::take(&mut pane.filter_open);
            let tab = pane.tab_mut();
            // The mode: accent text, 12 px semibold, framed in the accent on hover.
            let label = if tab.filter_mode == FilterMode::Types { "Types" } else { "Name" };
            let g = ui.painter().layout_no_wrap(label.to_string(), super::fonts::semibold_at(12.0), theme.accent);
            let (r, lr) = ui.allocate_exact_size(vec2(g.size().x + 14.0, 28.0), Sense::click());
            if lr.hovered() {
                ui.painter().rect_stroke(Rect::from_center_size(r.center(), vec2(r.width(), 20.0)), 5.0, Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
            }
            ui.painter().galley(pos2(r.min.x + 7.0, r.center().y - g.size().y / 2.0), g, theme.accent);
            let lr = lr.on_hover_text("Switch between filtering by file type (Ctrl+F) and by name (Ctrl+I)");
            if lr.clicked() {
                tab.filter_mode = if tab.filter_mode == FilterMode::Types { FilterMode::Name } else { FilterMode::Types };
                if !tab.filter.is_empty() {
                    tab.filter.clear();
                    changed = true;
                }
            }
            let hint = if tab.filter_mode == FilterMode::Types { "File types, e.g. iso deb" } else { "Part of the name; * and ? are wildcards, e.g. mix*final" };
            let id = ui.scope_id().with(("filter", pi));
            let clear_w = 26.0;
            let resp = ui.add(
                egui::TextEdit::singleline(&mut tab.filter)
                    .id(id)
                    .hint_text(egui::RichText::new(hint).monospace())
                    .font(egui::TextStyle::Monospace)
                    .desired_width(ui.available_width() - clear_w - 4.0),
            );
            if opening || lr.clicked() {
                resp.request_focus();
            }
            if resp.changed() {
                changed = true;
            }
            if resp.lost_focus() {
                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                close = Some(esc);
            }
            let x = ui.add(egui::Button::new("✕").min_size(vec2(clear_w, 24.0)).with_class(super::style::SLIM));
            if x.on_hover_text("Clear filter (Esc)").clicked() {
                close = Some(true);
            }
        });
        if !chips.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (ext, n) in &chips {
                    let lit = on.contains(ext);
                    let font = FontId::proportional(11.5);
                    let (fg, sub) = if lit { (theme.bg, theme.bg.gamma_multiply(0.75)) } else { (theme.text, theme.muted) };
                    let g1 = ui.painter().layout_no_wrap(format!("{ext} "), font.clone(), fg);
                    let g2 = ui.painter().layout_no_wrap(n.to_string(), font, sub);
                    let w = g1.size().x + g2.size().x + 18.0;
                    let (r, cr) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
                    let fill = if lit {
                        theme.accent
                    } else if cr.hovered() {
                        theme.hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect(r, 10.0, fill, Stroke::new(1.0, if lit { theme.accent } else { theme.border }), egui::StrokeKind::Inside);
                    let y = r.center().y - g1.size().y / 2.0;
                    let x2 = r.min.x + 9.0 + g1.size().x;
                    ui.painter().galley(pos2(r.min.x + 9.0, y), g1, fg);
                    ui.painter().galley(pos2(x2, y), g2, sub);
                    if cr.clicked() {
                        chip_hit = Some(ext.clone());
                    }
                }
            });
        }
    });
    let r = resp.response.rect;
    ui.painter().hline(r.x_range(), r.max.y - 0.5, Stroke::new(1.0, theme.border));
    ui.add_space(-2.0);
    let pane = &mut app.panes[pi];
    if let Some(ext) = chip_hit {
        let t = tokens(&pane.tab().filter);
        let kept: Vec<String> = t.iter().filter(|x| token_ext(x) != ext).cloned().collect();
        let next = if kept.len() < t.len() { kept } else { t.into_iter().chain([ext]).collect() };
        pane.tab_mut().filter = next.join(" ");
        pane.filter_open = true;
        changed = true;
    } else if let Some(clear) = close {
        // Enter, ↓ or Tab keep the filter; Esc and ✕ clear it.
        pane.filter_editing = false;
        if clear {
            pane.tab_mut().filter.clear();
            changed = true;
        }
    }
    if changed {
        pane.tab_mut().resort();
        app.quick.stale = true;
    }
}

/// Column positions: name, ext, size, date, attributes (x ranges).
struct Cols {
    name: (f32, f32),
    ext: Option<(f32, f32)>,
    size: (f32, f32),
    date: (f32, f32),
    attr: Option<(f32, f32)>,
}

fn columns(rect: Rect, ext: bool) -> Cols {
    let w = rect.width() - 2.0 * PAD;
    // Narrow panels drop the attributes, then the extension column.
    let attr_w = if w > 520.0 { 86.0 } else { 0.0 };
    let ext_w = if ext && w > 400.0 { 64.0 } else { 0.0 };
    let size_w = 84.0;
    let date_w = 128.0;
    let fixed = [ext_w, size_w, date_w, attr_w].iter().filter(|w| **w > 0.0).map(|w| w + GAP).sum::<f32>();
    let name_w = (w - fixed).max(80.0);
    let mut x = rect.min.x + PAD;
    let mut take = |width: f32| {
        if width <= 0.0 {
            return None;
        }
        let r = (x, x + width);
        x += width + GAP;
        Some(r)
    };
    Cols { name: take(name_w).unwrap(), ext: take(ext_w), size: take(size_w).unwrap(), date: take(date_w).unwrap(), attr: take(attr_w) }
}

fn file_list(app: &mut App, ui: &mut egui::Ui, pi: usize, theme: &Theme, cmds: &mut Vec<Cmd>) {
    let rect = ui.max_rect();
    let show_ext = !app.settings.ext_in_name;
    let cols = columns(rect, show_ext);

    // Column heads; a click sorts.
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), 24.0));
    // .cols: 24 px with its 1 px border as the last of them.
    ui.painter().hline(head.x_range(), head.max.y - 0.5, Stroke::new(1.0, theme.border));
    let sort = app.panes[pi].tab().sort.clone();
    let mut heads = vec![("name", "Name", cols.name, false)];
    if let Some(e) = cols.ext {
        heads.push(("ext", "Ext", e, false));
    }
    heads.push(("size", "Size", cols.size, true));
    heads.push(("date", "Modified", cols.date, false));
    if let Some(a) = cols.attr {
        heads.push(("", "Attributes", a, false));
    }
    for (key, label, (x0, x1), right) in heads {
        let r = Rect::from_min_max(pos2(x0, head.min.y), pos2(x1, head.max.y));
        let resp = ui.interact(r, ui.scope_id().with(("head", pi, label)), if key.is_empty() { Sense::hover() } else { Sense::click() });
        let sorted = sort.key == key;
        let text = if sorted { format!("{label} {}", if sort.desc { "▼" } else { "▲" }) } else { label.to_string() };
        let color = if sorted {
            theme.accent
        } else if resp.hovered() && !key.is_empty() {
            theme.text
        } else {
            theme.muted
        };
        let g = galley(ui, &text, FontId::proportional(12.0), color, r.width());
        let x = if right { r.max.x - g.size().x } else { r.min.x };
        ui.painter().galley(pos2(x, r.center().y - g.size().y / 2.0), g, color);
        if resp.clicked() {
            app.set_active(pi);
            app.panes[pi].tab_mut().set_sort(key);
            app.save_soon();
        }
    }

    let body = Rect::from_min_max(pos2(rect.min.x, head.max.y), rect.max);
    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(body));
    let is_active = app.active == pi;
    let n = app.panes[pi].tab().len();
    let tab_id = app.panes[pi].tab().id;
    let to_top = std::mem::take(&mut app.panes[pi].tab_mut().to_top);
    let reveal = std::mem::take(&mut app.panes[pi].tab_mut().reveal);
    let mut scroll = egui::ScrollArea::vertical().id_salt(("list", pi, tab_id)).auto_shrink([false, false]);
    if to_top {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    let mut clicked: Option<(usize, egui::Modifiers, bool)> = None;
    let mut double: Option<usize> = None;
    let mut middle: Option<usize> = None;
    let mut menu_at: Option<(usize, Pos2)> = None;
    let mut drop: Option<super::dnd::Drop> = None;
    let mut drag_from: Option<usize> = None;
    // The cursor's outline: --cursor-w wide; in the active panel it phases (fades out and in,
    // ease-in-out, phaseSpeed seconds each way) after 0.5 s, and starts solid again on a move.
    let setting = |k: &str| app.settings.rest.get(k);
    let cursor_w = setting("cursorWidth").and_then(serde_json::Value::as_f64).unwrap_or(1.0).clamp(1.0, 4.0) as f32;
    // Only while the window has the keyboard: there is no one to show the cursor to otherwise,
    // and each step of the fade draws the window again.
    let phasing = setting("cursorPhase").and_then(serde_json::Value::as_bool).unwrap_or(true) && app.animations && list_ui.input(|i| i.focused);
    let half = setting("phaseSpeed").and_then(serde_json::Value::as_f64).unwrap_or(0.9).clamp(0.2, 5.0);
    let key = (tab_id, app.panes[pi].tab().cursor, is_active);
    let since = app.panes[pi].phase.1;
    let since = if app.panes[pi].phase.0 == key { since } else { std::time::Instant::now() };
    let outline_alpha = if is_active && phasing {
        let e = since.elapsed().as_secs_f64() - 0.5;
        if e <= 0.0 {
            list_ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(-e));
            1.0
        } else {
            // 30 frames a second is smooth for a slow fade and costs little.
            list_ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
            let u = (e / half) % 2.0;
            let u = if u > 1.0 { 2.0 - u } else { u };
            // CSS ease-in-out, near enough: a smoothstep.
            1.0 - (u * u * (3.0 - 2.0 * u)) as f32
        }
    } else {
        1.0
    };
    let out = scroll.show_viewport(&mut list_ui, |ui, viewport| {
        let total = vec2(ui.available_width(), n as f32 * ROW_H);
        let (area, resp) = ui.allocate_exact_size(total, Sense::click_and_drag());
        // The rows are painted, so screen readers get the panel and its cursor here.
        resp.widget_info(|| {
            let t = app.panes[pi].tab();
            let at = t.cursor_row().map_or(String::new(), |r| {
                let kind = if r.up { "parent folder" } else if r.is_dir { "folder" } else { "file" };
                let name = if r.up { ".." } else { r.name.as_str() };
                let sel = if t.selected.contains(&r.name) { ", selected" } else { "" };
                format!(": {name}, {kind}{sel}")
            });
            let side = if pi == 0 { "Left" } else { "Right" };
            egui::WidgetInfo::labeled(egui::Role::ListBox, true, format!("{side} panel, {}{at}", t.path))
        });
        let first = ((viewport.min.y / ROW_H).floor().max(0.0)) as usize;
        let last = (((viewport.max.y / ROW_H).ceil()) as usize + 1).min(n);
        let t = app.panes[pi].tab();
        if reveal && n > 0 {
            let y = area.min.y + t.cursor as f32 * ROW_H;
            let r = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), ROW_H));
            // Only when the cursor is out of view: keeps the list still while moving within it.
            let top = area.min.y + viewport.min.y;
            if r.min.y < top || r.max.y > top + viewport.height() {
                ui.scroll_to_rect(r, None);
            }
        }
        // Rows dragged over this panel: the folder row or the whole list they would go into
        // (0.39.0's .row.drop and .list.drop).
        if super::dnd::dragging_rows(app)
            && let Some(p) = ui.ctx().pointer_latest_pos().filter(|p| ui.clip_rect().contains(*p))
        {
            let i = ((p.y - area.min.y) / ROW_H).floor();
            let over = (i >= 0.0 && (i as usize) < n).then_some(i as usize);
            drop = super::dnd::row_target(app, pi, over);
            match &drop {
                Some(super::dnd::Drop::Dir { row: Some(i), .. }) => {
                    let r = Rect::from_min_size(pos2(area.min.x, area.min.y + *i as f32 * ROW_H), vec2(area.width(), ROW_H));
                    ui.painter().rect_filled(r, 3.0, super::style::accent_soft(theme));
                }
                Some(_) => {
                    ui.painter().rect_filled(ui.clip_rect(), 0.0, super::style::accent_soft(theme));
                }
                None => {}
            }
        }
        if resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let i = ((p.y - area.min.y) / ROW_H).floor();
            if i >= 0.0 {
                drag_from = Some(i as usize);
            }
        }
        let cols = columns(area, show_ext);
        let painter = ui.painter();
        let font = FontId::proportional(13.0);
        let small = FontId::proportional(13.0);
        let mono = FontId::monospace(11.0);
        for i in first..last {
            let r = t.row(i);
            let y = area.min.y + i as f32 * ROW_H;
            let row_rect = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), ROW_H));
            let cursor = i == t.cursor;
            if cursor {
                // The active panel's cursor is the strongest thing in the window: a firm accent
                // fill and an outline that phases but never goes below 40 %. The other panel's
                // only marks its place, in the border colour, so it doesn't draw the eye.
                if is_active {
                    painter.rect_filled(row_rect, 3.0, theme.accent.gamma_multiply(0.32));
                    let c = theme.accent.gamma_multiply(0.4 + 0.6 * outline_alpha);
                    painter.rect_stroke(row_rect, 3.0, Stroke::new(cursor_w.max(1.5), c), egui::StrokeKind::Inside);
                } else {
                    let c = super::theme::mix(theme.border, theme.muted, 0.35);
                    painter.rect_stroke(row_rect, 3.0, Stroke::new(1.0, c), egui::StrokeKind::Inside);
                }
            }
            let selected = t.selected.contains(&r.name);
            let fc = app.file_color(r);
            let base_color = if selected {
                theme.selected
            } else if let Some(c) = fc {
                c
            } else if r.is_link {
                theme.link
            } else if r.is_hidden() {
                theme.muted
            } else {
                theme.text
            };
            let cy = row_rect.center().y;
            // Icon.
            // .icon: 16 px, folders in the accent, files muted (or in their file colour).
            let icon_rect = Rect::from_center_size(pos2(cols.name.0 + 8.0, cy), vec2(16.0, 16.0));
            let icon_color = if r.is_dir || r.up {
                theme.accent
            } else if let Some(c) = fc {
                c
            } else {
                theme.muted
            };
            let icon_color = if r.is_hidden() { icon_color.gamma_multiply(0.55) } else { icon_color };
            paint_icon(painter, icon_rect, r, icon_color);
            let name_x = cols.name.0 + 22.0;
            let name = if show_ext || r.up { &r.base } else { &r.name };
            let name = if r.up { ".." } else { name.as_str() };
            // Selected: weight 600; folders: 500.
            let name_font = if selected {
                super::fonts::semibold_at(13.0)
            } else if r.is_dir && !r.up {
                super::fonts::medium_at(13.0)
            } else {
                font.clone()
            };
            let g = if r.is_link && !selected {
                galley_italic(ui, name, name_font, base_color, cols.name.1 - name_x)
            } else {
                galley(ui, name, name_font, base_color, cols.name.1 - name_x)
            };
            painter.galley(pos2(name_x, cy - g.size().y / 2.0), g, base_color);
            if r.up {
                continue;
            }
            let muted = if selected {
                theme.selected
            } else if let Some(c) = fc {
                c
            } else {
                theme.muted
            };
            if let Some((x0, x1)) = cols.ext {
                let g = galley(ui, &r.ext, small.clone(), muted, x1 - x0);
                painter.galley(pos2(x0, cy - g.size().y / 2.0), g, muted);
            }
            let size = if r.is_dir { t.dir_sizes.get(&r.name).map(|s| fmt::size(*s)).unwrap_or_else(|| "—".into()) } else { fmt::size(r.size) };
            let size_color = if selected {
                theme.selected
            } else if r.is_dir {
                theme.muted
            } else {
                theme.text
            };
            let g = galley(ui, &size, small.clone(), size_color, cols.size.1 - cols.size.0);
            painter.galley(pos2(cols.size.1 - g.size().x, cy - g.size().y / 2.0), g, size_color);
            let g = galley(ui, &fmt::date(r.mtime), small.clone(), theme.muted, cols.date.1 - cols.date.0);
            painter.galley(pos2(cols.date.0, cy - g.size().y / 2.0), g, theme.muted);
            if let Some((x0, x1)) = cols.attr {
                let g = galley(ui, &fmt::mode(r.is_dir, r.is_link, r.mode), mono.clone(), theme.muted, x1 - x0);
                painter.galley(pos2(x0, cy - g.size().y / 2.0), g, theme.muted);
            }
        }
        // Clicks.
        let row_at = |p: Pos2| -> Option<usize> {
            let i = ((p.y - area.min.y) / ROW_H).floor();
            (i >= 0.0 && (i as usize) < n).then_some(i as usize)
        };
        if let Some(p) = resp.interact_pointer_pos() {
            let mods = ui.input(|i| i.modifiers);
            if resp.double_clicked() {
                double = row_at(p);
            } else if resp.clicked() {
                if let Some(i) = row_at(p) {
                    clicked = Some((i, mods, true));
                }
            } else if resp.middle_clicked() {
                middle = row_at(p);
            } else if resp.secondary_clicked() {
                menu_at = row_at(p).map(|i| (i, p));
            }
        }
        viewport.height()
    });
    app.panes[pi].page_rows = ((out.inner / ROW_H).floor() as usize).saturating_sub(1).max(1);
    if let Some(d) = drop
        && let Some(g) = &mut app.drag
    {
        g.drop = Some(d);
    }
    if let Some(i) = drag_from {
        super::dnd::start_rows(app, pi, i);
    }
    app.panes[pi].phase = (key, since);

    // Reading a folder that takes a while: after 0.15 s a sweep along the top of the list and the
    // rows dimmed, after 0.7 s a card (0.39.0's .reading-ind and .reading-card).
    if let Some((since, _, count, ref path)) = app.panes[pi].tab().reading {
        let el = since.elapsed().as_secs_f32();
        ui.ctx().request_repaint();
        if el > 0.15 {
            let p = ui.painter().with_clip_rect(body);
            p.rect_filled(body, 0.0, theme.pane.gamma_multiply(0.55));
            let bar = Rect::from_min_size(body.min, vec2(body.width(), 2.0));
            p.rect_filled(bar, 0.0, super::style::accent_soft(theme));
            // Eased like cubic-bezier(0.45, 0, 0.55, 1), 1.15 s a sweep, 35 % of the width.
            let t = ((el - 0.15) / 1.15).fract();
            let e = t * t * (3.0 - 2.0 * t);
            let w = body.width() * 0.35;
            let x = body.min.x - w + e * 4.0 * w;
            let steps = 24;
            for k in 0..steps {
                let f = k as f32 / steps as f32;
                let a = 1.0 - (f * 2.0 - 1.0).abs();
                let r = Rect::from_min_size(pos2(x + f * w, bar.min.y), vec2(w / steps as f32 + 0.5, 2.0));
                p.rect_filled(r, 0.0, theme.accent.gamma_multiply(a));
            }
        }
        if el > 0.7 {
            reading_card(ui, body, path, count, el, theme);
        }
    }

    if let Some((i, mods, _)) = clicked {
        app.set_active(pi);
        let t = app.panes[pi].tab_mut();
        if mods.ctrl || mods.command {
            t.toggle_selected(i);
        } else if mods.shift {
            let (a, b) = (t.cursor.min(i), t.cursor.max(i));
            for k in a..=b {
                t.set_selected(k, true);
            }
        }
        t.cursor = i;
        app.panes[pi].qs = None;
        app.quick.stale = true;
    }
    if let Some((i, at)) = menu_at {
        app.set_active(pi);
        app.panes[pi].tab_mut().cursor = i;
        app.quick.stale = true;
        app.menu = Some(row_menu(&MenuInfo::of(app.panes[pi].tab()), pi, at));
    }
    if let Some(i) = double {
        app.set_active(pi);
        app.panes[pi].tab_mut().cursor = i;
        cmds.push(Cmd::Open);
    }
    if let Some(i) = middle {
        let t = app.panes[pi].tab();
        let r = t.row(i).clone();
        if r.is_dir {
            let path = if r.up { fmt::parent(&t.path) } else { t.full(&r.name) };
            app.set_active(pi);
            commands::add_tab(app);
            app.load_dir(pi, path, LoadOpts::default());
        }
    }
}

/// What the row menu offers depends on what it works on.
struct MenuInfo {
    /// One entry (the cursor's, or the one selected), and whether it is a folder.
    one: Option<bool>,
    /// Music files, playlists or folders (their music) on this computer.
    music: bool,
    /// How many archives Unpack would take.
    archives: usize,
    sum_file: bool,
}

impl MenuInfo {
    fn of(t: &super::pane::Tab) -> MenuInfo {
        let targets = t.targets();
        let one = match targets.len() {
            1 => targets.into_iter().next(),
            _ => None,
        };
        MenuInfo {
            one: one.as_ref().map(|r| r.is_dir),
            music: t.archive.is_none()
                && !fmt::is_remote(&t.path)
                && t.targets().iter().any(|r| !r.up && (r.is_dir || super::music::is_music(&r.name) || super::music::is_playlist(&r.name))),
            archives: super::tools::unpackable(t).len(),
            sum_file: one.as_ref().is_some_and(|r| !r.is_dir && super::tools::sum_of_name(&r.name).is_some()),
        }
    }
}

/// The row menu, as in 0.39.0, at `at`.
fn row_menu(m: &MenuInfo, pi: usize, at: Pos2) -> super::menu::Menu {
    let mut menu = super::menu::Menu::new(at);
    menu.cmd("Open", "Enter", Cmd::Open);
    if m.one == Some(true) {
        menu.item("Open in new tab", "Middle-click", move |app| {
            let t = app.panes[pi].tab();
            let Some(r) = t.cursor_row().cloned() else { return };
            let path = if r.up { fmt::parent(&t.path) } else { t.full(&r.name) };
            app.set_active(pi);
            commands::add_tab(app);
            app.load_dir(pi, path, LoadOpts::default());
        });
        menu.cmd("Open in other panel", "", Cmd::OpenInOther);
    }
    menu.cmd("View", "F3", Cmd::View);
    menu.cmd("Edit", "F4", Cmd::Edit);
    if m.music {
        menu.sep();
        menu.cmd("Play", "Alt+Enter", Cmd::MusicPlay);
        menu.cmd("Add to queue", "Alt+Q", Cmd::MusicEnqueue);
    }
    menu.sep();
    menu.cmd("Copy to other panel…", "F5", Cmd::Copy);
    menu.cmd("Move to other panel…", "F6", Cmd::Move);
    if m.archives == 1 {
        menu.cmd("Unpack…", "Alt+F9", Cmd::Unpack);
    } else if m.archives > 1 {
        menu.cmd(&format!("Unpack {} archives…", m.archives), "Alt+F9", Cmd::Unpack);
    }
    menu.cmd("Pack into archive…", "Alt+P", Cmd::Pack);
    if m.one.is_some() {
        menu.cmd("Rename…", "F2", Cmd::Rename);
    }
    menu.cmd("Move to Trash", "F8", Cmd::Delete);
    menu.cmd("Permissions…", "", Cmd::Permissions);
    menu.sep();
    menu.cmd("Copy", "Ctrl+C", Cmd::ClipCopy);
    menu.cmd("Cut", "Ctrl+X", Cmd::ClipCut);
    menu.cmd("Paste", "Ctrl+V", Cmd::ClipPaste);
    menu.cmd("Copy full path", "Ctrl+Shift+C", Cmd::CopyPaths);
    menu.sep();
    menu.cmd("Calculate folder sizes", "Alt+Shift+Enter", Cmd::CalcAllSizes);
    menu.cmd("Create checksum file…", "Ctrl+K", Cmd::ChecksumCreate);
    if m.one == Some(false) {
        menu.cmd(if m.sum_file { "Verify checksums" } else { "Check against a hash…" }, "Ctrl+Shift+K", Cmd::ChecksumVerify);
    }
    menu.cmd("New folder…", "F7", Cmd::MkDir);
    menu.cmd("New file…", "Shift+F4", Cmd::NewFile);
    menu.cmd("Open terminal here", "F9", Cmd::Terminal);
    menu
}

/// Folder, file or "up" icon, drawn as shapes (no image files needed).
fn paint_icon(p: &egui::Painter, r: Rect, row: &Row, color: Color32) {
    paint_kind(p, r, row.up, row.is_dir, color);
}

/// The "up", folder or file icon in `r`.
pub(super) fn paint_kind(p: &egui::Painter, r: Rect, up: bool, is_dir: bool, color: Color32) {
    let s = r.width() / 16.0;
    let at = |x: f32, y: f32| pos2(r.min.x + x * s, r.min.y + y * s);
    if up {
        let st = Stroke::new(1.6, color);
        p.line_segment([at(8.0, 13.5), at(8.0, 3.0)], st);
        p.line_segment([at(3.5, 7.5), at(8.0, 3.0)], st);
        p.line_segment([at(12.5, 7.5), at(8.0, 3.0)], st);
    } else if is_dir {
        let tab = vec![at(1.5, 3.5), at(6.2, 3.5), at(7.8, 5.0), at(7.8, 5.6), at(1.5, 5.6)];
        p.add(egui::Shape::convex_polygon(tab, color, Stroke::NONE));
        p.rect_filled(Rect::from_min_max(at(1.5, 5.0), at(14.5, 13.5)), 1.5 * s, color);
    } else {
        let st = Stroke::new(1.2, color);
        let pts = vec![at(4.0, 1.6), at(9.2, 1.6), at(12.4, 4.8), at(12.4, 14.4), at(4.0, 14.4), at(4.0, 1.6)];
        p.add(egui::Shape::line(pts, st));
        p.add(egui::Shape::line(vec![at(9.0, 1.6), at(9.0, 5.0), at(12.4, 5.0)], st));
    }
    let _ = Align2::LEFT_TOP;
}

/// 0.8 s, 12 s, 1:05.
fn wait_text(s: f32) -> String {
    if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{} s", s.floor())
    } else {
        format!("{}:{:02}", (s / 60.0).floor(), (s % 60.0).floor())
    }
}

/// The card while a slow folder is read: three levels lighting up in turn, what is read and
/// where, how many entries so far and how long, and "Esc stops waiting".
fn reading_card(ui: &egui::Ui, body: Rect, path: &str, count: u64, el: f32, theme: &Theme) {
    let p = ui.painter();
    let w = (body.width() - 32.0).min(340.0);
    let text_w = w - 36.0 - 30.0 - 16.0;
    let name = fmt::base_name(path);
    let name = if name.is_empty() { path } else { name };
    let where_ = if fmt::is_proton(path) {
        "on Proton Drive, through Proton’s program, which takes a second or more per folder".to_string()
    } else if fmt::is_server(path) {
        let rest = path.split("://").nth(1).unwrap_or(path);
        let host = rest.split('/').next().unwrap_or("").rsplit('@').next().unwrap_or("").split(':').next().unwrap_or("");
        format!("on {}", if host.is_empty() { "the server" } else { host })
    } else {
        fmt::tilde(&fmt::parent(path))
    };
    let mut what = egui::text::LayoutJob::default();
    let tf = |font: FontId, color: Color32| egui::TextFormat { font_id: font, color, ..Default::default() };
    what.append("Reading ", 0.0, tf(FontId::proportional(13.0), theme.text));
    what.append(name, 0.0, tf(super::fonts::bold_at(13.0), theme.text));
    what.wrap = egui::text::TextWrapping::truncate_at_width(text_w);
    let g_what = p.layout_job(what);
    let mut wj = egui::text::LayoutJob::simple(where_, FontId::proportional(11.05), theme.muted, text_w);
    wj.wrap.max_rows = 2;
    let g_where = p.layout_job(wj);
    let small = FontId::proportional(11.7);
    let g_count = p.layout_no_wrap(if count > 0 { format!("{} entries", fmt::thousands(count)) } else { String::new() }, small.clone(), theme.accent);
    let g_time = p.layout_no_wrap(wait_text(el), small, theme.muted);
    let g_hint = p.layout_no_wrap("Esc stops waiting".into(), FontId::proportional(10.4), theme.muted);
    let text_h = g_what.size().y + g_where.size().y + 4.0 + g_count.size().y.max(g_time.size().y);
    let h = 16.0 + text_h + 4.0 + 6.0 + 1.0 + 8.0 + g_hint.size().y + 12.0;
    let r = Rect::from_center_size(body.center(), vec2(w, h));
    let shadow = egui::epaint::Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(71) };
    p.add(shadow.as_shape(r, 12.0));
    p.rect_stroke(r.expand(1.0), 13.0, Stroke::new(1.0, theme.accent.gamma_multiply(0.18)), egui::StrokeKind::Inside);
    p.rect(r, 12.0, theme.elev.gamma_multiply(0.92), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    // The levels: 30 px wide, 4 px high, 5 px apart, each lit in turn (1.2 s, 0.2 s apart).
    let lx = r.min.x + 18.0;
    let ly = r.min.y + 16.0 + text_h / 2.0 - 11.0;
    for k in 0..3 {
        let t = ((el + 1.2 - k as f32 * 0.2) / 1.2).fract();
        let up = if t < 0.45 { t / 0.45 } else { (1.0 - t) / 0.55 };
        let up = up * up * (3.0 - 2.0 * up);
        let scale = 0.45 + 0.55 * up;
        let alpha = 0.25 + 0.75 * up;
        let bar = Rect::from_min_size(pos2(lx, ly + k as f32 * 9.0), vec2(30.0 * scale, 4.0));
        p.rect_filled(bar, 2.0, theme.accent.gamma_multiply(alpha));
    }
    let tx = lx + 30.0 + 16.0;
    let mut y = r.min.y + 16.0;
    let line_h = g_what.size().y;
    p.galley(pos2(tx, y), g_what, theme.text);
    y += line_h;
    let wh = g_where.size().y;
    p.galley(pos2(tx, y), g_where, theme.muted);
    y += wh + 4.0;
    p.galley(pos2(tx, y), g_count, theme.accent);
    let tw = g_time.size().x;
    p.galley(pos2(r.max.x - 18.0 - tw, y), g_time, theme.muted);
    let hy = r.max.y - 12.0 - g_hint.size().y - 8.0;
    p.hline((r.min.x + 18.0)..=(r.max.x - 18.0), hy, Stroke::new(1.0, theme.border));
    let hw = g_hint.size().x;
    p.galley(pos2(r.center().x - hw / 2.0, hy + 8.0), g_hint, theme.muted);
}

/// The status line's counts from `Tab::totals`: what is here when nothing is selected, else
/// how much of it is ("3 of 15 selected, 1.2 MB of 7.4 MB").
fn status_text(s: &[u64; 7]) -> String {
    let count = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let (sel, all) = (s[2] + s[4], s[3] + s[5]);
    if all == 0 {
        "Empty folder".to_string()
    } else if sel == 0 {
        let mut parts = Vec::new();
        if s[5] > 0 {
            parts.push(count(s[5], "folder", "folders"));
        }
        if s[3] > 0 {
            parts.push(count(s[3], "file", "files"));
        }
        format!("{}, {}", parts.join(", "), fmt::size(s[1]))
    } else {
        format!("{sel} of {all} selected, {} of {}", fmt::size(s[0]), fmt::size(s[1]))
    }
}

#[cfg(test)]
mod status_tests {
    use super::status_text;

    #[test]
    fn says_what_is_here_or_what_is_selected() {
        assert_eq!(status_text(&[0, 7600, 0, 1, 0, 14, 0]), "14 folders, 1 file, 7.4 KB");
        assert_eq!(status_text(&[0, 0, 0, 0, 0, 0, 0]), "Empty folder");
        assert_eq!(status_text(&[0, 0, 0, 0, 0, 1, 0]), "1 folder, 0 B");
        assert_eq!(status_text(&[1200, 7600, 2, 3, 1, 12, 0]), "3 of 15 selected, 1.2 KB of 7.4 KB");
    }
}
