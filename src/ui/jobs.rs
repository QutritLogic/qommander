// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Copy and move jobs as cards in the bottom-right corner: progress, speed, time left, pause
//! and cancel. The jobs themselves run in the backend (jobs.rs, transfer.rs).

use super::App;
use super::fmt;
use crate::bus::Manager;
use eframe::egui::{self, RichText, pos2, vec2};
use serde_json::Value;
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
    started: Instant,
    /// (when, bytes) samples for the speed.
    samples: Vec<(Instant, u64)>,
    paused: bool,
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
            let b = egui::Button::new(RichText::new("Retry selected").color(theme.on_accent).strong())
                .fill(theme.accent)
                .min_size(egui::vec2(110.0, 26.0));
            if ui.add(b).clicked() {
                let pairs: Vec<Value> =
                    f.rows.iter().filter(|r| r.3 && !r.0.is_empty()).map(|r| serde_json::json!({ "src": r.0, "dst": r.1 })).collect();
                let (op, verify) = (f.op.clone(), f.verify.clone());
                out = Outcome::Then(Box::new(move |app| retry(app, &op, verify, pairs)));
            }
        }
        if ui.add(egui::Button::new("Close").min_size(egui::vec2(80.0, 26.0))).clicked() {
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
            started: Instant::now(),
            samples: Vec::new(),
            paused: false,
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
        let now = Instant::now();
        j.samples.push((now, j.done_bytes + j.verified_bytes));
        j.samples.retain(|(t, _)| now.duration_since(*t).as_secs_f32() < 4.0);
    }

    pub fn done(&mut self, d: &Value) -> Option<Finished> {
        let id = d["id"].as_u64().unwrap_or(0);
        let job = self.jobs.iter().position(|j| j.id == id).map(|i| self.jobs.remove(i));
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

pub fn draw(app: &mut App, ctx: &egui::Context) {
    if app.jobs.jobs.is_empty() {
        return;
    }
    let theme = app.theme.clone();
    let mut actions: Vec<(u64, &str)> = Vec::new();
    egui::Area::new(egui::Id::unique("jobs")).anchor(egui::Align2::RIGHT_BOTTOM, [-14.0, -80.0]).order(egui::Order::Foreground).show(ctx, |ui| {
        for j in &app.jobs.jobs {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.set_width(340.0);
                let (ing, _) = word(&j.op);
                let what = match (j.state.as_str(), j.phase.as_str()) {
                    ("queued", _) => "Waiting for the drive (queued)".to_string(),
                    (_, "verifying") => "Verifying".to_string(),
                    (_, "removing") => "Removing the originals".to_string(),
                    (_, "counting") => "Counting files…".to_string(),
                    _ if j.paused => format!("{ing} — paused"),
                    _ => ing.to_string(),
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(what).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("✕").on_hover_text("Cancel").clicked() {
                            actions.push((j.id, "cancel"));
                        }
                        if ui.small_button(if j.paused { "▶" } else { "⏸" }).on_hover_text(if j.paused { "Continue" } else { "Pause" }).clicked()
                        {
                            actions.push((j.id, "pause"));
                        }
                    });
                });
                let name = fmt::base_name(&j.current).to_string();
                ui.add(egui::Label::new(RichText::new(name).size(11.5).color(theme.muted)).truncate());
                let total = if j.verify { j.total_bytes * 2 } else { j.total_bytes };
                let done = j.done_bytes + j.verified_bytes;
                let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 3.0, theme.alt);
                ui.painter().rect_filled(
                    egui::Rect::from_min_max(r.min, pos2(r.min.x + r.width() * frac.clamp(0.0, 1.0), r.max.y)),
                    3.0,
                    theme.accent,
                );
                let mut line = format!("{} / {} · {} / {} files", fmt::size(j.done_bytes), fmt::size(j.total_bytes), j.done_files, j.total_files);
                if let Some(s) = speed(j).filter(|s| *s > 0.0) {
                    line.push_str(&format!(" · {}/s", fmt::size(s as u64)));
                    let left = total.saturating_sub(done) as f64 / s;
                    line.push_str(&format!(" · {} left", fmt::eta(left)));
                }
                ui.label(RichText::new(line).size(11.5).color(theme.muted));
                let _ = j.started;
            });
            ui.add_space(6.0);
        }
    });
    for (id, what) in actions {
        let jobs = app.handle.state::<crate::jobs::Jobs>();
        match what {
            "cancel" => crate::jobs::cancel_job(id, jobs),
            _ => {
                if let Some(j) = app.jobs.jobs.iter_mut().find(|j| j.id == id) {
                    j.paused = !j.paused;
                    crate::jobs::pause_job(id, j.paused, jobs);
                }
            }
        }
    }
}
