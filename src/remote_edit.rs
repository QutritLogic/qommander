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
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, SystemTime};
use crate::bus::{AppHandle, Emitter, Manager, State};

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
    #[cfg(test)]
    return std::env::temp_dir().join(format!("qommander-remote-test-{}", std::process::id()));
    #[cfg(not(test))]
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("qommander/remote")
}

/// Beside each cached copy: its size and date as last downloaded or uploaded, and on a second
/// line the server's file then. A copy that differs from the first holds edits that never
/// reached the server (an upload failed, Qommander quit); they were made on top of the second.
const MARK: &str = ".downloaded";

fn stamp((len, t): (u64, SystemTime)) -> Option<String> {
    let t = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{len} {} {}", t.as_secs(), t.subsec_nanos()))
}

/// Records that the copy, as `copy` gives its size and date, and the server's file agree.
fn mark_in_step(local: &Path, copy: (u64, SystemTime), server: (u64, i64)) {
    if let (Some(dir), Some(s)) = (local.parent(), stamp(copy)) {
        let _ = std::fs::write(dir.join(MARK), format!("{s}\n{} {}", server.0, server.1));
    }
}

/// The server's file that the copy's edits were made on top of.
fn base_of(local: &Path) -> Option<(u64, i64)> {
    let mark = std::fs::read_to_string(local.parent()?.join(MARK)).ok()?;
    let (len, mtime) = mark.lines().nth(1)?.split_once(' ')?;
    Some((len.parse().ok()?, mtime.parse().ok()?))
}

/// Whether the cached copy has edits the server never got.
fn unsent(local: &Path) -> bool {
    let Some(dir) = local.parent() else { return false };
    match (std::fs::read_to_string(dir.join(MARK)), local_stat(local).ok().and_then(stamp)) {
        (Ok(mark), Some(now)) => mark.lines().next().unwrap_or_default() != now,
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
pub fn sftp_edit(app: AppHandle, edits: State<Edits>, path: String, open: bool) -> Result<(), String> {
    let (site, remote) = sftp::parse(&path).ok_or("not a server path")?;
    let c = sftp::conn(&site).map_err(err)?;
    let remote = c.path(&remote);
    let local = fetch(&c, &edits, site, remote).map_err(err)?;
    watch(&app, &edits, local.parent().ok_or("no folder")?)?;
    if open { crate::system::open_local(&local) } else { crate::system::edit_local(&local) }
}

/// The server's file in its folder in the cache, ready to be edited: downloaded, or the copy
/// that is there already when it holds edits that never reached the server.
fn fetch(c: &Arc<sftp::Conn>, edits: &Edits, site: Site, remote: String) -> io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    static DOWNLOADS: AtomicU64 = AtomicU64::new(0);
    let meta = c.stat(&remote)?;
    if meta.is_dir {
        return Err(io::Error::other("that's a folder"));
    }
    // One folder per file, named after where it lives, so the editor sees the real file name.
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&site, &remote).hash(&mut h);
    let dir = cache_dir().join(format!("{:016x}", h.finish()));
    std::fs::create_dir_all(&dir)?;
    // Only you can read the copies (a server file may be private).
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(cache_dir(), std::fs::Permissions::from_mode(0o700));
    }
    let name = Path::new(&remote).file_name().ok_or_else(|| io::Error::other("no file name"))?;
    let local = dir.join(name);
    let keep = |local: &Path| local.exists() && unsent(local);
    // Downloaded elsewhere and renamed into place: the copy may be open and watched already,
    // and must never be seen cut off.
    let incoming = cache_dir().join(format!("incoming-{}-{}", std::process::id(), DOWNLOADS.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let temp = incoming.join(name);
        if !keep(&local) {
            std::fs::create_dir_all(&incoming)?;
            io::copy(&mut c.open_read(&remote, 0)?, &mut File::create(&temp)?)?;
        }
        let mut map = edits.files.lock().unwrap();
        let server = (meta.len, meta.mtime);
        let edit = |server, copy| Edit { url: site.url(&remote), site: site.clone(), remote: remote.clone(), server, local: copy };
        // Looked at again: it may have been saved while the download ran.
        if keep(&local) {
            // One being edited now is left as it is known. Else the edits are from an earlier
            // run, and the server's file has to be what they were made on top of for the next
            // save to replace it without asking.
            if !map.contains_key(&local) {
                map.insert(local.clone(), edit(base_of(&local).unwrap_or((u64::MAX, -1)), local_stat(&local)?));
            }
        } else {
            std::fs::rename(&temp, &local)?;
            let copy = local_stat(&local)?;
            mark_in_step(&local, copy, server);
            map.insert(local.clone(), edit(server, copy));
        }
        Ok::<_, io::Error>(())
    })();
    let _ = std::fs::remove_dir_all(&incoming);
    result.map(|()| local)
}

