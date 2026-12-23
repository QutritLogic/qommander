// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Desktop integration: places (home, bookmarks, mounts) and launching programs.

use crate::fsops::{err, expand};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub name: String,
    /// Empty for a volume that isn't mounted yet.
    pub path: String,
    /// home, folder, trash, drive, bookmark, or volume (not mounted; `encrypted` if locked).
    pub kind: &'static str,
    /// The block device of a drive or volume, for mounting and ejecting.
    pub device: Option<String>,
    /// A USB stick or card: ejecting also powers it off.
    pub removable: bool,
    pub encrypted: bool,
    /// For drives: "USB · 115 GB · NTFS", so they can be told apart.
    pub detail: String,
}

/// Decodes the `%20` escapes used in GTK bookmark URIs.
pub(crate) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        // Two hex digits exactly: from_str_radix alone would take "+5" as well.
        let hex = b.get(i + 1..i + 3).filter(|h| h.iter().all(u8::is_ascii_hexdigit)).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Decodes the octal `\040` escapes used in /proc/mounts.
fn unescape_mount(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        match rest.get(i + 1..i + 4).and_then(|o| u8::from_str_radix(o, 8).ok()) {
            Some(c) => {
                out.push(c as char);
                rest = &rest[i + 4..];
            }
            None => {
                out.push('\\');
                rest = &rest[i + 1..];
            }
        }
    }
    out + rest
}

pub fn list_places() -> Vec<Place> {
    let mut places = Vec::new();
    let mut add = |name: String, path: PathBuf, kind: &'static str| {
        let path = path.to_string_lossy().into_owned();
        if Path::new(&path).is_dir() && !places.iter().any(|p: &Place| p.path == path) {
            places.push(Place { name, path, kind, device: None, removable: false, encrypted: false, detail: String::new() });
        }
    };
    let home = dirs::home_dir().unwrap_or_else(|| "/".into());
    add("Home".into(), home.clone(), "home");
    for (name, dir) in [
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Pictures", dirs::picture_dir()),
    ] {
        if let Some(d) = dir {
            add(name.into(), d, "folder");
        }
    }
    add("Trash".into(), home.join(".local/share/Trash/files"), "trash");
    add("File System".into(), "/".into(), "drive");

    // Shared with Nemo: ~/.config/gtk-3.0/bookmarks lines look like "file:///path Label".
    if let Ok(text) = std::fs::read_to_string(home.join(".config/gtk-3.0/bookmarks")) {
        for line in text.lines() {
            let (uri, label) = line.split_once(' ').unwrap_or((line, ""));
            if let Some(p) = uri.strip_prefix("file://") {
                let path = PathBuf::from(percent_decode(p));
                let name = if label.is_empty() {
                    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                } else {
                    label.to_string()
                };
                add(name, path, "bookmark");
            }
        }
    }

    let blocks = block_devices();
    if let Ok(mounts) = std::fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let mut f = line.split_whitespace();
            let (Some(dev), Some(mp)) = (f.next(), f.next()) else { continue };
            let mp = unescape_mount(mp);
            let removable = ["/media/", "/mnt/", "/run/media/"].iter().any(|p| mp.starts_with(p));
            let disk = dev.starts_with("/dev/") && !mp.starts_with("/boot") && !mp.starts_with("/snap") && mp != "/";
            if (removable || disk) && Path::new(&mp).is_dir() && !places.iter().any(|p| p.path == mp) {
                let folder = Path::new(&mp).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(mp.clone());
                let block = blocks.iter().find(|b| b.path == dev);
                let (name, detail) = block.map(|b| describe(&blocks, b)).unwrap_or((folder, String::new()));
                // Only drives mounted by the user (under /media etc.) can be unmounted from here.
                let device = removable.then(|| dev.to_string());
                let removable = removable && is_removable(&blocks, dev);
                places.push(Place { name, path: mp, kind: "drive", device, removable, encrypted: false, detail });
            }
        }
    }

    // Volumes that could be mounted, like Nemo's sidebar: skips system partitions and
    // encrypted ones that are already unlocked (their unlocked device is listed instead).
    for b in &blocks {
        let Some(fstype) = b.fstype.as_deref() else { continue };
        let encrypted = fstype == "crypto_LUKS";
        let system = b.parttype.as_deref().is_some_and(|t| SYSTEM_PARTS.contains(&t.to_lowercase().as_str()));
        let kernel_name = b.path.rsplit('/').next().unwrap_or_default();
        let has_children = blocks.iter().any(|c| c.pkname.as_deref() == Some(kernel_name));
        // A disk with partitions can still carry an old whole-disk signature, e.g. a USB stick
        // that once held an installer ISO; only its partitions are real.
        let stale = b.kind == "disk" && has_children;
        let unlocked = encrypted && has_children;
        if b.mountpoint.is_some() || system || stale || unlocked || NOT_MOUNTABLE.contains(&fstype) || !["part", "disk", "crypt", "loop"].contains(&b.kind.as_str()) {
            continue;
        }
        let (name, detail) = describe(&blocks, b);
        let removable = is_removable(&blocks, &b.path);
        places.push(Place { name, path: String::new(), kind: "volume", device: Some(b.path.clone()), removable, encrypted, detail });
    }
    places
}

