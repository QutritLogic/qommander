// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Pack and unpack (Alt+F5, Alt+F9) and checksums: create (Ctrl+K), verify a checksum file
//! (Enter on it, or Ctrl+Shift+K) and check one file against a pasted hash.

use super::dialogs::{Dialog, Kind, Outcome};
use super::{App, LoadOpts, fmt};
use crate::bus::Manager;
use eframe::egui::{self, Key, RichText};
use serde_json::Value;
use std::time::Instant;

const PACK_FORMATS: [(&str, &str); 5] = [("zip", ".zip"), ("tar-gz", ".tar.gz"), ("tar-xz", ".tar.xz"), ("tar-zst", ".tar.zst"), ("7z", ".7z")];

/// id, name, file extension.
const SUMS: [(&str, &str, &str); 7] = [
    ("sha256", "SHA-256", "sha256"),
    ("sha512", "SHA-512", "sha512"),
    ("sha1", "SHA-1", "sha1"),
    ("md5", "MD5", "md5"),
    ("blake3", "BLAKE3", "b3"),
    ("xxh128", "XXH128", "xxh128"),
    ("crc32", "CRC32 (SFV)", "sfv"),
];

fn sum_name(id: &str) -> &str {
    SUMS.iter().find(|s| s.0 == id).map_or(id, |s| s.1)
}

fn sum_ext(id: &str) -> &str {
    SUMS.iter().find(|s| s.0 == id).map_or(id, |s| s.2)
}

/// The algorithm of a checksum file, from its name (as checksum.rs reads it).
pub fn sum_of_name(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let by_ext = match ext {
        "md5" => Some("md5"),
        "sha1" => Some("sha1"),
        "sha256" => Some("sha256"),
        "sha512" => Some("sha512"),
        "b3" | "blake3" => Some("blake3"),
        "xxh128" => Some("xxh128"),
        "sfv" => Some("crc32"),
        _ => None,
    };
    by_ext.or(match lower.as_str() {
        "md5sums" => Some("md5"),
        "sha1sums" => Some("sha1"),
        "sha256sums" => Some("sha256"),
        "sha512sums" => Some("sha512"),
        "b3sums" => Some("blake3"),
        _ => None,
    })
}

/// Candidate algorithms for a hash of this many hex digits.
fn sums_by_len(n: usize) -> &'static [&'static str] {
    match n {
        8 => &["crc32"],
        32 => &["md5", "xxh128"],
        40 => &["sha1"],
        64 => &["sha256", "blake3"],
        128 => &["sha512"],
        _ => &[],
    }
}

/// The hash in pasted text: the longest run of hex digits of a known length.
fn pasted_hash(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_hexdigit()).filter(|r| !sums_by_len(r.len()).is_empty()).max_by_key(|r| r.len()).unwrap_or("").to_string()
}

/// What to do when a checksum job ends.
pub enum After {
    Create { pane: usize, dir: String, focus: Option<String>, each: bool },
    Verify { name: String },
    Of { name: String, sums: Vec<String>, expected: String },
}

pub enum Tool {
    Unpack { archives: Vec<String>, from: usize, into: String },
    Pack { sources: Vec<String>, from: usize, name: String, format: String, into: String, first: bool },
    SumCreate { dir: String, items: Vec<String>, what: String, several: bool, sum: String, each: bool, out: String, first: bool },
    SumOne { path: String, name: String, size: u64, hash: String, sum: String, first: bool },
    Progress { id: u64, file: String, done: u64, total: u64, files_done: u64, files: u64, started: Instant, after: Option<After> },
    Report { summary: String, good: bool, rows: Vec<(String, String, String)>, report: String },
    Hashes { verdict: Option<(bool, String)>, rows: Vec<(String, String, bool)>, expected: String },
}

fn push(app: &mut App, title: &str, t: Tool) {
    app.dialogs.push(Dialog { title: title.into(), kind: Kind::Tool(Box::new(t)) });
}

