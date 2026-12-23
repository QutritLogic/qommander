// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Several selected audio files in quick view: one waveform each, stacked, with the basics
//! under it, and one plays at a time. Each row keeps a small overview of its peaks; decoded
//! audio is kept for playing again while it fits in `KEEP` samples, otherwise decoded again.

use super::App;
use super::audio::{bits_name, channels_name, column_count, db, draw_columns, fmt_db, fmt_rate, fmt_time, set_setting, setting};
use crate::audiolevels::{Group, Levels, Pcm};
use crate::bus::Manager;
use crate::clip::{Clip, Span};
use eframe::egui::{self, Color32, Pos2, RichText, Sense, Stroke, Vec2, class::HasClasses};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX: usize = 50;
const COLS: usize = 2048;
const KEEP: usize = 64 << 20;

/// Analyses of an older stacked view stop once a newer one starts.
static EPOCH: AtomicU64 = AtomicU64::new(1);

struct Row {
    path: String,
    name: String,
    size: u64,
    info: Option<Value>,
    levels: Option<Result<Levels, String>>,
    pcm: Option<Arc<Pcm>>,
    decoding: bool,
    /// Its samples count towards `KEEP` and stay after it has played.
    keep: bool,
    /// The overview squeezed or stretched to the pixels drawn across the width: (min, max, rms) per column.
    drawn: Option<(usize, Vec<Vec<(f32, f32, f32)>>)>,
}

impl Row {
    fn duration(&self) -> f64 {
        match &self.levels {
            Some(Ok(l)) if l.sample_rate > 0 => l.frames as f64 / l.sample_rate as f64,
            _ => 0.0,
        }
    }
}

pub struct Multi {
    pub key: String,
    total: usize,
    rows: Vec<Row>,
    current: Option<String>,
    scroll_to: bool,
    playing: Option<usize>,
    /// The row asked for last: one that had to be decoded first plays only if it still is.
    wanted: Option<usize>,
    paused_at: f64,
    next: usize,
    kept: usize,
    epoch: u64,
    bands: super::analyzer::Bands,
}

/// The selected audio files of the active tab, in list order, when more than one is.
pub fn selected(app: &App) -> Vec<(String, u64)> {
    let t = app.tab();
    if t.selected.len() < 2 || crate::ui::fmt::is_proton(&t.path) {
        return Vec::new();
    }
    t.rows()
        .filter(|r| !r.up && !r.is_dir && t.selected.contains(&r.name) && super::audio::is_audio(&r.name))
        .map(|r| (r.name.clone(), r.size))
        .collect()
}

pub fn key_of(base: &str, files: &[(String, u64)]) -> String {
    std::iter::once(base).chain(files.iter().take(MAX).map(|(n, _)| n.as_str())).collect::<Vec<_>>().join("\n")
}

pub fn close(app: &mut App) {
    if let Some(m) = app.multi.take() {
        if m.playing.is_some() {
            app.handle.state::<Clip>().stop();
        }
        crate::audiolevels::audio_cancel(Group::Multi, EPOCH.fetch_add(1, Ordering::Relaxed) + 1);
    }
}

/// Shows the stacked view of `files` in `base` (or keeps it, following the cursor).
pub fn show(app: &mut App, base: &str, files: Vec<(String, u64)>, cursor: Option<String>) {
    let key = key_of(base, &files);
    if app.multi.as_ref().is_none_or(|m| m.key != key) {
        super::audio::close(app);
        close(app);
        let epoch = EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
        let rows = files
            .iter()
            .take(MAX)
            .map(|(name, size)| Row {
                path: super::fmt::join(base, name),
                name: name.clone(),
                size: *size,
                info: None,
                levels: None,
                pcm: None,
                decoding: false,
                keep: false,
                drawn: None,
            })
            .collect();
        app.multi = Some(Multi {
            key: key.clone(),
            total: files.len(),
            rows,
            current: None,
            scroll_to: false,
            playing: None,
            wanted: None,
            paused_at: 0.0,
            next: 0,
            kept: 0,
            epoch,
            bands: Default::default(),
        });
        // Two at a time.
        load_next(app, &key);
        load_next(app, &key);
    }
    set_current(app, cursor);
}

