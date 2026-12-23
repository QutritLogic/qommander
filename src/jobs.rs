// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Job registry: the per-disk transfer queue plus pause/cancel control.
//! Searches register here too, so they can be cancelled.

use crate::archive;
use crate::fsops::expand;
use crate::hash::Algo;
use crate::sftp;
use crate::vfs::Fs;
use crate::transfer::{Clash, Conflict, Done, Op, Progress, Transfer};
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use crate::bus::{AppHandle, Event, Manager, State};

/// The rule for every file already there, and other rules for some of those asked about (by
/// their place in the list).
#[derive(Debug, Clone)]
pub struct Answer {
    pub all: Conflict,
    pub each: Vec<(usize, Conflict)>,
}

/// What the window is told when a job asks.
pub struct Question {
    pub id: u64,
    pub total: u64,
    pub clashes: Vec<Clash>,
}

/// Between counting and taking its turn: a job set to ask waits for the answer, out of the
/// others' way.
fn ask_first(app: &AppHandle, t: &mut Transfer, ctl: &Control, id: u64, work: &[(PathBuf, Option<PathBuf>)], dest: &Path) {
    if !t.asks() {
        return;
    }
    let (clashes, total) = t.clashes(work, dest);
    if total == 0 {
        // What turns up later is left alone.
        t.answer(Conflict::Skip, &[]);
        return;
    }
    let jobs = app.state::<Jobs>();
    jobs.set_asking(id, true);
    t.announce("asking");
    app.send(Event::JobAsk(Question { id, total, clashes }));
    if let Some(a) = ctl.wait_answer() {
        t.answer(a.all, &a.each);
    }
    jobs.set_asking(id, false);
}

/// Cancel and pause flags for one job. The condvar wakes a paused (or retry-sleeping)
/// worker when it is resumed or cancelled.
#[derive(Default)]
pub struct Control {
    cancel: AtomicBool,
    paused: AtomicBool,
    /// Put on hold by the queue: another job was moved ahead of it. Stops like a pause.
    held: AtomicBool,
    /// The file the user wants left out, as progress reports name it. Named, so a click that
    /// comes as that file finishes doesn't take the next one.
    skip: Mutex<Option<String>>,
    skip_asked: AtomicBool,
    /// What to do with files already there, once the user has said.
    answer: Mutex<Option<Answer>>,
    lock: Mutex<()>,
    cv: Condvar,
}

impl Control {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Whether the worker has to stop: paused by the user, or on hold.
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed) || self.held.load(Ordering::Relaxed)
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

    fn set_held(&self, held: bool) {
        let _g = self.lock.lock().unwrap();
        self.held.store(held, Ordering::Relaxed);
        self.cv.notify_all();
    }

    pub fn skip(&self, file: String) {
        let _g = self.lock.lock().unwrap();
        *self.skip.lock().unwrap() = Some(file);
        self.skip_asked.store(true, Ordering::Relaxed);
        self.cv.notify_all();
    }

    /// Whether `file` is to be left out.
    pub fn skips(&self, file: &str) -> bool {
        self.skip_asked.load(Ordering::Relaxed) && self.skip.lock().unwrap().as_deref() == Some(file)
    }

    fn set_answer(&self, answer: Answer) {
        let _g = self.lock.lock().unwrap();
        *self.answer.lock().unwrap() = Some(answer);
        self.cv.notify_all();
    }

    /// Waits for the answer; None if cancelled first.
    fn wait_answer(&self) -> Option<Answer> {
        let mut g = self.lock.lock().unwrap();
        loop {
            if self.cancelled() {
                return None;
            }
            if let Some(a) = self.answer.lock().unwrap().take() {
                return Some(a);
            }
            g = self.cv.wait(g).unwrap();
        }
    }

    pub fn wait_unpaused(&self) {
        let mut g = self.lock.lock().unwrap();
        while self.is_paused() && !self.cancelled() {
            g = self.cv.wait(g).unwrap();
        }
    }

    /// Sleeps unless cancelled, or `file` (the one being waited for) is to be skipped. Returns
    /// false if cancelled.
    pub fn sleep(&self, d: Duration, file: Option<&str>) -> bool {
        let g = self.lock.lock().unwrap();
        let _ = self.cv.wait_timeout_while(g, d, |_| !self.cancelled() && !file.is_some_and(|f| self.skips(f))).unwrap();
        !self.cancelled()
    }
}

