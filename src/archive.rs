// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Archives as folders. A path like `/dl/photos.zip/2024/a.jpg` is "inside" the archive
//! `/dl/photos.zip`; this module lists such folders, reads single entries, extracts selections
//! and packs new archives. zip and the tar family are read natively; 7z, RAR and ISO go
//! through the `7z` program. Archives are read-only here.

use crate::fsops::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Clone, Copy, PartialEq)]
pub enum Comp {
    None,
    Gz,
    Bz2,
    Xz,
    Zst,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Zip,
    Tar(Comp),
    /// One compressed file, e.g. notes.txt.gz.
    Single(Comp),
    /// 7z, RAR and ISO, through the 7z program.
    SevenZip,
}

/// The archive type from a file name, or None if it isn't one we open as a folder.
pub fn kind_of(name: &str) -> Option<Kind> {
    let n = name.to_lowercase();
    let ends = |exts: &[&str]| exts.iter().any(|e| n.ends_with(e) && n.len() > e.len());
    Some(if ends(&[".zip", ".jar", ".cbz"]) {
        Kind::Zip
    } else if ends(&[".tar"]) {
        Kind::Tar(Comp::None)
    } else if ends(&[".tar.gz", ".tgz"]) {
        Kind::Tar(Comp::Gz)
    } else if ends(&[".tar.bz2", ".tbz2", ".tbz"]) {
        Kind::Tar(Comp::Bz2)
    } else if ends(&[".tar.xz", ".txz"]) {
        Kind::Tar(Comp::Xz)
    } else if ends(&[".tar.zst", ".tzst"]) {
        Kind::Tar(Comp::Zst)
    } else if ends(&[".gz"]) {
        Kind::Single(Comp::Gz)
    } else if ends(&[".bz2"]) {
        Kind::Single(Comp::Bz2)
    } else if ends(&[".xz"]) {
        Kind::Single(Comp::Xz)
    } else if ends(&[".zst"]) {
        Kind::Single(Comp::Zst)
    } else if ends(&[".7z", ".rar", ".iso"]) {
        Kind::SevenZip
    } else {
        return None;
    })
}

/// Splits a path inside an archive into the archive file and the path within it ("" for its
/// root). None for ordinary paths: the nearest existing ancestor must be an archive file.
pub fn split(path: &Path) -> Option<(PathBuf, String)> {
    for anc in path.ancestors() {
        let Ok(meta) = fs::metadata(anc) else { continue };
        if meta.is_dir() {
            return None;
        }
        kind_of(&anc.file_name()?.to_string_lossy())?;
        let inner = path.strip_prefix(anc).ok()?.to_string_lossy().into_owned();
        return Some((anc.to_path_buf(), inner));
    }
    None
}

#[derive(Clone)]
struct Item {
    path: String,
    is_dir: bool,
    link: Option<String>,
    /// A tar hard link: `link` is then another entry's path, not a symlink target.
    hard: bool,
    size: u64,
    mtime: i64,
    mode: u32,
    /// A folder with no entry of its own: its date and mode here are made up.
    implied: bool,
}

/// The last few archives' contents, keyed by path, and by modification and change time (to
/// the nanosecond), size and inode: an archive rewritten within the same second, or replaced
/// by another of the same size, is read again.
type Key = (i64, i64, i64, u64, u64);
type Cached = (PathBuf, Key, Arc<Vec<Item>>);
static CACHE: LazyLock<Mutex<Vec<Cached>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn index(archive: &Path) -> io::Result<Arc<Vec<Item>>> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(archive)?;
    let key: Key = (meta.mtime(), meta.mtime_nsec(), meta.ctime_nsec() + meta.ctime() * 1_000_000_000, meta.len(), meta.ino());
    if let Some(hit) = CACHE.lock().unwrap().iter().find(|c| c.0 == archive && c.1 == key) {
        return Ok(hit.2.clone());
    }
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut items = match kind_of(&name).ok_or_else(|| other("not an archive"))? {
        Kind::Zip => index_zip(archive)?,
        Kind::Tar(c) => index_tar(archive, c)?,
        Kind::Single(c) => vec![Item {
            path: single_name(&name),
            is_dir: false,
            link: None,
            hard: false,
            size: single_size(archive, c)?,
            mtime: meta.mtime(),
            mode: 0o100644,
            implied: false,
        }],
        Kind::SevenZip => index_7z(archive)?,
    };
    // Folders that only exist as part of their files' paths.
    let known: BTreeSet<String> = items.iter().filter(|i| i.is_dir).map(|i| i.path.clone()).collect();
    let mut implied = BTreeSet::new();
    for i in &items {
        let mut p = i.path.as_str();
        while let Some((parent, _)) = p.rsplit_once('/') {
            if !known.contains(parent) {
                implied.insert((parent.to_string(), i.mtime));
            }
            p = parent;
        }
    }
    let mut seen = BTreeSet::new();
    for (path, mtime) in implied {
        if seen.insert(path.clone()) {
            items.push(Item { path, is_dir: true, link: None, hard: false, size: 0, mtime, mode: 0o40755, implied: true });
        }
    }
    let items = Arc::new(items);
    let mut cache = CACHE.lock().unwrap();
    cache.retain(|c| c.0 != archive);
    cache.push((archive.to_path_buf(), key, items.clone()));
    if cache.len() > 4 {
        cache.remove(0);
    }
    Ok(items)
}

