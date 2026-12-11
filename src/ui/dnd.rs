// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Dragging inside the window, as 0.39.0 does it: rows onto the other panel or onto a folder
//! (copy, or move with Shift, through the F5/F6 dialog), and tabs along their bar or onto the
//! other panel's. Both panels are drawn in one frame, so each one notes whether the pointer is
//! over a place to drop and the release is handled after both are drawn.

use super::pane::Row;
use super::{App, commands};
use eframe::egui::{self, Color32, CursorIcon, FontId, Pos2, Stroke, pos2, vec2};

pub enum What {
    /// The rows taken (the selection when the row under the pointer was selected).
    Rows {
        from: usize,
        rows: Vec<Row>,
        sources: Vec<String>,
    },
    Tab {
        from: usize,
        idx: usize,
    },
}

#[derive(Clone, PartialEq)]
pub enum Drop {
    /// Into this folder: a folder row of panel `pane`, or the folder it shows.
    Dir { pane: usize, row: Option<usize>, dir: String },
    /// Before tab `at` of panel `pane` (its count: after the last).
    Tab { pane: usize, at: usize },
}

pub struct Drag {
    pub what: What,
    pub drop: Option<Drop>,
}

/// Starts dragging rows of panel `pi` from row `i`.
pub fn start_rows(app: &mut App, pi: usize, i: usize) {
    let t = app.panes[pi].tab();
    let Some(row) = (i < t.len()).then(|| t.row(i).clone()).filter(|r| !r.up) else { return };
    let rows = if t.selected.contains(&row.name) { t.targets() } else { vec![row] };
    let sources = rows.iter().map(|r| t.full(&r.name)).collect();
    app.drag = Some(Drag { what: What::Rows { from: pi, rows, sources }, drop: None });
}

pub fn start_tab(app: &mut App, pi: usize, idx: usize) {
    app.drag = Some(Drag { what: What::Tab { from: pi, idx }, drop: None });
}

/// Where rows dropped at row `over` (None: below the rows) of panel `pi` would go.
pub fn row_target(app: &App, pi: usize, over: Option<usize>) -> Option<Drop> {
    let Some(Drag { what: What::Rows { from, rows, .. }, .. }) = &app.drag else { return None };
    let t = app.panes[pi].tab();
    if let Some(r) = over.filter(|&i| i < t.len()).map(|i| t.row(i))
        && r.is_dir
        && !r.up
        && !(*from == pi && rows.iter().any(|d| d.name == r.name))
    {
        return Some(Drop::Dir { pane: pi, row: over, dir: t.full(&r.name) });
    }
    (*from != pi).then(|| Drop::Dir { pane: pi, row: None, dir: t.path.clone() })
}

/// Called before the panels draw: they set the drop target again if the pointer is over one.
pub fn begin_frame(app: &mut App) {
    if let Some(d) = &mut app.drag {
        d.drop = None;
    }
}

/// After both panels are drawn: the drag image and cursor while dragging, the drop on release.
pub fn end_frame(app: &mut App, ctx: &egui::Context) {
    let Some(d) = &app.drag else { return };
    let (released, esc, shift, pos) =
        ctx.input(|i| (!i.pointer.any_down(), i.key_pressed(egui::Key::Escape), i.modifiers.shift, i.pointer.latest_pos()));
    if esc {
        app.drag = None;
        return;
    }
    if !released {
        ctx.set_cursor_icon(match (&d.what, &d.drop) {
            (What::Tab { .. }, _) => CursorIcon::Grabbing,
            (_, None) => CursorIcon::NoDrop,
            (_, Some(_)) if shift => CursorIcon::Move,
            _ => CursorIcon::Copy,
        });
        if let (What::Rows { rows, .. }, Some(p)) = (&d.what, pos) {
            ghost(app, ctx, rows, p);
        }
        ctx.request_repaint();
        return;
    }
    let Some(Drag { what, drop }) = app.drag.take() else { return };
    match (what, drop) {
        (What::Rows { from, rows, sources }, Some(Drop::Dir { pane, dir, .. })) => {
            let op = if shift { "move" } else { "copy" };
            let src_dir = app.panes[from].tab().path.clone();
            if app.panes[pane].tab().archive.is_some() && dir.starts_with(&app.panes[pane].tab().path) {
                return app.error("Archives are read-only here: files can be copied out of them, not into them.");
            }
            commands::transfer_dialog(
                app,
                op,
                &rows,
                sources,
                format!("{}/", dir.trim_end_matches('/')),
                src_dir,
                app.panes[from].tab().archive.is_some(),
            );
        }
        (What::Tab { from, idx }, Some(Drop::Tab { pane, at })) => move_tab(app, from, idx, pane, at),
        _ => {}
    }
}