pub fn pack_dialog(app: &mut App) {
    let t = app.tab();
    let rows = t.targets();
    if rows.is_empty() {
        return;
    }
    if fmt::is_remote(&t.path) {
        app.toast("Packing works on this computer only");
        return;
    }
    if t.archive.is_some() {
        app.error("Packing works on ordinary folders: copy the files out of the archive first.");
        return;
    }
    let sources: Vec<String> = rows.iter().map(|r| t.full(&r.name)).collect();
    let name = if rows.len() == 1 {
        if rows[0].is_dir { rows[0].name.clone() } else { rows[0].base.clone() }
    } else {
        let b = fmt::base_name(&t.path);
        if b.is_empty() { "archive".into() } else { b.to_string() }
    };
    let what = if rows.len() == 1 { format!("“{}”", rows[0].name) } else { format!("{} items", rows.len()) };
    let format = app.settings.rest.get("packFormat").and_then(Value::as_str).unwrap_or("zip").to_string();
    let into = if app.settings.pack_into == "same" { "same" } else { "other" }.to_string();
    let from = app.active;
    push(app, &format!("Pack {what}"), Tool::Pack { sources, from, name, format, into, first: true });
}

/// The archives Unpack would take in this folder: those among the selected files, or the one
/// under the cursor when nothing is selected. None inside an archive.
pub fn unpackable(t: &super::pane::Tab) -> Vec<String> {
    if t.archive.is_some() {
        return Vec::new();
    }
    t.targets().iter().filter(|r| !r.is_dir && crate::archive::kind_of(&r.name).is_some()).map(|r| t.full(&r.name)).collect()
}

/// Whether a panel shows a folder that things can be unpacked into.
fn takes_files(t: &super::pane::Tab) -> bool {
    t.archive.is_none() && !fmt::is_remote(&t.path)
}

/// Asks where to unpack the selected archives. Inside an archive, it is that archive.
pub fn unpack_dialog(app: &mut App) {
    let t = app.tab();
    let archives = match &t.archive {
        Some(a) => vec![a.clone()],
        None => unpackable(t),
    };
    if archives.is_empty() {
        app.toast("Select archives, or put the cursor on one (zip, tar.gz, 7z, …), to unpack");
        return;
    }
    if archives.iter().any(|a| fmt::is_remote(a)) {
        app.toast("Unpacking works on this computer only");
        return;
    }
    let other = takes_files(app.panes[app.other()].tab());
    let into = if app.settings.unpack_into == "same" || !other { "same" } else { "other" }.to_string();
    let title = match archives.as_slice() {
        [one] => format!("Unpack “{}”", fmt::base_name(one)),
        many => format!("Unpack {} archives", many.len()),
    };
    let from = app.active;
    push(app, &title, Tool::Unpack { archives, from, into });
}

/// Queues the job that unpacks them.
fn unpack(app: &mut App, archives: Vec<String>, dest: &str) {
    let conflict: Result<crate::transfer::Conflict, _> = serde_json::from_value(app.settings.conflict.clone().into());
    let conflict = conflict.unwrap_or(crate::transfer::Conflict::Older);
    if conflict == crate::transfer::Conflict::Ask {
        app.toast("Unpacking can't ask: files already there are skipped");
    }
    let name = super::jobs::name_of(&archives, "archives");
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let id = crate::jobs::unpack_archives(app.handle.clone(), jobs, archives, dest.to_string(), conflict);
    app.jobs.track(id, "extract", name);
}

pub fn create_checksums(app: &mut App) {
    let t = app.tab();
    if fmt::is_remote(&t.path) || t.archive.is_some() {
        app.toast("Checksum files are made for files on this computer, outside archives");
        return;
    }
    let rows = t.targets();
    if rows.is_empty() {
        app.error("Select files or folders first, or put the cursor on one.");
        return;
    }
    let several = rows.len() > 1 || rows[0].is_dir;
    let base = if rows.len() == 1 { rows[0].name.clone() } else { fmt::base_name(&t.path).to_string() };
    let base = if base.is_empty() { "checksums".to_string() } else { base };
    let sum = app.settings.checksum_sum.clone();
    let what = if rows.len() == 1 { format!("“{}”", rows[0].name) } else { format!("{} items", rows.len()) };
    let tool = Tool::SumCreate {
        dir: t.path.clone(),
        items: rows.iter().map(|r| r.name.clone()).collect(),
        what,
        several,
        out: format!("{base}.{}", sum_ext(&sum)),
        sum,
        each: false,
        first: true,
    };
    push(app, "Create checksum file", tool);
}