/// EFI system, BIOS boot, Microsoft reserved and Windows recovery partitions (GPT type GUIDs).
const SYSTEM_PARTS: &[&str] = &[
    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
    "21686148-6449-6e6f-744e-656564454649",
    "e3c9e316-0b5c-4db8-817d-f92df00215ae",
    "de94bba4-06d1-4d40-a16a-bfd50179d6ac",
];
const NOT_MOUNTABLE: &[&str] = &["swap", "LVM2_member", "linux_raid_member", "zfs_member", "bcache"];

#[derive(Deserialize)]
struct Block {
    path: String,
    label: Option<String>,
    size: Option<u64>,
    mountpoint: Option<String>,
    #[serde(default)]
    hotplug: bool,
    #[serde(default)]
    rm: bool,
    #[serde(rename = "type")]
    kind: String,
    fstype: Option<String>,
    /// The parent's kernel name (e.g. "sdb" for /dev/sdb1).
    pkname: Option<String>,
    parttype: Option<String>,
    /// The bus of a disk: usb, sata, nvme…
    tran: Option<String>,
    vendor: Option<String>,
    model: Option<String>,
}

fn block_devices() -> Vec<Block> {
    #[derive(Deserialize)]
    struct Lsblk {
        blockdevices: Vec<Block>,
    }
    let out = Command::new("lsblk").args(["-J", "-b", "-l", "-o", "PATH,LABEL,SIZE,MOUNTPOINT,HOTPLUG,RM,TYPE,FSTYPE,PKNAME,PARTTYPE,TRAN,VENDOR,MODEL"]).output();
    out.ok().and_then(|o| serde_json::from_slice::<Lsblk>(&o.stdout).ok()).map(|l| l.blockdevices).unwrap_or_default()
}

/// A drive's name and details: its label, or else the disk's model ("Corsair Voyager Mini
/// 3.0"), and "USB · 115 GB · NTFS".
fn describe(blocks: &[Block], b: &Block) -> (String, String) {
    let mut chain = vec![b];
    while let Some(p) = parent(blocks, chain[chain.len() - 1]) {
        chain.push(p);
    }
    let disk = chain.iter().find(|c| c.kind == "disk" || c.kind == "loop").copied();
    let vendor = disk.and_then(|d| d.vendor.as_deref()).map(|v| v.trim().trim_end_matches('-')).filter(|v| !["", "ATA", "Generic", "USB"].contains(v));
    let model = disk.and_then(|d| d.model.as_deref()).map(str::trim).filter(|m| !m.is_empty()).map(|m| match vendor {
        Some(v) if !m.to_lowercase().starts_with(&v.to_lowercase()) => format!("{v} {m}"),
        _ => m.to_string(),
    });
    let size = match b.size.unwrap_or(0) as f64 {
        n if n >= 1e12 => format!("{:.1} TB", n / 1e12),
        n if n >= 1e9 => format!("{:.0} GB", n / 1e9),
        n => format!("{:.0} MB", n / 1e6),
    };
    let fs = match b.fstype.as_deref().unwrap_or_default() {
        "crypto_LUKS" => "encrypted".to_string(),
        "vfat" => "FAT".to_string(),
        "exfat" => "exFAT".to_string(),
        "ntfs" | "ntfs3" => "NTFS".to_string(),
        "iso9660" => "CD/DVD image".to_string(),
        other => other.to_string(),
    };
    let bus = match disk.and_then(|d| d.tran.as_deref()) {
        _ if disk.is_some_and(|d| d.kind == "loop") => "disk image",
        Some("usb") => "USB",
        _ if is_removable(blocks, &b.path) => "removable",
        _ => "internal",
    };
    let name = b
        .label
        .clone()
        .filter(|l| !l.is_empty())
        .or_else(|| chain.iter().find_map(|c| c.label.clone().filter(|l| !l.is_empty() && c.kind != "disk")))
        .or(model)
        .unwrap_or_else(|| format!("{size} {bus} drive"));
    let detail = [bus.to_string(), size, fs].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    (name, detail)
}

