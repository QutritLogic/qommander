// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! A searchable list in a wide dialog, as 0.39.0 draws it: the command palette (F1), folder
//! history, popular folders. A search field, the rows (a group column on the left, keys on the
//! right), a hint and the buttons.

use super::commands::{self, Cmd};
use super::dialogs::{Item, ItemAction, Look, Outcome};
use super::{App, LoadOpts, fonts};
use eframe::egui::{self, Align2, Color32, FontId, Key, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

pub struct PickList {
    pub placeholder: String,
    pub hint: String,
    pub items: Vec<Item>,
    /// Buttons left of Close, with the command each runs after closing.
    pub buttons: Vec<(String, Cmd)>,
    query: String,
    cur: usize,
    first: bool,
}

impl PickList {
    pub fn new(placeholder: &str, hint: &str, items: Vec<Item>) -> PickList {
        let mut p = PickList { placeholder: placeholder.into(), hint: hint.into(), items, buttons: vec![], query: String::new(), cur: 0, first: true };
        p.cur = p.items.iter().position(|it| !it.info).unwrap_or(0);
        p
    }
}

const ROW_H: f32 = 24.0;
const GROUP_W: f32 = 110.0;
const BAR_W: f32 = 70.0;

/// A key in a small box: 11 px mono, muted, framed with the border. Returns its width.
fn paint_kbd(ui: &Ui, right: f32, cy: f32, text: &str, theme: &super::theme::Theme) -> f32 {
    let p = ui.painter();
    let g = p.layout_no_wrap(text.to_string(), FontId::monospace(11.0), theme.muted);
    let w = g.size().x + 10.0;
    let r = Rect::from_min_size(pos2(right - w, cy - 8.5), vec2(w, 17.0));
    p.rect_stroke(r, 4.0, Stroke::new(1.0, theme.border), StrokeKind::Inside);
    p.galley(pos2(r.min.x + 5.0, cy - g.size().y / 2.0), g, theme.muted);
    w
}

pub fn draw(app: &mut App, ui: &mut Ui, pl: &mut PickList, cmds: &mut Vec<Cmd>) -> Outcome {
    use egui::class::HasClasses;
    let theme = app.theme.clone();
    ui.spacing_mut().item_spacing.y = 8.0;
    let before = pl.query.clone();
    let r = ui.add(
        egui::TextEdit::singleline(&mut pl.query)
            .font(FontId::proportional(14.0))
            .hint_text(egui::RichText::new(pl.placeholder.as_str()).size(14.0))
            .desired_width(f32::INFINITY)
            .with_class(super::style::SEARCH),
    );
    if pl.first {
        r.request_focus();
        pl.first = false;
    }
    let words: Vec<String> = pl.query.to_lowercase().split_whitespace().map(str::to_string).collect();
    let shown: Vec<usize> = (0..pl.items.len())
        .filter(|&i| {
            let it = &pl.items[i];
            let text = format!("{} {} {} {}", it.group, it.label, it.detail, it.keys.join(" ")).to_lowercase();
            words.iter().all(|w| text.contains(w))
        })
        .collect();
    if pl.query != before {
        pl.cur = shown.iter().position(|&i| !pl.items[i].info).unwrap_or(0);
    }
    let (down, up, pgdn, pgup, enter, ctrl) = ui.input(|i| {
        (
            i.key_pressed(Key::ArrowDown),
            i.key_pressed(Key::ArrowUp),
            i.key_pressed(Key::PageDown),
            i.key_pressed(Key::PageUp),
            i.key_pressed(Key::Enter),
            i.modifiers.ctrl,
        )
    });
    let n = shown.len();
    let step: isize = if down {
        1
    } else if up {
        -1
    } else if pgdn {
        10
    } else if pgup {
        -10
    } else {
        0
    };
    if n > 0 && step != 0 {
        pl.cur = (pl.cur as isize + step).clamp(0, n as isize - 1) as usize;
    }
    pl.cur = pl.cur.min(n.saturating_sub(1));

    // The list takes what the hint and the buttons leave.
    let hint_h = {
        let g = ui.painter().layout(pl.hint.clone(), FontId::proportional(12.0), theme.muted, ui.available_width());
        g.size().y
    };
    let list_h = (ui.available_height() - hint_h - 8.0 - 10.0 - 28.0).max(80.0);
    let grouped = pl.items.iter().any(|it| !it.group.is_empty());
    let barred = pl.items.iter().any(|it| it.bar.is_some());
    let mut picked: Option<(usize, bool)> = None;
    egui::ScrollArea::vertical().max_height(list_h).min_scrolled_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let w = ui.available_width();
        let mut prev_group: Option<&str> = None;
        for (row, &i) in shown.iter().enumerate() {
            let it = &pl.items[i];
            let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
            let p = ui.painter();
            let cy = rect.center().y;
            let selected = row == pl.cur;
            if selected {
                p.rect_filled(rect, 5.0, super::style::accent_soft(&theme));
                p.rect_stroke(rect, 5.0, Stroke::new(1.0, theme.accent), StrokeKind::Inside);
                if step != 0 {
                    resp.scroll_to_me(None);
                }
            }
            // A shortcut that only works in the panels reads as normal text (grey would say it
            // can't be used), with a small "in the panels" note by its keys.
            let fg = theme.text;
            let mut x = rect.min.x;
            let mut right = rect.max.x - 10.0;
            if grouped {
                // The group's name once, right-aligned against a line.
                let gx = x + GROUP_W;
                p.vline(gx - 0.5, rect.y_range(), Stroke::new(1.0, theme.border));
                if prev_group != Some(it.group.as_str()) {
                    p.text(pos2(gx - 14.0, cy), Align2::RIGHT_CENTER, &it.group, fonts::semibold_at(13.0), fg);
                }
                x = gx + 14.0;
            } else if barred {
                let frac = it.bar.unwrap_or(0.0).clamp(0.04, 1.0);
                let bar = Rect::from_min_size(pos2(x + 10.0, cy - 3.0), vec2(BAR_W - 10.0, 6.0));
                p.rect_filled(bar, 3.0, theme.border);
                p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * frac, 6.0)), 3.0, theme.accent);
                x += BAR_W + 14.0;
            } else {
                x += 10.0;
            }
            prev_group = Some(it.group.as_str());
            // Keys (or the muted note) on the right.
            if it.here {
                let g = p.layout_no_wrap(it.keys.join(" "), FontId::proportional(11.0), theme.muted);
                right -= g.size().x;
                p.galley(pos2(right, cy - g.size().y / 2.0), g, theme.muted);
            } else {
                for k in it.keys.iter().rev() {
                    right -= paint_kbd(ui, right, cy, k, &theme) + 6.0;
                }
                if it.info {
                    let g = p.layout_no_wrap("in the panels".into(), FontId::proportional(11.0), theme.muted);
                    right -= g.size().x + 4.0;
                    p.galley(pos2(right, cy - g.size().y / 2.0), g, theme.muted);
                    right -= 6.0;
                }
                right += 6.0;
            }
            let room = (right - 14.0 - x).max(20.0);
            let job = label_job(it, fg, &theme, room);
            let g = ui.painter().layout_job(job);
            ui.painter().galley(pos2(x, cy - g.size().y / 2.0), g, fg);
            if resp.clicked() {
                pl.cur = row;
                picked = Some((i, ui.input(|i| i.modifiers.ctrl)));
            }
        }
        if shown.is_empty() {
            ui.label(egui::RichText::new("Nothing matches").size(12.0).color(theme.muted));
        }
    });
    let hint = egui::Label::new(egui::RichText::new(pl.hint.as_str()).size(12.0).color(theme.muted)).wrap();
    ui.add(hint);
    // Buttons: the list's own, then Close.
    let mut run: Option<Cmd> = None;
    let mut close = false;
    ui.add_space(10.0 - 8.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if ui.button("Close").clicked() {
            close = true;
        }
        for (label, cmd) in pl.buttons.iter().rev() {
            if ui.button(label.as_str()).clicked() {
                run = Some(*cmd);
            }
        }
    });
    if let Some(c) = run {
        cmds.push(c);
        return Outcome::Close;
    }
    if close {
        return Outcome::Close;
    }
    if enter && let Some(&i) = shown.get(pl.cur) {
        picked = Some((i, ctrl));
    }
    // Delete removes the item unless it is deleting typed text.
    let delete = ui.input(|i| i.key_pressed(Key::Delete)) && (pl.query.is_empty() || !r.has_focus());
    if delete && let Some(del) = shown.get(pl.cur).and_then(|&i| pl.items[i].delete.clone()) {
        let target = std::rc::Rc::as_ptr(&del) as *const () as usize;
        del(app);
        pl.items.retain(|it| it.delete.as_ref().is_none_or(|d| std::rc::Rc::as_ptr(d) as *const () as usize != target));
        pl.cur = pl.cur.min(shown.len().saturating_sub(2));
    }
    let Some((i, ctrl)) = picked else {
        return Outcome::Keep;
    };
    if pl.items[i].info {
        return Outcome::Keep;
    }
    match pl.items[i].action.clone() {
        ItemAction::Cmd(c) => {
            cmds.push(c);
            Outcome::Close
        }
        ItemAction::Go(p) => Outcome::Then(Box::new(move |app| {
            if ctrl {
                commands::add_tab(app);
            }
            let a = app.active;
            app.load_dir(a, p, LoadOpts::default());
        })),
        ItemAction::Mount(dev) => Outcome::Then(Box::new(move |app| super::dialogs::mount_and_go(app, dev))),
        ItemAction::Run(f) => Outcome::Then(Box::new(move |app| f(app))),
        ItemAction::None => Outcome::Keep,
    }
}

/// The row's text: plain, a path (the name in bold, its folder muted) or code.
fn label_job(it: &Item, fg: Color32, theme: &super::theme::Theme, room: f32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let fmt = |font: FontId, color: Color32| TextFormat { font_id: font, color, ..Default::default() };
    match it.look {
        Look::Plain => {
            job.append(&it.label, 0.0, fmt(FontId::proportional(13.0), fg));
            if !it.detail.is_empty() {
                job.append(&it.detail, 10.0, fmt(FontId::proportional(11.5), theme.muted));
            }
        }
        Look::Path => {
            job.append(&it.label, 0.0, fmt(fonts::bold_at(13.0), fg));
            job.append(&it.detail, 4.0, fmt(FontId::proportional(13.0), theme.muted));
        }
        Look::Code => job.append(&it.label, 0.0, fmt(FontId::monospace(13.0), fg)),
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    job
}