struct Entry {
    ctl: Arc<Control>,
    /// Block devices the job reads or writes; jobs sharing one run one at a time.
    devices: Vec<u64>,
    running: bool,
    /// "Start now": runs beside the others instead of waiting for the disk.
    forced: bool,
    /// What the job reads and changes; None until known, and then it can't be started early.
    claim: Option<Claim>,
    /// Was running, and waits for its turn again.
    held: bool,
    /// Waits for the user's answer: nothing waits behind it meanwhile.
    asking: bool,
    /// Put ahead of a running job by the user: it takes over again after asking.
    ahead: bool,
    /// Never started early or put on hold (Proton Drive's jobs).
    in_turn_only: bool,
}

/// A file or folder, here (place 0) or on a server or Proton Drive. Lower case, as some drives
/// don't tell the cases apart and two spellings are then one file.
#[derive(Debug, PartialEq)]
struct Spot {
    place: u64,
    path: PathBuf,
}

impl Spot {
    fn new(place: u64, path: &Path) -> Spot {
        // Here, through links: the nearest existing ancestor resolved, the rest as written.
        let real = (place == 0)
            .then(|| path.ancestors().find_map(|a| Some(a.canonicalize().ok()?.join(path.strip_prefix(a).ok()?))))
            .flatten();
        let path = real.unwrap_or_else(|| path.to_path_buf());
        Spot { place, path: path.to_string_lossy().to_lowercase().into() }
    }

    fn overlaps(&self, o: &Spot) -> bool {
        self.place == o.place && (self.path.starts_with(&o.path) || o.path.starts_with(&self.path))
    }
}

/// What a job reads and what it changes, to keep two jobs on the same files apart.
#[derive(Debug, Default)]
struct Claim {
    reads: Vec<Spot>,
    writes: Vec<Spot>,
    /// Where it goes, if that is on this computer's drives.
    to: Option<PathBuf>,
}

impl Claim {
    /// Of a job taking `sources` (each with an exact target, or None) to `dest`. A move also
    /// changes its sources.
    fn new(op: Op, sources: &[(u64, PathBuf, Option<PathBuf>)], dest: (u64, &Path), into_dir: bool) -> Claim {
        let mut claim = Claim { to: (dest.0 == 0).then(|| dest.1.to_path_buf()), ..Default::default() };
        let into_dir = into_dir || sources.len() > 1;
        for (place, src, target) in sources {
            let target = match (target, src.file_name()) {
                (Some(t), _) => t.clone(),
                (None, Some(name)) if into_dir => dest.1.join(name),
                _ => dest.1.to_path_buf(),
            };
            claim.reads.push(Spot::new(*place, src));
            if op == Op::Move {
                claim.writes.push(Spot::new(*place, src));
            }
            claim.writes.push(Spot::new(dest.0, &target));
        }
        claim
    }

    fn clashes(&self, o: &Claim) -> bool {
        let hit = |a: &[Spot], b: &[Spot]| a.iter().any(|x| b.iter().any(|y| x.overlaps(y)));
        hit(&self.writes, &o.writes) || hit(&self.writes, &o.reads) || hit(&self.reads, &o.writes)
    }
}

#[derive(Default)]
struct Queue {
    order: Vec<u64>,
    entries: HashMap<u64, Entry>,
}

impl Queue {
    /// Whether job `id` has to wait: its disk is in use, or claimed by a job ahead.
    fn blocked(&self, id: u64) -> bool {
        let me = &self.entries[&id];
        let shares = |e: &Entry| e.devices.iter().any(|d| me.devices.contains(d));
        let pos = self.order.iter().position(|&o| o == id).unwrap();
        let taken = self.entries.iter().any(|(&o, e)| o != id && e.running && shares(e))
            || self.order[..pos].iter().any(|o| !self.entries[o].running && !self.entries[o].asking && shares(&self.entries[o]));
        taken && !(me.forced && !self.clashes(id))
    }

    /// Lets jobs on hold go on once nothing is in their way.
    fn resume_held(&mut self) {
        for id in self.order.clone() {
            if self.entries[&id].held && !self.blocked(id) {
                let e = self.entries.get_mut(&id).unwrap();
                (e.held, e.running) = (false, true);
                e.ctl.set_held(false);
            }
        }
    }