fn parent<'a>(blocks: &'a [Block], b: &Block) -> Option<&'a Block> {
    let pk = b.pkname.as_deref()?;
    blocks.iter().find(|p| p.path.rsplit('/').next() == Some(pk))
}

/// Whether the device, or a disk it sits on, is a USB stick or card.
fn is_removable(blocks: &[Block], device: &str) -> bool {
    let mut cur = blocks.iter().find(|b| b.path == device);
    while let Some(b) = cur {
        // Many USB disks say neither.
        if b.rm || b.hotplug || b.tran.as_deref() == Some("usb") {
            return true;
        }
        cur = parent(blocks, b);
    }
    false
}

/// Mounts a volume and returns where (e.g. /media/qubit/USB).
pub fn mount_volume(device: String) -> Result<String, String> {
    crate::udisks::mount(&device)
}

/// Unlocks an encrypted volume with its passphrase and returns the unlocked device.
pub fn unlock_volume(device: String, passphrase: String) -> Result<String, String> {
    crate::udisks::unlock(&device, &passphrase)
}

/// Unmounts a drive, locks it again if it was encrypted, and powers off a USB stick.
pub fn eject_volume(device: String) -> Result<(), String> {
    crate::udisks::unmount(&device)?;
    let blocks = block_devices();
    let mut cur = blocks.iter().find(|b| b.path == device);
    let removable = is_removable(&blocks, &device);
    while let Some(b) = cur {
        if b.kind == "crypt"
            && let Some(p) = parent(&blocks, b)
        {
            crate::udisks::lock(&p.path)?;
        }
        if b.kind == "disk" && removable {
            // Best effort: some card readers can't be powered off, and the drive is unmounted anyway.
            let _ = crate::udisks::power_off(&b.path);
        }
        cur = parent(&blocks, b);
    }
    Ok(())
}

#[derive(Serialize, Clone)]
pub struct StartPath {
    pub dir: String,
    pub focus: Option<String>,
}

/// The folder (or file) given on the command line, e.g. from Nemo's "Open with".
pub fn startup_path() -> Option<StartPath> {
    resolve_start(std::env::args().skip(1), &std::env::current_dir().unwrap_or_else(|_| "/".into()))
}

/// The first non-option argument as a folder to open. Accepts plain paths, relative to `cwd`,
/// and the `file://` URIs that desktop launchers pass. A file opens its folder with the cursor on it.
pub fn resolve_start(args: impl IntoIterator<Item = String>, cwd: &Path) -> Option<StartPath> {
    let arg = args.into_iter().find(|a| !a.starts_with('-'))?;
    let raw = arg.strip_prefix("file://").map(percent_decode).unwrap_or(arg);
    let path = if raw.starts_with('/') || raw.starts_with('~') { expand(&raw) } else { expand(&cwd.join(raw).to_string_lossy()) };
    if path.is_dir() {
        return Some(StartPath { dir: path.to_string_lossy().into_owned(), focus: None });
    }
    let focus = path.file_name().map(|n| n.to_string_lossy().into_owned());
    path.parent().filter(|p| p.is_dir()).map(|p| StartPath { dir: p.to_string_lossy().into_owned(), focus })
}

/// Spawns a program without blocking, reaping it in the background.
fn spawn(mut cmd: Command) -> std::io::Result<()> {
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn spawn_first(candidates: &[&str], arg: Option<&Path>, cwd: &Path) -> Result<(), String> {
    for prog in candidates {
        let mut cmd = Command::new(prog);
        cmd.current_dir(cwd);
        if let Some(a) = arg {
            cmd.arg(a);
        }
        match spawn(cmd) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(e)),
        }
    }
    Err(format!("none of {candidates:?} could be started"))
}

fn parent_or_root(p: &Path) -> &Path {
    p.parent().unwrap_or(Path::new("/"))
}

