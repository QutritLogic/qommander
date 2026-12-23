// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Copy and move jobs as cards in the bottom-right corner: progress, speed, time left, pause
//! and cancel. The jobs themselves run in the backend (jobs.rs, transfer.rs).

use super::App;
use super::fmt;
use crate::checksum::Sum;
use crate::bus::Manager;
use eframe::egui::{self, RichText, class::HasClasses, pos2, vec2};
use serde_json::Value;
use std::cell::RefCell;
use crate::when_done::{Action, WhenDone};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

pub struct Job {
    pub id: u64,
    pub op: String,
    /// What it works on, for its line in the queue.
    name: String,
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
    /// (seconds spent at it, bytes) samples for the speeds of copying and of reading back to
    /// verify, over the last 5 s of each.
    samples: Vec<(f64, u64)>,
    check_samples: Vec<(f64, u64)>,
    speeds: SpeedHistory,
    last_point: Option<f64>,
    paused: bool,
    /// Every file's result so far, shared with the file list (☰) while it is open.
    log: Rc<RefCell<FileLog>>,
    /// The file on its way, as the job names it (what "Skip file" asks to leave out).
    file: Option<String>,
    /// What it asks about files already there, while it waits for the answer.
    ask: Option<Ask>,
}

/// A job's question, and the choices so far.
struct Ask {
    total: u64,
    rows: Vec<AskRow>,
    /// The rule for all the others.
    all: String,
}

struct AskRow {
    src: String,
    /// (bytes, seconds since 1970) of the file to copy and of the one there.
    new: (u64, i64),
    old: (u64, i64),
    /// Empty: as for all.
    choice: String,
}

/// The choices for one of the files asked about.
const PER_FILE: [(&str, &str); 5] =
    [("", "As for all"), ("overwrite", "Overwrite"), ("skip", "Skip"), ("rename", "Keep both (rename new)"), ("renameold", "Keep both (rename existing)")];

/// One file of a job: still to come (`status` empty), or how it went.
#[derive(Default)]
struct FileRow {
    status: String,
    src: String,
    dst: String,
    size: u64,
    error: String,
    hash: String,
    /// In the list sent before copying.
    planned: bool,
}

/// A job's files: what it is going to do, and how each went.
#[derive(Default)]
pub struct FileLog {
    rows: Vec<FileRow>,
    /// Row by source, in order: a folder's rows are found without looking at all of them.
    index: BTreeMap<String, usize>,
    /// Failed, skipped (or already complete), verified.
    counts: [u64; 3],
    planned: usize,
    /// The folder all listed files are in, left out of the names.
    root: String,
    /// The folders all files come from and all go to, once any is known.
    from: Option<String>,
    to: Option<String>,
    /// The row on its way, how far it is, and its size.
    current: Option<(usize, u64, u64)>,
    finished: bool,
}

/// Widens `folder` until the file at `path` is inside it. ("" is the root, "/".)
fn narrow(folder: &mut Option<String>, path: &str) {
    let Some((parent, _)) = path.rsplit_once('/') else { return };
    let Some(f) = folder else { return *folder = Some(parent.to_string()) };
    while !f.is_empty() && !(parent == f || parent.strip_prefix(f.as_str()).is_some_and(|r| r.starts_with('/'))) {
        f.truncate(f.rfind('/').unwrap_or(0));
    }
}

/// Results kept beyond the list sent in advance: past twice this, every failure and the latest
/// this many.
const FILES_KEPT: usize = 5000;

/// Finished jobs kept in the window.
const HISTORY_KEPT: usize = 20;

fn counted(status: &str) -> Option<usize> {
    match status {
        "failed" => Some(0),
        "skipped" | "complete" => Some(1),
        "verified" => Some(2),
        _ => None,
    }
}

impl FileLog {
    fn add(&mut self, row: FileRow) -> usize {
        let i = self.rows.len();
        narrow(&mut self.from, &row.src);
        narrow(&mut self.to, &row.dst);
        self.index.insert(row.src.clone(), i);
        self.rows.push(row);
        i
    }

    fn plan(&mut self, src: String, size: u64, dst: String) {
        if !self.index.contains_key(&src) {
            let folder = |p: &str| p.rsplit_once('/').map_or(String::new(), |(dir, _)| dir.to_string());
            if self.planned == 0 {
                self.root = folder(&src);
            }
            while !self.root.is_empty() && !src.strip_prefix(&self.root).is_some_and(|r| r.starts_with('/')) {
                self.root = folder(&self.root);
            }
            self.add(FileRow { src, dst, size, planned: true, ..Default::default() });
            self.planned += 1;
        }
    }

    fn set(&mut self, i: usize, status: &str) {
        if let Some(c) = counted(&self.rows[i].status) {
            self.counts[c] -= 1;
        }
        if let Some(c) = counted(status) {
            self.counts[c] += 1;
        }
        self.rows[i].status = status.to_string();
    }

    fn result(&mut self, row: FileRow) {
        let status = row.status.clone();
        if let Some(&i) = self.index.get(&row.src) {
            narrow(&mut self.to, &row.dst);
            let r = &mut self.rows[i];
            (r.dst, r.error, r.hash) = (row.dst, row.error, row.hash);
            if row.size > 0 {
                r.size = row.size;
            }
            self.set(i, &status);
            return;
        }
        // A whole folder, renamed into place or left out: that settles everything listed in it.
        let below = format!("{}/", row.src);
        let inside: Vec<usize> = self
            .index
            .range(below.clone()..)
            .take_while(|(src, _)| src.starts_with(&below))
            .map(|(_, &i)| i)
            .filter(|&i| self.rows[i].status.is_empty())
            .collect();
        if !inside.is_empty() {
            for i in inside {
                self.rows[i].error = row.error.clone();
                self.set(i, &status);
            }
            return;
        }
        let i = self.add(FileRow { status: String::new(), ..row });
        self.set(i, &status);
    }

    fn name<'a>(&self, src: &'a str) -> &'a str {
        match src.strip_prefix(&self.root).and_then(|r| r.strip_prefix('/')) {
            Some(r) if !self.root.is_empty() => r,
            _ => src,
        }
    }

    /// A job over a million files: every failure is kept (to retry them), of the rest the latest.
    fn trim(&mut self) {
        let extra = self.rows.len() - self.planned;
        if extra <= FILES_KEPT * 2 {
            return;
        }
        let from = self.rows.len() - FILES_KEPT;
        let mut i = 0;
        self.rows.retain(|r| {
            i += 1;
            r.planned || i > from || r.status == "failed"
        });
        self.index = self.rows.iter().enumerate().map(|(i, r)| (r.src.clone(), i)).collect();
        self.current = None;
        // The counts stay: they are of every file, not only those still listed.
    }
}

/// A job in the history.
struct Past {
    job: Job,
    /// What it did, in a line.
    what: String,
    /// Running time; of it, the verifying; and the bytes copied and read back.
    secs: f64,
    check_secs: f64,
    copied: u64,
    checked: u64,
    /// How its files were verified, if a checksum file can say so.
    sum: Option<Sum>,
    /// The checksum file saved from it.
    saved: Option<String>,
}

impl Past {
    /// (destination, hash) of every verified file that is on this computer.
    fn verified(rows: &[FileRow]) -> Vec<(&str, &str)> {
        rows.iter().filter(|r| r.status == "verified" && !r.hash.is_empty() && r.dst.starts_with('/')).map(|r| (r.dst.as_str(), r.hash.as_str())).collect()
    }

    /// Bytes a second while copying, if it copied anything that took measurable time.
    fn copy_rate(&self) -> Option<f64> {
        let secs = self.secs - self.check_secs;
        (self.copied > 0 && secs > 0.01).then(|| self.copied as f64 / secs)
    }

    fn took(&self) -> String {
        if self.secs < 1.0 {
            return "Took under a second".to_string();
        }
        let mut line = format!("Took {}", eta(self.secs));
        if let Some(rate) = self.copy_rate() {
            line.push_str(&format!(" · copied at {}/s", fmt::size(rate as u64)));
        }
        if self.checked > 0 {
            let time = if self.check_secs < 1.0 { "under a second".to_string() } else { eta(self.check_secs) };
            line.push_str(&format!(" · verified in {time}"));
        }
        line
    }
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
    let name = name_of(&pv.iter().map(|p| p.source().to_string()).collect::<Vec<_>>(), "items");
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let id =
        crate::jobs::start_transfer(app.handle.clone(), jobs, opv, Vec::new(), String::new(), crate::transfer::Conflict::Overwrite, verify, Some(pv));
    app.jobs.track(id, op, name);
}

