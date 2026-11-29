// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Editing a server's file here: F4 (or Enter) downloads it to the cache, opens it, and uploads
//! it again each time it is saved. If the file changed on the server meanwhile, the page asks
//! before overwriting it.

use crate::fsops::err;
use crate::sftp::{self, Site};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager, State};

struct Edit {
    url: String,
    site: Site,
    remote: String,
    /// The server's (size, mtime) after our last download or upload.
    server: (u64, i64),
    /// The local copy's (size, mtime) then, to tell a save from nothing.
    local: (u64, SystemTime),
}

#[derive(Default)]
pub struct Edits {
    files: Mutex<HashMap<PathBuf, Edit>>,
    watcher: Mutex<Option<RecommendedWatcher>>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct EditEvent {
    /// uploaded | conflict | failed
    status: &'static str,
    url: String,
    local: String,
    error: Option<String>,
}

fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("qommander/remote")
}

/// Beside each cached copy: its size and date as last downloaded or uploaded. A copy that
/// differs holds edits that never reached the server (an upload failed, Qommander quit).
const MARK: &str = ".downloaded";

fn stamp(p: &Path) -> Option<String> {
    let (len, t) = local_stat(p).ok()?;
    let t = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{len} {} {}", t.as_secs(), t.subsec_nanos()))
}

fn mark_in_step(local: &Path) {
    if let (Some(dir), Some(s)) = (local.parent(), stamp(local)) {
        let _ = std::fs::write(dir.join(MARK), s);
    }
}

/// Whether the cached copy has edits the server never got.
fn unsent(local: &Path) -> bool {
    let Some(dir) = local.parent() else { return false };
    match (std::fs::read_to_string(dir.join(MARK)), stamp(local)) {
        (Ok(mark), Some(now)) => mark.trim() != now,
        _ => false,
    }
}

/// Copies left from an earlier run are removed, except those holding edits that were never
/// uploaded: F4 on that file opens them again.
pub fn clear_cache() {
    let Ok(rd) = std::fs::read_dir(cache_dir()) else { return };
    for d in rd.flatten() {
        let files: Vec<PathBuf> = std::fs::read_dir(d.path()).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n != MARK)).collect()).unwrap_or_default();
        if !files.iter().any(|f| unsent(f)) {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

fn local_stat(p: &Path) -> std::io::Result<(u64, SystemTime)> {
    let m = p.metadata()?;
    Ok((m.len(), m.modified()?))
}

/// Downloads a server's file and opens it in the editor (`open`: in its default program),
/// uploading it again on every save.
#[tauri::command(async)]
pub fn sftp_edit(app: AppHandle, edits: State<Edits>, path: String, open: bool) -> Result<(), String> {
    use std::hash::{Hash, Hasher};
    let (site, remote) = sftp::parse(&path).ok_or("not a server path")?;
    let c = sftp::conn(&site).map_err(err)?;
    let remote = c.path(&remote);
    let meta = c.stat(&remote).map_err(err)?;
    if meta.is_dir {
        return Err("that's a folder".into());
    }
    // One folder per file, named after where it lives, so the editor sees the real file name.
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&site, &remote).hash(&mut h);
    let dir = cache_dir().join(format!("{:016x}", h.finish()));
    std::fs::create_dir_all(&dir).map_err(err)?;
    // Only you can read the copies (a server file may be private).
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(cache_dir(), std::fs::Permissions::from_mode(0o700));
    }
    let name = Path::new(&remote).file_name().ok_or("no file name")?;
    let local = dir.join(name);
    // Edits that never reached the server are kept: that copy opens again instead.
    let keep = local.exists() && unsent(&local);
    if !keep {
        let mut out = File::create(&local).map_err(err)?;
        std::io::copy(&mut c.open_read(&remote, 0).map_err(err)?, &mut out).map_err(err)?;
        drop(out);
        mark_in_step(&local);
    }
    let edit = Edit {
        url: site.url(&remote),
        site,
        remote,
        server: (meta.len, meta.mtime),
        local: local_stat(&local).map_err(err)?,
    };
    edits.files.lock().unwrap().insert(local.clone(), edit);
    watch(&app, &edits, &dir)?;
    if open { crate::system::open_local(&local) } else { crate::system::edit_local(&local) }
}