/// A file inside an archive, extracted to the cache so a program can open it. Changes made
/// there don't go back into the archive.
pub(crate) fn extracted(p: &Path) -> Result<Option<PathBuf>, String> {
    use std::hash::{Hash, Hasher};
    let Some((arch, inner)) = crate::archive::split(p).filter(|_| !p.exists()) else { return Ok(None) };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&arch, &inner, std::fs::metadata(&arch).and_then(|m| m.modified()).ok()).hash(&mut h);
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("qommander/archives").join(format!("{:016x}", h.finish()));
    let base = inner.rsplit_once('/').map(|(b, _)| b).unwrap_or("");
    let name = inner.rsplit('/').next().unwrap_or(&inner);
    let out = dir.join(name);
    if !out.exists() {
        extract_whole(&arch, &inner, base, &out).map_err(err)?;
    }
    Ok(Some(out))
}

/// Unpacks `inner` to `out`, which appears only once all of it is there: a failed unpack must
/// not leave a partial file that the next open takes for the whole one.
fn extract_whole(arch: &Path, inner: &str, base: &str, out: &Path) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (out.parent(), out.file_name()) else { return Err(std::io::ErrorKind::InvalidInput.into()) };
    let scratch = dir.join(format!(".unpacking-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch)?;
    let done = crate::archive::extract(arch, &[inner.to_string()], base, &scratch, &mut |_, _| true)
        .and_then(|()| std::fs::rename(scratch.join(name), out));
    let _ = std::fs::remove_dir_all(&scratch);
    done
}

pub fn open_path(path: String) -> Result<(), String> {
    let p = extracted(&expand(&path))?.unwrap_or_else(|| expand(&path));
    open_local(&p)
}

/// Opens a file here in its default program.
pub fn open_local(p: &Path) -> Result<(), String> {
    spawn_first(&["xdg-open"], Some(p), parent_or_root(p))
}

pub fn edit_path(path: String) -> Result<(), String> {
    let p = expand(&path);
    if !p.exists() && crate::archive::split(&p).is_some() {
        return Err("Files inside an archive can't be edited. Copy the file out first (F5).".into());
    }
    edit_local(&p)
}

/// Opens a file here in the editor: $QOMMANDER_EDITOR, else a desktop text editor, else
/// $VISUAL or $EDITOR (in a terminal when it is one that runs there, like nvim), else xdg-open.
pub fn edit_local(p: &Path) -> Result<(), String> {
    let cwd = parent_or_root(p);
    // The variable may hold options too ("code --wait"), so it runs through sh.
    if let Some(custom) = std::env::var("QOMMANDER_EDITOR").ok().filter(|c| !c.trim().is_empty()) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!("{custom} \"$1\"")).arg("sh").arg(p).current_dir(cwd);
        return spawn(cmd).map_err(err);
    }
    match spawn_first(&["xed", "gnome-text-editor", "gedit", "kate", "mousepad", "pluma"], Some(p), cwd) {
        Ok(()) => return Ok(()),
        Err(e) if !e.starts_with("none of") => return Err(e),
        Err(_) => {}
    }
    let env_editor = ["VISUAL", "EDITOR"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()));
    if let Some(ed) = env_editor {
        let mut argv: Vec<String> = ed.split_whitespace().map(String::from).collect();
        argv.push(p.to_string_lossy().into_owned());
        if runs_in_terminal(&argv[0]) {
            return in_terminal(&argv, cwd, terminal_pref());
        }
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).current_dir(cwd);
        return spawn(cmd).map_err(err);
    }
    spawn_first(&["xdg-open"], Some(p), cwd)
}

/// Editors that need a terminal to run in.
fn runs_in_terminal(program: &str) -> bool {
    matches!(program.rsplit('/').next().unwrap_or(program), "nvim" | "vim" | "vi" | "nano" | "micro" | "hx" | "helix" | "kak" | "ne" | "emacsclient" | "mg" | "joe")
}

/// Folders ranked by zoxide (`zoxide query -l -s`: "score path" lines), if it is installed,
/// so Popular folders starts out knowing where the shell goes. Missing folders are skipped.
pub fn zoxide_dirs() -> Vec<(String, f64)> {
    let Ok(out) = Command::new("zoxide").args(["query", "--list", "--score"]).output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (score, path) = line.trim().split_once(' ')?;
            Some((path.to_string(), score.parse().ok()?))
        })
        .filter(|(path, _)| Path::new(path).is_dir())
        .collect()
}

/// The paths that are folders, for dropping remembered folders that are gone (e.g. an unplugged drive).
pub fn existing_dirs(paths: Vec<String>) -> Vec<String> {
    paths.into_iter().filter(|p| Path::new(p).is_dir()).collect()
}

