// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Fuzzy jump: Go to file (Ctrl+G) and Go to folder (Alt+C). Names stream from a walk of the
//! panel's folder (or the whole computer) into nucleo, which ranks them the way fzf does; the
//! page queries the session as you type.
//!
//! The whole computer is walked rather than read from the plocate database: that database
//! leaves out encrypted home folders (eCryptfs) and /media, and a warm walk of / takes
//! about a second anyway.

use crate::fsops::{Entry, entry_for, expand};
use ignore::{WalkBuilder, WalkState};
use nucleo::pattern::{CaseMatching, Normalization};
use nucleo::{Config, Injector, Matcher, Nucleo, Utf32Str};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::State;

/// A walk stops here (a few hundred MB of names), so a search from / can't eat the memory.
const MAX_ITEMS: u32 = 3_000_000;
/// Left out of a walk of the whole computer: kernel and runtime folders, other drives (search
/// those from their own folder) and the encrypted copy of an eCryptfs home.
const SKIP_AT_ROOT: [&str; 7] = ["/proc", "/sys", "/dev", "/run", "/media", "/mnt", "/lost+found"];
const SKIP_ALWAYS: &str = "/home/.ecryptfs";
/// Score added for the most visited folder. A matched letter is worth about 16, so frequent
/// folders win between similar matches without beating a much better one.
const BOOST_MAX: f64 = 48.0;

/// One piece of a wildcard term.
#[derive(Debug, PartialEq)]
enum Tok {
    /// A letter, lower case.
    Lit(char),
    /// `?`: any one letter.
    One,
    /// `*`: any run of letters, also none.
    Star,
    /// `[abc]`, `[a-z]`, `[!0-9]`: one letter from (or not from) the set, lower case.
    Set(bool, Vec<(char, char)>),
}

/// A query term with `*` or `?`: a case-insensitive mask on the name (on the whole path when
/// it holds a /), as in Find files: the whole name must fit. `!` in front leaves the names out instead.
#[derive(Debug)]
struct Glob {
    toks: Vec<Tok>,
    not: bool,
    path: bool,
}

fn lower(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

impl Glob {
    fn parse(term: &str) -> Glob {
        let (not, pat) = match term.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, term),
        };
        let mut toks = Vec::new();
        let mut chars = pat.chars().peekable();
        while let Some(c) = chars.next() {
            toks.push(match c {
                '*' => {
                    if toks.last() == Some(&Tok::Star) {
                        continue;
                    }
                    Tok::Star
                }
                '?' => Tok::One,
                '\\' => Tok::Lit(lower(chars.next().unwrap_or('\\'))),
                '[' => {
                    // A set runs to the next ], which may come first ([]] holds a ]); with no
                    // closing ] the [ is just a letter.
                    let rest: Vec<char> = chars.clone().collect();
                    let neg = matches!(rest.first(), Some('!' | '^'));
                    let from = usize::from(neg);
                    match rest.iter().skip(from + 1).position(|&c| c == ']') {
                        Some(end) => {
                            let inner = &rest[from..from + 1 + end];
                            let mut ranges = Vec::new();
                            let mut i = 0;
                            while i < inner.len() {
                                let a = lower(inner[i]);
                                if i + 2 < inner.len() && inner[i + 1] == '-' {
                                    ranges.push((a, lower(inner[i + 2])));
                                    i += 3;
                                } else {
                                    ranges.push((a, a));
                                    i += 1;
                                }
                            }
                            for _ in 0..from + 2 + end {
                                chars.next();
                            }
                            Tok::Set(neg, ranges)
                        }
                        None => Tok::Lit('['),
                    }
                }
                c => Tok::Lit(lower(c)),
            });
        }
        Glob { toks, not, path: pat.contains('/') }
    }

    /// Whether `s` (lower case) matches; then `lits` holds the positions of the letters the
    /// mask names, for highlighting. `*` takes as little as it can, so the first "way" in a
    /// name is the one marked.
    fn matches(&self, s: &[char], lits: &mut Vec<u32>) -> bool {
        let toks = &self.toks;
        lits.clear();
        let (mut p, mut i) = (0, 0);
        // The last * seen: its token, where its run ends now, and the highlights before it.
        let mut star: Option<(usize, usize, usize)> = None;
        while i < s.len() {
            if p < toks.len() {
                let ok = match &toks[p] {
                    Tok::Star => {
                        star = Some((p, i, lits.len()));
                        p += 1;
                        continue;
                    }
                    Tok::Lit(c) => {
                        let ok = *c == s[i];
                        if ok {
                            lits.push(i as u32);
                        }
                        ok
                    }
                    Tok::One => true,
                    Tok::Set(neg, ranges) => ranges.iter().any(|&(a, b)| a <= s[i] && s[i] <= b) != *neg,
                };
                if ok {
                    p += 1;
                    i += 1;
                    continue;
                }
            }
            match star {
                Some((sp, si, kept)) => {
                    // Let the last * take one more letter and try again from there.
                    star = Some((sp, si + 1, kept));
                    lits.truncate(kept);
                    p = sp + 1;
                    i = si + 1;
                }
                None => return false,
            }
        }
        toks[p..].iter().all(|t| *t == Tok::Star)
    }
}

