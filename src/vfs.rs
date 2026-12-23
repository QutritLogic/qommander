// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the copy engine reads and writes: this computer, or a server over SFTP. Paths are
//! absolute either way; for a server they are its own paths (the `sftp://user@host` part is
//! in the `Fs`).

use crate::sftp::{Conn, RemoteWrite};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};


/// Test-only fault injection: a plan, per thread, that makes the n-th file operation of some
/// kinds, under some folder, fail with an OS error, once or from then on (a drive unplugged,
/// a full disk, a glitch). In other builds `check` is nothing at all.
pub mod fault {
    use std::io;
    use std::path::Path;

    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Op {
        Stat,
        ReadDir,
        Open,
        Read,
        Create,
        /// Writes go to the destination only, so these aren't matched by folder.
        Write,
        Mkdir,
        Remove,
        Rename,
    }

    #[cfg(test)]
    pub use plan::*;

    #[cfg(test)]
    mod plan {
        use super::*;
        use std::cell::RefCell;
        use std::path::PathBuf;

        pub struct Plan {
            pub ops: Vec<Op>,
            /// Only operations on paths under this folder count.
            pub under: PathBuf,
            /// The first matching operation that fails (1-based); 0: none, just count.
            pub at: u64,
            /// How many fail from there on (u64::MAX: all of them).
            pub times: u64,
            pub errno: i32,
            pub seen: u64,
            pub failed: u64,
        }

        thread_local! {
            static PLAN: RefCell<Option<Plan>> = const { RefCell::new(None) };
        }

        /// Puts `plan` in place for this thread; returns the one before (its counts).
        pub fn set(plan: Option<Plan>) -> Option<Plan> {
            PLAN.with(|p| std::mem::replace(&mut *p.borrow_mut(), plan))
        }

        /// Watches every thread's operations under a folder (the counting threads too): how
        /// often each folder is listed and how many details are looked up, and, to act like a
        /// slow drive, a pause in each one. Watches end when dropped.
        pub struct Watch {
            pub under: PathBuf,
            pub delay: std::time::Duration,
            pub listed: std::sync::Mutex<std::collections::HashMap<PathBuf, u32>>,
            pub stats: std::sync::atomic::AtomicU64,
        }

        static WATCHES: std::sync::Mutex<Vec<std::sync::Arc<Watch>>> = std::sync::Mutex::new(Vec::new());

        pub struct Watching(pub std::sync::Arc<Watch>);

        impl Drop for Watching {
            fn drop(&mut self) {
                WATCHES.lock().unwrap().retain(|w| !std::sync::Arc::ptr_eq(w, &self.0));
            }
        }

        pub fn watch(under: &Path, delay: std::time::Duration) -> Watching {
            let w = std::sync::Arc::new(Watch { under: under.to_path_buf(), delay, listed: Default::default(), stats: Default::default() });
            WATCHES.lock().unwrap().push(w.clone());
            Watching(w)
        }

        fn note(op: Op, path: &Path) {
            let watches: Vec<_> = WATCHES.lock().unwrap().iter().filter(|w| path.starts_with(&w.under)).cloned().collect();
            for w in watches {
                match op {
                    Op::ReadDir => *w.listed.lock().unwrap().entry(path.to_path_buf()).or_default() += 1,
                    Op::Stat => {
                        w.stats.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    _ => {}
                }
                std::thread::sleep(w.delay);
            }
        }

        pub fn check(op: Op, path: &Path) -> io::Result<()> {
            note(op, path);
            PLAN.with(|p| {
                let mut p = p.borrow_mut();
                let Some(plan) = p.as_mut() else { return Ok(()) };
                if !plan.ops.contains(&op) || (op != Op::Write && !path.starts_with(&plan.under)) {
                    return Ok(());
                }
                plan.seen += 1;
                if plan.at > 0 && plan.seen >= plan.at && plan.failed < plan.times {
                    plan.failed += 1;
                    return Err(io::Error::from_raw_os_error(plan.errno));
                }
                Ok(())
            })
        }
    }

