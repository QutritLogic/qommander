// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The two file panels: their tabs, each tab's folder listing, sort order, filter, cursor and
//! selection. Drawing is in `list.rs`.

use super::fmt;
use super::settings::{SavedTab, Sort};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// One name in a listing.
#[derive(Clone, Debug)]
pub struct Row {
    pub name: String,
    pub base: String,
    pub ext: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
    pub up: bool,
}

impl Row {
    pub fn from_entry(e: crate::fsops::Entry) -> Row {
        let (base, ext) = fmt::split_ext(&e.name, e.is_dir);
        Row { base, ext, name: e.name, is_dir: e.is_dir, is_link: e.is_link, size: e.size, mtime: e.mtime, mode: e.mode, up: false }
    }

    pub fn is_hidden(&self) -> bool {
        !self.up && self.name.starts_with('.')
    }
}

static UP: std::sync::LazyLock<Row> = std::sync::LazyLock::new(|| Row {
    name: "..".into(),
    base: "..".into(),
    ext: String::new(),
    is_dir: true,
    is_link: false,
    size: 0,
    mtime: 0,
    mode: 0,
    up: true,
});

const UP_INDEX: usize = usize::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterMode {
    /// File types: "iso img" or masks; folders stay.
    Types,
    /// Names containing the text, with * and ?.
    Name,
}

static TAB_IDS: AtomicU64 = AtomicU64::new(1);

pub struct Tab {
    pub id: u64,
    pub path: String,
    pub pinned: bool,
    /// The tab's home base (Ctrl+J).
    pub jump: String,
    pub raw: Vec<Row>,
    /// What is shown: indices into `raw`, `UP_INDEX` for "..".
    view: Vec<usize>,
    pub cursor: usize,
    pub selected: HashSet<String>,
    pub sort: Sort,
    pub history: Vec<String>,
    pub hpos: usize,
    /// Where in the history the folder being read is, for Back and Forward pressed again.
    pub going: Option<usize>,
    pub dir_sizes: HashMap<String, u64>,
    pub filter: String,
    pub filter_mode: FilterMode,
    pub free: Option<u64>,
    pub archive: Option<String>,
    /// A results panel: the paths it lists, relative to `path`.
    pub list: Option<Vec<String>>,
    pub load_seq: u64,
    /// Since when a load has been running, with its progress token and count so far.
    pub reading: Option<(std::time::Instant, u64, u64, String)>,
    /// A refresh that came while another folder was opening: owed if that one never does.
    pub refresh_owed: bool,
    /// Scroll the cursor into view on the next frame.
    pub reveal: bool,
    /// Scroll to the top on the next frame.
    pub to_top: bool,
}

impl Tab {
    pub fn new(path: &str, sort: Sort) -> Tab {
        Tab {
            id: TAB_IDS.fetch_add(1, Ordering::Relaxed),
            path: path.to_string(),
            pinned: false,
            jump: String::new(),
            raw: Vec::new(),
            view: Vec::new(),
            cursor: 0,
            selected: HashSet::new(),
            sort,
            history: Vec::new(),
            hpos: 0,
            going: None,
            dir_sizes: HashMap::new(),
            filter: String::new(),
            filter_mode: FilterMode::Types,
            free: None,
            archive: None,
            list: None,
            load_seq: 0,
            reading: None,
            refresh_owed: false,
            reveal: true,
            to_top: false,
        }
    }

    pub fn from_saved(s: &SavedTab) -> Tab {
        let mut t = Tab::new(&s.path, s.sort.clone());
        t.pinned = s.pinned;
        t.jump = s.jump.clone();
        t
    }

    pub fn saved(&self) -> SavedTab {
        SavedTab { path: self.path.clone(), sort: self.sort.clone(), pinned: self.pinned, jump: self.jump.clone() }
    }

    /// A copy for a new tab: same folder, sort and listing.
    pub fn duplicate(&self) -> Tab {
        let mut t = Tab::new(&self.path, self.sort.clone());
        t.raw = self.raw.clone();
        t.free = self.free;
        t.archive = self.archive.clone();
        t.history = vec![self.path.clone()];
        t.cursor = self.cursor;
        t.apply_sort();
        t
    }

    pub fn len(&self) -> usize {
        self.view.len()
    }

    pub fn row(&self, i: usize) -> &Row {
        match self.view.get(i) {
            Some(&UP_INDEX) => &UP,
            Some(&k) => &self.raw[k],
            None => &UP,
        }
    }