/// Splits a query into the part for the fuzzy matcher and the wildcard terms. Terms are
/// separated by spaces (`\ ` is a space inside a term, as in fzf).
fn split_query(query: &str) -> (String, Vec<Glob>) {
    let mut terms: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = query.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                cur.push('\\');
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ' ' => terms.extend((!cur.is_empty()).then(|| std::mem::take(&mut cur))),
            c => cur.push(c),
        }
    }
    terms.extend((!cur.is_empty()).then_some(cur));
    let (mut fuzzy, mut globs) = (Vec::new(), Vec::new());
    for t in terms {
        // A term that is only "!" is still being typed: leave it to the fuzzy matcher.
        let wild = t.trim_start_matches('!').chars().any(|c| c == '*' || c == '?');
        if wild { globs.push(Glob::parse(&t.replace("\\ ", " "))) } else { fuzzy.push(t) }
    }
    (fuzzy.join(" "), globs)
}

/// Whether `text` passes every wildcard term; `lits` gets the positions (in `text`) to highlight.
/// `buf` is scratch space.
fn pass(globs: &[Glob], text: &str, buf: &mut Vec<char>, one: &mut Vec<u32>, lits: &mut Vec<u32>) -> bool {
    lits.clear();
    buf.clear();
    buf.extend(text.chars().map(lower));
    let name_at = buf.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    globs.iter().all(|g| {
        let from = if g.path { 0 } else { name_at };
        let hit = g.matches(&buf[from..], one);
        if hit && !g.not {
            lits.extend(one.iter().map(|&i| i + from as u32));
        }
        hit != g.not
    })
}

struct Item {
    /// What is matched and shown: the path relative to the root, or (`outside`) a full path
    /// with ~ for the home folder.
    text: String,
    outside: bool,
    dir: bool,
}

struct Session {
    nucleo: Nucleo<Item>,
    matcher: Matcher,
    root: PathBuf,
    /// The query as last asked, and the part of it the fuzzy matcher holds.
    query: String,
    fuzzy: String,
    globs: Vec<Glob>,
    /// Relative text → bonus, for folders you go to often.
    boosts: HashMap<String, f64>,
    boosted: Vec<(String, bool)>,
    stop: Arc<AtomicBool>,
    walking: Arc<AtomicBool>,
    capped: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[derive(Default)]
pub struct Fuzzy {
    next: AtomicU64,
    sessions: Mutex<HashMap<u64, Arc<Mutex<Session>>>>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    path: String,
    text: String,
    is_dir: bool,
    /// Matched characters of `text` (char positions), for highlighting.
    indices: Vec<u32>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    hits: Vec<Hit>,
    matched: u32,
    total: u32,
    scanning: bool,
    capped: bool,
}

/// A full path as shown, with ~ for the home folder.
fn tilde(p: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.to_string_lossy()),
        None => p.to_string_lossy().into_owned(),
    }
}

fn push(inj: &Injector<Item>, item: Item) {
    inj.push(item, |it, cols| cols[0] = it.text.as_str().into());
}

fn has_hidden_part(p: &str) -> bool {
    p.starts_with('.') || p.contains("/.")
}

