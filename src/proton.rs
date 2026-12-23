// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Proton Drive, through Proton's own command-line program `proton-drive` (Proton has no Rust
//! library, and its end-to-end encryption is not something to write again). The program keeps
//! the login (it signs in through the browser); Qommander never sees a password or a key.
//!
//! A Drive path is written `proton:/my-files/folder/file`. `proton:/` lists the sections
//! (My files, Shared with me, …). Without the program the feature is simply not there.
//!
//! What the program does, as found with version 0.9.0 (and relied on below):
//! - `filesystem list -j DIR` prints a JSON array of nodes; `-j` goes after the subcommand.
//!   A file's `activeRevision` holds the size, modification time and SHA-1 the uploader
//!   claimed (`claimedSize`, `claimedModificationTime`, `claimedDigests.sha1`).
//! - Errors are one line on stderr and exit code 1, also with `-j`.
//! - Every call takes about a second, so listings are kept for a few seconds.
//! - Progress is printed only to a terminal, and never with `-j` (see `run_pty`).
//! - A download that is stopped leaves a partial file under the real name, and downloads don't
//!   keep the modification time: the jobs (proton_jobs.rs) download into a scratch folder.
//! - A stopped upload leaves nothing on Drive; uploads keep the modification time.
//! - Proton Docs and Sheets can't be downloaded: the program skips them.
//! - Permanent deletion works only on items in Drive's trash, addressed by name there.

use crate::fsops::Entry;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, BufRead, Read};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(not(test))]
use std::sync::LazyLock;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SCHEME: &str = "proton:";

/// The start of the error for a session that has to sign in again; the UI looks for it.
pub const SIGNED_OUT: &str = "Not signed in to Proton Drive";

/// Shown for "/" in a name, which a path can't hold; the program gets it escaped as "\/".
const SLASH: char = '\u{2215}';

/// The sections of `proton:/` that work as folders here (the trash, photos and albums don't yet).
const SECTIONS: [&str; 4] = ["my-files", "shared-with-me", "shared-by-me", "devices"];

/// How long a listing is reused. Qommander's own changes drop it at once.
const LIST_TTL: Duration = Duration::from_secs(5);

/// Calls that only look or change one node; a transfer has no time limit.
const QUICK_TIMEOUT: Duration = Duration::from_secs(120);

// ── addresses ─────────────────────────────────────────────────────────────────

pub fn is_proton(s: &str) -> bool {
    s.starts_with("proton:/")
}

/// The Drive path of a `proton:/…` address, with `.` and `..` resolved.
pub fn parse(s: &str) -> Option<String> {
    let rest = s.strip_prefix(SCHEME)?;
    rest.starts_with('/').then(|| normalise(rest))
}

pub fn url(path: &str) -> String {
    format!("{SCHEME}{path}")
}

fn normalise(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The folder a path is in ("/" for a section).
pub fn parent(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}

pub fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

pub fn join(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
}

/// `rel` (a/b, or empty for `dir` itself) below `dir`.
pub fn join_rel(dir: &str, rel: &str) -> String {
    if rel.is_empty() { dir.to_string() } else { join(dir, rel) }
}

/// A path as the program reads it: shown slashes go back to escaped ones, and a node whose
/// name the program can't be given as text (one holding "\\" or a real "∕", which would read
/// back as an escaped "/") is given by its uid, which the program takes in place of a name.
pub fn cli_path(path: &str) -> String {
    if !path.starts_with('/') {
        return cli_name(path);
    }
    addrs(|a| {
        let mut shown = String::new();
        let mut out = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            shown.push('/');
            shown.push_str(part);
            out.push('/');
            match a.get(&shown) {
                Some(uid) => out.push_str(uid),
                None => out.push_str(&cli_name(part)),
            }
        }
        if out.is_empty() { "/".into() } else { out }
    })
}

/// A new name as the program reads it.
pub fn cli_name(name: &str) -> String {
    name.replace(SLASH, "\\/")
}