    pub fn cursor_row(&self) -> Option<&Row> {
        (self.cursor < self.view.len()).then(|| self.row(self.cursor))
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        (0..self.view.len()).map(|i| self.row(i))
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        (0..self.view.len()).find(|&i| self.row(i).name == name)
    }

    pub fn full(&self, name: &str) -> String {
        fmt::join(&self.path, name)
    }

    /// The folder on disk, also when the tab shows the inside of an archive.
    pub fn real_dir(&self) -> String {
        match &self.archive {
            Some(a) => fmt::parent(a),
            None => self.path.clone(),
        }
    }

    /// Sorts and filters `raw` into what is shown. Folders first, ".." on top.
    pub fn apply_sort(&mut self) {
        let name_filter = !self.filter.is_empty() && self.filter_mode == FilterMode::Name;
        let types = (!self.filter.is_empty() && self.filter_mode == FilterMode::Types).then(|| fmt::Masks::types(&self.filter));
        let keep = |r: &Row| {
            if name_filter {
                return fmt::contains_wild(&self.filter, &r.name);
            }
            r.is_dir || types.as_ref().is_none_or(|m| m.matches(&r.name))
        };
        let (mut dirs, mut files): (Vec<usize>, Vec<usize>) = (0..self.raw.len()).filter(|&i| keep(&self.raw[i])).partition(|&i| self.raw[i].is_dir);
        let raw = &self.raw;
        let sizes = &self.dir_sizes;
        let size_of = |r: &Row| {
            if r.is_dir { sizes.get(&r.name).map_or(-1, |&s| s as i128) } else { r.size as i128 }
        };
        let by_name = |a: &Row, b: &Row| fmt::natural(&a.name, &b.name);
        let key = self.sort.key.clone();
        let cmp = |a: &usize, b: &usize| {
            let (a, b) = (&raw[*a], &raw[*b]);
            match key.as_str() {
                "ext" => fmt::natural(&a.ext, &b.ext).then_with(|| by_name(a, b)),
                "size" => size_of(a).cmp(&size_of(b)).then_with(|| by_name(a, b)),
                "date" => a.mtime.cmp(&b.mtime).then_with(|| by_name(a, b)),
                _ => by_name(a, b),
            }
        };
        let desc = self.sort.desc;
        let sorted = |v: &mut Vec<usize>| {
            v.sort_by(|a, b| if desc { cmp(b, a) } else { cmp(a, b) });
        };
        sorted(&mut dirs);
        sorted(&mut files);
        let up = !fmt::is_root(&self.path) || self.list.is_some();
        self.view = up.then_some(UP_INDEX).into_iter().chain(dirs).chain(files).collect();
        self.cursor = self.cursor.min(self.view.len().saturating_sub(1));
    }

    /// Re-sorts, keeping the cursor on the same name.
    pub fn resort(&mut self) {
        let name = self.cursor_row().map(|r| r.name.clone());
        self.apply_sort();
        if let Some(i) = name.and_then(|n| self.find(&n)) {
            self.cursor = i;
        }
        self.reveal = true;
    }

    pub fn set_sort(&mut self, key: &str) {
        self.sort = Sort { key: key.to_string(), desc: self.sort.key == key && !self.sort.desc };
        self.resort();
    }

    pub fn set_cursor(&mut self, i: isize) {
        let max = self.view.len().saturating_sub(1) as isize;
        self.cursor = i.clamp(0, max.max(0)) as usize;
        self.reveal = true;
    }

    pub fn set_selected(&mut self, i: usize, on: bool) {
        let r = self.row(i);
        if r.up || i >= self.view.len() {
            return;
        }
        let name = r.name.clone();
        if on {
            self.selected.insert(name);
        } else {
            self.selected.remove(&name);
        }
    }

    pub fn toggle_selected(&mut self, i: usize) {
        let on = !self.selected.contains(&self.row(i).name);
        self.set_selected(i, on);
    }

    /// What an operation works on: the selected visible names, else the one under the cursor.
    pub fn targets(&self) -> Vec<Row> {
        let sel: Vec<Row> = self.rows().filter(|r| !r.up && self.selected.contains(&r.name)).cloned().collect();
        if !sel.is_empty() {
            return sel;
        }
        self.cursor_row().filter(|r| !r.up).cloned().into_iter().collect()
    }

