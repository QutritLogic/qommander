// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Guards for big trees and slow drives: a job of 100 000 files on a USB drive must not walk
//! the source more often than it has to (each walk takes minutes there), must keep showing
//! progress while it works, and must stop soon after Cancel.
//!
//! vfs::fault::watch counts every thread's file operations under a folder, and pauses in each,
//! so a small tree in RAM behaves like a big one on a slow drive.

use super::*;
use crate::testtree::*;
use crate::vfs::fault;
use std::fs;
use std::sync::Mutex;

/// `folders` folders of 5 subfolders of `files` small files each.
fn wide_tree(root: &Path, folders: usize, files: usize) -> u64 {
    for d in 0..folders {
        for e in 0..5 {
            let dir = root.join(format!("d{d}/e{e}"));
            fs::create_dir_all(&dir).unwrap();
            for f in 0..files {
                fs::write(dir.join(format!("f{f}")), [d as u8, e, f as u8]).unwrap();
            }
        }
    }
    (folders * 5 * files) as u64
}

struct Event {
    at: Instant,
    state: &'static str,
    total_files: u64,
    done_files: u64,
}

type Events = Arc<Mutex<Vec<Event>>>;

fn transfer(op: Op, conflict: Conflict, ctl: Arc<Control>) -> (Transfer, Events) {
    let events: Events = Arc::default();
    let sink = events.clone();
    let mut t = Transfer::new(1, op, conflict, None, ctl, Box::new(move |p: &Progress| {
        sink.lock().unwrap().push(Event { at: Instant::now(), state: p.state, total_files: p.total_files, done_files: p.done_files });
    }));
    t.retry_delay = Duration::from_millis(1);
    (t, events)
}

/// The most times one source folder was listed, and the details looked up per entry.
fn walks(w: &fault::Watch, entries: u64) -> (u32, f64) {
    let most = w.listed.lock().unwrap().values().copied().max().unwrap_or(0);
    (most, w.stats.load(Relaxed) as f64 / entries as f64)
}

/// Each kind of job lists every source folder only as often as it has to: once to count,
/// once to copy, and for a move between drives once more to remove the originals. A second
/// silent walk of a big tree (as the free-space check did when the target folder existed)
/// costs minutes on a USB drive.
#[test]
fn source_folders_are_listed_no_more_than_needed() {
    let src_root = scratch("walks-src", false);
    let src = src_root.join("tree");
    let entries = wide_tree(&src, 6, 8) + 6 * 6;
    // (what, op, destination on another drive, target there already, most listings allowed)
    let cases = [
        ("copy", Op::Copy, true, false, 2),
        ("copy again into the existing folder", Op::Copy, true, true, 2),
        ("move between drives", Op::Move, true, false, 3),
        ("move again into the existing folder", Op::Move, true, true, 3),
        ("move on one drive", Op::Move, false, false, 1),
    ];
    for (what, op, cross, existing, allowed) in cases {
        let _ = fs::remove_dir_all(&src);
        wide_tree(&src, 6, 8);
        let dst = scratch("walks-dst", cross);
        if existing {
            let (mut t, _) = transfer(Op::Copy, Conflict::Overwrite, Arc::default());
            t.run(vec![(src.clone(), None)], dst.clone());
        }
        let watch = fault::watch(&src, Duration::ZERO);
        let (mut t, _) = transfer(op, Conflict::Older, Arc::default());
        t.run(vec![(src.clone(), None)], dst.clone());
        assert!(t.failures().is_empty(), "{what}: {:?}", t.failures());
        let (most, stats) = walks(&watch.0, entries);
        eprintln!("{what}: each folder listed at most {most} times, {stats:.1} lookups per entry");
        assert!(most <= allowed, "{what}: a source folder was listed {most} times (at most {allowed} needed)");
        assert!(stats <= allowed as f64 + 1.0, "{what}: {stats:.1} lookups per source entry");
        remove_tree(&dst);
    }
    remove_tree(&src_root);
}

/// The longest time without a progress event, and when it started.
fn longest_quiet(events: &[Event], start: Instant, end: Instant) -> (Duration, Duration) {
    let mut times: Vec<Instant> = vec![start];
    times.extend(events.iter().map(|e| e.at));
    times.push(end);
    times.windows(2).map(|w| (w[1] - w[0], w[0] - start)).max().unwrap()
}

/// What the slow-drive tests do: a tree whose every file operation on the source takes 1 ms.
struct Slow {
    root: PathBuf,
    src: PathBuf,
    dst: PathBuf,
    files: u64,
    _watch: fault::Watching,
}

