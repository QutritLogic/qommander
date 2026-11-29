// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Desktop integration: places (home, bookmarks, mounts) and launching programs.

use crate::fsops::{err, expand};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    name: String,
    /// Empty for a volume that isn't mounted yet.
    path: String,
    /// home, folder, trash, drive, bookmark, or volume (not mounted; `encrypted` if locked).
    kind: &'static str,
    /// The block device of a drive or volume, for mounting and ejecting.
    device: Option<String>,
    /// A USB stick or card: ejecting also powers it off.
    removable: bool,
    encrypted: bool,
    /// For drives: "USB · 115 GB · NTFS", so they can be told apart.
    detail: String,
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

#[tauri::command]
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
        if b.rm || b.hotplug {
            return true;
        }
        cur = parent(blocks, b);
    }
    false
}

/// Runs udisksctl and returns its output, or its error message. udisks needs no sudo; when it
/// wants authorisation (e.g. for internal drives), the desktop's password prompt appears.
fn udisksctl(args: &[&str], input: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("udisksctl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("udisksctl: {e}"))?;
    if let Some(text) = input {
        child.stdin.take().ok_or("no stdin")?.write_all(text.as_bytes()).map_err(err)?;
    }
    drop(child.stdin.take());
    let out = child.wait_with_output().map_err(err)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let msg = String::from_utf8_lossy(&out.stderr);
        // "Error mounting /dev/sdb1: GDBus.Error:org.freedesktop.UDisks2.Error.Failed: <reason>"
        Err(msg.trim().rsplit(": ").next().unwrap_or(&msg).trim().to_string())
    }
}

/// Mounts a volume and returns where: "Mounted /dev/sdb1 at /media/qubit/USB".
#[tauri::command(async)]
pub fn mount_volume(device: String) -> Result<String, String> {
    let out = udisksctl(&["mount", "-b", &device], None)?;
    out.split_once(" at ").map(|(_, p)| p.trim_end_matches('.').to_string()).ok_or(out)
}

/// Unlocks an encrypted volume with its passphrase (passed on stdin, never on the command
/// line) and returns the unlocked device: "Unlocked /dev/sdb1 as /dev/dm-3."
#[tauri::command(async)]
pub fn unlock_volume(device: String, passphrase: String) -> Result<String, String> {
    let out = udisksctl(&["unlock", "-b", &device, "--key-file", "/dev/stdin"], Some(&passphrase))?;
    out.split_once(" as ").map(|(_, d)| d.trim_end_matches('.').to_string()).ok_or(out)
}

/// Unmounts a drive, locks it again if it was encrypted, and powers off a USB stick.
#[tauri::command(async)]
pub fn eject_volume(device: String) -> Result<(), String> {
    udisksctl(&["unmount", "-b", &device], None)?;
    let blocks = block_devices();
    let mut cur = blocks.iter().find(|b| b.path == device);
    let removable = is_removable(&blocks, &device);
    while let Some(b) = cur {
        if b.kind == "crypt"
            && let Some(p) = parent(&blocks, b)
        {
            udisksctl(&["lock", "-b", &p.path], None)?;
        }
        if b.kind == "disk" && removable {
            // Best effort: some card readers can't be powered off, and the drive is unmounted anyway.
            let _ = udisksctl(&["power-off", "-b", &b.path], None);
        }
        cur = parent(&blocks, b);
    }
    Ok(())
}

#[derive(Serialize, Clone)]
pub struct StartPath {
    dir: String,
    focus: Option<String>,
}

/// The folder (or file) given on the command line, e.g. from Nemo's "Open with".
#[tauri::command]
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
    let out = dir.join(inner.rsplit('/').next().unwrap_or(&inner));
    if !out.exists() {
        std::fs::create_dir_all(&dir).map_err(err)?;
        crate::archive::extract(&arch, std::slice::from_ref(&inner), base, &dir, &mut |_, _| true).map_err(err)?;
    }
    Ok(Some(out))
}

#[tauri::command(async)]
pub fn open_path(path: String) -> Result<(), String> {
    let p = extracted(&expand(&path))?.unwrap_or_else(|| expand(&path));
    open_local(&p)
}

/// Opens a file here in its default program.
pub fn open_local(p: &Path) -> Result<(), String> {
    spawn_first(&["xdg-open"], Some(p), parent_or_root(p))
}

#[tauri::command]
pub fn edit_path(path: String) -> Result<(), String> {
    let p = expand(&path);
    if !p.exists() && crate::archive::split(&p).is_some() {
        return Err("Files inside an archive can't be edited. Copy the file out first (F5).".into());
    }
    edit_local(&p)
}

