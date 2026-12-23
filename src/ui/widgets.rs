// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Check boxes, sliders and drop-down lists drawn like the web window's, which took them from
//! the desktop's toolkit: a 12 px box (white with a grey rim, or blue with a white tick), a thin
//! track with a round grey thumb, and a box with a ▾ for a list. The check boxes and sliders keep
//! the toolkit's colours, the same in every theme; the drop-down lists take the theme's.

use super::theme::Theme;
use eframe::egui::{self, Color32, Rect, Response, Sense, Stroke, Ui, pos2, vec2};

const BLUE: Color32 = Color32::from_rgb(0x35, 0x84, 0xe4);
const RIM: Color32 = Color32::from_rgb(0x55, 0x5a, 0x61);
const TRACK: Color32 = Color32::from_rgb(0x45, 0x4a, 0x51);
const THUMB: Color32 = Color32::from_rgb(0xd2, 0xd2, 0xd2);

/// Faded, as the stylesheet does for options that don't apply (opacity 0.45).
pub const OFF: f32 = 0.45;

/// A check box with its label, 18 px high; the whole line toggles it.
pub fn check(ui: &mut Ui, on: &mut bool, text: &str, theme: &Theme) -> Response {
    let font = egui::FontId::proportional(13.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, theme.text);
    let size = vec2(22.0 + galley.size().x, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let p = ui.painter();
    let b = Rect::from_min_size(pos2(rect.min.x + 2.0, rect.center().y - 6.0), vec2(12.0, 12.0));
    if *on {
        p.rect_filled(b, 2.5, BLUE);
        let at = |x: f32, y: f32| pos2(b.min.x + x, b.min.y + y);
        p.add(egui::Shape::line(vec![at(2.6, 5.8), at(5.2, 8.4), at(10.0, 3.2)], Stroke::new(1.9, Color32::WHITE)));
    } else {
        p.rect_filled(b, 2.5, RIM);
        p.rect_filled(b.shrink(2.0), 1.0, Color32::WHITE);
    }
    p.galley(pos2(rect.min.x + 22.0, rect.center().y - galley.size().y / 2.0), galley, theme.text);
    resp
}

/// A slider `width` wide over `min..=max` in steps of `step`; dims itself when not `enabled`.
pub fn slider(ui: &mut Ui, value: &mut f32, min: f32, max: f32, step: f32, width: f32, enabled: bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, 20.0), if enabled { Sense::click_and_drag() } else { Sense::hover() });
    let knob = 8.0;
    let (x0, x1) = (rect.min.x + knob, rect.max.x - knob);
    if enabled
        && (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        let v = ((min + t * (max - min) - min) / step).round() * step + min;
        let v = (v * 1000.0).round() / 1000.0;
        if (v - *value).abs() > 1e-4 {
            *value = v.clamp(min, max);
            resp.mark_changed();
        }
    }
    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let x = x0 + t * (x1 - x0);
    let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.55) };
    let p = ui.painter();
    let y = rect.center().y;
    p.rect_filled(Rect::from_min_max(pos2(rect.min.x, y - 2.5), pos2(rect.max.x, y + 2.5)), 2.5, fade(TRACK));
    p.rect_filled(Rect::from_min_max(pos2(rect.min.x, y - 2.5), pos2(x, y + 2.5)), 2.5, fade(BLUE));
    let thumb = if enabled && (resp.hovered() || resp.dragged()) { Color32::from_rgb(0xe4, 0xe4, 0xe4) } else { THUMB };
    p.circle_filled(pos2(x, y), knob, fade(thumb));
    resp
}

/// How a closed drop-down looks: a box in the theme's colours (from the visuals the theme sets:
/// its raised fill, the hover fill and the border), with the text and a ▾ in the text colour.
pub fn select_face(ui: &Ui, rect: Rect, text: &str, size: f32, hovered: bool, enabled: bool) {
    let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(OFF) };
    let w = &ui.visuals().widgets;
    let (fill, rim) = if hovered && enabled { (w.hovered.bg_fill, w.hovered.bg_stroke.color) } else { (w.inactive.bg_fill, w.inactive.bg_stroke.color) };
    let ink = ui.visuals().text_color();
    let p = ui.painter();
    p.rect_filled(rect, 4.0, fade(rim));
    p.rect_filled(rect.shrink(1.0), 3.5, fade(fill));
    let galley = p.layout(text.to_string(), egui::FontId::proportional(size), fade(ink), f32::INFINITY);
    let clip = Rect::from_min_max(rect.min, pos2(rect.max.x - 30.0, rect.max.y));
    p.with_clip_rect(clip).galley(pos2(rect.min.x + 14.0, rect.center().y - galley.size().y / 2.0), galley, fade(ink));
    let c = pos2(rect.max.x - 14.0, rect.center().y + 1.0);
    p.add(egui::Shape::convex_polygon(vec![pos2(c.x - 5.0, c.y - 3.0), pos2(c.x + 5.0, c.y - 3.0), pos2(c.x, c.y + 2.5)], fade(ink), Stroke::NONE));
}

/// The width a drop-down needs for `text`: its padding and arrow around it.
pub fn select_width_for(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(size), Color32::WHITE).size().x + 14.0 + 44.0
}

/// A drop-down list `width` wide (33 px high); `value` is one of the options' values.
/// Returns whether the choice changed.
pub fn select(ui: &mut Ui, _id: &str, value: &mut String, options: &[(&str, &str)], width: f32) -> bool {
    let shown = options.iter().find(|(v, _)| v == value).map_or(value.as_str(), |(_, l)| l).to_string();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 33.0), Sense::click());
    select_face(ui, rect, &shown, 13.0, resp.hovered(), true);
    let mut changed = false;
    egui::Popup::menu(&resp).width(width).show(|ui| {
        for (v, l) in options {
            if ui.selectable_label(value == v, *l).clicked() {
                *value = v.to_string();
                changed = true;
                ui.close();
            }
        }
    });
    changed
}

/// The width a small button needs for the wider of two glyphs it switches between, so the
/// switch doesn't move what is beside it.
pub fn toggle_glyph_width(ui: &Ui, a: &str, b: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let w = |g: &str| ui.painter().layout_no_wrap(g.to_string(), font.clone(), Color32::WHITE).size().x;
    w(a).max(w(b)) + 2.0 * ui.spacing().button_padding.x
}

// ── menus ──────────────────────────────────────────────────────────────

/// A menu's frame: raised, bordered, 8 px corners, 4 px padding.
pub fn menu_frame(theme: &Theme) -> egui::Frame {
    egui::Frame::new()
        .fill(theme.elev)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(8)
        .inner_margin(egui::Margin::same(4))
        .shadow(egui::epaint::Shadow { offset: [0, 12], blur: 30, spread: 0, color: Color32::from_black_alpha(115) })
}

/// `text` in one line; when it is too wide, its start gives way to "…" (a path keeps its name).
pub fn start_cut(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) -> std::sync::Arc<egui::Galley> {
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
    ui.painter().layout_no_wrap(std::iter::once('…').chain(chars[lo..].iter().copied()).collect(), font, color)
}
