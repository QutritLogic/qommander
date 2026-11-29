// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Test trees shared by the scenario tests (transfer, archives): a seeded tree with what has
//! tripped file managers up, snapshots to compare trees by, and scratch folders on RAM disks:
//! /dev/shm, and $XDG_RUNTIME_DIR as a second filesystem for moves between drives.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
}

pub type Tree = BTreeMap<PathBuf, Node>;

/// Everything below `root` (not `root` itself), by path relative to it. Links aren't followed.
pub fn snapshot(root: &Path) -> Tree {
    let mut tree = Tree::new();
    if !root.exists() {
        return tree;
    }
    for e in walkdir::WalkDir::new(root).min_depth(1).follow_links(false) {
        let e = e.unwrap();
        let rel = e.path().strip_prefix(root).unwrap().to_path_buf();
        let node = if e.path_is_symlink() {
            Node::Link(fs::read_link(e.path()).unwrap())
        } else if e.file_type().is_dir() {
            Node::Dir
        } else {
            Node::File(fs::read(e.path()).unwrap())
        };
        tree.insert(rel, node);
    }
    tree
}

pub fn mtimes(root: &Path) -> BTreeMap<PathBuf, SystemTime> {
    snapshot(root)
        .into_iter()
        .filter(|(_, n)| matches!(n, Node::File(_)))
        .map(|(p, _)| (p.clone(), fs::metadata(root.join(&p)).unwrap().modified().unwrap()))
        .collect()
}

/// xorshift64*: repeatable trees without a dependency.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// A tree with what has tripped file managers up: nesting, empty folders, empty files, files
/// that take several reads (the test buffer is 64 KB), odd names, and links (relative,
/// dangling, to a folder). Plus `extra` files of random sizes in random places.
pub fn make_tree(root: &Path, seed: u64, extra: usize) {
    let mut rng = Rng(seed | 1);
    let dirs = ["a", "a/b", "a/b/c", "a/empty", "d e", "åäö"];
    for d in dirs {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    let mut file = |rel: &str, len: usize| fs::write(root.join(rel), rng.bytes(len)).unwrap();
    file("a/b/c/deep.txt", 900);
    file("a/b/big.bin", 200_000);
    file("zero", 0);
    file("d e/spaces in name.txt", 10);
    file("it's \"quoted\".txt", 20);
    file("-leading-dash", 30);
    file("åäö/ünïcödé.txt", 40);
    file("new\nline", 50);
    file("exactly-64k", 64 << 10);
    symlink("b/c/deep.txt", root.join("a/link-to-deep")).unwrap();
    symlink("nowhere", root.join("dangling")).unwrap();
    symlink("a", root.join("dirlink")).unwrap();
    for i in 0..extra {
        let dir = dirs[rng.below(dirs.len() as u64) as usize];
        let len = match rng.below(4) {
            0 => 0,
            1 => rng.below(100) as usize,
            2 => rng.below(10_000) as usize,
            _ => rng.below(150_000) as usize,
        };
        fs::write(root.join(dir).join(format!("f{i}")), rng.bytes(len)).unwrap();
    }
}

/// A fresh folder on a RAM disk: /dev/shm, or the runtime dir (another filesystem) for `other`.
pub fn scratch(name: &str, other: bool) -> PathBuf {
    let base = if other { std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) } else { Some(PathBuf::from("/dev/shm")) }
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    // Folders of earlier test runs that failed (a failing test skips its clean-up).
    for e in fs::read_dir(&base).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let pid = n.strip_prefix("qommander-scenario-").and_then(|r| r.rsplit('-').next()).and_then(|p| p.parse::<u32>().ok());
        if pid.is_some_and(|pid| pid != std::process::id() && !Path::new(&format!("/proc/{pid}")).exists()) {
            remove_tree(&e.path());
        }
    }
    let p = base.join(format!("qommander-scenario-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}


/// Asserts two trees are equal, naming only the paths that differ (not the files' bytes).
#[track_caller]
pub fn assert_same(got: &Tree, want: &Tree, what: &str) {
    if got == want {
        return;
    }
    let kind = |n: &Node| match n {
        Node::Dir => "folder".to_string(),
        Node::File(b) => format!("file of {} bytes", b.len()),
        Node::Link(t) => format!("link to {}", t.display()),
    };
    let mut diffs = Vec::new();
    for (p, n) in want {
        match got.get(p) {
            None => diffs.push(format!("missing {:?} ({})", p, kind(n))),
            Some(g) if g != n => diffs.push(format!("{:?}: {} instead of {}", p, kind(g), kind(n))),
            _ => {}
        }
    }
    for (p, n) in got {
        if !want.contains_key(p) {
            diffs.push(format!("extra {:?} ({})", p, kind(n)));
        }
    }
    panic!("{what}:\n  {}", diffs.join("\n  "));
}

/// Removes a test tree, making its folders writable first (tests make some read-only).
pub fn remove_tree(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for e in walkdir::WalkDir::new(p).into_iter().flatten().filter(|e| e.file_type().is_dir()) {
        let _ = fs::set_permissions(e.path(), fs::Permissions::from_mode(0o755));
    }
    let _ = fs::remove_dir_all(p);
}
