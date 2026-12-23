// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Checksum files: creating them (in the formats of sha256sum and friends, b3sum, xxhsum and
//! SFV), verifying them, and the hash of a single file to compare with one from a website.

use crate::fsops::{err, expand};
use crate::jobs::Jobs;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use crate::bus::{AppHandle, Emitter, Manager, State};
use walkdir::WalkDir;

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Sum {
    Md5,
    Sha1,
    Sha256,
    Sha512,
    Blake3,
    Xxh128,
    /// CRC32, written as SFV.
    Crc32,
}

impl Sum {
    /// The extension of its checksum files.
    pub fn ext(self) -> &'static str {
        match self {
            Sum::Md5 => "md5",
            Sum::Sha1 => "sha1",
            Sum::Sha256 => "sha256",
            Sum::Sha512 => "sha512",
            Sum::Blake3 => "b3",
            Sum::Xxh128 => "xxh128",
            Sum::Crc32 => "sfv",
        }
    }

    fn hex_len(self) -> usize {
        match self {
            Sum::Md5 | Sum::Xxh128 => 32,
            Sum::Sha1 => 40,
            Sum::Sha256 | Sum::Blake3 => 64,
            Sum::Sha512 => 128,
            Sum::Crc32 => 8,
        }
    }

    /// The algorithm a checksum file is for, from its name: `x.sha256`, `SHA256SUMS`, `x.sfv`…
    pub fn for_file(name: &str) -> Option<Sum> {
        let lower = name.to_ascii_lowercase();
        let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
        Some(match ext {
            "md5" => Sum::Md5,
            "sha1" => Sum::Sha1,
            "sha256" => Sum::Sha256,
            "sha512" => Sum::Sha512,
            "b3" | "blake3" => Sum::Blake3,
            "xxh128" => Sum::Xxh128,
            "sfv" => Sum::Crc32,
            _ => match lower.as_str() {
                "md5sums" => Sum::Md5,
                "sha1sums" => Sum::Sha1,
                "sha256sums" => Sum::Sha256,
                "sha512sums" => Sum::Sha512,
                "b3sums" => Sum::Blake3,
                _ => return None,
            },
        })
    }

    /// For a file of unknown name: by the length of its first hash.
    fn for_hex_len(n: usize) -> Option<Sum> {
        Some(match n {
            32 => Sum::Md5,
            40 => Sum::Sha1,
            64 => Sum::Sha256,
            128 => Sum::Sha512,
            8 => Sum::Crc32,
            _ => return None,
        })
    }

    /// The tag of BSD-style lines: `SHA256 (file) = …`.
    fn for_tag(tag: &str) -> Option<Sum> {
        Some(match tag.to_ascii_uppercase().as_str() {
            "MD5" => Sum::Md5,
            "SHA1" => Sum::Sha1,
            "SHA256" => Sum::Sha256,
            "SHA512" => Sum::Sha512,
            "BLAKE3" => Sum::Blake3,
            "XXH128" => Sum::Xxh128,
            "CRC32" => Sum::Crc32,
            _ => return None,
        })
    }
}

enum Hasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
    Blake3(Box<blake3::Hasher>),
    Xxh128(Box<xxhash_rust::xxh3::Xxh3>),
    Crc32(crc32fast::Hasher),
}

