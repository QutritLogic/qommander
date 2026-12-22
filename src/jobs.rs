// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Job registry: the per-disk transfer queue plus pause/cancel control.
//! Searches register here too, so they can be cancelled.

use crate::archive;
use crate::fsops::expand;
use crate::hash::Algo;
use crate::sftp;
use crate::vfs::Fs;
use crate::transfer::{Conflict, Done, Op, Progress, Transfer};
use serde::Deserialize;
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use crate::bus::{AppHandle, Emitter, Manager, State};

/// Cancel and pause flags for one job. The condvar wakes a paused (or retry-sleeping)
/// worker when it is resumed or cancelled.
#[derive(Default)]
pub struct Control {
    cancel: AtomicBool,
    paused: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
}

impl Control {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        let _g = self.lock.lock().unwrap();
        self.cancel.store(true, Ordering::Relaxed);
        self.cv.notify_all();
    }

    pub fn set_paused(&self, paused: bool) {
        let _g = self.lock.lock().unwrap();
        self.paused.store(paused, Ordering::Relaxed);
        self.cv.notify_all();
    }

    pub fn wait_unpaused(&self) {
        let mut g = self.lock.lock().unwrap();
        while self.is_paused() && !self.cancelled() {
            g = self.cv.wait(g).unwrap();
        }
    }

    /// Sleeps unless cancelled first. Returns false if cancelled.
    pub fn sleep(&self, d: Duration) -> bool {
        let g = self.lock.lock().unwrap();
        let _ = self.cv.wait_timeout_while(g, d, |_| !self.cancelled()).unwrap();
        !self.cancelled()
    }
}

struct Entry {
    ctl: Arc<Control>,
    /// Block devices the job reads or writes; jobs sharing one run one at a time.
    devices: Vec<u64>,
    running: bool,
}

#[derive(Default)]
struct Queue {
    order: Vec<u64>,
    entries: HashMap<u64, Entry>,
}

#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    queue: Mutex<Queue>,
    cv: Condvar,
}

impl Jobs {
    pub fn register(&self, devices: Vec<u64>) -> (u64, Arc<Control>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let ctl = Arc::new(Control::default());
        let mut q = self.queue.lock().unwrap();
        q.order.push(id);
        q.entries.insert(id, Entry { ctl: ctl.clone(), devices, running: false });
        (id, ctl)
    }

    /// Blocks until no running job, and no job queued ahead, uses the same disk.
    pub fn wait_turn(&self, id: u64) {
        let mut q = self.queue.lock().unwrap();
        loop {
            let me = &q.entries[&id];
            let shares = |e: &Entry| e.devices.iter().any(|d| me.devices.contains(d));
            let pos = q.order.iter().position(|&o| o == id).unwrap();
            let blocked = q.entries.iter().any(|(&o, e)| o != id && e.running && shares(e))
                || q.order[..pos].iter().any(|o| !q.entries[o].running && shares(&q.entries[o]));
            if !blocked || me.ctl.cancelled() {
                q.entries.get_mut(&id).unwrap().running = true;
                return;
            }
            q = self.cv.wait(q).unwrap();
        }
    }

    pub fn finish(&self, id: u64) {
        let mut q = self.queue.lock().unwrap();
        q.order.retain(|&o| o != id);
        q.entries.remove(&id);
        self.cv.notify_all();
    }

    fn control(&self, id: u64) -> Option<Arc<Control>> {
        self.queue.lock().unwrap().entries.get(&id).map(|e| e.ctl.clone())
    }

    /// Moves a queued job `delta` places in the queue; returns the new order.
    fn reorder(&self, id: u64, delta: i64) -> Vec<u64> {
        let mut q = self.queue.lock().unwrap();
        if let Some(pos) = q.order.iter().position(|&o| o == id) {
            let to = (pos as i64 + delta).clamp(0, q.order.len() as i64 - 1) as usize;
            if !q.entries[&id].running {
                let item = q.order.remove(pos);
                q.order.insert(to, item);
            }
        }
        self.cv.notify_all();
        q.order.clone()
    }

    fn wake(&self) {
        let _q = self.queue.lock().unwrap();
        self.cv.notify_all();
    }
}

pub fn cancel_job(id: u64, jobs: State<Jobs>) {
    if let Some(ctl) = jobs.control(id) {
        ctl.cancel();
        jobs.wake();
    }
}

