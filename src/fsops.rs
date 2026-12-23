// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Directory listing and the quick, synchronous file operations.

use serde::Serialize;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use crate::transfer::is_locked;
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Decodes %XX escapes, as in URLs and GTK's bookmarks. The bytes need not be UTF-8: a file
/// name needn't.
pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// The local date and time of `secs` since the epoch.
pub fn local_time(secs: i64) -> Option<libc::tm> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    // SAFETY: both pointers are to live locals; localtime_r only writes `tm`.
    (!unsafe { libc::localtime_r(&t, &mut tm) }.is_null()).then_some(tm)
}

/// Expands `~` and lexically normalises `.`/`..` without resolving symlinks,
/// so navigating into a symlinked directory and back up behaves as expected.
pub fn expand(path: &str) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| "/".into());
    let raw = if path == "~" {
        home
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    };
    let mut out = PathBuf::from("/");
    for c in raw.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub path: String,
    pub entries: Vec<Entry>,
    pub free: Option<u64>,
    /// Set inside an archive: the archive file. Such folders are read-only.
    pub archive: Option<String>,
    /// On Proton Drive: the names of Proton Docs and Sheets, which open on the web only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub web_only: Vec<String>,
}

pub fn entry_for(path: &Path, name: String) -> Entry {
    let lmeta = fs::symlink_metadata(path).ok();
    let is_link = lmeta.as_ref().is_some_and(|m| m.file_type().is_symlink());
    // Show a symlink with its target's type and size (dangling links keep their own).
    let meta = if is_link { fs::metadata(path).ok().or(lmeta) } else { lmeta };
    match meta {
        Some(m) => Entry {
            name,
            is_dir: m.is_dir(),
            is_link,
            size: if m.is_dir() { 0 } else { m.len() },
            mtime: m.mtime(),
            mode: m.mode(),
        },
        None => Entry { name, is_dir: false, is_link, size: 0, mtime: 0, mode: 0 },
    }
}

