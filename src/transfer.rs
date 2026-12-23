// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The copy/move engine: retries, skip-and-continue, pause (with files closed),
//! resume of interrupted copies, and checksum verification read back from disk.

use crate::hash::{Algo, Hasher};
use crate::jobs::Control;
use crate::space;
use crate::vfs::{Fs, Meta, fault};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime};

#[cfg(not(test))]
const MAX_BUF: usize = 4 << 20;
/// Files up to this size are copied again from the start rather than resumed.
#[cfg(not(test))]
const RESUMABLE: u64 = 1 << 20;
#[cfg(test)]
const RESUMABLE: u64 = 4 << 10;
/// Small in tests, so a file of a few hundred KB already takes several reads and writes, each
/// a point where a job can be stopped (see scenarios.rs).
#[cfg(test)]
const MAX_BUF: usize = 64 << 10;
/// How much of a partial file is compared with the source before appending to it.
const RESUME_CHECK: u64 = 64 << 10;

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Copy,
    Move,
}

/// What to do when a destination file already exists.
#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Conflict {
    Overwrite,
    Older,
    Skip,
    Rename,
    /// Skip files that are already complete and continue partial ones.
    Resume,
    /// Replace unless size and date are the same.
    Different,
    /// Keep both: the file already there gets another name.
    RenameOld,
    /// Ask before copying (see `clashes` and `answer`); what can't ask skips.
    Ask,
}

/// The files listed when asking; more follow the choice for all.
pub const CLASHES_SHOWN: usize = 1000;

/// A file that is already there, and the one that would take its place.
#[derive(Clone)]
pub struct Clash {
    pub src: String,
    pub src_len: u64,
    pub src_time: i64,
    pub dst_len: u64,
    pub dst_time: i64,
}

fn seconds(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[derive(Clone, Default)]
pub struct FileEvent {
    pub src: String,
    pub dst: String,
    /// done | verified | complete | skipped | failed
    pub status: &'static str,
    pub size: u64,
    pub error: Option<String>,
    /// The checksum both copies gave, of a verified file.
    pub hash: Option<String>,
}

/// The longest list of files to come that is sent; files past it are listed as they finish.
pub const PLAN_CAP: usize = 200_000;

#[derive(Default)]
pub struct Progress {
    pub id: u64,
    pub op: &'static str,
    /// queued | running | paused | done | cancelled
    pub state: &'static str,
    /// copying | verifying | removing (a move's originals, once they arrived)
    pub phase: &'static str,
    pub current: String,
    pub done_bytes: u64,
    pub verified_bytes: u64,
    pub total_bytes: u64,
    pub verify: Option<Algo>,
    pub done_files: u64,
    pub total_files: u64,
    /// File results since the previous event.
    pub files: Vec<FileEvent>,
    /// Once, after counting: what the job is going to do, as (source, size).
    pub planned: Vec<(String, u64, String)>,
    /// The file being copied or checked: its source, how far it is, and its size.
    pub file: Option<(String, u64, u64)>,
    /// Seconds this job has run so far: the clock for its speed. The window may read these
    /// reports long after they were sent (it doesn't draw while hidden).
    pub ran: f64,
    /// Of `ran`, the seconds spent reading back to verify.
    pub check_secs: f64,
    /// `done_bytes` and `verified_bytes` less the files left as they were, for the speeds.
    pub copied: u64,
    pub checked: u64,
}

#[derive(Default)]
pub struct Done {
    pub id: u64,
    pub op: &'static str,
    pub verify: Option<Algo>,
    /// The job's rule for files already there, for trying its failures again.
    pub conflict: Option<Conflict>,
    pub cancelled: bool,
    /// Files that arrived: not those skipped, failed or already there.
    pub done_files: u64,
    pub skipped: u64,
    /// Files found complete at the destination (Resume).
    pub complete: u64,
    pub verified: u64,
    pub failed: Vec<FileEvent>,
    /// The folders on this computer's drives that files arrived in.
    pub to: Vec<PathBuf>,
    /// Time spent copying and checking (not counting, queued or paused); of it, the checking;
    /// and the bytes each took.
    pub secs: f64,
    pub check_secs: f64,
    pub copied: u64,
    pub checked: u64,
}

impl Done {
    /// A job whose thread ended in an internal error: what it did is on the drive, the rest
    /// wasn't done.
    pub fn crashed(id: u64) -> Done {
        let why = "the job stopped because of an internal error; what it did is done, the rest wasn't".to_string();
        Done {
            id,
            op: "copy",
            verify: None,
            conflict: None,
            cancelled: false,
            done_files: 0,
            skipped: 0,
            complete: 0,
            verified: 0,
            to: Vec::new(),
            secs: 0.0,
            check_secs: 0.0,
            copied: 0,
            checked: 0,
            failed: vec![FileEvent { src: String::new(), dst: String::new(), status: "failed", size: 0, error: Some(why), hash: None }],
        }
    }
}

impl From<&Transfer> for Done {
    fn from(t: &Transfer) -> Self {
        Done {
            id: t.id,
            op: t.op_name(),
            verify: t.verify,
            conflict: Some(t.conflict),
            cancelled: t.ctl.cancelled(),
            done_files: t.done_files.saturating_sub(t.left_out),
            skipped: t.skipped,
            complete: t.complete,
            to: t.landed_in.iter().cloned().collect(),
            verified: t.verified,
            failed: t.failed.clone(),
            secs: (t.ran + t.ran_from.map_or(Duration::ZERO, |f| f.elapsed())).as_secs_f64(),
            check_secs: (t.checking + t.ran_from.filter(|_| t.phase == "verifying").map_or(Duration::ZERO, |f| f.elapsed())).as_secs_f64(),
            copied: t.copied_checked(t.done_bytes).0,
            checked: t.copied_checked(t.done_bytes).1,
        }
    }
}

enum Target {
    /// Write to this path, starting at this offset (non-zero when resuming).
    Write(PathBuf, u64),
    Skip,
    Complete,
}

pub struct Transfer {
    /// Of `done_files`, those that didn't arrive; of these, the ones already complete.
    left_out: u64,
    complete: u64,
    /// Whether the file last recorded arrived, and the folders any did.
    last_arrived: bool,
    landed_in: BTreeSet<PathBuf>,
    on_progress: Box<dyn FnMut(Progress) + Send>,
    id: u64,
    op: Op,
    conflict: Conflict,
    verify: Option<Algo>,
    ctl: Arc<Control>,
    pub retries: u32,
    pub retry_delay: Duration,
    state: &'static str,
    phase: &'static str,
    current: String,
    done_bytes: u64,
    verified_bytes: u64,
    total_bytes: u64,
    done_files: u64,
    total_files: u64,
    skipped: u64,
    verified: u64,
    failed: Vec<FileEvent>,
    pending: Vec<FileEvent>,
    /// Where the job goes, when its files are to be listed while they are counted (copy and
    /// move jobs).
    list_into: Option<PathBuf>,
    planned: Vec<(String, u64, String)>,
    /// The file on its way: source as shown, size, and the byte counts when it started.
    file: Option<(String, u64, u64, u64)>,
    last_hash: Option<String>,
    /// Where the files asked about would go, in the order asked; the choices made for some of
    /// them; and whether the question has been answered.
    asked_about: Vec<PathBuf>,
    choices: HashMap<PathBuf, Conflict>,
    asked: bool,
    /// The file to move aside before its replacement takes the name.
    set_aside: Option<PathBuf>,
    /// Running time so far, and since when if running now.
    ran: Duration,
    ran_from: Option<Instant>,
    checking: Duration,
    /// Of `untouched_bytes`, those on the verification's side.
    untouched_checked: u64,
    /// What counts as done but was never read or written (files left as they were), in the
    /// units of bytes read and written: with verification a file is read twice.
    untouched_bytes: u64,
    measured: bool,
    /// What each source holds, from `measure`, for the free-space check.
    sizes: Vec<space::Measured>,
    last_emit: Instant,
    /// Shown instead of copy/move, for archive jobs ("extract", "pack").
    label: Option<&'static str>,
    /// An unpack job of several archives: the bytes of those before the current one, and whether
    /// more follow it.
    bytes_before: u64,
    more_parts: bool,
    /// The most bytes an unpack job has reported (see `emit`).
    bytes_shown: u64,
    /// Files this job wrote (device, inode). On drives that ignore case (FAT, exFAT) two
    /// sources such as Readme and README land on one file; the second must not replace the first.
    written: HashMap<(u64, u64), PathBuf>,
    /// Sources whose file is now at the destination (copied, verified, or already there the
    /// same): what a move may remove. Only these, so a skipped file or one that appeared on
    /// the source meanwhile is never deleted.
    arrived: HashMap<PathBuf, PathBuf>,
    /// The same for a move's folders, so a failed removal can say where one went.
    arrived_dirs: HashMap<PathBuf, PathBuf>,
    /// Whether the user has allowed writing into their read-only folders, and the permissions
    /// of those it was done to, which go back when the job ends.
    unlock: bool,
    unlocked: Vec<(PathBuf, u32)>,
    /// The folders holding something in `arrived`, so removing skips the rest unlisted.
    arrived_in: std::collections::HashSet<PathBuf>,
    /// Size and date of each source when it was copied: a source changed since then (new work
    /// saved into it during a long move) is kept, not removed.
    arrived_as: HashMap<PathBuf, (u64, SystemTime)>,
    /// Sources a move renamed into place.
    moved: std::collections::HashSet<PathBuf>,
    /// Paces writing to the destination drive's speed (see vfs::WriteBehind).
    behind: crate::vfs::WriteBehind,
    #[cfg(test)]
    pub(crate) trip: std::cell::Cell<u64>,
    #[cfg(test)]
    pub(crate) checks: std::cell::Cell<u64>,
    /// Where the sources are and where they go: this computer or a server.
    src: Fs,
    dst: Fs,
    /// Scratch folders (Proton Drive downloads) and the address their contents came from,
    /// shown in the file list instead of the scratch path.
    shown: Vec<(PathBuf, String)>,
    /// Scratch files already verified against Drive's checksum: their move counts as verified.
    pre_verified: std::collections::HashSet<PathBuf>,
}

/// How the messages about a read-only folder end: the window offers to allow writing for those.
pub const READ_ONLY: &str = " is read-only";

/// A folder of the user's own that nothing can be added to or removed from until its owner's
/// write permission is back (which the owner can do). Not one on a drive mounted read-only,
/// where permissions can't be changed, and nothing is in the way of the superuser.
pub fn is_locked(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::symlink_metadata(folder) else { return false };
    // Safety: geteuid can't fail; access gets a NUL-terminated copy of the path.
    if !m.is_dir() || m.mode() & 0o200 != 0 || m.uid() != unsafe { libc::geteuid() } {
        return false;
    }
    let Ok(c) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else { return false };
    let refused = unsafe { libc::access(c.as_ptr(), libc::W_OK) } != 0;
    refused && io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied
}

fn locked_error(folder: &Path) -> io::Error {
    let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
    io::Error::other(format!("the folder \u{201c}{name}\u{201d}{READ_ONLY}"))
}

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

/// The error that ends the copy of one file the user skipped.
#[derive(Debug)]
struct Skipped;

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Skipped by you")
    }
}

impl std::error::Error for Skipped {}

fn was_skipped(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Skipped>())
}

/// Where a file is written until it is complete (and verified): a hidden name next to it,
/// renamed into place at the end. So a copy cut short by a crash, a power cut or an unplugged
/// drive never leaves a truncated file under the real name, which a later "Overwrite older"
/// would take for a newer, finished one; and a file being replaced stays until its
/// replacement is complete.
pub(crate) fn part_path(dst: &Path) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let name = dst.file_name().unwrap_or_default();
    if name.as_bytes().len() + 16 <= 255 {
        let mut part = std::ffi::OsString::from(".");
        part.push(name);
        part.push(".qommander-part");
        dst.with_file_name(part)
    } else {
        // Too long for one more suffix: a name from a hash of it.
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut h);
        dst.with_file_name(format!(".{:016x}.qommander-part", h.finish()))
    }
}

/// Beside a part file: the size and date of the source it is a copy of, so that Resume only
/// continues a part that was made from the source as it is now (an edited source starts over).
pub(crate) fn part_src_path(dst: &Path) -> PathBuf {
    let part = part_path(dst);
    let name = part.file_name().unwrap_or_default().to_string_lossy().replace(".qommander-part", ".qommander-src");
    part.with_file_name(name)
}

/// What identifies a source for Resume: its size and its date to the nanosecond.
fn source_mark(meta: &Meta) -> String {
    let t = meta.mtime.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{} {} {}", meta.len, t.as_secs(), t.subsec_nanos())
}

/// A read that tries again on EINTR ("a signal arrived"): on FUSE drives, such as NTFS through
/// ntfs-3g, a read can fail with it when the process gets a signal. It isn't a Cancel.
fn read_more(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match r.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// False for errors that will not go away by trying again.
fn retryable(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    !matches!(e.kind(), NotFound | PermissionDenied | AlreadyExists | InvalidInput | StorageFull | ReadOnlyFilesystem | FileTooLarge)
}

/// `name.txt` -> `name (1).txt`, `name (2).txt`, ... until one is free in `fs`.
fn unique_name(fs: &Fs, p: &Path) -> PathBuf {
    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|n| p.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|c| !fs.exists(c))
        .unwrap()
}

/// Threads for counting a local tree; more gained nothing on a USB drive with NTFS.
const COUNT_THREADS: usize = 4;

/// What `root` holds (folders, and the sizes of files), with files and links added to
/// `files` and `bytes` as they are found. Links aren't followed. Stops early when `stop` says so.
fn count_local(
    root: &Path,
    files: &AtomicU64,
    bytes: &AtomicU64,
    stop: &(dyn Fn() -> bool + Sync),
    list: Option<&std::sync::Mutex<Vec<(PathBuf, u64)>>>,
) -> space::Measured {
    let found = |p: PathBuf, len: u64| {
        if let Some(list) = list {
            let mut list = list.lock().unwrap();
            if list.len() < PLAN_CAP {
                list.push((p, len));
            }
        }
    };
    let Ok(meta) = std::fs::symlink_metadata(root) else { return space::Measured::default() };
    if !meta.is_dir() {
        files.fetch_add(1, Relaxed);
        bytes.fetch_add(meta.len(), Relaxed);
        found(root.to_path_buf(), meta.len());
        return space::Measured { dirs: 0, files: if meta.is_file() { vec![meta.len()] } else { Vec::new() } };
    }
    // Folders still to read, and how many threads are reading one (which may find more).
    let queue = std::sync::Mutex::new((vec![root.to_path_buf()], 0usize));
    let more = std::sync::Condvar::new();
    let worker = || {
        let mut m = space::Measured::default();
        loop {
            let dir = {
                let mut q = queue.lock().unwrap();
                loop {
                    if stop() {
                        more.notify_all();
                        return m;
                    }
                    if let Some(d) = q.0.pop() {
                        q.1 += 1;
                        break d;
                    }
                    if q.1 == 0 {
                        more.notify_all();
                        return m;
                    }
                    q = more.wait_timeout(q, Duration::from_millis(100)).unwrap().0;
                }
            };
            m.dirs += 1;
            let mut subdirs = Vec::new();
            let listing = crate::vfs::fault::check(crate::vfs::fault::Op::ReadDir, &dir).and_then(|()| std::fs::read_dir(&dir));
            for entry in listing.into_iter().flatten().flatten() {
                // A DirEntry's metadata doesn't follow links, like lstat.
                if cfg!(test) && crate::vfs::fault::check(crate::vfs::fault::Op::Stat, &entry.path()).is_err() {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_dir() {
                    subdirs.push(entry.path());
                } else {
                    files.fetch_add(1, Relaxed);
                    bytes.fetch_add(meta.len(), Relaxed);
                    found(entry.path(), meta.len());
                    if meta.is_file() {
                        m.files.push(meta.len());
                    }
                }
            }
            let mut q = queue.lock().unwrap();
            q.0.extend(subdirs);
            q.1 -= 1;
            more.notify_all();
        }
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..COUNT_THREADS).map(|_| scope.spawn(worker)).collect();
        workers.into_iter().filter_map(|w| w.join().ok()).fold(space::Measured::default(), |mut all, m| {
            all.dirs += m.dirs;
            all.files.extend(m.files);
            all
        })
    })
}

