// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Copy and move jobs to, from and within Proton Drive, run through Proton's program (see
//! proton.rs for what it does and doesn't do).
//!
//! - **From Drive** the program downloads into a scratch folder next to the destination (a
//!   stopped download leaves partial files under their real names, so never straight in).
//!   There the files get their modification times from Drive and, if asked, are checked
//!   against Drive's SHA-1; then the copy engine moves them into place with the usual conflict
//!   handling. A move puts the originals in Drive's trash once they have arrived.
//! - **To Drive** the program uploads each item, on a pseudo-terminal so it reports progress.
//!   Afterwards Drive is listed to see what arrived: a file counts when Drive has it with the
//!   same size and time (or SHA-1). A move removes only the originals that arrived.
//! - **Within Drive** the program copies or moves the nodes itself.

use crate::fsops::expand;
use crate::hash::{Algo, Hasher};
use crate::jobs::Control;
use crate::proton::{self, Node};
use crate::transfer::{Conflict, Op, Transfer};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Files of one source held back from an upload: by path below it, where Drive has them and what
/// is there.
type Held = HashMap<String, (String, Node)>;
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

const NOT_DOWNLOADABLE: &str = "Proton Docs and Sheets open on the Proton Drive website only; they can't be downloaded";

/// One copy or move job that involves Proton Drive. `work` holds the sources, each with an
/// exact target or None to go into (or onto) `dest`. `wait_turn` returns when the job's turn
/// in the queue comes, after it has been counted.
#[allow(clippy::too_many_arguments)]
pub fn run(
    t: &mut Transfer,
    ctl: &Arc<Control>,
    id: u64,
    op: Op,
    conflict: Conflict,
    verify: Option<Algo>,
    work: Vec<(String, Option<String>)>,
    dest: String,
    wait_turn: &mut dyn FnMut(),
) {
    t.set_name(if op == Op::Copy { "copy" } else { "move" });
    proton::forget_all();
    let on_drive = |s: &str| proton::is_proton(s);
    let elsewhere = |s: &str| crate::sftp::is_remote(s);
    let targets: Vec<&str> = work.iter().map(|(_, d)| d.as_deref().unwrap_or(&dest)).collect();
    let from_drive = work.iter().all(|(s, _)| on_drive(s));
    let to_drive = targets.iter().all(|d| on_drive(d));
    let none_elsewhere = !work.iter().any(|(s, _)| elsewhere(s)) && !targets.iter().any(|d| elsewhere(d));
    let job = Job { ctl: ctl.clone(), id, op, conflict, verify: verify.map(|_| Algo::Sha1) };
    match (from_drive, to_drive) {
        (true, true) => {
            let items = work.into_iter().map(|(s, d)| (drive(&s), d.map(|d| drive(&d)))).collect();
            job.within(t, items, drive(&dest), wait_turn)
        }
        (true, false) if none_elsewhere && !work.iter().any(|(_, d)| d.as_ref().is_some_and(|d| on_drive(d))) => {
            let items = work.into_iter().map(|(s, d)| (drive(&s), d.map(|d| expand(&d)))).collect();
            job.download(t, items, expand(&dest), wait_turn)
        }
        (false, true) if none_elsewhere && !work.iter().any(|(s, _)| on_drive(s)) => {
            let items = work.into_iter().map(|(s, d)| (expand(&s), d.map(|d| drive(&d)))).collect();
            job.upload(t, items, drive(&dest), wait_turn)
        }
        _ => {
            wait_turn();
            let e = io::Error::other("files go between Proton Drive and this computer only: copy them to a folder here first");
            t.finish_step(Path::new(&dest), Err(e));
        }
    }
}

/// The Drive path of an address ("/" if it isn't one, which `run` has ruled out).
fn drive(s: &str) -> String {
    proton::parse(s).unwrap_or_else(|| "/".into())
}

struct Job {
    ctl: Arc<Control>,
    id: u64,
    op: Op,
    conflict: Conflict,
    /// SHA-1 (the only checksum Drive keeps) or nothing.
    verify: Option<Algo>,
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

/// The SHA-1 of a local file, as lowercase hex; `progress` gets the bytes read so far.
fn sha1_of(p: &Path, progress: &mut dyn FnMut(u64) -> bool) -> io::Result<String> {
    let mut f = fs::File::open(p)?;
    let mut h = Hasher::new(Algo::Sha1);
    let mut buf = vec![0; 1 << 20];
    let mut done = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        if !progress(done) {
            return Err(cancelled());
        }
    }
    Ok(h.finish().iter().map(|b| format!("{b:02x}")).collect())
}

fn set_mtime(p: &Path, secs: i64) {
    if secs > 0
        && let Ok(f) = fs::File::open(p)
    {
        let _ = f.set_modified(UNIX_EPOCH + Duration::from_secs(secs as u64));
    }
}

/// Bytes in the files below `p` (or of `p`).
fn local_bytes(p: &Path) -> u64 {
    walkdir::WalkDir::new(p).into_iter().flatten().filter(|e| e.file_type().is_file()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// Whether `rel` (from Drive's names) stays inside `base` when joined onto it: only plain
/// names, no "..", ".", root or empty parts.
fn inside(base: &Path, rel: &str) -> bool {
    use std::path::Component;
    rel.is_empty() || Path::new(rel).components().all(|c| matches!(c, Component::Normal(_))) && base.join(rel).starts_with(base)
}

/// "name (2).ext" for the n-th name next to "name.ext", as Drive and the engine name copies.
fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => format!("{} ({n}){}", &name[..i], &name[i..]),
        None => format!("{name} ({n})"),
    }
}

/// What the program printed on a terminal, read for progress: frames of file lines such as
/// "⠸ 38.54% name.bin (264.66 MiB)", each frame ended by "Uploaded 0 | Queued 1".
#[derive(Default)]
struct Meter {
    frame: HashMap<String, (f64, u64)>,
    active: HashMap<String, (f64, u64)>,
    completed: u64,
    /// Other lines (messages and errors), the last few.
    said: Vec<String>,
}

fn parse_size(s: &str) -> Option<u64> {
    let (num, unit) = s.trim().split_once(' ')?;
    let num: f64 = num.parse().ok()?;
    let k = match unit {
        "B" => 0,
        "KiB" | "KB" | "kB" => 1,
        "MiB" | "MB" => 2,
        "GiB" | "GB" => 3,
        "TiB" | "TB" => 4,
        _ => return None,
    };
    Some((num * 1024f64.powi(k)) as u64)
}

impl Meter {
    fn line(&mut self, l: &str) {
        if l.contains('|') && l.contains("Queued") {
            // A frame ends: files no longer shown are done.
            for (name, (_, size)) in &self.active {
                if !self.frame.contains_key(name) {
                    self.completed += size;
                }
            }
            self.active = std::mem::take(&mut self.frame);
            return;
        }
        if let Some(i) = l.find("% ")
            && let Some(pct) = l[..i].rsplit(' ').next().and_then(|p| p.parse::<f64>().ok())
        {
            let rest = &l[i + 2..];
            if let Some(j) = rest.rfind(" (")
                && let Some(size) = parse_size(rest[j + 2..].trim_end_matches(')'))
            {
                self.frame.insert(rest[..j].to_string(), (pct.clamp(0.0, 100.0), size));
                return;
            }
        }
        if !l.starts_with("Script ") {
            self.said.push(l.to_string());
            if self.said.len() > 20 {
                self.said.remove(0);
            }
        }
    }

    fn bytes(&self) -> u64 {
        self.completed + self.active.values().map(|(pct, size)| (pct / 100.0 * *size as f64) as u64).sum::<u64>()
    }

    /// The program's own words, for a failure.
    fn last_words(&self) -> Option<String> {
        self.said.iter().rev().find(|l| !l.contains("summary") && !l.starts_with("Uploaded:") && !l.starts_with("Skipped:")).cloned()
    }
}

/// One item of a download: its node and the files and folders below it.
struct Down {
    drive: String,
    node: Node,
    files: Vec<(String, Node)>,
    dirs: Vec<(String, Node)>,
    target: PathBuf,
    /// Where the program puts it: scratch/<n>/<name>.
    scratch: PathBuf,
    /// What the program said when its download failed.
    err: Option<String>,
    /// The failures listed in its summary: (path, reason).
    failures: Vec<(String, String)>,
}