pub fn pause_job(id: u64, paused: bool, jobs: State<Jobs>) {
    if let Some(ctl) = jobs.control(id) {
        ctl.set_paused(paused);
    }
}

pub fn move_job(id: u64, delta: i64, jobs: State<Jobs>) -> Vec<u64> {
    jobs.reorder(id, delta)
}

/// Device id of `p`, or of its nearest existing ancestor.
pub(crate) fn device_of(p: &Path) -> Option<u64> {
    p.ancestors().find_map(|a| a.metadata().ok()).map(|m| m.dev())
}

#[derive(Deserialize)]
pub struct Pair {
    src: String,
    dst: String,
}

/// Starts a copy/move. Either `sources` + `dest` (a folder or, for one source,
/// a new name), or explicit `pairs` with exact targets, used to retry failures.
#[allow(clippy::too_many_arguments)]
pub fn start_transfer(
    app: AppHandle,
    jobs: State<Jobs>,
    op: Op,
    sources: Vec<String>,
    dest: String,
    conflict: Conflict,
    verify: Option<Algo>,
    pairs: Option<Vec<Pair>>,
) -> u64 {
    let all = || sources.iter().chain([&dest]).chain(pairs.iter().flatten().flat_map(|p| [&p.src, &p.dst]));
    if all().any(|s| crate::proton::is_proton(s)) {
        return spawn_proton(app, &jobs, op, sources, dest, conflict, verify, pairs);
    }
    let remote = all().any(|s| sftp::is_remote(s));
    if remote {
        return spawn_remote(app, &jobs, op, sources, dest, conflict, verify, pairs);
    }
    // Copying out of an archive: extract, then move into place (archives are read-only).
    // An archive file itself exists on disk and is copied like any other file.
    if pairs.is_none()
        && let Some((arch, first)) = sources.first().map(|s| expand(s)).filter(|p| !p.exists()).and_then(|p| archive::split(&p))
    {
        let inners: Vec<String> = sources.iter().filter_map(|s| archive::split(&expand(s)).map(|(_, i)| i)).collect();
        let base = first.rsplit_once('/').map(|(b, _)| b.to_string()).unwrap_or_default();
        return spawn_extract(app, &jobs, arch, inners, base, expand(&dest), conflict);
    }
    let work: Vec<(PathBuf, Option<PathBuf>)> = match pairs {
        Some(p) => p.into_iter().map(|p| (expand(&p.src), Some(expand(&p.dst)))).collect(),
        None => sources.iter().map(|s| (expand(s), None)).collect(),
    };
    let dest = expand(&dest);
    let mut devices: Vec<u64> = work
        .iter()
        .flat_map(|(s, d)| [device_of(s), d.as_deref().and_then(device_of)])
        .chain([device_of(&dest)])
        .flatten()
        .collect();
    devices.sort_unstable();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);

    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: &Progress| {
            let _ = progress_app.emit("job-progress", p);
        });
        let mut t = Transfer::new(id, op, conflict, verify, ctl, on_progress);
        t.measure(&work);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        t.run(work, dest);
        app.state::<Jobs>().finish(id);
        let _ = app.emit("job-done", Done::from(&t));
    });
    id
}

/// A copy or move to, from or within Proton Drive (see proton_jobs.rs). Drive has one queue,
/// as its program is slow to start and Drive limits how much one account does at once.
#[allow(clippy::too_many_arguments)]
fn spawn_proton(
    app: AppHandle,
    jobs: &Jobs,
    op: Op,
    sources: Vec<String>,
    dest: String,
    conflict: Conflict,
    verify: Option<Algo>,
    pairs: Option<Vec<Pair>>,
) -> u64 {
    let work: Vec<(String, Option<String>)> = match pairs {
        Some(p) => p.into_iter().map(|p| (p.src, Some(p.dst))).collect(),
        None => sources.into_iter().map(|s| (s, None)).collect(),
    };
    let drive_queue = proton_device();
    let mut devices: Vec<u64> = work
        .iter()
        .flat_map(|(s, d)| [Some(s), d.as_ref()])
        .flatten()
        .chain([&dest])
        .filter_map(|s| if crate::proton::is_proton(s) { Some(drive_queue) } else { device_of(&expand(s)) })
        .collect();
    devices.sort_unstable();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: &Progress| {
            let _ = progress_app.emit("job-progress", p);
        });
        // The engine's part of a download is a move out of the scratch folder.
        let mut t = Transfer::new(id, Op::Move, conflict, verify.map(|_| Algo::Sha1), ctl.clone(), on_progress);
        let turn_app = app.clone();
        crate::proton_jobs::run(&mut t, &ctl, id, op, conflict, verify, work, dest, &mut || turn_app.state::<Jobs>().wait_turn(id));
        app.state::<Jobs>().finish(id);
        let _ = app.emit("job-done", Done::from(&t));
    });
    id
}