/// What follows the pointer: the row's icon and name (or how many), translucent.
fn ghost(app: &App, ctx: &egui::Context, rows: &[Row], p: Pos2) {
    let theme = &app.theme;
    let text = if rows.len() == 1 { rows[0].name.clone() } else { format!("{} items", rows.len()) };
    let font = FontId::proportional(13.0);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("qommander-drag")));
    let g = painter.layout_no_wrap(text, font, theme.text.gamma_multiply(0.85));
    let r = egui::Rect::from_min_size(p + vec2(12.0, 10.0), vec2(g.size().x + 34.0, 24.0));
    painter.rect(r, 4.0, theme.pane.gamma_multiply(0.85), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let icon = egui::Rect::from_center_size(pos2(r.min.x + 14.0, r.center().y), vec2(16.0, 16.0));
    let dir = rows.len() == 1 && rows[0].is_dir;
    super::list::paint_kind(&painter, icon, false, dir, if dir { theme.accent } else { theme.muted });
    painter.galley(pos2(r.min.x + 26.0, r.center().y - g.size().y / 2.0), g, Color32::PLACEHOLDER);
}

/// Moves tab `from` of panel `src` to before tab `at` of panel `dst` (as 0.39.0's moveTab).
pub fn move_tab(app: &mut App, src: usize, from: usize, dst: usize, at: usize) {
    if src == dst {
        let p = &mut app.panes[src];
        let to = if at > from { at - 1 } else { at };
        if to == from || to >= p.tabs.len() {
            return;
        }
        let cur_id = p.tabs[p.cur].id;
        let t = p.tabs.remove(from);
        p.tabs.insert(to, t);
        p.cur = p.tabs.iter().position(|t| t.id == cur_id).unwrap_or(0);
        app.save_soon();
        return;
    }
    if app.panes[src].tabs.len() < 2 {
        return app.toast("A panel keeps at least one tab");
    }
    let tab = app.panes[src].tabs.remove(from);
    let s = &mut app.panes[src];
    if from < s.cur || s.cur >= s.tabs.len() {
        s.cur = s.cur.saturating_sub(1);
    }
    let d = &mut app.panes[dst];
    let at = at.min(d.tabs.len());
    d.tabs.insert(at, tab);
    d.cur = at;
    for pi in [src, dst] {
        let p = &mut app.panes[pi];
        p.watched = None;
        p.qs = None;
        app.refresh(pi);
    }
    app.set_active(dst);
    app.quick.stale = true;
    app.save_soon();
}

/// Whether the dragged tab would stay where it is if dropped before `at` of panel `pi`.
pub fn tab_stays(app: &App, pi: usize, at: usize) -> bool {
    matches!(&app.drag, Some(Drag { what: What::Tab { from, idx }, .. }) if *from == pi && (at == *idx || at == idx + 1))
}

pub fn dragging_tab(app: &App, pi: usize, i: usize) -> bool {
    matches!(&app.drag, Some(Drag { what: What::Tab { from, idx }, .. }) if *from == pi && *idx == i)
}

pub fn dragging_tab_any(app: &App) -> bool {
    matches!(&app.drag, Some(Drag { what: What::Tab { .. }, .. }))
}

pub fn dragging_rows(app: &App) -> bool {
    matches!(&app.drag, Some(Drag { what: What::Rows { .. }, .. }))
}

/// Puts the selected names (or the one under the cursor) on the clipboard to copy or move
/// (Ctrl+C, Ctrl+X); their paths go on the system clipboard as text too.
pub fn clip_store(app: &mut App, cut: bool) {
    if cut && app.tab().archive.is_some() {
        return app.error("Cutting isn't possible inside an archive: archives are read-only here. Copy files out with F5, or unpack it with Alt+F9.");
    }
    let t = app.tab();
    let paths: Vec<String> = t.targets().iter().map(|r| t.full(&r.name)).collect();
    if paths.is_empty() {
        return;
    }
    app.ctx.copy_text(paths.join("\n"));
    app.toast(format!("{} {} item(s) — paste with Ctrl+V", if cut { "Cut" } else { "Copied" }, paths.len()));
    app.clip = Some((cut, paths));
}

/// Ctrl+V: copies (or moves, after Ctrl+X) them into the active panel's folder, without asking:
/// a copy whose name is taken gets a new name, a move skips it.
pub fn clip_paste(app: &mut App) {
    let Some((cut, paths)) = app.clip.clone() else { return app.toast("Clipboard is empty") };
    if app.tab().archive.is_some() {
        return app.error("Pasting isn't possible inside an archive: archives are read-only here. Copy files out with F5, or unpack it with Alt+F9.");
    }
    let dest = format!("{}/", app.tab().path.trim_end_matches('/'));
    let verify = app.settings.verify.clone();
    let (op, conflict) = if cut { ("move", "skip") } else { ("copy", "rename") };
    commands::start_transfer(app, op, paths, dest, conflict, &verify);
    if cut {
        app.clip = None;
    }
}
