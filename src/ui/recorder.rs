// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The recorder (Ctrl+Shift+R): the other panel records what the computer plays (an output) or
//! an input. It listens while open (a scrolling waveform, level meters, loudness and a spectrum);
//! Record writes a WAV file into the folder of the panel beside it, Pause and Continue stay in
//! the same file, Stop closes it. The capture itself is `crate::recorder`.

use super::analyzer::Bands;
use super::music::{Hold, meters};
use super::theme::{Theme, mix};
use super::{App, LoadOpts, fmt};
use crate::bus::Manager;
use crate::recorder::{self as engine, Done, Source};
use eframe::egui::{self, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};
use serde_json::Value;
use std::time::Instant;

/// Seconds of history in the scrolling waveform; the engine sends 100 columns a second.
const SECONDS: usize = 20;
const COLS: usize = 100 * SECONDS;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Mode {
    #[default]
    Idle,
    Recording,
    Paused,
}

/// A `rec-meter` event.
#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct Meter {
    session: u64,
    #[serde(default)]
    peak: Vec<f32>,
    #[serde(default)]
    wave: Vec<Vec<f32>>,
    #[serde(default)]
    bands: Vec<f32>,
    momentary: Option<f64>,
    short_term: Option<f64>,
    integrated: Option<f64>,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    frames: u64,
    #[serde(default)]
    overs: u64,
    #[serde(default)]
    rate: u32,
    path: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
pub struct Rec {
    pub mode: Mode,
    sources: Vec<Source>,
    /// The state line's text while listening ("Starting…", "Listening", an error).
    status: String,
    session: u64,
    /// Numbers each opening of the panel, so a late answer for a closed one is dropped.
    opening: u64,
    channels: usize,
    rate: u32,
    /// Per channel, `COLS` pairs of min, max, a ring starting at `head`.
    wave: Vec<Vec<f32>>,
    /// Which columns were recorded (drawn in the accent colour).
    marks: Vec<bool>,
    head: usize,
    meter: Option<Meter>,
    hold: Hold,
    bands: Bands,
    /// The file being written.
    file: String,
    name: String,
    src: String,
    keep: String,
    rate_sel: String,
    /// When Record began to pulse, for the animation.
    since: Option<Instant>,
}

fn state(app: &App) -> crate::bus::State<'_, engine::Recorder> {
    app.handle.state::<engine::Recorder>()
}

fn setting(app: &App, key: &str) -> Option<String> {
    app.settings.rest.get(key).map(|v| match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    })
}

fn set_setting(app: &mut App, key: &str, v: impl Into<Value>) {
    app.settings.rest.insert(key.into(), v.into());
    app.save_soon();
}

fn format(app: &App) -> String {
    setting(app, "recFormat").filter(|f| ["int16", "int24", "float32"].contains(&f.as_str())).unwrap_or_else(|| "int24".into())
}

/// The panel that shows the recorder, if one does.
pub fn pane(app: &App) -> Option<usize> {
    app.panes.iter().position(|p| p.recorder)
}

/// The panel recordings go into: the one beside the recorder.
fn into(app: &App) -> Option<usize> {
    pane(app).map(|i| 1 - i)
}