impl Hasher {
    fn new(sum: Sum) -> Self {
        match sum {
            Sum::Md5 => Hasher::Md5(md5::Md5::new()),
            Sum::Sha1 => Hasher::Sha1(sha1::Sha1::new()),
            Sum::Sha256 => Hasher::Sha256(sha2::Sha256::new()),
            Sum::Sha512 => Hasher::Sha512(sha2::Sha512::new()),
            Sum::Blake3 => Hasher::Blake3(Box::default()),
            Sum::Xxh128 => Hasher::Xxh128(Box::default()),
            Sum::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Md5(h) => h.update(data),
            Hasher::Sha1(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
            Hasher::Sha512(h) => h.update(data),
            Hasher::Blake3(h) => {
                h.update(data);
            }
            Hasher::Xxh128(h) => h.update(data),
            Hasher::Crc32(h) => h.update(data),
        }
    }

    /// Lowercase hex, as the *sum tools print it; CRC32 in capitals, as SFV files have it.
    fn finish(self) -> String {
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        match self {
            Hasher::Md5(h) => hex(&h.finalize()),
            Hasher::Sha1(h) => hex(&h.finalize()),
            Hasher::Sha256(h) => hex(&h.finalize()),
            Hasher::Sha512(h) => hex(&h.finalize()),
            Hasher::Blake3(h) => h.finalize().to_hex().to_string(),
            Hasher::Xxh128(h) => hex(&h.digest128().to_be_bytes()),
            Hasher::Crc32(h) => format!("{:08X}", h.finalize()),
        }
    }
}

/// Hashes a file with each of `sums` in one read. `tick` gets the bytes read since the last
/// call and returns false to stop (the result is then an Interrupted error).
fn hash_file(path: &Path, sums: &[Sum], tick: &mut dyn FnMut(u64) -> bool) -> io::Result<Vec<String>> {
    // A checksum file can list anything: a named pipe would block the read forever.
    if !crate::viewer::is_regular(path) {
        return Err(io::Error::other(crate::viewer::not_regular(path)));
    }
    let mut f = File::open(path)?;
    let mut hashers: Vec<Hasher> = sums.iter().map(|&s| Hasher::new(s)).collect();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        for h in &mut hashers {
            h.update(&buf[..n]);
        }
        if !tick(n as u64) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
    }
    Ok(hashers.into_iter().map(Hasher::finish).collect())
}

// ── checksum file format ──────────────────────────────────────────────────────

/// A name as sha256sum writes it: names with a backslash or line break get a leading
/// backslash on the line and those characters escaped.
fn escape(name: &str) -> (bool, String) {
    if !name.contains(['\\', '\n', '\r']) {
        return (false, name.to_string());
    }
    (true, name.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r"))
}

fn unescape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// One line of a checksum file, for `name` (relative, with `/`).
fn line(sum: Sum, name: &str, hash: &str) -> String {
    if sum == Sum::Crc32 {
        return format!("{name} {hash}\n");
    }
    let (escaped, name) = escape(name);
    format!("{}{hash}  {name}\n", if escaped { "\\" } else { "" })
}

#[derive(Debug, PartialEq)]
struct Listed {
    name: String,
    sum: Sum,
    expected: String,
}

/// The files a checksum file lists. `name` decides SFV and, with the first hash's length, the
/// algorithm; BSD-style lines (`SHA256 (file) = …`) carry their own.
fn parse(name: &str, text: &str) -> Result<Vec<Listed>, String> {
    let by_name = Sum::for_file(name);
    let sfv = by_name == Some(Sum::Crc32);
    let is_hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    let mut out = Vec::new();
    let mut guessed: Option<Sum> = by_name;
    // Windows programs begin a UTF-8 file with a byte order mark.
    for raw in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
        let l = raw.trim_end_matches('\r');
        if l.trim().is_empty() || l.starts_with('#') || (sfv && l.starts_with(';')) {
            continue;
        }
        if sfv {
            if let Some((file, crc)) = l.trim_end().rsplit_once(' ').filter(|(_, c)| c.len() == 8 && is_hex(c)) {
                out.push(Listed { name: file.trim().to_string(), sum: Sum::Crc32, expected: crc.to_string() });
                continue;
            }
            return Err(format!("not an SFV line: {l}"));
        }
        // BSD: TAG (name) = hex
        if let Some((tag, rest)) = l.split_once(" (")
            && let (Some(sum), Some((file, hex))) = (Sum::for_tag(tag), rest.rsplit_once(") = "))
            && is_hex(hex)
        {
            out.push(Listed { name: file.to_string(), sum, expected: hex.to_string() });
            continue;
        }
        // GNU: [\]hex␠␠name, or hex␠*name (binary mode), or hex␠name.
        let (escaped, l) = match l.strip_prefix('\\') {
            Some(rest) => (true, rest),
            None => (false, l),
        };
        let Some((hex, rest)) = l.split_once(' ').filter(|(h, _)| is_hex(h)) else {
            return Err(format!("not a checksum line: {raw}"));
        };
        let file = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('*')).unwrap_or(rest);
        let sum = match guessed {
            Some(s) => s,
            None => {
                let s = Sum::for_hex_len(hex.len()).ok_or(format!("unknown hash length {} in: {raw}", hex.len()))?;
                guessed = Some(s);
                s
            }
        };
        if hex.len() != sum.hex_len() {
            return Err(format!("a {}-character hash where {} has {}: {raw}", hex.len(), sum.ext(), sum.hex_len()));
        }
        out.push(Listed { name: if escaped { unescape(file) } else { file.to_string() }, sum, expected: hex.to_string() });
    }
    if out.is_empty() {
        return Err("no checksums in this file".into());
    }
    Ok(out)
}