fn other(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// An entry path as stored in the archive, made relative and tidy: "./a/b/" → "a/b".
/// None for paths that would escape the archive ("../x", "/etc/x").
fn clean(raw: &str) -> Option<String> {
    let mut parts = Vec::new();
    for c in Path::new(raw).components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir | Component::RootDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// An archive's name without its extension, for the folder it unpacks into: a.tar.gz → a.
pub fn stem(name: &str) -> String {
    let lower = name.to_lowercase();
    for ext in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".tbz", ".txz", ".tzst", ".tar", ".zip", ".jar", ".cbz", ".7z", ".rar", ".iso", ".gz", ".bz2", ".xz", ".zst"] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    name.to_string()
}

/// The name inside a single compressed file: notes.txt.gz → notes.txt.
fn single_name(name: &str) -> String {
    name.rsplit_once('.').map(|(stem, _)| stem.to_string()).unwrap_or_else(|| name.to_string())
}

fn single_size(archive: &Path, comp: Comp) -> io::Result<u64> {
    if comp == Comp::Gz {
        // gzip ends with the uncompressed size (mod 4 GiB): good enough to show.
        use std::io::{Seek, SeekFrom};
        let mut f = File::open(archive)?;
        if f.seek(SeekFrom::End(0))? >= 4 {
            let mut tail = [0u8; 4];
            f.seek(SeekFrom::End(-4))?;
            f.read_exact(&mut tail)?;
            return Ok(u32::from_le_bytes(tail) as u64);
        }
    }
    io::copy(&mut decoder(File::open(archive)?, comp)?, &mut io::sink())
}

fn decoder<R: Read + 'static>(r: R, comp: Comp) -> io::Result<Box<dyn Read>> {
    let r = BufReader::new(r);
    Ok(match comp {
        Comp::None => Box::new(r),
        Comp::Gz => Box::new(flate2::read::MultiGzDecoder::new(r)),
        Comp::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(r)),
        Comp::Xz => Box::new(liblzma::read::XzDecoder::new_multi_decoder(r)),
        Comp::Zst => Box::new(zstd::Decoder::with_buffer(r)?),
    })
}

/// Seconds since the epoch for a local date and time (zip and 7z store local times).
fn local_time(y: i32, mo: i32, d: i32, h: i32, mi: i32, s: i32) -> i64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (y - 1900, mo - 1, d, h, mi, s, -1);
    unsafe { libc::mktime(&mut tm) as i64 }
}

fn index_zip(archive: &Path) -> io::Result<Vec<Item>> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(io::Error::other)?;
    let mut items = Vec::new();
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(io::Error::other)?;
        let Some(path) = f.name().ok().and_then(|n| clean(&n)) else { continue };
        let mtime = f.last_modified().map_or(0, |t| {
            local_time(t.year() as i32, t.month() as i32, t.day() as i32, t.hour() as i32, t.minute() as i32, t.second() as i32)
        });
        let is_dir = f.is_dir();
        let mode = f.unix_mode().unwrap_or(if is_dir { 0o40755 } else { 0o100644 });
        let link = f.is_symlink().then(String::new);
        items.push(Item { path, is_dir, link, hard: false, size: f.size(), mtime, mode, implied: false });
    }
    Ok(items)
}

fn index_tar(archive: &Path, comp: Comp) -> io::Result<Vec<Item>> {
    let mut tar = tar::Archive::new(decoder(File::open(archive)?, comp)?);
    let mut items = Vec::new();
    for e in tar.entries()? {
        let e = e?;
        let h = e.header();
        let Some(path) = clean(&e.path()?.to_string_lossy()) else { continue };
        let kind = h.entry_type();
        let link = (kind.is_symlink() || kind.is_hard_link())
            .then(|| e.link_name().ok().flatten().map(|l| l.to_string_lossy().into_owned()).unwrap_or_default());
        if !(kind.is_file() || kind.is_dir() || link.is_some() || kind == tar::EntryType::Continuous) {
            continue;
        }
        let mode = h.mode().unwrap_or(0o644) | if kind.is_dir() { 0o40000 } else if link.is_some() { 0o120000 } else { 0o100000 };
        items.push(Item { path, is_dir: kind.is_dir(), link, hard: kind.is_hard_link(), size: h.size().unwrap_or(0), mtime: h.mtime().unwrap_or(0) as i64, mode, implied: false });
    }
    Ok(items)
}

fn seven_zip() -> io::Result<Command> {
    for prog in ["7z", "7zz", "7za"] {
        if Command::new(prog).arg("i").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
            return Ok(Command::new(prog));
        }
    }
    Err(other(format!("7z, RAR and ISO archives need the 7z program ({})", crate::system::install_hint("7zip", "7zip"))))
}

/// `7z l -slt` prints one "Key = value" block per entry.
fn index_7z(archive: &Path) -> io::Result<Vec<Item>> {
    let out = seven_zip()?.args(["l", "-slt", "-ba", "-sccUTF-8", "--"]).arg(archive).output()?;
    if !out.status.success() {
        return Err(other(String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("7z failed").to_string()));
    }
    let mut items = Vec::new();
    for block in String::from_utf8_lossy(&out.stdout).split("\n\n") {
        let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(" = ")).unwrap_or("");
        let Some(path) = clean(get("Path")) else { continue };
        let attrs = get("Attributes");
        let is_dir = get("Folder") == "+" || attrs.starts_with('D');
        let m = get("Modified");
        let num = |r: std::ops::Range<usize>| m.get(r).and_then(|s| s.parse().ok()).unwrap_or(0);
        let mtime = if m.len() >= 19 { local_time(num(0..4), num(5..7), num(8..10), num(11..13), num(14..16), num(17..19)) } else { 0 };
        // "A -rw-r--r--" carries Unix permissions after the DOS ones.
        let perms = attrs.split_whitespace().nth(1).filter(|p| p.len() == 10);
        let mode = perms.map_or(if is_dir { 0o40755 } else { 0o100644 }, |p| {
            let bits = p[1..].chars().fold(0u32, |acc, c| acc << 1 | (c != '-') as u32);
            bits | match p.as_bytes()[0] {
                b'd' => 0o40000,
                b'l' => 0o120000,
                _ => 0o100000,
            }
        });
        let link = perms.filter(|p| p.starts_with('l')).map(|_| get("Symbolic Link").to_string());
        items.push(Item { path, is_dir, link, hard: false, size: get("Size").parse().unwrap_or(0), mtime, mode, implied: false });
    }
    Ok(items)
}