/// The terminal set in Preferences → Programs (empty: the desktop's), kept here for the
/// editor, which runs in a terminal when it is one like nvim.
static TERMINAL_PREF: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

pub fn set_terminal_pref(command: &str) {
    *TERMINAL_PREF.write().unwrap() = command.trim().to_string();
}

fn terminal_pref() -> Option<String> {
    Some(TERMINAL_PREF.read().unwrap().clone()).filter(|c| !c.is_empty())
}

/// Terminals to try, in order: the desktop's (Cinnamon's or GNOME's setting), $TERMINAL (as
/// Omarchy and other tiling setups set it), xdg-terminal-exec, then common ones by name.
fn terminal_candidates() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    out.extend(default_terminal());
    out.extend(std::env::var("TERMINAL").ok().filter(|t| !t.trim().is_empty()));
    for t in [
        "xdg-terminal-exec",
        "x-terminal-emulator",
        "gnome-terminal",
        "ptyxis",
        "konsole",
        "xfce4-terminal",
        "alacritty",
        "ghostty",
        "kitty",
        "foot",
        "wezterm",
        "xterm",
    ] {
        out.push(t.to_string());
    }
    out
}

/// The desktop's default terminal (System Settings → Preferred Applications), e.g. "kitty".
/// Cinnamon keeps its own key; GNOME's is the fallback for other desktops.
pub fn default_terminal() -> Option<String> {
    gsettings_terminal("exec").filter(|exec| !exec.is_empty())
}

/// Opens a terminal in `dir`: the command set in Preferences (run through `sh`, so it may
/// have arguments), else the desktop's default terminal, else the first common one found.
pub fn open_terminal(dir: String, command: Option<String>) -> Result<(), String> {
    let cwd = expand(&dir);
    if let Some(command) = command.filter(|c| !c.trim().is_empty()) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command).current_dir(&cwd);
        return spawn(cmd).map_err(err);
    }
    // A terminal's command may hold options of its own ("kitty --single-instance").
    for t in terminal_candidates() {
        let mut words = t.split_whitespace();
        let mut cmd = Command::new(words.next().unwrap_or_default());
        cmd.args(words).current_dir(&cwd);
        match spawn(cmd) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
    }
    Err("no terminal could be started; choose one in Preferences → Programs".into())
}

/// What makes a terminal run the program given after it (with its arguments), by the
/// terminal's name; "-e" (what x-terminal-emulator promises) for the rest. Can be empty
/// (xdg-terminal-exec takes the command as it is) or two words (wezterm).
fn exec_option(program: &str) -> &'static str {
    match program.rsplit('/').next().unwrap_or(program) {
        "gnome-terminal" | "kgx" | "ptyxis" | "kitty" | "foot" => "--",
        "xfce4-terminal" | "mate-terminal" | "terminator" | "tilix" => "-x",
        "wezterm" => "start --",
        "xdg-terminal-exec" => "",
        _ => "-e",
    }
}

/// Runs `script` through `sh` in a terminal in `dir`, which stays open until Enter so the output
/// can be read. `command` is the terminal set in Preferences (run through `sh`, so it may have
/// options); without it the desktop's terminal and its own exec option from System Settings.
pub fn run_in_terminal(script: String, dir: String, command: Option<String>) -> Result<(), String> {
    let cwd = expand(&dir);
    let wrapped = format!(
        "{script}\nstatus=$?\nprintf '\\n[Finished with exit status %s. Press Enter to close.] ' \"$status\"\nread _ignored"
    );
    let shell = ["sh", "-c", wrapped.as_str()].map(String::from);
    in_terminal(&shell, &cwd, command.filter(|c| !c.trim().is_empty()))
}

/// Runs `argv` in a terminal in `cwd`: `custom` (from Preferences, run through `sh`, so it may
/// have options), else the first of `terminal_candidates` that starts.
fn in_terminal(argv: &[String], cwd: &Path, custom: Option<String>) -> Result<(), String> {
    if let Some(custom) = custom {
        let program = custom.split_whitespace().next().unwrap_or_default();
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!("{custom} {} \"$@\"", exec_option(program))).arg("sh").args(argv).current_dir(cwd);
        return spawn(cmd).map_err(err);
    }
    let desktop = default_terminal();
    for program in terminal_candidates() {
        // The desktop's own setting says how its terminal runs a command.
        let arg = match &desktop {
            Some(d) if *d == program => gsettings_terminal("exec-arg"),
            _ => None,
        }
        .unwrap_or_else(|| exec_option(program.split_whitespace().next().unwrap_or_default()).to_string());
        let mut words = program.split_whitespace();
        let mut cmd = Command::new(words.next().unwrap_or_default());
        cmd.args(words).args(arg.split_whitespace()).args(argv).current_dir(cwd);
        match spawn(cmd) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(e)),
        }
    }
    Err("no terminal could be started; choose one in Preferences → Programs".into())
}

