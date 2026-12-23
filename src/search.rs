// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Recursive file search (Alt+F7), streaming hits to the UI in batches.

use crate::fsops::{entry_for, err, expand};
use crate::jobs::Jobs;
use globset::{GlobBuilder, GlobSetBuilder};
use serde::Serialize;
use std::thread;
use std::time::{Duration, Instant};
use crate::bus::{AppHandle, Emitter, Manager, State};
use walkdir::WalkDir;

const MAX_CONTENT_BYTES: u64 = 64 << 20;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Hit {
    path: String,
    is_dir: bool,
    size: u64,
    mtime: i64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Batch<'a> {
    id: u64,
    hits: &'a [Hit],
    scanned: u64,
    current: &'a str,
}

#[derive(Serialize, Clone)]
struct SearchDone {
    id: u64,
    found: u64,
    cancelled: bool,
}

/// Text to look for in files. Without case sensitivity, letters outside ASCII (å, Ö, é…)
/// match in either case too, in UTF-8 files.
struct Needle {
    text: Vec<u8>,
    ignore_case: bool,
}

impl Needle {
    fn new(text: &str, case_sensitive: bool) -> Self {
        let ignore_case = !case_sensitive;
        Needle { text: if ignore_case { text.to_lowercase() } else { text.to_string() }.into_bytes(), ignore_case }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn found_in(&self, data: &[u8]) -> bool {
        let find = |hay: &[u8]| memchr::memmem::find(hay, &self.text).is_some();
        if !self.ignore_case {
            return find(data);
        }
        if self.text.is_ascii() {
            return find(&data.to_ascii_lowercase());
        }
        find(String::from_utf8_lossy(data).to_lowercase().as_bytes())
    }
}

pub fn start_search(
    app: AppHandle,
    jobs: State<Jobs>,
    root: String,
    pattern: String,
    content: String,
    case_sensitive: bool,
    hidden: bool,
) -> Result<u64, String> {
    // Masks like "*.rs;*.toml"; a bare word means "*word*".
    let mut set = GlobSetBuilder::new();
    let mut any = false;
    for pat in pattern.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let pat = if pat.contains(['*', '?', '[']) { pat.to_string() } else { format!("*{pat}*") };
        set.add(GlobBuilder::new(&pat).case_insensitive(!case_sensitive).build().map_err(err)?);
        any = true;
    }
    if !any {
        set.add(GlobBuilder::new("*").build().map_err(err)?);
    }
    let set = set.build().map_err(err)?;
    let needle = Needle::new(&content, case_sensitive);
    let (id, ctl) = jobs.register(Vec::new());
    let root = expand(&root);

    thread::spawn(move || {
        let _slot = crate::jobs::Slot::new(&app, id, false);
        let mut hits = Vec::new();
        let (mut scanned, mut found) = (0u64, 0u64);
        let mut last = Instant::now();
        let walker = WalkDir::new(&root)
            .min_depth(1)
            .into_iter()
            .filter_entry(|e| hidden || !e.file_name().to_string_lossy().starts_with('.'));
        for e in walker.flatten() {
            if ctl.cancelled() {
                break;
            }
            scanned += 1;
            // What was found so far and how far it is, also while nothing more matches.
            if last.elapsed() > Duration::from_millis(150) {
                let current = e.path().parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                let _ = app.emit("search-result", Batch { id, hits: &hits, scanned, current: &current });
                hits.clear();
                last = Instant::now();
            }
            if !set.is_match(e.file_name()) {
                continue;
            }
            if !needle.is_empty() {
                let is_small_file = e.file_type().is_file() && e.metadata().is_ok_and(|m| m.len() <= MAX_CONTENT_BYTES);
                let Some(data) = is_small_file.then(|| std::fs::read(e.path()).ok()).flatten() else { continue };
                if !needle.found_in(&data) {
                    continue;
                }
            }
            let entry = entry_for(e.path(), String::new());
            hits.push(Hit {
                path: e.path().to_string_lossy().into_owned(),
                is_dir: entry.is_dir,
                size: entry.size,
                mtime: entry.mtime,
            });
            found += 1;
        }
        let _ = app.emit("search-result", Batch { id, hits: &hits, scanned, current: "" });
        app.state::<Jobs>().finish(id);
        crate::when_done::other_job_done(&app);
        let _ = app.emit("search-done", SearchDone { id, found, cancelled: ctl.cancelled() });
    });
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::Needle;

    #[test]
    fn content_search_ignores_case_beyond_ascii() {
        let text = "Överenskommelse om ÅTERBETALNING".as_bytes();
        assert!(Needle::new("överens", false).found_in(text));
        assert!(Needle::new("återbetalning", false).found_in(text));
        assert!(Needle::new("OM", false).found_in(text));
        assert!(!Needle::new("överens", true).found_in(text));
        assert!(Needle::new("Överens", true).found_in(text));
    }
}
