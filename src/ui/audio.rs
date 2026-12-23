// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio in quick view: the file's facts, its waveform (or spectrogram), playback from any
//! point with a selection that Play and Loop keep to, zoom, markers, levels and loudness, and
//! exporting the selection as a WAV file.

use super::dialogs::Dialog;
use super::{App, fmt};
use crate::audiolevels::{Pcm, WavFormat};
use crate::bus::Manager;
use crate::clip::{Clip, Span};
use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2, class::HasClasses};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const AUDIO_EXT: [&str; 10] = ["wav", "mp3", "flac", "ogg", "oga", "opus", "aif", "aiff", "m4a", "aac"];

pub fn is_audio(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    AUDIO_EXT.contains(&ext.as_str())
}

/// Lowest frequency of the spectrogram (its rows are log-spaced up to half the sample rate).
const SPEC_MIN_HZ: f64 = 20.0;

#[derive(Clone, Copy, PartialEq)]
struct Key {
    columns: usize,
    rows: usize,
    start: f64,
    end: f64,
}

struct Marker {
    label: String,
    start: f64,
    end: Option<f64>,
    looped: bool,
}

pub struct AudioView {
    pub path: String,
    name: String,
    size: u64,
    info: Option<Value>,
    pcm: Option<Arc<Pcm>>,
    status: Option<String>,
    levels: Option<Result<Value, String>>,
    /// The part of the file shown (seconds), None for all of it.
    view: Option<(f64, f64)>,
    region: Option<(f64, f64)>,
    /// Shown from the stacked view of this many selected files (a way back to it), or 0.
    back: usize,
    /// Where playback stopped, to continue from there.
    paused_at: f64,
    drag: Option<f64>,
    peaks: Option<(Key, Vec<Vec<(f32, f32, f32)>>)>,
    spec: Option<(Key, egui::TextureHandle)>,
    spec_busy: Option<Key>,
    spec_note: Option<String>,
    cancel: Arc<AtomicBool>,
    markers: Vec<Marker>,
    bands: super::analyzer::Bands,
}

impl Drop for AudioView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl AudioView {
    fn rate(&self) -> f64 {
        self.pcm.as_ref().map(|p| p.rate as f64).or_else(|| self.info.as_ref().and_then(|i| i["sampleRate"].as_f64())).unwrap_or(48_000.0)
    }

    fn frames(&self) -> u64 {
        self.pcm.as_ref().and_then(|p| p.channels.first()).map_or(0, |c| c.len() as u64)
    }

    fn duration(&self) -> f64 {
        if self.pcm.is_some() {
            return self.frames() as f64 / self.rate();
        }
        self.info.as_ref().and_then(|i| i["durationMs"].as_f64()).map_or(0.0, |ms| ms / 1000.0)
    }

    fn shown(&self) -> (f64, f64) {
        self.view.unwrap_or((0.0, self.duration().max(0.001)))
    }
}

/// Quick view shows another file (or closes): stop what this one played.
pub fn close(app: &mut App) {
    if app.audio.take().is_some() {
        app.handle.state::<Clip>().stop();
        crate::spectrum::forget();
    }
}

/// Starts showing `path` (an audio file) in quick view.
pub fn open(app: &mut App, path: String, name: String, size: u64, back: usize, resume: Option<f64>) {
    close(app);
    super::audio_multi::close(app);
    let cancel = Arc::new(AtomicBool::new(false));
    app.audio = Some(AudioView {
        path: path.clone(),
        name,
        size,
        info: None,
        pcm: None,
        status: Some("Loading…".into()),
        levels: None,
        view: None,
        region: None,
        back,
        paused_at: 0.0,
        drag: None,
        peaks: None,
        spec: None,
        spec_busy: None,
        spec_note: None,
        cancel: Arc::clone(&cancel),
        markers: Vec::new(),
        bands: Default::default(),
    });
    let p = path.clone();
    app.spawn(move || crate::audioinfo::audio_info(p).ok().and_then(|i| serde_json::to_value(i).ok()), {
        let path = path.clone();
        move |app, info: Option<Value>| {
            if let Some(v) = app.audio.as_mut().filter(|v| v.path == path) {
                v.markers = markers(info.as_ref());
                v.info = info;
            }
        }
    });
    let (p, stop) = (path.clone(), Arc::clone(&cancel));
    app.spawn(
        move || crate::audiolevels::decode_path(&p, &|| stop.load(Ordering::Relaxed)),
        move |app, r| {
            let Some(v) = app.audio.as_mut().filter(|v| v.path == path) else { return };
            match r {
                Ok(pcm) => {
                    let pcm = Arc::new(pcm);
                    v.pcm = Some(Arc::clone(&pcm));
                    v.status = None;
                    // Levels and loudness next; they leave the mix for the spectrogram behind.
                    let (p2, stop) = (path.clone(), Arc::clone(&cancel));
                    app.spawn(
                        move || {
                            crate::spectrum::remember(&p2, &pcm);
                            (!stop.load(Ordering::Relaxed))
                                .then(|| serde_json::to_value(crate::audiolevels::measure(&pcm, true)).map_err(|e| e.to_string()))
                        },
                        move |app, l| {
                            if let (Some(v), Some(l)) = (app.audio.as_mut().filter(|v| v.path == path), l) {
                                v.levels = Some(l);
                                v.spec = None;
                            }
                        },
                    );
                    if let Some(t) = resume {
                        play(app, t);
                    } else if setting(app, "audioAutoplay") {
                        play(app, 0.0);
                    }
                }
                Err(e) => {
                    v.status = Some(format!("can't play this file: {e}"));
                    v.levels = Some(Err(e));
                }
            }
        },
    );
}