fn set_current(app: &mut App, path: Option<String>) {
    let auto = setting(app, "audioAutoplay");
    let Some(m) = app.multi.as_mut() else { return };
    let i = path.as_ref().and_then(|p| m.rows.iter().position(|r| &r.path == p));
    let now = i.map(|i| m.rows[i].path.clone());
    if m.current == now {
        return;
    }
    m.current = now;
    m.scroll_to = true;
    if let Some(i) = i.filter(|&i| auto && m.playing != Some(i)) {
        play_row(app, i, 0.0);
    }
}

fn load_next(app: &mut App, key: &str) {
    let Some(m) = app.multi.as_mut().filter(|m| m.key == key) else { return };
    let Some(i) = (m.next < m.rows.len()).then_some(m.next) else { return };
    m.next += 1;
    let (path, epoch) = (m.rows[i].path.clone(), m.epoch);
    let key = key.to_string();
    app.spawn(
        move || {
            let info = crate::audioinfo::audio_info(path.clone()).ok().and_then(|i| serde_json::to_value(i).ok());
            (info, crate::audiolevels::audio_levels(path, false, COLS, Group::Multi, epoch))
        },
        move |app, (info, levels)| {
            let Some(m) = app.multi.as_mut().filter(|m| m.key == key) else { return };
            m.rows[i].info = info;
            m.rows[i].levels = Some(levels);
            load_next(app, &key);
        },
    );
}

/// Makes row `i` the one that plays (stopping whatever played) and plays it from `t` seconds.
fn play_row(app: &mut App, i: usize, t: f64) {
    let looping = setting(app, "audioLoop");
    let Some(m) = app.multi.as_mut() else { return };
    let Some(row) = m.rows.get_mut(i) else { return };
    m.wanted = Some(i);
    let Some(pcm) = row.pcm.clone() else {
        // Not decoded yet (or let go to save memory): decode, then play.
        if row.duration() == 0.0 || row.decoding {
            return;
        }
        row.decoding = true;
        let (path, key) = (row.path.clone(), m.key.clone());
        app.spawn(
            move || crate::audiolevels::decode_path(&path, &|| false),
            move |app, r| {
                let Some(m) = app.multi.as_mut().filter(|m| m.key == key) else { return };
                m.rows[i].decoding = false;
                match r {
                    Ok(pcm) => {
                        // Kept while this row plays in any case; after that while it fits.
                        let size = pcm.channels.len() * pcm.channels.first().map_or(0, Vec::len);
                        let keep = m.kept + size <= KEEP;
                        if keep {
                            m.kept += size;
                        }
                        m.rows[i].keep = keep;
                        m.rows[i].pcm = Some(Arc::new(pcm));
                        if m.wanted == Some(i) {
                            play_row(app, i, t);
                        } else if !keep {
                            m.rows[i].pcm = None;
                        }
                    }
                    Err(e) => {
                        let name = m.rows[i].name.clone();
                        app.error(format!("Can't play {name}: {e}"));
                    }
                }
            },
        );
        return;
    };
    let frames = pcm.channels.first().map_or(0, Vec::len) as u64;
    let from = ((t * pcm.rate as f64) as u64).min(frames.saturating_sub(1));
    if let Some(j) = m.playing.filter(|&j| j != i && !m.rows[j].keep) {
        m.rows[j].pcm = None;
    }
    m.playing = Some(i);
    m.paused_at = t;
    let span = Span { from, start: 0, end: frames, looping };
    // The playing row keeps its samples for the clip; the clip holds its own reference.
    super::music::pause_for_preview(app);
    if let Err(e) = app.handle.state::<Clip>().play(pcm, span) {
        app.error(e);
    }
}

fn position(app: &App) -> Option<f64> {
    let m = app.multi.as_ref()?;
    let row = &m.rows[m.playing?];
    let rate = match &row.levels {
        Some(Ok(l)) => l.sample_rate as f64,
        _ => return None,
    };
    app.handle.state::<Clip>().position().map(|f| f as f64 / rate)
}

/// Ctrl+P: plays the file under the cursor, or pauses.
pub fn toggle_play(app: &mut App) {
    if let Some(t) = position(app) {
        app.handle.state::<Clip>().stop();
        if let Some(m) = app.multi.as_mut() {
            m.paused_at = t;
            m.wanted = None;
        }
        return;
    }
    let Some(m) = app.multi.as_ref() else { return };
    let Some(i) = m.current.as_ref().and_then(|c| m.rows.iter().position(|r| &r.path == c)).or(m.playing) else { return };
    let from = if m.playing == Some(i) && m.paused_at < m.rows[i].duration() - 0.01 { m.paused_at } else { 0.0 };
    play_row(app, i, from);
}