/// Uploads an edited copy after the page asked about a conflict (`force`).
#[tauri::command(async)]
pub fn sftp_edit_upload(app: AppHandle, local: String, force: bool) {
    upload(&app, Path::new(&local), force);
}

fn watch(app: &AppHandle, edits: &Edits, dir: &Path) -> Result<(), String> {
    let mut slot = edits.watcher.lock().unwrap();
    if slot.is_none() {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res
                && matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_))
                && let Some(dir) = ev.paths.first().and_then(|p| p.parent())
            {
                let _ = tx.send(dir.to_path_buf());
            }
        })
        .map_err(err)?;
        let app = app.clone();
        std::thread::spawn(move || uploader(app, rx));
        *slot = Some(watcher);
    }
    slot.as_mut().unwrap().watch(dir, RecursiveMode::NonRecursive).map_err(err)
}

/// Waits until a folder has been quiet for a moment (editors save in several steps), then
/// uploads the file in it if it changed.
fn uploader(app: AppHandle, rx: Receiver<PathBuf>) {
    let mut pending: HashSet<PathBuf> = HashSet::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(dir) => {
                pending.insert(dir);
            }
            Err(RecvTimeoutError::Timeout) => {
                for dir in pending.drain() {
                    let files: Vec<PathBuf> = {
                        let edits = app.state::<Edits>();
                        let map = edits.files.lock().unwrap();
                        map.keys().filter(|p| p.parent() == Some(dir.as_path())).cloned().collect()
                    };
                    for f in files {
                        upload(&app, &f, false);
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn upload(app: &AppHandle, local: &Path, force: bool) {
    let edits = app.state::<Edits>();
    let Some((url, site, remote, server, last)) =
        edits.files.lock().unwrap().get(local).map(|e| (e.url.clone(), e.site.clone(), e.remote.clone(), e.server, e.local))
    else {
        return;
    };
    let Ok(now) = local_stat(local) else { return };
    if now == last && !force {
        return;
    }
    let event = |status, error: Option<String>| {
        let _ = app.emit("remote-edit", EditEvent { status, url: url.clone(), local: local.to_string_lossy().into_owned(), error });
    };
    let result = (|| -> std::io::Result<Option<(u64, i64)>> {
        let c = sftp::conn(&site)?;
        let on_server = c.stat(&remote)?;
        if (on_server.len, on_server.mtime) != server && !force {
            return Ok(None);
        }
        // Uploaded beside the file first, then put in its place: a dropped connection or a
        // full disk halfway leaves the server's file as it was (writing over it in place left
        // it cut short). SFTP can't rename over a file, so the old one steps aside first and
        // comes back if the new one can't take its name.
        let (dir, name) = match remote.rsplit_once('/') {
            Some((d, n)) => (if d.is_empty() { "/".to_string() } else { d.to_string() }, n.to_string()),
            None => (".".to_string(), remote.clone()),
        };
        let beside = |suffix: &str| format!("{}/.{name}.qommander-{suffix}", dir.trim_end_matches('/'));
        let (tmp, old) = (beside("upload"), beside("old"));
        let _ = c.remove_file(&tmp);
        let mut w = c.open_write(&tmp, 0)?;
        std::io::copy(&mut File::open(local)?, &mut w)?;
        // Keep the server file's permissions; its time becomes now.
        w.finish(Some(on_server.mode), None)?;
        let _ = c.remove_file(&old);
        c.rename(&remote, &old)?;
        if let Err(e) = c.rename(&tmp, &remote) {
            let _ = c.rename(&old, &remote);
            let _ = c.remove_file(&tmp);
            return Err(e);
        }
        let _ = c.remove_file(&old);
        let after = c.stat(&remote)?;
        Ok(Some((after.len, after.mtime)))
    })();
    let mut map = edits.files.lock().unwrap();
    let Some(edit) = map.get_mut(local) else { return };
    match result {
        Ok(Some(server)) => {
            (edit.server, edit.local) = (server, now);
            drop(map);
            mark_in_step(local);
            event("uploaded", None);
        }
        Ok(None) => {
            // Don't ask again for this same save.
            edit.local = now;
            drop(map);
            event("conflict", None);
        }
        Err(e) => {
            drop(map);
            event("failed", Some(e.to_string()));
        }
    }
}