/// Shown paths of nodes that are addressed by uid (see `cli_path`), from the latest listings.
type Addrs = HashMap<String, String>;

#[cfg(not(test))]
static ADDRS: LazyLock<Mutex<Addrs>> = LazyLock::new(Default::default);

fn addrs<R>(f: impl FnOnce(&mut Addrs) -> R) -> R {
    #[cfg(test)]
    {
        thread_local! { static ADDRS: std::cell::RefCell<Addrs> = std::cell::RefCell::default(); }
        ADDRS.with(|a| f(&mut a.borrow_mut()))
    }
    #[cfg(not(test))]
    f(&mut ADDRS.lock().unwrap())
}

/// A name the program reads differently from how it is written.
fn awkward(name: &str) -> bool {
    name.contains('\\') || name.contains(SLASH)
}

fn shown_name(name: &str) -> String {
    name.replace('/', &SLASH.to_string())
}

// ── the program ──────────────────────────────────────────────────────────────

/// The program chosen in Preferences, if any; then it is the only one used.
static CHOSEN: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A program to run instead, with its environment (tests).
#[cfg(test)]
pub type TestCli = Option<(PathBuf, Vec<(String, String)>)>;

#[cfg(test)]
thread_local! {
    /// Tests run a fake program, per thread, with its own environment.
    pub static TEST_CLI: std::cell::RefCell<TestCli> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn set_test_cli(cli: TestCli) {
    TEST_CLI.with(|t| *t.borrow_mut() = cli);
    cache(|c| c.clear());
}

fn is_exe(p: &Path) -> bool {
    p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Where `proton-drive` is: the one chosen in Preferences, else on PATH, else in ~/.local/bin
/// (a program started from the menu may not have that on its PATH).
pub fn cli() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some((p, _)) = TEST_CLI.with(|t| t.borrow().clone()) {
        return Some(p);
    }
    if let Some(p) = CHOSEN.lock().unwrap().clone() {
        return is_exe(&p).then_some(p);
    }
    let on_path = std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join("proton-drive")).find(|p| is_exe(p)));
    on_path.or_else(|| dirs::home_dir().map(|h| h.join(".local/bin/proton-drive")).filter(|p| is_exe(p)))
}

fn not_installed() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "Proton Drive needs Proton's proton-drive program, which isn't installed")
}

/// The program with `args`, in its own process group (so Cancel stops all of it), reading nothing.
pub fn command<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> io::Result<Command> {
    let exe = cli().ok_or_else(not_installed)?;
    let mut c = Command::new(exe);
    c.args(args).stdin(Stdio::null()).process_group(0).env("NO_COLOR", "1");
    #[cfg(test)]
    if let Some((_, env)) = TEST_CLI.with(|t| t.borrow().clone()) {
        c.envs(env);
    }
    Ok(c)
}