    /// Whether two jobs work on the same files.
    fn same_files(&self, a: u64, b: u64) -> bool {
        match (&self.entries[&a].claim, &self.entries[&b].claim) {
            (Some(a), Some(b)) => a.clashes(b),
            _ => false,
        }
    }

    /// Job `id` takes over from the running jobs on its disks: they go on hold, next in line.
    fn take_over(&mut self, id: u64) -> Result<(), &'static str> {
        let me = &self.entries[&id];
        let running: Vec<u64> =
            self.order.iter().copied().filter(|o| *o != id && self.entries[o].running && self.entries[o].devices.iter().any(|d| me.devices.contains(d))).collect();
        if running.is_empty() {
            return Ok(());
        }
        if running.iter().any(|o| self.entries[o].in_turn_only || self.entries[o].claim.is_none()) {
            return Err("The running job can't be put on hold");
        }
        if self.clashes(id) {
            return Err("It works on the same files as a running job, so it stays in the queue");
        }
        for o in &running {
            let e = self.entries.get_mut(o).unwrap();
            (e.running, e.held, e.forced) = (false, true, false);
            e.ctl.set_held(true);
        }
        self.order.retain(|&o| o != id);
        let first = self.order.iter().position(|o| running.contains(o)).unwrap();
        self.order.insert(first, id);
        self.entries.get_mut(&id).unwrap().ahead = true;
        Ok(())
    }

    /// Whether job `id` would work on the same files as one that runs, or has been told to.
    fn clashes(&self, id: u64) -> bool {
        let Some(mine) = self.entries[&id].claim.as_ref() else { return true };
        self.entries.iter().any(|(&o, e)| o != id && (e.running || e.held || e.forced) && e.claim.as_ref().is_some_and(|c| mine.clashes(c)))
    }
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
        q.entries.insert(id, Entry { ctl: ctl.clone(), devices, running: false, held: false, forced: false, asking: false, ahead: false, claim: None, in_turn_only: false });
        (id, ctl)
    }

    /// Blocks until no running job, and no job queued ahead, uses the same disk, or until
    /// it is started early.
    pub fn wait_turn(&self, id: u64) {
        let mut q = self.queue.lock().unwrap();
        loop {
            if !q.blocked(id) || q.entries[&id].ctl.cancelled() {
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
        q.resume_held();
        self.cv.notify_all();
    }

    /// Where the running and queued jobs go, on this computer's drives.
    pub fn destinations(&self) -> Vec<PathBuf> {
        self.queue.lock().unwrap().entries.values().filter_map(|e| e.claim.as_ref()?.to.clone()).collect()
    }

    /// No job is running or queued.
    pub fn idle(&self) -> bool {
        self.queue.lock().unwrap().order.is_empty()
    }

    fn control(&self, id: u64) -> Option<Arc<Control>> {
        self.queue.lock().unwrap().entries.get(&id).map(|e| e.ctl.clone())
    }

    /// A job waiting for an answer is out of the others' way: those on hold for it go on, and it
    /// takes over again once answered.
    fn set_asking(&self, id: u64, asking: bool) {
        let mut q = self.queue.lock().unwrap();
        if let Some(e) = q.entries.get_mut(&id) {
            e.asking = asking;
            if asking {
                q.resume_held();
            } else if e.ahead {
                // Refused if it can't any more: it then waits its turn.
                let _ = q.take_over(id);
            }
        }
        self.cv.notify_all();
    }

    /// The user's answer to job `id`'s question.
    pub fn answer(&self, id: u64, answer: Answer) {
        if let Some(ctl) = self.control(id) {
            ctl.set_answer(answer);
        }
    }

    fn set_claim(&self, id: u64, claim: Claim) {
        if let Some(e) = self.queue.lock().unwrap().entries.get_mut(&id) {
            e.claim = Some(claim);
        }
    }

    /// Whether the job is held in the queue (not one that is about to run).
    pub fn is_waiting(&self, id: u64) -> bool {
        let q = self.queue.lock().unwrap();
        q.entries.get(&id).is_some_and(|e| !e.running && q.blocked(id))
    }

    pub fn is_held(&self, id: u64) -> bool {
        self.queue.lock().unwrap().entries.get(&id).is_some_and(|e| e.held)
    }

    /// Whether "Start now" applies to this job.
    pub fn can_start_now(&self, id: u64) -> bool {
        self.queue.lock().unwrap().entries.get(&id).is_some_and(|e| !e.running && !e.forced && !e.in_turn_only && e.claim.is_some())
    }

    /// Lets a queued job run beside the others. False when it works on the same files as a
    /// running one: it then stays queued.
    pub fn start_now(&self, id: u64) -> bool {
        let mut q = self.queue.lock().unwrap();
        if !q.entries.contains_key(&id) || q.clashes(id) {
            return false;
        }
        q.entries.get_mut(&id).unwrap().forced = true;
        q.resume_held();
        self.cv.notify_all();
        true
    }

    /// Moves a queued job `delta` places in the queue; returns the new order. Moved up from
    /// the top, it takes over from the running job, which goes on hold.
    fn reorder(&self, id: u64, delta: i64) -> Result<Vec<u64>, &'static str> {
        let mut q = self.queue.lock().unwrap();
        if let Some(pos) = q.order.iter().position(|&o| o == id)
            && !q.entries[&id].running
        {
            // Among the queued ones: a running job has no place in line to swap with.
            let waiting: Vec<usize> = (0..q.order.len()).filter(|&i| !q.entries[&q.order[i]].running).collect();
            let at = waiting.iter().position(|&i| i == pos).unwrap();
            if delta < 0 && at == 0 {
                q.take_over(id)?;
            } else {
                let to = waiting[(at as i64 + delta).clamp(0, waiting.len() as i64 - 1) as usize];
                let other = q.order[to];
                // A job on hold is half done: nothing on the same files goes before it.
                if (q.entries[&id].held || q.entries[&other].held) && q.same_files(id, other) {
                    return Err("These two work on the same files, so their order stays");
                }
                let item = q.order.remove(pos);
                q.order.insert(to, item);
                if delta > 0 {
                    q.entries.get_mut(&id).unwrap().ahead = false;
                }
            }
        }
        q.resume_held();
        self.cv.notify_all();
        Ok(q.order.clone())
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

pub fn skip_file(id: u64, file: String, jobs: State<Jobs>) {
    if let Some(ctl) = jobs.control(id) {
        ctl.skip(file);
    }
}

pub fn pause_job(id: u64, paused: bool, jobs: State<Jobs>) {
    if let Some(ctl) = jobs.control(id) {
        ctl.set_paused(paused);
    }
}

pub fn move_job(id: u64, delta: i64, jobs: State<Jobs>) -> Result<Vec<u64>, &'static str> {
    jobs.reorder(id, delta)
}

/// Device id of `p`, or of its nearest existing ancestor.
pub(crate) fn device_of(p: &Path) -> Option<u64> {
    p.ancestors().find_map(|a| a.metadata().ok()).map(|m| m.dev())
}

pub struct Pair {
    src: String,
    dst: String,
}

impl Pair {
    pub fn new(src: String, dst: String) -> Pair {
        Pair { src, dst }
    }

    pub fn source(&self) -> &str {
        &self.src
    }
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
    // Allowed to write into the user's read-only folders (see `Transfer::allow_read_only`).
    unlock: bool,
) -> u64 {
    let all = || sources.iter().chain([&dest]).chain(pairs.iter().flatten().flat_map(|p| [&p.src, &p.dst]));
    if all().any(|s| crate::proton::is_proton(s)) {
        return spawn_proton(app, &jobs, op, sources, dest, conflict, verify, pairs, unlock);
    }
    let remote = all().any(|s| sftp::is_remote(s));
    if remote {
        return spawn_remote(app, &jobs, op, sources, dest, conflict, verify, pairs, unlock);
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
    let items: Vec<_> = work.iter().map(|(s, d)| (0, s.clone(), d.clone())).collect();
    jobs.set_claim(id, Claim::new(op, &items, (0, &dest), dest.is_dir()));

    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: Progress| {
            progress_app.send(Event::JobProgress(Box::new(p)));
        });
        let mut t = Transfer::new(id, op, conflict, verify, ctl.clone(), on_progress);
        if unlock {
            t.allow_read_only();
        }
        t.list_files(&dest);
        t.measure(&work);
        ask_first(&app, &mut t, &ctl, id, &work, &dest);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        t.run(work, dest);
        app.state::<Jobs>().finish(id);
        app.send(Event::JobDone(Box::new(Done::from(&t))));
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
    unlock: bool,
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
    let spot = |s: &str| if crate::proton::is_proton(s) { (drive_queue, PathBuf::from(s)) } else { (0, expand(s)) };
    let items: Vec<_> = work.iter().map(|(s, d)| (spot(s).0, spot(s).1, d.as_ref().map(|d| spot(d).1))).collect();
    let (place, to) = spot(&dest);
    jobs.set_claim(id, Claim::new(op, &items, (place, &to), true));
    if let Some(e) = jobs.queue.lock().unwrap().entries.get_mut(&id) {
        e.in_turn_only = true;
    }
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: Progress| {
            progress_app.send(Event::JobProgress(Box::new(p)));
        });
        // The engine's part of a download is a move out of the scratch folder.
        let mut t = Transfer::new(id, Op::Move, conflict, verify.map(|_| Algo::Sha1), ctl.clone(), on_progress);
        if unlock {
            t.allow_read_only();
        }
        let turn_app = app.clone();
        crate::proton_jobs::run(&mut t, &ctl, id, op, conflict, verify, work, dest, &mut || turn_app.state::<Jobs>().wait_turn(id));
        app.state::<Jobs>().finish(id);
        app.send(Event::JobDone(Box::new(Done::from(&t))));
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
    /// Whether the window shows the job as a copy job (`Event::JobDone`), or it has its own events.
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
                self.app.send(Event::JobDone(Box::new(Done::crashed(self.id))));
            } else {
                crate::when_done::other_job_done(&self.app);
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
    unlock: bool,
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
        let on_progress = Box::new(move |p: Progress| {
            progress_app.send(Event::JobProgress(Box::new(p)));
        });
        let mut t = Transfer::new(id, op, conflict, verify, ctl.clone(), on_progress);
        if unlock {
            t.allow_read_only();
        }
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
                app.send(Event::JobDone(Box::new(Done::from(&t))));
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
        let place = |site: &Option<sftp::Site>| site.as_ref().map_or(0, server_device);
        let items: Vec<_> = work.iter().map(|(s, d)| (place(&src_site), s.clone(), d.clone())).collect();
        let into_dir = dst_fs.stat(&dest).is_ok_and(|m| m.is_dir);
        app.state::<Jobs>().set_claim(id, Claim::new(op, &items, (place(&dst_site), &dest), into_dir));
        t.set_fs(src_fs, dst_fs);
        t.list_files(&dest);
        t.measure(&work);
        ask_first(&app, &mut t, &ctl, id, &work, &dest);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        // The connection may have dropped while the job waited its turn.
        t.refresh_fs();
        t.run(work, dest);
        app.state::<Jobs>().finish(id);
        app.send(Event::JobDone(Box::new(Done::from(&t))));
    });
    id
}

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