/// Where a listed file is, from the checksum file's folder. Lists made on Windows write
/// folders with `\`, which is also a letter a name may hold: that reading goes first.
fn listed_path(base: &Path, name: &str) -> PathBuf {
    let as_written = base.join(name);
    if !name.contains('\\') || as_written.symlink_metadata().is_ok() {
        return as_written;
    }
    let windows = base.join(name.replace('\\', "/"));
    if windows.exists() { windows } else { as_written }
}

/// Writes a checksum file for files a verified copy has just hashed, in the folder they are all
/// in, named after that folder (or with a number, if the name is taken). `files` are (path, hex). Returns the file and how many it lists.
pub fn save_copied(sum: Sum, files: &[(&str, &str)]) -> Result<(PathBuf, usize), String> {
    let mut dir = Path::new(files.first().ok_or("no verified files to list")?.0).parent().unwrap_or(Path::new("/")).to_path_buf();
    while !files.iter().all(|f| Path::new(f.0).starts_with(&dir)) && dir.pop() {}
    let mut text = String::new();
    for (path, hash) in files {
        let rel = Path::new(path).strip_prefix(&dir).map_err(|e| e.to_string())?;
        text.push_str(&line(sum, &rel.to_string_lossy(), hash));
    }
    let name = dir.file_name().map_or_else(|| "checksums".into(), |n| n.to_string_lossy().into_owned());
    let out = (1..)
        .map(|n| dir.join(if n == 1 { format!("{name}.{}", sum.ext()) } else { format!("{name} ({n}).{}", sum.ext()) }))
        .find(|p| p.symlink_metadata().is_err())
        .expect("some name is free");
    write_new(&out, &text).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok((out, files.len()))
}

// ── jobs ──────────────────────────────────────────────────────────────────────

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Progress<'a> {
    id: u64,
    done: u64,
    total: u64,
    files_done: usize,
    files: usize,
    file: &'a str,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    name: String,
    /// "ok", "failed" (different hash), "missing" or "error" (couldn't be read).
    status: &'static str,
    expected: String,
    actual: Option<String>,
    error: Option<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct Done {
    id: u64,
    cancelled: bool,
    error: Option<String>,
    /// Verify: one per listed file.
    results: Vec<Check>,
    /// Create: the checksum files written.
    written: Vec<String>,
    /// One file's hashes, in the order asked for.
    hashes: Vec<String>,
}

/// Reports progress at most ten times a second.
struct Reporter<'a> {
    app: &'a AppHandle,
    id: u64,
    done: u64,
    total: u64,
    files: usize,
    files_done: usize,
    last: Instant,
}

impl Reporter<'_> {
    fn send(&mut self, file: &str, force: bool) {
        if force || self.last.elapsed() >= Duration::from_millis(100) {
            self.last = Instant::now();
            let (id, done, total, files_done, files) = (self.id, self.done, self.total, self.files_done, self.files);
            let _ = self.app.emit("checksum-progress", Progress { id, done, total, files_done, files, file });
        }
    }
}

/// Runs `work` as a job in the queue of `dir`'s disk, then sends checksum-done.
fn spawn(app: AppHandle, jobs: &Jobs, dir: &Path, work: impl FnOnce(&mut Reporter, &dyn Fn() -> bool) -> Done + Send + 'static) -> u64 {
    let (id, ctl) = jobs.register(crate::jobs::device_of(dir).into_iter().collect());
    thread::spawn(move || {
        let _slot = crate::jobs::Slot::new(&app, id, false);
        app.state::<Jobs>().wait_turn(id);
        let mut rep = Reporter { app: &app, id, done: 0, total: 0, files: 0, files_done: 0, last: Instant::now() };
        let mut done = work(&mut rep, &|| ctl.cancelled());
        done.id = id;
        done.cancelled = ctl.cancelled();
        app.state::<Jobs>().finish(id);
        crate::when_done::other_job_done(&app);
        let _ = app.emit("checksum-done", done);
    });
    id
}