/// Stops a running program and everything it started.
pub fn kill(child: &mut Child) {
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Pauses (true) or continues the program, for a paused job.
pub fn hold(child: &Child, stop: bool) {
    unsafe {
        libc::kill(-(child.id() as i32), if stop { libc::SIGSTOP } else { libc::SIGCONT });
    }
}

/// Drops the terminal's colour and cursor codes from the program's output.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() || c == '~' {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The error the program reported, as an io::Error of the fitting kind.
pub fn error_from(stderr: &str, stdout: &str) -> io::Error {
    let text = strip_ansi(stderr);
    let line = text
        .lines()
        .chain(strip_ansi(stdout).lines())
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("proton-drive failed without saying why")
        .to_string();
    let low = line.to_lowercase();
    // The sign-in is kept in the desktop's keyring: when that can't be reached, signing in
    // again doesn't help ("Failed to load session from secrets … org.freedesktop.secrets").
    if low.contains("secrets") || low.contains("keyring") {
        return io::Error::other(format!(
            "Proton Drive's program couldn't reach the keyring where it keeps your sign-in. Is the desktop's keyring running? ({line})"
        ));
    }
    let signed_out = ["log in", "login", "sign in", "signed in", "logged in", "unauthori", "authenticat", "session"]
        .iter()
        .any(|w| without_names(&low).contains(w));
    if signed_out {
        return io::Error::new(io::ErrorKind::PermissionDenied, format!("{SIGNED_OUT} ({line})"));
    }
    let kind = if low.contains("not found") {
        io::ErrorKind::NotFound
    } else if low.contains("already exists") {
        io::ErrorKind::AlreadyExists
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(kind, line)
}

/// An error line without the names of files in it, which may hold any word ("session.mp4"):
/// what follows "not found:", and everything from a Drive path on.
fn without_names(line: &str) -> &str {
    let line = line.split("not found:").next().unwrap_or(line);
    let path = line.match_indices('/').find(|(i, _)| line[..*i].chars().next_back().is_none_or(|c| c.is_whitespace() || c == '\'' || c == '"'));
    path.map_or(line, |(i, _)| &line[..i])
}

/// Waits for `child`, reading its output. `tick` runs every 20 ms meanwhile (to pause it or
/// report progress); when it returns false the program is stopped, as it is after `limit`.
/// Returns what it printed on stdout; a failure is the error it printed.
pub fn finish(mut child: Child, tick: &mut dyn FnMut(&Child) -> bool, limit: Option<Duration>) -> io::Result<String> {
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut r) = r {
                let _ = r.read_to_string(&mut s);
            }
            s
        })
    };
    let out = read(child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|e| Box::new(e) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if !tick(&child) {
            kill(&mut child);
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        if limit.is_some_and(|l| start.elapsed() > l) {
            kill(&mut child);
            return Err(io::Error::new(io::ErrorKind::TimedOut, "Proton Drive didn't answer in time"));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // A program it started that keeps the pipes open must not keep this waiting: after the
    // process has exited, its readers get a moment, then what they have is used.
    let settle = Instant::now() + Duration::from_secs(2);
    while !(out.is_finished() && err.is_finished()) && Instant::now() < settle {
        std::thread::sleep(Duration::from_millis(10));
    }
    let take = |h: std::thread::JoinHandle<String>| if h.is_finished() { h.join().unwrap_or_default() } else { String::new() };
    let (out, err) = (take(out), take(err));
    if status.success() { Ok(out) } else { Err(error_from(&err, &out)) }
}

/// Runs a quick call and returns its output.
pub fn run(args: &[&str]) -> io::Result<String> {
    let child = command(args)?.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    finish(child, &mut |_| true, Some(QUICK_TIMEOUT))
}

/// Starts the program on a pseudo-terminal, where it reports progress, and returns it with
/// the lines it prints (progress lines end with "\r", so both "\r" and "\n" end a line).
pub fn run_pty(args: &[String]) -> io::Result<(Child, std::sync::mpsc::Receiver<String>)> {
    let (mut master, mut slave) = (0, 0);
    // Wide, so long names aren't cut short.
    let size = libc::winsize { ws_row: 50, ws_col: 400, ws_xpixel: 0, ws_ypixel: 0 };
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    let mut cmd = command(args)?;
    cmd.stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
    let child = cmd.spawn()?;
    // The child holds the terminal now; with our copy closed, reading ends when it exits.
    drop(cmd);
    let (tx, rx) = std::sync::mpsc::channel();
    let file = std::fs::File::from(master);
    std::thread::spawn(move || {
        let mut r = io::BufReader::new(file);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            // Reads to "\n"; the "\r"-separated progress frames are split below.
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    for part in String::from_utf8_lossy(&buf).split('\r') {
                        let line = strip_ansi(part).trim().to_string();
                        if !line.is_empty() && tx.send(line).is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });
    Ok((child, rx))
}

// ── listings ────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// As shown: the uid when the name can't be decrypted, "/" as SLASH.
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since 1970.
    pub mtime: i64,
    pub sha1: Option<String>,
    /// The size is the file's own; without a claimed size Drive only says what it stores,
    /// which includes the encryption, so a download can't be checked against it.
    pub size_exact: bool,
    /// Proton Docs and Sheets: they open on the web, and can't be downloaded.
    pub web_only: bool,
}

/// Seconds since 1970 of an ISO time such as "2024-05-06T05:08:09.000Z".
pub fn iso_secs(s: &str) -> Option<i64> {
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    // Days from civil (Howard Hinnant's algorithm).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se)
}

/// The node, and its uid when it has to be addressed by it.
fn node_addr(v: &Value) -> Option<(Node, Option<String>)> {
    // The sections of "/" have only a path.
    if let Some(p) = v.get("path").and_then(Value::as_str) {
        let name = p.trim_start_matches('/');
        return SECTIONS.contains(&name).then(|| (Node { name: name.into(), is_dir: true, size: 0, mtime: 0, sha1: None, size_exact: true, web_only: false }, None));
    }
    let name = v.get("name")?;
    // A name that can't be decrypted, or one no file system can take as it is (Drive accepts
    // "..", "." and even an empty name or NUL), is shown and addressed by its uid instead: such a
    // name joined onto a local folder would point outside it.
    let usable = |n: &&str| !n.is_empty() && *n != "." && *n != ".." && !n.contains('\0');
    let uid = v.get("uid").and_then(Value::as_str);
    let (name, addr) = match (name.get("ok").and_then(Value::as_bool), name.get("value").and_then(Value::as_str).filter(usable)) {
        (Some(true), Some(n)) => (shown_name(n), uid.filter(|_| awkward(n)).map(str::to_string)),
        _ => (uid?.to_string(), None),
    };
    let is_dir = match v.get("type")?.as_str()? {
        "folder" => true,
        "file" => false,
        _ => return None, // albums and photos have sections of their own
    };
    let rev = v.get("activeRevision");
    let claimed = |k: &str| rev.and_then(|r| r.get(k));
    let exact = claimed("claimedSize").and_then(Value::as_u64);
    let size = exact.or_else(|| v.get("totalStorageSize").and_then(Value::as_u64)).unwrap_or(0);
    let mtime = claimed("claimedModificationTime")
        .and_then(Value::as_str)
        .or_else(|| v.get("modificationTime").and_then(Value::as_str))
        .and_then(iso_secs)
        .unwrap_or(0);
    let sha1 = claimed("claimedDigests").and_then(|d| d.get("sha1")).and_then(Value::as_str).map(str::to_lowercase);
    let web_only = v.get("mediaType").and_then(Value::as_str).is_some_and(|m| m.starts_with("application/vnd.proton."));
    Some((Node { name, is_dir, size: if is_dir { 0 } else { size }, mtime, sha1, size_exact: is_dir || exact.is_some(), web_only }, addr))
}

#[cfg(test)]
fn parse_listing(json: &str) -> io::Result<Vec<Node>> {
    Ok(parse_listing_addr(json)?.into_iter().map(|(n, _)| n).collect())
}

fn parse_listing_addr(json: &str) -> io::Result<Vec<(Node, Option<String>)>> {
    let v: Value = serde_json::from_str(json).map_err(|e| io::Error::other(format!("Proton Drive sent a listing Qommander can't read: {e}")))?;
    let items = v.as_array().ok_or_else(|| io::Error::other("Proton Drive sent a listing Qommander can't read"))?;
    Ok(items.iter().filter_map(node_addr).collect())
}

type Listings = HashMap<String, (Instant, Vec<Node>)>;

#[cfg(not(test))]
static CACHE: LazyLock<Mutex<Listings>> = LazyLock::new(Default::default);

/// Listings kept for a few seconds. Tests each have a Drive of their own, on their own thread.
fn cache<R>(f: impl FnOnce(&mut Listings) -> R) -> R {
    #[cfg(test)]
    {
        thread_local! { static CACHE: std::cell::RefCell<Listings> = std::cell::RefCell::default(); }
        CACHE.with(|c| f(&mut c.borrow_mut()))
    }
    #[cfg(not(test))]
    f(&mut CACHE.lock().unwrap())
}

/// The folder's contents, reused for a few seconds.
pub fn list(dir: &str) -> io::Result<Vec<Node>> {
    if let Some(nodes) = cache(|c| c.get(dir).filter(|(at, _)| at.elapsed() < LIST_TTL).map(|(_, n)| n.clone())) {
        return Ok(nodes);
    }
    list_fresh(dir)
}

/// The folder's contents as they are now.
pub fn list_fresh(dir: &str) -> io::Result<Vec<Node>> {
    let listed = parse_listing_addr(&run(&["filesystem", "list", "-j", "--", &cli_path(dir)])?)?;
    // What is addressed by uid in this folder is what this listing says, nothing older: a
    // stale uid would point at whatever node now has it under another name.
    addrs(|a| {
        a.retain(|p, _| parent(p) != dir);
        for (n, uid) in &listed {
            if let Some(uid) = uid {
                a.insert(join(dir, &n.name), uid.clone());
            }
        }
    });
    let nodes: Vec<Node> = listed.into_iter().map(|(n, _)| n).collect();
    cache(|c| c.insert(dir.to_string(), (Instant::now(), nodes.clone())));
    Ok(nodes)
}

/// Drops every listing kept: a job decides on what is on Drive now.
pub fn forget_all() {
    cache(|c| c.clear());
}

/// Drops what is known about `dir` and everything below it, after a change there.
pub fn forget(dir: &str) {
    let below = format!("{}/", dir.trim_end_matches('/'));
    cache(|c| c.retain(|d, _| d != dir && !d.starts_with(&below)));
}

/// The node at `path`, if there is one. Sections and "/" are folders.
pub fn stat(path: &str) -> io::Result<Option<Node>> {
    if path == "/" || parent(path) == "/" {
        let name = base(path);
        return Ok(Some(Node { name: name.into(), is_dir: true, size: 0, mtime: 0, sha1: None, size_exact: true, web_only: false }));
    }
    let name = base(path);
    Ok(list(&parent(path))?.into_iter().find(|n| n.name == name))
}

/// Nodes below a folder, by their path relative to it ("a/b.txt").
pub type Below = Vec<(String, Node)>;

/// Every file below `dir`, and every folder, from one listing per folder; `seen` gets the
/// bytes and files found so far.
pub fn walk(dir: &str, stop: &dyn Fn() -> bool, seen: &mut dyn FnMut(u64, u64)) -> io::Result<(Below, Below)> {
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    let mut todo = vec![String::new()];
    while let Some(rel) = todo.pop() {
        if stop() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let here = if rel.is_empty() { dir.to_string() } else { join(dir, &rel) };
        for n in list(&here)? {
            let r = if rel.is_empty() { n.name.clone() } else { format!("{rel}/{}", n.name) };
            if n.is_dir {
                todo.push(r.clone());
                dirs.push((r, n));
            } else {
                files.push((r, n));
            }
        }
        seen(files.iter().map(|(_, n)| n.size).sum(), files.len() as u64);
    }
    Ok((files, dirs))
}

// ── quick operations (used by fsops) ──────────────────────────────────────

/// A listing for the panel.
pub fn entries(dir: &str, show_hidden: bool) -> io::Result<(Vec<Entry>, Vec<String>)> {
    let nodes = list_fresh(dir)?;
    let web_only = nodes.iter().filter(|n| n.web_only).map(|n| n.name.clone()).collect();
    let entries = nodes
        .into_iter()
        .filter(|n| show_hidden || !n.name.starts_with('.'))
        .map(|n| Entry { name: n.name, is_dir: n.is_dir, is_link: false, size: n.size, mtime: n.mtime, mode: if n.is_dir { 0o40755 } else { 0o100644 } })
        .collect();
    Ok((entries, web_only))
}

fn in_section(path: &str) -> io::Result<()> {
    if parent(path) == "/" || path == "/" {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the sections of Proton Drive can't be changed: open My files first"));
    }
    Ok(())
}

/// Makes the folder and any missing ones above it.
pub fn make_dir(path: &str) -> io::Result<()> {
    in_section(path)?;
    if let Some(n) = stat(path)? {
        return if n.is_dir { Ok(()) } else { Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", base(path)))) };
    }
    let up = parent(path);
    if parent(&up) != "/" && up != "/" {
        make_dir(&up)?;
    }
    let r = run(&["filesystem", "create-folder", "-j", "--", &cli_path(&up), &cli_name(base(path))]).map(|_| ());
    forget(&up);
    r
}

/// A new empty file, uploaded from Qommander's cache folder.
pub fn create_file(path: &str) -> io::Result<()> {
    in_section(path)?;
    if stat(path)?.is_some() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", base(path))));
    }
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qommander-proton-new-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let local = dir.join(base(path).replace(SLASH, "_"));
    std::fs::write(&local, b"")?;
    let up = parent(path);
    let r = run(&["filesystem", "upload", "-j", "-t", "-f", "skip", "--", &local.to_string_lossy(), &cli_path(&up)]).map(|_| ());
    let _ = std::fs::remove_dir_all(&dir);
    forget(&up);
    r
}

/// Renames, or moves to another folder (and renames there if the name changes too).
pub fn rename(from: &str, to: &str) -> io::Result<()> {
    in_section(from)?;
    in_section(to)?;
    if stat(to)?.is_some() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", base(to))));
    }
    let (fp, tp) = (parent(from), parent(to));
    let r = (|| {
        let mut at = from.to_string();
        if fp != tp {
            run(&["filesystem", "move", "-j", "--", &cli_path(from), &cli_path(&tp)])?;
            at = join(&tp, base(from));
        }
        if base(from) != base(to) {
            run(&["filesystem", "rename", "-j", "--", &cli_path(&at), &cli_name(base(to))])?;
        }
        Ok(())
    })();
    forget(&fp);
    forget(&tp);
    forget(from);
    r
}

/// Moves to Drive's trash, where it can be restored on the Proton Drive website.
pub fn trash(paths: &[String]) -> io::Result<()> {
    for p in paths {
        in_section(p)?;
    }
    let mut args: Vec<String> = vec!["filesystem".into(), "trash".into(), "-j".into(), "--".into()];
    args.extend(paths.iter().map(|p| cli_path(p)));
    let child = command(&args)?.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let r = finish(child, &mut |_| true, Some(QUICK_TIMEOUT)).and_then(|out| failed_items(&out));
    for p in paths {
        forget(&parent(p));
        forget(p);
    }
    r
}

/// The `[{"uid", "ok"}…]` answer of trash, move and copy: an error when any item failed.
pub fn failed_items(out: &str) -> io::Result<()> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(out) else { return Ok(()) };
    let bad: Vec<String> = items
        .iter()
        .filter(|i| i.get("ok").and_then(Value::as_bool) == Some(false))
        .map(|i| i.get("error").map(|e| e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())).unwrap_or_else(|| "failed".into()))
        .collect();
    if bad.is_empty() { Ok(()) } else { Err(io::Error::other(bad.join("; "))) }
}