/// The failures in the program's `-j` summary, as (path, reason); it exits 0 with some.
fn summary_failures(out: &str) -> Vec<(String, String)> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(out.trim()) else { return Vec::new() };
    let text = |f: &serde_json::Value, keys: &[&str]| keys.iter().find_map(|k| f.get(*k).and_then(|v| v.as_str()).map(str::to_string));
    v.get("failures")
        .and_then(|f| f.as_array())
        .map(|fs| {
            fs.iter()
                .map(|f| (text(f, &["path", "name", "localPath", "remotePath"]).unwrap_or_default(), text(f, &["error", "message", "reason"]).unwrap_or_else(|| f.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// The reason given for `name` among `failures`, else the first one given.
fn reason_for(failures: &[(String, String)], name: &str) -> Option<String> {
    let mine = failures.iter().find(|(p, _)| p == name || p.ends_with(&format!("/{name}")));
    mine.or(failures.first()).map(|(_, why)| why.clone())
}

impl Job {
    /// Holds the program while the job is paused; false once it is cancelled.
    fn tick(&self, t: &mut Transfer, child: &Child, phase: &'static str, current: &str, bytes: u64) -> bool {
        if self.ctl.is_paused() {
            proton::hold(child, true);
            let go = t.step(phase, current, bytes);
            proton::hold(child, false);
            return go;
        }
        t.step(phase, current, bytes)
    }

    // ── from Drive ───────────────────────────────────────────────────────────

    fn download(&self, t: &mut Transfer, items: Vec<(String, Option<PathBuf>)>, dest: PathBuf, wait_turn: &mut dyn FnMut()) {
        t.announce("scanning");
        let explicit = items.iter().any(|(_, d)| d.is_some());
        if !explicit && items.len() > 1 && !dest.exists()
            && let Err(e) = fs::create_dir_all(&dest)
        {
            wait_turn();
            return t.finish_step(&dest, Err(e));
        }
        let into_dir = dest.is_dir();
        // A scratch folder no earlier run can have left: the program keeps a file that is
        // there already, so what a crash left would pass for the download.
        let nonce = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let scratch_name = format!(".qommander-proton-{}-{}-{nonce:x}", std::process::id(), self.id);
        let mut downs = Vec::new();
        let (mut bytes, mut files) = (0, 0);
        for (i, (path, target)) in items.into_iter().enumerate() {
            let ctl = self.ctl.clone();
            let found = proton::stat(&path).and_then(|n| n.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not on Proton Drive (any more)")));
            let node = match found {
                Ok(n) => n,
                Err(e) => {
                    t.note(proton::url(&path), dest.to_string_lossy().into_owned(), "failed", 0, Some(e.to_string()));
                    continue;
                }
            };
            let (f, d) = if node.is_dir {
                let (b0, f0) = (bytes, files);
                let walked = proton::walk(&path, &|| ctl.cancelled(), &mut |b, n| {
                    t.set_totals(b0 + b, f0 + n);
                    t.announce("scanning");
                });
                match walked {
                    Ok(w) => w,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                    Err(e) => {
                        t.note(proton::url(&path), dest.to_string_lossy().into_owned(), "failed", 0, Some(e.to_string()));
                        continue;
                    }
                }
            } else {
                (vec![(String::new(), node.clone())], Vec::new())
            };
            bytes += f.iter().filter(|(_, n)| !n.web_only).map(|(_, n)| n.size).sum::<u64>();
            files += f.len() as u64;
            t.set_totals(bytes, files);
            let target = target.unwrap_or_else(|| if into_dir { dest.join(&node.name) } else { dest.clone() });
            let parent = target.parent().map(Path::to_path_buf).unwrap_or_else(|| "/".into());
            let scratch = parent.join(&scratch_name).join(i.to_string()).join(&node.name);
            downs.push(Down { drive: path, node, files: f, dirs: d, target, scratch, err: None, failures: Vec::new() });
        }
        if self.ctl.cancelled() {
            return t.announce("cancelled");
        }
        t.announce("queued");
        wait_turn();
        if self.ctl.cancelled() {
            return t.announce("cancelled");
        }
        let scratches: HashSet<PathBuf> = downs.iter().filter_map(|d| d.scratch.parent()?.parent().map(Path::to_path_buf)).collect();
        let result = self.download_all(t, &mut downs, bytes);
        if result.is_ok() && !self.ctl.cancelled() {
            self.put_in_place(t, &downs);
        } else {
            match result {
                Err(e) if e.kind() != io::ErrorKind::Interrupted => t.finish_step(&dest, Err(e)),
                _ => t.announce("cancelled"),
            }
        }
        for s in scratches {
            let _ = fs::remove_dir_all(s);
        }
    }

    fn download_all(&self, t: &mut Transfer, downs: &mut [Down], total: u64) -> io::Result<()> {
        // All at once if it fits: Drive's program may refuse, and then nothing is written.
        for d in downs.iter() {
            let parent = d.target.parent().unwrap_or(Path::new("/"));
            if let Some(v) = crate::space::volume(parent)
                && total > v.free
            {
                let short = crate::space::Shortfall { needed: total, free: v.free };
                return Err(io::Error::new(io::ErrorKind::StorageFull, short.to_string()));
            }
        }
        let mut before = 0;
        for d in downs.iter_mut() {
            let into = d.scratch.parent().unwrap_or(Path::new("/")).to_path_buf();
            fs::create_dir_all(&into)?;
            let downloadable = d.files.iter().any(|(_, n)| !n.web_only) || d.node.is_dir;
            if !downloadable {
                continue;
            }
            let args = ["filesystem", "download", "-j", "-f", "skip", "-d", "merge", "--", &proton::cli_path(&d.drive), &into.to_string_lossy()];
            let child = proton::command(&args)?.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
            let shown = proton::url(&d.drive);
            let mut last = Instant::now() - Duration::from_secs(1);
            let mut got = 0;
            let r = proton::finish(
                child,
                &mut |c| {
                    if last.elapsed() >= Duration::from_millis(300) {
                        got = local_bytes(&into);
                        last = Instant::now();
                    }
                    self.tick(t, c, "downloading", &shown, before + got)
                },
                None,
            );
            match r {
                Ok(out) => d.failures = summary_failures(&out),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                // What did arrive is checked file by file below; the rest is reported failed.
                Err(e) => d.err = Some(e.to_string()),
            }
            before += d.files.iter().filter(|(_, n)| !n.web_only).map(|(_, n)| n.size).sum::<u64>();
        }
        let mut verified_bytes = 0;
        for d in downs.iter() {
            t.show_as(d.scratch.clone(), proton::url(&d.drive));
            let mut all_ok = true;
            for (rel, node) in &d.files {
                let local = if rel.is_empty() { d.scratch.clone() } else { d.scratch.join(rel) };
                let shown = if rel.is_empty() { proton::url(&d.drive) } else { proton::url(&proton::join(&d.drive, rel)) };
                let target = if rel.is_empty() { d.target.clone() } else { d.target.join(rel) };
                let target = target.to_string_lossy().into_owned();
                // Nothing outside the scratch folder is ever touched, whatever names Drive sent.
                if !inside(&d.scratch, rel) {
                    t.note(shown, target, "failed", node.size, Some("its name on Proton Drive can't be used as a file name here; not downloaded".into()));
                    all_ok = false;
                    continue;
                }
                if node.web_only {
                    t.note(shown, target, "skipped", 0, Some(NOT_DOWNLOADABLE.into()));
                    continue;
                }
                let len = fs::metadata(&local).map(|m| m.len());
                let problem = match len {
                    Err(_) => Some(
                        reason_for(&d.failures, if rel.is_empty() { &d.node.name } else { rel })
                            .or_else(|| d.err.clone())
                            .unwrap_or_else(|| "wasn't downloaded".to_string()),
                    ),
                    Ok(n) if node.size_exact && n != node.size => Some(format!("arrived incomplete ({n} of {} bytes)", node.size)),
                    Ok(_) => None,
                };
                if let Some(why) = problem {
                    let _ = fs::remove_file(&local);
                    t.note(shown, target, "failed", node.size, Some(why));
                    all_ok = false;
                    continue;
                }
                set_mtime(&local, node.mtime);
                if self.verify.is_some()
                    && let Some(want) = &node.sha1
                {
                    let base = verified_bytes;
                    let got = sha1_of(&local, &mut |n| t.verify_step(&shown, base + n))?;
                    verified_bytes += node.size;
                    if &got != want {
                        let _ = fs::remove_file(&local);
                        t.note(shown, target, "failed", node.size, Some("the downloaded file differs from Proton Drive's checksum (SHA-1)".into()));
                        all_ok = false;
                        continue;
                    }
                    t.mark_verified(local, 1);
                } else if self.verify.is_some() {
                    all_ok = false; // nothing to check this one against
                }
            }
            for (rel, node) in d.dirs.iter().rev() {
                set_mtime(&d.scratch.join(rel), node.mtime);
            }
            if d.node.is_dir {
                set_mtime(&d.scratch, d.node.mtime);
            }
            if self.verify.is_some() && all_ok && d.node.is_dir {
                t.mark_verified(d.scratch.clone(), 0);
            }
        }
        Ok(())
    }

    /// Moves the downloaded files into place with the engine; a move then trashes on Drive
    /// what arrived.
    fn put_in_place(&self, t: &mut Transfer, downs: &[Down]) {
        let work: Vec<(PathBuf, Option<PathBuf>)> = downs.iter().filter(|d| d.scratch.exists()).map(|d| (d.scratch.clone(), Some(d.target.clone()))).collect();
        t.restart_counts();
        let dest = downs.first().map(|d| d.target.clone()).unwrap_or_default();
        t.run(work, dest);
        if self.op != Op::Move || self.ctl.cancelled() {
            return;
        }
        // Whole items that arrived complete go to Drive's trash; of the others, the files that did.
        let mut trash = Vec::new();
        for d in downs {
            let complete = d.files.iter().all(|(rel, n)| !n.web_only && !t.failed_under(&proton::url(&proton::join_rel(&d.drive, rel))));
            if complete && !d.scratch.exists() {
                trash.push(d.drive.clone());
                continue;
            }
            for (rel, n) in &d.files {
                let local = if rel.is_empty() { d.scratch.clone() } else { d.scratch.join(rel) };
                let drive = proton::join_rel(&d.drive, rel);
                if !n.web_only && !local.exists() && !t.failed_under(&proton::url(&drive)) {
                    trash.push(drive);
                }
            }
        }
        if trash.is_empty() {
            return;
        }
        t.step("removing", "", 0);
        for chunk in trash.chunks(50) {
            if let Err(e) = proton::trash(chunk) {
                for p in chunk {
                    t.note(proton::url(p), proton::url(p), "failed", 0, Some(format!("copied, but the original on Proton Drive couldn't be moved to its trash: {e}")));
                }
            }
        }
        t.announce("done");
    }

    // ── to Drive ─────────────────────────────────────────────────────────────

    fn upload(&self, t: &mut Transfer, items: Vec<(PathBuf, Option<String>)>, dest: String, wait_turn: &mut dyn FnMut()) {
        let local: Vec<(PathBuf, Option<PathBuf>)> = items.iter().map(|(s, _)| (s.clone(), None)).collect();
        t.measure(&local);
        t.set_name(if self.op == Op::Copy { "copy" } else { "move" });
        if self.ctl.cancelled() {
            return t.announce("cancelled");
        }
        t.announce("queued");
        wait_turn();
        if self.ctl.cancelled() {
            return t.announce("cancelled");
        }
        let stage = std::env::temp_dir().join(format!("qommander-proton-up-{}-{}", std::process::id(), self.id));
        let r = self.upload_all(t, &items, &dest, &stage);
        let _ = fs::remove_dir_all(&stage);
        match r {
            Ok(()) => t.announce(if self.ctl.cancelled() { "cancelled" } else { "done" }),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => t.announce("cancelled"),
            Err(e) => t.finish_step(Path::new(&proton::url(&dest)), Err(e)),
        }
    }

    fn upload_all(&self, t: &mut Transfer, items: &[(PathBuf, Option<String>)], dest: &str, stage: &Path) -> io::Result<()> {
        let explicit = items.iter().any(|(_, d)| d.is_some());
        let dest_node = proton::stat(dest)?;
        if !explicit && items.len() > 1 && dest_node.is_none() {
            proton::make_dir(dest)?;
        }
        let into_dir = !explicit && (items.len() > 1 || dest_node.as_ref().is_some_and(|n| n.is_dir));
        // (local, Drive folder, name on Drive)
        let mut plan: Vec<(PathBuf, String, String)> = Vec::new();
        for (src, target) in items {
            let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let (parent, name) = match target {
                Some(t) => (proton::parent(t), proton::base(t).to_string()),
                None if into_dir => (dest.to_string(), name),
                None => (proton::parent(dest), proton::base(dest).to_string()),
            };
            plan.push((src.clone(), parent, name));
        }
        // Drive's program replaces all that is there or nothing: what the rule leaves alone
        // is held out of the upload.
        let mut held = Vec::new();
        if matches!(self.conflict, Conflict::Older | Conflict::Different) {
            for (src, parent, name) in std::mem::take(&mut plan) {
                let kept = self.held_back(&src, &proton::join(&parent, &name))?;
                if kept.is_empty() {
                    plan.push((src, parent, name));
                } else {
                    take_apart(t, &src, parent, name, "", &kept, &mut plan);
                    held.push((src, kept));
                }
            }
        }
        let (strategy, folders) = match self.conflict {
            Conflict::Overwrite | Conflict::Older | Conflict::Different => ("create-new-revision", "merge"),
            Conflict::Skip | Conflict::Resume | Conflict::Ask => ("skip", "merge"),
            // Drive's program can't rename what is there while uploading: the new one is renamed.
            Conflict::Rename | Conflict::RenameOld => ("rename", "rename"),
        };
        // One upload per Drive folder; an item that gets another name goes from a staged copy.
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for (i, (_, parent, _)) in plan.iter().enumerate() {
            match groups.iter_mut().find(|(p, _)| p == parent) {
                Some((_, v)) => v.push(i),
                None => groups.push((parent.clone(), vec![i])),
            }
        }
        let held_bytes = |(src, kept): &(PathBuf, Held)| kept.keys().map(|rel| local_bytes(&at_rel(src, rel))).sum::<u64>();
        let mut done_bytes = held.iter().map(held_bytes).sum();
        // A folder taken apart can hold more files than a command line takes.
        let groups = groups.into_iter().flat_map(|(parent, idx)| idx.chunks(500).map(|c| (parent.clone(), c.to_vec())).collect::<Vec<_>>());
        for (parent, idx) in groups {
            if proton::stat(&parent)?.is_none() {
                proton::make_dir(&parent)?;
            }
            let before: HashSet<String> = proton::list_fresh(&parent)?.into_iter().map(|n| n.name).collect();
            let mut paths: Vec<String> = Vec::new();
            for &i in &idx {
                let (src, _, name) = &plan[i];
                let own = src.file_name().is_some_and(|n| n.to_string_lossy() == *name);
                let from = if own { src.clone() } else { stage_copy(src, &stage.join(i.to_string()).join(name))? };
                paths.push(from.to_string_lossy().into_owned());
            }
            let group_bytes: u64 = idx.iter().map(|&i| local_bytes(&plan[i].0)).sum();
            let mut args: Vec<String> = ["filesystem", "upload", "-f", strategy, "-d", folders, "--"].map(String::from).to_vec();
            args.extend(paths);
            args.push(proton::cli_path(&parent));
            let (mut child, lines) = proton::run_pty(&args)?;
            let mut meter = Meter::default();
            let shown = proton::url(&parent);
            let status = loop {
                while let Ok(l) = lines.try_recv() {
                    meter.line(&l);
                }
                if let Some(s) = child.try_wait()? {
                    break s;
                }
                let at = done_bytes + meter.bytes().min(group_bytes);
                if !self.tick(t, &child, "uploading", &shown, at) {
                    proton::kill(&mut child);
                    return Err(cancelled());
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            // The rest of what it printed.
            let deadline = Instant::now() + Duration::from_millis(500);
            while let Ok(l) = lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                meter.line(&l);
            }
            let why = (!status.success()).then(|| {
                let words = meter.last_words().unwrap_or_else(|| "the upload failed".into());
                proton::error_from(&words, "").to_string()
            });
            let said = meter.said.clone();
            done_bytes += group_bytes;
            t.step("uploading", &shown, done_bytes);
            proton::forget(&parent);
            let after = proton::list_fresh(&parent)?;
            for &i in &idx {
                let (src, _, name) = &plan[i];
                // With "keep both", Drive gave it a new name if one was taken; but a file with
                // the same content is skipped even then, so it is the one already there.
                let renamed = (self.conflict == Conflict::Rename && before.contains(name))
                    .then(|| (1..1000).map(|n| numbered(name, n)).find(|n| !before.contains(n) && after.iter().any(|a| &a.name == n)))
                    .flatten();
                let already = self.conflict == Conflict::Rename && before.contains(name) && renamed.is_none();
                let landed = renamed.unwrap_or_else(|| name.clone());
                let node = after.iter().find(|a| a.name == landed).cloned();
                self.check_upload(t, src, &proton::join(&parent, &landed), node, why.as_deref(), &said, already)?;
            }
        }
        self.report_held(t, held)
    }

    /// The files of `src` that "Overwrite older" or "Replace if size or date differs" leaves
    /// as they are on Drive at `at`, by their path below `src`.
    fn held_back(&self, src: &Path, at: &str) -> io::Result<Held> {
        let node = match proton::stat(at) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            found => found?,
        };
        let there: HashMap<String, Node> = match node {
            None => return Ok(HashMap::new()),
            Some(n) if n.is_dir => {
                let ctl = self.ctl.clone();
                proton::walk(at, &|| ctl.cancelled(), &mut |_, _| {})?.0.into_iter().collect()
            }
            Some(n) => [(String::new(), n)].into(),
        };
        let mut held = HashMap::new();
        for e in walkdir::WalkDir::new(src).into_iter().flatten() {
            if !e.file_type().is_file() {
                continue;
            }
            let rel = e.path().strip_prefix(src).unwrap_or(Path::new("")).to_string_lossy().into_owned();
            let (Some(there), Ok(mine)) = (there.get(&rel), e.metadata()) else { continue };
            // Dates as the copy engine compares them: FAT keeps them to 2 s.
            let newer = mine.mtime() - there.mtime;
            let keep = match self.conflict {
                Conflict::Older => newer <= 2,
                Conflict::Different => newer.abs() <= 2 && (!there.size_exact || mine.len() == there.size),
                _ => false,
            };
            if keep && !there.is_dir {
                let drive = proton::join_rel(at, &rel);
                held.insert(rel, (drive, there.clone()));
            }
        }
        Ok(held)
    }

    /// Reports the files held back; a move removes the originals that Drive's checksum says
    /// are there already.
    fn report_held(&self, t: &mut Transfer, held: Vec<(PathBuf, Held)>) -> io::Result<()> {
        for (src, kept) in held {
            let mut arrived = Vec::new();
            let mut kept: Vec<_> = kept.into_iter().collect();
            kept.sort_by(|a, b| a.0.cmp(&b.0));
            for (rel, (drive, node)) in kept {
                if self.ctl.cancelled() {
                    return Err(cancelled());
                }
                let local = at_rel(&src, &rel);
                let same = self.op == Op::Move && node.sha1.is_some() && node.sha1 == Some(sha1_of(&local, &mut |_| true)?);
                if same {
                    arrived.push(local.clone());
                }
                t.note(local.to_string_lossy().into_owned(), proton::url(&drive), if same { "complete" } else { "skipped" }, local_bytes(&local), None);
            }
            if self.op == Op::Move {
                remove_arrived(t, &src, &arrived);
            }
        }
        Ok(())
    }

    /// Compares what is on Drive now with the local item, file by file, and reports each;
    /// a move removes the originals that arrived.
    /// `already`: Drive kept what was there (the same content), and that is what is compared.
    #[allow(clippy::too_many_arguments)]
    fn check_upload(&self, t: &mut Transfer, src: &Path, at: &str, node: Option<Node>, why: Option<&str>, said: &[String], already: bool) -> io::Result<()> {
        // What the program said about a file, else about the whole upload.
        let failure_of = |file: &Path, default: &str| {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let line = said.iter().rev().find(|l| l.contains(&*name) && !l.contains('%'));
            Some(line.cloned().or(why.map(str::to_string)).unwrap_or_else(|| default.to_string()))
        };
        let remote: HashMap<String, Node> = match &node {
            None => HashMap::new(),
            Some(n) if n.is_dir => {
                let ctl = self.ctl.clone();
                proton::walk(at, &|| ctl.cancelled(), &mut |_, _| {})?.0.into_iter().collect()
            }
            Some(n) => [(String::new(), n.clone())].into(),
        };
        let mut arrived = Vec::new();
        let mut verified_bytes = 0;
        for e in walkdir::WalkDir::new(src).sort_by_file_name().into_iter().flatten() {
            if e.file_type().is_dir() {
                continue;
            }
            let rel = e.path().strip_prefix(src).unwrap_or(Path::new("")).to_string_lossy().into_owned();
            let shown_dst = proton::url(&proton::join_rel(at, &rel));
            let shown_src = e.path().to_string_lossy().into_owned();
            let Ok(meta) = e.metadata() else { continue };
            if !e.file_type().is_file() {
                t.note(shown_src, shown_dst, "skipped", 0, Some("not a regular file (a link, pipe or device); not uploaded".into()));
                continue;
            }
            let len = meta.len();
            let Some(r) = remote.get(&rel) else {
                t.note(shown_src, shown_dst, "failed", len, failure_of(e.path(), "didn't arrive on Proton Drive"));
                continue;
            };
            let same_time = r.mtime == meta.mtime() && !already;
            let status = if r.size != len {
                if self.conflict == Conflict::Skip || self.conflict == Conflict::Resume { "skipped" } else { "failed" }
            } else if self.verify.is_some() || !same_time {
                let base = verified_bytes;
                let mine = sha1_of(e.path(), &mut |n| t.verify_step(&shown_src, base + n))?;
                verified_bytes += len;
                match &r.sha1 {
                    Some(theirs) if *theirs == mine => {
                        if self.verify.is_some() { "verified" } else { "complete" }
                    }
                    _ if self.conflict == Conflict::Skip || self.conflict == Conflict::Resume => "skipped",
                    Some(_) => "failed",
                    None if same_time => "done",
                    None => "failed",
                }
            } else {
                "done"
            };
            let error = match status {
                "failed" => failure_of(e.path(), "Proton Drive has a different file there"),
                "skipped" => Some("a different file of that name is already on Proton Drive".into()),
                _ => None,
            };
            // A move removes an original only when Drive's checksum says it has this content:
            // size and date alone can match another file. (Verified and complete ones were
            // compared above.)
            let confirmed = match status {
                "verified" | "complete" => true,
                "done" if self.op == Op::Move => {
                    let mine = sha1_of(e.path(), &mut |_| true)?;
                    r.sha1.as_deref() == Some(mine.as_str())
                }
                _ => false,
            };
            let error = if status == "done" && self.op == Op::Move && !confirmed {
                Some("uploaded, but Proton Drive's checksum couldn't confirm it, so the original was kept".into())
            } else {
                error
            };
            if confirmed {
                arrived.push(e.path().to_path_buf());
            }
            t.note(shown_src, shown_dst, status, len, error);
        }
        if self.op == Op::Move && !self.ctl.cancelled() {
            remove_arrived(t, src, &arrived);
        }
        Ok(())
    }

    // ── within Drive ─────────────────────────────────────────────────────────

    fn within(&self, t: &mut Transfer, items: Vec<(String, Option<String>)>, dest: String, wait_turn: &mut dyn FnMut()) {
        t.announce("scanning");
        let explicit = items.iter().any(|(_, d)| d.is_some());
        let dest_node = proton::stat(&dest).ok().flatten();
        let into_dir = !explicit && (items.len() > 1 || dest_node.as_ref().is_some_and(|n| n.is_dir));
        let mut plan = Vec::new();
        let mut bytes = 0;
        for (src, target) in items {
            let node = proton::stat(&src).ok().flatten();
            bytes += node.as_ref().map_or(0, |n| n.size);
            let target = target.unwrap_or_else(|| if into_dir { proton::join(&dest, proton::base(&src)) } else { dest.clone() });
            plan.push((src, node, target));
        }
        t.set_totals(bytes, plan.len() as u64);
        t.announce("queued");
        wait_turn();
        if !explicit && plan.len() > 1 && dest_node.is_none()
            && let Err(e) = proton::make_dir(&dest)
        {
            return t.finish_step(Path::new(&proton::url(&dest)), Err(e));
        }
        let mut done = 0;
        for (src, node, target) in plan {
            if self.ctl.cancelled() {
                return t.announce("cancelled");
            }
            let (s, d) = (proton::url(&src), proton::url(&target));
            t.step("copying", &s, done);
            let size = node.as_ref().map_or(0, |n| n.size);
            done += size;
            let r = match node {
                None => Err(io::Error::new(io::ErrorKind::NotFound, "not on Proton Drive (any more)")),
                Some(_) if src == target => Err(io::Error::other("source and destination are the same")),
                Some(_) if target.starts_with(&format!("{src}/")) => Err(io::Error::other("cannot copy a folder into itself")),
                Some(_) => self.within_one(&src, &target),
            };
            match r {
                Ok(true) => t.note(s, d, "done", size, None),
                Ok(false) => t.note(s, d, "skipped", size, None),
                Err(e) => t.note(s, d, "failed", size, Some(e.to_string())),
            }
        }
        t.announce("done");
    }

    /// Copies or moves one node; false when it was skipped for an existing one.
    fn within_one(&self, src: &str, target: &str) -> io::Result<bool> {
        let parent = proton::parent(target);
        let mut name = proton::base(target).to_string();
        if let Some(existing) = proton::stat(target)? {
            match self.conflict {
                Conflict::Skip | Conflict::Resume | Conflict::Ask => return Ok(false),
                Conflict::Different if !existing.is_dir && proton::stat(src)?.is_some_and(|n| n.size == existing.size && n.mtime == existing.mtime) => return Ok(false),
                Conflict::RenameOld => {
                    let names: HashSet<String> = proton::list(&parent)?.into_iter().map(|n| n.name).collect();
                    let aside = (1..).map(|n| numbered(&name, n)).find(|n| !names.contains(n)).unwrap_or_else(|| name.clone());
                    proton::rename(target, &proton::join(&parent, &aside))?;
                }
                Conflict::Older if !existing.is_dir && proton::stat(src)?.is_some_and(|n| n.mtime <= existing.mtime) => return Ok(false),
                Conflict::Rename => {
                    let names: HashSet<String> = proton::list(&parent)?.into_iter().map(|n| n.name).collect();
                    name = (1..).map(|n| numbered(&name, n)).find(|n| !names.contains(n)).unwrap_or(name);
                }
                // Replaced: the one there goes to Drive's trash, from where it can be restored.
                _ => proton::trash(&[target.to_string()])?,
            }
        }
        let r = if self.op == Op::Copy {
            let new_name = proton::cli_name(&name);
            let mut args = vec!["filesystem", "copy", "-j"];
            if name != proton::base(src) {
                args.extend(["-n", &new_name]);
            }
            let (s, p) = (proton::cli_path(src), proton::cli_path(&parent));
            args.extend(["--", s.as_str(), p.as_str()]);
            proton::run(&args).and_then(|out| proton::failed_items(&out))
        } else {
            proton::rename(src, &proton::join(&parent, &name))
        };
        proton::forget(&parent);
        proton::forget(&proton::parent(src));
        r.map(|_| true)
    }
}

/// `rel` below `src`; `src` itself when it is empty.
fn at_rel(src: &Path, rel: &str) -> PathBuf {
    if rel.is_empty() { src.to_path_buf() } else { src.join(rel) }
}

/// Plans the upload of `src` without the files in `held`: what holds none of them goes as it
/// is, a folder that does is taken apart.
fn take_apart(t: &mut Transfer, src: &Path, parent: String, name: String, rel: &str, held: &Held, plan: &mut Vec<(PathBuf, String, String)>) {
    if held.contains_key(rel) {
        return;
    }
    let below = format!("{rel}/");
    if !rel.is_empty() && !held.keys().any(|h| h.starts_with(&below)) {
        return plan.push((src.to_path_buf(), parent, name));
    }
    let at = proton::join(&parent, &name);
    let children = fs::read_dir(src).and_then(|d| d.collect::<io::Result<Vec<_>>>());
    let mut children = match children {
        Ok(c) => c,
        Err(e) => {
            return t.note(src.to_string_lossy().into_owned(), proton::url(&at), "failed", 0, Some(e.to_string()));
        }
    };
    children.sort_by_key(|c| c.file_name());
    for c in children {
        let name = c.file_name().to_string_lossy().into_owned();
        let rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if c.file_type().is_ok_and(|k| k.is_dir() || k.is_file()) {
            take_apart(t, &c.path(), at.clone(), name, &rel, held, plan);
        } else {
            let shown = proton::url(&proton::join(&at, &name));
            t.note(c.path().to_string_lossy().into_owned(), shown, "skipped", 0, Some("not a regular file (a link, pipe or device); not uploaded".into()));
        }
    }
}

/// A copy of `src` under the new name at `to` for uploading: hard links where possible.
fn stage_copy(src: &Path, to: &Path) -> io::Result<PathBuf> {
    for e in walkdir::WalkDir::new(src).into_iter() {
        let e = e.map_err(io::Error::other)?;
        let rel = e.path().strip_prefix(src).unwrap_or(Path::new(""));
        let out = if rel.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rel) };
        if e.file_type().is_dir() {
            fs::create_dir_all(&out)?;
        } else if e.file_type().is_file() {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p)?;
            }
            if fs::hard_link(e.path(), &out).is_err() {
                fs::copy(e.path(), &out)?;
                if let Ok(m) = e.metadata() {
                    set_mtime(&out, m.mtime());
                }
            }
        }
    }
    Ok(to.to_path_buf())
}

/// After a move to Drive: removes the originals that arrived, and folders left empty by that.
fn remove_arrived(t: &mut Transfer, src: &Path, arrived: &[PathBuf]) {
    if arrived.is_empty() {
        return;
    }
    t.step("removing", &src.to_string_lossy(), 0);
    for f in arrived {
        if let Err(e) = fs::remove_file(f) {
            let p = f.to_string_lossy().into_owned();
            t.note(p.clone(), p, "failed", 0, Some(format!("uploaded, but the original couldn't be removed: {e}")));
        }
    }
    if src.is_dir() {
        let mut dirs: Vec<PathBuf> = walkdir::WalkDir::new(src).into_iter().flatten().filter(|e| e.file_type().is_dir()).map(|e| e.into_path()).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in dirs {
            let _ = fs::remove_dir(d); // only empty ones go
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::Mutex;

    /// A fake Drive (src/testdata/fake-proton-drive) in a folder of its own, and a folder here.
    struct Fake {
        base: PathBuf,
        drive: PathBuf,
        here: PathBuf,
    }

    impl Fake {
        fn new(name: &str, env: &[(&str, &str)]) -> Fake {
            let base = std::env::temp_dir().join(format!("qommander-proton-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let (drive, here) = (base.join("drive"), base.join("here"));
            for d in ["my-files", "shared-with-me", ".trash"] {
                fs::create_dir_all(drive.join(d)).unwrap();
            }
            fs::create_dir_all(&here).unwrap();
            let cli = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/testdata/fake-proton-drive");
            let mut vars = vec![("FAKE_PROTON_ROOT".to_string(), drive.to_string_lossy().into_owned())];
            vars.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            proton::set_test_cli(Some((cli, vars)));
            Fake { base, drive, here }
        }

        /// A file on Drive (under my-files) or here, with an old modification time.
        fn put(&self, at: &Path, rel: &str, data: &[u8]) -> PathBuf {
            let p = at.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, data).unwrap();
            set_mtime(&p, 1_600_000_000 + data.len() as i64);
            p
        }

        fn mine(&self) -> PathBuf {
            self.drive.join("my-files")
        }

        fn scratch_left(&self) -> Vec<PathBuf> {
            walkdir::WalkDir::new(&self.base)
                .into_iter()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(".qommander-proton"))
                .map(|e| e.into_path())
                .collect()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            proton::set_test_cli(None);
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[derive(Default)]
    struct Log {
        /// (status, src, dst, error)
        files: Vec<(String, String, String, String)>,
        /// (phase, done bytes, total bytes)
        progress: Vec<(String, u64, u64)>,
        states: Vec<String>,
    }

    impl Log {
        fn status_of(&self, name: &str) -> Vec<String> {
            self.files.iter().filter(|f| f.1.ends_with(&format!("/{name}"))).map(|f| f.0.clone()).collect()
        }
    }

    fn go(op: Op, conflict: Conflict, verify: Option<Algo>, work: &[(String, Option<String>)], dest: &str, ctl: Arc<Control>) -> Log {
        let log = Arc::new(Mutex::new(Log::default()));
        let sink = log.clone();
        let mut t = Transfer::new(1, Op::Move, conflict, verify.map(|_| Algo::Sha1), ctl.clone(), Box::new(move |p| {
            let v = serde_json::to_value(p).unwrap();
            let mut l = sink.lock().unwrap();
            let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
            l.states.push(s(&v, "state"));
            l.progress.push((s(&v, "phase"), v["doneBytes"].as_u64().unwrap(), v["totalBytes"].as_u64().unwrap()));
            for f in v["files"].as_array().unwrap() {
                l.files.push((s(f, "status"), s(f, "src"), s(f, "dst"), s(f, "error")));
            }
        }));
        // Each job its own id, as in the app: the upload's staging folder is named after it.
        static JOB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        run(&mut t, &ctl, id, op, conflict, verify, work.to_vec(), dest.into(), &mut || {});
        drop(t);
        Arc::try_unwrap(log).ok().unwrap().into_inner().unwrap()
    }

    fn one(src: impl Into<String>) -> Vec<(String, Option<String>)> {
        vec![(src.into(), None)]
    }

    fn here(f: &Fake) -> String {
        f.here.to_string_lossy().into_owned()
    }

    fn mtime(p: &Path) -> i64 {
        fs::metadata(p).unwrap().mtime()
    }

    #[test]
    fn download_keeps_times_checks_sums_and_skips_docs() {
        let f = Fake::new("down", &[]);
        let a = f.put(&f.mine(), "proj/a.txt", b"hello");
        f.put(&f.mine(), "proj/sub/b.bin", &[7; 300_000]);
        f.put(&f.mine(), "proj/notes.pdoc", b"doc");
        let log = go(Op::Copy, Conflict::Older, Some(Algo::Sha1), &one("proton:/my-files/proj"), &here(&f), Arc::default());
        let got = f.here.join("proj");
        assert_eq!(fs::read(got.join("a.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(got.join("sub/b.bin")).unwrap(), vec![7; 300_000]);
        assert_eq!(mtime(&got.join("a.txt")), mtime(&a), "the time on Drive, not the download's");
        assert!(!got.join("notes.pdoc").exists());
        assert_eq!(log.status_of("notes.pdoc"), ["skipped"]);
        assert!(log.files.iter().any(|f| f.0 == "verified" && f.1 == "proton:/my-files/proj"), "{:?}", log.files);
        assert!(log.files.iter().all(|f| f.0 != "failed"), "{:?}", log.files);
        assert!(f.scratch_left().is_empty());
        assert!(a.exists(), "a copy leaves Drive alone");
        assert!(log.files.iter().all(|f| !f.1.contains(".qommander-proton")), "scratch paths never show: {:?}", log.files);
    }

    #[test]
    fn download_that_differs_from_drives_checksum_is_not_kept() {
        let f = Fake::new("corrupt", &[("FAKE_PROTON_CORRUPT", "b.bin")]);
        f.put(&f.mine(), "proj/a.txt", b"hello");
        f.put(&f.mine(), "proj/b.bin", &[1; 1000]);
        let log = go(Op::Copy, Conflict::Older, Some(Algo::Sha1), &one("proton:/my-files/proj"), &here(&f), Arc::default());
        assert!(f.here.join("proj/a.txt").exists());
        assert!(!f.here.join("proj/b.bin").exists());
        assert_eq!(log.status_of("b.bin"), ["failed"]);
        assert!(log.files.iter().any(|x| x.3.contains("checksum")));
        // Without verification the damage would go unnoticed, so this is what Verify is for.
        assert!(f.scratch_left().is_empty());
    }

    #[test]
    fn moving_from_drive_trashes_only_what_arrived() {
        let f = Fake::new("move-down", &[("FAKE_PROTON_FAIL", "b.bin")]);
        let a = f.put(&f.mine(), "proj/a.txt", b"hello");
        let b = f.put(&f.mine(), "proj/b.bin", b"bbb");
        let doc = f.put(&f.mine(), "proj/notes.pdoc", b"doc");
        let whole = f.put(&f.mine(), "other/c.txt", b"c");
        let work = vec![("proton:/my-files/proj".to_string(), None), ("proton:/my-files/other".to_string(), None)];
        let log = go(Op::Move, Conflict::Older, None, &work, &here(&f), Arc::default());
        assert!(f.here.join("proj/a.txt").exists() && f.here.join("other/c.txt").exists());
        assert!(!a.exists() && f.drive.join(".trash/a.txt").exists(), "what arrived goes to Drive's trash");
        assert!(b.exists(), "a file that failed stays on Drive");
        assert!(doc.exists(), "a Proton Doc can't be downloaded, so it stays");
        assert!(!whole.parent().unwrap().exists() && f.drive.join(".trash/other/c.txt").exists(), "a whole folder goes at once");
        assert_eq!(log.status_of("b.bin"), ["failed"]);
        assert!(log.files.iter().any(|x| x.3.contains("server error")), "the program's reason: {:?}", log.files);
    }

    #[test]
    fn stopped_download_leaves_nothing() {
        let f = Fake::new("cancel-down", &[("FAKE_PROTON_SLOW", "0.01")]);
        f.put(&f.mine(), "big.bin", &[3; 4 << 20]);
        let ctl: Arc<Control> = Arc::default();
        let stopper = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            stopper.cancel();
        });
        let log = go(Op::Move, Conflict::Older, None, &one("proton:/my-files/big.bin"), &here(&f), ctl);
        t.join().unwrap();
        assert!(!f.here.join("big.bin").exists(), "no partial file under the real name");
        assert!(f.scratch_left().is_empty());
        assert!(f.mine().join("big.bin").exists(), "a stopped move keeps the original");
        assert_eq!(log.states.last().map(String::as_str), Some("cancelled"));
        assert!(log.progress.iter().any(|p| p.0 == "downloading" && p.1 > 0 && p.1 < p.2), "progress while downloading");
    }

    #[test]
    fn download_ignores_what_a_crash_left_behind() {
        for op in [Op::Copy, Op::Move] {
            let f = Fake::new(&format!("leftover-{op:?}"), &[]);
            f.put(&f.mine(), "a.txt", b"current content");
            // The job numbers start over with each start of the program.
            let old = f.put(&f.here, ".qommander-proton-7/0/a.txt", b"left by a crash");
            go(op, Conflict::Older, None, &one("proton:/my-files/a.txt"), &here(&f), Arc::default());
            assert_eq!(fs::read(f.here.join("a.txt")).unwrap(), b"current content", "{op:?}");
            assert!(old.exists(), "not this job's, so not removed");
        }
    }

    #[test]
    fn download_conflicts_and_new_names() {
        let f = Fake::new("down-conflict", &[]);
        f.put(&f.mine(), "a.txt", b"from drive");
        let mine = f.put(&f.here, "a.txt", b"mine, newer");
        set_mtime(&mine, 1_900_000_000);
        go(Op::Copy, Conflict::Older, None, &one("proton:/my-files/a.txt"), &here(&f), Arc::default());
        assert_eq!(fs::read(&mine).unwrap(), b"mine, newer", "Overwrite older keeps a newer file");
        go(Op::Copy, Conflict::Rename, None, &one("proton:/my-files/a.txt"), &here(&f), Arc::default());
        assert_eq!(fs::read(f.here.join("a (1).txt")).unwrap(), b"from drive");
        // A retry (explicit target), under another name.
        let target = f.here.join("renamed.txt").to_string_lossy().into_owned();
        let work = vec![("proton:/my-files/a.txt".to_string(), Some(target.clone()))];
        go(Op::Copy, Conflict::Older, None, &work, "", Arc::default());
        assert_eq!(fs::read(&target).unwrap(), b"from drive");
        assert!(f.scratch_left().is_empty());
    }

    #[test]
    fn upload_keeps_times_and_reports_progress() {
        let f = Fake::new("up", &[("FAKE_PROTON_SLOW", "0.03")]);
        let x = f.put(&f.here, "up/x.txt", b"x");
        f.put(&f.here, "up/deep/y.bin", &[9; 1 << 20]);
        let log = go(Op::Copy, Conflict::Older, Some(Algo::Sha1), &one(f.here.join("up").to_string_lossy()), "proton:/my-files", Arc::default());
        let on = f.mine().join("up");
        assert_eq!(fs::read(on.join("deep/y.bin")).unwrap(), vec![9; 1 << 20]);
        assert_eq!(mtime(&on.join("x.txt")), mtime(&x));
        assert_eq!(log.status_of("x.txt"), ["verified"]);
        assert_eq!(log.status_of("y.bin"), ["verified"]);
        assert!(x.exists(), "a copy keeps the originals");
        let upl: Vec<_> = log.progress.iter().filter(|p| p.0 == "uploading").collect();
        assert!(upl.iter().any(|p| p.1 > 0 && p.1 < p.2), "progress read from the program's terminal output: {upl:?}");
        assert!(log.files.iter().any(|f| f.2 == "proton:/my-files/up/deep/y.bin"));
    }

    #[test]
    fn names_with_backslashes_and_division_slashes_go_both_ways() {
        // "∕" (U+2215) is also how a "/" in a Drive name is shown, and the program reads "\\"
        // as an escape: such nodes are addressed by their uid.
        let f = Fake::new("odd-names", &[]);
        let x = f.put(&f.here, "a\u{2215}b/c\\d.txt", b"odd");
        let dir = f.here.join("a\u{2215}b").to_string_lossy().into_owned();
        let log = go(Op::Move, Conflict::Older, Some(Algo::Sha1), &one(&dir), "proton:/my-files", Arc::default());
        assert_eq!(log.status_of("c\\d.txt"), ["verified"], "{:?}", log.files);
        assert_eq!(fs::read(f.mine().join("a\u{2215}b/c\\d.txt")).unwrap(), b"odd");
        assert!(!x.exists(), "it arrived, so the original went");
        let on = "proton:/my-files/a\u{2215}b";
        let back = f.base.join("back");
        fs::create_dir_all(&back).unwrap();
        let log = go(Op::Copy, Conflict::Older, Some(Algo::Sha1), &one(on), &back.to_string_lossy(), Arc::default());
        assert!(log.files.iter().all(|f| f.0 != "failed"), "{:?}", log.files);
        assert_eq!(fs::read(back.join("a\u{2215}b/c\\d.txt")).unwrap(), b"odd");
        proton::trash(&["/my-files/a\u{2215}b/c\\d.txt".to_string()]).unwrap();
        assert!(f.drive.join(".trash/c\\d.txt").exists());
    }

    #[test]
    fn moving_to_drive_keeps_the_originals_that_failed() {
        let f = Fake::new("move-up", &[("FAKE_PROTON_FAIL", "y.bin")]);
        let x = f.put(&f.here, "up/x.txt", b"x");
        let y = f.put(&f.here, "up/deep/y.bin", b"yyy");
        let log = go(Op::Move, Conflict::Older, None, &one(f.here.join("up").to_string_lossy()), "proton:/my-files", Arc::default());
        assert!(!x.exists(), "it arrived, so it went");
        assert!(y.exists(), "it didn't arrive, so it stays");
        assert_eq!(log.status_of("y.bin"), ["failed"]);
        assert_eq!(log.status_of("x.txt"), ["done"]);
    }

    #[test]
    fn upload_conflicts() {
        let f = Fake::new("up-conflict", &[]);
        f.put(&f.mine(), "x.txt", b"on drive");
        let x = f.put(&f.here, "x.txt", b"mine!");
        let log = go(Op::Copy, Conflict::Skip, None, &one(x.to_string_lossy()), "proton:/my-files", Arc::default());
        assert_eq!(fs::read(f.mine().join("x.txt")).unwrap(), b"on drive");
        assert_eq!(log.status_of("x.txt"), ["skipped"]);
        let log = go(Op::Copy, Conflict::Rename, None, &one(x.to_string_lossy()), "proton:/my-files", Arc::default());
        assert_eq!(fs::read(f.mine().join("x (1).txt")).unwrap(), b"mine!");
        assert!(log.files.iter().any(|f| f.0 == "done" && f.2 == "proton:/my-files/x (1).txt"), "{:?}", log.files);
        // "Keep both" for a file whose content is there already: Drive skips it, which is right.
        let same = f.put(&f.here, "same/x (1).txt", b"mine!");
        let log = go(Op::Copy, Conflict::Rename, None, &one(same.to_string_lossy()), "proton:/my-files", Arc::default());
        assert_eq!(log.status_of("x (1).txt"), ["complete"], "{:?}", log.files);
        assert!(!f.mine().join("x (1) (1).txt").exists());
        let log = go(Op::Copy, Conflict::Overwrite, None, &one(x.to_string_lossy()), "proton:/my-files", Arc::default());
        assert_eq!(fs::read(f.mine().join("x.txt")).unwrap(), b"mine!", "a new revision");
        assert_eq!(log.status_of("x.txt"), ["done"]);
        // Under a new name (a retry, or a name typed in the copy dialog).
        let work = vec![(x.to_string_lossy().into_owned(), Some("proton:/my-files/other name.txt".to_string()))];
        go(Op::Copy, Conflict::Older, None, &work, "", Arc::default());
        assert_eq!(fs::read(f.mine().join("other name.txt")).unwrap(), b"mine!");
        assert!(x.exists());
    }

    #[test]
    fn upload_replaces_only_what_the_rule_allows() {
        for (op, rule) in [(Op::Copy, Conflict::Older), (Op::Move, Conflict::Older), (Op::Copy, Conflict::Different), (Op::Move, Conflict::Different)] {
            let what = format!("{op:?} {rule:?}");
            let f = Fake::new(&format!("up-rule-{op:?}-{rule:?}"), &[]);
            let at = |root: &Path, rel: &str, data: &[u8], time: i64| {
                let p = f.put(root, rel, data);
                set_mtime(&p, time);
                p
            };
            // On Drive: a newer file, an older one, one that is the same, and one that only looks it.
            at(&f.mine(), "proj/newer.txt", b"newer, on Drive", 1_900_000_000);
            at(&f.mine(), "proj/older.txt", b"older, on Drive", 1_500_000_000);
            at(&f.mine(), "proj/sub/same.txt", b"same", 1_700_000_000);
            at(&f.mine(), "proj/sub/alike.txt", b"drive", 1_700_000_000);
            let newer = at(&f.here, "proj/newer.txt", b"from here", 1_700_000_000);
            let older = at(&f.here, "proj/older.txt", b"from here", 1_700_000_000);
            let same = at(&f.here, "proj/sub/same.txt", b"same", 1_700_000_000);
            let alike = at(&f.here, "proj/sub/alike.txt", b"local", 1_700_000_000);
            let fresh = at(&f.here, "proj/sub/fresh.txt", b"new", 1_700_000_000);
            let log = go(op, rule, None, &one(f.here.join("proj").to_string_lossy()), "proton:/my-files", Arc::default());
            let drive = |rel: &str| fs::read_to_string(f.mine().join("proj").join(rel)).unwrap();
            let newer_replaced = rule == Conflict::Different;
            assert_eq!(drive("newer.txt"), if newer_replaced { "from here" } else { "newer, on Drive" }, "{what}");
            assert_eq!(drive("older.txt"), "from here", "{what}");
            assert_eq!(drive("sub/alike.txt"), "drive", "{what}");
            assert_eq!(drive("sub/fresh.txt"), "new", "{what}");
            assert!(!f.mine().join("proj (1)").exists() && !f.mine().join("proj/proj").exists(), "{what}");
            assert_eq!(log.status_of("alike.txt"), ["skipped"], "{what}: {:?}", log.files);
            assert_eq!(log.status_of("newer.txt"), [if newer_replaced { "done" } else { "skipped" }], "{what}: {:?}", log.files);
            assert!(log.files.iter().all(|f| f.0 != "failed"), "{what}: {:?}", log.files);
            let moved = op == Op::Move;
            // A move takes what is on Drive now, and nothing else.
            assert_eq!(!older.exists() && !fresh.exists() && !same.exists(), moved, "{what}");
            assert_eq!(!newer.exists(), moved && newer_replaced, "{what}");
            assert!(alike.exists(), "{what}: Drive has other content");
        }
        // A single file, with nothing left to upload.
        let f = Fake::new("up-rule-one", &[]);
        let d = f.put(&f.mine(), "a.txt", b"NEWER ON DRIVE");
        set_mtime(&d, 1_900_000_000);
        let x = f.put(&f.here, "a.txt", b"old, from here");
        let log = go(Op::Move, Conflict::Older, None, &one(x.to_string_lossy()), "proton:/my-files", Arc::default());
        assert_eq!(fs::read(&d).unwrap(), b"NEWER ON DRIVE");
        assert_eq!(log.status_of("a.txt"), ["skipped"]);
        assert!(x.exists());
        assert_eq!(log.states.last().map(String::as_str), Some("done"));
    }

    #[test]
    fn stopped_upload_leaves_nothing_on_drive() {
        let f = Fake::new("cancel-up", &[("FAKE_PROTON_SLOW", "0.02")]);
        let big = f.put(&f.here, "big.bin", &[5; 8 << 20]);
        let ctl: Arc<Control> = Arc::default();
        let stopper = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            stopper.cancel();
        });
        let log = go(Op::Move, Conflict::Older, None, &one(big.to_string_lossy()), "proton:/my-files", ctl);
        t.join().unwrap();
        assert!(big.exists(), "a stopped move keeps the original");
        assert!(!f.mine().join("big.bin").exists());
        assert_eq!(log.states.last().map(String::as_str), Some("cancelled"));
        assert!(proton::cli().is_some());
        assert!(f.scratch_left().is_empty());
    }

    #[test]
    fn within_drive() {
        let f = Fake::new("within", &[]);
        f.put(&f.mine(), "a.txt", b"a");
        f.put(&f.mine(), "dir/b.txt", b"b");
        fs::create_dir_all(f.mine().join("into")).unwrap();
        go(Op::Copy, Conflict::Older, None, &one("proton:/my-files/a.txt"), "proton:/my-files/into", Arc::default());
        assert!(f.mine().join("into/a.txt").exists() && f.mine().join("a.txt").exists());
        let log = go(Op::Copy, Conflict::Skip, None, &one("proton:/my-files/a.txt"), "proton:/my-files/into", Arc::default());
        assert_eq!(log.status_of("a.txt"), ["skipped"]);
        go(Op::Copy, Conflict::Rename, None, &one("proton:/my-files/a.txt"), "proton:/my-files/into", Arc::default());
        assert!(f.mine().join("into/a (1).txt").exists());
        go(Op::Move, Conflict::Older, None, &one("proton:/my-files/dir"), "proton:/my-files/into", Arc::default());
        assert!(f.mine().join("into/dir/b.txt").exists() && !f.mine().join("dir").exists());
        let log = go(Op::Move, Conflict::Older, None, &one("proton:/my-files/into"), "proton:/my-files/into/dir", Arc::default());
        assert!(log.files.iter().any(|f| f.3.contains("into itself")));
        // Overwrite: the file there goes to Drive's trash first.
        f.put(&f.mine(), "c.txt", b"new");
        f.put(&f.mine(), "into/c.txt", b"old");
        go(Op::Copy, Conflict::Overwrite, None, &one("proton:/my-files/c.txt"), "proton:/my-files/into", Arc::default());
        assert_eq!(fs::read(f.mine().join("into/c.txt")).unwrap(), b"new");
        assert_eq!(fs::read(f.drive.join(".trash/c.txt")).unwrap(), b"old");
    }

    /// Against the real Drive, in a new folder below $QOMMANDER_TEST_PROTON (a Drive path such
    /// as /my-files/Temp/qommander-test), which it moves to Drive's trash at the end. Skipped
    /// when that isn't set.
    #[test]
    fn live() {
        let Ok(root) = std::env::var("QOMMANDER_TEST_PROTON") else { return };
        assert!(proton::cli().is_some(), "QOMMANDER_TEST_PROTON is set, but proton-drive isn't installed");
        let base = proton::join(&root, &format!("live-{}", std::process::id()));
        proton::make_dir(&base).unwrap();
        let here = std::env::temp_dir().join(format!("qommander-proton-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&here);
        let put = |rel: &str, data: &[u8]| {
            let p = here.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, data).unwrap();
            set_mtime(&p, 1_700_000_000);
            p
        };
        let a = put("up/a.txt", b"hello from qommander");
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        put("up/sub/b.bin", &big);
        let c = put("c.txt", b"moved");
        let url = |p: &str| proton::url(p);
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let check = |log: &Log, want: &str| assert!(log.files.iter().all(|f| f.0 == want), "{want}: {:?}", log.files);

        let log = go(Op::Copy, Conflict::Older, Some(Algo::Sha1), &one(s(&here.join("up"))), &url(&base), Arc::default());
        check(&log, "verified");
        assert_eq!(log.files.len(), 2);

        let back = here.join("back");
        fs::create_dir_all(&back).unwrap();
        let log = go(Op::Copy, Conflict::Older, Some(Algo::Sha1), &one(url(&proton::join(&base, "up"))), &s(&back), Arc::default());
        assert!(log.files.iter().all(|f| f.0 == "verified"), "{:?}", log.files);
        assert_eq!(fs::read(back.join("up/sub/b.bin")).unwrap(), big);
        assert_eq!(mtime(&back.join("up/a.txt")), mtime(&a), "the time is kept both ways");

        // Within Drive, then a new revision, then "keep both".
        let log = go(Op::Copy, Conflict::Older, None, &[(url(&proton::join(&base, "up/a.txt")), Some(url(&proton::join(&base, "copied.txt"))))], "", Arc::default());
        check(&log, "done");
        fs::write(&a, b"changed").unwrap();
        let log = go(Op::Copy, Conflict::Older, None, &one(s(&a)), &url(&proton::join(&base, "up")), Arc::default());
        check(&log, "done");
        let log = go(Op::Copy, Conflict::Rename, None, &one(s(&a)), &url(&proton::join(&base, "up")), Arc::default());
        check(&log, "complete"); // the same content is there already, so Drive skips it
        fs::write(&a, b"changed again").unwrap();
        let log = go(Op::Copy, Conflict::Rename, None, &one(s(&a)), &url(&proton::join(&base, "up")), Arc::default());
        assert!(log.files.iter().any(|f| f.0 == "done" && f.2.ends_with("/up/a (1).txt")), "{:?}", log.files);
        proton::rename(&proton::join(&base, "copied.txt"), &proton::join(&base, "renamed.txt")).unwrap();
        assert!(proton::stat(&proton::join(&base, "renamed.txt")).unwrap().is_some());

        // A move up removes the original; a move down trashes it on Drive.
        let log = go(Op::Move, Conflict::Older, None, &one(s(&c)), &url(&base), Arc::default());
        check(&log, "done");
        assert!(!c.exists());
        let log = go(Op::Move, Conflict::Older, None, &one(url(&proton::join(&base, "c.txt"))), &s(&here), Arc::default());
        assert!(log.files.iter().all(|f| f.0 == "done"), "{:?}", log.files);
        assert_eq!(fs::read(&c).unwrap(), b"moved");
        proton::forget_all();
        assert!(proton::stat(&proton::join(&base, "c.txt")).unwrap().is_none(), "moved to Drive's trash");

        proton::trash(&[base]).unwrap();
        let _ = fs::remove_dir_all(&here);
    }

    #[test]
    fn signed_out_and_refused() {
        let f = Fake::new("signed-out", &[("FAKE_PROTON_SIGNED_OUT", "1")]);
        let e = proton::list("/my-files").unwrap_err();
        assert!(e.to_string().starts_with(proton::SIGNED_OUT), "{e}");
        let log = go(Op::Copy, Conflict::Older, None, &one("proton:/my-files/a"), "sftp://me@host/tmp", Arc::default());
        assert!(log.files.iter().any(|x| x.0 == "failed" && x.3.contains("this computer only")), "{:?}", log.files);
        drop(f);
    }

    #[test]
    fn reads_progress() {
        let mut m = Meter::default();
        for l in ["ℹ Uploaded 0 | Queued 2", "⠸ 50.00% a.bin (2.00 MiB)", "⠸ 10.00% b.bin (1.00 KiB)", "ℹ Uploaded 0 | Queued 2"] {
            m.line(l);
        }
        assert_eq!(m.bytes(), (1 << 20) + 102);
        for l in ["⠼ 20.00% b.bin (1.00 KiB)", "ℹ Uploaded 1 | Queued 1"] {
            m.line(l);
        }
        assert_eq!(m.bytes(), (2 << 20) + 204, "a.bin is done once it is no longer shown");
        m.line("Error: Quota exceeded");
        m.line("Transfer summary:");
        assert_eq!(m.last_words().as_deref(), Some("Error: Quota exceeded"));
        assert_eq!(parse_size("264.66 MiB"), Some((264.66 * 1048576.0) as u64));
        assert_eq!(parse_size("12 B"), Some(12));
        assert_eq!(parse_size("lots"), None);
    }

    /// D4: Drive's names never lead outside the scratch folder.
    #[test]
    fn names_stay_inside_the_scratch_folder() {
        let base = Path::new("/tmp/scratch/0/item");
        for ok in ["", "a.txt", "sub/b.bin", "x/..y", "...", "a b/c"] {
            assert!(inside(base, ok), "{ok:?}");
        }
        for bad in ["..", "../victim.txt", "t3/../../../victim.txt", "/etc/passwd"] {
            assert!(!inside(base, bad), "{bad:?}");
        }
    }

    #[test]
    fn names_copies_like_drive() {
        assert_eq!(numbered("a.txt", 1), "a (1).txt");
        assert_eq!(numbered("folder", 2), "folder (2)");
        assert_eq!(numbered(".hidden", 1), ".hidden (1)");
    }
}