/// The files under `items` (files, or folders taken whole), sorted, as paths relative to `dir`.
fn collect(dir: &Path, items: &[String]) -> Result<Vec<(String, PathBuf, u64)>, String> {
    let mut out = Vec::new();
    for item in items {
        let p = dir.join(item);
        for e in WalkDir::new(&p).sort_by_file_name() {
            let e = e.map_err(err)?;
            let Ok(meta) = fs::metadata(e.path()) else { continue };
            if !meta.is_file() {
                continue;
            }
            let rel = e.path().strip_prefix(dir).map_err(err)?.to_string_lossy().into_owned();
            out.push((rel, e.path().to_path_buf(), meta.len()));
        }
    }
    Ok(out)
}

/// Writes `text` to `path` through a temporary file, so a stopped run leaves nothing half-written.
fn write_new(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_file_name(format!(".{}.qommander-tmp", path.file_name().unwrap_or_default().to_string_lossy()));
    let mut f = crate::vfs::create_private(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(crate::vfs::default_file_mode()))?;
    f.sync_all()?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn create(dir: &Path, items: &[String], sum: Sum, each: bool, out: &str, rep: &mut Reporter, stop: &dyn Fn() -> bool) -> Result<Vec<String>, String> {
    let out_path = dir.join(out);
    let files: Vec<_> = collect(dir, items)?.into_iter().filter(|(_, p, _)| each || *p != out_path).collect();
    rep.total = files.iter().map(|f| f.2).sum();
    rep.files = files.len();
    let mut text = if sum == Sum::Crc32 { "; Generated by Qommander\n".to_string() } else { String::new() };
    let mut written = Vec::new();
    for (rel, path, _) in &files {
        rep.send(rel, true);
        let hash = hash_file(path, &[sum], &mut |n| {
            rep.done += n;
            rep.send(rel, false);
            !stop()
        })
        .map_err(|e| format!("{rel}: {e}"))?
        .remove(0);
        rep.files_done += 1;
        if each {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let target = path.with_file_name(format!("{name}.{}", sum.ext()));
            let head = if sum == Sum::Crc32 { "; Generated by Qommander\n" } else { "" };
            write_new(&target, &format!("{head}{}", line(sum, &name, &hash))).map_err(|e| format!("{}: {e}", target.display()))?;
            written.push(target.to_string_lossy().into_owned());
        } else {
            text.push_str(&line(sum, rel, &hash));
        }
    }
    if !each {
        write_new(&out_path, &text).map_err(|e| format!("{}: {e}", out_path.display()))?;
        written.push(out_path.to_string_lossy().into_owned());
    }
    Ok(written)
}

fn verify(sum_file: &Path, listed: &[Listed], rep: &mut Reporter, stop: &dyn Fn() -> bool) -> Vec<Check> {
    let base = sum_file.parent().unwrap_or(Path::new("/"));
    let paths: Vec<PathBuf> = listed.iter().map(|l| listed_path(base, &l.name)).collect();
    rep.total = paths.iter().filter_map(|p| fs::metadata(p).ok()).map(|m| m.len()).sum();
    rep.files = listed.len();
    let mut out = Vec::new();
    for (l, path) in listed.iter().zip(&paths) {
        if stop() {
            break;
        }
        rep.send(&l.name, true);
        // A name such as ../x or /etc/x is checked, but said to be outside; only a regular file
        // is read (a listed /dev/zero would be hashed forever).
        let inside = path.strip_prefix(base).unwrap_or(path);
        let outside = inside.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir));
        let note = |e: Option<String>| match (outside, e) {
            (true, Some(e)) => Some(format!("{e} (outside this folder)")),
            (true, None) => Some("outside this folder".to_string()),
            (false, e) => e,
        };
        let check = |status, actual, error: Option<String>| Check { name: l.name.clone(), status, expected: l.expected.clone(), actual, error: note(error) };
        let res = if !path.exists() {
            check("missing", None, None)
        } else if !crate::viewer::is_regular(path) {
            check("error", None, Some("not a regular file".into()))
        } else {
            match hash_file(path, &[l.sum], &mut |n| {
                rep.done += n;
                rep.send(&l.name, false);
                !stop()
            }) {
                Ok(h) if h[0].eq_ignore_ascii_case(&l.expected) => check("ok", Some(h[0].clone()), None),
                Ok(h) => check("failed", Some(h[0].clone()), None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                Err(e) => check("error", None, Some(e.to_string())),
            }
        };
        rep.files_done += 1;
        out.push(res);
    }
    out
}