fn default_name() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals; localtime_r only writes `tm`.
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("Recording {:04}-{:02}-{:02} {:02}.{:02}.{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

pub fn clock(t: f64) -> String {
    let h = (t / 3600.0).floor();
    let m = ((t % 3600.0) / 60.0).floor();
    let s = t % 60.0;
    format!("{}:{:02}:{:04.1}", h as u64, m as u64, s)
}

// ── opening and closing ────────────────────────────────────────────────

/// Ctrl+Shift+R: the recorder in the other panel, or away.
pub fn toggle(app: &mut App, on: Option<bool>) {
    let open = pane(app);
    if !on.unwrap_or(open.is_none()) {
        if open.is_some() {
            close(app);
        }
        return;
    }
    if open.is_some() {
        return;
    }
    let o = app.other();
    if app.panes[o].queue_view {
        super::music::toggle_queue(app, Some(false));
    }
    app.panes[o].quick_view = false;
    app.panes[o].recorder = true;
    app.rec.opening += 1;
    let opening = app.rec.opening;
    app.rec.status = "Looking for sound devices…".into();
    app.rec.name = default_name();
    app.rec.sources.clear();
    app.rec.meter = None;
    app.spawn(engine::rec_sources, move |app, res| {
        if app.rec.opening != opening || pane(app).is_none() {
            return;
        }
        match res {
            Err(e) => app.rec.status = e,
            Ok(list) => {
                let want = setting(app, "recSource").unwrap_or_default();
                let pick = list
                    .iter()
                    .find(|s| s.name == want)
                    .or_else(|| list.iter().find(|s| s.output && s.default))
                    .or(list.first())
                    .map(|s| s.name.clone());
                app.rec.sources = list;
                match pick {
                    None => app.rec.status = "No sound devices found".into(),
                    Some(name) => {
                        app.rec.src = name;
                        fill_channels(app);
                        listen(app);
                    }
                }
            }
        }
    });
}

/// Closes the recorder; refused while recording, so a recording never ends by accident.
pub fn close(app: &mut App) -> bool {
    if app.rec.mode != Mode::Idle {
        app.error("Stop the recording first (Alt+S)");
        return false;
    }
    let h = app.handle.clone();
    std::thread::spawn(move || {
        let _ = engine::rec_close(h.state::<engine::Recorder>());
    });
    app.rec.opening += 1;
    (app.rec.session, app.rec.meter) = (0, None);
    for p in &mut app.panes {
        p.recorder = false;
    }
    true
}

fn source(app: &App) -> Option<&Source> {
    app.rec.sources.iter().find(|s| s.name == app.rec.src)
}

/// Channel choices for a source: pairs as stereo, and each channel on its own.
fn channel_options(n: u32) -> Vec<(String, String)> {
    let mut opts = Vec::new();
    let mut c = 0;
    while c + 1 < n {
        opts.push((format!("{c},{}", c + 1), format!("{}–{} (stereo)", c + 1, c + 2)));
        c += 2;
    }
    opts.extend((0..n).map(|c| (c.to_string(), format!("{} (mono)", c + 1))));
    opts
}

fn rate_options(device: u32) -> Vec<(String, String)> {
    let mut rates: Vec<u32> = Vec::new();
    for r in [device, 44100, 48000, 88200, 96000] {
        if r > 0 && !rates.contains(&r) {
            rates.push(r);
        }
    }
    rates
        .into_iter()
        .map(|r| (r.to_string(), format!("{}{}", super::audio::fmt_rate(r as f64), if r == device { " (device)" } else { "" })))
        .collect()
}

/// Picks the channels and rate for the chosen source: the saved ones when it has them.
fn fill_channels(app: &mut App) {
    let Some(src) = source(app).cloned() else { return };
    let keep = setting(app, "recKeep").unwrap_or_default();
    let opts = channel_options(src.channels);
    app.rec.keep = if opts.iter().any(|(v, _)| *v == keep) { keep } else { opts[0].0.clone() };
    let rate = setting(app, "recRate").unwrap_or_default();
    app.rec.rate_sel = if rate_options(src.rate).iter().any(|(v, _)| *v == rate) { rate } else { src.rate.to_string() };
}

/// (Re)opens the chosen source; the meters start moving.
fn listen(app: &mut App) {
    let Some(src) = source(app).cloned() else { return };
    let keep: Vec<usize> = app.rec.keep.split(',').filter_map(|c| c.parse().ok()).collect();
    let rate: u32 = app.rec.rate_sel.parse().unwrap_or(src.rate);
    let r = &mut app.rec;
    (r.channels, r.rate) = (keep.len(), rate);
    r.wave = vec![vec![0.0; COLS * 2]; keep.len()];
    r.marks = vec![false; COLS];
    r.head = 0;
    r.meter = None;
    r.hold = Hold::default();
    r.bands = Bands::default();
    r.session = 0;
    r.status = "Starting…".into();
    let opening = r.opening;
    let h = app.handle.clone();
    app.spawn(
        move || engine::rec_open(h.clone(), h.state::<engine::Recorder>(), src.name, src.output, src.channels, keep, rate),
        move |app, res| {
            if app.rec.opening != opening {
                return;
            }
            match res {
                Ok(s) => (app.rec.session, app.rec.status) = (s, "Listening".into()),
                Err(e) => app.rec.status = e,
            }
        },
    );
}

// ── recording ──────────────────────────────────────────────────────────

/// Alt+R: record; while recording, pause (or with `pause_only` just pause); while paused, continue.
pub fn record(app: &mut App, pause_only: bool) {
    if pane(app).is_none() {
        return toggle(app, Some(true));
    }
    let res = match app.rec.mode {
        Mode::Recording => engine::rec_pause(state(app), true).map(|()| Mode::Paused),
        _ if pause_only => return,
        Mode::Paused => engine::rec_pause(state(app), false).map(|()| Mode::Recording),
        Mode::Idle => {
            let Some(o) = into(app) else { return };
            let tab = app.panes[o].tab();
            if fmt::is_remote(&tab.path) || tab.archive.is_some() || tab.list.is_some() {
                return app.error("Recordings go into a folder on this computer: open one in the other panel");
            }
            if app.rec.session == 0 {
                return app.error("The recorder isn't listening: choose a source");
            }
            let dir = tab.path.clone();
            match engine::rec_record(state(app), dir.clone(), app.rec.name.clone(), format(app)) {
                Ok(file) => {
                    app.rec.marks.iter_mut().for_each(|m| *m = false);
                    let focus = fmt::base_name(&file).to_string();
                    app.rec.file = file;
                    app.rec.since = Some(Instant::now());
                    app.load_dir(o, dir, LoadOpts { focus: Some(focus), silent: true, no_history: true, ..Default::default() });
                    Ok(Mode::Recording)
                }
                Err(e) => Err(e),
            }
        }
    };
    match res {
        Ok(m) => app.rec.mode = m,
        Err(e) => app.error(e),
    }
}

/// Alt+S: stops the recording and closes its file; the recorder keeps listening.
pub fn stop(app: &mut App) {
    if app.rec.mode == Mode::Idle {
        return;
    }
    let res = engine::rec_stop(state(app));
    app.rec.mode = Mode::Idle;
    app.rec.since = None;
    app.rec.name = default_name();
    match res {
        Ok(Some(done)) => saved(app, &done, false),
        Ok(None) => {}
        Err(e) => app.error(e),
    }
}

/// Says where a finished take went and shows it in the panel beside the recorder.
fn saved(app: &mut App, done: &Done, device_stopped: bool) {
    let name = fmt::base_name(&done.path).to_string();
    let parts = if done.parts > 1 { format!("{} files, the last ", done.parts) } else { String::new() };
    let text = format!("Saved {parts}{name}: {}", clock(done.frames as f64 / done.rate.max(1) as f64));
    if device_stopped {
        app.error(format!("The sound device stopped. {text}"));
    } else {
        app.toast(text);
    }
    let parent = std::path::Path::new(&done.path).parent().map(|p| p.to_string_lossy().into_owned());
    for o in into(app).into_iter().chain((pane(app).is_none()).then_some(app.active)) {
        if parent.as_deref() == Some(app.panes[o].tab().path.as_str()) {
            let dir = app.panes[o].tab().path.clone();
            app.load_dir(o, dir, LoadOpts { focus: Some(name.clone()), silent: true, no_history: true, ..Default::default() });
        }
    }
}

/// At F10: a running recording is finished and kept.
pub fn quit(app: &mut App) {
    stop(app);
}

pub fn event(app: &mut App, name: &str, p: &Value) {
    match name {
        "rec-meter" => {
            let Ok(m) = serde_json::from_value::<Meter>(p.clone()) else { return };
            if m.session != app.rec.session || pane(app).is_none() {
                return;
            }
            // A recording that stopped by itself (a full disk): say why.
            if let Some(e) = &m.error {
                app.error(e.clone());
                app.rec.mode = Mode::Idle;
            }
            if m.mode == "idle" && app.rec.mode != Mode::Idle {
                app.rec.mode = Mode::Idle;
            }
            let r = &mut app.rec;
            if let Some(path) = &m.path {
                r.file.clone_from(path);
            }
            let cols = m.wave.first().map_or(0, |w| w.len() / 2);
            for k in 0..cols {
                for (c, w) in m.wave.iter().enumerate().take(r.wave.len()) {
                    r.wave[c][r.head * 2] = w[k * 2];
                    r.wave[c][r.head * 2 + 1] = w[k * 2 + 1];
                }
                r.marks[r.head] = m.mode == "recording";
                r.head = (r.head + 1) % COLS;
            }
            r.meter = Some(m);
        }
        "rec-ended" => {
            if p["session"].as_u64() != Some(app.rec.session) || app.rec.session == 0 {
                return;
            }
            app.rec.mode = Mode::Idle;
            app.rec.session = 0;
            if let Ok(Some(done)) = serde_json::from_value::<Option<Done>>(p["done"].clone()) {
                saved(app, &done, true);
            }
            app.rec.status = "The sound device stopped: choose a source to listen again".into();
        }
        _ => {}
    }
}

// ── drawing ────────────────────────────────────────────────────────────

/// The recorder panel's status line: what it listens to, and the file being written.
pub fn status(app: &App) -> String {
    if app.rec.mode != Mode::Idle && !app.rec.file.is_empty() {
        return format!("Recording to {}", app.rec.file);
    }
    match source(app) {
        Some(s) => format!("Recorder: {}", if s.description.is_empty() { &s.name } else { &s.description }),
        None => "Recorder: no source".into(),
    }
}

/// The function key bar's button: (outlined, red) while the recorder is open / recording.
pub fn fkey(app: &App) -> (bool, bool, &'static str) {
    let open = pane(app).is_some();
    let tip = match app.rec.mode {
        Mode::Recording => "Recording: Alt+R pauses, Alt+S stops",
        Mode::Paused => "Recording paused: Alt+R continues, Alt+S stops",
        Mode::Idle if open => "Close the recorder (Ctrl+Shift+R)",
        Mode::Idle => "Recorder: record what you hear or an input (Ctrl+Shift+R)",
    };
    (open, app.rec.mode != Mode::Idle, tip)
}

/// A drop-down as 0.39.0's page draws a `<select>` (the toolkit's combo box), as wide as its
/// widest choice up to 260 px. `options` are (value, label); a value of "" is a group heading.
/// Returns whether the choice changed.
fn select(ui: &mut egui::Ui, theme: &Theme, value: &mut String, options: &[(String, String)], enabled: bool, tip: &str) -> bool {
    let width = select_width(ui, options);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), if enabled { Sense::click() } else { Sense::hover() });
    let resp = if tip.is_empty() { resp } else { resp.on_hover_text(tip) };
    let shown = options.iter().find(|(v, _)| v == value).map_or(value.as_str(), |(_, l)| l.as_str());
    super::widgets::select_face(ui, rect, shown, 12.0, resp.hovered(), enabled);
    let mut changed = false;
    if enabled {
        egui::Popup::menu(&resp).width(width.max(160.0)).show(|ui| {
            for (v, l) in options {
                if v.is_empty() {
                    ui.label(RichText::new(l).size(11.0).color(theme.muted).strong());
                } else if ui.selectable_label(value == v, l).clicked() {
                    *value = v.clone();
                    changed = true;
                    ui.close();
                }
            }
        });
    }
    changed
}