/// Bytes and file count below `p` (or of `p` itself if it is a file).
#[cfg(test)]
fn tree_size(fs: &Fs, p: &Path) -> (u64, u64) {
    fs.walk_files(p).iter().fold((0, 0), |(b, n), (_, m)| (b + m.len, n + 1))
}

/// Whether `existing` is older than `src` by more than a drive can blur: SMB keeps dates to
/// 100 ns and FAT to 2 s, so a copy can read a little older than its source and still be it.
pub(crate) fn older_by_more_than_precision(existing: SystemTime, src: SystemTime) -> bool {
    existing < src && !same_time(existing, src)
}

/// Equal within 2 s, the resolution of FAT timestamps.
pub(crate) fn same_time(a: SystemTime, b: SystemTime) -> bool {
    a.duration_since(b).or_else(|_| b.duration_since(a)).is_ok_and(|d| d <= Duration::from_secs(2))
}

fn buf_for(len: u64) -> Vec<u8> {
    vec![0; (len as usize).clamp(64 << 10, MAX_BUF)]
}

impl Transfer {
    pub fn new(
        id: u64,
        op: Op,
        conflict: Conflict,
        verify: Option<Algo>,
        ctl: Arc<Control>,
        on_progress: Box<dyn FnMut(Progress) + Send>,
    ) -> Self {
        Transfer {
            on_progress,
            id,
            op,
            conflict,
            verify,
            ctl,
            retries: 3,
            retry_delay: Duration::from_secs(2),
            state: "queued",
            phase: "copying",
            current: String::new(),
            done_bytes: 0,
            verified_bytes: 0,
            total_bytes: 0,
            done_files: 0,
            left_out: 0,
            complete: 0,
            last_arrived: false,
            landed_in: BTreeSet::new(),
            total_files: 0,
            skipped: 0,
            verified: 0,
            failed: Vec::new(),
            pending: Vec::new(),
            list_into: None,
            planned: Vec::new(),
            file: None,
            last_hash: None,
            asked_about: Vec::new(),
            choices: HashMap::new(),
            asked: false,
            set_aside: None,
            ran: Duration::ZERO,
            ran_from: None,
            checking: Duration::ZERO,
            untouched_checked: 0,
            untouched_bytes: 0,
            measured: false,
            sizes: Vec::new(),
            last_emit: Instant::now(),
            label: None,
            bytes_before: 0,
            more_parts: false,
            bytes_shown: 0,
            written: HashMap::new(),
            arrived: Default::default(),
            arrived_dirs: Default::default(),
            unlock: false,
            unlocked: Vec::new(),
            arrived_in: Default::default(),
            arrived_as: Default::default(),
            moved: Default::default(),
            behind: Default::default(),
            #[cfg(test)]
            trip: Default::default(),
            #[cfg(test)]
            checks: Default::default(),
            src: Fs::Local,
            dst: Fs::Local,
            shown: Vec::new(),
            pre_verified: Default::default(),
        }
    }

    /// What the job is called ("copy", "move"), whatever `op` it runs with.
    pub(crate) fn set_name(&mut self, name: &'static str) {
        self.label = Some(name);
    }

    /// Makes `measure` report the files it finds, for the job's file list.
    pub(crate) fn list_files(&mut self, dest: &Path) {
        self.list_into = Some(dest.to_path_buf());
    }

    /// Bytes and files the job will transfer, counted without `measure`.
    pub(crate) fn set_totals(&mut self, total_bytes: u64, total_files: u64) {
        (self.total_bytes, self.total_files, self.measured) = (total_bytes, total_files, true);
    }

    /// A file result from work done outside the engine (Proton Drive), with addresses as shown.
    pub(crate) fn note(&mut self, src: String, dst: String, status: &'static str, size: u64, error: Option<String>) {
        self.done_files += 1;
        self.left_out += u64::from(!matches!(status, "done" | "verified"));
        self.complete += u64::from(status == "complete");
        match status {
            "skipped" => self.skipped += 1,
            "verified" => self.verified += 1,
            _ => {}
        }
        let ev = FileEvent { src, dst, status, size, error, hash: None };
        if status == "failed" {
            self.failed.push(ev.clone());
        }
        self.pending.push(ev);
        self.emit(false);
    }

    /// Progress of checking files against their checksums outside the engine.
    pub(crate) fn verify_step(&mut self, current: &str, verified_bytes: u64) -> bool {
        self.set_phase("verifying");
        self.current = current.to_string();
        self.verified_bytes = verified_bytes;
        self.emit(false);
        !self.cancelled()
    }

    /// Shows files from `scratch` as coming from `from` (its address) in the file list.
    pub(crate) fn show_as(&mut self, scratch: PathBuf, from: String) {
        self.shown.push((scratch, from));
    }

    /// Marks a scratch file or folder (all of whose files were checked) as verified.
    pub(crate) fn mark_verified(&mut self, p: PathBuf, files: u64) {
        self.pre_verified.insert(p);
        self.verified += files;
    }

    /// Whether a failure was reported for the source `shown` or anything below it.
    pub(crate) fn failed_under(&self, shown: &str) -> bool {
        let below = format!("{shown}/");
        self.failed.iter().any(|f| f.src == shown || f.src.starts_with(&below))
    }

    fn display_src(&self, src: &Path) -> String {
        for (scratch, from) in &self.shown {
            if let Ok(rest) = src.strip_prefix(scratch) {
                let rest = rest.to_string_lossy();
                return if rest.is_empty() { from.clone() } else { format!("{from}/{rest}") };
            }
        }
        self.src.display(src)
    }

    /// Copies from or to a server instead of this computer.
    pub fn set_fs(&mut self, src: Fs, dst: Fs) {
        (self.src, self.dst) = (src, dst);
    }

    /// Reconnects to a server that went away (while the job waited in the queue).
    pub fn refresh_fs(&mut self) {
        self.src.refresh();
        self.dst.refresh();
    }

    /// Whether the last bytes of a partial destination match the source at the same offset.
    fn partial_matches(&self, src: &Path, dst: &Path, len: u64) -> io::Result<bool> {
        let n = len.min(RESUME_CHECK);
        Ok(self.src.read_at(src, len - n, n as usize)? == self.dst.read_at(dst, len - n, n as usize)?)
    }