/// Opens a file here in the editor: $QOMMANDER_EDITOR, or the desktop's text editor.
pub fn edit_local(p: &Path) -> Result<(), String> {
    // The variable may hold options too ("code --wait"), so it runs through sh.
    if let Some(custom) = std::env::var("QOMMANDER_EDITOR").ok().filter(|c| !c.trim().is_empty()) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!("{custom} \"$1\"")).arg("sh").arg(p).current_dir(parent_or_root(p));
        return spawn(cmd).map_err(err);
    }
    spawn_first(&["xed", "gnome-text-editor", "gedit", "xdg-open"], Some(p), parent_or_root(p))
}

/// Folders ranked by zoxide (`zoxide query -l -s`: "score path" lines), if it is installed,
/// so Popular folders starts out knowing where the shell goes. Missing folders are skipped.
#[tauri::command(async)]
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
#[tauri::command(async)]
pub fn existing_dirs(paths: Vec<String>) -> Vec<String> {
    paths.into_iter().filter(|p| Path::new(p).is_dir()).collect()
}

/// The desktop's default terminal (System Settings → Preferred Applications), e.g. "kitty".
/// Cinnamon keeps its own key; GNOME's is the fallback for other desktops.
#[tauri::command]
pub fn default_terminal() -> Option<String> {
    gsettings_terminal("exec").filter(|exec| !exec.is_empty())
}

/// Opens a terminal in `dir`: the command set in Preferences (run through `sh`, so it may
/// have arguments), else the desktop's default terminal, else the first common one found.
#[tauri::command]
pub fn open_terminal(dir: String, command: Option<String>) -> Result<(), String> {
    let cwd = expand(&dir);
    if let Some(command) = command.filter(|c| !c.trim().is_empty()) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command).current_dir(&cwd);
        return spawn(cmd).map_err(err);
    }
    // The default terminal's exec may hold options of its own ("kitty --single-instance").
    if let Some(t) = default_terminal() {
        let mut words = t.split_whitespace();
        let mut cmd = Command::new(words.next().unwrap_or_default());
        cmd.args(words).current_dir(&cwd);
        match spawn(cmd) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
    }
    spawn_first(&["x-terminal-emulator", "gnome-terminal", "xfce4-terminal", "konsole", "xterm"], None, &cwd)
}

/// The option that makes a terminal run the program given after it (with its arguments), by
/// the terminal's name; "-e" (what x-terminal-emulator promises) for the rest.
fn exec_option(program: &str) -> &'static str {
    match program.rsplit('/').next().unwrap_or(program) {
        "gnome-terminal" | "kgx" | "ptyxis" | "kitty" | "foot" | "ghostty" => "--",
        "xfce4-terminal" | "mate-terminal" | "terminator" | "tilix" => "-x",
        _ => "-e",
    }
}

/// Runs `script` through `sh` in a terminal in `dir`, which stays open until Enter so the output
/// can be read. `command` is the terminal set in Preferences (run through `sh`, so it may have
/// options); without it the desktop's terminal and its own exec option from System Settings.
#[tauri::command]
pub fn run_in_terminal(script: String, dir: String, command: Option<String>) -> Result<(), String> {
    let cwd = expand(&dir);
    let wrapped = format!(
        "{script}\nstatus=$?\nprintf '\\n[Finished with exit status %s. Press Enter to close.] ' \"$status\"\nread _ignored"
    );
    let shell = ["sh", "-c", wrapped.as_str()];
    if let Some(custom) = command.filter(|c| !c.trim().is_empty()) {
        let program = custom.split_whitespace().next().unwrap_or_default();
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!("{custom} {} \"$@\"", exec_option(program))).arg("sh").args(shell).current_dir(&cwd);
        return spawn(cmd).map_err(err);
    }
    let mut terminals: Vec<(String, String)> = Vec::new();
    if let Some(t) = default_terminal() {
        let arg = gsettings_terminal("exec-arg").unwrap_or_else(|| exec_option(t.split_whitespace().next().unwrap_or_default()).to_string());
        terminals.push((t, arg));
    }
    for t in ["x-terminal-emulator", "gnome-terminal", "xfce4-terminal", "konsole", "xterm"] {
        terminals.push((t.to_string(), exec_option(t).to_string()));
    }
    for (program, arg) in &terminals {
        // The default terminal's exec may hold options of its own ("kitty --single-instance").
        let mut words = program.split_whitespace();
        let mut cmd = Command::new(words.next().unwrap_or_default());
        cmd.args(words).current_dir(&cwd);
        if !arg.is_empty() {
            cmd.arg(arg);
        }
        cmd.args(shell);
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

/// Runs a line from the command line through `sh -c` in the panel's directory.
#[tauri::command]
pub fn run_command(command: String, cwd: String) -> Result<(), String> {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command).current_dir(expand(&cwd));
    spawn(cmd).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding_takes_two_hex_digits_only() {
        assert_eq!(percent_decode("/a%20b/%C3%A5"), "/a b/å");
        assert_eq!(percent_decode("%+5 %2 %zz 100%"), "%+5 %2 %zz 100%");
    }
}
