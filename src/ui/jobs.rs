// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Copy and move jobs as cards in the bottom-right corner: progress, speed, time left, pause
//! and cancel. The jobs themselves run in the backend (jobs.rs, transfer.rs).

use super::App;
use super::fmt;
use crate::bus::Manager;
use eframe::egui::{self, RichText, class::HasClasses, pos2, vec2};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

pub struct Job {
    pub id: u64,
    pub op: String,
    state: String,
    phase: String,
    current: String,
    done_bytes: u64,
    total_bytes: u64,
    verified_bytes: u64,
    done_files: u64,
    total_files: u64,
    verify: bool,
    /// The check's name for "Verifying (…)".
    verify_name: String,
    failed: u64,
    started: Instant,
    /// (when, bytes) samples for the speed, over the last 5 s.
    samples: Vec<(Instant, u64)>,
    /// The speed once a second, for the graph (90 points at most).
    speeds: Vec<f64>,
    last_point: Option<Instant>,
    paused: bool,
    /// Every file's result so far, shared with the file list (☰) while it is open.
    log: Rc<RefCell<FileLog>>,
}

/// A job's file results: status, source, destination, size, error.
#[derive(Default)]
pub struct FileLog {
    rows: Vec<(String, String, String, u64, String)>,
    /// All, failed, skipped (or already complete), verified.
    counts: [u64; 4],
    finished: bool,
}

/// Results kept: past twice this, every failure and the latest this many.
const FILES_KEPT: usize = 5000;

/// The file list of a job (☰ on its card), live while it runs.
pub struct JobFiles {
    log: Rc<RefCell<FileLog>>,
    filter: usize,
}

/// What a finished job reports.
pub struct Finished {
    pub title: String,
    pub summary: String,
    pub cancelled: bool,
    pub failed: Vec<(String, String)>,
    /// For retrying: the job's op and verify, and each failed (src, dst, error).
    pub op: String,
    pub verify: Value,
    pub pairs: Vec<(String, String, String)>,
}

/// "N items could not be copied": pick which to try again.
pub struct Failures {
    op: String,
    verify: Value,
    rows: Vec<(String, String, String, bool)>,
}

pub fn failures_dialog(app: &mut super::App, d: Finished) {
    let (_, past) = word(&d.op);
    let title = format!("{} item(s) could not be {}", d.pairs.len(), past.to_lowercase());
    let rows = d.pairs.into_iter().map(|(s, t, e)| (s, t, e, true)).collect();
    let f = Failures { op: d.op, verify: d.verify, rows };
    app.dialogs.push(super::dialogs::Dialog { title, kind: super::dialogs::Kind::Failures(Box::new(f)) });
}

pub fn draw_failures(app: &mut super::App, ui: &mut eframe::egui::Ui, f: &mut Failures) -> super::dialogs::Outcome {
    use super::dialogs::Outcome;
    use eframe::egui::{self, RichText};
    let theme = app.theme.clone();
    let mut all = f.rows.iter().all(|r| r.3);
    if ui.checkbox(&mut all, "All").changed() {
        f.rows.iter_mut().for_each(|r| r.3 = all);
    }
    egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
        egui::Grid::new("failures").num_columns(3).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for (src, _, err, on) in &mut f.rows {
                ui.checkbox(on, "");
                // The name first (a long path would hide it), the whole path on hover.
                let name = if src.is_empty() { "Job".to_string() } else { fmt::base_name(src).to_string() };
                ui.add_sized([260.0, 18.0], egui::Label::new(name).truncate()).on_hover_text(fmt::tilde(src));
                ui.label(RichText::new(err.as_str()).color(theme.danger).size(12.0));
                ui.end_row();
            }
        });
    });
    let retryable = (f.op == "copy" || f.op == "move") && f.rows.iter().any(|r| !r.0.is_empty());
    ui.add_space(6.0);
    let moved = if f.op == "move" { "; folders containing failed files were left in place" } else { "" };
    let again = if retryable { " Retrying replaces any partial output at the destination." } else { "" };
    ui.label(RichText::new(format!("Everything else finished{moved}.{again}")).size(11.5).color(theme.muted));
    ui.add_space(10.0);
    let mut out = Outcome::Keep;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if retryable {
            let b = egui::class::HasClasses::with_class(egui::Button::new("Retry selected"), super::style::PRIMARY);
            if ui.add(b).clicked() {
                let pairs: Vec<Value> =
                    f.rows.iter().filter(|r| r.3 && !r.0.is_empty()).map(|r| serde_json::json!({ "src": r.0, "dst": r.1 })).collect();
                let (op, verify) = (f.op.clone(), f.verify.clone());
                out = Outcome::Then(Box::new(move |app| retry(app, &op, verify, pairs)));
            }
        }
        if ui.button("Close").clicked() {
            out = Outcome::Close;
        }
    });
    out
}