    fn op_name(&self) -> &'static str {
        self.label.unwrap_or(if self.op == Op::Copy { "copy" } else { "move" })
    }

    /// For archive jobs: what to call the job, and its size, known from the archive's index.
    pub fn set_label(&mut self, label: &'static str, total_bytes: u64, total_files: u64) {
        self.label = Some(label);
        (self.total_bytes, self.total_files, self.measured) = (total_bytes, total_files, true);
    }

    /// The next of an unpack job's archives starts, `bytes_before` bytes into the job.
    pub fn next_part(&mut self, bytes_before: u64, more: bool) {
        (self.bytes_before, self.done_bytes, self.more_parts) = (bytes_before, bytes_before, more);
        // Archives holding the same names meet as separate unpackings would.
        self.written.clear();
    }

    /// Progress of an archive step (extracting, packing) that isn't a file copy.
    /// Returns false when the job is cancelled; holds here while it's paused.
    pub fn step(&mut self, phase: &'static str, current: &str, done_bytes: u64) -> bool {
        if self.ctl.is_paused() {
            self.announce("paused");
            self.ctl.wait_unpaused();
            self.state = "running";
        }
        self.set_phase(phase);
        self.state = "running";
        if self.current != current {
            self.current = current.to_string();
        }
        self.done_bytes = self.bytes_before + done_bytes;
        self.emit(false);
        !self.cancelled()
    }

    #[cfg(test)]
    pub(crate) fn failures(&self) -> Vec<String> {
        self.failed.iter().map(|f| format!("{} -> {}: {}", f.src, f.dst, f.error.as_deref().unwrap_or(""))).collect()
    }

    /// Bytes and files to transfer, as counted by `measure`.
    pub fn totals(&self) -> (u64, u64) {
        (self.total_bytes, self.total_files)
    }

    /// Ends an archive job that has no file copy step of its own (packing).
    pub fn finish_step(&mut self, out: &Path, result: std::io::Result<()>) {
        match result {
            Ok(()) => {
                self.done_files = self.total_files;
                self.done_bytes = self.total_bytes;
                self.record(out, out, "done", self.total_bytes, None);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => self.record(out, out, "failed", 0, Some(e.to_string())),
        }
        self.announce("done");
    }

    /// Starts the copy part of an extraction over: files are moved from the scratch folder.
    pub fn restart_counts(&mut self) {
        self.done_bytes = self.bytes_before;
        self.set_phase("copying");
    }

    fn cancelled(&self) -> bool {
        #[cfg(test)]
        {
            // Every place the engine checks for Cancel, counted; `trip` cancels at the n-th.
            self.checks.set(self.checks.get() + 1);
            let n = self.trip.get();
            if n > 0 {
                self.trip.set(n - 1);
                if n == 1 {
                    self.ctl.cancel();
                }
            }
        }
        self.ctl.cancelled()
    }

    pub fn announce(&mut self, state: &'static str) {
        // One archive done is not the job done.
        self.state = if state == "done" && self.more_parts { "running" } else { state };
        self.emit(true);
    }

    fn passes(&self) -> u64 {
        if self.verify.is_some() { 2 } else { 1 }
    }

    /// Leaves a file's bytes, done without being read, out of the speeds.
    fn leave_out(&mut self, len: u64) {
        self.untouched_bytes += len * self.passes();
        self.untouched_checked += len * (self.passes() - 1);
    }

    /// Bytes copied and bytes read back to verify: what counts as done, less what was left as
    /// it was.
    fn copied_checked(&self, done: u64) -> (u64, u64) {
        let copied = done.saturating_sub(self.untouched_bytes - self.untouched_checked);
        (copied, self.verified_bytes.saturating_sub(self.untouched_checked))
    }

    fn set_phase(&mut self, phase: &'static str) {
        // The time so far belongs to the phase ending.
        self.clock();
        self.phase = phase;
    }

    /// Adds the time since the last report to the job's running time, if it was running then.
    fn clock(&mut self) {
        if let Some(t) = self.ran_from.take() {
            let spent = t.elapsed();
            self.ran += spent;
            if self.phase == "verifying" {
                self.checking += spent;
            }
        }
        if self.state == "running" {
            self.ran_from = Some(Instant::now());
        }
    }

    fn emit(&mut self, force: bool) {
        self.clock();
        if !force && self.last_emit.elapsed() < Duration::from_millis(100) {
            return;
        }
        self.last_emit = Instant::now();
        let files = std::mem::take(&mut self.pending);
        // Unpacking counts each archive twice over, extracting it and then moving it into
        // place: the bar stays put for the second, it doesn't start the archive again.
        if self.label == Some("extract") {
            self.bytes_shown = self.bytes_shown.max(self.done_bytes);
        }
        let p = Progress {
            ran: self.ran.as_secs_f64(),
            check_secs: self.checking.as_secs_f64(),
            copied: self.copied_checked(if self.label == Some("extract") { self.bytes_shown } else { self.done_bytes }).0,
            checked: self.copied_checked(self.done_bytes).1,
            id: self.id,
            op: self.op_name(),
            state: self.state,
            phase: self.phase,
            current: self.current.clone(),
            done_bytes: if self.label == Some("extract") { self.bytes_shown } else { self.done_bytes },
            verified_bytes: self.verified_bytes,
            total_bytes: self.total_bytes,
            verify: self.verify,
            done_files: self.done_files,
            total_files: self.total_files,
            files,
            planned: std::mem::take(&mut self.planned),
            file: self.file.as_ref().map(|(src, size, done, checked)| {
                let got = if self.phase == "verifying" { self.verified_bytes.saturating_sub(*checked) } else { self.done_bytes.saturating_sub(*done) };
                (src.clone(), got.min(*size), *size)
            }),
        };
        (self.on_progress)(p);
    }

    fn record(&mut self, src: &Path, dst: &Path, status: &'static str, size: u64, error: Option<String>) {
        let status = if status == "done" && self.pre_verified.contains(src) { "verified" } else { status };
        let hash = self.last_hash.take().filter(|_| status == "verified");
        self.last_arrived = matches!(status, "done" | "verified");
        if (self.last_arrived || status == "complete")
            && self.dst.is_local()
            && let Some(folder) = dst.parent()
            && !self.landed_in.contains(folder)
        {
            self.landed_in.insert(folder.to_path_buf());
        }
        let error = match error {
            Some(e) if e.ends_with("(os error 13)") && !e.starts_with("copied") && self.locked(&self.dst, dst.parent()) => {
                Some(format!("the destination folder{READ_ONLY}"))
            }
            e => e,
        };
        let ev = FileEvent {
            hash,
            src: self.display_src(src),
            dst: self.dst.display(dst),
            status,
            size,
            error,
        };
        if status == "failed" {
            self.failed.push(ev.clone());
        }
        if self.op == Op::Move && matches!(status, "done" | "verified" | "complete") {
            self.arrived.insert(src.to_path_buf(), dst.to_path_buf());
            self.arrived_within(src.parent());
        }
        self.pending.push(ev);
    }

    /// Holds here while paused, with no files open. Errors if cancelled meanwhile.
    fn pause_point(&mut self) -> io::Result<()> {
        if self.ctl.is_paused() {
            // No files open while paused, so the drive can be unmounted.
            self.behind.forget();
            let prev = self.state;
            self.announce("paused");
            self.ctl.wait_unpaused();
            self.announce(prev);
        }
        if self.cancelled() { Err(interrupted()) } else { Ok(()) }
    }

    /// Counts what `work` will transfer, so a queued job can already show its size. On a big
    /// tree this takes a while (minutes for some 100 000 files on a USB drive), so the count
    /// is shown as it grows, and Cancel stops it.
    pub fn measure(&mut self, work: &[(PathBuf, Option<PathBuf>)]) {
        self.state = "scanning";
        (self.total_bytes, self.total_files) = (0, 0);
        self.sizes = Vec::with_capacity(work.len());
        self.emit(true);
        if self.src.is_local() {
            return self.measure_local(work);
        }
        let src = std::mem::replace(&mut self.src, Fs::Local);
        let targets = self.targets(work);
        for (i, (s, _)) in work.iter().enumerate() {
            let mut m = space::Measured::default();
            let mut found = Vec::new();
            let list = self.list_into.is_some();
            let finished = src.walk_until(s, &mut |path, meta| {
                if meta.is_dir {
                    m.dirs += 1;
                } else {
                    self.total_bytes += meta.len;
                    self.total_files += 1;
                    if meta.is_file {
                        m.files.push(meta.len);
                    }
                    if list && found.len() < PLAN_CAP {
                        found.push((path.to_path_buf(), meta.len));
                    }
                }
                // Not `emit` with the list half made: it goes in one piece, below.
                self.emit(false);
                !self.ctl.cancelled()
            });
            self.sizes.push(m);
            // Shown as the server's paths, not this computer's.
            let now = std::mem::replace(&mut self.src, src.clone());
            self.plan(found, s, &targets[i]);
            self.src = now;
            if !finished {
                break;
            }
        }
        self.src = src;
        self.measured = true;
        self.emit(true);
    }

    /// `measure` for this computer's drives, several folders at a time: on a drive behind FUSE
    /// (NTFS through ntfs-3g) every file's details are a round trip, and four threads take
    /// less than half as long as one.
    fn measure_local(&mut self, work: &[(PathBuf, Option<PathBuf>)]) {
        let files = AtomicU64::new(0);
        let bytes = AtomicU64::new(0);
        let targets = self.targets(work);
        for (i, (s, _)) in work.iter().enumerate() {
            let ctl = self.ctl.clone();
            let list = std::sync::Mutex::new(Vec::new());
            let listed = self.list_into.is_some().then_some(&list);
            let m = std::thread::scope(|scope| {
                let walker = scope.spawn(|| count_local(s, &files, &bytes, &|| ctl.cancelled(), listed));
                while !walker.is_finished() {
                    std::thread::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 50 }));
                    (self.total_files, self.total_bytes) = (files.load(Relaxed), bytes.load(Relaxed));
                    self.emit(false);
                }
                walker.join().unwrap_or_default()
            });
            self.sizes.push(m);
            self.plan(list.into_inner().unwrap(), s, &targets[i]);
            if self.cancelled() {
                break;
            }
        }
        (self.total_files, self.total_bytes) = (files.load(Relaxed), bytes.load(Relaxed));
        self.measured = true;
        self.emit(true);
    }

    /// Adds one source's files to the list to send, in the order they will be copied.
    fn plan(&mut self, mut found: Vec<(PathBuf, u64)>, source: &Path, target: &Path) {
        found.sort();
        let room = PLAN_CAP.saturating_sub(self.planned.len());
        let shown: Vec<(String, u64, String)> = found
            .iter()
            .take(room)
            .map(|(p, len)| {
                let dst = match p.strip_prefix(source) {
                    Ok(rest) if !rest.as_os_str().is_empty() => target.join(rest),
                    _ => target.to_path_buf(),
                };
                (self.display_src(p), *len, self.dst.display(&dst))
            })
            .collect();
        self.planned.extend(shown);
    }

    /// Where each source of `work` will go, as `run` decides it; nothing if no list is wanted.
    fn targets(&mut self, work: &[(PathBuf, Option<PathBuf>)]) -> Vec<PathBuf> {
        let Some(dest) = self.list_into.clone() else { return vec![PathBuf::new(); work.len()] };
        // Several sources make the folder they go into, if it isn't there.
        let made = work.len() > 1 && work.iter().all(|(_, t)| t.is_none()) && !self.dst.exists(&dest);
        let into_dir = made || self.dst.stat(&dest).is_ok_and(|m| m.is_dir);
        work.iter()
            .map(|(src, target)| match (target, src.file_name()) {
                (Some(t), _) => t.clone(),
                (None, Some(name)) if into_dir => dest.join(name),
                _ => dest.clone(),
            })
            .collect()
    }

    pub fn asks(&self) -> bool {
        self.conflict == Conflict::Ask
    }

    /// The files of `work` that are already at their destination: the first `CLASHES_SHOWN`,
    /// and how many there are.
    pub fn clashes(&mut self, work: &[(PathBuf, Option<PathBuf>)], dest: &Path) -> (Vec<Clash>, u64) {
        self.state = "scanning";
        self.asked_about.clear();
        let (mut found, mut total) = (Vec::new(), 0);
        let into_dir = self.dst.stat(dest).is_ok_and(|m| m.is_dir);
        for (src, target) in work {
            let target = match (target, src.file_name()) {
                (Some(t), _) => t.clone(),
                (None, Some(name)) if into_dir => dest.join(name),
                (None, Some(_)) => dest.to_path_buf(),
                (None, None) => continue,
            };
            if !(self.src.same_as(&self.dst) && *src == target) {
                self.find_clashes(src, &target, &mut found, &mut total);
            }
        }
        (found, total)
    }

    fn find_clashes(&mut self, src: &Path, dst: &Path, found: &mut Vec<Clash>, total: &mut u64) {
        if self.cancelled() || src.components().count() > 1000 {
            return;
        }
        // Nothing there: nothing below it can be there either.
        let Ok(there) = self.dst.lstat(dst) else { return };
        let Ok(mine) = self.src.lstat(src) else { return };
        self.emit(false);
        if mine.is_dir && there.is_dir {
            let mut children = self.src.read_dir(src).unwrap_or_default();
            children.sort();
            for child in children {
                if let Some(name) = child.file_name() {
                    self.find_clashes(&child, &dst.join(name), found, total);
                }
            }
        } else if !there.is_dir {
            // (A folder in the way of a file is not a choice: it stays, and the file fails.)
            *total += 1;
            if found.len() < CLASHES_SHOWN {
                found.push(Clash {
                    src: self.display_src(src),
                    src_len: mine.len,
                    src_time: seconds(mine.mtime),
                    dst_len: there.len,
                    dst_time: seconds(there.mtime),
                });
                self.asked_about.push(dst.to_path_buf());
            }
        }
    }

    /// The answer to `clashes`: what to do with every file, and with some of those listed
    /// (by their place in the list) something else.
    pub fn answer(&mut self, all: Conflict, each: &[(usize, Conflict)]) {
        self.conflict = all;
        self.asked = true;
        self.choices = each.iter().filter_map(|&(i, c)| Some((self.asked_about.get(i)?.clone(), c))).collect();
    }

    /// `work` holds sources, each with an exact target or None to go into/onto `dest`.
    pub fn run(&mut self, work: Vec<(PathBuf, Option<PathBuf>)>, dest: PathBuf) {
        if !self.measured {
            self.measure(&work);
        }
        if self.cancelled() {
            self.announce("cancelled");
            return;
        }
        self.state = "running";
        self.emit(true);
        let explicit = work.iter().any(|(_, d)| d.is_some());
        if !explicit && work.len() > 1 && !self.dst.exists(&dest)
            && let Err(e) = self.dst.create_dir_all(&dest) {
                self.record(&dest, &dest, "failed", 0, Some(e.to_string()));
                self.announce("done");
                return;
            }
        // An existing directory receives the sources; otherwise `dest` is the new name.
        let into_dir = self.dst.stat(&dest).is_ok_and(|m| m.is_dir);
        // Only the free-space check below uses the counted sizes.
        let sizes = std::mem::take(&mut self.sizes);
        let (work, known): (Vec<(PathBuf, PathBuf)>, Vec<Option<&space::Measured>>) = work
            .into_iter()
            .enumerate()
            .filter_map(|(i, (src, target))| {
                let target = match target {
                    Some(t) => t,
                    None if into_dir => dest.join(src.file_name()?),
                    None => dest.clone(),
                };
                Some(((src, target), sizes.get(i)))
            })
            .unzip();
        // Fail up front, rather than when the drive fills halfway through.
        let mut blocked = vec![false; work.len()];
        let (src_fs, dst_fs) = (self.src.clone(), self.dst.clone());
        let choices = self.choices.clone();
        let shortfalls = space::check(&work, &known, self.op == Op::Move, (self.conflict, &choices), &src_fs, &dst_fs, &mut || {
            self.emit(false);
            !self.cancelled()
        });
        for (short, items) in shortfalls {
            for i in items {
                blocked[i] = true;
                self.record(&work[i].0, &work[i].1, "failed", 0, Some(short.to_string()));
            }
        }
        for ((src, target), blocked) in work.iter().zip(blocked) {
            if self.cancelled() {
                break;
            }
            if blocked {
                continue;
            }
            if let Err(e) = self.transfer_one(src, target)
                && e.kind() != io::ErrorKind::Interrupted {
                    self.record(src, target, "failed", 0, Some(e.to_string()));
                }
        }
        self.relock();
        self.current.clear();
        // Done means on the drive: the last few MB (see WriteBehind), not gigabytes.
        if self.cancelled() {
            self.behind.forget();
        } else {
            self.behind.settle();
        }
        self.announce(if self.cancelled() { "cancelled" } else { "done" });
    }

    fn transfer_one(&mut self, src: &Path, target: &Path) -> io::Result<()> {
        let renamed;
        // (Asked about, the files were listed one by one: folders then merge, and the choice is
        // applied to each file in them.)
        let target = if self.conflict == Conflict::Rename && !self.asked && self.dst.exists(target) {
            renamed = unique_name(&self.dst, target);
            &renamed
        } else {
            target
        };
        let same_fs = self.src.same_as(&self.dst);
        if same_fs && src == target {
            return Err(io::Error::other("source and destination are the same"));
        }
        if same_fs && target.starts_with(src) {
            return Err(io::Error::other("cannot copy a directory into itself"));
        }
        // The same checks by identity, not by spelling: on a drive that ignores case
        // ("Photos" and "photos") or through a link, a different path can be the same file or
        // a folder inside the source. Copying or moving onto itself would delete it.
        if same_fs && let Some(id) = self.src.lstat(src).ok().and_then(|m| m.id) {
            if self.dst.lstat(target).ok().and_then(|m| m.id) == Some(id) {
                return Err(io::Error::other("source and destination are the same file (spelled differently)"));
            }
            if target.ancestors().skip(1).any(|a| self.dst.stat(a).ok().and_then(|m| m.id) == Some(id)) {
                return Err(io::Error::other("cannot copy a folder into itself (the destination is inside it, through a link or another spelling)"));
            }
        }
        let (src_local, dst_local) = (self.src.is_local(), self.dst.is_local());
        if self.op == Op::Move && same_fs && !self.dst.exists(target) {
            // Moving a folder to another one changes its "..", so it has to be writable too.
            self.unlock(src_local, src.parent());
            self.unlock(src_local, Some(src));
            self.unlock(dst_local, target.parent());
            if self.rename_into_place(src, target).is_ok() {
                self.follow(src, target);
                self.renamed(src, target);
                return Ok(());
            }
        }
        self.unlock(dst_local, target.parent());
        // A move that couldn't remove what it copied would only leave two of everything.
        if self.op == Op::Move {
            self.unlock(src_local, src.parent());
            if self.locked(&self.src, src.parent()) {
                return Err(locked_error(src.parent().unwrap_or(src)));
            }
        }
        // Different filesystem or merge into an existing directory: copy, then remove.
        let result = self.copy_tree(src, target);
        // Also after a cancel: what arrived is at the destination, so the source of it goes,
        // and moving again later only has the rest left to do.
        if self.op == Op::Move {
            self.set_phase("removing");
            self.remove_arrived(src);
            self.set_phase("copying");
            self.emit(true);
            self.arrived.clear();
            self.arrived_dirs.clear();
            self.arrived_in.clear();
            self.arrived_as.clear();
            self.moved.clear();
        }
        result
    }

    /// Lets this job write into the user's read-only folders, where it has to (see `unlock`).
    pub fn allow_read_only(&mut self) {
        self.unlock = true;
    }

    fn locked(&self, fs: &Fs, folder: Option<&Path>) -> bool {
        fs.is_local() && folder.is_some_and(is_locked)
    }

    /// Gives the owner write permission on a read-only folder until the job ends, if allowed.
    fn unlock(&mut self, local: bool, folder: Option<&Path>) {
        if let Some(f) = folder.filter(|f| self.unlock && local && is_locked(f))
            && let Ok(m) = std::fs::symlink_metadata(f)
        {
            let mode = m.permissions().mode() & 0o7777;
            if std::fs::set_permissions(f, std::fs::Permissions::from_mode(mode | 0o200)).is_ok() {
                self.unlocked.push((f.to_path_buf(), mode));
            }
        }
    }

    /// An unlocked folder, or a folder above it, was renamed: the permissions go back there.
    fn follow(&mut self, from: &Path, to: &Path) {
        for (path, _) in &mut self.unlocked {
            if let Ok(rest) = path.strip_prefix(from) {
                *path = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            }
        }
    }

    fn relock(&mut self) {
        // The innermost first: a folder that isn't searchable would hide those inside it.
        for (path, mode) in std::mem::take(&mut self.unlocked).into_iter().rev() {
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode));
            }
        }
    }

    /// Renames without ever replacing: something may have taken the name since it was looked
    /// for. (Where a drive can't promise that, the look has to do.)
    fn rename_into_place(&self, src: &Path, target: &Path) -> io::Result<()> {
        match self.src.rename_new(src, target) {
            Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) => self.src.rename(src, target),
            r => r,
        }
    }

    /// Counts what a move renamed into place, as if copied.
    fn renamed(&mut self, src: &Path, target: &Path) {
        let (mut b, mut n) = (0, 0);
        for (path, m) in self.dst.walk_files(target) {
            (b, n) = (b + m.len, n + 1);
            if let Some(id) = m.id {
                self.written.insert(id, path);
            }
        }
        self.done_bytes += b;
        self.verified_bytes += if self.verify.is_some() { b } else { 0 };
        // Renamed into place: nothing was read.
        self.leave_out(b);
        self.done_files += n;
        self.moved.insert(src.to_path_buf());
        self.record(src, target, "done", b, None);
        self.emit(false);
    }

    /// After a move: removes the sources that arrived (see `arrived`) below `src`, and folders
    /// left empty by that. Returns whether `src` is gone. An original that arrived but can't be
    /// removed (a read-only drive, one unplugged) is reported, so the move doesn't look done.
    fn remove_arrived(&mut self, src: &Path) -> bool {
        // Renamed into the destination: gone from here already.
        if self.moved.contains(src) {
            return true;
        }
        let arrived_below = |t: &Transfer| t.arrived_in.contains(src) || t.arrived.contains_key(src);
        if !arrived_below(self) {
            return false;
        }
        self.current = src.to_string_lossy().into_owned();
        self.emit(false);
        let m = match self.src.lstat(src) {
            Ok(m) => m,
            Err(e) => {
                if arrived_below(self) {
                    self.record_kept(src, &e);
                }
                return false;
            }
        };
        if !m.is_dir {
            if !self.arrived.contains_key(src) {
                return false;
            }
            // Saved into since it was copied (a long move): the copy is older, so the source stays.
            if let Some(&(len, mtime)) = self.arrived_as.get(src)
                && (m.len != len || m.mtime != mtime)
            {
                self.record(src, src, "failed", 0, Some("changed after it was copied: the original was kept, copy it again".into()));
                return false;
            }
            return match self.src.remove_file(src) {
                Ok(()) => true,
                Err(e) => {
                    self.record_kept(src, &e);
                    false
                }
            };
        }
        let children = match self.src.read_dir(src) {
            Ok(c) => c,
            Err(e) => {
                if arrived_below(self) {
                    self.record_kept(src, &e);
                }
                return false;
            }
        };
        let mut all = true;
        for child in children {
            all &= self.remove_arrived(&child);
        }
        // A folder goes once everything in it went; one that still holds a file that was
        // skipped, failed or not reached stays, as it should.
        if !all {
            return false;
        }
        match self.src.remove_dir(src) {
            Ok(()) => true,
            Err(e) => {
                self.record_kept(src, &e);
                false
            }
        }
    }

    /// Notes that `dir` (and so each folder above it) has something that arrived, or exists at
    /// the destination itself: removing the originals has to look inside.
    fn arrived_within(&mut self, dir: Option<&Path>) {
        for d in dir.into_iter().flat_map(Path::ancestors) {
            if !self.arrived_in.insert(d.to_path_buf()) {
                break;
            }
        }
    }

    /// Recorded with where the copy went, not the source: Retry copies to what is recorded.
    fn record_kept(&mut self, src: &Path, e: &io::Error) {
        let dst = self.arrived.get(src).or_else(|| self.arrived_dirs.get(src)).cloned().unwrap_or_else(|| src.to_path_buf());
        let locked = e.kind() == io::ErrorKind::PermissionDenied && self.locked(&self.src, src.parent());
        let why = if locked { format!("its folder{READ_ONLY}") } else { e.to_string() };
        self.record(src, &dst, "failed", 0, Some(format!("copied, but the original couldn't be removed: {why}")));
    }

    fn remember(&mut self, dst: &Path) {
        // A server doesn't give (device, inode): no need to ask.
        if !self.dst.is_local() {
            return;
        }
        if let Some(id) = self.dst.lstat(dst).ok().and_then(|m| m.id) {
            self.written.insert(id, dst.to_path_buf());
        }
    }

    /// Applies the conflict policy to an existing destination.
    fn resolve(&mut self, src_meta: &Meta, src: &Path, dst: &Path) -> io::Result<Target> {
        let rule = self.choices.get(dst).copied().unwrap_or(self.conflict);
        self.set_aside = None;
        // Resume only finishes what an earlier copy started: something of another kind under
        // the name (a file where a folder goes, a link where a file goes) is not that.
        if rule == Conflict::Resume
            && let Ok(e) = self.dst.lstat(dst)
            && !(e.is_file && src_meta.is_file)
            && !(e.is_symlink && src_meta.is_symlink)
        {
            let kind = if e.is_symlink { "link" } else if e.is_dir { "folder" } else { "file" };
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("a {kind} of that name is in the way; it was left as it is (rename or remove it first)"),
            ));
        }
        // Resume continues the hidden part file an interrupted copy left, if it matches.
        if rule == Conflict::Resume && src_meta.is_file {
            let part = part_path(dst);
            let made_from_this = || {
                let mut mark = String::new();
                self.dst.open_read(&part_src_path(dst), 0, false).and_then(|mut r| r.read_to_string(&mut mark)).is_ok() && mark.trim() == source_mark(src_meta)
            };
            if let Some(pm) = self.dst.lstat(&part).ok().filter(|m| m.is_file && m.len > 0 && m.len <= src_meta.len)
                && made_from_this()
                && self.partial_matches(src, &part, pm.len)?
            {
                return Ok(Target::Write(dst.to_path_buf(), pm.len));
            }
        }
        let Ok(existing) = self.dst.lstat(dst) else { return Ok(Target::Write(dst.to_path_buf(), 0)) };
        if existing.id.is_some() && existing.id == src_meta.id && self.src.same_as(&self.dst) {
            return Err(io::Error::other("source and destination are the same file (spelled differently)"));
        }
        if let Some(first) = existing.id.and_then(|id| self.written.get(&id)).filter(|_| !existing.is_dir) {
            let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("“{}” was already copied there as “{}”: the drive doesn't tell upper and lower case apart, so they would be one file", name(dst), name(first)),
            ));
        }
        // Moving after a crash, or after a copy of the same files: what is already there the
        // same arrived, so its source may go. A file is the same when size and date match and
        // then the content, compared (size and date alone aren't enough to delete anything:
        // files written within one clock tick share a date); a link when it points to the same
        // place. Copies just skip as before.
        if self.op == Op::Move && matches!(rule, Conflict::Skip | Conflict::Older | Conflict::Different) {
            let same = if existing.is_symlink && src_meta.is_symlink {
                self.src.read_link(src)? == self.dst.read_link(dst)?
            } else {
                existing.is_file
                    && src_meta.is_file
                    && existing.len == src_meta.len
                    && same_time(existing.mtime, src_meta.mtime)
                    && self.hash_file(src, Algo::Xxh3, false)? == self.hash_file(dst, Algo::Xxh3, true)?
            };
            if same {
                return Ok(Target::Complete);
            }
        }
        match rule {
            Conflict::Overwrite | Conflict::RenameOld => {}
            // Unanswered (a job that can't ask) leaves what is there.
            Conflict::Skip | Conflict::Ask => return Ok(Target::Skip),
            Conflict::Different => {
                let same = if existing.is_symlink && src_meta.is_symlink {
                    self.src.read_link(src)? == self.dst.read_link(dst)?
                } else {
                    existing.is_file && src_meta.is_file && existing.len == src_meta.len && same_time(existing.mtime, src_meta.mtime)
                };
                if same {
                    return Ok(Target::Skip);
                }
            }
            Conflict::Rename => return Ok(Target::Write(unique_name(&self.dst, dst), 0)),
            Conflict::Older => {
                if !older_by_more_than_precision(existing.mtime, src_meta.mtime) {
                    return Ok(Target::Skip);
                }
            }
            Conflict::Resume if existing.is_file && src_meta.is_file => {
                let (have, want) = (existing.len, src_meta.len);
                // Completed copies get the source's mtime; partial ones are newer. A move only
                // removes the source of a file compared equal (size and date can match by chance).
                if have == want
                    && same_time(existing.mtime, src_meta.mtime)
                    && (self.op == Op::Copy || self.hash_file(src, Algo::Xxh3, false)? == self.hash_file(dst, Algo::Xxh3, true)?)
                {
                    return Ok(Target::Complete);
                }
                // A partial file under the real name (as copies before 0.25.6 left them).
                let not_older = !older_by_more_than_precision(existing.mtime, src_meta.mtime);
                if have > 0 && have < want && not_older && self.partial_matches(src, dst, have)? {
                    self.dst.rename(dst, &part_path(dst))?;
                    return Ok(Target::Write(dst.to_path_buf(), have));
                }
                // A broken copy under the real name (smaller and newer than the source, as copies
                // before 0.25.6 left them) starts over. Any other file is another file: only an
                // older one is replaced.
                // (Not older allows for the drive's precision: a server keeps whole seconds.)
                let broken_copy = have < want && not_older;
                if !broken_copy && !older_by_more_than_precision(existing.mtime, src_meta.mtime) {
                    return Ok(Target::Skip);
                }
            }
            // Two links (the rest was refused above): as for files, only an older one is replaced.
            Conflict::Resume => {
                if self.src.read_link(src)? == self.dst.read_link(dst)? {
                    return Ok(Target::Complete);
                }
                if !older_by_more_than_precision(existing.mtime, src_meta.mtime) {
                    return Ok(Target::Skip);
                }
            }
        }
        // A folder is never deleted to make room for a file or a link: that would take
        // everything in it (an older folder under "Overwrite older", or an archive's link).
        if existing.is_dir && !src_meta.is_dir {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a folder of that name is in the way; it was left as it is (rename or remove it first)",
            ));
        }
        // Nor is a link to a folder replaced by a folder: where it led would be lost.
        if existing.is_symlink && src_meta.is_dir && rule != Conflict::RenameOld && self.dst.stat(dst).is_ok_and(|m| m.is_dir) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a link to a folder is in the way; it was left as it is (rename or remove it first, or copy into the folder it leads to)",
            ));
        }
        // A file replacing a file stays until its replacement is complete (put_in_place renames
        // over it); a link in the way, or one being copied, has to go first.
        // To keep both, the one there is moved aside instead: a file only once its replacement
        // is complete, so a failed copy leaves it under its name.
        let keep = rule == Conflict::RenameOld && !existing.is_dir;
        if !(existing.is_file && src_meta.is_file) {
            if keep {
                self.dst.rename(dst, &unique_name(&self.dst, dst))?;
            } else {
                self.dst.remove_all(dst)?;
            }
        } else if keep {
            self.set_aside = Some(dst.to_path_buf());
        }
        Ok(Target::Write(dst.to_path_buf(), 0))
    }

    /// Copies a file or tree. Failures below `src` are recorded and skipped;
    /// only cancellation (or failure to stat `src` itself) is returned.
    fn copy_tree(&mut self, src: &Path, dst: &Path) -> io::Result<()> {
        if self.cancelled() {
            return Err(interrupted());
        }
        // A tree deeper than any real one is a loop (a server's odd names, a link the checks
        // above can't see): stop rather than overflow the stack.
        if src.components().count() > 1000 || dst.components().count() > 1000 {
            return Err(io::Error::other("folders nested more than 1000 deep: a loop? not copied"));
        }
        let meta = self.src.lstat(src)?;
        if !meta.is_dir {
            return self.copy_file_entry(src, dst, &meta);
        }
        if self.op == Op::Move {
            self.unlock(self.src.is_local(), Some(src));
            if self.locked(&self.src, Some(src)) {
                self.record(src, dst, "failed", 0, Some(locked_error(src).to_string()));
                return Ok(());
            }
        }
        // Directories merge into an existing directory of the same name.
        let mut made = true;
        let dst = match self.dst.lstat(dst) {
            Ok(m) if m.is_dir => {
                made = false;
                dst.to_path_buf()
            }
            _ => match self.resolve(&meta, src, dst)? {
                Target::Write(d, _) => d,
                Target::Skip | Target::Complete => {
                    self.skipped += 1;
                    self.record(src, dst, "skipped", 0, None);
                    return Ok(());
                }
            },
        };
        if let Err(e) = self.dst.create_dir_all(&dst) {
            self.record(src, &dst, "failed", 0, Some(e.to_string()));
            return Ok(());
        }
        if !made {
            self.unlock(self.dst.is_local(), Some(&dst));
            // (A copy goes on: there may be nothing to write, and each file says so if not.)
            if self.op == Op::Move && self.locked(&self.dst, Some(&dst)) {
                self.record(src, &dst, "failed", 0, Some(format!("the destination folder{READ_ONLY}")));
                return Ok(());
            }
        }
        if self.op == Op::Move {
            // Its originals may go, empty folders too, once everything in them arrived.
            self.arrived_within(Some(src));
            self.arrived_dirs.insert(src.to_path_buf(), dst.clone());
        }
        let children = match self.src.read_dir(src) {
            Ok(mut c) => {
                c.sort();
                c
            }
            Err(e) => {
                self.record(src, &dst, "failed", 0, Some(e.to_string()));
                return Ok(());
            }
        };
        // A move on one drive into a folder that exists: what isn't there yet is renamed into
        // it, not copied (twice the work, and it could be refused for lack of space).
        let rename = self.op == Op::Move && self.src.same_as(&self.dst);
        for child in children {
            let to = dst.join(child.file_name().unwrap_or_default());
            let from = child;
            if rename {
                self.unlock(self.src.is_local(), Some(&from));
            }
            if rename && self.dst.rename_new(&from, &to).is_ok() {
                self.follow(&from, &to);
                self.renamed(&from, &to);
                continue;
            }
            match self.copy_tree(&from, &to) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                Err(e) => self.record(&from, &to, "failed", 0, Some(e.to_string())),
                Ok(()) => {}
            }
        }
        // The source's own permissions, not those it has while unlocked.
        let mode = self.unlocked.iter().find(|(p, _)| self.src.is_local() && p == src).map_or(meta.mode, |&(_, m)| m);
        // (A folder still locked stays as it is: the copy could not write there, and doesn't
        // get to open it up after all.)
        if made || !self.locked(&self.dst, Some(&dst)) {
            self.dst.set_mode(&dst, mode);
        }
        // A folder this copy made gets the source's date and attributes, now that what goes
        // in it is there (each file put in it changed its date). One that was there keeps its own.
        if made {
            if self.src.is_local() && self.dst.is_local() {
                Fs::copy_xattrs(src, &dst);
            }
            self.dst.set_mtime(&dst, meta.mtime);
        }
        Ok(())
    }

    fn copy_file_entry(&mut self, src: &Path, dst: &Path, meta: &Meta) -> io::Result<()> {
        let len = meta.len;
        let base = (self.done_bytes, self.verified_bytes);
        // Whatever happens to this file, the counters end up advanced by exactly its size.
        let settle = |t: &mut Transfer| {
            t.done_bytes = base.0 + len;
            t.verified_bytes = base.1 + if t.verify.is_some() { len } else { 0 };
            t.done_files += 1;
            t.left_out += u64::from(!t.last_arrived);
            t.emit(false);
        };
        // Checked before resolve(), which may remove a file being replaced.
        if !meta.is_file && !meta.is_symlink {
            // Named pipes, sockets and devices: opening a pipe would wait forever for a writer.
            self.skipped += 1;
            self.record(src, dst, "skipped", 0, Some("not a regular file (a named pipe, socket or device); not copied".into()));
            settle(self);
            return Ok(());
        }
        if meta.is_file && len > space::FAT_MAX_FILE && self.dst.volume(dst).is_some_and(|v| v.fat) {
            let why = format!("{} is too big for this drive: FAT can't store files over 4 GB (exFAT and NTFS can)", space::size(len));
            self.record(src, dst, "failed", len, Some(why));
            settle(self);
            return Ok(());
        }
        let (dst, mut offset) = match self.resolve(meta, src, dst) {
            Ok(Target::Write(d, o)) => (d, o),
            Ok(Target::Skip) => {
                self.skipped += 1;
                self.leave_out(len);
                self.record(src, dst, "skipped", len, None);
                settle(self);
                return Ok(());
            }
            Ok(Target::Complete) => {
                self.arrived_as.insert(src.to_path_buf(), (meta.len, meta.mtime));
                self.leave_out(len);
                self.complete += 1;
                self.record(src, dst, "complete", len, None);
                settle(self);
                return Ok(());
            }
            Err(e) => {
                self.record(src, dst, "failed", len, Some(e.to_string()));
                settle(self);
                return Ok(());
            }
        };
        self.current = src.to_string_lossy().into_owned();
        self.file = Some((self.display_src(src), len, base.0, base.1));
        self.last_hash = None;

        if meta.is_symlink {
            match self.src.read_link(src).and_then(|t| self.dst.symlink(&t, &dst)) {
                Ok(()) => {
                    self.remember(&dst);
                    self.record(src, &dst, "done", 0, None)
                }
                Err(e) => self.record(src, &dst, "failed", 0, Some(e.to_string())),
            }
            settle(self);
            return Ok(());
        }

        let part = part_path(&dst);
        let mark = part_src_path(&dst);
        let mut attempt = 0;
        // A file that goes in one piece isn't worth resuming: no mark for it, which on a
        // server saves five round trips per file.
        let resumable = meta.len > RESUMABLE;
        loop {
            self.done_bytes = base.0 + offset;
            self.verified_bytes = base.1;
            let marked = resumable && offset == 0;
            if marked && let Ok(mut w) = self.dst.open_write(&mark, 0) {
                let _ = w.write_all(source_mark(meta).as_bytes());
                let _ = w.finish(0o600, SystemTime::now(), false, None);
            }
            // The mark goes before the copy takes its name, so a mark never outlives its part.
            let unmark = |t: &Self| match resumable {
                false => Ok(()),
                true => match t.dst.remove_file(&mark) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
            };
            let copied = self.copy_and_verify(src, &part, meta, offset);
            // Whether what follows can only fail to give a finished copy its name.
            let complete = copied.is_ok();
            match copied.and_then(|v| unmark(self).and_then(|()| self.put_in_place(&part, &dst)).map(|()| v)) {
                Ok(verified) => {
                    if self.src.is_local() && self.dst.is_local() {
                        Fs::copy_xattrs(src, &dst);
                    }
                    self.remember(&dst);
                    self.verified += verified as u64;
                    self.arrived_as.insert(src.to_path_buf(), (meta.len, meta.mtime));
                    self.record(src, &dst, if verified { "verified" } else { "done" }, len, None);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    let _ = self.dst.remove_file(&part);
                    let _ = self.dst.remove_file(&mark);
                    return Err(e);
                }
                // Also while it was failing: a file being retried can be given up on.
                Err(e) if was_skipped(&e) || self.skip_point().is_err() => {
                    self.skip_file(src, &dst, &part, &mark, len, base);
                    break;
                }
                Err(e) if attempt < self.retries && retryable(&e) => {
                    attempt += 1;
                    offset = 0;
                    // A dropped server connection comes back for the next try.
                    self.src.refresh();
                    self.dst.refresh();
                    self.current = format!("{} — retry {attempt}/{} after: {e}", src.display(), self.retries);
                    self.emit(true);
                    if !self.ctl.sleep(self.retry_delay, self.file.as_ref().map(|f| f.0.as_str())) {
                        let _ = self.dst.remove_file(&part);
                        let _ = self.dst.remove_file(&mark);
                        return Err(interrupted());
                    }
                    if self.skip_point().is_err() {
                        self.skip_file(src, &dst, &part, &mark, len, base);
                        break;
                    }
                }
                Err(e) if complete && self.dst.lstat(&part).is_ok_and(|m| m.is_file) && !self.dst.exists(&dst) => {
                    // The copy is complete but couldn't take the real name, and the file it was
                    // to replace is gone already: keep the copy under its hidden name.
                    let shown = part.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.record(src, &dst, "failed", len, Some(format!("{e}; the copy is kept as “{shown}”")));
                    break;
                }
                Err(e) => {
                    // Only our own output: a file being replaced is still there, untouched.
                    let _ = self.dst.remove_file(&part);
                    let _ = self.dst.remove_file(&mark);
                    self.record(src, &dst, "failed", len, Some(e.to_string()));
                    break;
                }
            }
        }
        self.set_phase("copying");
        self.file = None;
        settle(self);
        Ok(())
    }

    /// Leaves a file out: what was written of it goes, what was there under its name stays.
    fn skip_file(&mut self, src: &Path, dst: &Path, part: &Path, mark: &Path, len: u64, base: (u64, u64)) {
        let _ = self.dst.remove_file(part);
        let _ = self.dst.remove_file(mark);
        self.skipped += 1;
        // What had been read and written of it did take time.
        let moved = (self.done_bytes - base.0) + (self.verified_bytes - base.1);
        self.untouched_bytes += (len * self.passes()).saturating_sub(moved);
        if self.verify.is_some() {
            self.untouched_checked += len.saturating_sub(self.verified_bytes - base.1);
        }
        self.record(src, dst, "skipped", len, Some(Skipped.to_string()));
    }

    /// Renames a finished `part` to `dst`, replacing what is there (a server's rename may
    /// refuse to replace; a folder in the way stays, and the rename fails).
    fn put_in_place(&self, part: &Path, dst: &Path) -> io::Result<()> {
        if self.set_aside.as_deref() == Some(dst) && self.dst.exists(dst) {
            self.dst.rename(dst, &unique_name(&self.dst, dst))?;
        }
        // A server is asked once, not first whether the name is taken.
        match self.dst.rename_over(part, dst) {
            // A server's rename may refuse to replace a file: that file goes first. A folder
            // in the way is never removed here (resolve has refused that already).
            Err(e) if self.dst.lstat(dst).is_ok_and(|m| m.is_dir) => Err(e),
            Err(_) if self.dst.exists(dst) => {
                self.dst.remove_file(dst)?;
                self.dst.rename(part, dst)
            }
            r => r,
        }
    }

    /// Returns whether the copy was verified.
    fn copy_and_verify(&mut self, src: &Path, dst: &Path, meta: &Meta, offset: u64) -> io::Result<bool> {
        self.set_phase("copying");
        let streamed = self.copy_file(src, dst, meta, offset)?;
        let Some(algo) = self.verify else { return Ok(false) };
        self.set_phase("verifying");
        let expected = match streamed {
            Some(d) => d,
            None => self.hash_file(src, algo, false)?,
        };
        let actual = self.hash_file(dst, algo, true)?;
        if expected != actual {
            return Err(io::Error::other(format!("{algo:?} checksum mismatch after copy")));
        }
        self.last_hash = Some(actual.iter().map(|b| format!("{b:02x}")).collect());
        Ok(true)
    }

    /// Copies from `offset` on. When verifying from the start, the source is
    /// hashed on the way through and its digest returned.
    fn copy_file(&mut self, src: &Path, dst: &Path, meta: &Meta, mut offset: u64) -> io::Result<Option<Vec<u8>>> {
        let mut hasher = if offset == 0 { self.verify.map(Hasher::new) } else { None };
        // Nothing to hash on the way: the kernel may copy it (server-side on a share).
        if hasher.is_none() && self.src.is_local() && self.dst.is_local() && self.copy_by_kernel(src, dst, meta, offset)? {
            return Ok(None);
        }
        let mut buf = buf_for(meta.len);
        let open = |t: &Self, offset| -> io::Result<_> { Ok((t.src.open_read(src, offset, false)?, t.dst.open_write(dst, offset)?)) };
        let (mut input, mut output) = open(self, offset)?;
        loop {
            if self.ctl.is_paused() {
                drop(input);
                drop(output);
                self.pause_point()?;
                (input, output) = open(self, offset)?;
            }
            if self.cancelled() {
                return Err(interrupted());
            }
            self.skip_point()?;
            let n = read_more(&mut input, &mut buf)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
            output.pace(&mut self.behind);
            if let Some(h) = hasher.as_mut() {
                h.update(&buf[..n]);
            }
            offset += n as u64;
            self.done_bytes += n as u64;
            self.emit(false);
        }
        output.finish(meta.mode, meta.mtime, self.verify.is_some(), Some(&mut self.behind))?;
        Ok(hasher.map(Hasher::finish))
    }

    /// Copies with copy_file_range, from `offset` on. False when the kernel can't copy between
    /// these two files; it is found out before anything is written.
    fn copy_by_kernel(&mut self, src: &Path, dst: &Path, meta: &Meta, mut offset: u64) -> io::Result<bool> {
        const STEP: usize = 8 << 20;
        let open = |t: &Self, offset| -> io::Result<_> {
            fault::check(fault::Op::Open, src)?;
            Ok((std::fs::File::open(src)?, t.dst.open_write(dst, offset)?))
        };
        let (mut input, mut output) = open(self, offset)?;
        let mut first = true;
        loop {
            if self.ctl.is_paused() {
                drop(input);
                drop(output);
                self.pause_point()?;
                (input, output) = open(self, offset)?;
            }
            if self.cancelled() {
                return Err(interrupted());
            }
            self.skip_point()?;
            let n = match fault::check(fault::Op::Read, src).and_then(|_| output.copy_from(&input, STEP)) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) if first => return Ok(false),
                Err(e) => return Err(e),
            };
            // Some file systems say 0 for "can't" rather than an error.
            if n == 0 && first && offset < meta.len {
                return Ok(false);
            }
            first = false;
            if n == 0 {
                break;
            }
            output.pace(&mut self.behind);
            offset += n as u64;
            self.done_bytes += n as u64;
            self.emit(false);
        }
        output.finish(meta.mode, meta.mtime, self.verify.is_some(), Some(&mut self.behind))?;
        Ok(true)
    }

    /// Errors if the user has skipped the file on its way.
    fn skip_point(&self) -> io::Result<()> {
        match &self.file {
            Some((name, ..)) if self.ctl.skips(name) => Err(io::Error::other(Skipped)),
            _ => Ok(()),
        }
    }

    fn hash_file(&mut self, p: &Path, algo: Algo, is_dst: bool) -> io::Result<Vec<u8>> {
        let mut h = Hasher::new(algo);
        let fs = if is_dst { self.dst.clone() } else { self.src.clone() };
        let mut buf = buf_for(fs.stat(p)?.len);
        let mut pos = 0u64;
        let mut f = fs.open_read(p, 0, is_dst)?;
        loop {
            if self.ctl.is_paused() {
                drop(f);
                self.pause_point()?;
                f = fs.open_read(p, pos, is_dst)?;
            }
            if self.cancelled() {
                return Err(interrupted());
            }
            self.skip_point()?;
            let n = read_more(&mut f, &mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            pos += n as u64;
            if is_dst {
                self.verified_bytes += n as u64;
            }
            self.emit(false);
        }
        Ok(h.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::os::unix::fs::symlink;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("qommander-test-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
        fn write(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
            p
        }
        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.0.join(rel)).unwrap()
        }
        fn bytes(&self, rel: &str) -> Vec<u8> {
            fs::read(self.0.join(rel)).unwrap()
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn new_transfer(op: Op, conflict: Conflict, verify: Option<Algo>, ctl: Arc<Control>) -> (Transfer, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        let mut t = Transfer::new(1, op, conflict, verify, ctl, Box::new(move |p: Progress| {
            let mut l = sink.lock().unwrap();
            l.push(format!("state:{}", p.state));
            l.extend(p.files.iter().map(|f| format!("{}:{}", f.status, Path::new(&f.src).file_name().unwrap().to_string_lossy())));
        }));
        t.retry_delay = Duration::from_millis(1);
        (t, log)
    }

    fn transfer(op: Op, conflict: Conflict, sources: &[PathBuf], dest: PathBuf) -> Transfer {
        let (mut t, _) = new_transfer(op, conflict, None, Arc::default());
        t.run(sources.iter().map(|s| (s.clone(), None)).collect(), dest);
        t
    }

    fn tree_mode(folders: &[PathBuf], mode: u32) {
        for d in folders {
            fs::set_permissions(d, fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    fn mode_of(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn run_pairs(op: Op, conflict: Conflict, unlock: bool, pairs: &[(PathBuf, PathBuf)]) -> Transfer {
        let (mut t, _) = new_transfer(op, conflict, None, Arc::default());
        if unlock {
            t.allow_read_only();
        }
        t.run(pairs.iter().map(|(s, d)| (s.clone(), Some(d.clone()))).collect(), PathBuf::new());
        t
    }

    fn pairs_of(t: &Transfer) -> Vec<(PathBuf, PathBuf)> {
        t.failed.iter().map(|f| (PathBuf::from(&f.src), PathBuf::from(&f.dst))).collect()
    }

    /// The case reported: a read-only folder moved into one that has a read-only copy of it
    /// (or has nothing of that name). Refused with nothing copied; allowed, it is done and
    /// the permissions are as they were.
    #[test]
    fn a_read_only_folder_moves_once_allowed() {
        for there in [false, true] {
            let t = Tmp::new(&format!("locked-move-{there}"));
            t.write("Documents/proj/a", "new");
            t.write("Documents/proj/sub/b", "b");
            fs::create_dir_all(t.0.join("Documents/work")).unwrap();
            let src = [t.0.join("Documents/proj/sub"), t.0.join("Documents/proj")];
            let dst = [t.0.join("Documents/work/proj/sub"), t.0.join("Documents/work/proj")];
            if there {
                t.write("Documents/work/proj/a", "old");
                fs::create_dir_all(&dst[0]).unwrap();
                tree_mode(&dst, 0o555);
            }
            tree_mode(&src, 0o555);
            let pair = [(src[1].clone(), dst[1].clone())];

            let r = run_pairs(Op::Move, Conflict::Overwrite, false, &pair);
            assert_eq!(pairs_of(&r), pair);
            assert!(r.failed[0].error.as_deref().unwrap().ends_with(READ_ONLY), "{:?}", r.failed[0].error);
            assert_eq!(t.read("Documents/proj/a"), "new");
            assert!(!dst[0].join("b").exists(), "nothing was copied");

            let r = run_pairs(Op::Move, Conflict::Overwrite, true, &pairs_of(&r));
            assert!(r.failed.is_empty(), "{:?}", r.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
            assert!(!src[1].exists());
            assert_eq!((t.read("Documents/work/proj/a"), t.read("Documents/work/proj/sub/b")), ("new".into(), "b".into()));
            assert_eq!((mode_of(&dst[1]), mode_of(&dst[0])), (0o555, 0o555));
            tree_mode(&[dst[1].clone(), dst[0].clone()], 0o755);
        }
    }

    /// Copying over a read-only folder: each file says why; allowed, the folder stays read-only.
    #[test]
    fn a_read_only_destination_is_written_once_allowed() {
        let t = Tmp::new("locked-copy");
        t.write("src/proj/a", "new");
        t.write("dst/proj/a", "old");
        let dst = [t.0.join("dst/proj")];
        tree_mode(&dst, 0o555);
        let pair = [(t.0.join("src/proj"), dst[0].clone())];

        let r = run_pairs(Op::Copy, Conflict::Overwrite, false, &pair);
        assert_eq!(r.failed.len(), 1);
        assert_eq!(r.failed[0].error.as_deref(), Some("the destination folder is read-only"));
        assert_eq!(mode_of(&dst[0]), 0o555, "a failed copy doesn't open the folder");
        // With nothing to write there is nothing to complain about.
        assert!(run_pairs(Op::Copy, Conflict::Skip, false, &pair).failed.is_empty());
        assert_eq!(mode_of(&dst[0]), 0o555);

        let r = run_pairs(Op::Copy, Conflict::Overwrite, true, &pairs_of(&r));
        assert!(r.failed.is_empty());
        assert_eq!(t.read("dst/proj/a"), "new");
        assert_eq!(mode_of(&dst[0]), 0o555);
        tree_mode(&dst, 0o755);
    }

    /// Originals that can't be removed for another reason (a folder above is read-only) are
    /// recorded with where the copy went, so that Retry goes there.
    #[test]
    fn a_failure_names_where_the_file_was_going() {
        let t = Tmp::new("locked-parent");
        t.write("src/a", "a");
        fs::create_dir_all(t.0.join("dst")).unwrap();
        let src = [t.0.join("src")];
        tree_mode(&src, 0o555);
        let r = transfer(Op::Move, Conflict::Overwrite, &[t.0.join("src/a")], t.0.join("dst"));
        assert_eq!(pairs_of(&r), [(t.0.join("src/a"), t.0.join("dst/a"))]);
        let r = run_pairs(Op::Move, Conflict::Overwrite, true, &pairs_of(&r));
        assert!(r.failed.is_empty());
        assert_eq!(mode_of(&src[0]), 0o555);
        assert!(!t.0.join("src/a").exists() && t.read("dst/a") == "a");
        tree_mode(&src, 0o755);
    }

    #[test]
    fn resume_leaves_what_is_of_another_kind() {
        let t = Tmp::new("resume-kind");
        t.write("src/proj/a", "a");
        t.write("src/plain", "from the source");
        t.write("notes", "elsewhere");
        fs::create_dir_all(t.0.join("dst")).unwrap();
        // A file where a folder goes, a link where a file goes, a file where a link goes.
        t.write("dst/proj", "MY ONLY NOTES");
        symlink("../notes", t.0.join("dst/plain")).unwrap();
        symlink("plain", t.0.join("src/link")).unwrap();
        t.write("dst/link", "kept");
        let src = [t.0.join("src/proj"), t.0.join("src/plain"), t.0.join("src/link")];
        for op in [Op::Copy, Op::Move] {
            let r = transfer(op, Conflict::Resume, &src, t.0.join("dst"));
            assert_eq!(r.failed.len(), 3, "{op:?}");
            assert_eq!(t.read("dst/proj"), "MY ONLY NOTES");
            assert_eq!(fs::read_link(t.0.join("dst/plain")).unwrap(), PathBuf::from("../notes"));
            assert_eq!(t.read("dst/link"), "kept");
            assert!(t.0.join("src/proj/a").exists() && t.0.join("src/plain").exists(), "{op:?}: a source that didn't arrive stays");
        }
    }

    #[test]
    fn resume_compares_links() {
        let t = Tmp::new("resume-links");
        fs::create_dir_all(t.0.join("src")).unwrap();
        fs::create_dir_all(t.0.join("dst")).unwrap();
        symlink("same", t.0.join("src/same")).unwrap();
        symlink("same", t.0.join("dst/same")).unwrap();
        symlink("here", t.0.join("src/other")).unwrap();
        std::thread::sleep(Duration::from_millis(2100));
        symlink("there, and newer", t.0.join("dst/other")).unwrap();
        let r = transfer(Op::Copy, Conflict::Resume, &[t.0.join("src/same"), t.0.join("src/other")], t.0.join("dst"));
        assert!(r.failed.is_empty());
        assert_eq!((r.complete, r.skipped), (1, 1));
        assert_eq!(fs::read_link(t.0.join("dst/other")).unwrap(), PathBuf::from("there, and newer"));
    }

    /// A link to a folder is never replaced by a real folder: that loses where it led.
    #[test]
    fn a_link_to_a_folder_is_not_replaced_by_a_folder() {
        for rule in [Conflict::Overwrite, Conflict::Different, Conflict::Resume, Conflict::RenameOld] {
            let t = Tmp::new(&format!("linkdir-{rule:?}"));
            t.write("src/proj/a", "a");
            fs::create_dir_all(t.0.join("real")).unwrap();
            fs::create_dir_all(t.0.join("dst")).unwrap();
            symlink("../real", t.0.join("dst/proj")).unwrap();
            let r = transfer(Op::Copy, rule, &[t.0.join("src/proj")], t.0.join("dst"));
            assert!(!t.0.join("real/a").exists(), "{rule:?}: nothing written through the link");
            if rule == Conflict::RenameOld {
                // Keep both: the link gets another name, still pointing where it did.
                assert!(r.failed.is_empty());
                assert_eq!(t.read("dst/proj/a"), "a");
                let kept = fs::read_dir(t.0.join("dst")).unwrap().flatten().find(|e| e.file_name() != "proj").unwrap();
                assert_eq!(fs::read_link(kept.path()).unwrap(), PathBuf::from("../real"));
            } else {
                assert_eq!(r.failed.len(), 1, "{rule:?}");
                assert_eq!(fs::read_link(t.0.join("dst/proj")).unwrap(), PathBuf::from("../real"), "{rule:?}");
            }
        }
    }

    #[test]
    fn a_failed_copy_of_a_new_file_leaves_nothing() {
        let t = Tmp::new("failed-new");
        let src = t.write("src/big", data(40 << 10));
        fs::create_dir_all(t.0.join("dst")).unwrap();
        fault::set(Some(fault::Plan { ops: vec![fault::Op::Read], under: t.0.join("src"), at: 1, times: u64::MAX, errno: libc::EIO, seen: 0, failed: 0 }));
        let r = transfer(Op::Copy, Conflict::Overwrite, &[src], t.0.join("dst"));
        fault::set(None);
        assert_eq!(r.failed.len(), 1);
        assert!(!r.failed[0].error.as_deref().unwrap_or_default().contains("kept"), "{:?}", r.failed[0].error);
        assert_eq!(fs::read_dir(t.0.join("dst")).unwrap().count(), 0);
    }

    #[test]
    fn a_named_pipe_removes_nothing_in_its_way() {
        use std::os::unix::ffi::OsStrExt;
        let t = Tmp::new("pipe-over");
        fs::create_dir_all(t.0.join("src")).unwrap();
        t.write("dst/pipe", "kept");
        let c = std::ffi::CString::new(t.0.join("src/pipe").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        let r = transfer(Op::Copy, Conflict::Overwrite, &[t.0.join("src/pipe")], t.0.join("dst"));
        assert_eq!(r.skipped, 1);
        assert_eq!(t.read("dst/pipe"), "kept");
    }

    #[test]
    fn copies_tree_into_directory() {
        let t = Tmp::new("copy");
        t.write("src/a.txt", "A");
        t.write("src/sub/b.txt", "B");
        symlink("a.txt", t.0.join("src/link")).unwrap();
        fs::create_dir(t.0.join("dst")).unwrap();
        let r = transfer(Op::Copy, Conflict::Skip, &[t.0.join("src")], t.0.join("dst"));
        assert!(r.failed.is_empty());
        assert_eq!(t.read("dst/src/a.txt"), "A");
        assert_eq!(t.read("dst/src/sub/b.txt"), "B");
        assert_eq!(fs::read_link(t.0.join("dst/src/link")).unwrap(), PathBuf::from("a.txt"));
        assert_eq!((r.done_files, r.total_files), (3, 3));
        assert!(t.0.join("src/a.txt").exists());
    }

    /// R3: folder dates and extended attributes come along; setuid and setgid don't.
    #[test]
    fn copies_keep_folder_dates_and_attributes() {
        use std::os::unix::ffi::OsStrExt;
        let t = Tmp::new("keep-meta");
        let f = t.write("src/d/tool", "x");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o4755)).unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        File::open(t.0.join("src/d")).unwrap().set_modified(old).unwrap();
        let cpath = std::ffi::CString::new(f.as_os_str().as_bytes()).unwrap();
        let has_xattrs = unsafe { libc::setxattr(cpath.as_ptr(), c"user.origin".as_ptr(), b"web".as_ptr().cast(), 3, 0) } == 0;
        fs::create_dir(t.0.join("dst")).unwrap();
        let r = transfer(Op::Copy, Conflict::Skip, &[t.0.join("src")], t.0.join("dst"));
        assert!(r.failed.is_empty());
        let out = t.0.join("dst/src/d");
        assert_eq!(fs::metadata(&out).unwrap().modified().unwrap(), old, "the folder's date");
        assert_eq!(fs::metadata(out.join("tool")).unwrap().permissions().mode() & 0o7777, 0o755, "no setuid on a copy");
        if has_xattrs {
            let o = std::ffi::CString::new(out.join("tool").as_os_str().as_bytes()).unwrap();
            let mut v = [0u8; 8];
            let n = unsafe { libc::getxattr(o.as_ptr(), c"user.origin".as_ptr(), v.as_mut_ptr().cast(), v.len()) };
            assert_eq!(&v[..n.max(0) as usize], b"web");
        }
    }

    /// P2: moving into a folder that exists on the same drive renames what isn't there yet.
    #[test]
    fn merging_move_renames_instead_of_copying() {
        use std::os::unix::fs::MetadataExt;
        let t = Tmp::new("merge-rename");
        t.write("src/p/new.txt", "N");
        t.write("src/p/deep/x.txt", "X");
        t.write("src/p/both/old.txt", "mine");
        t.write("dst/p/both/old.txt", "theirs");
        t.write("dst/p/kept.txt", "K");
        let ino = |rel: &str| fs::metadata(t.0.join(rel)).unwrap().ino();
        let (new_ino, deep_ino) = (ino("src/p/new.txt"), ino("src/p/deep/x.txt"));
        let r = transfer(Op::Move, Conflict::Skip, &[t.0.join("src/p")], t.0.join("dst"));
        assert!(r.failed.is_empty(), "{:?}", r.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
        assert_eq!((ino("dst/p/new.txt"), ino("dst/p/deep/x.txt")), (new_ino, deep_ino), "renamed, not copied");
        assert_eq!(t.read("dst/p/both/old.txt"), "theirs", "Skip keeps what was there");
        assert_eq!(t.read("src/p/both/old.txt"), "mine", "and a skipped source stays");
        assert_eq!(t.read("dst/p/kept.txt"), "K");
        assert!(!t.0.join("src/p/new.txt").exists() && !t.0.join("src/p/deep").exists());
        assert_eq!((r.done_files, r.total_files), (3, 3));
    }

    #[test]
    fn single_source_to_new_name() {
        let t = Tmp::new("newname");
        let a = t.write("a.txt", "A");
        let r = transfer(Op::Copy, Conflict::Skip, &[a], t.0.join("b.txt"));
        assert!(r.failed.is_empty());
        assert_eq!(t.read("b.txt"), "A");
    }

    #[test]
    fn skipping_the_file_on_its_way_leaves_the_rest_alone() {
        for (op, verify) in [(Op::Copy, None), (Op::Copy, Some(Algo::Sha256)), (Op::Move, None)] {
            let t = Tmp::new("skipfile");
            for n in ["a", "big", "c"] {
                t.write(&format!("src/d/{n}"), "new");
            }
            t.write("dst/d/big", "old");
            let ctl = Arc::new(Control::default());
            let (mut tr, _) = new_transfer(op, Conflict::Overwrite, verify, ctl.clone());
            // As asked while "big" is being copied; the name is the one progress reports.
            ctl.skip(tr.display_src(&t.0.join("src/d/big")));
            tr.run(vec![(t.0.join("src/d"), None)], t.0.join("dst"));
            let r = Done::from(&tr);
            assert_eq!((r.skipped, r.failed.len()), (1, 0), "{op:?} {verify:?}");
            // "a" and "c" were copied, nothing of "big" was; a move on one disk only renames.
            let bytes = if op == Op::Move { 0 } else { 6 };
            assert_eq!((r.copied, r.checked), (bytes, if verify.is_some() { bytes } else { 0 }), "{op:?} {verify:?}");
            assert_eq!([t.read("dst/d/a"), t.read("dst/d/big"), t.read("dst/d/c")], ["new", "old", "new"]);
            assert_eq!(fs::read_dir(t.0.join("dst/d")).unwrap().count(), 3, "no part file left");
            // A move keeps the original of what it didn't take.
            assert!(t.0.join("src/d/big").exists());
            assert_eq!(t.0.join("src/d/a").exists(), op == Op::Copy);
        }
    }

    #[test]
    fn replace_if_different_and_keeping_the_old_one() {
        let t = Tmp::new("conflict-new");
        let a = t.write("src/a.txt", "new!");
        t.write("dst/a.txt", "new!");
        let when = SystemTime::now() - Duration::from_secs(3600);
        for p in ["src/a.txt", "dst/a.txt"] {
            File::options().write(true).open(t.0.join(p)).unwrap().set_modified(when).unwrap();
        }
        let r = transfer(Op::Copy, Conflict::Different, std::slice::from_ref(&a), t.0.join("dst"));
        assert_eq!(r.skipped, 1);
        t.write("dst/a.txt", "old contents");
        transfer(Op::Copy, Conflict::Different, std::slice::from_ref(&a), t.0.join("dst"));
        assert_eq!(t.read("dst/a.txt"), "new!");
        t.write("dst/a.txt", "mine");
        transfer(Op::Copy, Conflict::RenameOld, &[a], t.0.join("dst"));
        assert_eq!((t.read("dst/a.txt").as_str(), t.read("dst/a (1).txt").as_str()), ("new!", "mine"));
    }

    #[test]
    fn asking_lists_what_is_there_and_does_as_answered() {
        let t = Tmp::new("ask");
        for n in ["a", "b", "c", "only-new"] {
            t.write(&format!("src/d/{n}.txt"), "new");
        }
        for n in ["a", "b", "c"] {
            t.write(&format!("dst/d/{n}.txt"), "old");
        }
        let work = vec![(t.0.join("src/d"), None)];
        let (mut tr, _) = new_transfer(Op::Copy, Conflict::Ask, None, Arc::default());
        assert!(tr.asks());
        let (found, total) = tr.clashes(&work, &t.0.join("dst"));
        assert_eq!((total, found.len()), (3, 3));
        // Overwrite for all, but the second is skipped and the third keeps both.
        tr.answer(Conflict::Overwrite, &[(1, Conflict::Skip), (2, Conflict::Rename)]);
        tr.run(work, t.0.join("dst"));
        let read = |n: &str| t.read(&format!("dst/d/{n}.txt"));
        assert_eq!([read("a"), read("b"), read("c"), read("c (1)"), read("only-new")], ["new", "old", "old", "new", "new"]);
    }

    #[test]
    fn conflict_policies() {
        let t = Tmp::new("conflict");
        let a = t.write("src/a.txt", "new");
        t.write("dst/a.txt", "old");
        let r = transfer(Op::Copy, Conflict::Skip, std::slice::from_ref(&a), t.0.join("dst"));
        assert_eq!((r.skipped, t.read("dst/a.txt").as_str()), (1, "old"));

        transfer(Op::Copy, Conflict::Rename, std::slice::from_ref(&a), t.0.join("dst"));
        assert_eq!(t.read("dst/a (1).txt"), "new");

        // "older": the destination was written after the source, so it is kept.
        let r = transfer(Op::Copy, Conflict::Older, std::slice::from_ref(&a), t.0.join("dst"));
        assert_eq!((r.skipped, t.read("dst/a.txt").as_str()), (1, "old"));

        transfer(Op::Copy, Conflict::Overwrite, &[a], t.0.join("dst"));
        assert_eq!(t.read("dst/a.txt"), "new");
    }

    #[test]
    fn paste_into_same_directory_keeps_both() {
        let t = Tmp::new("samedir");
        t.write("d/x/f.txt", "F");
        let r = transfer(Op::Copy, Conflict::Rename, &[t.0.join("d/x")], t.0.join("d"));
        assert!(r.failed.is_empty());
        assert_eq!(t.read("d/x (1)/f.txt"), "F");
    }

    #[test]
    fn refuses_copy_into_itself() {
        let t = Tmp::new("itself");
        t.write("d/f.txt", "F");
        let r = transfer(Op::Copy, Conflict::Skip, &[t.0.join("d")], t.0.join("d/inner"));
        assert_eq!(r.failed.len(), 1);
        assert!(!t.0.join("d/inner").exists());
    }

    #[test]
    fn move_merges_and_keeps_source_when_something_was_skipped() {
        let t = Tmp::new("move");
        t.write("src/d/keep.txt", "src");
        t.write("src/d/new.txt", "N");
        t.write("dst/d/keep.txt", "dst");
        let r = transfer(Op::Move, Conflict::Skip, &[t.0.join("src/d")], t.0.join("dst"));
        assert_eq!(r.skipped, 1);
        assert_eq!(t.read("dst/d/new.txt"), "N");
        assert_eq!(t.read("dst/d/keep.txt"), "dst");
        // Not everything arrived, so the source must survive.
        assert_eq!(t.read("src/d/keep.txt"), "src");

        let r = transfer(Op::Move, Conflict::Overwrite, &[t.0.join("src/d")], t.0.join("dst"));
        assert!(r.failed.is_empty());
        assert_eq!(t.read("dst/d/keep.txt"), "src");
        assert!(!t.0.join("src/d").exists());
    }

    #[test]
    fn moving_again_after_a_cancel_finishes_the_move() {
        let t = Tmp::new("moveagain");
        for f in ["src/d/a", "src/d/b", "src/d/sub/c", "src/d/sub/deep/e"] {
            t.write(f, f);
        }
        fs::create_dir_all(t.0.join("src/d/empty")).unwrap();
        fs::create_dir_all(t.0.join("dst")).unwrap();
        // As left by a move that was cancelled: part of it copied (with the sources' dates).
        transfer(Op::Copy, Conflict::Skip, &[t.0.join("src/d")], t.0.join("dst"));
        fs::remove_file(t.0.join("dst/d/b")).unwrap();
        fs::remove_dir_all(t.0.join("dst/d/sub/deep")).unwrap();

        // The default conflict choice: the copies already there are the same files.
        let r = transfer(Op::Move, Conflict::Older, &[t.0.join("src/d")], t.0.join("dst"));
        assert!(r.failed.is_empty() && r.skipped == 0, "{} failed, {} skipped", r.failed.len(), r.skipped);
        assert!(!t.0.join("src/d").exists(), "everything arrived, so the source is gone");
        for f in ["d/a", "d/b", "d/sub/c", "d/sub/deep/e"] {
            assert_eq!(t.read(&format!("dst/{f}")), format!("src/{f}"));
        }
        assert!(t.0.join("dst/d/empty").is_dir());
    }

    #[test]
    fn move_keeps_only_the_sources_that_did_not_arrive() {
        let t = Tmp::new("movekeep");
        t.write("src/d/same", "same");
        t.write("src/d/sub/differs", "source version");
        t.write("src/d/sub/new", "N");
        fs::create_dir_all(t.0.join("dst")).unwrap();
        transfer(Op::Copy, Conflict::Skip, &[t.0.join("src/d")], t.0.join("dst"));
        fs::remove_file(t.0.join("dst/d/sub/new")).unwrap();
        // Changed at the destination since: newer, so "older" keeps it there.
        t.write("dst/d/sub/differs", "destination version");

        let r = transfer(Op::Move, Conflict::Older, &[t.0.join("src/d")], t.0.join("dst"));
        assert_eq!(r.skipped, 1);
        assert_eq!(t.read("dst/d/sub/differs"), "destination version");
        assert_eq!(t.read("src/d/sub/differs"), "source version", "a skipped file is never deleted");
        assert_eq!(t.read("dst/d/sub/new"), "N");
        assert!(!t.0.join("src/d/same").exists() && !t.0.join("src/d/sub/new").exists());
        // The folders holding the kept file stay; nothing else is left.
        let left: Vec<_> = walkdir::WalkDir::new(t.0.join("src")).into_iter().flatten().filter(|e| e.file_type().is_file()).collect();
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn move_never_deletes_a_source_that_only_looks_the_same() {
        let t = Tmp::new("movelook");
        let src = t.write("src/d/x", "aaaa");
        let dst = t.write("dst/d/x", "bbbb");
        let date = fs::metadata(&src).unwrap().modified().unwrap();
        fs::File::options().write(true).open(&dst).unwrap().set_modified(date).unwrap();
        let r = transfer(Op::Move, Conflict::Older, &[t.0.join("src/d")], t.0.join("dst"));
        assert_eq!(r.skipped, 1);
        assert_eq!((t.read("src/d/x"), t.read("dst/d/x")), ("aaaa".into(), "bbbb".into()));
    }

    #[test]
    fn multiple_sources_create_missing_destination() {
        let t = Tmp::new("multi");
        let a = t.write("a.txt", "A");
        let b = t.write("b.txt", "B");
        transfer(Op::Move, Conflict::Skip, &[a, b], t.0.join("out"));
        assert_eq!(t.read("out/a.txt") + &t.read("out/b.txt"), "AB");
        assert!(!t.0.join("a.txt").exists());
    }

    #[test]
    fn cancel_stops_before_copying() {
        let t = Tmp::new("cancel");
        let a = t.write("a.txt", "A");
        let ctl = Arc::new(Control::default());
        ctl.cancel();
        let (mut tr, _) = new_transfer(Op::Copy, Conflict::Skip, None, ctl);
        tr.run(vec![(a, None)], t.0.join("b.txt"));
        assert!(tr.failed.is_empty());
        assert!(!t.0.join("b.txt").exists());
    }

    #[test]
    fn verifies_every_algorithm() {
        for algo in [Algo::Xxh3, Algo::Sha256, Algo::Blake3] {
            let t = Tmp::new(&format!("verify-{algo:?}"));
            t.write("src/big.bin", data(5 << 20)); // larger than one buffer
            t.write("src/small.txt", "s");
            let (mut tr, log) = new_transfer(Op::Copy, Conflict::Skip, Some(algo), Arc::default());
            tr.run(vec![(t.0.join("src"), None)], t.0.join("dst"));
            assert!(tr.failed.is_empty());
            assert_eq!(tr.verified, 2);
            assert_eq!(tr.verified_bytes, tr.total_bytes);
            assert_eq!(t.bytes("dst/big.bin"), data(5 << 20));
            assert!(log.lock().unwrap().contains(&"verified:big.bin".to_string()));
        }
    }

    #[test]
    fn unreadable_file_fails_and_the_rest_continues() {
        let t = Tmp::new("failures");
        let locked = t.write("src/locked.txt", "secret");
        t.write("src/ok.txt", "ok");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // A copy: a move on one drive renames, which needs no reading.
        fs::create_dir_all(t.0.join("dst/src")).unwrap();
        let (mut tr, _) = new_transfer(Op::Copy, Conflict::Skip, None, Arc::default());
        tr.run(vec![(t.0.join("src"), None)], t.0.join("dst"));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();

        assert_eq!(tr.failed.len(), 1);
        assert!(tr.failed[0].src.ends_with("locked.txt"));
        assert!(tr.failed[0].error.as_deref().unwrap().contains("denied"));
        assert_eq!(t.read("dst/src/ok.txt"), "ok");
        assert!(!t.0.join("dst/src/locked.txt").exists(), "no partial output left behind");
        assert_eq!(t.read("src/locked.txt"), "secret");
        assert_eq!(tr.done_files, tr.total_files);

        // Retrying the failed pair now succeeds.
        let pair = (PathBuf::from(&tr.failed[0].src), Some(PathBuf::from(&tr.failed[0].dst)));
        let (mut retry, _) = new_transfer(Op::Copy, Conflict::Overwrite, None, Arc::default());
        retry.run(vec![pair], PathBuf::new());
        assert!(retry.failed.is_empty());
        assert_eq!(t.read("dst/src/locked.txt"), "secret");
    }

    #[test]
    fn resume_skips_complete_files_and_continues_partial_ones() {
        let t = Tmp::new("resume");
        let full = data(300_000);
        t.write("src/done.bin", &full);
        t.write("src/partial.bin", &full);
        fs::create_dir(t.0.join("dst")).unwrap();
        transfer(Op::Copy, Conflict::Skip, &[t.0.join("src/done.bin")], t.0.join("dst"));
        std::thread::sleep(Duration::from_millis(10));
        t.write("dst/partial.bin", &full[..100_000]); // as left by an interrupted copy

        let (mut tr, log) = new_transfer(Op::Copy, Conflict::Resume, Some(Algo::Xxh3), Arc::default());
        tr.run(vec![(t.0.join("src/done.bin"), None), (t.0.join("src/partial.bin"), None)], t.0.join("dst"));
        let log = log.lock().unwrap();
        assert!(log.contains(&"complete:done.bin".to_string()), "{log:?}");
        assert!(log.contains(&"verified:partial.bin".to_string()), "{log:?}");
        assert_eq!(t.bytes("dst/partial.bin"), full);
        assert_eq!(tr.done_bytes, 600_000);
    }

    /// D1: a file never replaces a folder, whatever the policy and however old the folder.
    #[test]
    fn a_folder_is_never_replaced_by_a_file() {
        let t = Tmp::new("folder-in-the-way");
        t.write("dst/project/notes.txt", "keep me");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        fs::File::open(t.0.join("dst/project")).unwrap().set_modified(old).unwrap();
        let src = t.write("src/project", "a file");
        for policy in [Conflict::Older, Conflict::Overwrite, Conflict::Resume] {
            let r = transfer(Op::Copy, policy, std::slice::from_ref(&src), t.0.join("dst"));
            assert_eq!(t.read("dst/project/notes.txt"), "keep me", "{policy:?}");
            assert_eq!(r.failed.len(), 1, "{policy:?}: reported, not done");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/tmp", t.0.join("src/link")).unwrap();
            t.write("dst/link/thesis.tex", "years of work");
            let r = transfer(Op::Copy, Conflict::Overwrite, &[t.0.join("src/link")], t.0.join("dst"));
            assert_eq!(t.read("dst/link/thesis.tex"), "years of work", "a link doesn't replace a folder either");
            assert_eq!(r.failed.len(), 1);
        }
    }

    /// D2: moving onto the same file under another name (another case on SMB/exFAT; here a
    /// hard link, the same file under a second name) fails and keeps the file.
    #[test]
    fn moving_onto_the_same_file_keeps_it() {
        let t = Tmp::new("same-file");
        let a = t.write("Photos/IMG.jpg", "only copy");
        fs::create_dir_all(t.0.join("photos")).unwrap();
        fs::hard_link(&a, t.0.join("photos/IMG.jpg")).unwrap();
        for policy in [Conflict::Older, Conflict::Overwrite, Conflict::Skip, Conflict::Resume] {
            let r = transfer(Op::Move, policy, std::slice::from_ref(&a), t.0.join("photos"));
            assert_eq!(t.read("Photos/IMG.jpg"), "only copy", "{policy:?}");
            assert!(!r.failed.is_empty(), "{policy:?}: refused");
        }
    }

    /// D6: a move with Resume compares content before calling a file complete.
    #[test]
    fn resume_move_compares_before_deleting() {
        let t = Tmp::new("resume-move");
        let src = t.write("src/report.txt", "AAAA-original");
        t.write("dst/report.txt", "BBBB-differen");
        let when = fs::metadata(&src).unwrap().modified().unwrap();
        fs::File::options().write(true).open(t.0.join("dst/report.txt")).unwrap().set_modified(when).unwrap();
        transfer(Op::Move, Conflict::Resume, std::slice::from_ref(&src), t.0.join("dst"));
        assert!(src.exists() || t.read("dst/report.txt") == "AAAA-original", "the only copy of the source's content survives");
    }

    /// D7: Resume continues a part file only when it was made from the source as it is now.
    #[test]
    fn resume_starts_over_when_the_source_changed() {
        let t = Tmp::new("resume-changed");
        let v1 = data(300_000);
        let src = t.write("src/db.bin", &v1);
        // An interrupted copy of v1: the first 150 000 bytes and its mark.
        let dst = t.0.join("dst/db.bin");
        t.write("dst/.db.bin.qommander-part", &v1[..150_000]);
        let m1 = Meta::from(fs::symlink_metadata(&src).unwrap());
        t.write("dst/.db.bin.qommander-src", source_mark(&m1));
        // Then the source is edited near its start (the part's tail still matches it).
        std::thread::sleep(Duration::from_millis(20));
        let mut v2 = v1.clone();
        v2[10] ^= 0xff;
        fs::write(&src, &v2).unwrap();
        let r = transfer(Op::Copy, Conflict::Resume, std::slice::from_ref(&src), t.0.join("dst"));
        assert!(r.failed.is_empty(), "{:?}", r.failures());
        assert_eq!(fs::read(&dst).unwrap(), v2, "not a mix of v1 and v2");
        assert!(!t.0.join("dst/.db.bin.qommander-src").exists(), "the mark is gone");
    }

    /// D8: a source saved into after it was copied stays where it is.
    #[test]
    fn a_move_keeps_sources_changed_after_copying() {
        let t = Tmp::new("changed-during-move");
        t.write("src/dir/a.txt", "first version");
        t.write("src/dir/b.txt", "b");
        let (mut tr, _) = new_transfer(Op::Move, Conflict::Older, None, Arc::default());
        tr.copy_tree(&t.0.join("src/dir"), &t.0.join("dst/dir")).unwrap();
        // New work saved into a file already copied, before the originals are removed.
        std::thread::sleep(Duration::from_millis(20));
        fs::write(t.0.join("src/dir/a.txt"), "second version, with new work").unwrap();
        tr.remove_arrived(&t.0.join("src/dir"));
        assert_eq!(t.read("src/dir/a.txt"), "second version, with new work", "kept");
        assert!(!t.0.join("src/dir/b.txt").exists(), "the unchanged one went");
        assert_eq!(t.read("dst/dir/a.txt"), "first version");
        assert_eq!(tr.failed.len(), 1, "and it says so");
    }

    /// D9: copying a folder into itself through a link fails at once, without recursing.
    #[test]
    fn copying_into_itself_through_a_link_is_refused() {
        let t = Tmp::new("into-itself");
        t.write("a/f.txt", "f");
        std::os::unix::fs::symlink(t.0.join("a"), t.0.join("link")).unwrap();
        let r = transfer(Op::Copy, Conflict::Older, &[t.0.join("a")], t.0.join("link"));
        assert_eq!(r.failed.len(), 1, "{:?}", r.failures());
        assert!(!t.0.join("a/a").exists(), "nothing was copied into it");
    }

    #[test]
    fn resume_restarts_when_partial_does_not_match() {
        let t = Tmp::new("resume-mismatch");
        let full = data(200_000);
        t.write("src/f.bin", &full);
        std::thread::sleep(Duration::from_millis(10));
        t.write("dst/f.bin", vec![7u8; 50_000]);
        let r = transfer(Op::Copy, Conflict::Resume, &[t.0.join("src/f.bin")], t.0.join("dst"));
        assert!(r.failed.is_empty());
        assert_eq!(t.bytes("dst/f.bin"), full);
    }

    #[test]
    fn the_files_are_listed_before_any_is_copied() {
        let t = Tmp::new("plan");
        t.write("src/b.txt", b"22");
        t.write("src/a/x.txt", b"1");
        type Sent = (Vec<(String, String)>, u64);
        let seen: Arc<Mutex<Vec<Sent>>> = Arc::default();
        let log = seen.clone();
        let mut tr = Transfer::new(1, Op::Copy, Conflict::Skip, Some(Algo::Xxh3), Arc::default(), Box::new(move |p: Progress| {
            if !p.planned.is_empty() {
                log.lock().unwrap().push((p.planned.iter().map(|(s, _, d)| (s.clone(), d.clone())).collect(), p.done_bytes));
            }
            assert!(p.files.iter().all(|f| f.status != "verified" || f.hash.is_some()));
        }));
        tr.list_files(&t.0.join("dst"));
        tr.run(vec![(t.0.join("src"), None)], t.0.join("dst"));
        let seen = seen.lock().unwrap();
        let [(names, done)] = seen.as_slice() else { panic!("sent once: {seen:?}") };
        assert!(names[0].0.ends_with("a/x.txt") && names[1].0.ends_with("b.txt"), "{names:?}");
        // "dst" isn't there yet, so it becomes the copy of "src".
        assert!(names[0].1.ends_with("dst/a/x.txt") && names[1].1.ends_with("dst/b.txt"), "{names:?}");
        assert_eq!(*done, 0, "before anything is copied");
    }

    #[test]
    fn the_report_counts_only_what_arrived() {
        let t = Tmp::new("report");
        t.write("src/old.txt", b"new");
        t.write("src/fresh.txt", b"new");
        t.write("dst/old.txt", b"old");
        let (mut tr, _) = new_transfer(Op::Copy, Conflict::Skip, None, Arc::default());
        tr.run(vec![(t.0.join("src/old.txt"), None), (t.0.join("src/fresh.txt"), None)], t.0.join("dst"));
        let done = Done::from(&tr);
        assert_eq!((done.done_files, done.skipped), (1, 1));
        assert_eq!(done.to, [t.0.join("dst")]);
    }

    #[test]
    fn pause_holds_the_copy_until_resumed() {
        let t = Tmp::new("pause");
        let a = t.write("a.bin", data(1 << 20));
        let ctl = Arc::new(Control::default());
        ctl.set_paused(true);
        let (mut tr, log) = new_transfer(Op::Copy, Conflict::Skip, None, ctl.clone());
        let dest = t.0.join("b.bin");
        let worker = std::thread::spawn(move || {
            tr.run(vec![(a, None)], dest);
            tr
        });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(fs::metadata(t.0.join("b.bin")).map(|m| m.len()).unwrap_or(0), 0);
        ctl.set_paused(false);
        let tr = worker.join().unwrap();
        assert!(tr.failed.is_empty());
        assert_eq!(t.bytes("b.bin"), data(1 << 20));
        assert!(log.lock().unwrap().contains(&"state:paused".to_string()));
    }

    #[test]
    fn a_job_never_replaces_a_file_it_wrote() {
        // As on a FAT stick, where Readme and README are one name: two sources, one target.
        let t = Tmp::new("collide");
        let a = t.write("src/Readme", "mine");
        let b = t.write("src/README", "theirs");
        let target = t.0.join("dst/readme");
        fs::create_dir_all(t.0.join("dst")).unwrap();
        let (mut tr, _) = new_transfer(Op::Move, Conflict::Overwrite, None, Arc::default());
        tr.run(vec![(a.clone(), Some(target.clone())), (b.clone(), Some(target.clone()))], PathBuf::new());
        assert_eq!(tr.failed.len(), 1);
        assert_eq!(t.read("dst/readme"), "mine");
        assert!(b.exists(), "the source that couldn't be moved stays");
    }

    #[test]
    fn special_files_do_not_hang_the_copy() {
        let t = Tmp::new("fifo");
        t.write("src/a.txt", "A");
        let fifo = std::ffi::CString::new(t.0.join("src/pipe").to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let (src, dst) = (t.0.join("src"), t.0.join("dst"));
        std::thread::spawn(move || {
            let r = transfer(Op::Copy, Conflict::Skip, &[src], dst);
            tx.send((r.failed.len(), r.skipped)).unwrap();
        });
        let (failed, skipped) = rx.recv_timeout(Duration::from_secs(5)).expect("copy hung on a named pipe");
        assert_eq!((failed, skipped), (0, 1));
        assert_eq!(t.read("dst/a.txt"), "A");
    }

    #[test]
    fn retryable_errors() {
        assert!(!retryable(&io::Error::from(io::ErrorKind::PermissionDenied)));
        assert!(retryable(&io::Error::other("checksum mismatch")));
        assert!(retryable(&io::Error::from_raw_os_error(libc::EIO)));
        assert!(!retryable(&io::Error::from_raw_os_error(libc::EFBIG)));
    }

    /// A sparse file larger than the drive's free space, plus a small one beside it.
    fn too_big_to_fit(t: &Tmp) -> (PathBuf, PathBuf) {
        let free = space::volume(&t.0).unwrap().free;
        let big = t.write("src/big", "");
        File::options().write(true).open(&big).unwrap().set_len(free + (1 << 30)).unwrap();
        (big, t.write("src/small", "S"))
    }

    #[test]
    fn refuses_up_front_when_the_drive_is_too_full() {
        let t = Tmp::new("full");
        if space::volume(&t.0).unwrap().fat {
            return; // FAT has no sparse files: the big source would fill the drive itself.
        }
        let (big, small) = too_big_to_fit(&t);
        let r = transfer(Op::Copy, Conflict::Skip, &[big, small.clone()], t.0.join("dst"));
        assert_eq!(r.failed.len(), 2);
        assert!(r.failed[0].error.as_deref().unwrap().starts_with("not enough free space"));
        assert!(!t.0.join("dst/big").exists() && !t.0.join("dst/small").exists(), "nothing is written");
        // Moving within the drive is a rename, which needs no space.
        let r = transfer(Op::Move, Conflict::Skip, &[small], t.0.join("moved"));
        assert!(r.failed.is_empty());
        assert_eq!(t.read("moved"), "S");
    }

    /// Runs when QOMMANDER_TEST_FAT names a folder on a FAT drive. The source stays off the
    /// drive, as FAT can't hold it.
    #[test]
    fn files_over_4_gb_fail_at_once_on_fat() {
        let Some(fat) = std::env::var_os("QOMMANDER_TEST_FAT").map(PathBuf::from) else { return };
        assert!(space::volume(&fat).unwrap().fat, "QOMMANDER_TEST_FAT is not on a FAT drive");
        let t = Tmp::new("fat");
        let big = t.write("src/big", "");
        File::options().write(true).open(&big).unwrap().set_len(space::FAT_MAX_FILE + 1).unwrap();
        t.write("src/small", "S");
        let dst = fat.join(format!("qommander-test-{}", std::process::id()));
        fs::create_dir_all(dst.join("src")).unwrap();
        fs::write(dst.join("src/big"), "keep me").unwrap();
        let (mut tr, _) = new_transfer(Op::Copy, Conflict::Overwrite, None, Arc::default());
        let start = Instant::now();
        tr.run(vec![(t.0.join("src"), None)], dst.clone());
        let elapsed = start.elapsed();
        let (kept, small) = (fs::read_to_string(dst.join("src/big")), fs::read_to_string(dst.join("src/small")));
        let _ = fs::remove_dir_all(&dst);
        assert!(elapsed < Duration::from_secs(5), "nothing was written before failing");
        assert_eq!(tr.failed.len(), 1);
        assert!(tr.failed[0].error.as_deref().unwrap().contains("FAT can't store files over 4 GB"));
        assert_eq!(kept.unwrap(), "keep me", "the file it would have replaced is kept");
        assert_eq!(small.unwrap(), "S");
    }

    /// Uploads, downloads and moves on a server, against the test server (see sftp::tests).
    #[test]
    fn remote_transfers() {
        let Some((conn, base)) = crate::sftp::tests::test_server() else { return };
        let remote = Fs::Remote(conn.clone());
        let rdir = PathBuf::from(crate::sftp::join(&base, &format!("engine-{}", std::process::id())));
        let _ = remote.remove_all(&rdir);
        remote.create_dir_all(&rdir).unwrap();
        let t = Tmp::new("remote");
        let big = data(5 << 20);
        t.write("src/big.bin", &big);
        t.write("src/sub/small.txt", "small");
        symlink("big.bin", t.0.join("src/link")).unwrap();
        let run = |src: Fs, dst: Fs, op, conflict, verify, work: Vec<(PathBuf, Option<PathBuf>)>, dest: PathBuf| {
            let (mut tr, _) = new_transfer(op, conflict, verify, Arc::default());
            tr.set_fs(src, dst);
            tr.run(work, dest);
            tr
        };
        // Upload a tree, verified.
        let tr = run(Fs::Local, remote.clone(), Op::Copy, Conflict::Skip, Some(Algo::Blake3), vec![(t.0.join("src"), None)], rdir.clone());
        assert!(tr.failed.is_empty(), "{:?}", tr.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
        assert_eq!(tr.verified, 2);
        let up = rdir.join("src");
        assert_eq!(remote.read_at(&up.join("big.bin"), 0, big.len()).unwrap(), big);
        assert_eq!(remote.read_link(&up.join("link")).unwrap(), PathBuf::from("big.bin"));
        let src_time = fs::metadata(t.0.join("src/big.bin")).unwrap().modified().unwrap();
        assert!(same_time(remote.stat(&up.join("big.bin")).unwrap().mtime, src_time), "keeps the time");
        // Again with Resume: everything is already complete.
        let tr = run(Fs::Local, remote.clone(), Op::Copy, Conflict::Resume, None, vec![(t.0.join("src"), None)], rdir.clone());
        assert!(tr.failed.is_empty(), "{:?}", tr.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
        assert_eq!((tr.done_files, tr.skipped), (3, 0), "two complete files and the link");
        // Download it back, verified with each algorithm.
        for algo in [Algo::Xxh3, Algo::Sha256] {
            let down = t.0.join(format!("down-{algo:?}"));
            let tr = run(remote.clone(), Fs::Local, Op::Copy, Conflict::Skip, Some(algo), vec![(up.clone(), None)], down.clone());
            assert!(tr.failed.is_empty(), "{:?}", tr.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
            assert_eq!(t.bytes(&format!("down-{algo:?}/big.bin")), big);
            assert_eq!(t.read(&format!("down-{algo:?}/sub/small.txt")), "small");
        }
        // Skip and keep both on the server.
        t.write("src/sub/small.txt", "changed");
        let tr = run(Fs::Local, remote.clone(), Op::Copy, Conflict::Rename, None, vec![(t.0.join("src/sub/small.txt"), None)], up.join("sub"));
        assert!(tr.failed.is_empty());
        assert_eq!(remote.read_at(&up.join("sub/small (1).txt"), 0, 7).unwrap(), b"changed");
        // Overwrite on the server: the finished copy takes the name of the file there.
        let tr = run(Fs::Local, remote.clone(), Op::Copy, Conflict::Overwrite, None, vec![(t.0.join("src/sub/small.txt"), None)], up.join("sub"));
        assert!(tr.failed.is_empty(), "{:?}", tr.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
        assert_eq!(remote.read_at(&up.join("sub/small.txt"), 0, 7).unwrap(), b"changed");
        // A move on the server into a folder that exists: new names are renamed in, a name
        // that is taken is never overwritten by that (Skip keeps it).
        remote.create_dir_all(&rdir.join("merge/sub")).unwrap();
        let mut w = remote.open_write(&rdir.join("merge/sub/small.txt"), 0).unwrap();
        w.write_all(b"theirs").unwrap();
        w.finish(0o644, SystemTime::now(), false, None).unwrap();
        remote.create_dir_all(&rdir.join("tomerge/sub")).unwrap();
        for (name, data) in [("small.txt", &b"mine"[..]), ("new.txt", &b"new"[..])] {
            let mut w = remote.open_write(&rdir.join("tomerge/sub").join(name), 0).unwrap();
            w.write_all(data).unwrap();
            w.finish(0o644, SystemTime::now(), false, None).unwrap();
        }
        let tr = run(remote.clone(), remote.clone(), Op::Move, Conflict::Skip, None, vec![(rdir.join("tomerge/sub"), None)], rdir.join("merge"));
        assert!(tr.failed.is_empty(), "{:?}", tr.failed.iter().map(|f| &f.error).collect::<Vec<_>>());
        assert_eq!(remote.read_at(&rdir.join("merge/sub/small.txt"), 0, 6).unwrap(), b"theirs");
        assert_eq!(remote.read_at(&rdir.join("merge/sub/new.txt"), 0, 3).unwrap(), b"new");
        assert!(remote.exists(&rdir.join("tomerge/sub/small.txt")) && !remote.exists(&rdir.join("tomerge/sub/new.txt")));
        // A move within the server is a rename.
        let tr = run(remote.clone(), remote.clone(), Op::Move, Conflict::Skip, None, vec![(up.join("sub"), None)], rdir.join("moved"));
        assert!(tr.failed.is_empty() && !remote.exists(&up.join("sub")) && remote.exists(&rdir.join("moved/small.txt")));
        // Resume a cut-off upload: the first 1 MB is there, newer than the source.
        let partial = rdir.join("partial.bin");
        let mut w = remote.open_write(&partial, 0).unwrap();
        w.write_all(&big[..1 << 20]).unwrap();
        w.finish(0o644, SystemTime::now(), false, None).unwrap();
        let (mut tr, log) = new_transfer(Op::Copy, Conflict::Resume, Some(Algo::Xxh3), Arc::default());
        tr.set_fs(Fs::Local, remote.clone());
        tr.run(vec![(t.0.join("src/big.bin"), Some(partial.clone()))], PathBuf::new());
        assert!(tr.failed.is_empty() && tr.verified == 1, "{:?}", log.lock().unwrap());
        assert_eq!(remote.read_at(&partial, 0, big.len()).unwrap(), big);
        // Moving a download removes the server's copy only once it arrived.
        let tr = run(remote.clone(), Fs::Local, Op::Move, Conflict::Skip, None, vec![(rdir.join("moved"), None)], t.0.join("fetched"));
        assert!(tr.failed.is_empty() && t.read("fetched/small.txt") == "changed" && !remote.exists(&rdir.join("moved")));
        remote.remove_all(&rdir).unwrap();
    }
}

#[cfg(test)]
mod count_tests {
    use super::*;

    #[test]
    fn threaded_count_matches_the_walk() {
        let root = std::env::temp_dir().join(format!("qommander-test-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["a/b/c", "a/e", "f", "empty"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for (i, f) in ["a/1", "a/b/2", "a/b/c/3", "a/e/4", "f/5", "6"].iter().enumerate() {
            std::fs::write(root.join(f), vec![0; 100 * (i + 1)]).unwrap();
        }
        std::os::unix::fs::symlink("a", root.join("link")).unwrap();
        let (files, bytes) = (AtomicU64::new(0), AtomicU64::new(0));
        let m = count_local(&root, &files, &bytes, &|| false, None);
        let (b, n) = tree_size(&Fs::Local, &root);
        assert_eq!((bytes.into_inner(), files.into_inner()), (b, n));
        assert_eq!(m.dirs, 7);
        let mut lens = m.files.clone();
        lens.sort_unstable();
        assert_eq!(lens, vec![100, 200, 300, 400, 500, 600]);
        // A file on its own, and a stop before anything is read.
        let one = count_local(&root.join("6"), &AtomicU64::new(0), &AtomicU64::new(0), &|| false, None);
        assert_eq!((one.dirs, one.files), (0, vec![600]));
        assert_eq!(count_local(&root, &AtomicU64::new(0), &AtomicU64::new(0), &|| true, None).files.len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
#[path = "scenarios.rs"]
mod scenarios;

#[cfg(test)]
#[path = "bigtree.rs"]
mod bigtree;