fn free_space(p: &Path) -> Option<u64> {
    let c = CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

fn list_remote(c: &crate::sftp::Conn, dir: &str, show_hidden: bool) -> std::io::Result<Listing> {
    let entries = c
        .list(dir)?
        .into_iter()
        .filter(|(name, ..)| show_hidden || !name.starts_with('.'))
        .map(|(name, m, is_link)| Entry { name, is_dir: m.is_dir, is_link, size: if m.is_dir { 0 } else { m.len }, mtime: m.mtime, mode: m.mode })
        .collect();
    Ok(Listing { path: c.site().url(dir), free: c.free_space(dir), entries, archive: None, web_only: Vec::new() })
}

/// Lists a folder. With a `token`, a listing that takes a while (a network drive, a huge
/// folder) reports its count (`Event::ListProgress`) a few times a second.
pub fn list_dir(app: crate::bus::AppHandle, path: String, show_hidden: bool, token: Option<u64>) -> Result<Listing, String> {
    if let Some(dir) = crate::proton::parse(&path) {
        let (entries, web_only) = crate::proton::entries(&dir, show_hidden).map_err(err)?;
        return Ok(Listing { path: crate::proton::url(&dir), free: None, entries, archive: None, web_only });
    }
    if let Some(remote) = crate::sftp::open(&path) {
        let (c, dir) = remote.map_err(err)?;
        return list_remote(&c, &dir, show_hidden).map_err(err);
    }
    let dir = expand(&path);
    if !dir.is_dir()
        && let Some((arch, inner)) = crate::archive::split(&dir)
    {
        let entries = crate::archive::list(&arch, &inner, show_hidden).map_err(|e| format!("{}: {e}", arch.display()))?;
        let archive = Some(arch.to_string_lossy().into_owned());
        return Ok(Listing { path: dir.to_string_lossy().into_owned(), free: None, entries, archive, web_only: Vec::new() });
    }
    let rd = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries = Vec::new();
    let (mut count, mut last) = (0u64, std::time::Instant::now());
    for item in rd.flatten() {
        count += 1;
        if let Some(token) = token
            && last.elapsed() >= std::time::Duration::from_millis(200)
        {
            use crate::bus::Event;
            app.send(Event::ListProgress { token, count });
            last = std::time::Instant::now();
        }
        let name = item.file_name().to_string_lossy().into_owned();
        if show_hidden || !name.starts_with('.') {
            entries.push(entry_for(&item.path(), name));
        }
    }
    Ok(Listing { path: dir.to_string_lossy().into_owned(), free: free_space(&dir), entries, archive: None, web_only: Vec::new() })
}

pub fn make_dir(path: String) -> Result<(), String> {
    if let Some(p) = crate::proton::parse(&path) {
        return crate::proton::make_dir(&p).map_err(err);
    }
    if let Some(remote) = crate::sftp::open(&path) {
        let (c, p) = remote.map_err(err)?;
        return c.mkdir_all(&p).map_err(err);
    }
    fs::create_dir_all(expand(&path)).map_err(err)
}

pub fn create_file(path: String) -> Result<(), String> {
    if let Some(p) = crate::proton::parse(&path) {
        return crate::proton::create_file(&p).map_err(err);
    }
    if let Some(remote) = crate::sftp::open(&path) {
        let (c, p) = remote.map_err(err)?;
        return c.create_new(&p).map_err(err);
    }
    fs::OpenOptions::new().write(true).create_new(true).open(expand(&path)).map(|_| ()).map_err(err)
}

pub fn rename_path(from: String, to: String) -> Result<(), String> {
    if crate::proton::is_proton(&from) || crate::proton::is_proton(&to) {
        let (Some(a), Some(b)) = (crate::proton::parse(&from), crate::proton::parse(&to)) else {
            return Err("can't rename between Proton Drive and another place; copy or move instead".into());
        };
        return crate::proton::rename(&a, &b).map_err(err);
    }
    if crate::sftp::is_remote(&from) || crate::sftp::is_remote(&to) {
        let (Some(a), Some(b)) = (crate::sftp::parse(&from), crate::sftp::parse(&to)) else {
            return Err("can't rename between this computer and a server; copy or move instead".into());
        };
        if a.0 != b.0 {
            return Err("can't rename between two servers; copy or move instead".into());
        }
        let c = crate::sftp::conn(&a.0).map_err(err)?;
        return c.rename(&c.path(&a.1), &c.path(&b.1)).map_err(err);
    }
    let (from, to) = (expand(&from), expand(&to));
    // A case-only rename on a case-insensitive drive (FAT, exFAT) finds the file itself as
    // "existing"; anything else that exists must not be replaced.
    if let Ok(existing) = to.symlink_metadata() {
        let same = fs::symlink_metadata(&from).is_ok_and(|m| (m.dev(), m.ino()) == (existing.dev(), existing.ino()));
        if !same {
            return Err(format!("{} already exists", to.display()));
        }
        if from != to {
            // rename() does nothing when both names are the same file, so go through a
            // temporary name to change the case.
            let tmp = from.with_file_name(format!(".qommander-rename-{}", std::process::id()));
            fs::rename(&from, &tmp).map_err(err)?;
            return fs::rename(&tmp, &to).or_else(|e| fs::rename(&tmp, &from).and(Err(e))).map_err(err);
        }
    }
    fs::rename(&from, &to).map_err(err)
}

pub fn delete_paths(paths: Vec<String>, permanent: bool) -> Result<(), String> {
    if paths.iter().any(|p| crate::proton::is_proton(p)) {
        if permanent {
            return Err("Qommander moves Proton Drive files to Drive's trash; empty the trash on the Proton Drive website to delete them for good".into());
        }
        let drive: Option<Vec<String>> = paths.iter().map(|p| crate::proton::parse(p)).collect();
        let drive = drive.ok_or("can't delete Proton Drive files together with others")?;
        return crate::proton::trash(&drive).map_err(err);
    }
    if paths.iter().any(|p| crate::sftp::is_remote(p)) {
        if !permanent {
            return Err("files on a server can't go to the Trash; delete them permanently instead".into());
        }
        for p in &paths {
            let (c, path) = crate::sftp::open(p).ok_or("can't delete local and server files together")?.map_err(err)?;
            c.remove_all(&path).map_err(|e| format!("{p}: {e}"))?;
        }
        return Ok(());
    }
    let paths: Vec<PathBuf> = paths.iter().map(|p| expand(p)).collect();
    if !permanent {
        return trash::delete_all(&paths).map_err(err);
    }
    for p in &paths {
        let meta = fs::symlink_metadata(p).map_err(err)?;
        let res = if meta.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) };
        res.map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

/// The user's read-only folders that stop `paths` from being trashed or deleted: what holds
/// each path, the folder itself (to trash it) and, to delete for good, each one inside that
/// still has something in it.
fn locked_folders(paths: &[String], permanent: bool) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut add = |p: &Path| {
        if is_locked(p) && !found.iter().any(|f| f == p) {
            found.push(p.to_path_buf());
        }
    };
    for p in paths.iter().filter(|p| !crate::proton::is_proton(p) && !crate::sftp::is_remote(p)) {
        let p = expand(p);
        if let Some(parent) = p.parent() {
            add(parent);
        }
        if !permanent {
            add(&p);
            continue;
        }
        // Not through links: what they lead to isn't deleted.
        for e in WalkDir::new(&p).into_iter().flatten() {
            if e.file_type().is_dir() && fs::read_dir(e.path()).is_ok_and(|mut d| d.next().is_some()) {
                add(e.path());
            }
        }
    }
    found
}

/// The first of them, to ask about before anything is deleted.
pub fn locked_for_delete(paths: &[String], permanent: bool) -> Option<PathBuf> {
    locked_folders(paths, permanent).into_iter().next()
}