    #[cfg(not(test))]
    #[inline(always)]
    pub fn check(_: Op, _: &Path) -> io::Result<()> {
        Ok(())
    }
}

/// A reader whose reads go through the fault plan (tests); in other builds just the file.
struct Checked<R> {
    inner: R,
    path: std::path::PathBuf,
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        fault::check(fault::Op::Read, &self.path)?;
        self.inner.read(buf)
    }
}

#[derive(Clone)]
pub enum Fs {
    Local,
    Remote(Arc<Conn>),
}

/// Creates one of Qommander's own temporary files (a part file, a mark) new: whatever was at
/// that name is removed first and never followed (a link planted there in a shared folder
/// isn't written through), and only you can read it until it is finished and gets its real
/// permissions.
pub fn create_private(p: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    match fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(p)
}

/// The permissions a new file gets by default here (0o666 less the umask).
pub fn default_file_mode() -> u32 {
    0o666 & !umask()
}

/// The permission bits new files and folders don't get.
pub fn umask() -> u32 {
    // Read from the kernel's account of this process: umask() can only tell by setting one,
    // for every thread, and files made meanwhile would get that.
    static MASK: std::sync::LazyLock<u32> = std::sync::LazyLock::new(|| {
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let line = status.lines().find_map(|l| l.strip_prefix("Umask:"));
        line.and_then(|m| u32::from_str_radix(m.trim(), 8).ok()).unwrap_or(0o022)
    });
    *MASK
}

/// What the engine needs to know about a file.
#[derive(Clone, Debug)]
pub struct Meta {
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub mtime: SystemTime,
    pub mode: u32,
    /// (device, inode) on this computer; servers don't tell.
    pub id: Option<(u64, u64)>,
}

impl From<fs::Metadata> for Meta {
    fn from(m: fs::Metadata) -> Self {
        Meta {
            is_dir: m.is_dir(),
            is_file: m.is_file(),
            is_symlink: m.file_type().is_symlink(),
            len: m.len(),
            mtime: m.modified().unwrap_or(UNIX_EPOCH),
            mode: m.mode(),
            id: Some((m.dev(), m.ino())),
        }
    }
}