fn markers(info: Option<&Value>) -> Vec<Marker> {
    let Some(info) = info else { return Vec::new() };
    let rate = info["sampleRate"].as_f64().unwrap_or(48_000.0);
    info["markers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| Marker {
            label: m["label"].as_str().filter(|l| !l.is_empty()).unwrap_or(m["kind"].as_str().unwrap_or("cue")).to_string(),
            start: m["start"].as_f64().unwrap_or(0.0) / rate,
            end: m["end"].as_f64().map(|e| e / rate),
            looped: m["kind"] == "loop",
        })
        .collect()
}

/// A yes/no setting of the audio views (audioAutoplay, audioLoop, audioSpectrogram).
pub(super) fn setting(app: &App, key: &str) -> bool {
    app.settings.rest.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub(super) fn set_setting(app: &mut App, key: &str, on: bool) {
    app.settings.rest.insert(key.into(), on.into());
    app.save_soon();
}

fn playing_at(app: &App) -> Option<f64> {
    let rate = app.audio.as_ref()?.rate();
    app.handle.state::<Clip>().position().map(|f| f as f64 / rate)
}

/// Plays from `t` seconds, keeping to the selection when there is one.
fn play(app: &mut App, t: f64) {
    let looping = setting(app, "audioLoop");
    let Some(v) = app.audio.as_mut() else { return };
    let Some(pcm) = v.pcm.clone() else { return };
    let rate = v.rate();
    let frames = v.frames();
    let (start, end) = v.region.map_or((0, frames), |(a, b)| ((a * rate) as u64, ((b * rate) as u64).min(frames)));
    let from = ((t * rate) as u64).clamp(start, end.saturating_sub(1).max(start));
    let span = Span { from, start, end, looping };
    v.paused_at = from as f64 / rate;
    super::music::pause_for_preview(app);
    if let Err(e) = app.handle.state::<Clip>().play(pcm, span) {
        app.error(e);
    }
}

/// Ctrl+P: plays or pauses.
pub fn toggle_play(app: &mut App) {
    if app.multi.is_some() {
        return super::audio_multi::toggle_play(app);
    }
    let Some(v) = app.audio.as_ref() else { return };
    if let Some(t) = playing_at(app) {
        app.handle.state::<Clip>().stop();
        if let Some(v) = app.audio.as_mut() {
            v.paused_at = t;
        }
        return;
    }
    let from = match v.region {
        Some((a, b)) if v.paused_at < a || v.paused_at >= b => a,
        _ if v.paused_at >= v.duration() - 0.01 => 0.0,
        _ => v.paused_at,
    };
    play(app, from);
}

/// The file the quick view is playing now: its path, how far in and how long (seconds).
pub fn now_playing(app: &App) -> Option<(String, f64, f64)> {
    if app.multi.is_some() {
        return super::audio_multi::now_playing(app);
    }
    let at = playing_at(app)?;
    let v = app.audio.as_ref()?;
    Some((v.path.clone(), at, v.duration()))
}

/// The music starts: a sample playing in the quick view stops where it is (and stays stopped),
/// as the music pauses when a sample starts.
pub fn stop_for_music(app: &mut App) {
    if now_playing(app).is_some() {
        toggle_play(app);
    }
    app.handle.state::<Clip>().stop();
}

/// Ctrl+Shift+P: loop on or off; what plays carries on from where it is.
pub fn toggle_loop(app: &mut App) {
    let on = !setting(app, "audioLoop");
    set_setting(app, "audioLoop", on);
    if app.multi.is_some() {
        return super::audio_multi::loop_changed(app);
    }
    // The stream carries on as it is: restarting it would repeat or skip a bit (a stutter).
    app.handle.state::<Clip>().set_looping(on);
}

pub fn showing(app: &App) -> bool {
    app.audio.is_some() || app.multi.is_some()
}

/// Minimum, maximum and RMS per column of `frames` s0..s1, for each of the first two channels.
pub(super) fn peaks(pcm: &Pcm, s0: f64, s1: f64, columns: usize) -> Vec<Vec<(f32, f32, f32)>> {
    let len = pcm.channels.first().map_or(0, Vec::len);
    pcm.channels
        .iter()
        .take(2)
        .map(|ch| {
            (0..columns)
                .map(|c| {
                    let a = (s0 + (s1 - s0) * c as f64 / columns as f64) as usize;
                    let b = ((s0 + (s1 - s0) * (c + 1) as f64 / columns as f64) as usize).max(a + 1).min(len);
                    if a >= len {
                        return (0.0, 0.0, 0.0);
                    }
                    // From the sample before: zoomed in, the columns join up.
                    let part = &ch[a.saturating_sub(1)..b];
                    let (lo, hi, sq) = part.iter().fold((f32::MAX, f32::MIN, 0f32), |(lo, hi, sq), &x| (lo.min(x), hi.max(x), sq + x * x));
                    (lo, hi, (sq / part.len() as f32).sqrt())
                })
                .collect()
        })
        .collect()
}

/// How many columns a waveform `width` points wide has: one per physical pixel, as 0.39.0 drew it.
pub(super) fn column_count(ctx: &egui::Context, width: f32) -> usize {
    ((width * ctx.pixels_per_point()).round() as usize).max(1)
}

/// A lane of a waveform, one column per physical pixel from `cols` (min, max, rms, of
/// `column_count` of them): the peaks at 40 %, the RMS core solid, in `played` up to
/// `played_x` and `rest` after. One mesh without feathering, so neighbours leave no seams.
pub(super) fn draw_columns(painter: &egui::Painter, left: f32, mid: f32, amp: f32, cols: &[(f32, f32, f32)], played_x: f32, played: Color32, rest: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    let px = 1.0 / ppp;
    let snap = |v: f32| (v * ppp).round() / ppp;
    let left = snap(left);
    let mut mesh = egui::Mesh::default();
    for (i, &(lo, hi, rms)) in cols.iter().enumerate() {
        let x0 = left + i as f32 * px;
        let col = if x0 < played_x { played } else { rest };
        let (hi, lo) = (hi.clamp(-1.0, 1.0), lo.clamp(-1.0, 1.0));
        for core in [false, true] {
            let (t, b) = if core { (rms.min(hi), (-rms).max(lo)) } else { (hi, lo) };
            let top = snap(mid - t * amp);
            let bottom = snap(mid - b * amp).max(top + px);
            mesh.add_colored_rect(Rect::from_x_y_ranges(x0..=x0 + px, top..=bottom), if core { col } else { col.gamma_multiply(0.4) });
        }
    }
    painter.add(mesh);
}

pub(super) fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    format!("{}:{:06.3}", m as u64, t - m * 60.0)
}