/// The folder `inner` of an archive, like a directory listing.
pub fn list(archive: &Path, inner: &str, show_hidden: bool) -> io::Result<Vec<Entry>> {
    let items = index(archive)?;
    let inner = inner.trim_matches('/');
    if !inner.is_empty() && !items.iter().any(|i| i.is_dir && i.path == inner) {
        return Err(other(format!("{inner} isn't a folder in {}", archive.display())));
    }
    Ok(items
        .iter()
        .filter_map(|i| {
            let name = match i.path.rsplit_once('/') {
                Some((parent, name)) if parent == inner => name,
                None if inner.is_empty() => &i.path,
                _ => return None,
            };
            (show_hidden || !name.starts_with('.')).then(|| Entry {
                name: name.to_string(),
                is_dir: i.is_dir,
                is_link: i.link.is_some(),
                size: i.size,
                mtime: i.mtime,
                mode: i.mode,
            })
        })
        .collect())
}

/// Total size, files and folders under `inner` (for folder sizes inside an archive).
pub fn tree_size(archive: &Path, inner: &str) -> io::Result<(u64, u64, u64)> {
    let items = index(archive)?;
    let prefix = format!("{}/", inner.trim_matches('/'));
    Ok(items.iter().filter(|i| i.path.starts_with(&prefix)).fold((0, 0, 0), |(b, f, d), i| {
        if i.is_dir { (b, f, d + 1) } else { (b + i.size, f + 1, d) }
    }))
}

/// Size of one file inside an archive.
pub fn entry_size(archive: &Path, inner: &str) -> io::Result<u64> {
    let inner = inner.trim_matches('/');
    index(archive)?.iter().find(|i| i.path == inner).map(|i| i.size).ok_or_else(|| other(format!("{inner} not found")))
}