fn retry(app: &mut super::App, op: &str, verify: Value, pairs: Vec<Value>) {
    use crate::bus::Manager;
    if pairs.is_empty() {
        return;
    }
    let opv: Result<crate::transfer::Op, _> = serde_json::from_value(op.into());
    let pv: Result<Vec<crate::jobs::Pair>, _> = serde_json::from_value(Value::Array(pairs.clone()));
    let (Ok(opv), Ok(pv)) = (opv, pv) else { return };
    let verify: Option<crate::hash::Algo> = serde_json::from_value(verify).ok().flatten();
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let id =
        crate::jobs::start_transfer(app.handle.clone(), jobs, opv, Vec::new(), String::new(), crate::transfer::Conflict::Overwrite, verify, Some(pv));
    app.jobs.track(id, op, pairs.len());
}

#[derive(Default)]
pub struct JobList {
    jobs: Vec<Job>,
}

fn word(op: &str) -> (&'static str, &'static str) {
    match op {
        "move" => ("Moving", "Moved"),
        "extract" => ("Extracting", "Extracted"),
        "pack" => ("Packing", "Packed"),
        _ => ("Copying", "Copied"),
    }
}

impl JobList {
    pub fn track(&mut self, id: u64, op: &str, _count: usize) {
        if self.jobs.iter().any(|j| j.id == id) {
            return;
        }
        self.jobs.push(Job {
            id,
            op: op.into(),
            state: "queued".into(),
            phase: "copying".into(),
            current: String::new(),
            done_bytes: 0,
            total_bytes: 0,
            verified_bytes: 0,
            done_files: 0,
            total_files: 0,
            verify: false,
            verify_name: String::new(),
            failed: 0,
            started: Instant::now(),
            samples: Vec::new(),
            speeds: Vec::new(),
            last_point: None,
            paused: false,
            log: Rc::default(),
        });
    }

    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    pub fn progress(&mut self, p: &Value) {
        let id = p["id"].as_u64().unwrap_or(0);
        if !self.jobs.iter().any(|j| j.id == id) {
            let op = p["op"].as_str().unwrap_or("copy").to_string();
            self.track(id, &op, 0);
        }
        let j = self.jobs.iter_mut().find(|j| j.id == id).unwrap();
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let n = |k: &str| p[k].as_u64().unwrap_or(0);
        j.state = s("state");
        j.phase = s("phase");
        let cur = s("current");
        if !cur.is_empty() {
            j.current = cur;
        }
        j.done_bytes = n("doneBytes");
        j.total_bytes = n("totalBytes");
        j.verified_bytes = n("verifiedBytes");
        j.done_files = n("doneFiles");
        j.total_files = n("totalFiles");
        j.verify = !p["verify"].is_null();
        j.verify_name = match p["verify"].as_str().unwrap_or_default() {
            "xxh3" => "xxHash3 (fast)",
            "sha256" => "SHA-256",
            "blake3" => "BLAKE3",
            "sha1" => "SHA-1",
            _ => "",
        }
        .to_string();
        if let Some(files) = p["files"].as_array() {
            j.failed += files.iter().filter(|f| f["status"] == "failed").count() as u64;
            let mut log = j.log.borrow_mut();
            for f in files {
                let st = f["status"].as_str().unwrap_or_default().to_string();
                log.counts[0] += 1;
                match st.as_str() {
                    "failed" => log.counts[1] += 1,
                    "skipped" | "complete" => log.counts[2] += 1,
                    "verified" => log.counts[3] += 1,
                    _ => {}
                }
                let txt = |k: &str| f[k].as_str().unwrap_or_default().to_string();
                log.rows.push((st, txt("src"), txt("dst"), f["size"].as_u64().unwrap_or(0), txt("error")));
            }
            // A job over a million files: every failure is kept (to retry them), of the rest the latest.
            if log.rows.len() > FILES_KEPT * 2 {
                let from = log.rows.len() - FILES_KEPT;
                let mut i = 0;
                log.rows.retain(|r| {
                    i += 1;
                    i > from || r.0 == "failed"
                });
            }
        }
        // Speed counts copying and verification reads alike, over a 5 s window.
        let now = Instant::now();
        if j.state == "running" {
            j.samples.push((now, j.done_bytes + j.verified_bytes));
            while j.samples.len() > 2 && now.duration_since(j.samples[0].0).as_secs_f32() > 5.0 {
                j.samples.remove(0);
            }
        } else {
            j.samples.clear();
        }
        if let Some(s) = speed(j)
            && j.last_point.is_none_or(|t| now.duration_since(t).as_secs_f32() >= 1.0)
        {
            j.speeds.push(s);
            if j.speeds.len() > 90 {
                j.speeds.remove(0);
            }
            j.last_point = Some(now);
        }
    }