pub(super) fn fmt_hz(f: f64) -> String {
    if f >= 1000.0 { format!("{:.*} kHz", if f >= 10_000.0 { 1 } else { 2 }, f / 1000.0) } else { format!("{} Hz", f.round()) }
}

pub(super) fn fmt_rate(hz: f64) -> String {
    let k = hz / 1000.0;
    let s = format!("{k:.3}");
    format!("{} kHz", s.trim_end_matches('0').trim_end_matches('.'))
}

pub(super) fn db(x: f64) -> f64 {
    if x > 0.0 { 20.0 * x.log10() } else { f64::NEG_INFINITY }
}

pub(super) fn fmt_db(v: f64, unit: &str) -> String {
    if v == f64::NEG_INFINITY {
        return format!("−∞ {unit}");
    }
    let r = (v * 10.0).round() / 10.0;
    format!(
        "{}{:.1} {unit}",
        if r > 0.0 {
            "+"
        } else if r < 0.0 {
            "−"
        } else {
            ""
        },
        r.abs()
    )
}

pub(super) fn channels_name(n: u64) -> String {
    match n {
        1 => "mono".into(),
        2 => "stereo".into(),
        n => format!("{n} channels"),
    }
}

pub(super) fn bits_name(m: &Value) -> String {
    match m["bitDepth"].as_u64() {
        Some(b) if m["codec"].as_str().is_some_and(|c| c.contains("float")) => format!("{b}-bit float"),
        Some(b) => format!("{b}-bit"),
        None => String::new(),
    }
}