// ── commands ──────────────────────────────────────────────────────────────────

/// Creates checksum files for `items` (names in `dir`; folders are taken whole): one file
/// `out` listing them all, or with `each`, one next to every file. Fails before starting if a
/// file to be written exists and `overwrite` is false ("exists: …").
#[allow(clippy::too_many_arguments)]
pub fn checksum_create(
    app: AppHandle,
    jobs: State<Jobs>,
    dir: String,
    items: Vec<String>,
    sum: Sum,
    each: bool,
    out: String,
    overwrite: bool,
) -> Result<u64, String> {
    let dir = expand(&dir);
    if !overwrite {
        let clash: Vec<String> = if each {
            collect(&dir, &items)?
                .into_iter()
                .map(|(_, p, _)| p.with_file_name(format!("{}.{}", p.file_name().unwrap_or_default().to_string_lossy(), sum.ext())))
                .filter(|p| p.exists())
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                .collect()
        } else {
            Some(out.clone()).filter(|o| dir.join(o).exists()).into_iter().collect()
        };
        if !clash.is_empty() {
            return Err(format!("exists: {}", clash.join(", ")));
        }
    }
    let d = dir.clone();
    Ok(spawn(app, &jobs, &d, move |rep, stop| match create(&dir, &items, sum, each, &out, rep, stop) {
        Ok(written) => Done { written, ..Default::default() },
        // Stopped: nothing was written, and that's not an error.
        Err(_) if stop() => Done::default(),
        Err(e) => Done { error: Some(e), ..Default::default() },
    }))
}

/// Checks the files a checksum file lists (relative to its folder).
pub fn checksum_verify(app: AppHandle, jobs: State<Jobs>, path: String) -> Result<u64, String> {
    let path = expand(&path);
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let meta = fs::metadata(&path).map_err(err)?;
    if meta.len() > 64 << 20 {
        return Err("too big for a checksum file".into());
    }
    let text = String::from_utf8_lossy(&fs::read(&path).map_err(err)?).into_owned();
    let listed = parse(&name, &text)?;
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(spawn(app, &jobs, &dir, move |rep, stop| Done { results: verify(&path, &listed, rep, stop), ..Default::default() }))
}

