// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-panel inotify watchers so panels refresh when their directory changes.

use crate::fsops::{err, expand};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, State};

#[derive(Default)]
pub struct Watchers(Mutex<HashMap<String, RecommendedWatcher>>);

/// Watches `path` for `pane`, replacing that panel's previous watcher.
/// Emits `dir-changed` with the panel id; the UI debounces and reloads.
#[tauri::command]
pub fn watch_dir(app: AppHandle, watchers: State<Watchers>, pane: String, path: String) -> Result<(), String> {
    // Servers and Proton Drive aren't watched: panels refresh after Qommander's own changes there.
    if crate::sftp::is_remote(&path) || crate::proton::is_proton(&path) {
        watchers.0.lock().unwrap().remove(&pane);
        return Ok(());
    }
    let id = pane.clone();
    // A copy into the folder makes thousands of events a second: they are gathered here and
    // sent on at most every 100 ms. The thread ends with the watcher (its sender goes then).
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("watch".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(100));
                while rx.try_recv().is_ok() {}
                let _ = app.emit("dir-changed", &id);
            }
        })
        .map_err(err)?;
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if res.is_ok_and(|ev| !matches!(ev.kind, EventKind::Access(_))) {
            let _ = tx.send(());
        }
    })
    .map_err(err)?;
    let mut map = watchers.0.lock().unwrap();
    map.remove(&pane);
    watcher.watch(&expand(&path), RecursiveMode::NonRecursive).map_err(err)?;
    map.insert(pane, watcher);
    Ok(())
}
