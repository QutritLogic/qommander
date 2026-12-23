// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Scenario tests for packing and unpacking, in every format, on the test tree of testtree.rs:
//!
//! - a pack stopped at any point leaves no archive (and no .part file), the files untouched;
//! - what we pack unpacks to the original, with our code and with the system's tar, unzip and
//!   7z; and what those tools pack, we unpack to the original;
//! - an unpack job stopped at any point leaves only complete files of the archive at the
//!   destination and no scratch folder, and running it again finishes it;
//! - hostile archives (../ and absolute names, writing through a link) write nothing outside.

use super::*;
use crate::jobs::{extract_job, unpack_job, Control};
use crate::testtree::*;
use crate::transfer::{Conflict, Op, Transfer};
use std::sync::Arc;
use std::time::SystemTime;

fn formats() -> Vec<(PackFormat, &'static str)> {
    let mut f = vec![(PackFormat::Zip, "zip"), (PackFormat::TarGz, "tar.gz"), (PackFormat::TarXz, "tar.xz"), (PackFormat::TarZst, "tar.zst")];
    if seven_zip().is_ok() {
        f.push((PackFormat::SevenZip, "7z"));
    }
    f
}

/// A test tree at <scratch>/tree, and its snapshot.
fn tree(name: &str) -> (PathBuf, Tree) {
    let tree = scratch(name, false).join("tree");
    make_tree(&tree, 7, 12);
    let snap = snapshot(&tree);
    (tree, snap)
}

fn bytes_of(tree: &Path) -> u64 {
    walkdir::WalkDir::new(tree).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| e.metadata().unwrap().len()).sum()
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn pack_all(tree: &Path, out: &Path, format: PackFormat) {
    pack(&[tree.to_path_buf()], out, format, bytes_of(tree), &mut |_, _| true).unwrap();
}

/// Dates survive to the second (zip keeps 2 s steps), as archives store them.
fn check_dates(unpacked: &Path, original: &Path, zip: bool, what: &str) {
    let (a, b) = (mtimes(unpacked), mtimes(original));
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "{what}");
    for (p, t) in &a {
        let secs = |t: &SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
        let diff = (secs(t) - secs(&b[p])).abs();
        assert!(diff <= if zip { 2 } else { 0 }, "{what}: {} has a date {diff} s off", p.display());
    }
}

fn run_tool(cmd: &str, args: &[&str], cwd: &Path) {
    let out = std::process::Command::new(cmd).args(args).current_dir(cwd).output().unwrap();
    assert!(out.status.success(), "{cmd} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn have(tool: &str) -> bool {
    std::process::Command::new("sh").arg("-c").arg(format!("command -v {tool}")).output().is_ok_and(|o| o.status.success())
}

/// pack(), stopped at its `stop`-th progress report, run with a time limit so a cancel that
/// never returns fails the test instead of stalling the whole run.
fn pack_stopped(tree: &Path, out: &Path, format: PackFormat, stop: u64) -> io::Result<()> {
    let (tree, out) = (tree.to_path_buf(), out.to_path_buf());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut calls = 0;
        let r = pack(&[tree], &out, format, 0, &mut |_, _| {
            calls += 1;
            calls < stop
        });
        let _ = tx.send(r);
    });
    rx.recv_timeout(std::time::Duration::from_secs(20)).expect("a stopped pack didn't return within 20 s")
}

#[test]
fn pack_stopped_anywhere_leaves_nothing() {
    for (format, ext) in formats() {
        let (tree, orig) = tree(&format!("packstop-{ext}"));
        let out_dir = scratch(&format!("packstop-out-{ext}"), true);
        let out = out_dir.join(format!("t.{ext}"));
        let mut total = 0u64;
        pack(std::slice::from_ref(&tree), &out, format, bytes_of(&tree), &mut |_, _| {
            total += 1;
            true
        })
        .unwrap();
        fs::remove_file(&out).unwrap();
        // 7z reports a percentage now and then (once for a tree this small); the others report
        // every read, so a stop lands inside files too.
        assert!(total > if ext == "7z" { 0 } else { 3 }, "{ext}: only {total} progress reports");
        for n in 1..=total {
            let r = pack_stopped(&tree, &out, format, n);
            let what = format!("{ext}: stopped at report {n} of {total}");
            assert_eq!(r.map_err(|e| e.kind()), Err(io::ErrorKind::Interrupted), "{what}");
            assert!(names_in(&out_dir).is_empty(), "{what}: left {:?}", names_in(&out_dir));
            assert_same(&snapshot(&tree), &orig, &format!("{what}: the files changed"));
        }
        let _ = fs::remove_dir_all(tree.parent().unwrap());
        let _ = fs::remove_dir_all(&out_dir);
    }
}