impl Slow {
    fn new(name: &str, cross: bool, existing: bool) -> Slow {
        let root = scratch(&format!("{name}-src"), false);
        let src = root.join("tree");
        let files = wide_tree(&src, 6, 10);
        let dst = scratch(&format!("{name}-dst"), cross);
        if existing {
            fs::create_dir_all(dst.join("tree/d0/e0")).unwrap();
            fs::write(dst.join("tree/d0/e0/f0"), b"old").unwrap();
        }
        let _watch = fault::watch(&src, Duration::from_millis(1));
        Slow { root, src, dst, files, _watch }
    }

    /// Runs the job, cancelled after `cancel_after` if given. Returns the events, when the job
    /// started and ended, and when Cancel was pressed.
    fn run(&self, op: Op, cancel_after: Option<Duration>) -> (Vec<Event>, Instant, Instant, Option<Instant>) {
        let ctl = Arc::new(Control::default());
        let (mut t, events) = transfer(op, Conflict::Older, ctl.clone());
        let start = Instant::now();
        let pressed = std::thread::scope(|s| {
            let presser = s.spawn(|| {
                cancel_after.map(|after| {
                    std::thread::sleep(after);
                    ctl.cancel();
                    Instant::now()
                })
            });
            t.run(vec![(self.src.clone(), None)], self.dst.clone());
            presser.join().unwrap()
        });
        let end = Instant::now();
        let events = std::mem::take(&mut *events.lock().unwrap());
        (events, start, end, pressed)
    }
}

impl Drop for Slow {
    fn drop(&mut self) {
        remove_tree(&self.root);
        remove_tree(&self.dst);
    }
}

/// Never more than this without news while a job works (events come at most every 100 ms).
const QUIET_MAX: Duration = Duration::from_millis(300);

/// On a slow drive a job keeps telling what it does, in every phase: counting (with the count
/// growing), checking free space, copying, removing the originals of a move; the window
/// mustn't look hung for minutes.
#[test]
fn a_slow_drive_never_looks_hung() {
    for (what, op, cross, existing) in [
        ("copy", Op::Copy, true, false),
        ("copy into an existing folder", Op::Copy, true, true),
        ("move between drives", Op::Move, true, false),
        ("move into an existing folder", Op::Move, true, true),
    ] {
        let slow = Slow::new("quiet", cross, existing);
        let (events, start, end, _) = slow.run(op, None);
        let (quiet, from) = longest_quiet(&events, start, end);
        eprintln!("{what}: {:.1} s, longest quiet {} ms from {:.2} s", (end - start).as_secs_f64(), quiet.as_millis(), from.as_secs_f64());
        assert!(quiet <= QUIET_MAX, "{what}: no progress for {} ms, from {:.2} s on", quiet.as_millis(), from.as_secs_f64());
        assert_eq!(events.last().map(|e| (e.state, e.done_files)), Some(("done", slow.files)), "{what}");
    }
}

/// Counting a big tree shows the count as it grows, not just at the end.
#[test]
fn the_count_grows_on_screen() {
    let root = scratch("count", false);
    let files = wide_tree(&root.join("tree"), 20, 10);
    let _watch = fault::watch(&root, Duration::from_millis(2));
    let (mut t, events) = transfer(Op::Copy, Conflict::Older, Arc::default());
    t.measure(&[(root.join("tree"), None)]);
    let counts: Vec<u64> = events.lock().unwrap().iter().filter(|e| e.state == "scanning").map(|e| e.total_files).collect();
    eprintln!("counts shown: {counts:?}");
    assert!(counts.iter().filter(|&&n| n > 0 && n < files).count() >= 2, "the count didn't grow on screen: {counts:?}");
    assert_eq!(t.total_files, files);
    remove_tree(&root);
}

/// Cancel takes effect soon in every phase, also on a slow drive: while counting, checking
/// free space, copying. A cancelled move then still removes the originals of what arrived
/// (so moving again has only the rest to do), showing progress while it does.
#[test]
fn cancel_is_quick_on_a_slow_drive() {
    for (what, op, existing) in [("copy", Op::Copy, false), ("copy into an existing folder", Op::Copy, true), ("move", Op::Move, true)] {
        let full = {
            let slow = Slow::new("cancel", true, existing);
            let (_, start, end, _) = slow.run(op, None);
            end - start
        };
        // While counting, then a third of the way in, two thirds, nearly done.
        for after in [Duration::from_millis(40), full * 3 / 10, full * 6 / 10, full * 9 / 10] {
            let slow = Slow::new("cancel", true, existing);
            let (events, start, end, pressed) = slow.run(op, Some(after));
            let pressed = pressed.unwrap();
            let state = events.last().map(|e| e.state);
            if end < pressed {
                continue; // It finished first.
            }
            let took = end - pressed;
            eprintln!("{what}: cancelled at {:.2} s of {:.2} s, stopped {} ms later", after.as_secs_f64(), full.as_secs_f64(), took.as_millis());
            assert_eq!(state, Some("cancelled"), "{what}, cancelled at {:.2} s", after.as_secs_f64());
            match op {
                Op::Copy => assert!(took <= QUIET_MAX, "{what}: cancelled at {:.2} s, stopped only {} ms later", after.as_secs_f64(), took.as_millis()),
                Op::Move => {
                    let (quiet, from) = longest_quiet(&events, start, end);
                    assert!(quiet <= QUIET_MAX, "{what}, cancelled at {:.2} s: no progress for {} ms from {:.2} s", after.as_secs_f64(), quiet.as_millis(), from.as_secs_f64());
                }
            }
        }
    }
}