/// Up to `limit` bytes of one file inside an archive.
pub fn read_entry(archive: &Path, inner: &str, limit: u64) -> io::Result<Vec<u8>> {
    let inner = inner.trim_matches('/');
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut out = Vec::new();
    match kind_of(&name).ok_or_else(|| other("not an archive"))? {
        Kind::Zip => {
            let mut zip = zip::ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(io::Error::other)?;
            let i = (0..zip.len()).find(|&i| zip.name_for_index(i).and_then(|n| n.ok()).and_then(|n| clean(&n)).as_deref() == Some(inner)).ok_or_else(|| other("not found"))?;
            zip.by_index(i).map_err(io::Error::other)?.take(limit).read_to_end(&mut out)?;
        }
        Kind::Tar(c) => {
            let mut tar = tar::Archive::new(decoder(File::open(archive)?, c)?);
            for e in tar.entries()? {
                let e = e?;
                if clean(&e.path()?.to_string_lossy()).as_deref() == Some(inner) {
                    e.take(limit).read_to_end(&mut out)?;
                    return Ok(out);
                }
            }
            return Err(other("not found"));
        }
        Kind::Single(c) => {
            decoder(File::open(archive)?, c)?.take(limit).read_to_end(&mut out)?;
        }
        Kind::SevenZip => {
            let mut child = seven_zip()?.args(["x", "-so", "-sccUTF-8", "--"]).arg(archive).arg(inner).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
            child.stdout.take().unwrap().take(limit).read_to_end(&mut out)?;
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    Ok(out)
}

/// The entries picked: paths inside the archive, folders with everything in them.
struct Picked(HashSet<String>);

impl Picked {
    fn new(selected: &[String]) -> Picked {
        Picked(selected.iter().map(|s| s.trim_matches('/').to_string()).collect())
    }

    /// Whether `path`, or a folder it is in, was picked. ("" is everything.) Looked up, not
    /// compared one by one: thousands may be picked out of hundreds of thousands.
    fn wants(&self, path: &str) -> bool {
        self.0.contains("") || std::iter::successors(Some(path), |p| p.rsplit_once('/').map(|(parent, _)| parent)).any(|p| self.0.contains(p))
    }
}

/// Extracts the entries `selected` (paths inside the archive; folders with everything in them)
/// into `dest`, named relative to the folder `base` they were selected in. `progress` gets the
/// current name and bytes written so far, and returns false to cancel.
pub fn extract(archive: &Path, selected: &[String], base: &str, dest: &Path, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    let base = base.trim_matches('/');
    let picked = Picked::new(selected);
    let wanted = |p: &str| picked.wants(p);
    let selected: Vec<String> = selected.iter().map(|s| s.trim_matches('/').to_string()).collect();
    let rel = |p: &str| -> Option<PathBuf> {
        let r = if base.is_empty() { p } else { p.strip_prefix(base)?.strip_prefix('/')? };
        Some(PathBuf::from(r))
    };
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut done = 0u64;
    // Links are made after everything else, so no file is ever written through one.
    let mut links: Vec<(PathBuf, String, bool)> = Vec::new();
    // The files this extraction wrote: what a hard link may be copied from.
    let mut written: HashSet<PathBuf> = HashSet::new();
    let mut write = |path: &str, item: Option<&Item>, src: &mut dyn Read, done: &mut u64| -> io::Result<()> {
        let Some(r) = rel(path) else { return Ok(()) };
        let out = dest.join(&r);
        if let Some(i) = item.filter(|i| i.link.as_ref().is_some_and(|t| !t.is_empty())) {
            links.push((out, i.link.clone().unwrap_or_default(), i.hard));
            return Ok(());
        }
        write_file(dest, &out, path, item, src, done, progress)?;
        written.insert(out);
        Ok(())
    };
    let items = index(archive)?;
    // By path, the first of a name where an archive has several.
    let by_path: HashMap<&str, &Item> = items.iter().rev().map(|i| (i.path.as_str(), i)).collect();
    let find = |p: &str| by_path.get(p).copied();
    // The folders this will make get their own date and permissions at the end; those there
    // already keep theirs.
    let made: Vec<(PathBuf, u32, i64)> = items
        .iter()
        .filter(|i| i.is_dir && !i.implied && wanted(&i.path))
        .filter_map(|i| Some((dest.join(rel(&i.path)?), i.mode, i.mtime)))
        .filter(|(out, ..)| out.symlink_metadata().is_err())
        .collect();
    // Folders first, so empty ones exist too.
    for i in items.iter().filter(|i| i.is_dir && wanted(&i.path)) {
        if let Some(r) = rel(&i.path) {
            fs::create_dir_all(dest.join(r))?;
        }
    }
    match kind_of(&name).ok_or_else(|| other("not an archive"))? {
        Kind::Zip => {
            let mut zip = zip::ZipArchive::new(BufReader::new(File::open(archive)?)).map_err(io::Error::other)?;
            for idx in 0..zip.len() {
                let Some(path) = zip.name_for_index(idx).and_then(|n| n.ok()).and_then(|n| clean(&n)) else { continue };
                let item = find(&path).cloned();
                if !wanted(&path) || item.as_ref().is_some_and(|i| i.is_dir) {
                    continue;
                }
                let mut f = zip.by_index(idx).map_err(io::Error::other)?;
                let item = item.map(|mut i| {
                    if i.link.is_some() {
                        let mut t = String::new();
                        let _ = f.read_to_string(&mut t);
                        i.link = Some(t);
                    }
                    i
                });
                write(&path, item.as_ref(), &mut f, &mut done)?;
            }
        }
        Kind::Tar(c) => {
            let mut tar = tar::Archive::new(decoder(File::open(archive)?, c)?);
            for e in tar.entries()? {
                let mut e = e?;
                let Some(path) = clean(&e.path()?.to_string_lossy()) else { continue };
                // Only what the listing shows: a pax_global_header (git archive writes one) or
                // a device node is not a file to unpack.
                let kind = e.header().entry_type();
                let unpacked = kind.is_file() || kind.is_symlink() || kind.is_hard_link() || kind == tar::EntryType::Continuous;
                if wanted(&path) && unpacked {
                    let item = find(&path).cloned();
                    write(&path, item.as_ref(), &mut e, &mut done)?;
                }
            }
        }
        Kind::Single(c) => {
            let path = single_name(&name);
            if wanted(&path) {
                let item = find(&path).cloned();
                write(&path, item.as_ref(), &mut decoder(File::open(archive)?, c)?, &mut done)?;
            }
        }
        Kind::SevenZip => extract_7z(archive, &selected, base, dest, &items, progress)?,
    }
    // Hard links whose other name wasn't unpacked: (where that is in the archive, where to).
    let mut missing: Vec<(String, PathBuf)> = Vec::new();
    for (out, target, hard) in links {
        // A path that is already a folder (other entries live under it) stays one.
        if out.symlink_metadata().is_ok_and(|m| m.is_dir()) || has_link_between(dest, &out) {
            continue;
        }
        if let Some(dir) = out.parent() {
            fs::create_dir_all(dir)?;
        }
        let _ = fs::remove_file(&out);
        if hard {
            // A hard link to a hard link: follow to the entry that holds the contents.
            let mut to = clean(&target);
            for _ in 0..40 {
                match to.as_deref().and_then(find).filter(|i| i.hard) {
                    Some(i) => to = i.link.as_deref().and_then(clean),
                    None => break,
                }
            }
            let Some(to) = to else { continue };
            // The other entry, extracted alongside: copy its contents. Only a regular file this
            // extraction wrote: a hard link to a symbolic link (one pointing at
            // ~/.ssh/id_ed25519) would otherwise copy a file from outside into the folder, and
            // one already at the destination needn't hold the same.
            match rel(&to).map(|r| dest.join(r)).filter(|f| written.contains(f)) {
                Some(from) if !has_link_between(dest, &from) => {
                    fs::copy(from, &out)?;
                }
                _ => missing.push((to, out)),
            }
        } else {
            std::os::unix::fs::symlink(target, &out)?;
        }
    }
    // Those come out of the archive once more. (Only a tar has hard links.)
    if let Some(Kind::Tar(c)) = kind_of(&name)
        && !missing.is_empty()
    {
        let mut tar = tar::Archive::new(decoder(File::open(archive)?, c)?);
        for e in tar.entries()? {
            let mut e = e?;
            let kind = e.header().entry_type();
            if !(kind.is_file() || kind == tar::EntryType::Continuous) {
                continue;
            }
            let Some(path) = clean(&e.path()?.to_string_lossy()) else { continue };
            let mut outs = missing.iter().filter(|(to, _)| *to == path).map(|(_, out)| out);
            let Some(first) = outs.next() else { continue };
            write_file(dest, first, &path, find(&path), &mut e, &mut done, progress)?;
            for out in outs {
                fs::copy(first, out)?;
            }
        }
    }
    set_folder_metadata(dest, made);
    Ok(())
}

/// Dates and permissions of unpacked folders, once everything is in them (each file put in one
/// changes its date), the innermost first. Permissions as tar gives them: less the umask, and
/// the owner can always work in the folder.
fn set_folder_metadata(dest: &Path, mut folders: Vec<(PathBuf, u32, i64)>) {
    use std::os::unix::fs::PermissionsExt;
    folders.sort_by_key(|f| std::cmp::Reverse(f.0.components().count()));
    for (out, mode, mtime) in folders {
        if !out.symlink_metadata().is_ok_and(|m| m.is_dir()) || has_link_between(dest, &out) {
            continue;
        }
        if let Ok(f) = File::open(&out) {
            let _ = f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime.max(0) as u64));
            let _ = f.set_permissions(fs::Permissions::from_mode(mode & 0o777 & !crate::vfs::umask() | 0o700));
        }
    }
}

/// Writes one file of an archive, `path` inside it, to `out`.
fn write_file(dest: &Path, out: &Path, path: &str, item: Option<&Item>, src: &mut dyn Read, done: &mut u64, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    if has_link_between(dest, out) {
        return Err(other(format!("{path}: refusing to write through a symbolic link")));
    }
    let mut f = File::create(out)?;
    let mut buf = vec![0u8; 256 << 10];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])?;
        *done += n as u64;
        if !progress(path, *done) {
            drop(f);
            let _ = fs::remove_file(out);
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
    }
    if let Some(i) = item {
        use std::os::unix::fs::PermissionsExt;
        // No setuid, setgid or sticky bits from an archive.
        let _ = f.set_permissions(fs::Permissions::from_mode(i.mode & 0o777));
        let _ = f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(i.mtime.max(0) as u64));
    }
    Ok(())
}