/// Ctrl+Shift+K: checks a checksum file, or one file against a pasted hash.
pub fn verify_cursor(app: &mut App) {
    let t = app.tab();
    let Some(r) = t.cursor_row().filter(|r| !r.up && !r.is_dir).cloned() else {
        app.error("Put the cursor on a checksum file, or on a file to check against a hash.");
        return;
    };
    if fmt::is_remote(&t.path) || t.archive.is_some() {
        app.toast("Checksums work on files on this computer, outside archives");
        return;
    }
    let path = t.full(&r.name);
    if sum_of_name(&r.name).is_some() {
        verify_file(app, path, r.name);
    } else {
        push(
            app,
            "Check a file against a hash",
            Tool::SumOne { path, name: r.name, size: r.size, hash: String::new(), sum: "auto".into(), first: true },
        );
    }
}

pub fn verify_file(app: &mut App, path: String, name: String) {
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    match crate::checksum::checksum_verify(app.handle.clone(), jobs, path) {
        Ok(id) => progress(app, &format!("Checking {name}"), id, After::Verify { name }),
        Err(e) => app.error(e),
    }
}

fn progress(app: &mut App, title: &str, id: u64, after: After) {
    let t =
        Tool::Progress { id, file: "Starting…".into(), done: 0, total: 0, files_done: 0, files: 0, started: Instant::now(), after: Some(after) };
    push(app, title, t);
}