fn summary(v: &AudioView) -> String {
    let Some(m) = &v.info else { return v.status.clone().unwrap_or_default() };
    let s = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    let (container, codec) = (s("container"), s("codec"));
    let mut parts = vec![if !codec.is_empty() && codec != container { format!("{container} {codec}") } else { container }];
    if let Some(r) = m["sampleRate"].as_f64() {
        parts.push(fmt_rate(r));
    }
    parts.push(bits_name(m));
    if m["bitDepth"].is_null()
        && let Some(b) = m["bitrate"].as_u64()
    {
        parts.push(format!("{b} kbps"));
    }
    if let Some(c) = m["channels"].as_u64() {
        parts.push(channels_name(c));
    }
    parts.push(fmt_time(v.duration()));
    parts.push(fmt::size(v.size));
    if let Some(st) = &v.status {
        parts.push(st.clone());
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// The spectrogram's colours: panel background, up to the accent, then up to the text colour.
fn ramp(theme: &super::theme::Theme) -> Vec<Color32> {
    let (a, b, c) = (theme.pane, theme.accent, theme.text);
    (0..256)
        .map(|i| {
            let f = i as f32 / 255.0;
            if f < 0.7 { super::theme::mix(a, b, f / 0.7) } else { super::theme::mix(b, c, (f - 0.7) / 0.3) }
        })
        .collect()
}

pub fn draw(app: &mut App, ui: &mut egui::Ui) {
    if app.multi.is_some() {
        return super::audio_multi::draw(app, ui);
    }
    let Some(mut v) = app.audio.take() else { return };
    let theme = app.theme.clone();
    let clip_pos = app.handle.state::<Clip>().position().map(|f| f as f64 / v.rate());
    let spectro = setting(app, "audioSpectrogram");
    let mut act: Option<Box<dyn FnOnce(&mut App)>> = None;

    ui.horizontal(|ui| {
        if v.back > 0 && ui.button(format!("← All {} files", v.back)).on_hover_text("Back to all the selected files").clicked() {
            app.audio_focus = None;
            app.quick.stale = true;
        }
        ui.label(RichText::new(&v.name).strong());
        ui.add(egui::Label::new(RichText::new(summary(&v)).size(11.5).color(theme.muted)).truncate());
    });
    ui.add_space(4.0);

    // ── the waveform ──
    let w = ui.available_width().max(100.0);
    let h = (ui.available_height() * 0.38).clamp(110.0, 280.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme.pane);
    let (s, e) = v.shown();
    let x_of = |t: f64| rect.left() + ((t - s) / (e - s)) as f32 * rect.width();
    let t_of = |x: f32| s + (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * (e - s);
    let played = clip_pos.unwrap_or(v.paused_at);
    if let Some(pcm) = v.pcm.clone() {
        let rate = pcm.rate as f64;
        let key = Key { columns: w as usize, rows: 0, start: s, end: e };
        if spectro {
            let rows = h as usize;
            let key = Key { rows, ..key };
            match &v.spec {
                Some((k, tex)) if *k == key => {
                    painter.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                _ => {
                    if let Some((_, tex)) = &v.spec {
                        painter.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    if v.spec_busy != Some(key) && v.levels.is_some() {
                        v.spec_busy = Some(key);
                        let (path, colors) = (v.path.clone(), ramp(&theme));
                        let ctx = ui.ctx().clone();
                        app.spawn(
                            move || crate::spectrum::audio_spectrogram(path, s, e, key.columns, key.rows),
                            move |app, r| {
                                let Some(v) = app.audio.as_mut() else { return };
                                if v.spec_busy != Some(key) {
                                    return;
                                }
                                v.spec_busy = None;
                                match r {
                                    Ok(px) => {
                                        let pixels: Vec<Color32> = px.iter().map(|&b| colors[b as usize]).collect();
                                        let img = egui::ColorImage::new([key.columns, key.rows], pixels);
                                        let tex = ctx.load_texture("spectrogram", img, egui::TextureOptions::LINEAR);
                                        v.spec = Some((key, tex));
                                        v.spec_note = None;
                                    }
                                    Err(e) => v.spec_note = Some(if e == "too long" { "too long for a spectrogram".into() } else { e }),
                                }
                            },
                        );
                    }
                }
            }
            if let Some(n) = &v.spec_note {
                painter.text(rect.center(), egui::Align2::CENTER_CENTER, n, FontId::proportional(12.0), theme.muted);
            }
        } else {
            let n = column_count(ui.ctx(), rect.width());
            if v.peaks.as_ref().is_none_or(|(k, l)| *k != key || l.first().is_some_and(|c| c.len() != n)) {
                v.peaks = Some((key, peaks(&pcm, s * rate, e * rate, n)));
            }
            let lanes = &v.peaks.as_ref().unwrap().1;
            let lane_h = rect.height() / lanes.len().max(1) as f32;
            let px = x_of(played);
            for (li, lane) in lanes.iter().enumerate() {
                let mid = rect.top() + lane_h * (li as f32 + 0.5);
                painter.line_segment([Pos2::new(rect.left(), mid), Pos2::new(rect.right(), mid)], Stroke::new(1.0, theme.border));
                let started = clip_pos.is_some() || v.paused_at > 0.0;
                let k = lane_h * 0.47;
                // Zoomed in to fewer than 1.5 samples a pixel: a line through the samples.
                if (e - s) * rate < rect.width() as f64 * 1.5 {
                    let ch = &pcm.channels[li.min(pcm.channels.len() - 1)];
                    let (i0, i1) = (((s * rate).floor() as usize).saturating_sub(1), ((e * rate).ceil() as usize + 1).min(ch.len()));
                    let pts: Vec<Pos2> = (i0..i1).map(|i| Pos2::new(x_of(i as f64 / rate), mid - ch[i].clamp(-1.0, 1.0) * k)).collect();
                    let cut = if started { pts.partition_point(|p| p.x <= px) } else { 0 };
                    let (done, rest) = pts.split_at(cut);
                    let muted = theme.fade(theme.text, 0.45);
                    painter.add(egui::Shape::line(done.iter().chain(rest.first()).copied().collect(), Stroke::new(1.25, theme.accent)));
                    painter.add(egui::Shape::line(rest.to_vec(), Stroke::new(1.25, muted)));
                    if rect.width() as f64 / ((e - s) * rate) > 6.0 {
                        // Far enough in to see each sample: a dot on it.
                        for p in &pts {
                            painter.circle_filled(*p, 1.5, if p.x <= px && started { theme.accent } else { muted });
                        }
                    }
                    continue;
                }
                let played_x = if started { px } else { rect.left() };
                draw_columns(&painter, rect.left(), mid, lane_h / 2.0 - 2.0, lane, played_x, theme.accent, theme.fade(theme.text, 0.45));
            }
        }
    } else {
        let note = v.status.clone().unwrap_or_default();
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, note, FontId::proportional(12.0), theme.muted);
    }
    // Selection, markers and the playhead on top.
    if let Some((a, b)) = v.region {
        let r = Rect::from_x_y_ranges(x_of(a).max(rect.left())..=x_of(b).min(rect.right()), rect.y_range());
        painter.rect_filled(r, 0.0, theme.accent.gamma_multiply(0.18));
        for x in [x_of(a), x_of(b)] {
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, theme.accent));
        }
    }
    let mut flags: Vec<(Rect, usize)> = Vec::new();
    for (i, m) in v.markers.iter().enumerate() {
        let col = if m.looped { theme.selected } else { theme.ok };
        let x = x_of(m.start);
        if let Some(end) = m.end {
            let r = Rect::from_x_y_ranges(x.max(rect.left())..=x_of(end).min(rect.right()), rect.y_range());
            painter.rect_filled(r, 0.0, col.gamma_multiply(0.10));
            painter.line_segment([Pos2::new(x_of(end), rect.top()), Pos2::new(x_of(end), rect.bottom())], Stroke::new(1.0, col.gamma_multiply(0.6)));
        }
        if x < rect.left() || x > rect.right() {
            continue;
        }
        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, col));
        let g = painter.layout_no_wrap(m.label.clone(), FontId::proportional(10.5), theme.on_accent);
        let fr = Rect::from_min_size(Pos2::new(x, rect.top()), g.size() + Vec2::new(8.0, 2.0));
        painter.rect_filled(fr, 2.0, col);
        painter.galley(fr.min + Vec2::new(4.0, 1.0), g, theme.on_accent);
        flags.push((fr, i));
    }
    if clip_pos.is_some() || v.paused_at > 0.0 {
        let x = x_of(played);
        if x >= rect.left() && x <= rect.right() {
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.5, theme.text));
        }
    }
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);

    // ── the mouse on the waveform ──
    let mut hover = String::new();
    if let Some(pos) = resp.hover_pos() {
        let flag = flags.iter().find(|(r, _)| r.contains(pos)).map(|(_, i)| &v.markers[*i]);
        hover = match flag {
            Some(m) => format!("{}: {}{}", m.label, fmt_time(m.start), m.end.map(|e| format!(" – {}", fmt_time(e))).unwrap_or_default()),
            None if spectro => {
                let fy = ((pos.y - rect.top()) / rect.height()) as f64;
                let nyq = v.rate() / 2.0;
                format!("{} · {}", fmt_time(t_of(pos.x)), fmt_hz(SPEC_MIN_HZ * (nyq / SPEC_MIN_HZ).powf(1.0 - fy)))
            }
            None => fmt_time(t_of(pos.x)),
        };
        // The wheel zooms around the pointer; Shift+wheel (or sideways) scrolls.
        let (delta, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
        if delta != Vec2::ZERO && v.pcm.is_some() {
            let dur = v.duration();
            let (a, b) = (s, e);
            let span = b - a;
            let (na, nb) = if shift || delta.x.abs() > delta.y.abs() {
                let d = -(if delta.x != 0.0 { delta.x } else { delta.y }) as f64 / rect.width() as f64 * span;
                let d = d.clamp(-a, dur - b);
                (a + d, b + d)
            } else {
                let k = (-(delta.y as f64) * 0.004).exp();
                let new = (span * k).clamp((64.0 / v.rate()).min(dur), dur);
                let at = t_of(pos.x);
                let f = (at - a) / span;
                let na = (at - f * new).clamp(0.0, dur - new);
                (na, na + new)
            };
            v.view = if na <= 0.0 && nb >= dur - 1e-9 { None } else { Some((na, nb)) };
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        }
    }
    if v.pcm.is_some() {
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.drag_started()
            && let Some(o) = ui.input(|i| i.pointer.press_origin())
        {
            v.drag = Some(t_of(o.x));
        }
        if resp.dragged()
            && let (Some(t0), Some(p)) = (v.drag, resp.interact_pointer_pos())
        {
            let t1 = t_of(p.x);
            v.region = Some((t0.min(t1), t0.max(t1)));
        }
        if resp.drag_stopped() {
            v.drag = None;
            match v.region {
                Some((a, b)) if b - a >= 0.001 => act = Some(Box::new(move |app| play(app, a))),
                _ => v.region = None,
            }
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t = t_of(pos.x);
            if let Some(i) = flags.iter().find(|(r, _)| r.contains(pos)).map(|(_, i)| *i) {
                // A marker's flag plays it: a region or loop as the selection, a cue from there.
                let m = &v.markers[i];
                if let Some(end) = m.end {
                    v.region = Some((m.start, end));
                }
                let from = m.start;
                act = Some(Box::new(move |app| play(app, from)));
            } else if shift {
                match v.region {
                    // Shift+click moves the nearer edge of the selection.
                    Some((a, b)) => {
                        let r = if (t - a).abs() < (t - b).abs() { (t.min(b - 0.001), b) } else { (a, t.max(a + 0.001)) };
                        v.region = Some(r);
                        act = Some(Box::new(move |app| play(app, r.0)));
                    }
                    // With no selection, it selects from the playhead to here.
                    None => {
                        let r = (played.min(t), played.max(t));
                        v.region = Some(r);
                        act = Some(Box::new(move |app| play(app, r.0)));
                    }
                }
            } else {
                if v.region.is_some_and(|(a, b)| t < a || t > b) {
                    v.region = None;
                }
                act = Some(Box::new(move |app| play(app, t)));
            }
        }
    }

    // ── the bar under it ──
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let playing = clip_pos.is_some();
        if ui
            // 86 px at least, text on the left (0.39.0's min-width), so Play ⇄ Pause doesn't move the bar.
            .add_enabled(v.pcm.is_some(), egui::Button::new((if playing { "⏸ Pause" } else { "▶ Play" }, egui::Atom::grow())).min_size(egui::vec2(86.0, 0.0)))
            .on_hover_text("Play / pause (Ctrl+P)")
            .clicked()
        {
            act = Some(Box::new(toggle_play));
        }
        if ui.add(egui::Button::new("⟲ Loop").with_class_if(super::style::ON, setting(app, "audioLoop"))).on_hover_text("Loop (Ctrl+Shift+P)").clicked() {
            act = Some(Box::new(toggle_loop));
        }
        if ui.add(egui::Button::new("Spectrogram").with_class_if(super::style::ON, spectro)).on_hover_text("Show frequency over time instead of the waveform").clicked() {
            set_setting(app, "audioSpectrogram", !spectro);
        }
        let mut auto = setting(app, "audioAutoplay");
        if ui.checkbox(&mut auto, "Auto-play").on_hover_text("Start playing when the cursor moves to an audio file").changed() {
            set_setting(app, "audioAutoplay", auto);
        }
        // How to use the waveform, on hover, so it doesn't push the file's details down.
        ui.add(egui::Button::new(RichText::new("?").color(theme.muted)).frame(false)).on_hover_text(
            "Click the waveform to play from there; drag to select a part (Play and Loop then keep to it); \
             Shift+click moves the nearer edge. Click a marker's flag to play it. The wheel zooms, \
             Shift+wheel scrolls. Ctrl+P plays or pauses, Ctrl+Shift+P loops.",
        );
        if let Some((a, b)) = v.view {
            ui.label(RichText::new(format!("{:.0}×", v.duration() / (b - a))).size(11.5).color(theme.muted));
            if ui.small_button("Fit").on_hover_text("Show the whole file").clicked() {
                v.view = None;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format!("{} / {}", fmt_time(played), fmt_time(v.duration()))).monospace().size(11.5));
            ui.label(RichText::new(&hover).size(11.5).color(theme.muted));
        });
    });
    if let Some((a, b)) = v.region {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Selection {} – {} ({:.3} s)", fmt_time(a), fmt_time(b), b - a)).size(11.5));
            if ui.small_button("Export…").on_hover_text("Save the selection as a new WAV file").clicked() {
                act = Some(Box::new(export_region));
            }
            if ui.small_button("Clear").clicked() {
                v.region = None;
                if let Some(t) = clip_pos {
                    act = Some(Box::new(move |app| play(app, t)));
                }
            }
        });
    }
    // What plays now, in third-octave bands: the mono mix of the samples just heard.
    let levels = match (&v.pcm, clip_pos) {
        (Some(pcm), Some(t)) => {
            let end = ((t * pcm.rate as f64) as usize).min(pcm.channels[0].len());
            let start = end.saturating_sub(8192);
            let k = 1.0 / pcm.channels.len() as f32;
            let mono: Vec<f32> = (start..end).map(|i| pcm.channels.iter().map(|c| c[i]).sum::<f32>() * k).collect();
            Some(crate::recorder::bands_of(&mono, pcm.rate))
        }
        _ => None,
    };
    ui.add_space(4.0);
    if v.bands.show(ui, &theme, levels.as_deref(), 84.0) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
    }
    ui.add_space(6.0);
    egui::ScrollArea::vertical().id_salt("audio-meta").auto_shrink([false, false]).show(ui, |ui| facts(ui, &theme, &v));
    if clip_pos.is_some() || v.spec_busy.is_some() || v.status.is_some() || v.levels.is_none() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
    }
    // Playing ran out: remember the end so Play starts again from the top.
    if clip_pos.is_none() && app.handle.state::<Clip>().span().is_some() {
        v.paused_at = 0.0;
        app.handle.state::<Clip>().stop();
    }
    app.audio = Some(v);
    if let Some(f) = act {
        f(app);
    }
}

