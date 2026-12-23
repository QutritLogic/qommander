// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Scenario tests for copy and move: a job is stopped at every point where the engine checks
//! for Cancel, one run per point, then run again; after each step what must always hold is
//! checked against a snapshot of the original tree:
//!
//! - nothing is lost: every file and link is in the source or at the destination, unchanged;
//! - nothing half-written or foreign is at the destination (no partial files, no leftovers);
//! - a copy never changes its source;
//! - running the same job again finishes it: the destination equals the original (with the
//!   files' dates), and after a move the source is gone.
//!
//! Trees (see testtree.rs) live in RAM, so the hundreds of runs neither take long nor wear a disk.

use super::*;
use crate::testtree::*;
use std::collections::BTreeMap;
use std::fs;

/// How the files are given to the job: the tree's folder itself, or everything in it
/// selected (as with Ctrl+A), each going into the destination folder.
#[derive(Clone, Copy, Debug)]
enum Shape {
    Folder,
    Contents,
}

struct Case {
    src: PathBuf,
    dst: PathBuf,
    /// Where the tree's contents end up.
    out: PathBuf,
    shape: Shape,
}

impl Case {
    fn new(name: &str, shape: Shape, cross_fs: bool, seed: u64) -> Case {
        let src = scratch(&format!("{name}-src"), false).join("tree");
        let dst = scratch(&format!("{name}-dst"), cross_fs);
        make_tree(&src, seed, 12);
        let out = match shape {
            Shape::Folder => dst.join("tree"),
            Shape::Contents => dst.clone(),
        };
        Case { src, dst, out, shape }
    }

    fn work(&self) -> Vec<(PathBuf, Option<PathBuf>)> {
        match self.shape {
            // Gone when a move finished before it was stopped: nothing left to select.
            Shape::Folder if !self.src.exists() => Vec::new(),
            Shape::Folder => vec![(self.src.clone(), None)],
            Shape::Contents => {
                let mut items: Vec<PathBuf> = fs::read_dir(&self.src).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default();
                items.sort();
                items.into_iter().map(|p| (p, None)).collect()
            }
        }
    }

    /// Runs the job, stopped at the `trip`-th Cancel check (0: not stopped). Returns how many
    /// checks it made.
    fn run(&self, op: Op, conflict: Conflict, verify: Option<Algo>, trip: u64) -> u64 {
        let mut t = Transfer::new(1, op, conflict, verify, Arc::new(Control::default()), Box::new(|_| {}));
        t.retry_delay = Duration::from_millis(1);
        t.trip.set(trip);
        t.run(self.work(), self.dst.clone());
        assert!(
            trip > 0 || t.failed.is_empty(),
            "{op:?} {conflict:?} of {:?}: {} failed: {:?}",
            self.src,
            t.failed.len(),
            t.failed.iter().map(|f| format!("{} -> {}: {}", f.src, f.dst, f.error.as_deref().unwrap_or(""))).collect::<Vec<_>>()
        );
        t.checks.get()
    }

    fn cleanup(&self) {
        remove_tree(self.src.parent().unwrap());
        remove_tree(&self.dst);
    }
}

/// What a stopped copy may leave: the source as it was, and at the destination only complete
/// files and links of the original (and its folders).
/// A hidden part file (see transfer::part_path) may stay when the destination itself failed
/// (an unplugged drive can't have it removed); it is never taken for the real file, and the
/// next run replaces it. A finished job leaves none (check_finished compares everything).
fn is_part(p: &Path) -> bool {
    p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n.ends_with(".qommander-part") || n.ends_with(".qommander-src")
    })
}

fn check_copy_stopped(case: &Case, orig: &Tree, what: &str) {
    assert_same(&snapshot(&case.src), orig, &format!("{what}: the source changed"));
    for (p, node) in snapshot(&case.out).into_iter().filter(|(p, _)| !is_part(p)) {
        assert_eq!(orig.get(&p), Some(&node), "{what}: {} at the destination is not the original's", p.display());
    }
}