fn proton_device() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "proton-drive".hash(&mut h);
    h.finish() | (1 << 63)
}

/// Held by every job thread: if the thread panics, its queue place is given up (jobs waiting
/// for the same disk would wait forever otherwise) and the page hears that the job ended.
pub(crate) struct Slot {
    app: AppHandle,
    id: u64,
    /// Whether the page shows the job as a copy job (job-done), or it has its own events.
    copy_job: bool,
}

impl Slot {
    pub(crate) fn new(app: &AppHandle, id: u64, copy_job: bool) -> Slot {
        Slot { app: app.clone(), id, copy_job }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if thread::panicking() {
            self.app.state::<Jobs>().finish(self.id);
            if self.copy_job {
                let _ = self.app.emit("job-done", Done::crashed(self.id));
            }
        }
    }
}

/// A queue id for a server, apart from local device numbers.
fn server_device(site: &sftp::Site) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    site.hash(&mut h);
    h.finish() | (1 << 63)
}

/// Where a path is: this computer (expanded) or a server, with the server's own path.
fn locate(s: &str) -> (Option<sftp::Site>, PathBuf) {
    match sftp::parse(s) {
        Some((site, path)) => (Some(site), PathBuf::from(path)),
        None => (None, expand(s)),
    }
}

/// A copy or move from or to a server. All sources are in one place and all targets in one.
#[allow(clippy::too_many_arguments)]
fn spawn_remote(
    app: AppHandle,
    jobs: &Jobs,
    op: Op,
    sources: Vec<String>,
    dest: String,
    conflict: Conflict,
    verify: Option<Algo>,
    pairs: Option<Vec<Pair>>,
) -> u64 {
    let (srcs, dsts): (Vec<String>, Vec<Option<String>>) = match pairs {
        Some(p) => p.into_iter().map(|p| (p.src, Some(p.dst))).unzip(),
        None => (sources.clone(), sources.iter().map(|_| None).collect()),
    };
    let src_site = srcs.first().and_then(|s| locate(s).0);
    let dst_site = dsts.iter().flatten().next().map_or_else(|| locate(&dest).0, |d| locate(d).0);
    let device = |site: &Option<sftp::Site>, p: &Path| site.as_ref().map(server_device).or_else(|| device_of(p));
    let mut devices: Vec<u64> = srcs
        .iter()
        .map(|s| device(&src_site, &locate(s).1))
        .chain([device(&dst_site, &locate(&dest).1)])
        .flatten()
        .collect();
    devices.sort_unstable();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: &Progress| {
            let _ = progress_app.emit("job-progress", p);
        });
        let mut t = Transfer::new(id, op, conflict, verify, ctl, on_progress);
        // Connect (or reconnect) now; the panel showing the server was connected moments ago.
        let fs_for = |site: &Option<sftp::Site>| -> Result<(Fs, Option<Arc<sftp::Conn>>), String> {
            match site {
                None => Ok((Fs::Local, None)),
                Some(s) => sftp::conn(s).map(|c| (Fs::Remote(c.clone()), Some(c))).map_err(|e| e.to_string()),
            }
        };
        let ends = fs_for(&src_site).and_then(|a| fs_for(&dst_site).map(|b| (a, b)));
        let ((src_fs, src_conn), (dst_fs, dst_conn)) = match ends {
            Ok(e) => e,
            Err(e) => {
                t.announce("queued");
                app.state::<Jobs>().wait_turn(id);
                t.finish_step(Path::new(&dest), Err(std::io::Error::other(e)));
                app.state::<Jobs>().finish(id);
                let _ = app.emit("job-done", Done::from(&t));
                return;
            }
        };
        // A server's own path, with ~ resolved; a local one expanded.
        let path = |conn: &Option<Arc<sftp::Conn>>, s: &str| -> PathBuf {
            let p = locate(s).1;
            conn.as_ref().map_or(p.clone(), |c| PathBuf::from(c.path(&p.to_string_lossy())))
        };
        let work: Vec<(PathBuf, Option<PathBuf>)> =
            srcs.iter().zip(&dsts).map(|(s, d)| (path(&src_conn, s), d.as_ref().map(|d| path(&dst_conn, d)))).collect();
        let dest = path(&dst_conn, &dest);
        t.set_fs(src_fs, dst_fs);
        t.measure(&work);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        // The connection may have dropped while the job waited its turn.
        t.refresh_fs();
        t.run(work, dest);
        app.state::<Jobs>().finish(id);
        let _ = app.emit("job-done", Done::from(&t));
    });
    id
}