fn select_width(ui: &egui::Ui, options: &[(String, String)]) -> f32 {
    options.iter().filter(|(v, _)| !v.is_empty()).map(|(_, l)| super::widgets::select_width_for(ui, l, 12.0)).fold(0.0, f32::max).clamp(60.0, 260.0)
}

/// A "Label [field]" pair of the form, 6 px apart.
fn labelled<R>(ui: &mut egui::Ui, theme: &Theme, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let h = 32.0;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new(label).size(12.0).color(theme.muted));
        add(ui)
    })
    .inner
}

/// A button of the bar: at least 92 px, its text on the left. `record`: red text, and with
/// `pulse` (0..1) filled red, fading as 0.39.0's Record does while it records.
fn bar_button(ui: &mut egui::Ui, theme: &Theme, text: &str, tip: &str, enabled: bool, record: bool, pulse: Option<f32>) -> bool {
    let font = FontId::proportional(13.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), font, egui::Color32::PLACEHOLDER);
    let size = vec2((g.size().x + 18.0 + 2.0).max(92.0), 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let resp = resp.on_hover_text(tip);
    let p = ui.painter();
    let mut text_col = if record { theme.danger } else { theme.text };
    if let Some(t) = pulse {
        // 0.39.0's rec-pulse: full red fading to a 22 % tint of it, and back.
        let fill = mix(theme.danger, theme.pane, 0.78 * t);
        p.rect(rect, 5.0, fill, Stroke::new(1.0, theme.danger), egui::StrokeKind::Inside);
        text_col = mix(theme.bg, theme.danger, t);
    } else if enabled && resp.hovered() {
        p.rect(rect, 5.0, theme.hover, Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    }
    if !enabled && pulse.is_none() {
        text_col = text_col.gamma_multiply(0.45);
    }
    p.galley(pos2(rect.min.x + 10.0, rect.center().y - g.size().y / 2.0), g, text_col);
    enabled && resp.clicked()
}

/// The recorder in panel `pi` (inside the panel's 10 px padding).
pub fn draw(app: &mut App, ui: &mut egui::Ui, _pi: usize) {
    let theme = app.theme.clone();
    let mode = app.rec.mode;
    let idle = mode == Mode::Idle;
    ui.spacing_mut().item_spacing = vec2(14.0, 10.0);
    let full = ui.max_rect();

    // Head: state, time, and the loudness on the right.
    ui.horizontal(|ui| {
        let (text, col) = match mode {
            Mode::Recording => ("● Recording".to_string(), theme.danger),
            Mode::Paused => ("❚❚ Paused".to_string(), theme.palette[1]),
            Mode::Idle => (if app.rec.status.is_empty() { "Recorder".into() } else { app.rec.status.clone() }, theme.text),
        };
        ui.label(RichText::new(text).font(super::fonts::semibold_at(13.0)).color(col));
        let m = app.rec.meter.as_ref();
        let t = m.map_or(0.0, |m| m.frames as f64 / m.rate.max(1) as f64);
        ui.label(RichText::new(clock(t)).size(20.0).color(theme.text));
        if let Some(m) = m {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let lu = |v: Option<f64>| v.filter(|v| *v >= -70.0).map_or("—".to_string(), |v| format!("{v:.1}"));
                let overs = if m.overs > 0 { format!(" · {} overs", m.overs) } else { String::new() };
                ui.label(
                    RichText::new(format!("M {} · S {} · I {} LUFS{overs}", lu(m.momentary), lu(m.short_term), lu(m.integrated)))
                        .size(12.0)
                        .color(theme.muted),
                )
                .on_hover_text("Loudness after EBU R128: momentary (0.4 s), short-term (3 s) and integrated over the recording");
            });
        }
    });

    // The form: source, channels, rate, format, wrapping as the page's flex row does.
    let mut src_opts = Vec::new();
    if app.rec.sources.is_empty() {
        let text = if app.rec.status.starts_with("Looking") { "Looking for sound devices…" } else { "No sound devices" };
        src_opts.push((app.rec.src.clone(), text.to_string()));
    } else {
        for (output, head) in [(true, "What you hear (outputs)"), (false, "Inputs")] {
            src_opts.push((String::new(), head.to_string()));
            for s in app.rec.sources.iter().filter(|s| s.output == output) {
                let label = if s.description.is_empty() { s.name.clone() } else { s.description.clone() };
                src_opts.push((s.name.clone(), format!("{label}{}", if s.default { " (default)" } else { "" })));
            }
        }
    }
    let has = !app.rec.sources.is_empty();
    let (chan, rates) = source(app).map_or((Vec::new(), Vec::new()), |s| (channel_options(s.channels), rate_options(s.rate)));
    let fmts = [("int16", "WAV 16-bit"), ("int24", "WAV 24-bit"), ("float32", "WAV 32-bit float")].map(|(v, l)| (v.to_string(), l.to_string()));
    let mut fields = [
        ("Source", app.rec.src.clone(), src_opts, idle && has),
        ("Channels", app.rec.keep.clone(), chan, idle && has),
        ("Rate", app.rec.rate_sel.clone(), rates, idle && has),
        ("Format", format(app), fmts.to_vec(), idle),
    ];
    let label_font = FontId::proportional(12.0);
    let widths: Vec<f32> = fields
        .iter()
        .map(|(l, _, o, _)| ui.painter().layout_no_wrap(l.to_string(), label_font.clone(), theme.muted).size().x + 6.0 + select_width(ui, o))
        .collect();
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut x = 0.0;
    for (i, w) in widths.iter().enumerate() {
        if x > 0.0 && x + 14.0 + w > full.width() {
            rows.push(Vec::new());
            x = 0.0;
        }
        x += if x > 0.0 { 14.0 } else { 0.0 } + w;
        rows.last_mut().expect("a row").push(i);
    }
    let mut changed = [false; 4];
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        for row in &rows {
            ui.allocate_ui_with_layout(vec2(full.width(), 32.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                for &i in row {
                    let (label, value, opts, enabled) = &mut fields[i];
                    changed[i] = labelled(ui, &theme, label, |ui| select(ui, &theme, value, opts, *enabled, ""));
                }
            });
        }
    });
    let [src, keep, rate, f] = fields.map(|f| f.1);
    let mut reopen = false;
    let mut refill = false;
    if changed[0] {
        app.rec.src = src.clone();
        set_setting(app, "recSource", src);
        refill = true;
    }
    if changed[1] {
        app.rec.keep = keep.clone();
        set_setting(app, "recKeep", keep);
        reopen = true;
    }
    if changed[2] {
        app.rec.rate_sel = rate.clone();
        set_setting(app, "recRate", rate.parse::<u64>().unwrap_or(0));
        reopen = true;
    }
    if changed[3] {
        set_setting(app, "recFormat", f);
    }
    if refill {
        fill_channels(app);
        reopen = true;
    }
    if reopen {
        listen(app);
    }

    // The name, and where it goes.
    ui.allocate_ui_with_layout(vec2(full.width(), 28.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let into_path = into(app).map(|o| app.panes[o].tab().path.clone()).unwrap_or_default();
        let field_w = (ui.available_width() * 0.6).clamp(120.0, 316.0);
        labelled(ui, &theme, "Name", |ui| {
            let r = ui.add_enabled(idle, egui::TextEdit::singleline(&mut app.rec.name).font(FontId::proportional(12.0)).desired_width(field_w));
            if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Escape)) {
                r.surrender_focus();
            }
        });
        let text = format!("→ {into_path}");
        let g = super::list::galley(ui, &text, FontId::proportional(12.0), theme.muted, ui.available_width());
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y), Sense::hover());
        ui.painter().with_clip_rect(r).galley(pos2(r.min.x, r.center().y - g.size().y / 2.0), g, theme.muted);
    });

    // What is below the waveform, from the bottom up: hint, bar, spectrum (84), meters (44).
    let hint = "Records what you hear (an output) or an input into the folder of the other panel, as it plays: nothing is written until Record. Alt+R records, pauses and continues in the same file, Alt+S stops. Ctrl+Shift+R closes the recorder.";
    let hint_g = ui.painter().layout(hint.to_string(), FontId::proportional(13.0), theme.text, full.width());
    let below = 44.0 + 84.0 + 26.0 + hint_g.size().y + 4.0 * 10.0;
    let wave_h = (full.max.y - ui.cursor().min.y - below).clamp(110.0, 300.0);
    let (wave_r, wave_resp) = ui.allocate_exact_size(vec2(full.width(), wave_h), Sense::hover());
    wave_resp.on_hover_text(format!("The last {SECONDS} seconds; what is recorded is drawn in the accent colour"));
    draw_wave(ui.painter(), wave_r, &app.rec, &theme);

    let (meter_r, _) = ui.allocate_exact_size(vec2(full.width(), 44.0), Sense::hover());
    let peak = app.rec.meter.as_ref().map(|m| m.peak.clone()).unwrap_or_else(|| vec![0.0; app.rec.channels.max(1)]);
    meters(ui.painter(), meter_r, &mut app.rec.hold, &peak, &theme);

    // The engine sends the bands below Nyquist only.
    let levels = app.rec.meter.as_ref().map(|m| m.bands.clone());
    app.rec.bands.show(ui, &theme, levels.as_deref(), 84.0);

    // The bar: Record, Pause, Stop, and the file on the right.
    let pulse = (mode == Mode::Recording).then(|| {
        if !app.animations {
            return 0.0;
        }
        let t = app.rec.since.map_or(0.0, |s| s.elapsed().as_secs_f32()) / 0.9;
        let tri = t % 2.0;
        let x = if tri < 1.0 { tri } else { 2.0 - tri };
        // ease-in-out
        x * x * (3.0 - 2.0 * x)
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let label = if mode == Mode::Paused { "● Continue" } else { "● Record" };
        if bar_button(ui, &theme, label, "Record, pause and continue (Alt+R)", mode != Mode::Recording, true, pulse) {
            record(app, false);
        }
        if bar_button(ui, &theme, "❚❚ Pause", "Pause; Record continues in the same file (Alt+R)", mode == Mode::Recording, false, None) {
            record(app, true);
        }
        if bar_button(ui, &theme, "■ Stop", "Stop and close the file (Alt+S)", !idle, false, None) {
            stop(app);
        }
        if !idle {
            let name = fmt::base_name(&app.rec.file).to_string();
            let g = super::list::galley(ui, &name, FontId::proportional(12.0), theme.muted, ui.available_width());
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
            ui.painter().with_clip_rect(r).galley(pos2(r.max.x - g.size().x.min(r.width()), r.center().y - g.size().y / 2.0), g, theme.muted);
        }
    });
    let (hint_r, _) = ui.allocate_exact_size(vec2(full.width(), hint_g.size().y), Sense::hover());
    ui.painter().galley(hint_r.min, hint_g, theme.text);

    if pane(app).is_some() {
        ui.ctx().request_repaint();
    }
}