#[derive(Default)]
pub struct JobList {
    jobs: Vec<Job>,
    /// Finished jobs, the latest first, each with what it did.
    history: Vec<Past>,
    /// Stop the list following the file being copied (it was scrolled by hand).
    unfollow: bool,
    /// The Transfers window is open.
    pub window: bool,
    /// When the card's ✕ was first clicked with several jobs: a second click cancels them all.
    cancel_asked: Option<Instant>,
    /// The running job whose graph, file and file list the window shows.
    selected: Option<u64>,
    /// The file list's filter: all, failed, skipped, verified.
    filter: usize,
    /// How much of the list's name columns "File" takes, the rest being "Destination".
    split: Option<f32>,
    /// The removable drives the transfers go to, by name, and the folders that was asked about
    /// (with when).
    ejectable: Vec<String>,
    ejectable_for: Option<(BTreeSet<PathBuf>, Instant)>,
}

/// The setting holding where the file list's divider is.
const SPLIT: &str = "transferSplit";

/// What a job works on, in a few words: the one item's name, or how many.
pub fn name_of(paths: &[String], many: &str) -> String {
    match paths {
        [one] => fmt::base_name(one).to_string(),
        _ => format!("{} {many}", paths.len()),
    }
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
    pub fn track(&mut self, id: u64, op: &str, name: String) {
        if self.jobs.iter().any(|j| j.id == id) {
            return;
        }
        self.jobs.push(Job {
            id,
            op: op.into(),
            name,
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
            check_samples: Vec::new(),
            speeds: SpeedHistory::default(),
            last_point: None,
            paused: false,
            log: Rc::default(),
            file: None,
            ask: None,
        });
    }

    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// A line on each job not yet finished.
    pub fn unfinished(&self, jobs: &crate::jobs::Jobs) -> Vec<String> {
        self.jobs
            .iter()
            .map(|j| {
                let (done, of) = progress(j);
                let waits = j.ask.is_some() || jobs.is_waiting(j.id);
                let state = match (done * 100).checked_div(of) {
                    _ if j.ask.is_some() => "waiting for your answer".to_string(),
                    _ if waits => "queued".to_string(),
                    Some(percent) => format!("{percent}% done"),
                    None => "starting".to_string(),
                };
                // "Copying" is for what is under way.
                let what = match j.op.as_str() {
                    _ if !waits => word(&j.op).0,
                    "move" => "Move",
                    "extract" => "Unpack",
                    "pack" => "Pack",
                    _ => "Copy",
                };
                format!("{what} · {} · {state}", j.name)
            })
            .collect()
    }

    pub fn ask(&mut self, q: &Value) {
        let id = q["id"].as_u64().unwrap_or(0);
        let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) else { return };
        let rows = q["clashes"].as_array().into_iter().flatten().map(|c| {
            let n = |k: &str| c[k].as_u64().unwrap_or(0);
            let t = |k: &str| c[k].as_i64().unwrap_or(0);
            AskRow { src: c["src"].as_str().unwrap_or_default().to_string(), new: (n("srcLen"), t("srcTime")), old: (n("dstLen"), t("dstTime")), choice: String::new() }
        });
        j.ask = Some(Ask { total: q["total"].as_u64().unwrap_or(0), rows: rows.collect(), all: "skip".into() });
        // In front of the user, who has to answer before it goes on.
        self.window = true;
        self.selected = Some(id);
    }

    pub fn progress(&mut self, p: &Value) {
        let id = p["id"].as_u64().unwrap_or(0);
        if !self.jobs.iter().any(|j| j.id == id) {
            let op = p["op"].as_str().unwrap_or("copy").to_string();
            self.track(id, &op, String::new());
        }
        let j = self.jobs.iter_mut().find(|j| j.id == id).unwrap();
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let n = |k: &str| p[k].as_u64().unwrap_or(0);
        j.file = p["file"][0].as_str().map(str::to_string);
        j.state = s("state");
        if j.state != "asking" && j.state != "scanning" {
            j.ask = None;
        }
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
        {
            let mut log = j.log.borrow_mut();
            for f in p["planned"].as_array().into_iter().flatten() {
                let txt = |k: usize| f[k].as_str().unwrap_or_default().to_string();
                log.plan(txt(0), f[1].as_u64().unwrap_or(0), txt(2));
            }
            for f in p["files"].as_array().into_iter().flatten() {
                let txt = |k: &str| f[k].as_str().unwrap_or_default().to_string();
                j.failed += (f["status"] == "failed") as u64;
                log.result(FileRow {
                    status: txt("status"),
                    src: txt("src"),
                    dst: txt("dst"),
                    size: f["size"].as_u64().unwrap_or(0),
                    error: txt("error"),
                    hash: txt("hash"),
                    planned: false,
                });
            }
            log.current = p["file"].as_array().and_then(|f| Some((*log.index.get(f[0].as_str()?)?, f[1].as_u64()?, f[2].as_u64()?)));
            log.trim();
        }
        // Copying and reading back to verify each have their own clock and speed. The job's
        // clocks, not ours: reports can arrive in a heap.
        let secs = |k: &str| p[k].as_f64().unwrap_or(0.0);
        let now = secs("ran") - secs("checkSecs");
        if j.state == "running" {
            sample(&mut j.samples, now, n("copied"));
            sample(&mut j.check_samples, secs("checkSecs"), n("checked"));
        } else {
            j.samples.clear();
            j.check_samples.clear();
        }
        if j.state != "running" {
            // Time spent paused or waiting isn't part of the graph.
            j.last_point = None;
        } else if let Some(&(first, _)) = j.samples.first() {
            let last = *j.last_point.get_or_insert(first);
            // One point for every tick gone by, so a stall takes up its share of the graph.
            let ticks = ((now - last) / TICK) as u32;
            if ticks > 0
                && let Some(v) = recent_speed(&j.samples, now)
            {
                for _ in 0..ticks {
                    j.speeds.push(v);
                }
                j.last_point = Some(last + TICK * f64::from(ticks));
            }
        }
    }

    pub fn done(&mut self, d: &Value) -> Option<Finished> {
        let id = d["id"].as_u64().unwrap_or(0);
        let job = self.jobs.iter().position(|j| j.id == id).map(|i| self.jobs.remove(i));
        if let Some(j) = &job {
            let mut log = j.log.borrow_mut();
            log.finished = true;
            log.current = None;
        }
        let cancelled = d["cancelled"].as_bool().unwrap_or(false);
        let op = d["op"].as_str().unwrap_or("copy");
        let (_, past) = word(op);
        let files = d["doneFiles"].as_u64().unwrap_or(0);
        let skipped = d["skipped"].as_u64().unwrap_or(0);
        let complete = d["complete"].as_u64().unwrap_or(0);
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
        if complete > 0 {
            summary.push_str(&format!(", {complete} already there"));
        }
        if verified > 0 {
            summary.push_str(&format!(", {verified} verified"));
        }
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let pairs = d["failed"].as_array().map(|a| a.iter().map(|f| (s(f, "src"), s(f, "dst"), s(f, "error"))).collect()).unwrap_or_default();
        if let Some(j) = job {
            let mut what = summary.clone();
            if !failed.is_empty() {
                what.push_str(&format!(", {} failed", failed.len()));
            }
            if cancelled {
                what.push_str(" · cancelled");
            }
            let sum = match d["verify"].as_str() {
                // The copy's "xxHash3" is the 128-bit one.
                Some("xxh3") => Some(Sum::Xxh128),
                Some("sha256") => Some(Sum::Sha256),
                Some("blake3") => Some(Sum::Blake3),
                _ => None,
            };
            let f = |k: &str| d[k].as_f64().unwrap_or(0.0);
            let n = |k: &str| d[k].as_u64().unwrap_or(0);
            let past = Past { job: j, what, secs: f("secs"), check_secs: f("checkSecs"), copied: n("copied"), checked: n("checked"), sum, saved: None };
            self.history.insert(0, past);
            self.history.truncate(HISTORY_KEPT);
        }
        Some(Finished { title: past.to_string(), summary, cancelled, failed, op: op.to_string(), verify: d["verify"].clone(), pairs })
    }
}

/// Takes a reading, if the clock it goes by has moved, and drops those over 5 s old.
fn sample(samples: &mut Vec<(f64, u64)>, at: f64, bytes: u64) {
    if at <= 0.0 || samples.last().is_some_and(|s| at <= s.0) {
        return;
    }
    samples.push((at, bytes));
    while samples.len() > 2 && at - samples[0].0 > 5.0 {
        samples.remove(0);
    }
}

/// Seconds left, from what is still to copy and to verify and the speed of each; until one of
/// the two has been measured, the other's stands in.
fn time_left(copy: (u64, Option<f64>), check: (u64, Option<f64>)) -> Option<f64> {
    let rate = |r: Option<f64>| r.filter(|r| *r > 0.0);
    let (c, k) = (rate(copy.1).or(rate(check.1))?, rate(check.1).or(rate(copy.1))?);
    Some(copy.0 as f64 / c + check.0 as f64 / k)
}

/// Bytes a job still has to copy, and to read back.
fn left(j: &Job) -> (u64, u64) {
    let check = if j.verify { j.total_bytes.saturating_sub(j.verified_bytes) } else { 0 };
    (j.total_bytes.saturating_sub(j.done_bytes), check)
}

