// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The third-octave analyser: bars in the accent colour with peak-hold ticks, −90 to 0 dBFS.
//! Pointing at a band shows its name and level. Used by the audio quick view and the music bar.

use super::theme::Theme;
use crate::recorder::BAND_NAMES;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Vec2};
use std::time::Instant;

const FLOOR: f32 = -90.0;

pub struct Bands {
    peaks: Vec<f32>,
    held: Vec<Instant>,
    shown: Vec<f32>,
    last: Instant,
}

impl Default for Bands {
    fn default() -> Self {
        Bands { peaks: Vec::new(), held: Vec::new(), shown: Vec::new(), last: Instant::now() }
    }
}

impl Bands {
    /// Draws `levels` (None: nothing plays, the bars fall to the floor). Returns whether
    /// anything still moves, so the caller keeps repainting.
    pub fn show(&mut self, ui: &mut egui::Ui, theme: &Theme, levels: Option<&[f32]>, height: f32) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.1);
        self.last = now;
        let n = levels.map_or(self.shown.len().max(BAND_NAMES.len()), <[f32]>::len);
        self.peaks.resize(n, FLOOR);
        self.held.resize(n, now);
        self.shown.resize(n, FLOOR);
        // The bars rise at once and fall 60 dB a second, as a meter's ballistics.
        for j in 0..n {
            let l = levels.and_then(|l| l.get(j)).copied().unwrap_or(FLOOR).max(FLOOR);
            self.shown[j] = if l >= self.shown[j] { l } else { (self.shown[j] - 60.0 * dt).max(l) };
            // Peak hold: stays 0.8 s, then falls 24 dB a second.
            if self.shown[j] >= self.peaks[j] {
                self.peaks[j] = self.shown[j];
                self.held[j] = now;
            } else if now.duration_since(self.held[j]).as_millis() > 800 {
                self.peaks[j] = (self.peaks[j] - 24.0 * dt).max(FLOOR);
            }
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let p = ui.painter_at(rect);
        let (top_h, label_h) = (13.0, 12.0);
        let plot_h = rect.height() - top_h - label_h - 2.0;
        let base = rect.top() + top_h + plot_h;
        let gap = 2.0;
        let bw = (rect.width() - gap * (n as f32 - 1.0)) / n.max(1) as f32;
        let y = |db: f32| base - (db - FLOOR) / -FLOOR * plot_h;
        for db in [-24.0, -48.0, -72.0] {
            p.hline(rect.x_range(), y(db).round(), egui::Stroke::new(1.0, theme.border));
        }
        let hover = resp.hover_pos().map(|h| (((h.x - rect.left()) / (bw + gap)) as usize).min(n.saturating_sub(1)));
        let mut moving = false;
        for j in 0..n {
            let x = rect.left() + j as f32 * (bw + gap);
            moving |= self.shown[j] > FLOOR + 0.5 || self.peaks[j] > FLOOR + 0.5;
            p.rect_filled(Rect::from_min_max(Pos2::new(x, y(self.shown[j])), Pos2::new(x + bw, base)), 0.0, theme.accent);
            if self.peaks[j] > FLOOR {
                let py = y(self.peaks[j]).round();
                p.rect_filled(Rect::from_min_max(Pos2::new(x, py), Pos2::new(x + bw, py + 1.0)), 0.0, theme.text);
            }
            if ["63", "250", "1k", "4k", "16k"].contains(&BAND_NAMES[j]) {
                p.text(Pos2::new(x + bw / 2.0, base + 2.0), Align2::CENTER_TOP, BAND_NAMES[j], FontId::proportional(9.0), theme.muted);
            }
        }
        if let Some(j) = hover.filter(|&j| j < n) {
            let db = |v: f32| if v <= FLOOR { "—".to_string() } else { format!("{} dB", v.round()) };
            let text = format!("{} Hz  {}  peak {}", BAND_NAMES[j], db(self.shown[j]), db(self.peaks[j]));
            p.text(Pos2::new(rect.right() - 4.0, rect.top() + 1.0), Align2::RIGHT_TOP, text, FontId::proportional(10.0), theme.text);
            let x = rect.left() + j as f32 * (bw + gap);
            p.rect_filled(Rect::from_min_max(Pos2::new(x, rect.top() + top_h), Pos2::new(x + bw, base)), 0.0, theme.text.gamma_multiply(0.15));
        }
        moving
    }
}