/// The scrolling waveform: one lane per channel, newest on the right.
fn draw_wave(p: &egui::Painter, r: Rect, rec: &Rec, theme: &Theme) {
    p.rect(r, 6.0, theme.bg, Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let lanes = rec.channels.max(1);
    let lane_h = r.height() / lanes as f32;
    for c in 1..lanes {
        p.hline(r.x_range(), (r.min.y + c as f32 * lane_h).round(), Stroke::new(1.0, theme.border));
    }
    if rec.wave.is_empty() {
        return;
    }
    let ppp = p.ctx().pixels_per_point();
    let px = 1.0 / ppp;
    let w = (r.width() * ppp).floor() as usize;
    let per = COLS as f32 / w.max(1) as f32;
    for (c, ring) in rec.wave.iter().enumerate() {
        let mid = r.min.y + lane_h * c as f32 + lane_h / 2.0;
        let amp = lane_h / 2.0 - 2.0;
        for x in 0..w {
            let from = (x as f32 * per) as usize;
            let to = (((x + 1) as f32 * per) as usize).max(from + 1).min(COLS);
            let (mut lo, mut hi, mut marked) = (0f32, 0f32, false);
            for k in from..to {
                let i = (rec.head + k) % COLS;
                lo = lo.min(ring[i * 2]);
                hi = hi.max(ring[i * 2 + 1]);
                marked |= rec.marks[i];
            }
            if hi - lo < 1e-6 {
                continue;
            }
            let top = mid - hi.min(1.0) * amp;
            let h = ((hi.min(1.0) - lo.max(-1.0)) * amp).max(1.0);
            let x0 = r.min.x + x as f32 * px;
            p.rect_filled(Rect::from_min_size(pos2(x0, top), vec2(px, h)), 0.0, if marked { theme.accent } else { theme.muted });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_choices() {
        assert_eq!(clock(0.0), "0:00:00.0");
        assert_eq!(clock(3725.3), "1:02:05.3");
        let c = channel_options(4);
        assert_eq!(c.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>(), ["0,1", "2,3", "0", "1", "2", "3"]);
        assert_eq!(c[1].1, "3–4 (stereo)");
        assert_eq!(channel_options(1), [("0".to_string(), "1 (mono)".to_string())]);
        let r = rate_options(48000);
        assert_eq!(r.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>(), ["48000", "44100", "88200", "96000"]);
        assert!(r[0].1.ends_with("(device)"));
    }
}