fn speed(samples: &[(f64, u64)]) -> Option<f64> {
    let (a, b) = (samples.first()?, samples.last()?);
    let dt = b.0 - a.0;
    (dt > 0.5).then(|| (b.1.saturating_sub(a.1)) as f64 / dt)
}

/// How often the graph takes a reading, in seconds.
const TICK: f64 = 0.25;

/// The speed over the last second or so, for the graph: quicker to follow than `speed`.
fn recent_speed(samples: &[(f64, u64)], now: f64) -> Option<f64> {
    let from = samples.iter().rev().find(|s| now - s.0 >= 1.0).or_else(|| samples.first())?;
    let to = samples.last()?;
    let dt = to.0 - from.0;
    (dt >= 0.2).then(|| to.1.saturating_sub(from.1) as f64 / dt)
}

/// Points the graph holds at most.
const POINTS: usize = 480;

/// A job's speed from start to now. When full, neighbours are averaged two and two and each point
/// covers twice the time from then on, so what is already drawn keeps its shape.
#[derive(Default)]
struct SpeedHistory {
    points: Vec<f64>,
    /// How often this has been halved: a point is `1 << halved` readings.
    halved: u32,
    /// The readings towards the next point: their sum and number.
    pending: (f64, u32),
}

impl SpeedHistory {
    fn push(&mut self, v: f64) {
        self.pending = (self.pending.0 + v, self.pending.1 + 1);
        if self.pending.1 < 1 << self.halved {
            return;
        }
        self.points.push(self.pending.0 / f64::from(self.pending.1));
        self.pending = (0.0, 0);
        if self.points.len() == POINTS {
            self.points = self.points.chunks(2).map(|p| (p[0] + p[1]) / 2.0).collect();
            self.halved += 1;
        }
    }
}

/// Slopes for a curve through evenly spaced points that never goes above or below them
/// (Fritsch–Carlson): flat at every peak and dip.
fn slopes(v: &[f64]) -> Vec<f64> {
    let d: Vec<f64> = v.windows(2).map(|w| w[1] - w[0]).collect();
    (0..v.len())
        .map(|i| match (i.checked_sub(1).and_then(|k| d.get(k)), d.get(i)) {
            (Some(&a), Some(&b)) if a * b > 0.0 => 2.0 * a * b / (a + b),
            _ => 0.0,
        })
        .collect()
}

/// The curve a fraction `t` of the way from point `i` to the next.
fn curve(v: &[f64], m: &[f64], i: usize, t: f64) -> f64 {
    let (t2, t3) = (t * t, t * t * t);
    v[i] * (2.0 * t3 - 3.0 * t2 + 1.0) + m[i] * (t3 - 2.0 * t2 + t) + v[i + 1] * (3.0 * t2 - 2.0 * t3) + m[i + 1] * (t3 - t2)
}

/// The top of the graph: the next round number above the fastest reading.
fn round_up(v: f64) -> f64 {
    let unit = 1024f64.powi((v.max(1.0).log2() / 10.0) as i32);
    let n = v / unit;
    [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1024.0].into_iter().find(|&s| s >= n).unwrap_or(2048.0) * unit
}

fn frame(theme: &super::theme::Theme) -> egui::Frame {
    egui::Frame::new()
        .fill(theme.elev)
        .stroke(egui::Stroke::new(1.0, theme.border))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: egui::Color32::from_black_alpha(89) })
}

/// Bytes done and to do over all jobs whose size is known.
fn overall(jobs: &[Job]) -> (u64, u64) {
    jobs.iter().filter(|j| j.total_bytes > 0).fold((0, 0), |(d, t), j| (d + progress(j).0, t + progress(j).1))
}

/// The transfers: a small card at the lower right however many there are, and the window it
/// opens with every job, its buttons and the selected job's details.
/// `music_top`: where the music bar starts, when it shows; the card stays above it, so its
/// buttons can still be reached.
pub fn draw(app: &mut App, ctx: &egui::Context, music_top: Option<f32>) {
    if app.jobs.jobs.is_empty() && !app.jobs.window {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(250));
    let mut actions: Vec<(u64, &str)> = Vec::new();
    if app.jobs.window {
        draw_window(app, ctx, &mut actions);
    } else {
        draw_card(app, ctx, music_top, &mut actions);
    }
    apply(app, actions);
}

fn draw_card(app: &mut App, ctx: &egui::Context, music_top: Option<f32>, actions: &mut Vec<(u64, &'static str)>) {
    let theme = app.theme.clone();
    let screen = ctx.content_rect();
    let width = (400.0f32).min(screen.width() - 28.0);
    let lift = music_top.map_or(80.0, |top| (screen.bottom() - top + 8.0).max(80.0));
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let all = &app.jobs.jobs;
    let queued = all.iter().filter(|j| j.ask.is_some() || jobs.is_waiting(j.id)).count();
    let running = all.len() - queued;
    let title = match all.as_slice() {
        [j] => format!("{} · {}", word(&j.op).0, j.name),
        _ => {
            let mut t = format!("{running} transfer{}", if running == 1 { "" } else { "s" });
            if queued > 0 {
                t.push_str(&format!(" · {queued} queued"));
            }
            t
        }
    };
    // Paused when nothing runs for the user's pausing.
    let paused = all.iter().all(|j| j.paused || jobs.is_waiting(j.id));
    let (done, total) = overall(all);
    let verifying = |j: &&Job| j.phase == "verifying";
    let copy_rate: f64 = all.iter().filter_map(|j| speed(&j.samples)).sum();
    let check_rate: f64 = all.iter().filter_map(|j| speed(&j.check_samples)).sum();
    // The speed shown is of what is being done now.
    let rate: f64 = all.iter().filter_map(|j| speed(if verifying(&j) { &j.check_samples } else { &j.samples })).sum();
    let mut line = Vec::new();
    if total > 0 {
        line.push(format!("{}%", (done * 100).checked_div(total).unwrap_or(0)));
    }
    if all.iter().any(|j| j.ask.is_some()) {
        line.push("waiting for your answer".to_string());
    }
    if paused {
        line.push("paused".to_string());
    } else if rate > 0.0 {
        line.push(format!("{}/s", fmt::size(rate as u64)));
        let (copy, check) = all.iter().map(left).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        if let Some(s) = time_left((copy, Some(copy_rate)), (check, Some(check_rate))) {
            line.push(format!("{} left", eta(s)));
        }
    } else if all.iter().any(|j| j.state == "scanning") {
        line.push("counting files…".to_string());
    }
    let failed: u64 = all.iter().map(|j| j.failed).sum();
    if failed > 0 {
        line.push(format!("{failed} failed"));
    }
    if let Some(a) = app.handle.state::<WhenDone>().choice() {
        line.push(format!("then {}", when_done_word(a).to_lowercase()));
    }
    let mut open = false;
    // The question stands for a few seconds.
    let asked = app.jobs.cancel_asked.filter(|t| t.elapsed().as_secs_f32() < 4.0);
    let mut ask = asked;
    egui::Area::new(egui::Id::unique("jobs")).anchor(egui::Align2::RIGHT_BOTTOM, [-14.0, -lift]).order(egui::Order::Foreground).show(ctx, |ui| {
        frame(&theme).show(ui, |ui| {
            ui.set_width(width - 26.0);
            ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = match asked {
                        Some(_) => RichText::new("Cancel all?").color(theme.danger),
                        None => RichText::new("✕"),
                    };
                    let tip = if all.len() > 1 { "Cancel all transfers" } else { "Cancel" };
                    if ui.add(egui::Button::new(text).small().min_size(vec2(0.0, 21.0))).on_hover_text(tip).clicked() {
                        // A double click is not an answer.
                        if all.len() == 1 || asked.is_some_and(|t| t.elapsed().as_secs_f32() > 0.5) {
                            // The last first, so none starts as the one ahead of it goes.
                            actions.extend(all.iter().rev().map(|j| (j.id, "cancel")));
                            ask = None;
                        } else if asked.is_none() {
                            ask = Some(Instant::now());
                        }
                    }
                    let pw = super::widgets::toggle_glyph_width(ui, "▶", "⏸");
                    let glyph = if paused { "▶" } else { "⏸" };
                    let tip = if paused { "Resume all" } else { "Pause all" };
                    if ui.add(egui::Button::new(glyph).small().min_size(vec2(pw, 21.0))).on_hover_text(tip).clicked() {
                        actions.extend(all.iter().filter(|j| j.paused == paused).map(|j| (j.id, "pause")));
                    }
                    open |= ui.add(egui::Button::new("☰").small().min_size(vec2(0.0, 21.0))).on_hover_text("Open Transfers").clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let font = super::fonts::semibold_at(13.0);
                        let fits = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme.text).size().x <= ui.available_width();
                        let text = middle_cut("", &title, "", fits);
                        open |= clickable(ui, RichText::new(text).font(font.clone()).color(theme.text), "Open Transfers");
                    });
                });
            });
            ui.add_space(6.0);
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), egui::Sense::click());
            open |= resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            let fill = if paused { theme.selected } else { theme.accent };
            bar(ui.painter(), r, if total > 0 { done as f32 / total as f32 } else { 0.0 }, fill, &theme);
            ui.add_space(4.0);
            open |= clickable(ui, RichText::new(line.join(" · ")).size(11.5).color(theme.muted), "Open Transfers");
        });
    });
    app.jobs.window |= open;
    app.jobs.cancel_asked = ask;
}