/// checksum-progress and checksum-done events, for the progress dialog of that job.
pub fn checksum_event(app: &mut App, name: &str, p: &Value) {
    let id = p["id"].as_u64().unwrap_or(0);
    let Some(i) = app.dialogs.iter().position(|d| matches!(&d.kind, Kind::Tool(t) if matches!(**t, Tool::Progress { id: j, .. } if j == id))) else {
        return;
    };
    if name == "checksum-progress" {
        if let Kind::Tool(t) = &mut app.dialogs[i].kind
            && let Tool::Progress { file, done, total, files_done, files, .. } = &mut **t
        {
            *file = p["file"].as_str().unwrap_or_default().to_string();
            *done = p["done"].as_u64().unwrap_or(0);
            *total = p["total"].as_u64().unwrap_or(0);
            *files_done = p["filesDone"].as_u64().unwrap_or(0);
            *files = p["files"].as_u64().unwrap_or(0);
        }
        return;
    }
    let d = app.dialogs.remove(i);
    let Kind::Tool(mut t) = d.kind else { return };
    let Tool::Progress { after, .. } = &mut *t else { return };
    let Some(after) = after.take() else { return };
    if let Some(e) = p["error"].as_str() {
        app.error(e.to_string());
        return;
    }
    let cancelled = p["cancelled"].as_bool().unwrap_or(false);
    match after {
        After::Create { pane, dir, focus, each } => {
            if cancelled {
                app.toast("Stopped; no checksum file was written.");
                return;
            }
            let written = p["written"].as_array().map_or(0, Vec::len);
            app.toast(if each { format!("Wrote {written} checksum files") } else { format!("Wrote {}", focus.clone().unwrap_or_default()) });
            if app.panes[pane].tab().path == dir {
                app.load_dir(pane, dir, LoadOpts { focus, silent: true, no_history: true, ..Default::default() });
            }
        }
        After::Verify { name } => {
            let results = p["results"].as_array().cloned().unwrap_or_default();
            let count = |st: &str| results.iter().filter(|r| r["status"] == st).count();
            let ok = count("ok");
            let bad = results.len() - ok;
            let parts: Vec<String> = [("failed", "failed"), ("missing", "missing"), ("error", "couldn't be read")]
                .iter()
                .filter(|(st, _)| count(st) > 0)
                .map(|(st, w)| format!("{} {w}", count(st)))
                .collect();
            let summary = if cancelled {
                format!(
                    "Stopped after {} files: {ok} OK{}.",
                    results.len(),
                    if parts.is_empty() { String::new() } else { format!(", {}", parts.join(", ")) }
                )
            } else if bad == 0 && results.len() == 1 {
                "The file is OK.".to_string()
            } else if bad == 0 {
                format!("All {} files are OK.", fmt::thousands(results.len() as u64))
            } else {
                format!("{} of {} files; {ok} OK.", parts.join(", "), fmt::thousands(results.len() as u64))
            };
            let label = |st: &str| match st {
                "ok" => "✓ OK",
                "failed" => "✗ Failed",
                "missing" => "? Missing",
                _ => "! Error",
            };
            let mut sorted: Vec<&Value> = results.iter().filter(|r| r["status"] != "ok").collect();
            sorted.extend(results.iter().filter(|r| r["status"] == "ok"));
            let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
            let rows: Vec<(String, String, String)> = sorted
                .iter()
                .map(|r| {
                    let st = s(r, "status");
                    let detail = if st == "failed" {
                        format!(
                            "expected {}…, got {}…",
                            &s(r, "expected").chars().take(12).collect::<String>(),
                            &s(r, "actual").chars().take(12).collect::<String>()
                        )
                    } else {
                        s(r, "error")
                    };
                    (label(&st).to_string(), s(r, "name"), detail)
                })
                .collect();
            let report = sorted
                .iter()
                .map(|r| {
                    let st = s(r, "status");
                    let extra = if st == "failed" {
                        format!("\texpected {}, got {}", s(r, "expected"), s(r, "actual"))
                    } else if !s(r, "error").is_empty() {
                        format!("\t{}", s(r, "error"))
                    } else {
                        String::new()
                    };
                    format!("{}\t{}{extra}", st.to_uppercase(), s(r, "name"))
                })
                .collect::<Vec<_>>()
                .join("\n");
            push(app, &format!("Checksums: {name}"), Tool::Report { summary, good: bad == 0 && !cancelled, rows, report });
        }
        After::Of { name, sums, expected } => {
            if cancelled {
                return;
            }
            let hashes: Vec<String> =
                p["hashes"].as_array().map(|a| a.iter().map(|h| h.as_str().unwrap_or_default().to_string()).collect()).unwrap_or_default();
            let matched = (!expected.is_empty()).then(|| hashes.iter().position(|h| h.eq_ignore_ascii_case(&expected))).flatten();
            let verdict = (!expected.is_empty()).then(|| match matched {
                Some(i) => (true, format!("✓ Matches: the {} hash is the same.", sum_name(&sums[i]))),
                None => (false, "✗ Doesn't match. The file differs from the one the hash was made for, or it's another algorithm.".to_string()),
            });
            let rows = sums.iter().zip(&hashes).enumerate().map(|(i, (s, h))| (sum_name(s).to_string(), h.clone(), Some(i) == matched)).collect();
            push(app, &format!("Hash of {name}"), Tool::Hashes { verdict, rows, expected: expected.to_lowercase() });
        }
    }
}

fn combo(ui: &mut egui::Ui, id: &str, value: &mut String, options: &[(&str, &str)]) -> bool {
    let before = value.clone();
    let shown = options.iter().find(|(v, _)| v == value).map_or(value.as_str(), |(_, l)| l).to_string();
    egui::ComboBox::from_id_salt(id).selected_text(shown).width(240.0).show_ui(ui, |ui| {
        for (v, l) in options {
            ui.selectable_value(value, v.to_string(), *l);
        }
    });
    *value != before
}

fn ok_cancel(ui: &mut egui::Ui, app: &App, ok: &str) -> (bool, bool) {
    super::dialogs::buttons(ui, ok, false, &app.theme)
}