    pub fn done(&mut self, d: &Value) -> Option<Finished> {
        let id = d["id"].as_u64().unwrap_or(0);
        let job = self.jobs.iter().position(|j| j.id == id).map(|i| self.jobs.remove(i));
        if let Some(j) = &job {
            j.log.borrow_mut().finished = true;
        }
        let op = d["op"].as_str().unwrap_or("copy");
        let (_, past) = word(op);
        let files = d["doneFiles"].as_u64().unwrap_or(0);
        let skipped = d["skipped"].as_u64().unwrap_or(0);
        let verified = d["verified"].as_u64().unwrap_or(0);
        let failed: Vec<(String, String)> = d["failed"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|f| {
                        let src = f["src"].as_str().unwrap_or_default();
                        (if src.is_empty() { "Job".to_string() } else { fmt::tilde(src) }, f["error"].as_str().unwrap_or("failed").to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut summary = format!("{past} {files} file{}", if files == 1 { "" } else { "s" });
        if let Some(j) = &job
            && j.total_bytes > 0
        {
            summary.push_str(&format!(" ({})", fmt::size(j.total_bytes)));
        }
        if skipped > 0 {
            summary.push_str(&format!(", {skipped} skipped"));
        }
        if verified > 0 {
            summary.push_str(&format!(", {verified} verified"));
        }
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let pairs = d["failed"].as_array().map(|a| a.iter().map(|f| (s(f, "src"), s(f, "dst"), s(f, "error"))).collect()).unwrap_or_default();
        let cancelled = d["cancelled"].as_bool().unwrap_or(false);
        Some(Finished { title: past.to_string(), summary, cancelled, failed, op: op.to_string(), verify: d["verify"].clone(), pairs })
    }
}

fn speed(j: &Job) -> Option<f64> {
    let (a, b) = (j.samples.first()?, j.samples.last()?);
    let dt = b.0.duration_since(a.0).as_secs_f64();
    (dt > 0.5).then(|| (b.1.saturating_sub(a.1)) as f64 / dt)
}

/// The jobs panel, as 0.39.0 draws it: cards at the lower right, 400 px wide, 8 px apart. Each
/// has what it does and its buttons (↑↓ while queued, pause, cancel), a bar, the counts and the
/// speed, a graph of the speed, and the file it is on.
/// `music_top`: where the music bar starts, when it shows; the cards stay above it, so its
/// buttons can still be reached.
pub fn draw(app: &mut App, ctx: &egui::Context, music_top: Option<f32>) {
    if app.jobs.jobs.is_empty() {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(250));
    let theme = app.theme.clone();
    let mut actions: Vec<(u64, &str)> = Vec::new();
    let screen = ctx.content_rect();
    let width = (400.0f32).min(screen.width() - 28.0);
    let frame = egui::Frame::new()
        .fill(theme.elev)
        .stroke(egui::Stroke::new(1.0, theme.border))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: egui::Color32::from_black_alpha(89) });
    let lift = music_top.map_or(80.0, |top| (screen.bottom() - top + 8.0).max(80.0));
    egui::Area::new(egui::Id::unique("jobs")).anchor(egui::Align2::RIGHT_BOTTOM, [-14.0, -lift]).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        for j in &app.jobs.jobs {
            frame.show(ui, |ui| {
                ui.set_width(width - 26.0);
                ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                let (ing, _) = word(&j.op);
                let queued = j.state == "queued" || j.state == "scanning";
                let label = match j.state.as_str() {
                    "scanning" => "Counting files…".to_string(),
                    "queued" => "Queued — waiting for the disk".to_string(),
                    "paused" => "Paused".to_string(),
                    "done" => "Finishing".to_string(),
                    "cancelled" => "Cancelling".to_string(),
                    _ => match j.phase.as_str() {
                        "verifying" => format!("Verifying ({})", j.verify_name),
                        "removing" => "Removing the moved originals".to_string(),
                        "downloading" => "Downloading from Proton Drive".to_string(),
                        "uploading" => "Uploading to Proton Drive".to_string(),
                        _ => ing.to_string(),
                    },
                };
                let state = if j.paused && j.state != "paused" {
                    if queued { " · will start paused" } else { " · pausing…" }
                } else {
                    ""
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).font(super::fonts::semibold_at(13.0)).color(theme.text));
                    if !state.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(state).size(12.0).color(theme.muted));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // ▶ ⇄ ⏸ keeps one width, so the buttons beside it stay put.
                        let pw = super::widgets::toggle_glyph_width(ui, "▶", "⏸");
                        let mut b = |ui: &mut egui::Ui, text: &str, tip: &str, what: &'static str| {
                            let w = if what == "pause" { pw } else { 0.0 };
                            let r = ui.add(egui::Button::new(text).small().min_size(vec2(w, 21.0))).on_hover_text(tip);
                            if r.clicked() {
                                actions.push((j.id, what));
                            }
                        };
                        b(ui, "✕", "Cancel", "cancel");
                        b(ui, "☰", "File list", "details");
                        b(ui, if j.paused { "▶" } else { "⏸" }, "Pause / resume", "pause");
                        if queued {
                            b(ui, "↓", "Later in queue", "down");
                            b(ui, "↑", "Earlier in queue", "up");
                        }
                    });
                });
                // The bar: 5 px on the background, 6 px above and 4 below.
                let total = if j.verify { j.total_bytes * 2 } else { j.total_bytes };
                let work = j.done_bytes + j.verified_bytes;
                let frac = if total > 0 {
                    work as f32 / total as f32
                } else if j.total_files > 0 {
                    j.done_files as f32 / j.total_files as f32
                } else {
                    0.0
                };
                ui.add_space(6.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), egui::Sense::hover());
                let fill = if j.state == "paused" { theme.selected } else { theme.accent };
                let bar = |r: egui::Rect, frac: f32| {
                    ui.painter().rect_filled(r, 3.0, theme.bg);
                    ui.painter().rect_filled(egui::Rect::from_min_max(r.min, pos2(r.min.x + r.width() * frac.clamp(0.0, 1.0), r.max.y)), 3.0, fill);
                };
                if j.verify && j.total_bytes > 0 {
                    // Two parts with a gap, copying then verifying, so a finished copy that is
                    // being checked doesn't read as half done.
                    let half = (r.width() - 4.0) / 2.0;
                    let tb = j.total_bytes as f32;
                    bar(egui::Rect::from_min_size(r.min, vec2(half, r.height())), j.done_bytes as f32 / tb);
                    bar(egui::Rect::from_min_size(pos2(r.max.x - half, r.min.y), vec2(half, r.height())), j.verified_bytes as f32 / tb);
                } else {
                    bar(r, frac);
                }
                ui.add_space(4.0);
                // Counts on the left, speed on the right.
                let counts = if j.state == "scanning" {
                    format!("{} files · {} so far", fmt::thousands(j.total_files), fmt::size(j.total_bytes))
                } else {
                    let mut c = format!("{}/{} files · {} of {}", j.done_files, j.total_files, fmt::size(j.done_bytes), fmt::size(j.total_bytes));
                    if j.verify && j.done_bytes > 0 {
                        c.push_str(&format!(" · {} verified", fmt::size(j.verified_bytes)));
                    }
                    if j.failed > 0 {
                        c.push_str(&format!(" · {} failed", j.failed));
                    }
                    c
                };
                let sp = speed(j).filter(|s| *s > 0.0).map(|s| format!("{}/s · {} left", fmt::size(s as u64), eta(total.saturating_sub(work) as f64 / s)));
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), egui::Sense::hover());
                let small = egui::FontId::proportional(11.5);
                ui.painter().text(pos2(row.min.x, row.center().y), egui::Align2::LEFT_CENTER, counts, small.clone(), theme.muted);
                if let Some(sp) = sp {
                    ui.painter().text(pos2(row.max.x, row.center().y), egui::Align2::RIGHT_CENTER, sp, small, theme.muted);
                }
                // The speed graph, 26 px, hidden while queued.
                if !queued {
                    ui.add_space(4.0);
                    let (g, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), egui::Sense::hover());
                    graph(ui.painter(), g, &j.speeds, theme.accent, super::theme::mix(theme.muted, theme.text, 0.35));
                    ui.add_space(2.0);
                }
                // The file it is on, 11 px; a long path loses its start.
                let (cr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 15.0), egui::Sense::hover());
                let g = start_cut(ui, &j.current, egui::FontId::proportional(11.0), theme.muted, cr.width());
                ui.painter().galley(pos2(cr.min.x, cr.center().y - g.size().y / 2.0), g, theme.muted);
                let _ = j.started;
            });
        }
    });
    for (id, what) in actions {
        let jobs = app.handle.state::<crate::jobs::Jobs>();
        match what {
            "cancel" => crate::jobs::cancel_job(id, jobs),
            "details" => {
                if let Some(j) = app.jobs.jobs.iter().find(|j| j.id == id) {
                    let title = format!("{} — file list", if j.op == "move" { "Move" } else { "Copy" });
                    let f = JobFiles { log: j.log.clone(), filter: 0 };
                    app.dialogs.push(super::dialogs::Dialog { title, kind: super::dialogs::Kind::JobFiles(Box::new(f)) });
                }
            }
            "up" | "down" => {
                let order = crate::jobs::move_job(id, if what == "up" { -1 } else { 1 }, jobs);
                app.jobs.jobs.sort_by_key(|j| order.iter().position(|o| *o == j.id).unwrap_or(usize::MAX));
            }
            _ => {
                if let Some(j) = app.jobs.jobs.iter_mut().find(|j| j.id == id) {
                    j.paused = !j.paused;
                    crate::jobs::pause_job(id, j.paused, jobs);
                }
            }
        }
    }
}