fn clickable(ui: &mut egui::Ui, text: RichText, tip: &str) -> bool {
    let r = ui.add(egui::Label::new(text).truncate().sense(egui::Sense::click()));
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked()
}

const SIDEBAR: f32 = 230.0;

fn draw_window(app: &mut App, ctx: &egui::Context, actions: &mut Vec<(u64, &'static str)>) {
    let theme = app.theme.clone();
    let screen = ctx.content_rect();
    if app.jobs.busy() {
        find_ejectable(app);
    }
    let ejectable = app.jobs.ejectable.clone();
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let (queued, active): (Vec<&Job>, Vec<&Job>) = app.jobs.jobs.iter().partition(|j| j.ask.is_some() || jobs.is_waiting(j.id));
    // The job clicked, else the first running one, else the next in line or the last finished.
    let listed = || app.jobs.jobs.iter().chain(app.jobs.history.iter().map(|p| &p.job));
    let selected = listed()
        .find(|j| Some(j.id) == app.jobs.selected)
        .or_else(|| active.first().or_else(|| queued.first()).copied())
        .or_else(|| app.jobs.history.first().map(|p| &p.job));
    let done = selected.and_then(|s| app.jobs.history.iter().find(|p| p.job.id == s.id));
    let mut save = None;
    let mut reply = None;
    let mut choose = None;
    let mut clear = false;
    let mut open = true;
    let mut filter = app.jobs.filter;
    let mut follow = !app.jobs.unfollow;
    let saved_split = app.settings.rest.get(SPLIT).and_then(Value::as_f64).map_or(0.55, |v| v as f32);
    let mut split = app.jobs.split.unwrap_or(saved_split);
    let mut split_set = false;
    let when = app.handle.state::<WhenDone>().arc();
    let size = vec2(1150.0f32.min(screen.width() - 60.0), 640.0f32.min(screen.height() - 100.0));
    egui::Window::new(RichText::new("Transfers").font(super::fonts::semibold_at(14.0)).color(theme.text))
        .id(egui::Id::unique("transfers-window"))
        .frame(frame(&theme))
        .open(&mut open)
        .collapsible(false)
        .default_size(size)
        .min_size(vec2(640.0, 320.0))
        .default_pos(screen.center() - size / 2.0)
        .show(ctx, |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.allocate_ui_with_layout(vec2(SIDEBAR, height), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_size(vec2(SIDEBAR, height));
                    ui.spacing_mut().item_spacing = vec2(2.0, 4.0);
                    egui::ScrollArea::vertical().id_salt("job-list").auto_shrink([false, false]).show(ui, |ui| {
                        if app.jobs.busy() {
                            when_done_choice(ui, &when, &ejectable, &theme);
                        }
                        let on = |j: &Job| selected.is_some_and(|s| s.id == j.id);
                        for (title, list) in [("Running", &active), ("Queued", &queued)] {
                            if list.is_empty() {
                                continue;
                            }
                            section(ui, &format!("{title} ({})", list.len()), &theme);
                            for &j in list.iter() {
                                let (done, total) = progress(j);
                                let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                                let line = if title == "Queued" {
                                    waiting_line(j, jobs.is_held(j.id))
                                } else if j.paused {
                                    "Paused".to_string()
                                } else {
                                    format!("{:.0}% · {}", frac * 100.0, fmt::size(j.total_bytes))
                                };
                                let verb = match j.op.as_str() {
                                    _ if title == "Running" => word(&j.op).0,
                                    "move" => "Move",
                                    "extract" => "Unpack",
                                    "pack" => "Pack",
                                    _ => "Copy",
                                };
                                if entry(ui, j, verb, &line, Some(frac), on(j), &theme) {
                                    choose = Some(j.id);
                                }
                            }
                        }
                        if !app.jobs.history.is_empty() {
                            ui.horizontal(|ui| {
                                section(ui, "History", &theme);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    clear = ui.add(egui::Button::new("Clear").small()).clicked();
                                });
                            });
                            for Past { job: j, what, .. } in &app.jobs.history {
                                if entry(ui, j, word(&j.op).1, what, None, on(j), &theme) {
                                    choose = Some(j.id);
                                }
                            }
                        }
                    });
                });
                let width = ui.available_width();
                ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_size(vec2(width, height));
                    ui.set_max_width(width);
                    ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                    let Some(j) = selected else {
                        ui.label(RichText::new("No transfers").color(theme.muted));
                        return;
                    };
                    if let Some(ask) = &j.ask {
                        question(ui, j, ask, &theme, &mut reply);
                        return;
                    }
                    if let Some(past) = done {
                        ui.add(egui::Label::new(RichText::new(&j.name).font(super::fonts::semibold_at(13.0)).color(theme.text)).truncate());
                        from_to(ui, j, &theme);
                        ui.add_space(4.0);
                        ui.label(RichText::new(&past.what).size(11.5).color(theme.muted));
                        ui.add_space(2.0);
                        ui.label(RichText::new(past.took()).size(11.5).color(theme.muted));
                        if past.secs >= 1.0 && j.speeds.points.len() >= 2 {
                            ui.add_space(6.0);
                            let (g, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), egui::Sense::hover());
                            graph(ui.painter(), g, &j.speeds, past.copy_rate(), &theme);
                        }
                        if past.sum.is_some() && j.log.borrow().counts[2] > 0 {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if ui.add_enabled(past.saved.is_none(), egui::Button::new("Save checksums").with_class(super::style::FRAMED)).clicked() {
                                    save = Some(j.id);
                                }
                                if let Some(path) = &past.saved {
                                    let w = ui.available_width();
                                    let text = start_cut(ui, path, egui::FontId::proportional(11.5), theme.muted, w);
                                    ui.label(text).on_hover_text(path);
                                }
                            });
                        }
                    } else if queued.iter().any(|q| q.id == j.id) {
                        queued_line(ui, j, false, jobs.can_start_now(j.id), jobs.is_held(j.id), &theme, actions);
                    } else {
                        row(ui, j, false, false, &theme, actions);
                        ui.add_space(4.0);
                        let (g, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), egui::Sense::hover());
                        graph(ui.painter(), g, &j.speeds, None, &theme);
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if j.op == "copy" || j.op == "move" {
                                    let b = egui::Button::new("Skip file").with_class(super::style::FRAMED);
                                    let can = j.state == "running" && !j.paused && j.file.is_some();
                                    if ui.add_enabled(can, b).on_hover_text("Leave this file out and go on with the next").clicked() {
                                        actions.push((j.id, "skip"));
                                    }
                                }
                                let (cr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), egui::Sense::hover());
                                let name = start_cut(ui, &j.current, egui::FontId::proportional(11.0), theme.muted, cr.width());
                                ui.painter().galley(pos2(cr.min.x, cr.center().y - name.size().y / 2.0), name, theme.muted);
                            });
                        });
                    }
                    ui.add_space(8.0);
                    split_set |= file_table(ui, j.id, &j.log, &mut filter, &mut follow, &mut split, &theme);
                });
            });
        });
    app.jobs.window = open;
    app.jobs.selected = choose.or(app.jobs.selected);
    app.jobs.filter = filter;
    app.jobs.unfollow = !follow;
    app.jobs.split = Some(split);
    // Kept once the divider is let go.
    if split_set {
        app.settings.rest.insert(SPLIT.into(), f64::from(split).into());
        app.save_soon();
    }
    if clear {
        app.jobs.history.clear();
    }
    if let Some((id, change)) = reply {
        answer(app, id, change);
    }
    if let Some(id) = save {
        save_checksums(app, id);
    }
}

/// What was clicked in a job's question.
enum Reply {
    /// The rule for all the others, or for the file at this place.
    Choose(Option<usize>, String),
    Continue,
    Cancel,
}