/// The info under the waveform: format, levels, then what the file carries (tags, ACID…).
fn facts(ui: &mut egui::Ui, theme: &super::theme::Theme, v: &AudioView) {
    let mut groups: Vec<(String, Vec<(String, String, Option<Color32>)>)> = Vec::new();
    let mut add = |group: &str, label: &str, value: String, col: Option<Color32>| {
        if value.is_empty() {
            return;
        }
        match groups.iter_mut().find(|(g, _)| g == group) {
            Some((_, rows)) => rows.push((label.into(), value, col)),
            None => groups.push((group.into(), vec![(label.into(), value, col)])),
        }
    };
    let null = Value::Null;
    let m = v.info.as_ref().unwrap_or(&null);
    let s = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    let a = v.levels.as_ref().and_then(|l| l.as_ref().ok());
    let an = a.map(|a| &a["analysis"]);
    let (container, codec) = (s("container"), s("codec"));
    add("Format", "Format", if !codec.is_empty() && codec != container { format!("{container} · {codec}") } else { container }, None);
    add("Format", "Sample rate", m["sampleRate"].as_f64().map(fmt_rate).unwrap_or_default(), None);
    let eff = an.and_then(|a| a["effectiveBits"].as_u64());
    let bits = bits_name(m);
    add(
        "Format",
        "Bit depth",
        if bits.is_empty() { bits } else { format!("{bits}{}", eff.map(|b| format!(" (only {b}-bit content)")).unwrap_or_default()) },
        eff.map(|_| theme.selected),
    );
    add("Format", "Channels", m["channels"].as_u64().map(channels_name).unwrap_or_default(), None);
    add(
        "Format",
        "Length",
        format!("{}{}", fmt_time(v.duration()), m["frames"].as_u64().map(|f| format!(" · {} samples", fmt::thousands(f))).unwrap_or_default()),
        None,
    );
    if let Some(b) = m["bitrate"].as_u64() {
        add(
            "Format",
            "Bitrate",
            format!("{} kbps{}", fmt::thousands(b), if m["lossless"].as_bool().unwrap_or(false) { " · lossless" } else { "" }),
            None,
        );
    }
    add("Format", "Size", format!("{} ({} bytes)", fmt::size(v.size), fmt::thousands(v.size)), None);
    for r in m["rows"].as_array().into_iter().flatten() {
        if let Some([g, l, val]) = r.as_array().map(|x| [x.first(), x.get(1), x.get(2)]) {
            let t = |x: Option<&Value>| x.and_then(Value::as_str).unwrap_or_default().to_string();
            add(&t(g), &t(l), t(val), None);
        }
    }
    let (warn, bad) = (Some(theme.selected), Some(theme.danger));
    match (&v.levels, an) {
        (None, _) => add("Levels", "Analysis", "measuring…".into(), None),
        (Some(Err(e)), _) => add("Levels", "Analysis", format!("can't measure this file: {e}"), None),
        (Some(Ok(_)), Some(a)) if a.is_object() => {
            let ch: Vec<&Value> = a["channels"].as_array().map(|c| c.iter().collect()).unwrap_or_default();
            let f = |c: &Value, k: &str| c[k].as_f64().unwrap_or(0.0);
            let per_ch = |k: &str, unit: &str| {
                if ch.len() == 2 {
                    format!("L {} · R {}", fmt_db(db(f(ch[0], k)), unit), fmt_db(db(f(ch[1], k)), unit))
                } else {
                    fmt_db(db(ch.iter().map(|c| f(c, k)).fold(0.0, f64::max)), unit)
                }
            };
            let peak = ch.iter().map(|c| f(c, "peak")).fold(0.0, f64::max);
            let tp = db(a["truePeak"].as_f64().unwrap_or(0.0));
            add("Levels", "Sample peak", per_ch("peak", "dBFS"), (db(peak) > -0.1).then_some(theme.selected));
            add(
                "Levels",
                "True peak",
                fmt_db(tp, "dBTP"),
                if tp > 0.0 {
                    bad
                } else if tp > -1.0 {
                    warn
                } else {
                    None
                },
            );
            add("Levels", "RMS", per_ch("rms", "dBFS"), None);
            let l = &v.levels.as_ref().unwrap().as_ref().unwrap()["loudness"];
            if l.is_object() {
                let lufs = |x: f64| if x < -70.0 { "below −70 LUFS".to_string() } else { fmt_db(x, "LUFS") };
                add(
                    "Levels",
                    "Loudness",
                    l["integrated"].as_f64().map_or("below −70 LUFS".into(), |x| format!("{} integrated", fmt_db(x, "LUFS"))),
                    None,
                );
                add("Levels", "Short-term max", l["shortTermMax"].as_f64().map(lufs).unwrap_or_default(), None);
                add("Levels", "Momentary max", l["momentaryMax"].as_f64().map(lufs).unwrap_or_default(), None);
                add("Levels", "Loudness range", l["range"].as_f64().map(|r| format!("{r:.1} LU")).unwrap_or_default(), None);
            } else {
                add("Levels", "Loudness", "too short to measure (under 0.4 s)".into(), None);
            }
            let rms = ch.iter().map(|c| f(c, "rms")).fold(0.0, f64::max);
            if rms > 0.0 {
                add("Levels", "Crest factor", format!("{:.1} dB", db(peak) - db(rms)), None);
            }
            let dc = ch.iter().map(|c| f(c, "dc").abs()).fold(0.0, f64::max);
            let pct = |c: &Value| format!("{:.2} %", f(c, "dc") * 100.0);
            let dc_text = if dc < 0.001 {
                "none".to_string()
            } else if ch.len() == 2 {
                format!("L {} · R {}", pct(ch[0]), pct(ch[1]))
            } else {
                pct(ch[0])
            };
            add("Levels", "DC offset", dc_text, (dc >= 0.01).then_some(theme.selected));
            let clips: f64 = ch.iter().map(|c| f(c, "clips")).sum();
            add(
                "Levels",
                "Clipping",
                if clips > 0.0 {
                    format!("{} clipped run{} (3+ samples at full scale)", fmt::thousands(clips as u64), if clips > 1.0 { "s" } else { "" })
                } else {
                    "none".into()
                },
                (clips > 0.0).then_some(theme.danger),
            );
            let overs: f64 = ch.iter().map(|c| f(c, "overs")).sum();
            if overs > 0.0 {
                add("Levels", "Over 0 dBFS", format!("{} samples (float; clips when converted to fixed point)", fmt::thousands(overs as u64)), bad);
            }
            let st = &a["stereo"];
            if st.is_object() {
                if st["identical"].as_bool().unwrap_or(false) {
                    add("Levels", "Stereo", "L and R identical (mono content)".into(), warn);
                } else if let Some(c) = st["correlation"].as_f64() {
                    let bal = st["balance"].as_f64().unwrap_or(0.0);
                    let side = if bal.abs() >= 0.1 {
                        format!(", {} {:.1} dB louder", if bal > 0.0 { "left" } else { "right" }, bal.abs())
                    } else {
                        String::new()
                    };
                    add(
                        "Levels",
                        "Stereo",
                        format!("correlation {}{:.2}{side}", if c >= 0.0 { "+" } else { "−" }, c.abs()),
                        (c < 0.0).then_some(theme.selected),
                    );
                }
            }
            let ms = |t: f64| if t < 1.0 { format!("{} ms", (t * 1000.0).round()) } else { format!("{t:.2} s") };
            let (lead, tail) = (a["lead"].as_f64().unwrap_or(0.0), a["tail"].as_f64().unwrap_or(0.0));
            if a["silent"].as_bool().unwrap_or(false) {
                add("Levels", "Silence", "the whole file is below −60 dBFS".into(), warn);
            } else if lead >= 0.001 || tail >= 0.001 {
                let parts: Vec<String> = [(lead, "at the start"), (tail, "at the end")]
                    .iter()
                    .filter(|(t, _)| *t >= 0.001)
                    .map(|(t, w)| format!("{} {w}", ms(*t)))
                    .collect();
                add("Levels", "Silence", parts.join(", "), None);
            }
        }
        _ => {}
    }
    for (g, rows) in groups {
        ui.label(RichText::new(g).strong().size(12.0));
        egui::Grid::new(("facts", ui.next_auto_id())).num_columns(2).min_col_width(110.0).spacing([14.0, 2.0]).show(ui, |ui| {
            for (l, val, col) in rows {
                ui.label(RichText::new(l).size(12.0).color(theme.muted));
                ui.label(RichText::new(val).size(12.0).color(col.unwrap_or(theme.text)));
                ui.end_row();
            }
        });
        ui.add_space(6.0);
    }
}