/// Extracts `inners` (selected in the archive folder `base`) to `dest`. The files go to a
/// scratch folder inside `dest` first, then move into place, so the usual conflict handling
/// applies and the moves are instant renames on the same disk.
/// The work of an unpack job: extracts into a scratch folder next to `dest`, then moves the
/// result into place with the copy engine (which handles conflicts), so a stopped or failed
/// extraction leaves nothing half-done at the destination. `bytes` is what it will write.
pub(crate) fn extract_job(t: &mut Transfer, id: u64, arch: &Path, inners: &[String], base: &str, dest: &Path, bytes: u64) {
    // With several items or a folder as the target, the target folder may not exist yet.
    let scratch_parent = if inners.len() > 1 || dest.is_dir() { dest.to_path_buf() } else { dest.parent().map(Path::to_path_buf).unwrap_or(dest.to_path_buf()) };
    // A name no earlier run can have left (ids start at 1 again every launch), made new: what
    // is in it afterwards is this extraction's, nothing planted or left from a crash.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let scratch = scratch_parent.join(format!(".qommander-extract-{}-{id}-{nanos:08x}", std::process::id()));
    let room = crate::space::volume(&scratch_parent).map_or(Ok(()), |v| {
        let short = crate::space::Shortfall { needed: bytes, free: v.free };
        if bytes > v.free { Err(std::io::Error::new(std::io::ErrorKind::StorageFull, short.to_string())) } else { Ok(()) }
    });
    let result = room
        .and_then(|_| std::fs::create_dir_all(&scratch_parent))
        .and_then(|_| std::fs::create_dir(&scratch))
        .and_then(|_| archive::extract(arch, inners, base, &scratch, &mut |name, done| t.step("extracting", name, done)));
    match result {
        Ok(()) => {
            let work: Vec<(PathBuf, Option<PathBuf>)> =
                std::fs::read_dir(&scratch).map(|rd| rd.flatten().map(|e| (e.path(), None)).collect()).unwrap_or_default();
            t.restart_counts();
            t.run(work, dest.to_path_buf());
        }
        Err(e) => t.finish_step(arch, Err(e)),
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

fn spawn_extract(app: AppHandle, jobs: &Jobs, arch: PathBuf, inners: Vec<String>, base: String, dest: PathBuf, conflict: Conflict) -> u64 {
    let mut devices: Vec<u64> = [device_of(&arch), device_of(&dest)].into_iter().flatten().collect();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: &Progress| {
            let _ = progress_app.emit("job-progress", p);
        });
        let mut t = Transfer::new(id, Op::Move, conflict, None, ctl, on_progress);
        let (bytes, files) = archive::total_size(&arch, &inners).unwrap_or((0, 0));
        t.set_label("extract", bytes, files);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        extract_job(&mut t, id, &arch, &inners, &base, &dest, bytes);
        app.state::<Jobs>().finish(id);
        let _ = app.emit("job-done", Done::from(&t));
    });
    id
}

/// Unpacks whole archives into `dest` as one job. Each goes straight in when it holds a single
/// folder or file, otherwise into a new folder named after it (like Nemo's "Extract Here").
pub fn unpack_archives(app: AppHandle, jobs: State<Jobs>, archives: Vec<String>, dest: String, conflict: Conflict) -> u64 {
    let archives: Vec<PathBuf> = archives.iter().map(|a| expand(a)).collect();
    let dest = expand(&dest);
    let mut devices: Vec<u64> = archives.iter().chain([&dest]).filter_map(|p| device_of(p)).collect();
    devices.sort_unstable();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: &Progress| {
            let _ = progress_app.emit("job-progress", p);
        });
        let mut t = Transfer::new(id, Op::Move, conflict, None, ctl.clone(), on_progress);
        t.set_label("extract", 0, 0);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        unpack_job(&mut t, id, &ctl, &archives, &dest);
        app.state::<Jobs>().finish(id);
        let _ = app.emit("job-done", Done::from(&t));
    });
    id
}