fn question(ui: &mut egui::Ui, j: &Job, ask: &Ask, theme: &super::theme::Theme, reply: &mut Option<(u64, Reply)>) {
    let title = match ask.total {
        1 => "1 file is already there".to_string(),
        n => format!("{} files are already there", fmt::thousands(n)),
    };
    ui.label(RichText::new(format!("{title} · {}", j.name)).font(super::fonts::semibold_at(13.0)).color(theme.text));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new("For all of them").size(12.0).color(theme.muted));
        let mut all = ask.all.clone();
        // Every rule but asking again.
        if super::widgets::select(ui, "ask-all", &mut all, &super::prefs::CONFLICTS[1..], 280.0) {
            *reply = Some((j.id, Reply::Choose(None, all)));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new("Continue").with_class(super::style::ON)).clicked() {
                *reply = Some((j.id, Reply::Continue));
            }
            if ui.add(egui::Button::new("Cancel job").with_class(super::style::FRAMED)).clicked() {
                *reply = Some((j.id, Reply::Cancel));
            }
        });
    });
    ui.add_space(8.0);
    let font = egui::FontId::proportional(12.0);
    let row_h = 46.0;
    let height = (ui.available_height() - 22.0).max(90.0);
    egui::ScrollArea::vertical().id_salt(("ask", j.id)).auto_shrink([false, false]).max_height(height).show_rows(ui, row_h, ask.rows.len(), |ui, range| {
        for i in range {
            let f = &ask.rows[i];
            ui.push_id(i, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), egui::Sense::hover());
                let choice_w = 220.0;
                let text_w = (r.width() - choice_w - 16.0).max(100.0);
                let p = ui.painter_at(r);
                let name = start_cut(ui, j.log.borrow().name(&f.src), egui::FontId::proportional(12.5), theme.text, text_w);
                let tip = f.src.clone();
                p.galley(pos2(r.min.x, r.min.y + 5.0), name, theme.text);
                let file = |(len, at): (u64, i64)| format!("{}, {}", fmt::size(len), fmt::date(at));
                // Which is newer is what one usually wants to know.
                let newer = match f.new.1 - f.old.1 {
                    d if d > 2 => " (newer)",
                    d if d < -2 => " (older)",
                    _ => "",
                };
                let line = format!("New: {}{newer}   ·   There: {}", file(f.new), file(f.old));
                p.text(pos2(r.min.x, r.min.y + 25.0), egui::Align2::LEFT_TOP, line, font.clone(), theme.muted);
                ui.interact(egui::Rect::from_min_size(r.min, vec2(text_w, row_h)), ui.unique_id().with("tip"), egui::Sense::hover()).on_hover_text(tip);
                let at = egui::Rect::from_min_size(pos2(r.max.x - choice_w - 4.0, r.min.y + 6.0), vec2(choice_w, 33.0));
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(at));
                let mut choice = f.choice.clone();
                if super::widgets::select(&mut ui, "ask-one", &mut choice, &PER_FILE, choice_w) {
                    *reply = Some((j.id, Reply::Choose(Some(i), choice)));
                }
            });
        }
    });
    if ask.total > ask.rows.len() as u64 {
        ui.label(RichText::new(format!("{} more are not listed; they follow the choice for all", fmt::thousands(ask.total - ask.rows.len() as u64))).size(11.5).color(theme.muted));
    }
}

fn answer(app: &mut App, id: u64, reply: Reply) {
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let Some(j) = app.jobs.jobs.iter_mut().find(|j| j.id == id) else { return };
    let Some(ask) = &mut j.ask else { return };
    let rule = |c: &str| serde_json::from_value::<crate::transfer::Conflict>(c.into()).ok();
    match reply {
        Reply::Choose(None, c) => ask.all = c,
        Reply::Choose(Some(i), c) => ask.rows[i].choice = c,
        Reply::Cancel => crate::jobs::cancel_job(id, jobs),
        Reply::Continue => {
            let Some(all) = rule(&ask.all) else { return };
            let each = ask.rows.iter().enumerate().filter_map(|(i, r)| Some((i, rule(&r.choice)?))).collect();
            jobs.answer(id, crate::jobs::Answer { all, each });
            j.ask = None;
        }
    }
}

fn save_checksums(app: &mut App, id: u64) {
    let Some(past) = app.jobs.history.iter_mut().find(|p| p.job.id == id) else { return };
    let Some(sum) = past.sum else { return };
    let log = past.job.log.borrow();
    let files = Past::verified(&log.rows);
    let result = crate::checksum::save_copied(sum, &files);
    drop(log);
    match result {
        Ok((path, n)) => {
            past.saved = Some(path.to_string_lossy().into_owned());
            app.toast(format!("Saved {} checksum{} to {}", fmt::thousands(n as u64), if n == 1 { "" } else { "s" }, path.file_name().unwrap_or_default().to_string_lossy()));
            app.refresh_all();
        }
        Err(e) => app.toast(format!("Couldn't save the checksums: {e}")),
    }
}

const WHEN_DONE: [(Option<Action>, &str); 4] =
    [(None, "Nothing"), (Some(Action::Eject), "Eject drive"), (Some(Action::Suspend), "Suspend"), (Some(Action::ShutDown), "Shut down")];

/// Looks up, aside, which removable drives the transfers go to; again when that may have changed.
fn find_ejectable(app: &mut App) {
    let mut folders = app.handle.state::<WhenDone>().targets();
    folders.extend(app.handle.state::<crate::jobs::Jobs>().destinations());
    // A drive can also come or go.
    if app.jobs.ejectable_for.as_ref().is_some_and(|(f, at)| *f == folders && at.elapsed().as_secs() < 5) {
        return;
    }
    app.jobs.ejectable_for = Some((folders.clone(), Instant::now()));
    app.spawn(move || crate::when_done::ejectable(&folders), |app, names| app.jobs.ejectable = names);
}

fn when_done_word(a: Action) -> &'static str {
    WHEN_DONE.iter().find(|(x, _)| *x == Some(a)).map_or("", |(_, w)| w)
}

/// What to do once every transfer has finished: for those under way now.
fn when_done_choice(ui: &mut egui::Ui, when: &WhenDone, ejectable: &[String], theme: &super::theme::Theme) {
    let now = when.choice();
    let mut choice = now;
    // Ejecting is offered only when there is a drive to take away, and says which.
    let eject = match ejectable {
        [] => "Eject drive".to_string(),
        [name] => format!("Eject {name}"),
        _ => format!("Eject {} drives", ejectable.len()),
    };
    let text = |a: Option<Action>| match a {
        Some(Action::Eject) => eject.clone(),
        _ => a.map_or("Nothing", when_done_word).to_string(),
    };
    // A row as tall as the box from the start, so that the label is centred on it.
    let row = vec2(ui.available_width(), 28.0);
    ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_height(row.y);
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new("When done").size(11.5).color(theme.muted));
        egui::ComboBox::from_id_salt("when-done").width(ui.available_width()).truncate().selected_text(text(now)).show_ui(ui, |ui| {
            for (value, _) in WHEN_DONE {
                if value != Some(Action::Eject) || !ejectable.is_empty() {
                    ui.selectable_value(&mut choice, value, text(value));
                }
            }
        });
    });
    if choice != now {
        when.choose(choice);
    }
    ui.add_space(4.0);
}

fn section(ui: &mut egui::Ui, text: &str, theme: &super::theme::Theme) {
    ui.label(RichText::new(text).font(super::fonts::semibold_at(12.0)).color(theme.muted));
}

/// What a queued job's entry says below its name.
fn waiting_line(j: &Job, held: bool) -> String {
    if j.ask.is_some() {
        "Waiting for your answer".to_string()
    } else if held {
        let (done, of) = progress(j);
        format!("On hold at {}%", (done * 100).checked_div(of).unwrap_or(0))
    } else if j.state == "scanning" {
        "Counting files…".to_string()
    } else {
        let files = if j.total_files == 1 { "file" } else { "files" };
        format!("{} {files} · {}", fmt::thousands(j.total_files), fmt::size(j.total_bytes))
    }
}