impl From<crate::sftp::Meta> for Meta {
    fn from(m: crate::sftp::Meta) -> Self {
        Meta {
            is_dir: m.is_dir,
            is_file: m.is_file,
            is_symlink: m.is_symlink,
            len: m.len,
            mtime: UNIX_EPOCH + Duration::from_secs(m.mtime.max(0) as u64),
            mode: m.mode,
            id: None,
        }
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Evicts a file from the page cache so verification reads what is on disk.
fn drop_cache(f: &File) {
    unsafe {
        libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
}

/// A file being written.
pub enum Sink {
    Local(LocalSink),
    Remote(Box<RemoteWrite>),
}

pub struct LocalSink {
    file: Arc<File>,
    /// Where the next write goes, and up to where the data was handed to `WriteBehind`.
    pos: u64,
    handed: u64,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Sink::Local(f) => {
                fault::check(fault::Op::Write, Path::new(""))?;
                let n = (&*f.file).write(buf)?;
                f.pos += n as u64;
                Ok(n)
            }
            Sink::Remote(f) => f.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Sink::Local(_) => Ok(()),
            Sink::Remote(f) => f.flush(),
        }
    }
}

impl Sink {
    /// Up to `len` bytes of `src`, from this file's position, copied by the kernel
    /// (copy_file_range): within an SMB or NFS share the server copies them itself, and Btrfs
    /// or XFS can share the blocks. An error with nothing written yet (EXDEV, EOPNOTSUPP…)
    /// means the kernel can't do it here: then copy by reading and writing.
    pub fn copy_from(&mut self, src: &File, len: usize) -> io::Result<usize> {
        let Sink::Local(f) = self else { return Err(io::Error::from(io::ErrorKind::Unsupported)) };
        fault::check(fault::Op::Write, Path::new(""))?;
        let (mut from, mut to) = (f.pos as i64, f.pos as i64);
        let n = unsafe { libc::copy_file_range(src.as_raw_fd(), &mut from, f.file.as_raw_fd(), &mut to, len, 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        f.pos += n as u64;
        Ok(n as usize)
    }

    /// Hands what was written so far to `wb` once it is a whole chunk.
    pub fn pace(&mut self, wb: &mut WriteBehind) {
        if let Sink::Local(f) = self
            && f.pos - f.handed >= WriteBehind::CHUNK
        {
            wb.push(&f.file, f.handed, f.pos);
            f.handed = f.pos;
        }
    }

    /// Completes the file and gives it the source's permissions and time. `durable`: flush it
    /// to disk and out of the cache first, so a verification reads the disk rather than RAM.
    /// Otherwise the rest of it goes to `wb`, if given.
    pub fn finish(self, mode: u32, mtime: SystemTime, durable: bool, wb: Option<&mut WriteBehind>) -> io::Result<()> {
        // No setuid or setgid on a copy (as `cp` does, and as unpacking does): a program that
        // runs as its owner shouldn't come out of a copy doing so.
        let mode = mode & 0o1777;
        match self {
            Sink::Local(f) => {
                // Some drives and network shares can't store Unix permissions or times; the
                // data is what matters, so a copy doesn't fail over them.
                // The data first, then permissions and date: an SMB share sets the date to "now"
                // when flushed after it, so verified copies there lost their dates.
                if durable {
                    f.file.sync_data()?;
                }
                let _ = f.file.set_permissions(fs::Permissions::from_mode(mode & 0o7777));
                let _ = f.file.set_modified(mtime);
                if durable {
                    drop_cache(&f.file);
                } else if let Some(wb) = wb {
                    wb.push(&f.file, f.handed, f.pos);
                }
                Ok(())
            }
            Sink::Remote(f) => f.finish(Some(mode), Some(mtime)),
        }
    }
}

/// Sends what a job writes on to the drive as it goes, at the drive's own speed. Left to
/// itself, Linux holds written data in memory, up to several GB, and only then makes the
/// writer wait, for minutes on a slow USB disk: the copy races, then seems to hang, its speed
/// and time left are wrong, and ejecting afterwards takes long. Here each file, or each chunk
/// of a big one, is started on its way to the drive at once, and once more than `AHEAD` is
/// under way the oldest part is waited for. On a fast drive the waits overlap the copying.
/// Pacing only: nothing is flushed from the drive's own cache, so it costs about nothing.
#[derive(Default)]
pub struct WriteBehind {
    under_way: std::collections::VecDeque<(Arc<File>, u64, u64)>,
    bytes: u64,
    /// Benchmarks compare with no pacing.
    #[cfg(test)]
    pub off: bool,
}

impl WriteBehind {
    pub const CHUNK: u64 = 4 << 20;
    const AHEAD: u64 = 16 << 20;
    /// Small files are held open until waited for; not too many.
    const FILES: usize = 256;

    fn push(&mut self, f: &Arc<File>, from: u64, to: u64) {
        #[cfg(test)]
        if self.off {
            return;
        }
        if to <= from {
            return;
        }
        range(f, from, to, libc::SYNC_FILE_RANGE_WRITE);
        self.under_way.push_back((f.clone(), from, to));
        self.bytes += to - from;
        while self.bytes > Self::AHEAD || self.under_way.len() > Self::FILES {
            self.wait_oldest();
        }
    }

    fn wait_oldest(&mut self) {
        if let Some((f, from, to)) = self.under_way.pop_front() {
            range(&f, from, to, libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER);
            // On the drive now, so not needed in memory: keeps the cache for what is used.
            unsafe {
                libc::posix_fadvise(f.as_raw_fd(), from as i64, (to - from) as i64, libc::POSIX_FADV_DONTNEED);
            }
            self.bytes -= to - from;
        }
    }

    /// Waits until everything is on the drive.
    pub fn settle(&mut self) {
        while !self.under_way.is_empty() {
            self.wait_oldest();
        }
    }

    /// Stops pacing (Cancel, Pause): the files close, and Linux writes the rest in its own time.
    pub fn forget(&mut self) {
        self.under_way.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    pub fn under_way(&self) -> (usize, u64) {
        (self.under_way.len(), self.bytes)
    }
}

/// sync_file_range: errors are left to the writes and the drive; this only paces.
fn range(f: &File, from: u64, to: u64, flags: libc::c_uint) {
    unsafe {
        libc::sync_file_range(f.as_raw_fd(), from as i64, (to - from) as i64, flags);
    }
}

impl Fs {
    /// Whether a rename can move files from `self` to `other`.
    pub fn same_as(&self, other: &Fs) -> bool {
        match (self, other) {
            (Fs::Local, Fs::Local) => true,
            (Fs::Remote(a), Fs::Remote(b)) => a.site() == b.site(),
            _ => false,
        }
    }

    /// A server connection that has gone away is replaced by a new one (when it can log in
    /// without asking): jobs that waited in the queue, and retries, then work again.
    pub fn refresh(&mut self) {
        if let Fs::Remote(c) = self
            && c.closed()
            && let Ok(n) = crate::sftp::conn(c.site())
        {
            *c = n;
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Fs::Local)
    }

    /// For messages: the path as the user knows it.
    pub fn display(&self, p: &Path) -> String {
        match self {
            Fs::Local => s(p),
            Fs::Remote(c) => c.site().url(&s(p)),
        }
    }

    pub fn lstat(&self, p: &Path) -> io::Result<Meta> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Stat, p)?;
                p.symlink_metadata().map(Meta::from)
            }
            Fs::Remote(c) => c.lstat(&s(p)).map(Meta::from),
        }
    }