/// Saves the selection as a WAV file next to the original (or in the home folder when that is
/// on a server or in an archive), in the file's bit depth for 16/24-bit sources, else float.
fn export_region(app: &mut App) {
    let Some(v) = app.audio.as_ref() else { return };
    let (Some((a, b)), Some(pcm)) = (v.region, v.pcm.clone()) else { return };
    let null = Value::Null;
    let m = v.info.as_ref().unwrap_or(&null);
    let float = m["codec"].as_str().is_some_and(|c| c.contains("float"));
    let lossless = m["lossless"].as_bool().unwrap_or(false);
    let format = match m["bitDepth"].as_u64() {
        Some(16) if lossless && !float => WavFormat::Int16,
        Some(24) if lossless && !float => WavFormat::Int24,
        _ => WavFormat::Float32,
    };
    let fmt_name = match format {
        WavFormat::Int16 => "16-bit",
        WavFormat::Int24 => "24-bit",
        WavFormat::Float32 => "32-bit float",
    };
    let dir = fmt::parent(&v.path);
    let local = !fmt::is_remote(&dir) && !app.panes.iter().any(|p| p.tab().archive.is_some() && v.path.starts_with(&format!("{}/", p.tab().path)));
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = fmt::split_ext(&v.name, false).0;
    let name = format!("{stem} {}-{}.wav", fmt_time(a).replace(':', "."), fmt_time(b).replace(':', "."));
    let suggestion = fmt::join(if local { &dir } else { &home }, &name);
    let rate = pcm.rate;
    let text = format!("Save the selection as a {fmt_name} WAV file at {}", fmt_rate(rate as f64));
    let sel = Some(suggestion.chars().count() - 4);
    app.dialogs.push(Dialog::ask_select("Export selection", &text, &suggestion, sel, move |app, dest| {
        let dest = dest.trim().to_string();
        if dest.is_empty() {
            return;
        }
        let path = fmt::resolve(&dir, &dest);
        let (s0, s1) = ((a * rate as f64).round() as usize, (b * rate as f64).round() as usize);
        let p = path.clone();
        let write = move |app: &mut App| {
            app.spawn(
                move || {
                    let s1 = s1.min(pcm.channels.first().map_or(0, Vec::len));
                    let parts: Vec<&[f32]> = pcm.channels.iter().map(|c| &c[s0.min(s1)..s1]).collect();
                    let bytes = crate::audiolevels::wav_bytes(&parts, rate, format);
                    write_export(&crate::fsops::expand(&p), &bytes).map(|()| s1.saturating_sub(s0)).map_err(|e| e.to_string())
                },
                move |app, r| match r {
                    Ok(n) => {
                        app.toast(format!("Saved {} ({})", fmt::base_name(&path), fmt_time(n as f64 / rate as f64)));
                        app.refresh_all();
                    }
                    Err(e) => app.error(e),
                },
            );
        };
        let shown = fmt::resolve(&dir, &dest);
        if crate::fsops::expand(&shown).symlink_metadata().is_ok() {
            let text = format!("{} already exists. Replace it?", fmt::base_name(&shown));
            app.dialogs.push(Dialog::confirm("Replace the file?", &text, "Replace", true, write));
        } else {
            write(app);
        }
    }));
}