/// The row playing now: its path, how far in and how long (seconds).
pub fn now_playing(app: &App) -> Option<(String, f64, f64)> {
    let at = position(app)?;
    let m = app.multi.as_ref()?;
    let row = &m.rows[m.playing?];
    Some((row.path.clone(), at, row.duration()))
}

pub fn loop_changed(app: &mut App) {
    // The stream carries on as it is: restarting it would repeat or skip a bit (a stutter).
    let on = super::audio::setting(app, "audioLoop");
    app.handle.state::<Clip>().set_looping(on);
}

/// Moves the source panel's cursor to row `i`'s file, so Ctrl+P and the highlight follow clicks.
fn cursor_to(app: &mut App, i: usize) {
    let Some(name) = app.multi.as_ref().map(|m| m.rows[i].name.clone()) else { return };
    if let Some(k) = app.tab().find(&name) {
        app.tab_mut().set_cursor(k as isize);
        if let Some(m) = app.multi.as_mut() {
            m.current = Some(m.rows[i].path.clone());
        }
    }
}

/// Resamples an overview of `COLS` columns to `w`.
fn squeeze(levels: &Levels, w: usize) -> Vec<Vec<(f32, f32, f32)>> {
    levels
        .overview
        .iter()
        .map(|lane| {
            let n = lane.min.len();
            (0..w)
                .map(|x| {
                    let (a, b) = (x * n / w, ((x + 1) * n / w).max(x * n / w + 1).min(n));
                    (a..b).fold((0f32, 0f32, 0f32), |(lo, hi, r), i| (lo.min(lane.min[i]), hi.max(lane.max[i]), r.max(lane.rms[i])))
                })
                .collect()
        })
        .collect()
}

/// The basics under each waveform: format, rate, depth, channels, length, size, peak,
/// loudness, and tempo, key and loop type when the file carries them.
fn facts(row: &Row) -> Vec<(&'static str, String, bool)> {
    let null = Value::Null;
    let m = row.info.as_ref().unwrap_or(&null);
    let s = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    let tag = |g: &str, l: &str| {
        m["rows"].as_array().into_iter().flatten().find(|r| r[0] == g && r[1] == l).and_then(|r| r[2].as_str()).unwrap_or_default().to_string()
    };
    let (container, codec) = (s("container"), s("codec"));
    let mut out = vec![("Format", if !codec.is_empty() && codec != container { format!("{container} {codec}") } else { container }, false)];
    if let Some(r) = m["sampleRate"].as_f64() {
        out.push(("Rate", fmt_rate(r), false));
    }
    out.push(("Depth", bits_name(m), false));
    if m["bitDepth"].is_null()
        && let Some(b) = m["bitrate"].as_u64()
    {
        out.push(("Bitrate", format!("{} kbps", super::fmt::thousands(b)), false));
    }
    if let Some(c) = m["channels"].as_u64() {
        out.push(("Channels", channels_name(c), false));
    }
    out.push(("Size", super::fmt::size(row.size), false));
    match &row.levels {
        Some(Ok(l)) => {
            out.push(("Length", format!("{} · {} samples", fmt_time(row.duration()), super::fmt::thousands(l.frames)), false));
            let peak = l.overview.iter().flat_map(|lane| lane.max.iter().chain(lane.min.iter())).fold(0f32, |a, v| a.max(v.abs()));
            let pk = db(peak as f64);
            out.push(("Peak", fmt_db(pk, "dBFS"), pk > -0.1));
            let loud = match &l.loudness {
                None => "too short (under 0.4 s)".to_string(),
                Some(x) => x.integrated.map_or("below −70 LUFS".into(), |v| fmt_db(v, "LUFS")),
            };
            out.push(("Loudness", loud, false));
        }
        None => out.push(("Loudness", "measuring…".into(), false)),
        Some(Err(_)) => {}
    }
    out.push(("Tempo", tag("ACID", "Tempo"), false));
    let key = tag("ACID", "Root note");
    out.push(("Key", if key.is_empty() { tag("Sampler", "Root note") } else { key }, false));
    out.push(("Type", tag("ACID", "Type"), false));
    out.retain(|(_, v, _)| !v.is_empty());
    out
}