/// A job in the sidebar: its name, a line about it and, while unfinished, how far it is.
fn entry(ui: &mut egui::Ui, j: &Job, verb: &str, line: &str, frac: Option<f32>, selected: bool, theme: &super::theme::Theme) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if frac.is_some() { 44.0 } else { 38.0 }), egui::Sense::click());
    if selected || resp.hovered() {
        ui.painter().rect_filled(r, 5.0, theme.alt);
    }
    if selected {
        ui.painter().rect_stroke(r, 5.0, egui::Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
    }
    let inner = r.shrink2(vec2(6.0, 3.0));
    let p = ui.painter_at(inner);
    let font = super::fonts::semibold_at(12.0);
    let fits = |t: &str| p.layout_no_wrap(t.to_string(), font.clone(), theme.text).size().x <= inner.width();
    let name = middle_cut(&format!("{verb} · "), &j.name, "", fits);
    p.text(inner.left_top(), egui::Align2::LEFT_TOP, name, font.clone(), theme.text);
    p.text(pos2(inner.min.x, inner.min.y + 17.0), egui::Align2::LEFT_TOP, line, egui::FontId::proportional(11.0), theme.muted);
    if let Some(f) = frac {
        bar(&p, egui::Rect::from_min_size(pos2(inner.min.x, inner.max.y - 4.0), vec2(inner.width(), 3.0)), f, theme.accent, theme);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn apply(app: &mut App, actions: Vec<(u64, &str)>) {
    let mut refused = None;
    for (id, what) in actions {
        let jobs = app.handle.state::<crate::jobs::Jobs>();
        match what {
            "cancel" => crate::jobs::cancel_job(id, jobs),
            "skip" => {
                if let Some(file) = app.jobs.jobs.iter().find(|j| j.id == id).and_then(|j| j.file.clone()) {
                    crate::jobs::skip_file(id, file, jobs);
                }
            }
            "up" | "down" => match crate::jobs::move_job(id, if what == "up" { -1 } else { 1 }, jobs) {
                Ok(order) => app.jobs.jobs.sort_by_key(|j| order.iter().position(|o| *o == j.id).unwrap_or(usize::MAX)),
                Err(why) => refused = Some(why),
            },
            "now" => {
                if !jobs.start_now(id) {
                    refused = Some("It works on the same files as a running job, so it stays in the queue");
                }
            }
            _ => {
                if let Some(j) = app.jobs.jobs.iter_mut().find(|j| j.id == id) {
                    j.paused = !j.paused;
                    crate::jobs::pause_job(id, j.paused, jobs);
                }
            }
        }
    }
    if let Some(why) = refused {
        app.toast(why);
    }
}

/// `before` + `name` + `after`, with the middle of the name giving way until it fits: the start
/// and the end of a name (number, extension) are what tell it from others.
fn middle_cut(before: &str, name: &str, after: &str, fits: impl Fn(&str) -> bool) -> String {
    let chars: Vec<char> = name.chars().collect();
    let cut = |keep: usize| {
        let head: String = chars[..keep.div_ceil(2)].iter().collect();
        let tail: String = chars[chars.len() - keep / 2..].iter().collect();
        format!("{before}{head}…{tail}{after}")
    };
    let whole = format!("{before}{name}{after}");
    if fits(&whole) {
        return whole;
    }
    let (mut lo, mut hi) = (0, chars.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&cut(mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo)
}

/// One queued job: what it is, and its buttons.
fn queued_line(
    ui: &mut egui::Ui,
    j: &Job,
    selected: bool,
    can_start: bool,
    held: bool,
    theme: &super::theme::Theme,
    actions: &mut Vec<(u64, &'static str)>,
) -> bool {
    let mut clicked = false;
    let what = match j.op.as_str() {
        "move" => "Move",
        "extract" => "Unpack",
        "pack" => "Pack",
        _ => "Copy",
    };
    let mut after = String::new();
    if held {
        let (done, of) = progress(j);
        after.push_str(&format!(" · on hold at {}%", (done * 100).checked_div(of).unwrap_or(0)));
    } else if j.state == "scanning" {
        after.push_str(" · counting…");
    } else if j.total_bytes > 0 {
        after.push_str(&format!(" · {}", fmt::size(j.total_bytes)));
    }
    if j.paused {
        after.push_str(" · paused");
    }
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 21.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let pw = super::widgets::toggle_glyph_width(ui, "▶", "⏸");
        let mut b = |ui: &mut egui::Ui, text: &str, tip: &str, what: &'static str| {
            let w = if what == "pause" { pw } else { 0.0 };
            if ui.add(egui::Button::new(text).small().min_size(vec2(w, 21.0))).on_hover_text(tip).clicked() {
                actions.push((j.id, what));
            }
        };
        b(ui, "✕", "Cancel", "cancel");
        b(ui, if j.paused { "▶" } else { "⏸" }, "Pause / resume", "pause");
        b(ui, "↓", "Later in queue", "down");
        b(ui, "↑", "Earlier in queue; from the top, takes over from the running job", "up");
        if can_start {
            b(ui, "Start now", "Run beside the other jobs instead of waiting", "now");
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let font = egui::FontId::proportional(12.0);
            let whole = format!("{what} · {}{after}", j.name);
            let fits = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme.text).size().x <= ui.available_width();
            let text = middle_cut(&format!("{what} · "), &j.name, &after, fits);
            let color = if selected { theme.accent } else { theme.text };
            clicked = clickable(ui, RichText::new(&text).font(font.clone()).color(color), &whole);
        });
    });
    from_to(ui, j, theme);
    clicked
}

/// Where the job takes from and where to: "folder → folder", each end cut in the middle if both
/// don't fit.
fn from_to(ui: &mut egui::Ui, j: &Job, theme: &super::theme::Theme) {
    let log = j.log.borrow();
    let (Some(from), Some(to)) = (&log.from, &log.to) else { return };
    let show = |p: &str| fmt::tilde(if p.is_empty() { "/" } else { p });
    let (from, to) = (show(from), show(to));
    let font = egui::FontId::proportional(11.5);
    let width = ui.available_width();
    let wide = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme.muted).size().x;
    let whole = format!("{from}  →  {to}");
    let text = if wide(&whole) <= width {
        whole.clone()
    } else {
        // A short end leaves the other the room it doesn't use.
        let room = width - wide("  →  ");
        let half = room / 2.0;
        let first = middle_cut("", &from, "", |t| wide(t) <= half.max(room - wide(&to)));
        let second = middle_cut("", &to, "", |t| wide(t) <= room - wide(&first));
        format!("{first}  →  {second}")
    };
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(text).font(font.clone()).color(theme.muted)).truncate()).on_hover_text(whole);
}

/// Bytes done and to do; a verified file is read twice.
fn progress(j: &Job) -> (u64, u64) {
    if j.total_bytes == 0 {
        return (j.done_files, j.total_files);
    }
    match j.verify {
        true => (j.done_bytes + j.verified_bytes, j.total_bytes * 2),
        false => (j.done_bytes, j.total_bytes),
    }
}

fn bar(p: &egui::Painter, r: egui::Rect, frac: f32, fill: egui::Color32, theme: &super::theme::Theme) {
    p.rect_filled(r, 3.0, theme.bg);
    p.rect_filled(egui::Rect::from_min_max(r.min, pos2(r.min.x + r.width() * frac.clamp(0.0, 1.0), r.max.y)), 3.0, fill);
}

/// A line between the parts of the window.
fn rule(ui: &mut egui::Ui, theme: &super::theme::Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 13.0), egui::Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, egui::Stroke::new(1.0, theme.border));
}

/// A running job in the window: what it is, its buttons, a bar, the counts and the speed.
/// True when its name was clicked.
fn row(ui: &mut egui::Ui, j: &Job, selected: bool, can_start: bool, theme: &super::theme::Theme, actions: &mut Vec<(u64, &'static str)>) -> bool {
    let mut clicked = false;
    let (ing, _) = word(&j.op);
    let queued = j.state == "queued" || j.state == "scanning";
    let label = match j.state.as_str() {
        "scanning" => "Counting files…".to_string(),
        "queued" => "Queued".to_string(),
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
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // ▶ ⇄ ⏸ keeps one width, so the buttons beside it stay put.
            let pw = super::widgets::toggle_glyph_width(ui, "▶", "⏸");
            let mut b = |ui: &mut egui::Ui, text: &str, tip: &str, what: &'static str| {
                let w = if what == "pause" { pw } else { 0.0 };
                if ui.add(egui::Button::new(text).small().min_size(vec2(w, 21.0))).on_hover_text(tip).clicked() {
                    actions.push((j.id, what));
                }
            };
            b(ui, "✕", "Cancel", "cancel");
            b(ui, if j.paused { "▶" } else { "⏸" }, "Pause / resume", "pause");
            if queued {
                b(ui, "↓", "Later in queue", "down");
                b(ui, "↑", "Earlier in queue", "up");
                if can_start {
                    b(ui, "Start now", "Run beside the other jobs instead of waiting", "now");
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let font = super::fonts::semibold_at(13.0);
                let what = format!("{label}{state}");
                let fits = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme.text).size().x <= ui.available_width();
                let text = middle_cut(&format!("{what} · "), &j.name, "", fits);
                let color = if selected { theme.accent } else { theme.text };
                clicked = clickable(ui, RichText::new(text).font(font.clone()).color(color), &j.name);
            });
        });
    });
    from_to(ui, j, theme);
    // The bar: 5 px high.
    let (done, total) = progress(j);
    ui.add_space(6.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), egui::Sense::hover());
    let fill = if j.state == "paused" { theme.selected } else { theme.accent };
    if j.verify && j.total_bytes > 0 {
        // Two parts with a gap, copying then verifying, so a finished copy that is
        // being checked doesn't read as half done.
        let half = (r.width() - 4.0) / 2.0;
        let tb = j.total_bytes as f32;
        bar(ui.painter(), egui::Rect::from_min_size(r.min, vec2(half, r.height())), j.done_bytes as f32 / tb, fill, theme);
        bar(ui.painter(), egui::Rect::from_min_size(pos2(r.max.x - half, r.min.y), vec2(half, r.height())), j.verified_bytes as f32 / tb, fill, theme);
    } else {
        bar(ui.painter(), r, if total > 0 { done as f32 / total as f32 } else { 0.0 }, fill, theme);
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
    let (copy, check) = left(j);
    let time = time_left((copy, speed(&j.samples)), (check, speed(&j.check_samples)));
    let now = speed(if j.phase == "verifying" { &j.check_samples } else { &j.samples });
    let sp = now.filter(|s| *s > 0.0).zip(time).map(|(s, t)| format!("{}/s · {} left", fmt::size(s as u64), eta(t)));
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), egui::Sense::hover());
    let small = egui::FontId::proportional(11.5);
    ui.painter().text(pos2(line.min.x, line.center().y), egui::Align2::LEFT_CENTER, counts, small.clone(), theme.muted);
    if let Some(sp) = sp {
        ui.painter().text(pos2(line.max.x, line.center().y), egui::Align2::RIGHT_CENTER, sp, small, theme.muted);
    }
    clicked
}