/// Walks `root` into the matcher on several cores. Skips .git (its insides are never what you
/// look for) and `skip` (folders already added as frequent ones). `whole`: `root` is / and
/// names are full paths.
#[allow(clippy::too_many_arguments)]
fn walk(root: PathBuf, whole: bool, dirs_only: bool, hidden: bool, skip: HashSet<PathBuf>, inj: Injector<Item>, stop: Arc<AtomicBool>, capped: Arc<AtomicBool>) {
    let at_root = root == Path::new("/");
    let home = dirs::home_dir();
    let threads = thread::available_parallelism().map_or(4, |n| n.get().min(12));
    WalkBuilder::new(&root)
        .standard_filters(false)
        .hidden(!hidden)
        .follow_links(false)
        .threads(threads)
        .filter_entry(move |e| {
            e.file_name() != ".git"
                && e.path() != Path::new(SKIP_ALWAYS)
                && !(at_root && e.depth() == 1 && SKIP_AT_ROOT.iter().any(|s| e.path() == Path::new(s)))
        })
        .build_parallel()
        .run(|| {
            let (inj, stop, capped, root, skip, home) = (inj.clone(), stop.clone(), capped.clone(), &root, &skip, home.as_deref());
            Box::new(move |res| {
                if stop.load(Relaxed) {
                    return WalkState::Quit;
                }
                let Ok(e) = res else { return WalkState::Continue };
                if e.depth() == 0 {
                    return WalkState::Continue;
                }
                let ft = e.file_type();
                let is_dir = ft.is_some_and(|t| t.is_dir()) || (ft.is_some_and(|t| t.is_symlink()) && e.path().is_dir());
                if (dirs_only && !is_dir) || skip.contains(e.path()) {
                    return WalkState::Continue;
                }
                let text = if whole {
                    tilde(e.path(), home)
                } else {
                    let Ok(rel) = e.path().strip_prefix(root) else { return WalkState::Continue };
                    rel.to_string_lossy().into_owned()
                };
                if inj.injected_items() >= MAX_ITEMS {
                    capped.store(true, Relaxed);
                    return WalkState::Quit;
                }
                push(&inj, Item { text, outside: whole, dir: is_dir });
                WalkState::Continue
            })
        });
}

impl Fuzzy {
    fn session(&self, id: u64) -> Result<Arc<Mutex<Session>>, String> {
        self.sessions.lock().unwrap().get(&id).cloned().ok_or_else(|| "this search has ended".to_string())
    }

    fn open(&self, root: &str, dirs_only: bool, hidden: bool, whole_disk: bool, boosts: Vec<(String, f64)>) -> Result<u64, String> {
        let root = if whole_disk { PathBuf::from("/") } else { expand(root) };
        if !root.is_dir() {
            return Err(format!("{}: not a folder", root.display()));
        }
        let threads = thread::available_parallelism().map_or(4, |n| n.get().min(8));
        let nucleo = Nucleo::new(Config::DEFAULT.match_paths(), Arc::new(|| {}), Some(threads), 1);
        let inj = nucleo.injector();

        // Frequent folders: added first (from anywhere), each with a bonus that grows with its score.
        let top = boosts.iter().map(|b| b.1).fold(0.0, f64::max);
        let (mut bonus, mut boosted, mut skip) = (HashMap::new(), Vec::new(), HashSet::new());
        for (path, score) in boosts {
            let abs = expand(&path);
            if abs == root || score <= 0.0 || (!hidden && has_hidden_part(&abs.to_string_lossy())) {
                continue;
            }
            let (text, outside) = match abs.strip_prefix(&root) {
                Ok(rel) if !whole_disk => (rel.to_string_lossy().into_owned(), false),
                _ => (tilde(&abs, dirs::home_dir().as_deref()), true),
            };
            if bonus.insert(text.clone(), BOOST_MAX * (1.0 + score).ln() / (1.0 + top).ln()).is_none() {
                push(&inj, Item { text: text.clone(), outside, dir: true });
                boosted.push((text, outside));
                skip.insert(abs);
            }
        }

        let stop = Arc::new(AtomicBool::new(false));
        let walking = Arc::new(AtomicBool::new(true));
        let capped = Arc::new(AtomicBool::new(false));
        {
            let (stop, walking, capped, root) = (stop.clone(), walking.clone(), capped.clone(), root.clone());
            thread::spawn(move || {
                walk(root, whole_disk, dirs_only, hidden, skip, inj, stop, capped);
                walking.store(false, Relaxed);
            });
        }
        let session = Session {
            nucleo,
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            root,
            query: String::new(),
            fuzzy: String::new(),
            globs: Vec::new(),
            boosts: bonus,
            boosted,
            stop,
            walking,
            capped,
        };
        let id = self.next.fetch_add(1, Relaxed) + 1;
        self.sessions.lock().unwrap().insert(id, Arc::new(Mutex::new(session)));
        Ok(id)
    }