pub fn draw(app: &mut App, ui: &mut egui::Ui) {
    let Some(mut m) = app.multi.take() else { return };
    let theme = app.theme.clone();
    let pos = {
        app.multi = Some(m);
        let p = position(app);
        m = app.multi.take().unwrap();
        p
    };
    let mut act: Option<Box<dyn FnOnce(&mut App)>> = None;

    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} audio files", m.total)).strong());
        if ui.add(egui::Button::new("⟲ Loop").with_class_if(super::style::ON, setting(app, "audioLoop"))).on_hover_text("Loop (Ctrl+Shift+P)").clicked() {
            act = Some(Box::new(super::audio::toggle_loop));
        }
        let mut auto = setting(app, "audioAutoplay");
        if ui.checkbox(&mut auto, "Auto-play").on_hover_text("Start playing when the cursor moves to one of these files").changed() {
            set_setting(app, "audioAutoplay", auto);
        }
    });
    ui.add_space(4.0);
    let levels = match (m.playing.and_then(|i| m.rows[i].pcm.clone()), pos) {
        (Some(pcm), Some(t)) => {
            let end = ((t * pcm.rate as f64) as usize).min(pcm.channels[0].len());
            let k = 1.0 / pcm.channels.len() as f32;
            let mono: Vec<f32> = (end.saturating_sub(8192)..end).map(|i| pcm.channels.iter().map(|c| c[i]).sum::<f32>() * k).collect();
            Some(crate::recorder::bands_of(&mono, pcm.rate))
        }
        _ => None,
    };
    let moving = m.bands.show(ui, &theme, levels.as_deref(), 70.0);
    ui.add_space(4.0);
    let hint = format!(
        "{}One file plays at a time: click a waveform to play it from there, double-click a file for its full view. \
         Ctrl+P plays the file under the cursor or pauses, Ctrl+Shift+P toggles loop; Insert selects.",
        if m.total > MAX { format!("Showing the first {MAX}. ") } else { String::new() }
    );
    let hint_h = 34.0;
    let rows_h = (ui.available_height() - hint_h).max(60.0);
    egui::ScrollArea::vertical().id_salt("audio-rows").max_height(rows_h).auto_shrink([false, false]).show(ui, |ui| {
        for i in 0..m.rows.len() {
            let current = m.current.as_deref() == Some(m.rows[i].path.as_str());
            let playing_here = m.playing == Some(i);
            let fill = if current { theme.hover } else { Color32::TRANSPARENT };
            let frame = egui::Frame::new().fill(fill).corner_radius(4.0).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                let row = &mut m.rows[i];
                ui.horizontal(|ui| {
                    let icon = if playing_here && pos.is_some() { "⏸" } else { "▶" };
                    // As wide as the wider glyph, so ▶ ⇄ ⏸ doesn't move the name after it.
                    let w = super::widgets::toggle_glyph_width(ui, "▶", "⏸");
                    if ui.add(egui::Button::new(icon).small().min_size(egui::vec2(w, 0.0))).on_hover_text("Play / pause").clicked() {
                        act = Some(Box::new(move |app| {
                            cursor_to(app, i);
                            if app.multi.as_ref().is_some_and(|m| m.playing == Some(i)) {
                                toggle_play(app);
                            } else {
                                play_row(app, i, 0.0);
                            }
                        }));
                    }
                    ui.add(egui::Label::new(RichText::new(&row.name).strong()).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let d = row.duration();
                        let text = match (playing_here, pos) {
                            (true, Some(t)) => format!("{} / {}", fmt_time(t), fmt_time(d)),
                            _ if d > 0.0 => fmt_time(d),
                            _ => String::new(),
                        };
                        ui.label(RichText::new(text).monospace().size(11.0).color(theme.muted));
                    });
                });
                let w = ui.available_width().max(50.0);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 54.0), Sense::click());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 3.0, theme.pane);
                if let Some(Ok(l)) = &row.levels {
                    let n = column_count(ui.ctx(), w);
                    if row.drawn.as_ref().is_none_or(|(dw, _)| *dw != n) {
                        row.drawn = Some((n, squeeze(l, n)));
                    }
                    let lanes = &row.drawn.as_ref().unwrap().1;
                    let lane_h = rect.height() / lanes.len().max(1) as f32;
                    let d = row.duration().max(1e-6);
                    let played_x = if playing_here { rect.left() + ((pos.unwrap_or(m.paused_at) / d) as f32) * rect.width() } else { rect.left() };
                    for (li, lane) in lanes.iter().enumerate() {
                        let mid = rect.top() + lane_h * (li as f32 + 0.5);
                        draw_columns(&painter, rect.left(), mid, lane_h / 2.0 - 2.0, lane, played_x, theme.accent, theme.fade(theme.text, 0.45));
                    }
                    if playing_here {
                        painter.line_segment([Pos2::new(played_x, rect.top()), Pos2::new(played_x, rect.bottom())], Stroke::new(1.5, theme.text));
                    }
                } else if let Some(Err(e)) = &row.levels {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("can't play this file: {e}"),
                        egui::FontId::proportional(11.0),
                        theme.danger,
                    );
                } else {
                    painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Loading…", egui::FontId::proportional(11.0), theme.muted);
                }
                if resp.double_clicked() {
                    let path = row.path.clone();
                    act = Some(Box::new(move |app| open_full(app, i, path)));
                } else if resp.clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    let t = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * row.duration();
                    act = Some(Box::new(move |app| {
                        cursor_to(app, i);
                        play_row(app, i, t);
                    }));
                }
                let mut job = egui::text::LayoutJob::default();
                for (k, (label, value, warn)) in facts(row).into_iter().enumerate() {
                    let f = egui::FontId::proportional(11.0);
                    if k > 0 {
                        job.append("   ", 0.0, egui::TextFormat::simple(f.clone(), theme.muted));
                    }
                    job.append(label, 0.0, egui::TextFormat::simple(f.clone(), theme.muted));
                    job.append(
                        &format!("\u{a0}{}", value.replace(' ', "\u{a0}")),
                        0.0,
                        egui::TextFormat::simple(f, if warn { theme.selected } else { theme.text }),
                    );
                }
                job.wrap.max_width = ui.available_width();
                ui.label(job);
            });
            if current && m.scroll_to {
                frame.response.scroll_to_me(None);
                m.scroll_to = false;
            }
            ui.add_space(2.0);
        }
    });
    ui.label(RichText::new(hint).size(11.0).color(theme.muted));
    let loading = m.rows.iter().any(|r| r.levels.is_none() || r.decoding);
    if pos.is_some() || moving || loading {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
    }
    if pos.is_none() && m.playing.is_some() && app.handle.state::<Clip>().span().is_some() {
        // Played out: the next Play starts from the top.
        m.paused_at = 0.0;
        app.handle.state::<Clip>().stop();
    }
    app.multi = Some(m);
    if let Some(f) = act {
        f(app);
    }
}