/// The speed over time, drawn as the QutritLogic mark draws its wave: a stepped line with
/// rounded joins in a quiet colour, and the highest step in the accent. The samples are averaged
/// into at most 24 steps so the steps read as steps.
fn graph(p: &egui::Painter, r: egui::Rect, speeds: &SpeedHistory, average: Option<f64>, theme: &super::theme::Theme) {
    let v = &speeds.points;
    p.rect_filled(r, 4.0, theme.bg);
    if v.len() < 2 {
        return;
    }
    let top = round_up(v.iter().cloned().fold(0.0, f64::max) * 1.05);
    let y = |x: f64| r.max.y - 1.0 - (x / top) as f32 * (r.height() - 2.0);
    // A running job's first ten seconds fill from the left; after that, and once it has finished
    // (an average is given), the whole job spans the width.
    let span = if average.is_some() { v.len() } else { v.len().max(40) };
    let step = r.width() / (span - 1) as f32;
    let m = slopes(v);
    let parts = (step / 3.0).ceil().max(1.0) as usize;
    let mut line = vec![pos2(r.min.x, y(v[0]))];
    for i in 0..v.len() - 1 {
        for k in 1..=parts {
            let t = k as f64 / parts as f64;
            line.push(pos2(r.min.x + (i as f32 + t as f32) * step, y(curve(v, &m, i, t))));
        }
    }
    let fill = theme.accent.gamma_multiply(0.35);
    let mut mesh = egui::Mesh::default();
    for (i, at) in line.iter().enumerate() {
        mesh.colored_vertex(*at, fill);
        mesh.colored_vertex(pos2(at.x, r.max.y), fill);
        if i > 0 {
            let n = 2 * i as u32;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n + 1, n);
        }
    }
    p.add(mesh);
    p.add(egui::epaint::PathShape::line(line, egui::epaint::PathStroke::new(1.5, theme.accent)));
    // A finished job gives its own: all it copied over all the time it copied.
    let average = average.unwrap_or_else(|| v.iter().sum::<f64>() / v.len() as f64);
    let at = y(average).round() + 0.5;
    p.line_segment([pos2(r.min.x, at), pos2(r.max.x, at)], egui::Stroke::new(1.0, theme.muted));
    let font = egui::FontId::proportional(10.5);
    let rate = |x: f64| format!("{}/s", fmt::size(x as u64));
    p.text(pos2(r.max.x - 5.0, r.min.y + 3.0), egui::Align2::RIGHT_TOP, rate(top), font.clone(), theme.muted);
    // Under the line, or above it when it runs low.
    let (to, anchor) = if at + 15.0 < r.max.y { (at + 2.0, egui::Align2::LEFT_TOP) } else { (at - 2.0, egui::Align2::LEFT_BOTTOM) };
    // On a patch of its own: the curve may run through it.
    let text = p.layout_no_wrap(format!("average {}", rate(average)), font, theme.text);
    let at = anchor.anchor_size(pos2(r.min.x + 5.0, to), text.size());
    p.rect_filled(at.expand2(vec2(3.0, 0.0)), 3.0, theme.bg.gamma_multiply(0.85));
    p.galley(at.min, text, theme.text);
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
/// Every file of a job: waiting, on its way, or how it went.
/// True when the divider between the name columns has just been moved.
fn file_table(ui: &mut egui::Ui, id: u64, log: &RefCell<FileLog>, filter: &mut usize, follow: &mut bool, split: &mut f32, theme: &super::theme::Theme) -> bool {
    let log = log.borrow();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, name) in ["All", "Failed", "Skipped", "Verified"].iter().enumerate() {
            let class = if *filter == i { super::style::ON } else { super::style::FRAMED };
            let text = match i {
                0 => name.to_string(),
                _ if log.counts[i - 1] == 0 => name.to_string(),
                _ => format!("{name} {}", log.counts[i - 1]),
            };
            if ui.add(egui::Button::new(text).with_class(class)).clicked() {
                *filter = i;
            }
        }
        if !log.finished {
            ui.add_space(8.0);
            ui.checkbox(follow, "Follow");
        }
    });
    ui.add_space(6.0);
    // None: every row, without making a list of them.
    let shown: Option<Vec<usize>> = (*filter > 0).then(|| (0..log.rows.len()).filter(|&i| counted(&log.rows[i].status) == Some(*filter - 1)).collect());
    let count = shown.as_ref().map_or(log.rows.len(), Vec::len);
    let font = egui::FontId::proportional(12.5);
    let row_h = 22.0;
    let table_h = (ui.available_height() - 22.0).max(90.0);
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), table_h), egui::Sense::hover());
    ui.painter().rect(outer, 6.0, theme.bg, egui::Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let inner = outer.shrink(1.0);
    let mut t = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    t.set_clip_rect(inner);
    let (size_w, res_w) = (80.0, 170.0);
    // The two name columns share what the others leave, neither narrower than 80.
    let names_w = (inner.width() - 30.0 - size_w - res_w).max(160.0);
    let cut = |share: f32| (share * names_w).clamp(80.0, names_w - 80.0);
    let mut file_w = cut(*split);
    let head = egui::Rect::from_min_size(inner.min, vec2(inner.width(), row_h));
    t.painter().rect_filled(head, egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, theme.alt);
    let handle = egui::Rect::from_center_size(pos2(head.min.x + 30.0 + file_w, head.center().y), vec2(10.0, row_h));
    let grip = t.interact(handle, egui::Id::unique("file-list-split"), egui::Sense::drag());
    if let Some(at) = grip.interact_pointer_pos().filter(|_| grip.dragged()) {
        *split = cut((at.x - head.min.x - 30.0) / names_w) / names_w;
        file_w = cut(*split);
    }
    let hot = grip.hovered() || grip.dragged();
    if hot {
        t.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let cols = |r: egui::Rect| (r.min.x, r.min.x + 30.0, r.min.x + 30.0 + file_w, r.max.x - res_w - size_w, r.max.x - res_w);
    let (_, fx, dx, sx, rx) = cols(head);
    for (x, l) in [(fx, "File"), (dx, "Destination"), (sx, "Size"), (rx, "Result")] {
        t.painter().text(pos2(x + 8.0, head.center().y), egui::Align2::LEFT_CENTER, l, font.clone(), theme.muted);
    }
    t.painter().vline(dx, head.shrink(4.0).y_range(), egui::Stroke::new(if hot { 2.0 } else { 1.0 }, if hot { theme.accent } else { theme.muted }));
    t.spacing_mut().item_spacing.y = 0.0;
    t.advance_cursor_after_rect(head);
    let mut area = egui::ScrollArea::vertical().id_salt(("job-files", id)).auto_shrink([false, false]);
    if *follow
        && shown.is_none()
        && let Some((at, ..)) = log.current
    {
        // The file on its way a third of the way down.
        area = area.vertical_scroll_offset((at as f32 * row_h - (table_h - row_h) / 3.0).max(0.0));
    }
    area.show_rows(&mut t, row_h, count, |ui, range| {
        for n in range {
            let i = shown.as_ref().map_or(n, |s| s[n]);
            let f = &log.rows[i];
            let live = log.current.filter(|c| c.0 == i);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), egui::Sense::hover());
            if resp.hovered() {
                let tip = if f.dst.is_empty() { f.src.clone() } else { format!("{} → {}", f.src, f.dst) };
                resp.on_hover_text(if f.hash.is_empty() { tip } else { format!("{tip}\n{}", f.hash) });
            }
            let (ix, fx, dx, sx, rx) = cols(rect);
            let p = ui.painter_at(rect);
            let waiting = f.status.is_empty() && live.is_none();
            let text = if waiting || f.status == "skipped" || f.status == "complete" { theme.muted } else { theme.text };
            let mark = pos2(ix + 16.0, rect.center().y);
            let label = match (f.status.as_str(), live) {
                (_, Some((_, got, of))) => {
                    let frac = (got as f32 / of.max(1) as f32).min(1.0);
                    ring(&p, mark, frac, theme);
                    format!("{:.0}%", frac * 100.0)
                }
                ("", None) => {
                    p.rect_filled(egui::Rect::from_center_size(mark, vec2(5.0, 5.0)), 1.0, theme.border);
                    String::new()
                }
                (status, None) => {
                    let (icon, color, label) = match status {
                        "verified" => ("✓✓", theme.palette[2], "Verified"),
                        "complete" => ("=", theme.muted, "Already complete"),
                        "skipped" => ("–", theme.muted, "Skipped"),
                        "failed" => ("✕", theme.danger, "Failed"),
                        _ => ("✓", theme.palette[2], "Done"),
                    };
                    p.text(mark, egui::Align2::CENTER_CENTER, icon, font.clone(), color);
                    match f.hash.get(..8) {
                        Some(h) => format!("{label} {h}…"),
                        None => label.to_string(),
                    }
                }
            };
            let g = start_cut(ui, log.name(&f.src), font.clone(), text, dx - fx - 16.0);
            p.galley(pos2(fx + 8.0, rect.center().y - g.size().y / 2.0), g, text);
            let to = going_to(&f.src, &f.dst);
            let fits = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), text).size().x <= sx - dx - 16.0;
            let to = middle_cut("", &to, "", fits);
            p.text(pos2(dx + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, to, font.clone(), text);
            p.text(pos2(sx + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, fmt::size(f.size), font.clone(), text);
            let (label, color) = match f.status.as_str() {
                _ if f.error.is_empty() => (label.as_str(), text),
                "failed" => (f.error.as_str(), theme.danger),
                _ => (f.error.as_str(), text),
            };
            let g = start_cut(ui, label, font.clone(), color, res_w - 16.0);
            p.galley(pos2(rx + 8.0, rect.center().y - g.size().y / 2.0), g, color);
        }
    });
    // Scrolling by hand stops the following.
    if ui.rect_contains_pointer(inner) && ui.input(|i| i.smooth_scroll_delta().y != 0.0) {
        *follow = false;
    }
    let more = (log.planned > 0).then_some(log.planned >= crate::transfer::PLAN_CAP);
    let note = match more {
        Some(true) => format!("{} rows · files past the first {} are listed as they finish", fmt::thousands(count as u64), fmt::thousands(crate::transfer::PLAN_CAP as u64)),
        _ => format!("{} rows", fmt::thousands(count as u64)),
    };
    ui.add_space(4.0);
    ui.label(RichText::new(note).size(11.5).color(theme.muted));
    grip.drag_stopped()
}