    /// Takes a new listing of this tab's folder (or of a new one).
    pub fn take_listing(
        &mut self,
        path: String,
        entries: Vec<Row>,
        free: Option<u64>,
        archive: Option<String>,
        focus: Option<String>,
        history: bool,
    ) {
        let old_path = std::mem::replace(&mut self.path, path.clone());
        let old_name = self.cursor_row().map(|r| r.name.clone());
        let changed = path != old_path;
        self.raw = entries;
        self.free = free;
        self.archive = archive;
        if self.jump.is_empty() {
            self.jump = path.clone();
        }
        if changed {
            self.selected.clear();
            self.dir_sizes.clear();
            self.to_top = true;
        } else {
            let names: HashSet<&str> = self.raw.iter().map(|r| r.name.as_str()).collect();
            self.selected.retain(|n| names.contains(n.as_str()));
        }
        if (changed || self.history.is_empty()) && history {
            self.history.truncate(self.hpos + 1);
            self.history.push(path.clone());
            self.hpos = self.history.len() - 1;
        }
        self.apply_sort();
        let mut want = focus.or(if changed { None } else { old_name });
        let prefix = if path.ends_with('/') { path.clone() } else { format!("{path}/") };
        if want.is_none() && changed && old_path.starts_with(&prefix) {
            want = old_path[prefix.len()..].split('/').next().map(str::to_string);
        }
        let idx = want.and_then(|w| self.find(&w));
        self.cursor = match idx {
            Some(i) => i,
            None if changed => 0,
            None => self.cursor.min(self.view.len().saturating_sub(1)),
        };
        self.reveal = true;
    }

    /// Totals for the status line: (selected bytes, bytes, selected files, files, selected
    /// folders, folders, hidden by the filter).
    pub fn totals(&self) -> [u64; 7] {
        let mut t = [0u64; 7];
        for r in self.rows().filter(|r| !r.up) {
            let size = if r.is_dir { self.dir_sizes.get(&r.name).copied().unwrap_or(0) } else { r.size };
            let sel = self.selected.contains(&r.name);
            t[1] += size;
            if sel {
                t[0] += size;
            }
            if r.is_dir {
                t[5] += 1;
                t[4] += sel as u64;
            } else {
                t[3] += 1;
                t[2] += sel as u64;
            }
        }
        if !self.filter.is_empty() {
            t[6] = (self.raw.len() as u64).saturating_sub(t[3] + t[5]);
        }
        t
    }

    /// Selects or deselects every file whose name matches the masks.
    pub fn select_mask(&mut self, masks: &str, on: bool) -> usize {
        let m = fmt::Masks::new(masks);
        let names: Vec<String> = self.rows().filter(|r| !r.up && m.matches(&r.name)).map(|r| r.name.clone()).collect();
        for n in &names {
            if on {
                self.selected.insert(n.clone());
            } else {
                self.selected.remove(n);
            }
        }
        names.len()
    }

    pub fn invert_selection(&mut self) {
        let names: Vec<String> = self.rows().filter(|r| !r.up && !r.is_dir).map(|r| r.name.clone()).collect();
        for n in names {
            if !self.selected.remove(&n) {
                self.selected.insert(n);
            }
        }
    }

    /// The next row from `from` (in direction `dir`) whose name starts with, or else contains,
    /// the quick search text.
    pub fn quick_find(&self, text: &str, from: usize, dir: isize) -> Option<usize> {
        let n = self.view.len();
        if n == 0 || text.is_empty() {
            return None;
        }
        let t = text.to_lowercase();
        let order = |k: usize| ((from as isize + dir * k as isize).rem_euclid(n as isize)) as usize;
        let starts = (0..n).map(order).find(|&i| self.row(i).name.to_lowercase().starts_with(&t));
        starts.or_else(|| (0..n).map(order).find(|&i| fmt::contains_wild(&t, &self.row(i).name)))
    }
}