#[test]
fn packed_archives_unpack_to_the_original() {
    for (format, ext) in formats() {
        let (tree, orig) = tree(&format!("round-{ext}"));
        let dir = scratch(&format!("round-out-{ext}"), true);
        let out = dir.join(format!("t.{ext}"));
        pack_all(&tree, &out, format);
        assert_eq!(top_level(&out).unwrap(), vec!["tree".to_string()], "{ext}");
        let dest = dir.join("ours");
        fs::create_dir_all(&dest).unwrap();
        extract(&out, &[String::new()], "", &dest, &mut |_, _| true).unwrap();
        assert_same(&snapshot(&dest.join("tree")), &orig, &format!("{ext}: we don't unpack what we packed"));
        check_dates(&dest.join("tree"), &tree, ext == "zip", ext);
        let _ = fs::remove_dir_all(tree.parent().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn other_tools_unpack_our_archives() {
    for (format, ext) in formats() {
        let (tree, orig) = tree(&format!("theirs-{ext}"));
        let dir = scratch(&format!("theirs-out-{ext}"), true);
        let out = dir.join(format!("t.{ext}"));
        pack_all(&tree, &out, format);
        let dest = dir.join("x");
        fs::create_dir_all(&dest).unwrap();
        let a = out.to_str().unwrap();
        match ext {
            "zip" => run_tool("unzip", &["-q", a], &dest),
            "7z" => run_tool("7z", &["x", "-y", "-bso0", "-bsp0", a], &dest),
            "tar.zst" if !have("zstd") => continue,
            _ => run_tool("tar", &["-xf", a], &dest),
        }
        // Info-ZIP's unzip drops control characters from names on purpose ("new\nline" becomes
        // "newline"); the archive holds the name as it is, as our own round trip shows.
        let want: Tree = if ext == "zip" {
            orig.iter().map(|(p, n)| (PathBuf::from(p.to_string_lossy().replace('\n', "")), n.clone())).collect()
        } else {
            orig.clone()
        };
        assert_same(&snapshot(&dest.join("tree")), &want, &format!("{ext}: the system's tool unpacks something else"));
        let _ = fs::remove_dir_all(tree.parent().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn we_unpack_other_tools_archives() {
    let made: [(&str, &str, &[&str]); 5] = [
        ("zip", "zip", &["-qry", "OUT", "tree"]),
        ("tar.gz", "tar", &["-czf", "OUT", "tree"]),
        ("tar.xz", "tar", &["-cJf", "OUT", "tree"]),
        ("tar.zst", "tar", &["--zstd", "-cf", "OUT", "tree"]),
        ("7z", "7z", &["a", "-snl", "-bso0", "-bsp0", "OUT", "tree"]),
    ];
    for (ext, tool, args) in made {
        if !have(tool) || (ext == "tar.zst" && !have("zstd")) {
            continue;
        }
        let (tree, orig) = tree(&format!("made-{ext}"));
        let dir = scratch(&format!("made-out-{ext}"), true);
        let out = dir.join(format!("t.{ext}"));
        let args: Vec<&str> = args.iter().map(|a| if *a == "OUT" { out.to_str().unwrap() } else { a }).collect();
        run_tool(tool, &args, tree.parent().unwrap());
        let dest = dir.join("ours");
        fs::create_dir_all(&dest).unwrap();
        extract(&out, &[String::new()], "", &dest, &mut |_, _| true).unwrap();
        assert_same(&snapshot(&dest.join("tree")), &orig, &format!("{ext} made by {tool}: we unpack something else"));
        let _ = fs::remove_dir_all(tree.parent().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Runs an unpack job of the whole archive into `dest`, stopped at the `trip`-th Cancel check.
fn unpack(arch: &Path, dest: &Path, conflict: Conflict, trip: u64) -> (u64, Vec<String>) {
    let mut t = Transfer::new(1, Op::Move, conflict, None, Arc::new(Control::default()), Box::new(|_| {}));
    t.trip.set(trip);
    let bytes = total_size(arch, &[String::new()]).unwrap().0;
    extract_job(&mut t, 1, arch, &[String::new()], "", dest, bytes);
    (t.checks.get(), t.failures())
}

#[test]
fn several_archives_unpack_as_one_job() {
    let (tree, orig) = tree("batch");
    let dir = scratch("batch-arch", false);
    let archives: Vec<_> = ["one.tar.zst", "two.tar.zst"].iter().map(|n| dir.join(n)).collect();
    for a in &archives {
        pack_all(&tree, a, PackFormat::TarZst);
    }
    // A broken one in the middle: reported, and the rest still unpack.
    let broken = dir.join("broken.zip");
    fs::write(&broken, b"not a zip").unwrap();
    let all = [archives[0].clone(), broken, archives[1].clone()];
    let dest = scratch("batch-dest", true);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let ctl = Arc::new(Control::default());
    let on_progress = Box::new(move |p: &crate::transfer::Progress| log.lock().unwrap().push(serde_json::to_value(p).unwrap()));
    let mut t = Transfer::new(1, Op::Move, Conflict::Older, None, ctl.clone(), on_progress);
    unpack_job(&mut t, 1, &ctl, &all, &dest);
    assert_eq!(t.failures().len(), 1, "{:?}", t.failures());
    // The same folder name in both: the second meets the first, as two unpackings would.
    assert_same(&snapshot(&dest.join("tree")), &orig, "both unpacked");
    let seen = seen.lock().unwrap();
    let done: Vec<_> = seen.iter().filter(|p| p["state"] == "done").collect();
    assert_eq!(done.len(), 1, "done is said once, at the end");
    let bytes: Vec<u64> = seen.iter().map(|p| p["doneBytes"].as_u64().unwrap()).collect();
    assert!(bytes.is_sorted(), "the bar never goes back: {bytes:?}");
    assert_eq!(done[0]["totalBytes"].as_u64(), Some(2 * total_size(&archives[0], &[String::new()]).unwrap().0));
}

#[test]
fn unpack_stopped_anywhere_then_again() {
    for (format, ext) in formats() {
        let (tree, orig) = tree(&format!("unstop-{ext}"));
        let dir = scratch(&format!("unstop-arch-{ext}"), false);
        let arch = dir.join(format!("t.{ext}"));
        pack_all(&tree, &arch, format);
        let arch_bytes = fs::read(&arch).unwrap();
        let dest = scratch(&format!("unstop-dest-{ext}"), true);
        let (total, failed) = unpack(&arch, &dest, Conflict::Older, 0);
        assert!(failed.is_empty(), "{ext}: {failed:?}");
        // 7z reports progress now and then, the others every 256 KB written.
        assert!(total > if ext == "7z" { 2 } else { 20 }, "{ext}: only {total} Cancel checks");
        assert_same(&snapshot(&dest.join("tree")), &orig, &format!("{ext}: an uninterrupted unpack"));
        for n in 1..=total {
            let what = format!("{ext}: unpack stopped at check {n} of {total}");
            let _ = fs::remove_dir_all(&dest);
            fs::create_dir_all(&dest).unwrap();
            unpack(&arch, &dest, Conflict::Older, n);
            let left: Vec<String> = names_in(&dest).into_iter().filter(|n| n != "tree").collect();
            assert!(left.is_empty(), "{what}: left {left:?}");
            for (p, node) in snapshot(&dest.join("tree")) {
                assert_eq!(orig.get(&p), Some(&node), "{what}: {} is not the archive's", p.display());
            }
            let again = [Conflict::Older, Conflict::Skip, Conflict::Overwrite][n as usize % 3];
            let (_, failed) = unpack(&arch, &dest, again, 0);
            assert!(failed.is_empty(), "{what}, then again with {again:?}: {failed:?}");
            assert_same(&snapshot(&dest.join("tree")), &orig, &format!("{what}, then again with {again:?}"));
            assert_eq!(names_in(&dest), vec!["tree".to_string()], "{what}, then again");
        }
        assert_eq!(fs::read(&arch).unwrap(), arch_bytes, "{ext}: the archive changed");
        let _ = fs::remove_dir_all(tree.parent().unwrap());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dest);
    }
}

/// A tar entry with any name, written into the header as is (the tar crate refuses ".." itself).
fn raw_tar_entry(b: &mut tar::Builder<File>, name: &str, kind: tar::EntryType, link: &str, data: &[u8]) {
    let mut h = tar::Header::new_gnu();
    h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
    if !link.is_empty() {
        h.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
    }
    h.set_entry_type(kind);
    h.set_mode(0o644);
    h.set_size(data.len() as u64);
    h.set_cksum();
    b.append(&h, data).unwrap();
}

#[test]
fn hostile_archives_write_nothing_outside() {
    let sandbox = scratch("hostile", false);
    let outside = sandbox.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let abs = outside.join("absolute.txt");

    let tar_path = sandbox.join("evil.tar");
    let mut b = tar::Builder::new(File::create(&tar_path).unwrap());
    raw_tar_entry(&mut b, "../outside/dotdot.txt", tar::EntryType::Regular, "", b"x");
    raw_tar_entry(&mut b, abs.to_str().unwrap(), tar::EntryType::Regular, "", b"x");
    raw_tar_entry(&mut b, "lnk", tar::EntryType::Symlink, outside.to_str().unwrap(), b"");
    raw_tar_entry(&mut b, "lnk/through.txt", tar::EntryType::Regular, "", b"x");
    raw_tar_entry(&mut b, "rel", tar::EntryType::Symlink, "../outside", b"");
    raw_tar_entry(&mut b, "rel/through2.txt", tar::EntryType::Regular, "", b"x");
    raw_tar_entry(&mut b, "hard", tar::EntryType::Link, abs.to_str().unwrap(), b"");
    // S3: a link to a private file outside, then a hard link to that link.
    let private = outside.join("id_ed25519");
    raw_tar_entry(&mut b, "s", tar::EntryType::Symlink, private.to_str().unwrap(), b"");
    raw_tar_entry(&mut b, "copy.txt", tar::EntryType::Link, "s", b"");
    raw_tar_entry(&mut b, "ok.txt", tar::EntryType::Regular, "", b"fine");
    b.finish().unwrap();

    let zip_path = sandbox.join("evil.zip");
    let mut z = zip::ZipWriter::new(File::create(&zip_path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for name in ["../outside/zip-dotdot.txt", &format!("{}/zip-abs.txt", outside.display())] {
        z.start_file(name, opts).unwrap();
        z.write_all(b"x").unwrap();
    }
    z.add_symlink("zlnk", outside.to_str().unwrap(), opts).unwrap();
    z.start_file("zlnk/zthrough.txt", opts).unwrap();
    z.write_all(b"x").unwrap();
    z.start_file("ok.txt", opts).unwrap();
    z.write_all(b"fine").unwrap();
    z.finish().unwrap();

    fs::write(&abs, b"keep").unwrap();
    fs::write(outside.join("id_ed25519"), b"PRIVATE KEY").unwrap();
    for arch in [&tar_path, &zip_path] {
        let dest = sandbox.join(format!("dest-{}", arch.extension().unwrap().to_string_lossy()));
        fs::create_dir_all(&dest).unwrap();
        // As an unpack job, the way the app does it, and directly.
        let mut t = Transfer::new(1, Op::Move, Conflict::Overwrite, None, Arc::new(Control::default()), Box::new(|_| {}));
        extract_job(&mut t, 1, arch, &[String::new()], "", &dest, 0);
        let _ = extract(arch, &[String::new()], "", &sandbox.join("direct"), &mut |_, _| true);
        assert_eq!(names_in(&outside), vec!["absolute.txt".to_string(), "id_ed25519".to_string()], "{}: wrote outside the destination", arch.display());
        for d in [&dest, &sandbox.join("direct")] {
            for e in walkdir::WalkDir::new(d).into_iter().flatten().filter(|e| e.file_type().is_file()) {
                assert_ne!(fs::read(e.path()).unwrap(), b"PRIVATE KEY", "{}: a file from outside was copied in as {}", arch.display(), e.path().display());
            }
        }
        assert_eq!(fs::read(&abs).unwrap(), b"keep", "{}: changed a file outside", arch.display());
        assert_eq!(fs::read(dest.join("ok.txt")).unwrap(), b"fine", "{}: the harmless entry", arch.display());
        let _ = fs::remove_dir_all(sandbox.join("direct"));
    }
    let _ = fs::remove_dir_all(&sandbox);
}

/// A cancel must end the job: std::io::copy retries reads that fail with Interrupted, so
/// once a cancelled tar pack spun forever at 100% CPU. Run with a time limit, as a hang would
/// otherwise stall the whole test run instead of failing.
#[test]
fn a_cancelled_pack_returns_at_once() {
    for (format, ext) in formats() {
        let (tree, _) = tree(&format!("cancelret-{ext}"));
        let dir = scratch(&format!("cancelret-out-{ext}"), true);
        let out = dir.join(format!("t.{ext}"));
        let (tx, rx) = std::sync::mpsc::channel();
        let src = tree.clone();
        std::thread::spawn(move || {
            let r = pack(&[src], &out, format, 0, &mut |_, _| false);
            let _ = tx.send(r.map_err(|e| e.kind()));
        });
        let r = rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap_or_else(|_| panic!("{ext}: a cancelled pack didn't return"));
        assert_eq!(r, Err(io::ErrorKind::Interrupted), "{ext}");
        assert!(names_in(&dir).is_empty(), "{ext}: left {:?}", names_in(&dir));
        let _ = fs::remove_dir_all(tree.parent().unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Packing a folder into itself must not pack the half-written archive: a zip read it as fast
/// as it grew, until the disk was full.
#[test]
fn packing_a_folder_into_itself_leaves_the_part_out() {
    for (format, ext) in formats() {
        for through_link in [false, true] {
            let what = format!("{ext}, through a link: {through_link}");
            let (tree, orig) = tree(&format!("packself-{ext}-{through_link}"));
            let base = tree.parent().unwrap().to_path_buf();
            // The same folder by another path, so comparing paths isn't enough.
            let into = if through_link {
                std::os::unix::fs::symlink(&tree, base.join("link")).unwrap();
                base.join("link")
            } else {
                tree.clone()
            };
            let out = into.join(format!("self.{ext}"));
            let size = bytes_of(&tree);
            // The limit stops a runaway pack long before it fills anything.
            pack(std::slice::from_ref(&tree), &out, format, size, &mut |_, done| done < size * 4).unwrap_or_else(|e| panic!("{what}: {e}"));
            let parts: Vec<String> = index(&out).unwrap().iter().map(|i| i.path.clone()).filter(|p| p.ends_with(".part")).collect();
            assert!(parts.is_empty(), "{what}: packed {parts:?}");
            let dest = base.join("dest");
            fs::create_dir_all(&dest).unwrap();
            extract(&out, &[String::new()], "", &dest, &mut |_, _| true).unwrap();
            assert!(snapshot(&dest.join("tree")) == orig, "{what}: unpacks to something else");
            let _ = fs::remove_dir_all(&base);
        }
    }
}

/// A file still being written to while it is packed (a log, another download) is cut at the
/// size it had when the pack reached it, so the pack ends. (7z does its own reading.)
#[test]
fn a_file_that_keeps_growing_is_cut_at_its_first_size() {
    for (format, ext) in formats().into_iter().filter(|(_, e)| *e != "7z") {
        let dir = scratch(&format!("packgrow-{ext}"), false);
        let file = dir.join("growing.log");
        let mut rng = Rng(11);
        let start = 1 << 20;
        fs::write(&file, rng.bytes(start)).unwrap();
        let out = dir.join(format!("t.{ext}"));
        let more = rng.bytes(1 << 20);
        pack(std::slice::from_ref(&file), &out, format, start as u64, &mut |_, done| {
            io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(&file).unwrap(), &more).unwrap();
            done < 16 << 20
        })
        .unwrap_or_else(|e| panic!("{ext}: {e}"));
        let sizes: Vec<u64> = index(&out).unwrap().iter().map(|i| i.size).collect();
        assert_eq!(sizes, [start as u64], "{ext}");
        let _ = fs::remove_dir_all(&dir);
    }
}