/// What a stopped move may leave: every file and link of the original in the source or at the
/// destination (or both), unchanged, and nothing else in either.
fn check_move_stopped(case: &Case, orig: &Tree, what: &str) {
    let (s, d) = (snapshot(&case.src), snapshot(&case.out));
    let d: Tree = d.into_iter().filter(|(p, _)| !is_part(p)).collect();
    for (p, node) in s.iter().chain(&d) {
        assert_eq!(orig.get(p), Some(node), "{what}: {} is not the original's", p.display());
    }
    for (p, node) in orig {
        if *node != Node::Dir {
            assert!(s.contains_key(p) || d.contains_key(p), "{what}: {} was lost", p.display());
        }
    }
}

fn check_finished(case: &Case, op: Op, orig: &Tree, dates: &BTreeMap<PathBuf, SystemTime>, what: &str) {
    assert_same(&snapshot(&case.out), orig, &format!("{what}: the destination isn't the original"));
    assert_eq!(&mtimes(&case.out), dates, "{what}: the files' dates weren't kept");
    match op {
        Op::Copy => assert_same(&snapshot(&case.src), orig, &format!("{what}: the source changed")),
        Op::Move => match case.shape {
            Shape::Folder => assert!(!case.src.exists(), "{what}: the moved folder is still there"),
            Shape::Contents => assert!(snapshot(&case.src).is_empty(), "{what}: files were left behind: {:?}", snapshot(&case.src).keys().collect::<Vec<_>>()),
        },
    }
}

const AGAIN: [Conflict; 4] = [Conflict::Older, Conflict::Skip, Conflict::Resume, Conflict::Overwrite];

/// Stops the job at every Cancel check in turn and runs it again, with each of the conflict
/// choices that make sense for a second run (Keep both would duplicate on purpose).
fn sweep(name: &str, op: Op, shape: Shape, cross_fs: bool, verify: Option<Algo>) {
    let case = Case::new(name, shape, cross_fs, 7);
    let orig = snapshot(&case.src);
    let dates = mtimes(&case.src);
    let total = case.run(op, Conflict::Older, verify, 0);
    check_finished(&case, op, &orig, &dates, &format!("{name}: an uninterrupted run"));
    case.cleanup();
    assert!(total > 20, "{name}: only {total} Cancel checks");
    for n in 1..=total {
        let case = Case::new(name, shape, cross_fs, 7);
        let dates = mtimes(&case.src);
        let what = format!("{name}: stopped at check {n} of {total}");
        case.run(op, Conflict::Older, verify, n);
        match op {
            Op::Copy => check_copy_stopped(&case, &orig, &what),
            Op::Move => check_move_stopped(&case, &orig, &what),
        }
        let again = AGAIN[n as usize % AGAIN.len()];
        eprintln!("{what}, then again with {again:?}");
        case.run(op, again, verify, 0);
        check_finished(&case, op, &orig, &dates, &format!("{what}, then again with {again:?}"));
        case.cleanup();
    }
}

#[test]
fn copy_stopped_anywhere_then_again() {
    sweep("copy-folder", Op::Copy, Shape::Folder, true, None);
    sweep("copy-contents", Op::Copy, Shape::Contents, true, None);
}

#[test]
fn verified_copy_stopped_anywhere_then_again() {
    sweep("copy-verified", Op::Copy, Shape::Folder, true, Some(Algo::Xxh3));
}

#[test]
fn move_between_drives_stopped_anywhere_then_again() {
    sweep("move-folder", Op::Move, Shape::Folder, true, None);
    sweep("move-contents", Op::Move, Shape::Contents, true, None);
}

#[test]
fn verified_move_stopped_anywhere_then_again() {
    sweep("move-verified", Op::Move, Shape::Contents, true, Some(Algo::Xxh3));
}

#[test]
fn move_on_one_drive_stopped_anywhere_then_again() {
    // A rename, unless it merges into a folder that is already there (the second run).
    sweep("move-same", Op::Move, Shape::Contents, false, None);
}