    pub fn stat(&self, p: &Path) -> io::Result<Meta> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Stat, p)?;
                p.metadata().map(Meta::from)
            }
            Fs::Remote(c) => c.stat(&s(p)).map(Meta::from),
        }
    }

    pub fn exists(&self, p: &Path) -> bool {
        self.lstat(p).is_ok()
    }

    pub fn read_dir(&self, p: &Path) -> io::Result<Vec<PathBuf>> {
        match self {
            // Plain paths: a DirEntry keeps its directory handle open, and the source disk
            // should be free to unmount while children copy or the job is paused.
            Fs::Local => {
                fault::check(fault::Op::ReadDir, p)?;
                fs::read_dir(p)?.map(|r| r.map(|e| e.path())).collect()
            }
            Fs::Remote(c) => Ok(c.read_dir(&s(p))?.into_iter().map(PathBuf::from).collect()),
        }
    }

    /// Every file and link below `p` (or `p` itself), with metadata; folders are skipped.
    pub fn walk_files(&self, p: &Path) -> Vec<(PathBuf, Meta)> {
        let mut out = Vec::new();
        self.walk(p, &mut |path, m| {
            if !m.is_dir {
                out.push((path.to_path_buf(), m.clone()));
            }
        });
        out
    }

    /// Calls `f` for `p` and everything below it, folders before their contents. Links aren't followed.
    pub fn walk(&self, p: &Path, f: &mut dyn FnMut(&Path, &Meta)) {
        self.walk_until(p, &mut |path, m| {
            f(path, m);
            true
        });
    }

    /// Like `walk`, but stops as soon as `f` returns false; then returns false itself.
    pub fn walk_until(&self, p: &Path, f: &mut dyn FnMut(&Path, &Meta) -> bool) -> bool {
        let Ok(m) = self.lstat(p) else { return true };
        if !f(p, &m) {
            return false;
        }
        if m.is_dir {
            for child in self.read_dir(p).unwrap_or_default() {
                if !self.walk_until(&child, f) {
                    return false;
                }
            }
        }
        true
    }

    pub fn create_dir_all(&self, p: &Path) -> io::Result<()> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Mkdir, p)?;
                fs::create_dir_all(p)
            }
            Fs::Remote(c) => c.mkdir_all(&s(p)),
        }
    }

    pub fn remove_file(&self, p: &Path) -> io::Result<()> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Remove, p)?;
                fs::remove_file(p)
            }
            Fs::Remote(c) => c.remove_file(&s(p)),
        }
    }

    /// Removes an empty folder.
    pub fn remove_dir(&self, p: &Path) -> io::Result<()> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Remove, p)?;
                fs::remove_dir(p)
            }
            Fs::Remote(c) => c.remove_dir(&s(p)),
        }
    }

    pub fn remove_all(&self, p: &Path) -> io::Result<()> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Remove, p)?;
                if p.symlink_metadata()?.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }
            }
            Fs::Remote(c) => c.remove_all(&s(p)),
        }
    }

    /// Renames within this Fs; `to` must not exist.
    pub fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Rename, from)?;
                fs::rename(from, to)
            }
            Fs::Remote(c) => c.rename(&s(from), &s(to)),
        }
    }

    /// Renames, replacing a file at `to` on this computer; a server may refuse instead.
    pub fn rename_over(&self, from: &Path, to: &Path) -> io::Result<()> {
        match self {
            Fs::Local => self.rename(from, to),
            Fs::Remote(c) => {
                fault::check(fault::Op::Rename, from)?;
                c.rename_plain(&s(from), &s(to))
            }
        }
    }

    /// Renames only if nothing is at `to` (on this computer; a server's rename never replaces).
    pub fn rename_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Rename, from)?;
                use std::os::unix::ffi::OsStrExt;
                let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
                let (f, t) = (c(from)?, c(to)?);
                let r = unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) };
                if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
            }
            Fs::Remote(c) => c.rename(&s(from), &s(to)),
        }
    }

    pub fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        match self {
            Fs::Local => fs::read_link(p),
            Fs::Remote(c) => c.read_link(&s(p)).map(PathBuf::from),
        }
    }

    pub fn symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        match self {
            Fs::Local => std::os::unix::fs::symlink(target, link),
            Fs::Remote(c) => c.symlink(&s(target), &s(link)),
        }
    }

    /// A folder's date, which a copy sets once everything is in it.
    pub fn set_mtime(&self, p: &Path, mtime: SystemTime) {
        let _ = match self {
            Fs::Local => File::open(p).and_then(|f| f.set_modified(mtime)),
            Fs::Remote(c) => c.set_attrs(&s(p), None, Some(mtime)),
        };
    }

    /// Extended attributes (user.*) and ACLs from one local file or folder to another, as far
    /// as the destination's drive takes them (FAT and many shares take none).
    pub fn copy_xattrs(from: &Path, to: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).ok();
        let (Some(f), Some(t)) = (c(from), c(to)) else { return };
        // Asked how long the list is first: it has no fixed limit worth assuming.
        let size = unsafe { libc::llistxattr(f.as_ptr(), std::ptr::null_mut(), 0) };
        if size <= 0 {
            return;
        }
        let mut names = vec![0u8; size as usize];
        let n = unsafe { libc::llistxattr(f.as_ptr(), names.as_mut_ptr().cast(), names.len()) };
        if n <= 0 {
            return;
        }
        for name in names[..n as usize].split(|&b| b == 0).filter(|n| !n.is_empty()) {
            let wanted = name.starts_with(b"user.") || name == b"system.posix_acl_access" || name == b"system.posix_acl_default";
            let Ok(cname) = std::ffi::CString::new(name) else { continue };
            if !wanted {
                continue;
            }
            let len = unsafe { libc::lgetxattr(f.as_ptr(), cname.as_ptr(), std::ptr::null_mut(), 0) };
            if !(0..=1 << 20).contains(&len) {
                continue;
            }
            let mut value = vec![0u8; len as usize];
            let got = unsafe { libc::lgetxattr(f.as_ptr(), cname.as_ptr(), value.as_mut_ptr().cast(), value.len()) };
            if got >= 0 {
                unsafe { libc::lsetxattr(t.as_ptr(), cname.as_ptr(), value.as_ptr().cast(), got as usize, 0) };
            }
        }
    }

    pub fn set_mode(&self, p: &Path, mode: u32) {
        let _ = match self {
            Fs::Local => fs::set_permissions(p, fs::Permissions::from_mode(mode & 0o7777)),
            Fs::Remote(c) => c.set_attrs(&s(p), Some(mode), None),
        };
    }

    /// `set_mode`, saying why it failed.
    pub fn try_set_mode(&self, p: &Path, mode: u32) -> io::Result<()> {
        match self {
            Fs::Local => fs::set_permissions(p, fs::Permissions::from_mode(mode & 0o7777)),
            Fs::Remote(c) => c.set_attrs(&s(p), Some(mode), None),
        }
    }

    /// Reads from `offset`. `uncached`: past this computer's page cache (for verification).
    pub fn open_read(&self, p: &Path, offset: u64, uncached: bool) -> io::Result<Box<dyn Read + Send>> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Open, p)?;
                let mut f = File::open(p)?;
                if uncached {
                    drop_cache(&f);
                }
                f.seek(SeekFrom::Start(offset))?;
                Ok(Box::new(Checked { inner: f, path: p.to_path_buf() }))
            }
            Fs::Remote(c) => Ok(Box::new(c.open_read(&s(p), offset)?)),
        }
    }

    /// A new file, or (offset > 0) an existing one cut to `offset` and continued from there.
    pub fn open_write(&self, p: &Path, offset: u64) -> io::Result<Sink> {
        match self {
            Fs::Local => {
                fault::check(fault::Op::Create, p)?;
                let f = if offset == 0 {
                    create_private(p)?
                } else {
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut f = OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW).open(p)?;
                    f.set_len(offset)?;
                    f.seek(SeekFrom::Start(offset))?;
                    f
                };
                Ok(Sink::Local(LocalSink { file: Arc::new(f), pos: offset, handed: offset }))
            }
            Fs::Remote(c) => Ok(Sink::Remote(Box::new(c.open_write(&s(p), offset)?))),
        }
    }

    /// `n` bytes at `pos`.
    pub fn read_at(&self, p: &Path, pos: u64, n: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0; n];
        self.open_read(p, pos, false)?.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Free space where `p` is or will be (its nearest existing ancestor), with the drive's
    /// allocation unit and whether it is FAT. None when unknown.
    pub fn volume(&self, p: &Path) -> Option<crate::space::Volume> {
        match self {
            Fs::Local => crate::space::volume(p),
            Fs::Remote(c) => {
                let dir = p.ancestors().find(|a| self.exists(a))?;
                let free = c.free_space(&s(dir))?;
                // One id per server, apart from any local device number.
                let dev = u64::MAX - (c.site().port as u64);
                Some(crate::space::Volume { dev, free, block: 4096, fat: false })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S4: a temporary file is created new and private, never through a link planted at its name.
    #[test]
    fn private_files_are_new_and_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("qommander-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("bashrc");
        fs::write(&victim, "mine").unwrap();
        let part = dir.join(".x.qommander-part");
        std::os::unix::fs::symlink(&victim, &part).unwrap();
        let mut f = create_private(&part).unwrap();
        f.write_all(b"copy").unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "mine", "the link's target is untouched");
        let m = fs::symlink_metadata(&part).unwrap();
        assert!(m.file_type().is_file(), "a new regular file in its place");
        assert_eq!(m.permissions().mode() & 0o777, 0o600, "only you can read it while it's written");
        fs::remove_dir_all(&dir).unwrap();
    }
}