/// What the "Destination" column says: the folder the file goes to, and its name there only if
/// that is another one.
fn going_to(src: &str, dst: &str) -> String {
    let name = |p: &str| p.rsplit_once('/').map_or(p, |(_, n)| n).to_string();
    match dst.rsplit_once('/') {
        Some((folder, new)) if new == name(src) => fmt::tilde(if folder.is_empty() { "/" } else { folder }),
        _ => fmt::tilde(dst),
    }
}

/// A circle that fills clockwise from the top.
fn ring(p: &egui::Painter, c: egui::Pos2, frac: f32, theme: &super::theme::Theme) {
    p.circle_stroke(c, 6.0, egui::Stroke::new(2.0, theme.border));
    let steps = (frac * 32.0).ceil().max(1.0) as usize;
    let arc: Vec<egui::Pos2> = (0..=steps)
        .map(|k| {
            let a = k as f32 / steps as f32 * frac * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            c + vec2(a.cos(), a.sin()) * 6.0
        })
        .collect();
    p.add(egui::epaint::PathShape::line(arc, egui::epaint::PathStroke::new(2.0, theme.accent)));
}

#[cfg(test)]
mod tests {
    use super::{FileLog, FileRow, POINTS, SpeedHistory, curve, round_up, slopes};

    #[test]
    fn the_graph_keeps_its_shape_when_full_and_never_overshoots() {
        let mut h = SpeedHistory::default();
        for i in 0..POINTS * 3 {
            h.push(if i < POINTS { 10.0 } else { 30.0 });
        }
        assert!(h.points.len() < POINTS && h.halved == 2);
        assert_eq!((h.points[0], *h.points.last().unwrap()), (10.0, 30.0));
        let v = [0.0, 10.0, 10.0, 2.0, 3.0, 40.0];
        let m = slopes(&v);
        for i in 0..v.len() - 1 {
            for k in 0..=20 {
                let y = curve(&v, &m, i, f64::from(k) / 20.0);
                assert!(y >= v[i].min(v[i + 1]) - 1e-9 && y <= v[i].max(v[i + 1]) + 1e-9);
            }
        }
        assert_eq!((round_up(95.0 * 1048576.0), round_up(700.0 * 1048576.0)), (100.0 * 1048576.0, 1024.0 * 1048576.0));
    }

    fn result(src: &str, status: &str) -> FileRow {
        FileRow { src: src.into(), status: status.into(), ..Default::default() }
    }

    #[test]
    fn the_destination_is_the_folder_unless_the_name_changes() {
        assert_eq!(super::going_to("/s/a/x.txt", "/mnt/b/a/x.txt"), "/mnt/b/a");
        assert_eq!(super::going_to("/s/x.txt", "/x.txt"), "/");
        assert_eq!(super::going_to("/s/x.txt", "/mnt/x (2).txt"), "/mnt/x (2).txt");
        assert_eq!(super::going_to("/s/x.txt", ""), "");
    }

    #[test]
    fn verifying_does_not_count_in_the_copy_speed() {
        let mut list = super::JobList::default();
        // 4 s of copying at 1000 B/s, then 1 s of reading back at 50 000 B/s.
        for i in 1..=50u64 {
            let (copying, checking) = (i.min(40), i.saturating_sub(40));
            list.progress(&serde_json::json!({"id": 1, "state": "running", "ran": i as f64 / 10.0, "checkSecs": checking as f64 / 10.0,
                "copied": copying * 100, "checked": checking * 5000, "totalBytes": 100_000}));
        }
        let j = &list.jobs[0];
        assert!((super::speed(&j.samples).unwrap() - 1000.0).abs() < 1.0);
        assert!((super::speed(&j.check_samples).unwrap() - 50_000.0).abs() < 1.0);
        assert!(j.speeds.points.iter().all(|v| (v - 1000.0).abs() < 1.0), "{:?}", j.speeds.points);
        assert_eq!(super::time_left((2000, Some(1000.0)), (100_000, Some(50_000.0))), Some(4.0));
        assert_eq!(super::time_left((2000, Some(1000.0)), (3000, None)), Some(5.0));
    }

    #[test]
    fn the_folders_a_job_is_between() {
        let mut log = FileLog::default();
        log.plan("/usb/dev/a/x".into(), 1, "/home/me/test/dev/a/x".into());
        assert_eq!((log.from.as_deref(), log.to.as_deref()), (Some("/usb/dev/a"), Some("/home/me/test/dev/a")));
        log.plan("/usb/dev/ab".into(), 1, "/home/me/test/dev/ab".into());
        assert_eq!((log.from.as_deref(), log.to.as_deref()), (Some("/usb/dev"), Some("/home/me/test/dev")));
        log.plan("/x".into(), 1, "/y".into());
        assert_eq!((log.from.as_deref(), log.to.as_deref()), (Some(""), Some("")));
    }

    #[test]
    fn listed_names_leave_out_the_folder_they_share() {
        let mut log = FileLog::default();
        for f in ["/s/a/x", "/s/a/y", "/s/b"] {
            log.plan(f.into(), 1, String::new());
        }
        assert_eq!((log.name("/s/a/x"), log.name("/s/b"), log.name("/elsewhere")), ("a/x", "b", "/elsewhere"));
    }

    #[test]
    fn the_graph_is_the_same_however_late_the_reports_are_read() {
        let mut list = super::JobList::default();
        // Ten seconds of a steady copy, all read at once, as after the window was hidden.
        for i in 0..=100u64 {
            list.progress(&serde_json::json!({"id": 1, "state": "running", "ran": i as f64 / 10.0, "copied": i * 1000, "totalBytes": 100_000}));
        }
        let points = &list.jobs[0].speeds.points;
        assert!(points.len() >= 38 && points.iter().all(|v| (v - 10_000.0).abs() < 1.0), "{points:?}");
    }

    #[test]
    fn results_fill_in_the_listed_files() {
        let mut log = FileLog::default();
        for f in ["/s/a", "/s/dir/b", "/s/dir/c"] {
            log.plan(f.into(), 1, String::new());
        }
        log.result(result("/s/a", "verified"));
        log.result(result("/s/dir", "done")); // a folder renamed into place
        assert_eq!(log.rows.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["verified", "done", "done"]);
        log.result(result("/s/extra", "failed"));
        assert_eq!((log.rows.len(), log.counts), (4, [1, 0, 1]));
    }

    #[test]
    fn counts_stay_when_a_huge_list_is_trimmed() {
        let mut log = FileLog::default();
        for i in 0..super::FILES_KEPT * 3 {
            log.result(result(&format!("/s/{i:06}"), "skipped"));
            log.trim();
        }
        assert!(log.rows.len() <= super::FILES_KEPT * 2);
        assert_eq!(log.counts, [0, super::FILES_KEPT as u64 * 3, 0]);
    }

    #[test]
    fn a_long_name_gives_way_in_the_middle() {
        let fits = |t: &str| t.chars().count() <= 22;
        assert_eq!(super::middle_cut("Copy ", "short.raw", " · 2 B", fits), "Copy short.raw · 2 B");
        assert_eq!(super::middle_cut("Copy ", "holiday-summer-7.raw", " · 2 B", fits), "Copy holid…7.raw · 2 B");
    }
}