/// Shows one of the selected files in the full single-file view, keeping the selection; what
/// plays carries on there.
fn open_full(app: &mut App, i: usize, path: String) {
    let resume = app.multi.as_ref().filter(|m| m.playing == Some(i)).and_then(|_| position(app));
    let Some(key) = app.multi.as_ref().map(|m| m.key.clone()) else { return };
    cursor_to(app, i);
    app.audio_focus = Some((key, path));
    app.audio_resume = resume;
    app.quick.stale = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "builds a real App: see ui/apptests.rs"]
    fn app_the_file_chosen_last_plays() {
        use crate::audiolevels::{WavFormat, wav_bytes};
        use crate::ui::apptests::{Dir, app, pump, text};
        let dir = Dir::new("audio-order");
        // Silence: nothing to hear, and the first takes far longer to decode than the second.
        let (long, short) = (vec![0.0f32; 20_000_000], vec![0.0f32; 800]);
        let files: Vec<(String, u64)> = [("long.wav", &long), ("short.wav", &short)]
            .map(|(name, s)| {
                let p = dir.file(name, wav_bytes(&[s], 8000, WavFormat::Int16));
                (name.to_string(), std::fs::metadata(p).unwrap().len())
            })
            .into();
        let mut a = app(&egui::Context::default());
        a.settings.rest.insert("audioAutoplay".into(), false.into());
        show(&mut a, &text(&dir.0), files, None);
        for _ in 0..5 {
            pump(&mut a);
        }
        play_row(&mut a, 0, 0.0);
        play_row(&mut a, 1, 0.0);
        for _ in 0..5 {
            pump(&mut a);
        }
        let m = a.multi.as_ref().unwrap();
        assert!(!m.rows[0].decoding && !m.rows[1].decoding);
        assert_eq!(m.playing, Some(1));
    }
}