    fn query(&self, id: u64, query: &str, limit: u32) -> Result<Page, String> {
        let s = self.session(id)?;
        let mut s = s.lock().unwrap();
        let s = &mut *s;
        if query != s.query {
            let (fuzzy, globs) = split_query(query);
            if fuzzy != s.fuzzy {
                // Typing on only narrows the matches, so nucleo can search the previous ones.
                let append = !s.fuzzy.is_empty() && fuzzy.starts_with(&s.fuzzy);
                s.nucleo.pattern.reparse(0, &fuzzy, CaseMatching::Smart, Normalization::Smart, append);
                s.fuzzy = fuzzy;
            }
            s.globs = globs;
            s.query = query.to_string();
        }
        // Give the matcher a moment, so a new query usually comes back finished.
        let deadline = Instant::now() + Duration::from_millis(60);
        let mut running = loop {
            let st = s.nucleo.tick(10);
            if !st.running || Instant::now() > deadline {
                break st.running;
            }
        };
        running |= s.walking.load(Relaxed);

        let snap = s.nucleo.snapshot();
        let pattern = snap.pattern().column_pattern(0);
        let globs = &s.globs;
        let (mut buf, mut idx) = (Vec::new(), Vec::new());
        let (mut chars, mut one, mut lits) = (Vec::new(), Vec::new(), Vec::new());
        let mut score_of = |text: &str, idx: &mut Vec<u32>| {
            idx.clear();
            pattern.indices(Utf32Str::new(text, &mut buf), &mut s.matcher, idx).map(|sc| sc as f64)
        };
        let bonus = |text: &str| s.boosts.get(text).copied().unwrap_or(0.0);
        let mut ranked: Vec<(f64, &str, bool, bool)> = Vec::new();
        let by_rank = |a: &(f64, &str, bool, bool), b: &(f64, &str, bool, bool)| b.0.total_cmp(&a.0).then(a.1.len().cmp(&b.1.len())).then(a.1.cmp(b.1));
        let mut matched = snap.matched_item_count();
        if globs.is_empty() {
            // The best matches, plus frequent folders that match at all; frequent ones get their bonus.
            let mut seen = HashSet::new();
            for item in snap.matched_items(..matched.min(limit)) {
                let it = item.data;
                let Some(sc) = score_of(&it.text, &mut idx) else { continue };
                seen.insert(it.text.as_str());
                ranked.push((sc + bonus(&it.text), &it.text, it.outside, it.dir));
            }
            for (text, outside) in &s.boosted {
                if !seen.contains(text.as_str())
                    && let Some(sc) = score_of(text, &mut idx)
                {
                    ranked.push((sc + bonus(text), text, *outside, true));
                }
            }
        } else if !s.fuzzy.is_empty() {
            // Fuzzy words too: nucleo has ranked them, so the first ones that fit the masks are
            // the best; the rest are only counted.
            matched = 0;
            for item in snap.matched_items(..) {
                let it = item.data;
                if !pass(globs, &it.text, &mut chars, &mut one, &mut lits) {
                    continue;
                }
                matched += 1;
                if ranked.len() < limit as usize
                    && let Some(sc) = score_of(&it.text, &mut idx)
                {
                    ranked.push((sc + bonus(&it.text), &it.text, it.outside, it.dir));
                }
            }
        } else {
            // Masks only: every name is a candidate, frequent folders first, then shorter paths.
            matched = 0;
            let keep = (limit as usize).max(1);
            for item in snap.matched_items(..) {
                let it = item.data;
                if !pass(globs, &it.text, &mut chars, &mut one, &mut lits) {
                    continue;
                }
                matched += 1;
                ranked.push((bonus(&it.text), &it.text, it.outside, it.dir));
                if ranked.len() >= keep * 4 + 1024 {
                    ranked.select_nth_unstable_by(keep - 1, by_rank);
                    ranked.truncate(keep);
                }
            }
        }
        ranked.sort_by(by_rank);
        ranked.truncate(limit as usize);

        let hits = ranked
            .into_iter()
            .map(|(_, text, outside, dir)| {
                let abs = if outside { expand(text) } else { s.root.join(text) };
                let _ = score_of(text, &mut idx);
                let mut indices = idx.clone();
                if !globs.is_empty() && pass(globs, text, &mut chars, &mut one, &mut lits) {
                    indices.extend_from_slice(&lits);
                }
                indices.sort_unstable();
                indices.dedup();
                Hit {
                    is_dir: dir,
                    path: abs.to_string_lossy().into_owned(),
                    text: text.to_string(),
                    indices,
                }
            })
            .collect();
        Ok(Page {
            hits,
            matched,
            total: snap.item_count(),
            scanning: running,
            capped: s.capped.load(Relaxed),
        })
    }