pub struct Pane {
    pub id: &'static str,
    pub tabs: Vec<Tab>,
    pub cur: usize,
    pub quick_view: bool,
    /// The music player's queue shows here instead of files.
    pub queue_view: bool,
    /// The recorder shows in this panel (Ctrl+Shift+R).
    pub recorder: bool,
    /// Quick search text while typing a name.
    pub qs: Option<String>,
    /// The quick search text matches no name.
    pub qs_miss: bool,
    /// The path bar's text while it is being edited.
    pub path_edit: Option<String>,
    /// Put the keyboard in the path bar on the next frame (Ctrl+L).
    pub path_focus: bool,
    /// Focus the filter field on the next frame (Ctrl+F, Ctrl+I).
    pub filter_open: bool,
    /// The filter field is being edited: the bar shows even with no filter.
    pub filter_editing: bool,
    pub watched: Option<String>,
    /// Rows that fit in the list, from the last frame (for PgUp/PgDn).
    pub page_rows: usize,
    /// Where the cursor was last frame (tab, row, active) and since when: the phasing outline
    /// starts again, solid, whenever it moves.
    pub phase: ((u64, usize, bool), std::time::Instant),
}

impl Pane {
    pub fn new(id: &'static str, tabs: Vec<Tab>, cur: usize) -> Pane {
        let tabs = if tabs.is_empty() { vec![Tab::new("~", Sort::default())] } else { tabs };
        let cur = cur.min(tabs.len() - 1);
        Pane {
            id,
            tabs,
            cur,
            quick_view: false,
            queue_view: false,
            recorder: false,
            qs: None,
            path_edit: None,
            path_focus: false,
            filter_open: false,
            qs_miss: false,
            filter_editing: false,
            watched: None,
            page_rows: 20,
            phase: ((0, usize::MAX, false), std::time::Instant::now()),
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.cur]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.cur]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, is_dir: bool, size: u64, mtime: i64) -> Row {
        let (base, ext) = fmt::split_ext(name, is_dir);
        Row { name: name.into(), base, ext, is_dir, is_link: false, size, mtime, mode: 0o644, up: false }
    }

    fn tab() -> Tab {
        let mut t = Tab::new("/x", Sort::default());
        let raw = vec![row("b10.txt", false, 5, 3), row("B2.rs", false, 50, 1), row("zdir", true, 0, 2), row("a.txt", false, 1, 9)];
        t.take_listing("/x".into(), raw, None, None, None, true);
        t
    }

    #[test]
    fn sorts_folders_first() {
        let mut t = tab();
        let names = |t: &Tab| t.rows().map(|r| r.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&t), ["..", "zdir", "a.txt", "B2.rs", "b10.txt"]);
        t.set_sort("size");
        assert_eq!(names(&t), ["..", "zdir", "a.txt", "b10.txt", "B2.rs"]);
        t.set_sort("size");
        assert_eq!(names(&t), ["..", "zdir", "B2.rs", "b10.txt", "a.txt"]);
        t.set_sort("ext");
        assert_eq!(names(&t), ["..", "zdir", "B2.rs", "a.txt", "b10.txt"]);
    }

    #[test]
    fn keeps_cursor_and_selection() {
        let mut t = tab();
        t.cursor = t.find("B2.rs").unwrap();
        t.selected.insert("a.txt".into());
        t.selected.insert("gone".into());
        let raw = t.raw.clone();
        t.take_listing("/x".into(), raw, None, None, None, true);
        assert_eq!(t.cursor_row().unwrap().name, "B2.rs");
        assert_eq!(t.selected.len(), 1);
        assert_eq!(t.targets().len(), 1);
        // Going up puts the cursor on the folder we came from.
        let mut sub = Tab::new("/x/zdir", Sort::default());
        sub.take_listing("/x/zdir".into(), vec![], None, None, None, true);
        sub.take_listing("/x".into(), tab().raw.clone(), None, None, None, true);
        assert_eq!(sub.cursor_row().unwrap().name, "zdir");
        assert_eq!(sub.history, ["/x/zdir", "/x"]);
    }

    #[test]
    fn filters_and_searches() {
        let mut t = tab();
        t.filter = "txt".into();
        t.apply_sort();
        assert_eq!(t.len(), 4);
        assert_eq!(t.totals()[6], 1);
        t.filter_mode = FilterMode::Name;
        t.filter = "b*t".into();
        t.apply_sort();
        assert_eq!(t.rows().filter(|r| !r.up).count(), 1);
        t.filter.clear();
        t.apply_sort();
        assert_eq!(t.quick_find("b", 0, 1).map(|i| t.row(i).name.clone()), Some("B2.rs".into()));
        assert_eq!(t.select_mask("*.txt", true), 2);
        t.invert_selection();
        assert_eq!(t.selected.len(), 1);
    }
}