/// `delete_paths`, with the user's read-only folders writable meanwhile. Those still there
/// afterwards get their permissions back; a folder in the Trash stays writable, so that the
/// Trash can be emptied.
pub fn delete_unlocked(paths: Vec<String>, permanent: bool) -> Result<(), String> {
    let mut unlocked = Vec::new();
    for folder in locked_folders(&paths, permanent) {
        if let Ok(m) = fs::symlink_metadata(&folder) {
            let mode = m.mode() & 0o7777;
            if fs::set_permissions(&folder, fs::Permissions::from_mode(mode | 0o200)).is_ok() {
                unlocked.push((folder, mode));
            }
        }
    }
    let res = delete_paths(paths, permanent);
    for (folder, mode) in unlocked.into_iter().rev() {
        if folder.is_dir() {
            let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(mode));
        }
    }
    res
}

#[derive(Serialize)]
pub struct DirSize {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
}

/// The latest quick view sizing: an older one stops (the cursor moved on).
static QUICK_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Stops quick view's sizing of folders up to `epoch` (it shows something else now).
pub fn dir_size_stop(epoch: u64) {
    QUICK_SIZE.fetch_max(epoch, std::sync::atomic::Ordering::Relaxed);
}

/// The size of a folder's contents. `quick`: quick view's number for this request; a later
/// one, or `dir_size_stop`, ends the walk early (with what was counted so far).
pub fn dir_size(path: String, quick: Option<u64>) -> DirSize {
    use std::sync::atomic::Ordering::Relaxed;
    if let Some(q) = quick {
        QUICK_SIZE.fetch_max(q, Relaxed);
    }
    let stale = || quick.is_some_and(|q| QUICK_SIZE.load(Relaxed) > q);
    let mut s = DirSize { bytes: 0, files: 0, dirs: 0 };
    if let Some(p) = crate::proton::parse(&path) {
        // Drive counts files and folders together.
        (s.bytes, s.files) = crate::proton::size(&p).unwrap_or_default();
        return s;
    }
    if let Some(Ok((c, p))) = crate::sftp::open(&path) {
        (s.bytes, s.files, s.dirs) = crate::sftp::tree_size(&c, &p).unwrap_or_default();
        return s;
    }
    if let Some((arch, inner)) = crate::archive::split(&expand(&path)) {
        (s.bytes, s.files, s.dirs) = crate::archive::tree_size(&arch, &inner).unwrap_or_default();
        return s;
    }
    for (n, e) in WalkDir::new(expand(&path)).min_depth(1).into_iter().flatten().enumerate() {
        if n % 512 == 0 && stale() {
            break;
        }
        if e.file_type().is_dir() {
            s.dirs += 1;
        } else {
            s.files += 1;
            s.bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::{delete_unlocked, expand, locked_for_delete, rename_path};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// Read-only folders around, at and below what is deleted: all found, and those that stay
    /// keep their permissions.
    #[test]
    fn deleting_in_read_only_folders_once_allowed() {
        let dir = std::env::temp_dir().join(format!("qommander-locked-delete-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (holder, proj, sub) = (dir.join("holder"), dir.join("holder/proj"), dir.join("holder/proj/sub"));
        fs::create_dir_all(sub.join("empty")).unwrap();
        fs::write(sub.join("a"), "a").unwrap();
        fs::write(holder.join("stays"), "s").unwrap();
        let set = |p: &PathBuf, m| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
        let paths = vec![proj.to_string_lossy().into_owned()];
        assert_eq!(locked_for_delete(&paths, true), None);

        set(&sub, 0o555);
        assert_eq!(locked_for_delete(&paths, true), Some(sub.clone()));
        // The Trash takes the folder as it is: what is inside doesn't matter.
        assert_eq!(locked_for_delete(&paths, false), None);
        set(&proj, 0o555);
        assert_eq!(locked_for_delete(&paths, false), Some(proj.clone()));
        set(&holder, 0o555);
        assert_eq!(locked_for_delete(&paths, false), Some(holder.clone()));

        delete_unlocked(paths, true).unwrap();
        assert!(!proj.exists() && holder.join("stays").exists());
        assert_eq!(fs::metadata(&holder).unwrap().permissions().mode() & 0o777, 0o555);
        set(&holder, 0o755);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_never_replaces_another_file() {
        let dir = std::env::temp_dir().join(format!("qommander-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Readme"), "mine").unwrap();
        fs::write(dir.join("README"), "theirs").unwrap();
        let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
        assert!(rename_path(p("Readme"), p("README")).is_err());
        assert_eq!(fs::read_to_string(dir.join("README")).unwrap(), "theirs");
        assert!(rename_path(p("Readme"), p("ReadMe")).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn expand_normalises_without_touching_the_filesystem() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand("~"), home);
        assert_eq!(expand("~/a/../b"), home.join("b"));
        assert_eq!(expand("/usr/./lib/../bin/"), PathBuf::from("/usr/bin"));
        assert_eq!(expand("/.."), PathBuf::from("/"));
    }
}