/// The speed over time, drawn as the QutritLogic mark draws its wave: a stepped line with
/// rounded joins in a quiet colour, and the highest step in the accent. The samples are averaged
/// into at most 24 steps so the steps read as steps.
fn graph(p: &egui::Painter, r: egui::Rect, values: &[f64], accent: egui::Color32, line: egui::Color32) {
    if values.len() < 2 {
        return;
    }
    let steps = values.len().min(24);
    let avg: Vec<f64> = (0..steps)
        .map(|k| {
            let (a, b) = (k * values.len() / steps, ((k + 1) * values.len() / steps).max(k * values.len() / steps + 1));
            values[a..b].iter().sum::<f64>() / (b - a) as f64
        })
        .collect();
    let max = avg.iter().cloned().fold(0.0, f64::max) * 1.15;
    let max = if max > 0.0 { max } else { 1.0 };
    let w = r.width() / steps as f32;
    let y = |v: f64| (r.max.y - 1.0 - (v / max) as f32 * (r.height() - 2.0)).round() + 0.5;
    let mut pts = Vec::with_capacity(steps * 2);
    for (k, v) in avg.iter().enumerate() {
        let x0 = r.min.x + k as f32 * w;
        pts.push(pos2(x0, y(*v)));
        pts.push(pos2(x0 + w, y(*v)));
    }
    for k in 0..steps {
        let rect = egui::Rect::from_min_max(pos2(pts[2 * k].x, pts[2 * k].y), pos2(pts[2 * k + 1].x, r.max.y));
        p.rect_filled(rect, 0.0, accent.gamma_multiply(0.10));
    }
    p.add(egui::epaint::PathShape::line(pts.clone(), egui::epaint::PathStroke::new(1.5, line)));
    // The peak step, as the mark's top bar.
    if let Some(k) = (0..steps).max_by(|a, b| avg[*a].total_cmp(&avg[*b])) {
        p.line_segment([pts[2 * k], pts[2 * k + 1]], egui::Stroke::new(2.5, accent));
    }
}