/// A move after a copy that was stopped anywhere: the state a move leaves when the computer
/// crashes or loses power partway (files in both places, no clean-up ran), and the one you get
/// by starting a copy and deciding to move instead. The move must finish and empty the source:
/// the files already there are the same.
#[test]
fn move_after_a_stopped_copy_or_a_crash() {
    for (name, cross_fs) in [("crash-drives", true), ("crash-same", false)] {
        let case = Case::new(name, Shape::Contents, cross_fs, 7);
        let total = case.run(Op::Copy, Conflict::Older, None, 0);
        case.cleanup();
        for n in 1..=total {
            let case = Case::new(name, Shape::Contents, cross_fs, 7);
            let (orig, dates) = (snapshot(&case.src), mtimes(&case.src));
            let what = format!("{name}: copy stopped at check {n} of {total}, then a move");
            case.run(Op::Copy, Conflict::Older, None, n);
            case.run(Op::Move, AGAIN[n as usize % 2], None, 0);
            check_finished(&case, Op::Move, &orig, &dates, &what);
            case.cleanup();
        }
    }
}

/// Stopped twice before the run that finishes, at pseudo-random points.
#[test]
fn stopped_twice_then_again() {
    let mut rng = Rng(99);
    for op in [Op::Copy, Op::Move] {
        for round in 0..25 {
            let case = Case::new("twice", Shape::Contents, true, 7);
            let orig = snapshot(&case.src);
            let dates = mtimes(&case.src);
            let what = format!("{op:?} round {round}");
            let total = case.run(op, Conflict::Older, None, 1 + rng.below(150));
            let _ = total;
            case.run(op, AGAIN[rng.below(4) as usize], None, 1 + rng.below(150));
            match op {
                Op::Copy => check_copy_stopped(&case, &orig, &what),
                Op::Move => check_move_stopped(&case, &orig, &what),
            }
            case.run(op, Conflict::Older, None, 0);
            check_finished(&case, op, &orig, &dates, &what);
            case.cleanup();
        }
    }
}

// ── things going wrong ──────────────────────────────────────────────────────
//
// Errors are injected with vfs::fault: the n-th file operation of some kinds, on the source or
// on the destination, fails with an OS error, once or from then on. Swept over every n. On
// top of "nothing lost, nothing half-written", a job must either finish completely or report
// a failure: it may never end looking done while something wasn't.

use crate::vfs::fault::{self, Op as F};

const SOURCE_OPS: [F; 6] = [F::Stat, F::ReadDir, F::Open, F::Read, F::Remove, F::Rename];
const DEST_OPS: [F; 7] = [F::Stat, F::ReadDir, F::Create, F::Write, F::Mkdir, F::Remove, F::Rename];

impl Case {
    /// Runs the job with a fault plan for `ops` under `under` (`at` 0: just count them).
    /// Returns how many matching operations there were and what the job reported as failed.
    fn run_faulty(&self, op: Op, ops: &[F], under: &Path, at: u64, times: u64, errno: i32) -> (u64, Vec<String>) {
        let mut t = Transfer::new(1, op, Conflict::Older, None, Arc::new(Control::default()), Box::new(|_| {}));
        t.retry_delay = Duration::from_millis(1);
        fault::set(Some(fault::Plan { ops: ops.to_vec(), under: under.to_path_buf(), at, times, errno, seen: 0, failed: 0 }));
        t.run(self.work(), self.dst.clone());
        let plan = fault::set(None).unwrap();
        (plan.seen, t.failures())
    }

    /// Whether the job is complete: everything at the destination, and a move's source gone.
    fn complete(&self, op: Op, orig: &Tree) -> bool {
        snapshot(&self.out) == *orig
            && match op {
                Op::Copy => true,
                Op::Move => snapshot(&self.src).is_empty(),
            }
    }
}