/// What a job has written but the drive may not have yet stays within a few MB (Linux would
/// hold gigabytes, and then make the copy wait for minutes), and is all there at the end.
#[test]
fn written_data_goes_on_to_the_drive_as_it_goes() {
    let root = scratch("behind", false);
    let mut wb = crate::vfs::WriteBehind::default();
    let mut most = (0, 0);
    let data = vec![5u8; 300_000];
    for i in 0..2_000 {
        let mut out = Fs::Local.open_write(&root.join(format!("f{i}")), 0).unwrap();
        for _ in 0..if i % 100 == 0 { 100 } else { 1 } {
            std::io::Write::write_all(&mut out, &data).unwrap();
            out.pace(&mut wb);
        }
        out.finish(0o644, SystemTime::now(), false, Some(&mut wb)).unwrap();
        let now = wb.under_way();
        most = (most.0.max(now.0), most.1.max(now.1));
    }
    eprintln!("most under way: {} files, {} MB", most.0, most.1 >> 20);
    assert!(most.0 <= 256 && most.1 <= 16 << 20, "{most:?}");
    assert!(most.1 > 0, "nothing was paced");
    wb.settle();
    assert_eq!(wb.under_way(), (0, 0));
    remove_tree(&root);
}

/// Not run by default: compares copying with and without WriteBehind on a real drive, named by
/// QOMMANDER_BENCH_DIR (e.g. /var/tmp); time until done, until on the drive, and the most
/// data held in memory meanwhile.
/// `QOMMANDER_BENCH_DIR=/var/tmp cargo test --release write_behind_bench -- --ignored --nocapture`
#[test]
#[ignore]
fn write_behind_bench() {
    let Some(base) = std::env::var_os("QOMMANDER_BENCH_DIR").map(PathBuf::from) else { return };
    let root = base.join(format!("qommander-bench-{}", std::process::id()));
    let src = root.join("src");
    fs::create_dir_all(src.join("small")).unwrap();
    let mut rng = Rng(42);
    let block = rng.bytes(1 << 20);
    let mut big = fs::File::create(src.join("big.bin")).unwrap();
    for _ in 0..2048 {
        std::io::Write::write_all(&mut big, &block).unwrap();
    }
    for i in 0..20_000 {
        let len = 4096 + rng.below(60_000) as usize;
        fs::write(src.join(format!("small/{:02}/f{i}", i % 50)).parent().map(|d| { fs::create_dir_all(d).unwrap(); d.join(format!("f{i}")) }).unwrap(), &block[..len]).unwrap();
    }
    let sync = || unsafe { libc::sync() };
    sync();
    let dirty = || -> u64 {
        fs::read_to_string("/proc/meminfo").unwrap().lines().filter(|l| l.starts_with("Dirty:") || l.starts_with("Writeback:"))
            .map(|l| l.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024).sum()
    };
    for round in 0..2 {
        for paced in [false, true] {
            for part in ["big.bin", "small"] {
                let dst = root.join("dst");
                let _ = fs::remove_dir_all(&dst);
                fs::create_dir_all(&dst).unwrap();
                sync();
                let (mut t, _) = transfer(Op::Copy, Conflict::Overwrite, Arc::default());
                t.behind.off = !paced;
                let done = std::sync::atomic::AtomicBool::new(false);
                let start = Instant::now();
                let (took, most) = std::thread::scope(|s| {
                    let watcher = s.spawn(|| {
                        let mut most = 0;
                        while !done.load(Relaxed) {
                            most = most.max(dirty());
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        most
                    });
                    t.run(vec![(src.join(part), None)], dst.clone());
                    let took = start.elapsed();
                    done.store(true, Relaxed);
                    (took, watcher.join().unwrap())
                });
                sync();
                let on_disk = start.elapsed();
                eprintln!("round {round} {part:8} {}: done {:5.2} s, on the drive {:5.2} s, most in memory {most} MB",
                    if paced { "paced  " } else { "unpaced" }, took.as_secs_f64(), on_disk.as_secs_f64());
            }
        }
    }
    let _ = fs::remove_dir_all(&root);
}