/// A key of the desktop's preferred terminal (Cinnamon's, else GNOME's), e.g. exec or exec-arg.
fn gsettings_terminal(key: &str) -> Option<String> {
    ["org.cinnamon.desktop.default-applications.terminal", "org.gnome.desktop.default-applications.terminal"]
        .iter()
        .find_map(|schema| {
            let out = Command::new("gsettings").args(["get", schema, key]).output().ok().filter(|o| o.status.success())?;
            Some(String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').trim().to_string())
        })
}

/// How to install a package here, from /etc/os-release: `deb` is the Debian/Ubuntu/Mint name,
/// `arch` the Arch one (also Omarchy, Manjaro, EndeavourOS); others get the bare name.
pub fn install_hint(deb: &str, arch: &str) -> String {
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    install_hint_for(&os, deb, arch)
}

fn install_hint_for(os_release: &str, deb: &str, arch: &str) -> String {
    let ids: Vec<String> = os_release
        .lines()
        .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
        .flat_map(|v| v.trim_matches('"').split_whitespace().map(str::to_lowercase).collect::<Vec<_>>())
        .collect();
    let is = |id: &str| ids.iter().any(|i| i == id);
    if is("arch") {
        format!("sudo pacman -S {arch}")
    } else if is("debian") || is("ubuntu") {
        format!("sudo apt install {deb}")
    } else if is("fedora") {
        format!("sudo dnf install {deb}")
    } else {
        format!("the {deb} package")
    }
}

/// Runs a line from the command line through `sh -c` in the panel's directory.
pub fn run_command(command: String, cwd: String) -> Result<(), String> {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command).current_dir(expand(&cwd));
    spawn(cmd).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_hints_follow_the_distribution() {
        let mint = "NAME=\"Linux Mint\"\nID=linuxmint\nID_LIKE=\"ubuntu debian\"\n";
        let omarchy = "NAME=\"Arch Linux\"\nID=arch\n";
        let endeavour = "ID=endeavouros\nID_LIKE=arch\n";
        assert_eq!(install_hint_for(mint, "pulseaudio-utils", "libpulse"), "sudo apt install pulseaudio-utils");
        assert_eq!(install_hint_for(omarchy, "pulseaudio-utils", "libpulse"), "sudo pacman -S libpulse");
        assert_eq!(install_hint_for(endeavour, "7zip", "7zip"), "sudo pacman -S 7zip");
        assert_eq!(install_hint_for("ID=nixos\n", "7zip", "7zip"), "the 7zip package");
    }

    #[test]
    fn terminals_run_commands_their_own_way() {
        assert_eq!(exec_option("ghostty"), "-e");
        assert_eq!(exec_option("/usr/bin/alacritty"), "-e");
        assert_eq!(exec_option("wezterm"), "start --");
        assert_eq!(exec_option("xdg-terminal-exec"), "");
        assert!(runs_in_terminal("/usr/bin/nvim") && !runs_in_terminal("code"));
    }

    #[test]
    fn percent_decoding_takes_two_hex_digits_only() {
        assert_eq!(percent_decode("/a%20b/%C3%A5"), "/a b/å");
        assert_eq!(percent_decode("%+5 %2 %zz 100%"), "%+5 %2 %zz 100%");
    }
}

#[cfg(test)]
mod unpack_tests {
    #[test]
    fn a_failed_unpack_leaves_nothing_to_open() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("qommander-unpack-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut rng = crate::testtree::Rng(5);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&rng.bytes(2 << 20)).unwrap();
        let whole = gz.finish().unwrap();
        let arch = dir.join("big.bin.gz");
        std::fs::write(&arch, &whole[..whole.len() / 2]).unwrap();
        let out = dir.join("cache/big.bin");
        assert!(super::extract_whole(&arch, "big.bin", "", &out).is_err());
        assert_eq!(std::fs::read_dir(dir.join("cache")).unwrap().count(), 0);
        std::fs::write(&arch, &whole).unwrap();
        super::extract_whole(&arch, "big.bin", "", &out).unwrap();
        assert_eq!(std::fs::metadata(&out).unwrap().len(), 2 << 20);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