pub fn draw(app: &mut App, ui: &mut egui::Ui, t: &mut Tool) -> Outcome {
    let theme = app.theme.clone();
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    match t {
        Tool::Unpack { archives, from, into } => {
            // ↑ ↓ switch, so the choice needs no mouse.
            if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                *into = "other".into();
            }
            if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                *into = "same".into();
            }
            ui.radio_value(into, "other".to_string(), "Into the other panel");
            ui.radio_value(into, "same".to_string(), "Into this panel (next to the files)");
            // "This panel" is the archive's own folder, which also holds from inside an archive.
            let dest = if into == "same" {
                fmt::parent(&archives[0])
            } else {
                app.panes[1 - *from].tab().path.clone()
            };
            ui.label(RichText::new(format!("Into {}.", fmt::tilde(&dest))).size(11.5).color(theme.muted));
            let (ok, cancel) = ok_cancel(ui, app, "Unpack");
            if cancel {
                return Outcome::Close;
            }
            if ok || enter {
                if into == "other" && !takes_files(app.panes[1 - *from].tab()) {
                    app.error("Archives are unpacked into ordinary folders on this computer: choose this panel, or open a folder in the other one.");
                    return Outcome::Keep;
                }
                app.settings.unpack_into = into.clone();
                app.save_soon();
                unpack(app, std::mem::take(archives), &dest);
                app.panes[*from].tab_mut().selected.clear();
                return Outcome::Close;
            }
        }
        Tool::Pack { sources, from, name, format, into, first } => {
            let dest_pane = if into == "same" { *from } else { 1 - *from };
            egui::Grid::new("pack").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Archive name");
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(280.0));
                if *first {
                    r.request_focus();
                    *first = false;
                }
                ui.end_row();
                ui.label("Format");
                let opts: Vec<(&str, &str)> = PACK_FORMATS.to_vec();
                combo(ui, "pack-format", format, &opts);
                ui.end_row();
                ui.label("Into");
                combo(ui, "pack-into", into, &[("other", "The other panel"), ("same", "This panel (next to the files)")]);
                ui.end_row();
            });
            let dest_dir = app.panes[dest_pane].tab().path.clone();
            ui.label(
                RichText::new(format!(
                    "Into {}. zip opens everywhere; .tar.xz and .7z are smallest; .tar.zst is fastest and keeps Linux permissions.",
                    fmt::tilde(&dest_dir)
                ))
                .size(11.5)
                .color(theme.muted),
            );
            let (ok, cancel) = ok_cancel(ui, app, "Pack");
            if cancel {
                return Outcome::Close;
            }
            if (ok || enter) && !name.trim().is_empty() {
                let dt = app.panes[dest_pane].tab();
                if fmt::is_remote(&dt.path) || dt.archive.is_some() {
                    app.error("Archives are written into ordinary folders on this computer: choose another panel.");
                    return Outcome::Keep;
                }
                let ext = PACK_FORMATS.iter().find(|f| f.0 == format).map_or(".zip", |f| f.1);
                let mut n = name.trim().to_string();
                if n.to_lowercase().ends_with(ext) {
                    n.truncate(n.len() - ext.len());
                }
                let dest = fmt::join(&dt.path, &format!("{n}{ext}"));
                let parsed: Result<crate::archive::PackFormat, _> = serde_json::from_value(format.clone().into());
                let Ok(pf) = parsed else { return Outcome::Close };
                app.settings.rest.insert("packFormat".into(), format.clone().into());
                app.settings.pack_into = into.clone();
                app.save_soon();
                let name = fmt::base_name(&dest).to_string();
                let id = crate::jobs::pack_files(app.handle.clone(), app.handle.state::<crate::jobs::Jobs>(), std::mem::take(sources), dest, pf);
                app.jobs.track(id, "pack", name);
                app.panes[*from].tab_mut().selected.clear();
                return Outcome::Close;
            }
        }
        Tool::SumCreate { dir, items, what, several, sum, each, out, first } => {
            ui.label(
                RichText::new(format!("For {what}{}. The files are read in full.", if *several { ", folders with everything in them" } else { "" }))
                    .color(theme.muted),
            );
            ui.add_space(4.0);
            egui::Grid::new("sumcreate").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Algorithm");
                let old = sum.clone();
                let opts: Vec<(&str, &str)> = SUMS.iter().map(|s| (s.0, s.1)).collect();
                if combo(ui, "sum-algo", sum, &opts) {
                    // Keep a typed name, but swap the extension that came from the old algorithm.
                    let old_ext = format!(".{}", sum_ext(&old));
                    if out.ends_with(&old_ext) {
                        out.truncate(out.len() - old_ext.len());
                        out.push_str(&format!(".{}", sum_ext(sum)));
                    }
                }
                ui.end_row();
                ui.label("Write");
                let mut mode = if *each { "each".to_string() } else { "one".to_string() };
                combo(ui, "sum-mode", &mut mode, &[("one", "One file listing them all"), ("each", "One file next to each file")]);
                *each = mode == "each";
                ui.end_row();
                if !*each {
                    ui.label("File name");
                    let r = ui.add(egui::TextEdit::singleline(out).desired_width(280.0));
                    if *first {
                        r.request_focus();
                        *first = false;
                    }
                    ui.end_row();
                }
            });
            ui.label(
                RichText::new(
                    "Works with sha256sum -c and the other *sum tools, b3sum, xxhsum and SFV checkers. Enter on a checksum file checks it.",
                )
                .size(11.5)
                .color(theme.muted),
            );
            let (ok, cancel) = ok_cancel(ui, app, "Create");
            if cancel {
                return Outcome::Close;
            }
            if ok || enter {
                let o = out.trim().to_string();
                if !*each && (o.is_empty() || o.contains('/')) {
                    app.error("Give the checksum file a name, without a folder.");
                    return Outcome::Keep;
                }
                let parsed: Result<crate::checksum::Sum, _> = serde_json::from_value(sum.clone().into());
                let Ok(s) = parsed else { return Outcome::Close };
                app.settings.checksum_sum = sum.clone();
                app.save_soon();
                let (dir, items, each, sum_id) = (dir.clone(), items.clone(), *each, sum.clone());
                let run = move |app: &mut App, overwrite: bool| {
                    let jobs = app.handle.state::<crate::jobs::Jobs>();
                    crate::checksum::checksum_create(app.handle.clone(), jobs, dir.clone(), items.clone(), s, each, o.clone(), overwrite)
                        .map(|id| (id, dir.clone(), (!each).then(|| o.clone())))
                };
                return Outcome::Then(Box::new(move |app| {
                    let pane = app.active;
                    let title = format!("Creating {} checksums", sum_name(&sum_id));
                    match run(app, false) {
                        Ok((id, dir, focus)) => progress(app, &title, id, After::Create { pane, dir, focus, each }),
                        Err(e) if e.starts_with("exists: ") => {
                            let text = format!("Already there: {}. Replace {}?", &e[8..], if each { "them" } else { "it" });
                            app.dialogs.push(Dialog::confirm("Replace checksum files?", &text, "Replace", true, move |app| match run(app, true) {
                                Ok((id, dir, focus)) => progress(app, &title, id, After::Create { pane, dir, focus, each }),
                                Err(e) => app.error(e),
                            }));
                        }
                        Err(e) => app.error(e),
                    }
                }));
            }
        }
        Tool::SumOne { path, name, size, hash, sum, first } => {
            ui.label(RichText::new(format!("{name} · {}", fmt::size(*size))).strong());
            ui.add_space(4.0);
            ui.label("Expected hash (paste it from the website or the checksum list)");
            let r = ui.add(
                egui::TextEdit::singleline(hash)
                    .hint_text("Leave empty to just calculate the hash")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
            if *first {
                r.request_focus();
                *first = false;
            }
            ui.horizontal(|ui| {
                ui.label("Algorithm");
                let mut opts: Vec<(&str, &str)> = vec![("auto", "From the length of the hash (SHA-256 if empty)")];
                opts.extend(SUMS.iter().map(|s| (s.0, s.1)));
                combo(ui, "sum-one", sum, &opts);
            });
            let h = pasted_hash(hash);
            let guess = if hash.trim().is_empty() {
                String::new()
            } else if h.is_empty() {
                "That doesn't look like a hash (8, 32, 40, 64 or 128 hex digits).".into()
            } else {
                format!("{} hex digits: {}.", h.len(), sums_by_len(h.len()).iter().map(|s| sum_name(s)).collect::<Vec<_>>().join(" or "))
            };
            ui.label(RichText::new(guess).size(11.5).color(theme.muted));
            let (ok, cancel) = ok_cancel(ui, app, "Check");
            if cancel {
                return Outcome::Close;
            }
            if ok || enter {
                if !hash.trim().is_empty() && h.is_empty() {
                    app.error("That doesn't look like a hash.");
                    return Outcome::Keep;
                }
                let sums: Vec<String> = if sum != "auto" {
                    vec![sum.clone()]
                } else if !h.is_empty() {
                    sums_by_len(h.len()).iter().map(|s| s.to_string()).collect()
                } else {
                    vec!["sha256".into()]
                };
                let parsed: Result<Vec<crate::checksum::Sum>, _> = serde_json::from_value(serde_json::json!(sums));
                let Ok(list) = parsed else { return Outcome::Close };
                let (path, name) = (path.clone(), name.clone());
                return Outcome::Then(Box::new(move |app| {
                    let jobs = app.handle.state::<crate::jobs::Jobs>();
                    match crate::checksum::checksum_of(app.handle.clone(), jobs, path, list) {
                        Ok(id) => {
                            let title = format!("Calculating {}", sums.iter().map(|s| sum_name(s)).collect::<Vec<_>>().join(" and "));
                            progress(app, &title, id, After::Of { name, sums, expected: h });
                        }
                        Err(e) => app.error(e),
                    }
                }));
            }
        }
        Tool::Progress { id, file, done, total, files_done, files, started, .. } => {
            ui.add(egui::Label::new(fmt::tilde(file)).truncate());
            let frac = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(frac).desired_height(8.0));
            let secs = started.elapsed().as_secs_f64();
            let speed = if secs > 1.0 { format!(" · {}/s", fmt::size((*done as f64 / secs) as u64)) } else { String::new() };
            ui.label(
                RichText::new(format!(
                    "{} of {} files · {} of {}{speed}",
                    fmt::thousands(*files_done),
                    fmt::thousands(*files),
                    fmt::size(*done),
                    fmt::size(*total)
                ))
                .size(11.5)
                .color(theme.muted),
            );
            ui.add_space(8.0);
            if ui.button("Stop").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                crate::jobs::cancel_job(*id, app.handle.state::<crate::jobs::Jobs>());
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        Tool::Report { summary, good, rows, report } => {
            ui.label(RichText::new(summary.as_str()).strong().color(if *good { theme.ok } else { theme.danger }));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new("sum-report").num_columns(3).striped(true).spacing([12.0, 3.0]).show(ui, |ui| {
                    for (status, name, detail) in rows.iter() {
                        let c = if status.starts_with('✓') { theme.ok } else { theme.danger };
                        ui.label(RichText::new(status).color(c));
                        ui.add_sized([320.0, 18.0], egui::Label::new(name.as_str()).truncate());
                        ui.label(RichText::new(detail).size(11.5).color(theme.muted));
                        ui.end_row();
                    }
                });
            });
            ui.add_space(8.0);
            let mut out = Outcome::Keep;
            ui.horizontal(|ui| {
                if ui.button("Copy report").clicked() {
                    ui.ctx().copy_text(report.clone());
                    app.toast("Copied the report");
                }
                if ui.button("Close").clicked() || enter {
                    out = Outcome::Close;
                }
            });
            return out;
        }
        Tool::Hashes { verdict, rows, expected } => {
            if let Some((good, text)) = verdict {
                ui.label(RichText::new(text.as_str()).strong().color(if *good { theme.ok } else { theme.danger }));
                ui.add_space(6.0);
            }
            egui::Grid::new("hashes").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
                for (name, hash, same) in rows.iter() {
                    ui.label(name.as_str());
                    ui.label(RichText::new(hash).monospace().color(if *same { theme.ok } else { theme.text }));
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(hash.clone());
                        app.toast("Copied");
                    }
                    ui.end_row();
                }
                if !expected.is_empty() {
                    ui.label("Expected");
                    ui.label(RichText::new(expected.as_str()).monospace());
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            if ui.button("Close").clicked() || enter {
                return Outcome::Close;
            }
        }
    }
    Outcome::Keep
}

impl Tool {
    /// Progress dialogs take Esc themselves (it stops the job).
    pub fn busy(&self) -> bool {
        matches!(self, Tool::Progress { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_names() {
        assert_eq!(sum_of_name("SHA256SUMS"), Some("sha256"));
        assert_eq!(sum_of_name("x.b3"), Some("blake3"));
        assert_eq!(sum_of_name("x.txt"), None);
        let h = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(pasted_hash(&format!("sha256:{h}  file.iso")), h);
        assert_eq!(pasted_hash("not a hash"), "");
        assert_eq!(sums_by_len(32), ["md5", "xxh128"]);
    }
}