/// Bytes and items (files and folders together) below a folder.
pub fn size(path: &str) -> io::Result<(u64, u64)> {
    let v: Value = serde_json::from_str(&run(&["filesystem", "size", "-j", "--", &cli_path(path)])?).map_err(io::Error::other)?;
    Ok((v.get("size").and_then(Value::as_u64).unwrap_or(0), v.get("numberOfDescendants").and_then(Value::as_u64).unwrap_or(0)))
}

// ── commands ──────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub struct Status {
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

/// Whether the program is there (`cli`: the one chosen in Preferences, empty for any), and,
/// with `version`, which version (that takes a second, so only Preferences asks).
pub fn proton_status(cli: Option<String>, version: bool) -> Status {
    *CHOSEN.lock().unwrap() = cli.filter(|c| !c.trim().is_empty()).map(|c| crate::fsops::expand(c.trim()));
    let Some(path) = self::cli() else { return Status { installed: false, path: None, version: None } };
    let version = version.then(|| run(&["--version"]).ok().and_then(|v| v.lines().next().map(|l| l.trim().to_string()))).flatten();
    Status { installed: true, path: Some(path.to_string_lossy().into_owned()), version }
}

/// Signs in: the program opens the browser and waits until that is done (10 minutes at most).
pub fn proton_sign_in() -> Result<(), String> {
    let child = command(&["auth", "login"]).map_err(|e| e.to_string())?.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    finish(child, &mut |_| true, Some(Duration::from_secs(600))).map(|_| ()).map_err(|e| e.to_string())?;
    cache(|c| c.clear());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(parse("proton:/"), Some("/".into()));
        assert_eq!(parse("proton:/my-files/a/./b/../c"), Some("/my-files/a/c".into()));
        assert_eq!(parse("proton:my-files"), None);
        assert_eq!(parse("/home"), None);
        assert_eq!(parent("/my-files/a"), "/my-files");
        assert_eq!(parent("/my-files"), "/");
        assert_eq!(join("/", "my-files"), "/my-files");
        assert_eq!(base("/my-files/a b.txt"), "a b.txt");
        assert_eq!(cli_path(&format!("/my-files/foo{SLASH}bar")), "/my-files/foo\\/bar");
    }

    #[test]
    fn sizes_and_odd_names() {
        let n = parse_listing_addr(
            r#"[{"uid":"v~1","name":{"ok":true,"value":"a\\b"},"type":"file","totalStorageSize":140,"activeRevision":{"state":"active"}},
                {"uid":"v~2","name":{"ok":true,"value":"x/y"},"type":"file","totalStorageSize":140,"activeRevision":{"claimedSize":40}}]"#,
        )
        .unwrap();
        assert_eq!((n[0].0.size, n[0].0.size_exact), (140, false), "only what Drive stores, encryption included");
        assert_eq!(n[0].1.as_deref(), Some("v~1"), "a backslash can't be given as text");
        assert_eq!((n[1].0.name.as_str(), n[1].0.size, n[1].0.size_exact), ("x\u{2215}y", 40, true));
        assert_eq!(n[1].1, None, "a slash is escaped");
    }

    #[test]
    fn iso_times() {
        assert_eq!(iso_secs("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(iso_secs("2024-05-06T05:08:09.000Z"), Some(1714972089));
        assert_eq!(iso_secs("2000-02-29T12:00:00Z"), Some(951825600));
        assert_eq!(iso_secs("nonsense"), None);
    }

    #[test]
    fn reads_listings() {
        // Shaped like version 0.9.0's output, without real names, uids or addresses.
        let json = r#"[
            {"uid":"u1","parentUid":"p","name":{"ok":true,"value":"Inbox"},"type":"folder","modificationTime":"2025-12-28T11:41:27.000Z","folder":{}},
            {"uid":"u2","name":{"ok":true,"value":"model.inp"},"type":"file","mediaType":"application/octet-stream",
             "modificationTime":"2026-11-01T15:43:57.000Z","totalStorageSize":277557254,
             "activeRevision":{"state":"active","storageSize":277557254,"claimedSize":277517024,
               "claimedModificationTime":"2026-03-02T15:07:33.000Z","claimedDigests":{"sha1":"0B8372B8D8CE7CAB127EF70581C3A7551F1BD5A0","sha1Verified":false}}},
            {"uid":"u3","name":{"ok":true,"value":"Notes"},"type":"file","mediaType":"application/vnd.proton.doc","modificationTime":"2026-04-03T20:14:34.000Z","totalStorageSize":1024,
             "activeRevision":{"storageSize":0,"claimedDigests":{"sha1Verified":false}}},
            {"uid":"u4~secret","name":{"ok":false,"error":"x"},"type":"file","modificationTime":"2026-04-03T20:14:34.000Z"},
            {"uid":"u5","name":{"ok":true,"value":"a/b"},"type":"file","modificationTime":"2026-04-03T20:14:34.000Z"},
            {"uid":"u6","name":{"ok":true,"value":"album"},"type":"album"}
        ]"#;
        let n = parse_listing(json).unwrap();
        assert_eq!(n.len(), 5, "albums are left out");
        assert_eq!(n[0], Node { name: "Inbox".into(), is_dir: true, size: 0, mtime: iso_secs("2025-12-28T11:41:27Z").unwrap(), sha1: None, size_exact: true, web_only: false });
        assert_eq!(n[1].size, 277517024, "the file's own size, not what it takes on Drive");
        assert_eq!(n[1].mtime, iso_secs("2026-03-02T15:07:33Z").unwrap(), "the original modification time");
        assert_eq!(n[1].sha1.as_deref(), Some("0b8372b8d8ce7cab127ef70581c3a7551f1bd5a0"));
        assert!(n[2].web_only && !n[1].web_only);
        assert_eq!(n[2].size, 1024);
        assert_eq!(n[3].name, "u4~secret", "a name that can't be decrypted shows as its uid");
        assert_eq!(n[4].name, format!("a{SLASH}b"));
        let odd = parse_listing(r#"[{"uid":"u-dots","name":{"ok":true,"value":".."},"type":"folder"},{"uid":"u-dot","name":{"ok":true,"value":"."},"type":"file"},{"uid":"u-empty","name":{"ok":true,"value":""},"type":"file"}]"#).unwrap();
        assert_eq!(odd.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["u-dots", "u-dot", "u-empty"], "never .. or . as a name");
        let root = parse_listing(r#"[{"path":"/my-files"},{"path":"/devices"},{"path":"/trash"},{"path":"/photos"}]"#).unwrap();
        assert_eq!(root.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["my-files", "devices"]);
        assert!(parse_listing("Usage: …").is_err());
    }

    #[test]
    fn errors() {
        assert_eq!(error_from("Node not found: nope\n", "").kind(), io::ErrorKind::NotFound);
        // Words of a sign-in in a file's name are only its name.
        for line in ["Node not found: session.mp4", "Error: /my-files/session.mp4 not found", "Error: /my-files/a login page not found"] {
            assert_eq!(error_from(line, "").kind(), io::ErrorKind::NotFound, "{line}");
        }
        assert_eq!(error_from("Session not found, please log in", "").kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error_from("A file or folder with that name already exists", "").kind(), io::ErrorKind::AlreadyExists);
        let e = error_from("\u{1b}[31mPlease log in first: run auth login\u{1b}[0m\n", "");
        assert!(e.to_string().starts_with(SIGNED_OUT), "{e}");
        assert!(!e.to_string().contains('\u{1b}'));
        let keyring = error_from("Failed to load session from secrets (ensure you have secrets available): Error calling StartServiceByName for org.freedesktop.secrets: Timeout was reached", "");
        assert!(keyring.to_string().contains("keyring") && !keyring.to_string().starts_with(SIGNED_OUT), "{keyring}");
        assert_eq!(error_from("", "").to_string(), "proton-drive failed without saying why");
        assert!(failed_items(r#"[{"uid":"a","ok":true}]"#).is_ok());
        assert_eq!(failed_items(r#"[{"uid":"a","ok":true},{"uid":"b","ok":false,"error":"locked"}]"#).unwrap_err().to_string(), "locked");
    }
}