/// One file's hashes with each of `sums`, read once.
pub fn checksum_of(app: AppHandle, jobs: State<Jobs>, path: String, sums: Vec<Sum>) -> Result<u64, String> {
    let path = expand(&path);
    let size = fs::metadata(&path).map_err(err)?.len();
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(spawn(app, &jobs, &dir, move |rep, stop| {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        (rep.total, rep.files) = (size, 1);
        match hash_file(&path, &sums, &mut |n| {
            rep.done += n;
            rep.send(&name, false);
            !stop()
        }) {
            Ok(hashes) => Done { hashes, ..Default::default() },
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Done::default(),
            Err(e) => Done { error: Some(e.to_string()), ..Default::default() },
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("qommander-sum-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn of(data: &[u8], sum: Sum) -> String {
        let mut h = Hasher::new(sum);
        h.update(data);
        h.finish()
    }

    #[test]
    fn known_digests() {
        assert_eq!(of(b"abc", Sum::Md5), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(of(b"abc", Sum::Sha1), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(of(b"abc", Sum::Sha256), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(of(b"abc", Sum::Sha512).starts_with("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a"));
        assert_eq!(of(b"", Sum::Blake3), "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262");
        assert_eq!(of(b"abc", Sum::Crc32), "352441C2");
        // XXH128 of "" (xxhsum -H2 prints this for an empty file).
        assert_eq!(of(b"", Sum::Xxh128), "99aa06d3014798d86001c324468d497f");
        for s in [Sum::Md5, Sum::Sha1, Sum::Sha256, Sum::Sha512, Sum::Blake3, Sum::Xxh128, Sum::Crc32] {
            assert_eq!(of(b"x", s).len(), s.hex_len());
        }
    }

    #[test]
    fn reads_lists_made_on_windows() {
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(parse("x.sha256", &format!("\u{feff}{abc}  a\r\n")).unwrap()[0].name, "a");
        assert_eq!(parse("x.sfv", "\u{feff}; made by x\r\na 352441C2\r\n").unwrap()[0].name, "a");
        let dir = std::env::temp_dir().join(format!("qommander-sum-windows-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/f"), "x").unwrap();
        assert_eq!(listed_path(&dir, "sub\\f"), dir.join("sub/f"));
        assert_eq!(listed_path(&dir, "sub\\gone"), dir.join("sub\\gone"));
        fs::write(dir.join("sub\\f"), "y").unwrap();
        assert_eq!(listed_path(&dir, "sub\\f"), dir.join("sub\\f"), "a name with a backslash");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_gnu_bsd_and_sfv() {
        let gnu = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  a b.txt\n\
                   ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad *bin.iso\r\n\
                   \\ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  back\\\\slash\\nline\n\
                   # comment\n\n";
        let l = parse("SHA256SUMS", gnu).unwrap();
        assert_eq!(l.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["a b.txt", "bin.iso", "back\\slash\nline"]);
        assert!(l.iter().all(|x| x.sum == Sum::Sha256));
        // Unknown name: the hash length decides.
        assert_eq!(parse("sums.txt", "900150983cd24fb0d6963f7d28e17f72  x\n").unwrap()[0].sum, Sum::Md5);
        // b3sum files have the same layout; the name says BLAKE3.
        assert_eq!(parse("x.b3", &format!("{}  f\n", "a".repeat(64))).unwrap()[0].sum, Sum::Blake3);
        let bsd = parse("CHECKSUM", "SHA1 (dir/file (1).txt) = a9993e364706816aba3e25717850c26c9cd0d89d\n").unwrap();
        assert_eq!(bsd, vec![Listed { name: "dir/file (1).txt".into(), sum: Sum::Sha1, expected: "a9993e364706816aba3e25717850c26c9cd0d89d".into() }]);
        let sfv = parse("disc.sfv", "; made by x\nTrack 01.flac 352441C2\n").unwrap();
        assert_eq!(sfv, vec![Listed { name: "Track 01.flac".into(), sum: Sum::Crc32, expected: "352441C2".into() }]);
        assert!(parse("x.sha256", "900150983cd24fb0d6963f7d28e17f72  x\n").is_err(), "wrong length for the name");
        assert!(parse("x.md5", "hello world\n").is_err());
        assert!(parse("x.md5", "\n# only comments\n").is_err());
    }

    #[test]
    fn written_lines_parse_back() {
        for sum in [Sum::Sha256, Sum::Crc32, Sum::Md5] {
            let name = if sum == Sum::Crc32 { "a b.txt" } else { "odd\\name\nhere" };
            let hash = of(b"abc", sum);
            let l = parse(&format!("x.{}", sum.ext()), &line(sum, name, &hash)).unwrap();
            assert_eq!(l, vec![Listed { name: name.into(), sum, expected: hash }]);
        }
    }

    #[test]
    fn create_and_verify_a_folder() {
        let t = Tmp::new("roundtrip");
        fs::create_dir_all(t.0.join("sub")).unwrap();
        fs::write(t.0.join("a.txt"), b"abc").unwrap();
        fs::write(t.0.join("sub/b.bin"), vec![7u8; 3 << 20]).unwrap();
        let files = collect(&t.0, &["a.txt".into(), "sub".into()]).unwrap();
        assert_eq!(files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["a.txt", "sub/b.bin"]);
        // The hashing and the file format, without a running app.
        let mut text = String::new();
        for (rel, path, _) in &files {
            text.push_str(&line(Sum::Sha256, rel, &hash_file(path, &[Sum::Sha256], &mut |_| true).unwrap()[0]));
        }
        write_new(&t.0.join("all.sha256"), &text).unwrap();
        let listed = parse("all.sha256", &fs::read_to_string(t.0.join("all.sha256")).unwrap()).unwrap();
        assert_eq!(listed[0].expected, of(b"abc", Sum::Sha256));
        // Corrupt one, remove nothing: it fails; then remove it: missing.
        fs::write(t.0.join("sub/b.bin"), vec![8u8; 3 << 20]).unwrap();
        let check = |l: &Listed| {
            let p = t.0.join(&l.name);
            if !p.exists() {
                return "missing";
            }
            if hash_file(&p, &[l.sum], &mut |_| true).unwrap()[0] == l.expected { "ok" } else { "failed" }
        };
        assert_eq!(listed.iter().map(check).collect::<Vec<_>>(), ["ok", "failed"]);
        fs::remove_file(t.0.join("sub/b.bin")).unwrap();
        assert_eq!(listed.iter().map(check).collect::<Vec<_>>(), ["ok", "missing"]);
        // No temporary file is left behind.
        assert!(fs::read_dir(&t.0).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains("qommander-tmp")));
    }

    /// Our files pass `md5sum -c` and the like, and we read what they write, odd names included.
    /// Skips a tool that isn't installed.
    #[test]
    fn gnu_tools_agree() {
        use std::process::Command;
        let t = Tmp::new("gnu");
        let names = ["plain.txt", "with space.bin", "back\\slash\nand line"];
        for (i, n) in names.iter().enumerate() {
            fs::write(t.0.join(n), format!("content {i}")).unwrap();
        }
        for (sum, tool) in [(Sum::Md5, "md5sum"), (Sum::Sha1, "sha1sum"), (Sum::Sha256, "sha256sum"), (Sum::Sha512, "sha512sum")] {
            if Command::new(tool).arg("--version").output().is_err() {
                continue;
            }
            let text: String = names.iter().map(|n| line(sum, n, &hash_file(&t.0.join(n), &[sum], &mut |_| true).unwrap()[0])).collect();
            let ours = format!("ours.{}", sum.ext());
            fs::write(t.0.join(&ours), &text).unwrap();
            let check = Command::new(tool).arg("-c").arg(&ours).current_dir(&t.0).output().unwrap();
            assert!(check.status.success(), "{tool} -c rejected our file: {}", String::from_utf8_lossy(&check.stdout));
            let theirs = Command::new(tool).args(names).current_dir(&t.0).output().unwrap();
            let listed = parse(&format!("theirs.{}", sum.ext()), &String::from_utf8(theirs.stdout).unwrap()).unwrap();
            assert_eq!(listed.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), names, "{tool}");
            for l in &listed {
                assert_eq!(l.expected, hash_file(&t.0.join(&l.name), &[sum], &mut |_| true).unwrap()[0]);
            }
        }
    }

    #[test]
    fn stopping_interrupts_a_hash() {
        let t = Tmp::new("stop");
        fs::write(t.0.join("big"), vec![0u8; 4 << 20]).unwrap();
        let e = hash_file(&t.0.join("big"), &[Sum::Sha256], &mut |_| false).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn several_sums_in_one_read() {
        let t = Tmp::new("multi");
        fs::write(t.0.join("f"), b"abc").unwrap();
        let h = hash_file(&t.0.join("f"), &[Sum::Md5, Sum::Sha1, Sum::Crc32], &mut |_| true).unwrap();
        assert_eq!(h, vec![of(b"abc", Sum::Md5), of(b"abc", Sum::Sha1), of(b"abc", Sum::Crc32)]);
    }

    #[test]
    fn a_verified_copys_hashes_make_a_file_that_checks() {
        let dir = std::env::temp_dir().join(format!("qommander-save-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), "abc").unwrap();
        fs::write(dir.join("sub/b.txt"), "abc").unwrap();
        // The copy engine's own hashes, as it hands them over.
        for (algo, sum) in [(crate::hash::Algo::Xxh3, Sum::Xxh128), (crate::hash::Algo::Sha256, Sum::Sha256), (crate::hash::Algo::Blake3, Sum::Blake3)] {
            let mut h = crate::hash::Hasher::new(algo);
            h.update(b"abc");
            let hex: String = h.finish().iter().map(|b| format!("{b:02x}")).collect();
            let (a, b) = (dir.join("a.txt"), dir.join("sub/b.txt"));
            let (out, n) = save_copied(sum, &[(a.to_str().unwrap(), &hex), (b.to_str().unwrap(), &hex)]).unwrap();
            assert_eq!((n, out.parent()), (2, Some(dir.as_path())));
            let listed = parse(out.file_name().unwrap().to_str().unwrap(), &fs::read_to_string(&out).unwrap()).unwrap();
            assert_eq!(listed.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["a.txt", "sub/b.txt"]);
            assert!(listed.iter().all(|l| hash_file(&dir.join(&l.name), &[l.sum], &mut |_| true).unwrap()[0] == l.expected));
        }
        // A second one doesn't replace the first.
        let a = dir.join("a.txt");
        let (again, _) = save_copied(Sum::Sha256, &[(a.to_str().unwrap(), "00")]).unwrap();
        assert_eq!(again.file_name().unwrap().to_str().unwrap(), format!("qommander-save-{} (2).sha256", std::process::id()));
        fs::remove_dir_all(&dir).unwrap();
    }
}