/// Whether a folder between `dest` and `out` is a symbolic link.
fn has_link_between(dest: &Path, out: &Path) -> bool {
    let Ok(rel) = out.strip_prefix(dest) else { return true };
    let mut p = dest.to_path_buf();
    let mut parts: Vec<_> = rel.components().collect();
    parts.pop();
    parts.into_iter().any(|c| {
        p.push(c);
        p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())
    })
}

/// 7z extracts with full paths, so it unpacks into a scratch folder next to `dest` and the
/// selection is then moved into place.
fn extract_7z(archive: &Path, selected: &[String], base: &str, dest: &Path, items: &[Item], progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    let scratch = dest.join(format!(".qommander-7z-{}", std::process::id()));
    fs::create_dir_all(&scratch)?;
    let picked = Picked::new(selected);
    let total: u64 = items.iter().filter(|i| picked.wants(&i.path)).map(|i| i.size).sum();
    let result = (|| {
        let mut cmd = seven_zip()?;
        cmd.args(["x", "-y", "-bsp1", "-bso0", "-bse1", "-sccUTF-8"]).arg(format!("-o{}", scratch.display())).arg("--").arg(archive);
        cmd.args(selected.iter().filter(|s| !s.is_empty()));
        let mut child = cmd.stdout(Stdio::piped()).spawn()?;
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut last_err = String::new();
        // "  42% 3 - name"
        let finished = seven_zip_output(&mut out, &mut |text| {
            if let Some(pct) = text.split('%').next().and_then(|n| n.trim().parse::<u64>().ok()) {
                return progress(text.split(" - ").nth(1).unwrap_or(""), total * pct / 100);
            }
            if text.contains("ERROR") || text.contains("Wrong password") {
                last_err = text.to_string();
            }
            true
        })?;
        if !finished {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        if !child.wait()?.success() {
            return Err(other(if last_err.is_empty() { "7z couldn't extract this archive".into() } else { last_err }));
        }
        let from = if base.is_empty() { scratch.clone() } else { scratch.join(base) };
        for entry in fs::read_dir(&from)? {
            let entry = entry?;
            let target = dest.join(entry.file_name());
            if target.is_dir() && entry.path().is_dir() {
                merge(&entry.path(), &target)?;
            } else {
                fs::rename(entry.path(), target)?;
            }
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&scratch);
    result
}

fn merge(from: &Path, into: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = into.join(entry.file_name());
        if target.is_dir() && entry.path().is_dir() {
            merge(&entry.path(), &target)?;
        } else {
            fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The top-level names in an archive, to decide whether unpacking needs a folder of its own.
pub fn top_level(archive: &Path) -> io::Result<Vec<String>> {
    let items = index(archive)?;
    let mut names: Vec<String> = items.iter().map(|i| i.path.split('/').next().unwrap_or_default().to_string()).collect();
    names.sort();
    names.dedup();
    Ok(names)
}

pub fn total_size(archive: &Path, selected: &[String]) -> io::Result<(u64, u64)> {
    let items = index(archive)?;
    let picked = Picked::new(selected);
    Ok(items.iter().filter(|i| !i.is_dir && picked.wants(&i.path)).fold((0, 0), |(b, n), i| (b + i.size, n + 1)))
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum PackFormat {
    Zip,
    TarGz,
    TarXz,
    TarZst,
    #[serde(rename = "7z")]
    SevenZip,
}

/// Threads for xz: one alone manages about 5 MB/s at level 6. Each takes some 100 MB of
/// memory, so not every core of a big CPU is used.
const XZ_THREADS: u32 = 16;

/// An xz stream at level 6, compressed by several threads in independent blocks (which any
/// xz reads, and newer ones also decompress in parallel).
fn xz_encoder(out: File) -> io::Result<liblzma::write::XzEncoder<File>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32).min(XZ_THREADS);
    let stream = liblzma::stream::MtStreamBuilder::new().preset(6).check(liblzma::stream::Check::Crc64).threads(threads).encoder().map_err(io::Error::other)?;
    Ok(liblzma::write::XzEncoder::new_stream(out, stream))
}

/// Packs `sources` (which share a parent folder) into a new archive `out`. `total` is how many
/// bytes their files hold, counted beforehand; 7z reports a percentage of it.
pub fn pack(sources: &[PathBuf], out: &Path, format: PackFormat, total: u64, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    if out.symlink_metadata().is_ok() {
        return Err(other(format!("{} already exists", out.display())));
    }
    // Written under a hidden name and renamed when complete, so a crash or power cut never
    // leaves a broken archive that looks finished.
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let part = out.with_file_name(format!(".{name}.part"));
    // Whether the caller asked to stop: the packers' errors on the way out vary.
    let mut stopped = false;
    let progress = &mut |name: &str, done: u64| {
        let go = progress(name, done);
        stopped |= !go;
        go
    };
    // A part left by a crash, or a link planted at its name, goes first (7z would add to it).
    match fs::remove_file(&part) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let result = match format {
        PackFormat::Zip => pack_zip(sources, &part, progress),
        PackFormat::TarGz => pack_tar(sources, flate2::write::GzEncoder::new(crate::vfs::create_private(&part)?, flate2::Compression::default()), &part, progress)
            .and_then(|w| w.finish().map(|_| ())),
        PackFormat::TarXz => pack_tar(sources, xz_encoder(crate::vfs::create_private(&part)?)?, &part, progress).and_then(|w| w.finish().map(|_| ())),
        PackFormat::TarZst => pack_tar(sources, zstd::Encoder::new(crate::vfs::create_private(&part)?, 3)?, &part, progress).and_then(|w| w.finish().map(|_| ())),
        PackFormat::SevenZip => pack_7z(sources, &part, total, progress),
    }
    .map_err(|e| if stopped { io::Error::new(io::ErrorKind::Interrupted, "cancelled") } else { e })
    .and_then(|()| {
        if out.symlink_metadata().is_ok() {
            return Err(other(format!("{} appeared while packing", out.display())));
        }
        // Private while being written; the finished archive gets the usual permissions.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&part, fs::Permissions::from_mode(crate::vfs::default_file_mode()))?;
        fs::rename(&part, out)
    });
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Every file and folder under `sources`, with its name relative to their shared parent.
/// A folder that can't be read stops the pack: an archive silently missing it would look
/// complete. `part` is the archive being written, which may lie inside a source: it is left
/// out, or it would be packed into itself.
fn walk(sources: &[PathBuf], part: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    use std::os::unix::fs::MetadataExt;
    // Known by device and inode: a link can lead to the same folder by another path.
    let file_id = |p: &Path| fs::symlink_metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let part_id = file_id(part);
    let mut out = Vec::new();
    for src in sources {
        let parent = src.parent().unwrap_or(Path::new("/"));
        for e in walkdir::WalkDir::new(src).follow_links(false) {
            let e = e.map_err(|err| {
                let at = err.path().map(|p| p.display().to_string()).unwrap_or_default();
                io::Error::other(format!("{at}: can't be read ({err}); nothing was packed"))
            })?;
            if Some(e.file_name()) == part.file_name() && file_id(e.path()) == part_id {
                continue;
            }
            if let Ok(rel) = e.path().strip_prefix(parent) {
                out.push((e.path().to_path_buf(), rel.to_string_lossy().into_owned()));
            }
        }
    }
    Ok(out)
}

/// Exactly `left` bytes of a file, the size it had when its packing started: a file that got
/// shorter while being packed is an error (a tar would be broken, a zip quietly incomplete),
/// one that grew is cut there, so that one still being written to can't keep a pack going.
struct Exact<R> {
    inner: R,
    left: u64,
    name: String,
}

impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let want = buf.len().min(self.left.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("{} got shorter while it was being packed; pack it again", self.name)));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

fn copy_progress(src: &mut dyn Read, dst: &mut dyn Write, name: &str, done: &mut u64, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    let mut buf = vec![0u8; 256 << 10];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        dst.write_all(&buf[..n])?;
        *done += n as u64;
        if !progress(name, *done) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
    }
}

fn pack_zip(sources: &[PathBuf], out: &Path, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut zip = zip::ZipWriter::new(crate::vfs::create_private(out)?);
    let mut done = 0;
    for (path, name) in walk(sources, out)? {
        let meta = fs::symlink_metadata(&path)?;
        let mut opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(meta.mode() & 0o7777)
            .large_file(meta.len() >= 0xffff_ffff);
        if let Some(t) = zip_time(meta.mtime()) {
            opts = opts.last_modified_time(t);
        }
        if meta.is_symlink() {
            zip.add_symlink(name, fs::read_link(&path)?.to_string_lossy(), opts).map_err(io::Error::other)?;
        } else if meta.is_dir() {
            zip.add_directory(name, opts).map_err(io::Error::other)?;
        } else if meta.is_file() {
            zip.start_file(&name, opts).map_err(io::Error::other)?;
            let mut exact = Exact { inner: File::open(&path)?, left: meta.len(), name: name.clone() };
            copy_progress(&mut exact, &mut zip, &name, &mut done, progress)?;
        }
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(())
}

fn zip_time(secs: i64) -> Option<zip::DateTime> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    zip::DateTime::from_date_and_time((tm.tm_year + 1900).clamp(1980, 2107) as u16, tm.tm_mon as u8 + 1, tm.tm_mday as u8, tm.tm_hour as u8, tm.tm_min as u8, tm.tm_sec as u8).ok()
}

fn pack_tar<W: Write>(sources: &[PathBuf], w: W, part: &Path, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<W> {
    let mut tar = tar::Builder::new(w);
    tar.follow_symlinks(false);
    let mut done = 0;
    for (path, name) in walk(sources, part)? {
        let meta = fs::symlink_metadata(&path)?;
        let mut header = tar::Header::new_gnu();
        header.set_metadata_in_mode(&meta, tar::HeaderMode::Complete);
        if meta.is_symlink() {
            tar.append_link(&mut header, &name, fs::read_link(&path)?)?;
        } else if meta.is_dir() {
            tar.append_data(&mut header, &name, io::empty())?;
        } else if meta.is_file() {
            let exact = Exact { inner: File::open(&path)?, left: meta.len(), name: name.clone() };
            let mut reader = ProgressReader { inner: exact, name: &name, done: &mut done, progress: &mut *progress };
            tar.append_data(&mut header, &name, &mut reader)?;
        }
    }
    tar.into_inner()
}

struct ProgressReader<'a, R> {
    inner: R,
    name: &'a str,
    done: &'a mut u64,
    progress: &'a mut dyn FnMut(&str, u64) -> bool,
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        *self.done += n as u64;
        if !(self.progress)(self.name, *self.done) {
            // Not ErrorKind::Interrupted: std::io::copy (which the tar crate reads us with)
            // retries a read that fails with it, so a cancel would loop forever. pack() turns
            // this back into Interrupted.
            return Err(io::Error::other("cancelled"));
        }
        Ok(n)
    }
}

/// Feeds 7z's output to `f` piece by piece: -bsp1 redraws its progress line with backspaces
/// (no \r, no newline until the end), other messages end in newlines. Stops, returning false,
/// when `f` does.
fn seven_zip_output(out: &mut dyn Read, f: &mut dyn FnMut(&str) -> bool) -> io::Result<bool> {
    let mut buf = [0u8; 4096];
    let mut piece = Vec::new();
    loop {
        let n = out.read(&mut buf)?;
        if n == 0 {
            let text = String::from_utf8_lossy(&piece);
            return Ok(text.trim().is_empty() || f(text.trim()));
        }
        for &b in &buf[..n] {
            if matches!(b, b'\x08' | b'\r' | b'\n') {
                let text = String::from_utf8_lossy(&piece);
                if !text.trim().is_empty() && !f(text.trim()) {
                    return Ok(false);
                }
                piece.clear();
            } else {
                piece.push(b);
            }
        }
    }
}

fn pack_7z(sources: &[PathBuf], out: &Path, total: u64, progress: &mut dyn FnMut(&str, u64) -> bool) -> io::Result<()> {
    let parent = sources.first().and_then(|s| s.parent()).unwrap_or(Path::new("/"));
    let mut cmd = seven_zip()?;
    // -t7z: the name being written ends in .part, which 7z can't take the format from.
    cmd.current_dir(parent).args(["a", "-t7z", "-y", "-bsp1", "-bso0", "-bse1", "-snl", "-sccUTF-8", "--"]).arg(out);
    cmd.args(sources.iter().filter_map(|s| s.file_name()));
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    // "  42% 2424 + name"
    let finished = seven_zip_output(&mut reader, &mut |text| match text.split('%').next().and_then(|n| n.trim().parse::<u64>().ok()) {
        Some(pct) => progress(text.split(" + ").nth(1).unwrap_or(""), total * pct / 100),
        None => true,
    })?;
    if !finished {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    if child.wait()?.success() { Ok(()) } else { Err(other("7z couldn't create the archive")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D14: a file that got shorter while being packed is an error, never a broken archive.
    #[test]
    fn picks_a_folder_with_what_is_in_it() {
        let p = Picked::new(&["a/b".into(), "c/".into()]);
        for (path, wanted) in [("a/b", true), ("a/b/x/y", true), ("c/d", true), ("a", false), ("a/bc", false), ("x/a/b", false)] {
            assert_eq!(p.wants(path), wanted, "{path}");
        }
        assert!(Picked::new(&["".into()]).wants("anything"));
    }

    #[test]
    fn unpacked_folders_keep_their_date_and_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("qommander-unpack-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dest/kept")).unwrap();
        let was = fs::metadata(dir.join("dest/kept")).unwrap().permissions().mode();
        let mut tar = tar::Builder::new(File::create(dir.join("a.tar")).unwrap());
        for (path, is_dir) in [("private/", true), ("private/sub/", true), ("private/sub/f", false), ("kept/", true), ("implied/f", false)] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(if is_dir { tar::EntryType::Directory } else { tar::EntryType::Regular });
            h.set_mode(if is_dir { 0o700 } else { 0o644 });
            h.set_mtime(1_000_000);
            h.set_size(0);
            tar.append_data(&mut h, path, io::empty()).unwrap();
        }
        tar.finish().unwrap();
        extract(&dir.join("a.tar"), &["".into()], "", &dir.join("dest"), &mut |_, _| true).unwrap();
        let meta = |p: &str| fs::metadata(dir.join("dest").join(p)).unwrap();
        for p in ["private", "private/sub"] {
            assert_eq!((meta(p).mode() & 0o777, meta(p).mtime()), (0o700, 1_000_000), "{p}");
        }
        // One that was there keeps its own, and one without an entry is just a new folder.
        assert_eq!(meta("kept").permissions().mode(), was);
        assert_ne!(meta("kept").mtime(), 1_000_000);
        assert_ne!(meta("implied").mtime(), 1_000_000);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shrunk_file_fails_the_pack() {
        let mut short = Exact { inner: &b"abc"[..], left: 5, name: "f.bin".into() };
        let mut out = Vec::new();
        let e = std::io::copy(&mut short, &mut out).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
        assert!(e.to_string().contains("f.bin got shorter"));
        let mut long = Exact { inner: &b"abcdef"[..], left: 4, name: "g".into() };
        let mut out = Vec::new();
        std::io::copy(&mut long, &mut out).unwrap();
        assert_eq!(out, b"abcd", "a file that grew is cut at its header's size");
    }

    /// D15: a folder that can't be read stops the pack instead of being left out quietly.
    #[test]
    fn an_unreadable_folder_stops_the_pack() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("qommander-pack-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/private")).unwrap();
        fs::write(dir.join("src/private/secret.txt"), "x").unwrap();
        fs::set_permissions(dir.join("src/private"), fs::Permissions::from_mode(0o000)).unwrap();
        let r = walk(&[dir.join("src")], &dir.join("t.zip"));
        fs::set_permissions(dir.join("src/private"), fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&dir);
        // root reads anything; then there is nothing to refuse.
        if unsafe { libc::geteuid() } != 0 {
            let e = r.unwrap_err();
            assert!(e.to_string().contains("can't be read"), "{e}");
        }
    }

    #[test]
    fn archive_paths_are_split_and_cleaned() {
        assert!(kind_of("a.tar.gz") == Some(Kind::Tar(Comp::Gz)));
        assert!(kind_of("notes.txt.gz") == Some(Kind::Single(Comp::Gz)));
        assert!(kind_of(".zip").is_none());
        assert_eq!(clean("./a//b/"), Some("a/b".into()));
        assert_eq!(clean("../etc/passwd"), None);
        assert_eq!(clean("/abs/x"), Some("abs/x".into()));
        assert_eq!(single_name("notes.txt.gz"), "notes.txt");
    }

    #[test]
    fn seven_zip_progress_is_split_at_backspaces() {
        let raw = b"  0M Scan\x08\x08\x08\x08    \x08\x08\x08\x08  0% 1001 + a/b.nfo\x08\x08\x08\x08 5% 2424 + a/c d.bin\x08\x08\nEverything is Ok\n";
        let mut seen = Vec::new();
        assert!(seven_zip_output(&mut &raw[..], &mut |t| { seen.push(t.to_string()); true }).unwrap());
        assert_eq!(seen, ["0M Scan", "0% 1001 + a/b.nfo", "5% 2424 + a/c d.bin", "Everything is Ok"]);
        let mut n = 0;
        assert!(!seven_zip_output(&mut &raw[..], &mut |_| { n += 1; n < 2 }).unwrap(), "stops when told");
    }

    #[test]
    fn seven_zip_packs_under_a_part_name() {
        if seven_zip().is_err() {
            return; // 7z isn't installed here
        }
        let dir = std::env::temp_dir().join(format!("xc-arch7-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        fs::write(dir.join("src/sub/a.txt"), b"hello").unwrap();
        let out = dir.join("t.7z");
        pack(&[dir.join("src")], &out, PackFormat::SevenZip, 5, &mut |_, _| true).unwrap();
        assert!(out.is_file() && !dir.join(".t.7z.part").exists());
        assert_eq!(top_level(&out).unwrap(), vec!["src".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_round_trip() {
        let dir = std::env::temp_dir().join(format!("xc-arch-{}", std::process::id()));
        let src = dir.join("src");
        fs::create_dir_all(src.join("sub/empty")).unwrap();
        fs::write(src.join("sub/a.txt"), b"hello").unwrap();
        fs::write(src.join("b.txt"), b"world!").unwrap();
        for format in [PackFormat::Zip, PackFormat::TarGz, PackFormat::TarXz, PackFormat::TarZst] {
            let ext = match format {
                PackFormat::Zip => "zip",
                PackFormat::TarGz => "tar.gz",
                PackFormat::TarXz => "tar.xz",
                _ => "tar.zst",
            };
            let out = dir.join(format!("t.{ext}"));
            let _ = fs::remove_file(&out);
            pack(std::slice::from_ref(&src), &out, format, 0, &mut |_, _| true).unwrap();
            assert!(!dir.join(format!(".t.{ext}.part")).exists(), "the .part file is renamed into place");
            let (arch, inner) = split(&out.join("src/sub")).unwrap();
            assert_eq!((arch.as_path(), inner.as_str()), (out.as_path(), "src/sub"));
            let mut names: Vec<String> = list(&out, "src/sub", true).unwrap().into_iter().map(|e| e.name).collect();
            names.sort();
            assert_eq!(names, ["a.txt", "empty"], "{ext}");
            assert_eq!(read_entry(&out, "src/b.txt", 100).unwrap(), b"world!");
            let dest = dir.join(format!("x-{ext}"));
            let _ = fs::remove_dir_all(&dest);
            extract(&out, &["src/sub".into()], "src", &dest, &mut |_, _| true).unwrap();
            assert_eq!(fs::read(dest.join("sub/a.txt")).unwrap(), b"hello", "{ext}");
            assert!(dest.join("sub/empty").is_dir(), "{ext}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A tar with a symlink "evil" to `outside`, a file written through it, and a hard link
    /// in a subfolder.
    fn crafted_tar(path: &Path, outside: &Path) {
        let mut b = tar::Builder::new(File::create(path).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        b.append_link(&mut h, "evil", outside).unwrap();
        for (name, data) in [("evil/pwned.txt", &b"pwned"[..]), ("d/a.txt", &b"AAAA"[..])] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o4755);
            b.append_data(&mut h, name, data).unwrap();
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_size(0);
        b.append_link(&mut h, "d/b.txt", "d/a.txt").unwrap();
        b.finish().unwrap();
    }

    #[test]
    fn pax_global_headers_are_not_unpacked() {
        let dir = std::env::temp_dir().join(format!("xc-pax-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dest")).unwrap();
        let tar = dir.join("git.tar");
        let mut b = tar::Builder::new(File::create(&tar).unwrap());
        let pax = b"52 comment=0123456789abcdef0123456789abcdef01234567\n";
        let mut h = tar::Header::new_ustar();
        h.set_entry_type(tar::EntryType::XGlobalHeader);
        h.set_size(pax.len() as u64);
        b.append_data(&mut h, "pax_global_header", &pax[..]).unwrap();
        let mut h = tar::Header::new_ustar();
        h.set_size(2);
        b.append_data(&mut h, "proj/a.txt", &b"hi"[..]).unwrap();
        b.finish().unwrap();
        drop(b);
        assert!(index_tar(&tar, Comp::None).unwrap().iter().all(|i| i.path != "pax_global_header"));
        extract(&tar, &[String::new()], "", &dir.join("dest"), &mut |_, _| true).unwrap();
        assert_eq!(fs::read(dir.join("dest/proj/a.txt")).unwrap(), b"hi");
        assert!(!dir.join("dest/pax_global_header").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hard_link_unpacks_without_its_other_name() {
        let dir = std::env::temp_dir().join(format!("qommander-hardlink-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dest")).unwrap();
        let tar = dir.join("t.tar");
        let mut b = tar::Builder::new(File::create(&tar).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_size(4);
        h.set_mode(0o644);
        b.append_data(&mut h, "d/a.txt", &b"AAAA"[..]).unwrap();
        for (name, to) in [("d/b.txt", "d/a.txt"), ("d/c.txt", "d/b.txt")] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Link);
            h.set_size(0);
            b.append_link(&mut h, name, to).unwrap();
        }
        b.finish().unwrap();
        drop(b);
        // An unrelated file under the other name, already at the destination.
        fs::write(dir.join("dest/a.txt"), "somebody else's").unwrap();
        extract(&tar, &["d/b.txt".into(), "d/c.txt".into()], "d", &dir.join("dest"), &mut |_, _| true).unwrap();
        assert_eq!(fs::read(dir.join("dest/b.txt")).unwrap(), b"AAAA");
        assert_eq!(fs::read(dir.join("dest/c.txt")).unwrap(), b"AAAA");
        assert_eq!(fs::read(dir.join("dest/a.txt")).unwrap(), b"somebody else's");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_stays_inside_and_copies_hard_links() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("xc-evil-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let outside = dir.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let tar = dir.join("evil.tar");
        crafted_tar(&tar, &outside);
        let dest = dir.join("dest");
        fs::create_dir_all(&dest).unwrap();
        let _ = extract(&tar, &[String::new()], "", &dest, &mut |_, _| true);
        assert!(!outside.join("pwned.txt").exists(), "wrote through a symlink out of the destination");
        assert_eq!(fs::read(dest.join("d/b.txt")).unwrap(), b"AAAA", "hard link should hold the file's contents");
        assert_eq!(fs::metadata(dest.join("d/a.txt")).unwrap().permissions().mode() & 0o7777, 0o755, "setuid bit must be dropped");
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
#[path = "archive_scenarios.rs"]
mod scenarios;