/// Uploads an edited copy after the page asked about a conflict (`force`).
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
        // Through links to the file itself: putting the new one in a link's place would
        // replace the link with a plain file and leave what it led to as it was.
        let remote = c.follow(&remote)?;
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
            mark_in_step(local, now, server);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Against the test server of sftp.rs: none set up, nothing tested.
    #[test]
    fn editing_a_server_file() {
        use std::io::{Read, Write};
        use std::os::unix::fs::MetadataExt;
        let Some((c, base)) = crate::sftp::tests::test_server() else { return };
        let dir = format!("{}/edit-{}", base.trim_end_matches('/'), std::process::id());
        let _ = c.remove_all(&dir);
        c.mkdir_all(&dir).unwrap();
        let put = |name: &str, data: &str| {
            let mut w = c.open_write(&format!("{dir}/{name}"), 0).unwrap();
            w.write_all(data.as_bytes()).unwrap();
            w.finish(None, None).unwrap();
        };
        let on_server = |name: &str| {
            let mut s = String::new();
            c.open_read(&format!("{dir}/{name}"), 0).unwrap().read_to_string(&mut s).unwrap();
            s
        };
        put("real.txt", "from the server");
        c.symlink("real.txt", &format!("{dir}/link.txt")).unwrap();
        let (app, _events) = AppHandle::new();
        app.manage(Edits::default());
        let fetch_it = || fetch(&c, &app.state::<Edits>(), sftp::parse(&std::env::var("QOMMANDER_TEST_SFTP").unwrap()).unwrap().0, format!("{dir}/link.txt")).unwrap();

        // Saved: what the link leads to changes, the link stays.
        let local = fetch_it();
        std::fs::write(&local, "saved here").unwrap();
        upload(&app, &local, false);
        assert!(c.lstat(&format!("{dir}/link.txt")).unwrap().is_symlink);
        assert_eq!(on_server("real.txt"), "saved here");

        // Opened again: a new file takes the copy's place, the watched one isn't cut short.
        let before = std::fs::metadata(&local).unwrap().ino();
        let held = File::open(&local).unwrap();
        put("real.txt", "changed on the server");
        assert_eq!(fetch_it(), local);
        assert_eq!(std::fs::read_to_string(&local).unwrap(), "changed on the server");
        assert_ne!(std::fs::metadata(&local).unwrap().ino(), before);
        drop(held);

        // Edits that never got there, and Qommander started again: they are still on top of
        // what was downloaded, so a change on the server since is asked about.
        std::fs::write(&local, "not uploaded").unwrap();
        put("real.txt", "somebody else's, and longer");
        app.state::<Edits>().files.lock().unwrap().clear();
        assert_eq!(fetch_it(), local);
        assert_eq!(std::fs::read_to_string(&local).unwrap(), "not uploaded");
        std::fs::write(&local, "not uploaded, saved again").unwrap();
        upload(&app, &local, false);
        assert_eq!(on_server("real.txt"), "somebody else's, and longer");
        assert!(unsent(&local));
        c.remove_all(&dir).unwrap();
        let _ = std::fs::remove_dir_all(local.parent().unwrap());
    }
}