/// The work of `unpack_archives`: counts them all first, so the progress is of the whole job,
/// then unpacks one after another. One that fails doesn't stop the rest.
pub(crate) fn unpack_job(t: &mut Transfer, id: u64, ctl: &Control, archives: &[PathBuf], dest: &Path) {
    let (mut sizes, mut bytes, mut files) = (Vec::new(), 0, 0);
    for arch in archives {
        if ctl.cancelled() {
            break;
        }
        let (b, n) = archive::total_size(arch, &[String::new()]).unwrap_or((0, 0));
        sizes.push(b);
        (bytes, files) = (bytes + b, files + n);
        t.set_label("extract", bytes, files);
        t.announce("scanning");
    }
    let mut before = 0;
    for (i, (arch, &size)) in archives.iter().zip(&sizes).enumerate() {
        if ctl.cancelled() {
            break;
        }
        t.next_part(before, i + 1 < sizes.len());
        before += size;
        match archive::top_level(arch) {
            Ok(top) => {
                let mut into = dest.to_path_buf();
                if top.len() > 1 {
                    let name = arch.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    into = into.join(archive::stem(&name));
                }
                extract_job(t, id, arch, &[String::new()], "", &into, size);
            }
            Err(e) => t.finish_step(arch, Err(e)),
        }
    }
}

/// Packs `sources` (from one folder) into the new archive `dest`.
pub fn pack_files(app: AppHandle, jobs: State<Jobs>, sources: Vec<String>, dest: String, format: archive::PackFormat) -> u64 {
    let sources: Vec<PathBuf> = sources.iter().map(|s| expand(s)).collect();
    let out = expand(&dest);
    let mut devices: Vec<u64> = sources.iter().chain([&out]).filter_map(|p| device_of(p)).collect();
    devices.sort_unstable();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: &Progress| {
            let _ = progress_app.emit("job-progress", p);
        });
        let mut t = Transfer::new(id, Op::Copy, Conflict::Skip, None, ctl.clone(), on_progress);
        // Counted with progress first (slow on big trees on USB drives), like a copy.
        let work: Vec<(PathBuf, Option<PathBuf>)> = sources.iter().map(|s| (s.clone(), None)).collect();
        t.measure(&work);
        let (bytes, files) = t.totals();
        t.set_label("pack", bytes, files);
        if ctl.cancelled() {
            t.announce("cancelled");
            app.state::<Jobs>().finish(id);
            let _ = app.emit("job-done", Done::from(&t));
            return;
        }
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        // Running from the start, not "queued" until the packer first reports.
        t.step("packing", "", 0);
        let result = archive::pack(&sources, &out, format, bytes, &mut |name, done| t.step("packing", name, done));
        t.finish_step(&out, result);
        app.state::<Jobs>().finish(id);
        let _ = app.emit("job-done", Done::from(&t));
    });
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn jobs_on_the_same_disk_wait_their_turn() {
        let jobs = Arc::new(Jobs::default());
        let (a, _) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![1, 3]);
        let (c, _) = jobs.register(vec![2]);
        jobs.wait_turn(a);
        jobs.wait_turn(c); // different disk: starts at once

        let (tx, rx) = mpsc::channel();
        let j = jobs.clone();
        thread::spawn(move || {
            j.wait_turn(b);
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "b must wait for a");
        jobs.finish(a);
        rx.recv_timeout(Duration::from_secs(2)).expect("b starts once a is done");
    }

    #[test]
    fn reordering_lets_a_later_job_go_first() {
        let jobs = Jobs::default();
        let (a, _) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![1]);
        assert_eq!(jobs.reorder(b, -1), vec![b, a]);
        jobs.wait_turn(b); // now first in line: does not block
    }

    #[test]
    fn cancelling_releases_a_queued_job() {
        let jobs = Arc::new(Jobs::default());
        let (a, _) = jobs.register(vec![1]);
        let (b, ctl) = jobs.register(vec![1]);
        jobs.wait_turn(a);
        let (tx, rx) = mpsc::channel();
        let j = jobs.clone();
        thread::spawn(move || {
            j.wait_turn(b);
            tx.send(()).unwrap();
        });
        ctl.cancel();
        jobs.wake();
        rx.recv_timeout(Duration::from_secs(2)).expect("cancelled job leaves the queue");
    }
}