    fn close(&self, id: u64) {
        self.sessions.lock().unwrap().remove(&id);
    }
}

/// Starts a session: the folder `root` or (`whole_disk`) the whole computer; folders only for `dirs`.
/// `boosts` are frequent folders (full path, frecency score) to rank higher.
#[tauri::command]
pub fn fuzzy_open(fz: State<Fuzzy>, root: String, dirs: bool, hidden: bool, whole_disk: bool, boosts: Vec<(String, f64)>) -> Result<u64, String> {
    fz.open(&root, dirs, hidden, whole_disk, boosts)
}

/// The best `limit` matches for `query` so far (an empty query lists frequent folders first).
#[tauri::command(async)]
pub fn fuzzy_query(fz: State<'_, Fuzzy>, id: u64, query: String, limit: u32) -> Result<Page, String> {
    fz.query(id, &query, limit)
}

#[tauri::command]
pub fn fuzzy_close(fz: State<Fuzzy>, id: u64) {
    fz.close(id);
}

/// Entries for a results panel: each path that still exists, named relative to `root`.
#[tauri::command(async)]
pub fn stat_paths(root: String, paths: Vec<String>) -> Result<Vec<Entry>, String> {
    let root = expand(&root);
    Ok(paths
        .iter()
        .map(|p| expand(p))
        .filter(|p| p.symlink_metadata().is_ok())
        .filter_map(|p| {
            let rel = p.strip_prefix(&root).ok()?.to_string_lossy().into_owned();
            (!rel.is_empty()).then(|| entry_for(&p, rel))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtree::{remove_tree, scratch};
    use std::fs;

    fn tree(name: &str, files: &[&str]) -> PathBuf {
        let root = scratch(name, false);
        for f in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            if f.ends_with('/') { fs::create_dir_all(&p).unwrap() } else { fs::write(&p, b"x").unwrap() }
        }
        root
    }

    /// Queries until the walk and the matcher are done.
    fn settled(fz: &Fuzzy, id: u64, q: &str) -> Page {
        let t0 = Instant::now();
        loop {
            let page = fz.query(id, q, 50).unwrap();
            if !page.scanning || t0.elapsed() > Duration::from_secs(10) {
                return page;
            }
        }
    }

    fn texts(p: &Page) -> Vec<&str> {
        p.hits.iter().map(|h| h.text.as_str()).collect()
    }

    const FILES: &[&str] = &["src/main.rs", "src/maintenance/notes.md", "docs/manual.txt", "Cargo.toml", ".hidden/main.rs", ".git/main.rs", "src/ui/"];

    #[test]
    fn ranks_like_fzf_and_skips_hidden() {
        let root = tree("fuzzy-rank", FILES);
        let fz = Fuzzy::default();
        let id = fz.open(root.to_str().unwrap(), false, false, false, vec![]).unwrap();
        let p = settled(&fz, id, "mainrs");
        assert_eq!(texts(&p), ["src/main.rs"]);
        let h = &p.hits[0];
        assert_eq!(h.path, root.join("src/main.rs").to_str().unwrap());
        assert!(!h.is_dir);
        // m-a-i-n in "main", r-s in ".rs": positions of the characters to highlight.
        assert_eq!(h.indices, [4, 5, 6, 7, 9, 10]);
        // Every name, files and folders, except hidden ones and .git.
        let all = settled(&fz, id, "");
        assert_eq!(all.total, 8, "{:?}", texts(&all));
        assert!(texts(&all).iter().all(|t| !t.contains(".hidden") && !t.contains(".git")));
        // Smart case: a capital letter only matches a capital.
        assert_eq!(texts(&settled(&fz, id, "Cargo")), ["Cargo.toml"]);
        assert!(settled(&fz, id, "MAIN").hits.is_empty());
        // fzf syntax: 'exact, ^prefix, suffix$, !not.
        assert_eq!(texts(&settled(&fz, id, "^docs")), ["docs", "docs/manual.txt"]);
        assert_eq!(texts(&settled(&fz, id, ".md$")), ["src/maintenance/notes.md"]);
        fz.close(id);
        assert!(fz.query(id, "", 10).is_err());

        let id = fz.open(root.to_str().unwrap(), false, true, false, vec![]).unwrap();
        let t = texts(&settled(&fz, id, "main.rs")).into_iter().map(String::from).collect::<Vec<_>>();
        assert!(t.contains(&".hidden/main.rs".to_string()) && !t.iter().any(|t| t.contains(".git")), "{t:?}");
        remove_tree(&root);
    }

    #[test]
    fn folders_only_with_frequent_ones_first() {
        let root = tree("fuzzy-dirs", FILES);
        let elsewhere = tree("fuzzy-dirs-elsewhere", &["projects/manuals/"]);
        let fz = Fuzzy::default();
        let boosts = vec![
            (root.join("src/maintenance").to_string_lossy().into_owned(), 20.0),
            (elsewhere.join("projects/manuals").to_string_lossy().into_owned(), 5.0),
            (root.join("gone").to_string_lossy().into_owned(), 0.0),
        ];
        let id = fz.open(root.to_str().unwrap(), true, false, false, boosts).unwrap();
        let all = settled(&fz, id, "");
        assert!(all.hits.iter().all(|h| h.is_dir));
        // Frequent folders first (most visited on top), once each, then the rest.
        let t = texts(&all);
        assert_eq!(t[0], "src/maintenance");
        assert!(t[1].ends_with("projects/manuals") && all.hits[1].path == elsewhere.join("projects/manuals").to_str().unwrap());
        assert_eq!(t.iter().filter(|x| **x == "src/maintenance").count(), 1);
        assert_eq!(all.total, 5, "{t:?}"); // src, src/ui, src/maintenance, docs and the one elsewhere
        // A frequent folder beats an equally good match, not a far better one.
        let m = settled(&fz, id, "man");
        assert_eq!(texts(&m)[0], "src/maintenance");
        let ui = settled(&fz, id, "src/ui");
        assert_eq!(texts(&ui)[0], "src/ui");
        remove_tree(&root);
        remove_tree(&elsewhere);
    }

    #[test]
    fn results_panel_entries_are_relative() {
        let root = tree("fuzzy-stat", FILES);
        let paths = ["src/main.rs", "docs", "missing.txt"].map(|p| root.join(p).to_string_lossy().into_owned()).to_vec();
        let got = stat_paths(root.to_string_lossy().into_owned(), paths).unwrap();
        let names: Vec<_> = got.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, [("src/main.rs", false), ("docs", true)]);
        remove_tree(&root);
    }

    fn glob_hit(pat: &str, name: &str) -> Option<Vec<u32>> {
        let (fuzzy, globs) = split_query(pat);
        assert!(fuzzy.is_empty() && globs.len() == 1, "{pat}");
        let (mut c, mut one, mut lits) = (Vec::new(), Vec::new(), Vec::new());
        pass(&globs, name, &mut c, &mut one, &mut lits).then_some(lits)
    }

    #[test]
    fn wildcard_masks() {
        // On the name only, any case; the letters the mask names are highlighted.
        assert_eq!(glob_hit("*way*.wav", "samples/Gateway_kick.WAV"), Some(vec![12, 13, 14, 20, 21, 22, 23]));
        assert_eq!(glob_hit("*way*.wav", "way/kick.wav"), None);
        assert!(glob_hit("img_????.jpg", "photos/IMG_0042.jpg").is_some());
        assert!(glob_hit("img_????.jpg", "photos/IMG_042.jpg").is_none());
        assert!(glob_hit("*.wav", "a.wav.bak").is_none());
        assert!(glob_hit("k*k*", "kickkick").is_some());
        assert!(glob_hit("*a*a*a*b", "aaaaaaaaaaaaaaaaaaaaaaac").is_none());
        // Sets, negated sets, an unclosed [ and an escaped *.
        assert!(glob_hit("take[0-9].*", "Take7.wav").is_some());
        assert!(glob_hit("take[!0-9].*", "Take7.wav").is_none());
        assert!(glob_hit("[]x]?", "]a").is_some());
        assert!(glob_hit("a[b*", "a[bcd").is_some());
        assert!(glob_hit("*\\*", "star*").is_some() && glob_hit("*\\*", "star").is_none());
        // ! leaves out; a / makes it a mask on the whole path; \ keeps a space inside a term.
        assert!(glob_hit("!*.tmp", "x/notes.tmp").is_none() && glob_hit("!*.tmp", "x/notes.txt").is_some());
        assert!(glob_hit("src/*.rs", "src/ui/main.rs").is_some());
        assert!(glob_hit("my\\ song*", "a/My Song 2.wav").is_some());
        // Other words stay fuzzy; a lone ! is still being typed.
        let (f, g) = split_query("kick *.wav !*draft* ^dr !");
        assert_eq!((f.as_str(), g.len()), ("kick ^dr !", 2));
    }

    #[test]
    fn wildcards_with_fuzzy_words() {
        let root = tree("fuzzy-glob", &["drums/Gateway kick.wav", "drums/gateway snare.wav", "drums/kick.aif", "way/kick.wav", "IMG_0042.jpg", "IMG_42.jpg", "notes/waylon.txt"]);
        let fz = Fuzzy::default();
        let id = fz.open(root.to_str().unwrap(), false, false, false, vec![]).unwrap();
        // Masks only: shorter paths first, all counted.
        let p = settled(&fz, id, "*way*.wav");
        assert_eq!(texts(&p), ["drums/Gateway kick.wav", "drums/gateway snare.wav"]);
        assert_eq!(p.matched, 2);
        assert_eq!(texts(&settled(&fz, id, "IMG_????.jpg")), ["IMG_0042.jpg"]);
        // With a fuzzy word, ranked by it, with both kinds of letters highlighted.
        let p = settled(&fz, id, "*.wav kick");
        assert_eq!(texts(&p), ["way/kick.wav", "drums/Gateway kick.wav"]);
        assert_eq!(p.hits[0].indices, [4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(texts(&settled(&fz, id, "kick !*.wav")), ["drums/kick.aif"]);
        assert!(settled(&fz, id, "*.flac").hits.is_empty());
        // Back to plain fuzzy.
        assert_eq!(settled(&fz, id, "waylon").hits.len(), 1);
        // Limit: the masks-only path keeps the best few and counts all.
        let p = fz.query(id, "*", 3).unwrap();
        assert_eq!((p.hits.len(), p.matched), (3, 10));
        remove_tree(&root);
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        assert!(Fuzzy::default().open("/nonexistent/qommander-fuzzy", false, false, false, vec![]).is_err());
    }
}

/// Speed on a real tree (read-only): `cargo test --release fuzzy_bench -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore]
fn fuzzy_bench() {
    for (root, disk) in [("~", false), ("/", true)] {
        let fz = Fuzzy::default();
        let t0 = Instant::now();
        let id = fz.open(root, false, false, disk, vec![]).unwrap();
        let first = fz.query(id, "", 50).unwrap();
        let t_first = t0.elapsed();
        let mut p = first;
        while p.scanning {
            p = fz.query(id, "", 50).unwrap();
        }
        let t_all = t0.elapsed();
        let t1 = Instant::now();
        let mut last = None;
        for q in ["q", "qo", "qom", "qomm", "qommrs"] {
            last = Some(fz.query(id, q, 200).unwrap());
        }
        let last = last.unwrap();
        println!(
            "{root} disk={disk}: {} names in {:?} (first page {:?}); 5 keystrokes {:?}; 'qommrs' → {} matches, top {:?}",
            p.total, t_all, t_first, t1.elapsed(), last.matched, last.hits.first().map(|h| &h.text)
        );
        // Wildcard terms scan every (fuzzy-matched) name.
        for q in ["*.wav", "*.wav kick", "*a*", "!*.rs"] {
            let t = Instant::now();
            let r = fz.query(id, q, 200).unwrap();
            println!("  {q:?}: {} matches in {:?}", r.matched, t.elapsed());
        }
    }
}