/// Extracts `inners` (selected in the archive folder `base`) to `dest`. The files go to a
/// scratch folder inside `dest` first, then move into place, so the usual conflict handling
/// applies and the moves are instant renames on the same disk.
fn spawn_extract(app: AppHandle, jobs: &Jobs, arch: PathBuf, inners: Vec<String>, base: String, dest: PathBuf, conflict: Conflict) -> u64 {
    let mut devices: Vec<u64> = [device_of(&arch), device_of(&dest)].into_iter().flatten().collect();
    devices.dedup();
    let (id, ctl) = jobs.register(devices);
    let items: Vec<_> = inners.iter().map(|i| (0, arch.join(i), None)).collect();
    let mut claim = Claim::new(Op::Copy, &items, (0, &dest), dest.is_dir());
    claim.reads = vec![Spot::new(0, &arch)];
    jobs.set_claim(id, claim);
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: Progress| {
            progress_app.send(Event::JobProgress(Box::new(p)));
        });
        let mut t = Transfer::new(id, Op::Move, conflict, None, ctl, on_progress);
        let (bytes, files) = archive::total_size(&arch, &inners).unwrap_or((0, 0));
        t.set_label("extract", bytes, files);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        extract_job(&mut t, id, &arch, &inners, &base, &dest, bytes);
        app.state::<Jobs>().finish(id);
        app.send(Event::JobDone(Box::new(Done::from(&t))));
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
    // What the archives hold is only known once they are read: the whole folder, to be safe.
    jobs.set_claim(id, Claim { reads: archives.iter().map(|a| Spot::new(0, a)).collect(), writes: vec![Spot::new(0, &dest)], to: Some(dest.clone()) });
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: Progress| {
            progress_app.send(Event::JobProgress(Box::new(p)));
        });
        let mut t = Transfer::new(id, Op::Move, conflict, None, ctl.clone(), on_progress);
        t.set_label("extract", 0, 0);
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        unpack_job(&mut t, id, &ctl, &archives, &dest);
        app.state::<Jobs>().finish(id);
        app.send(Event::JobDone(Box::new(Done::from(&t))));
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
    jobs.set_claim(id, Claim { reads: sources.iter().map(|s| Spot::new(0, s)).collect(), writes: vec![Spot::new(0, &out)], to: Some(out.clone()) });
    thread::spawn(move || {
        let _slot = Slot::new(&app, id, true);
        let progress_app = app.clone();
        let on_progress = Box::new(move |p: Progress| {
            progress_app.send(Event::JobProgress(Box::new(p)));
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
            app.send(Event::JobDone(Box::new(Done::from(&t))));
            return;
        }
        t.announce("queued");
        app.state::<Jobs>().wait_turn(id);
        // Running from the start, not "queued" until the packer first reports.
        t.step("packing", "", 0);
        let result = archive::pack(&sources, &out, format, bytes, &mut |name, done| t.step("packing", name, done));
        t.finish_step(&out, result);
        app.state::<Jobs>().finish(id);
        app.send(Event::JobDone(Box::new(Done::from(&t))));
    });
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_skip_ends_only_the_wait_for_its_own_file() {
        let c = Control::default();
        c.skip("a".into());
        let t = std::time::Instant::now();
        assert!(c.sleep(Duration::from_millis(60), Some("b")));
        assert!(t.elapsed() >= Duration::from_millis(60), "an earlier skip doesn't cut later waits short");
        let t = std::time::Instant::now();
        assert!(c.sleep(Duration::from_secs(20), Some("a")));
        assert!(t.elapsed() < Duration::from_secs(10));
    }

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
        assert_eq!(jobs.reorder(b, -1), Ok(vec![b, a]));
        jobs.wait_turn(b); // now first in line: does not block
    }

    fn copy_claim(op: Op, src: &str, dest: &str) -> Claim {
        Claim::new(op, &[(0, src.into(), None)], (0, Path::new(dest)), true)
    }

    #[test]
    fn a_job_started_now_runs_beside_the_running_one() {
        let jobs = Arc::new(Jobs::default());
        let (a, _) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![1]);
        jobs.set_claim(a, copy_claim(Op::Copy, "/s/one", "/d"));
        jobs.set_claim(b, copy_claim(Op::Copy, "/s/two", "/d")); // same folder, other names
        jobs.wait_turn(a);
        assert!(jobs.can_start_now(b));
        let (tx, rx) = mpsc::channel();
        let j = jobs.clone();
        thread::spawn(move || {
            j.wait_turn(b);
            tx.send(()).unwrap();
        });
        assert!(jobs.start_now(b));
        rx.recv_timeout(Duration::from_secs(2)).expect("b starts while a runs");
        assert!(!jobs.can_start_now(b));
    }

    #[test]
    fn a_job_on_the_same_files_stays_queued() {
        let jobs = Jobs::default();
        let (a, _) = jobs.register(vec![1]);
        jobs.set_claim(a, copy_claim(Op::Move, "/s/one", "/d"));
        jobs.wait_turn(a);
        for (op, src, dest) in [
            (Op::Copy, "/other/ONE", "/d"),  // the same target, spelled differently
            (Op::Copy, "/s/one/x", "/e"),    // reads what is being moved away
            (Op::Copy, "/d/one", "/e"),      // reads what is being written
            (Op::Move, "/s", "/e"),          // moves the folder being moved from
        ] {
            let (b, _) = jobs.register(vec![1]);
            jobs.set_claim(b, copy_claim(op, src, dest));
            assert!(!jobs.start_now(b), "{src} -> {dest}");
            jobs.finish(b);
        }
        let (c, _) = jobs.register(vec![1]);
        assert!(!jobs.can_start_now(c), "nothing is known about it yet");
    }

    #[test]
    fn moving_in_the_queue_passes_over_running_jobs() {
        let jobs = Jobs::default();
        let (a, _) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![2]);
        let (c, _) = jobs.register(vec![1]);
        let (d, _) = jobs.register(vec![1]);
        jobs.wait_turn(b);
        assert!(jobs.is_waiting(c) && !jobs.is_waiting(a) && !jobs.is_waiting(b));
        assert_eq!(jobs.reorder(c, -1), Ok(vec![c, a, b, d]));
        assert!(jobs.is_waiting(a) && !jobs.is_waiting(c));
    }

    #[test]
    fn moving_up_from_the_top_takes_over_from_the_running_job() {
        let jobs = Jobs::default();
        let (a, ctl) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![1]);
        jobs.set_claim(a, copy_claim(Op::Copy, "/s/big", "/d"));
        jobs.set_claim(b, copy_claim(Op::Copy, "/s/small", "/d"));
        jobs.wait_turn(a);
        assert_eq!(jobs.reorder(b, -1), Ok(vec![b, a]));
        assert!(ctl.is_paused() && jobs.is_held(a) && jobs.is_waiting(a) && !jobs.is_waiting(b));
        jobs.wait_turn(b); // does not block
        jobs.finish(b);
        assert!(!ctl.is_paused() && !jobs.is_held(a) && !jobs.is_waiting(a), "a goes on");
    }

    #[test]
    fn a_job_on_hold_can_take_back_over() {
        let jobs = Jobs::default();
        let (a, first) = jobs.register(vec![1]);
        let (b, second) = jobs.register(vec![1]);
        jobs.set_claim(a, copy_claim(Op::Copy, "/s/one", "/d"));
        jobs.set_claim(b, copy_claim(Op::Copy, "/s/two", "/d"));
        jobs.wait_turn(a);
        jobs.reorder(b, -1).unwrap();
        jobs.wait_turn(b);
        jobs.reorder(a, -1).unwrap();
        assert!(!first.is_paused() && second.is_paused() && jobs.is_held(b));
    }

    #[test]
    fn a_job_on_the_same_files_does_not_take_over() {
        let jobs = Jobs::default();
        let (a, ctl) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![1]);
        jobs.set_claim(a, copy_claim(Op::Copy, "/s/one", "/d"));
        jobs.set_claim(b, copy_claim(Op::Copy, "/d/one", "/e"));
        jobs.wait_turn(a);
        assert!(jobs.reorder(b, -1).is_err());
        assert!(!ctl.is_paused() && jobs.is_waiting(b));
    }

    #[test]
    fn a_job_waiting_for_an_answer_blocks_nobody() {
        let jobs = Jobs::default();
        let (asking, ctl) = jobs.register(vec![1]);
        let (next, _) = jobs.register(vec![1]);
        jobs.set_asking(asking, true);
        jobs.wait_turn(next); // would hang if the one ahead still counted
        let waiter = std::thread::spawn(move || ctl.wait_answer().map(|a| a.all));
        jobs.answer(asking, Answer { all: Conflict::Older, each: Vec::new() });
        assert_eq!(waiter.join().unwrap(), Some(Conflict::Older));
    }

    #[test]
    fn a_job_on_hold_goes_on_while_the_one_ahead_asks() {
        let jobs = Jobs::default();
        let (a, first) = jobs.register(vec![1]);
        let (b, _) = jobs.register(vec![1]);
        jobs.set_claim(a, copy_claim(Op::Copy, "/s/one", "/d"));
        jobs.set_claim(b, copy_claim(Op::Copy, "/s/two", "/d"));
        jobs.wait_turn(a);
        jobs.reorder(b, -1).unwrap();
        jobs.set_asking(b, true);
        assert!(!first.is_paused() && !jobs.is_held(a), "a goes on while b asks");
        jobs.set_asking(b, false);
        assert!(first.is_paused() && jobs.is_held(a), "b takes over again");
        jobs.wait_turn(b);
    }

    #[test]
    fn cancelling_ends_the_question() {
        let ctl = Arc::new(Control::default());
        let c = ctl.clone();
        let waiter = std::thread::spawn(move || c.wait_answer().is_none());
        ctl.cancel();
        assert!(waiter.join().unwrap());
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