/// One line; when too wide, the start gives way to "…".
fn start_cut(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) -> std::sync::Arc<egui::Galley> {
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

/// 1:05 or 1:02:05, as 0.39.0 shows the time left.
fn eta(s: f64) -> String {
    if !s.is_finite() || s < 0.0 {
        return String::new();
    }
    let s = s.round() as u64;
    let (h, m) = (s / 3600, s % 3600 / 60);
    if h > 0 { format!("{h}:{m:02}:{:02}", s % 60) } else { format!("{m}:{:02}", s % 60) }
}

/// A job's file list: filters (All, Failed, Skipped, Verified), the latest 2000 results in a
/// table, how many there are and whether the job still runs.
pub fn draw_files(app: &mut App, ui: &mut egui::Ui, f: &mut JobFiles) -> super::dialogs::Outcome {
    use super::dialogs::Outcome;
    const LIMIT: usize = 2000;
    let theme = app.theme.clone();
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, name) in ["All", "Failed", "Skipped", "Verified"].iter().enumerate() {
            let class = if f.filter == i { super::style::ON } else { super::style::FRAMED };
            if ui.add(egui::Button::new(*name).with_class(class)).clicked() {
                f.filter = i;
            }
        }
    });
    let log = f.log.borrow();
    let keep = |st: &str| match f.filter {
        1 => st == "failed",
        2 => st == "skipped" || st == "complete",
        3 => st == "verified",
        _ => true,
    };
    let rows: Vec<&(String, String, String, u64, String)> = log.rows.iter().filter(|r| keep(&r.0)).collect();
    let shown = &rows[rows.len().saturating_sub(LIMIT)..];
    let font = egui::FontId::proportional(13.0);
    let row_h = 22.0;
    let table_h = (ui.available_height() - 17.0 - 8.0 - 10.0 - 28.0).max(120.0);
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), table_h), egui::Sense::hover());
    ui.painter().rect(outer, 6.0, theme.bg, egui::Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let inner = outer.shrink(1.0);
    let mut t = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    t.set_clip_rect(inner);
    let size_w = 90.0;
    let res_w = 220.0;
    let cols = |r: egui::Rect| (r.min.x, r.min.x + 34.0, r.max.x - res_w - size_w, r.max.x - res_w);
    let head = egui::Rect::from_min_size(inner.min, vec2(inner.width(), row_h));
    t.painter().rect_filled(head, egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, theme.alt);
    let (_, fx, sx, rx) = cols(head);
    for (x, l) in [(fx, "File"), (sx, "Size"), (rx, "Result")] {
        t.painter().text(pos2(x + 8.0, head.center().y), egui::Align2::LEFT_CENTER, l, font.clone(), theme.muted);
    }
    t.spacing_mut().item_spacing.y = 0.0;
    t.advance_cursor_after_rect(head);
    egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show_rows(&mut t, row_h, shown.len(), |ui, range| {
        for i in range {
            let (st, src, dst, size, err) = shown[i];
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), egui::Sense::hover());
            resp.on_hover_text(format!("{src} → {dst}"));
            let (ix, fx, sx, rx) = cols(rect);
            let (icon, label) = match st.as_str() {
                "verified" => ("✓✓", "Verified"),
                "complete" => ("=", "Already complete"),
                "skipped" => ("–", "Skipped"),
                "failed" => ("✕", "Failed"),
                _ => ("✓", "Done"),
            };
            let first = match st.as_str() {
                "failed" => theme.danger,
                "verified" | "done" => theme.palette[2],
                _ => theme.muted,
            };
            let rest = if st == "skipped" || st == "complete" { theme.muted } else { theme.text };
            let p = ui.painter_at(rect);
            p.text(pos2(ix + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, icon, font.clone(), first);
            let g = start_cut(ui, src, font.clone(), rest, sx - fx - 16.0);
            p.galley(pos2(fx + 8.0, rect.center().y - g.size().y / 2.0), g, rest);
            p.text(pos2(sx + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, fmt::size(*size), font.clone(), rest);
            let (text, color) = if err.is_empty() { (label, rest) } else { (err.as_str(), theme.danger) };
            let g = start_cut(ui, text, font.clone(), color, res_w - 16.0);
            p.galley(pos2(rx + 8.0, rect.center().y - g.size().y / 2.0), g, color);
        }
    });
    let total = log.counts[f.filter];
    let live = if log.finished { " · job finished" } else { " · updating live" };
    let count = if total as usize > shown.len() { format!("Showing the latest {} of {}", shown.len(), fmt::thousands(total)) } else { format!("{total} file(s)") };
    drop(log);
    ui.label(RichText::new(format!("{count}{live}")).size(12.0).color(theme.muted));
    ui.add_space(2.0);
    let mut out = Outcome::Keep;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.add(egui::Button::new("Close").with_class(super::style::PRIMARY)).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            out = Outcome::Close;
        }
    });
    out
}