/// Writes an export beside its name and renames it into place, so a file already there is
/// replaced only by a complete one.
fn write_export(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    // A link stays a link: the file it leads to is the one replaced.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mode = std::fs::metadata(&path).map_or_else(|_| crate::vfs::default_file_mode(), |m| m.permissions().mode());
    let temp = path.with_file_name(format!(".qommander-export-{}", std::process::id()));
    let written = crate::vfs::create_private(&temp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode)))
        .and_then(|()| std::fs::rename(&temp, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_replaces_a_file_only_when_it_is_complete() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("qommander-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let take = dir.join("take.wav");
        std::fs::write(&take, "the recording").unwrap();
        std::fs::set_permissions(&take, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink("take.wav", dir.join("link.wav")).unwrap();
        write_export(&dir.join("link.wav"), b"new").unwrap();
        assert_eq!(std::fs::read(&take).unwrap(), b"new");
        assert!(dir.join("link.wav").is_symlink());
        assert_eq!(std::fs::metadata(&take).unwrap().permissions().mode() & 0o777, 0o640);
        // A folder under the name: nothing is replaced, and nothing is left behind.
        std::fs::create_dir(dir.join("folder.wav")).unwrap();
        assert!(write_export(&dir.join("folder.wav"), b"new").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "builds a real App: see ui/apptests.rs"]
    fn app_export_asks_before_replacing() {
        use crate::ui::apptests::{Dir, answer, app, confirm, pump, text};
        let dir = Dir::new("export");
        let samples: Vec<f32> = (0..8000).map(|i| ((i % 100) as f32 / 100.0) - 0.5).collect();
        let take = dir.file("take.wav", crate::audiolevels::wav_bytes(&[&samples], 8000, WavFormat::Int16));
        let original = std::fs::read(&take).unwrap();
        let mut a = app(&egui::Context::default());
        open(&mut a, text(&take), "take.wav".into(), original.len() as u64, 0, None);
        pump(&mut a);
        a.audio.as_mut().unwrap().region = Some((0.0, 0.25));
        export_region(&mut a);
        answer(&mut a, &text(&take));
        pump(&mut a);
        assert_eq!(std::fs::read(&take).unwrap(), original, "not before it was agreed to");
        confirm(&mut a);
        pump(&mut a);
        assert!(std::fs::read(&take).unwrap().len() < original.len());
    }

    #[test]
    fn formats_and_peaks() {
        assert_eq!(fmt_time(61.5), "1:01.500");
        assert_eq!(fmt_rate(44_100.0), "44.1 kHz");
        assert_eq!(fmt_rate(48_000.0), "48 kHz");
        assert_eq!(fmt_db(-3.04, "dBFS"), "−3.0 dBFS");
        assert_eq!(fmt_db(f64::NEG_INFINITY, "dBFS"), "−∞ dBFS");
        assert!(is_audio("Kick.WAV") && !is_audio("notes.txt"));
        let pcm = Pcm { channels: vec![vec![0.0, 0.5, -0.25, 1.0]], rate: 4, bits: 16 };
        let lohi = |l: Vec<Vec<(f32, f32, f32)>>| l[0].iter().map(|&(lo, hi, _)| (lo, hi)).collect::<Vec<_>>();
        assert_eq!(lohi(peaks(&pcm, 0.0, 4.0, 2)), vec![(0.0, 0.5), (-0.25, 1.0)]);
        assert_eq!(lohi(peaks(&pcm, 1.0, 3.0, 2)), vec![(0.0, 0.5), (-0.25, 0.5)]);
        assert!((peaks(&pcm, 0.0, 4.0, 2)[0][0].2 - 0.125f32.sqrt()).abs() < 1e-6);
    }
}