/// Sweeps a fault over every matching operation of a copy and of a move.
fn fault_sweep(name: &str, side_is_source: bool, ops: &[F], times: u64, errno: i32, must_finish: bool) {
    for op in [Op::Copy, Op::Move] {
        let case = Case::new(name, Shape::Contents, true, 7);
        let under = if side_is_source { case.src.clone() } else { case.dst.clone() };
        let (total, failed) = case.run_faulty(op, ops, &under, 0, 0, errno);
        assert!(failed.is_empty() && total > 10, "{name} {op:?}: {total} operations, {failed:?}");
        case.cleanup();
        for n in 1..=total {
            let case = Case::new(name, Shape::Contents, true, 7);
            let (orig, dates) = (snapshot(&case.src), mtimes(&case.src));
            let under = if side_is_source { case.src.clone() } else { case.dst.clone() };
            let what = format!("{name} {op:?}: error {errno} at operation {n} of {total}");
            let (_, failed) = case.run_faulty(op, ops, &under, n, times, errno);
            match op {
                Op::Copy => check_copy_stopped(&case, &orig, &what),
                Op::Move => check_move_stopped(&case, &orig, &what),
            }
            if must_finish {
                assert!(failed.is_empty() && case.complete(op, &orig), "{what}: should have been absorbed, {failed:?}");
            } else {
                assert!(!failed.is_empty() || case.complete(op, &orig), "{what}: ended looking done, but isn't");
            }
            // Plugged back in, room made: running it again finishes it.
            case.run(op, Conflict::Older, None, 0);
            check_finished(&case, op, &orig, &dates, &format!("{what}, then again"));
            case.cleanup();
        }
    }
}

#[test]
fn source_drive_unplugged_anywhere() {
    fault_sweep("unplug-src", true, &SOURCE_OPS, u64::MAX, libc::EIO, false);
}

#[test]
fn destination_drive_unplugged_anywhere() {
    fault_sweep("unplug-dst", false, &DEST_OPS, u64::MAX, libc::EIO, false);
}

#[test]
fn destination_full_anywhere() {
    fault_sweep("full-dst", false, &[F::Create, F::Write, F::Mkdir], u64::MAX, libc::ENOSPC, false);
}

/// One read or write error is retried away: the job finishes as if nothing happened.
#[test]
fn one_glitch_anywhere_is_retried() {
    fault_sweep("glitch-src", true, &[F::Open, F::Read], 1, libc::EIO, true);
    fault_sweep("glitch-dst", false, &[F::Create, F::Write], 1, libc::EIO, true);
}

/// EINTR ("a signal arrived, try again") from a read is not a Cancel: on FUSE drives such as
/// NTFS through ntfs-3g a read can fail with it when the process gets a signal.
#[test]
fn interrupted_system_calls_are_not_a_cancel() {
    fault_sweep("eintr-src", true, &[F::Read], 1, libc::EINTR, true);
    fault_sweep("eintr-dst", false, &[F::Write], 1, libc::EINTR, true);
}

fn chmod(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

/// Real permission problems, no injection: what can't be done is listed, the rest is done,
/// nothing that didn't arrive is removed, and after fixing the permissions a second run
/// finishes the job.
#[test]
fn permission_problems_are_reported_and_the_rest_is_done() {
    if unsafe { libc::geteuid() } == 0 {
        return; // root reads and writes everything
    }
    for op in [Op::Copy, Op::Move] {
        // An unreadable file and an unreadable folder in the source.
        let case = Case::new("perm-src", Shape::Contents, true, 7);
        let (orig, dates) = (snapshot(&case.src), mtimes(&case.src));
        chmod(&case.src.join("a/b/big.bin"), 0o000);
        chmod(&case.src.join("åäö"), 0o000);
        let (_, failed) = case.run_faulty(op, &[], &case.src, 0, 0, 0);
        chmod(&case.src.join("a/b/big.bin"), 0o644);
        chmod(&case.src.join("åäö"), 0o755);
        let what = format!("{op:?} with unreadable source items");
        assert!(failed.iter().any(|f| f.contains("big.bin")) && failed.iter().any(|f| f.contains("åäö")), "{what}: {failed:?}");
        match op {
            Op::Copy => check_copy_stopped(&case, &orig, &what),
            Op::Move => check_move_stopped(&case, &orig, &what),
        }
        assert!(snapshot(&case.src).contains_key(Path::new("a/b/big.bin")), "{what}: the unreadable file must stay");
        case.run(op, Conflict::Older, None, 0);
        check_finished(&case, op, &orig, &dates, &format!("{what}, then again"));
        case.cleanup();

        // A read-only folder at the destination, merged into.
        let case = Case::new("perm-dst", Shape::Contents, true, 7);
        let (orig, dates) = (snapshot(&case.src), mtimes(&case.src));
        fs::create_dir_all(case.dst.join("a/b")).unwrap();
        chmod(&case.dst.join("a/b"), 0o555);
        let (_, failed) = case.run_faulty(op, &[], &case.dst, 0, 0, 0);
        chmod(&case.dst.join("a/b"), 0o755);
        let what = format!("{op:?} into a read-only folder");
        // A copy tries each file; a move leaves the folder alone, to be moved whole later.
        match op {
            Op::Copy => assert!(failed.iter().any(|f| f.contains("big.bin")), "{what}: {failed:?}"),
            Op::Move => assert!(failed.iter().any(|f| f.ends_with("a/b: the destination folder is read-only")), "{what}: {failed:?}"),
        }
        match op {
            Op::Copy => check_copy_stopped(&case, &orig, &what),
            Op::Move => check_move_stopped(&case, &orig, &what),
        }
        case.run(op, Conflict::Older, None, 0);
        check_finished(&case, op, &orig, &dates, &format!("{what}, then again"));
        case.cleanup();
    }

    // Moving out of a read-only folder: what was copied couldn't be removed, so it isn't
    // copied. That must be reported (it once ended as "Moved"), and the originals stay.
    let case = Case::new("perm-ro-src", Shape::Contents, true, 7);
    let orig = snapshot(&case.src);
    chmod(&case.src.join("a/b"), 0o555);
    let (_, failed) = case.run_faulty(Op::Move, &[], &case.src, 0, 0, 0);
    chmod(&case.src.join("a/b"), 0o755);
    assert!(failed.iter().any(|f| f.ends_with("the folder \u{201c}b\u{201d} is read-only")), "moving out of a read-only folder: {failed:?}");
    check_move_stopped(&case, &orig, "moving out of a read-only folder");
    assert!(snapshot(&case.src).contains_key(Path::new("a/b/big.bin")));
    case.cleanup();
}

/// Overwrite keeps the file it replaces until the replacement is complete: a failed or
/// cancelled replacement leaves the old one as it was (once it was deleted up front).
#[test]
fn a_failed_overwrite_keeps_the_old_file() {
    let src = scratch("keepold-src", false);
    let dst = scratch("keepold-dst", true);
    fs::write(src.join("f"), vec![7u8; 300_000]).unwrap();
    fs::write(dst.join("f"), b"the old version").unwrap();
    for (errno, trip) in [(libc::ENOSPC, 0), (0, 3)] {
        let mut t = Transfer::new(1, Op::Copy, Conflict::Overwrite, None, Arc::new(Control::default()), Box::new(|_| {}));
        t.retry_delay = Duration::from_millis(1);
        t.trip.set(trip);
        if errno != 0 {
            fault::set(Some(fault::Plan { ops: vec![F::Write], under: dst.clone(), at: 2, times: u64::MAX, errno, seen: 0, failed: 0 }));
        }
        t.run(vec![(src.join("f"), None)], dst.clone());
        fault::set(None);
        assert_eq!(fs::read(dst.join("f")).unwrap(), b"the old version", "errno {errno} / stopped at {trip}");
        assert_eq!(names_of(&dst), vec!["f".to_string()], "errno {errno} / stopped at {trip}: leftovers");
    }
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

fn names_of(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}
