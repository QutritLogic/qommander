// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the destination drive can take: free space for a whole job, checked before it
//! starts, and FAT's 4 GB limit on a single file.

use crate::transfer::{Conflict, older_by_more_than_precision, same_time};
use crate::vfs::Fs;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The largest file FAT can store: its size field is 32 bits. exFAT has no such limit.
pub const FAT_MAX_FILE: u64 = u32::MAX as u64;
const MSDOS_SUPER_MAGIC: i64 = 0x4d44;

pub struct Volume {
    pub dev: u64,
    pub free: u64,
    /// Allocation unit: every file takes a whole number of these.
    pub block: u64,
    pub fat: bool,
}

impl Volume {
    fn on_disk(&self, len: u64) -> i128 {
        len.div_ceil(self.block) as i128 * self.block as i128
    }
}

/// The drive `p` is on, or will be on once created (that of its nearest existing ancestor).
pub fn volume(p: &Path) -> Option<Volume> {
    let (dir, meta) = p.ancestors().find_map(|a| a.metadata().ok().map(|m| (a, m)))?;
    let c = CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut vfs) } != 0 || unsafe { libc::statfs(c.as_ptr(), &mut fs) } != 0 {
        return None;
    }
    Some(Volume {
        dev: meta.dev(),
        free: vfs.f_bavail as u64 * vfs.f_frsize as u64,
        block: (vfs.f_frsize as u64).max(1),
        fat: fs.f_type as i64 == MSDOS_SUPER_MAGIC,
    })
}

const EXFAT_SUPER_MAGIC: i64 = 0x2011_bab0;

/// Whether the drive `p` is on keeps permissions: FAT and exFAT don't.
pub fn keeps_permissions(p: &Path) -> bool {
    let Ok(c) = CString::new(p.ancestors().find(|a| a.is_dir()).unwrap_or(p).as_os_str().as_bytes()) else { return true };
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut fs) } != 0 {
        return true;
    }
    !matches!(fs.f_type as i64, MSDOS_SUPER_MAGIC | EXFAT_SUPER_MAGIC)
}

/// A drive without room for a job.
#[derive(Debug, PartialEq)]
pub struct Shortfall {
    pub needed: u64,
    pub free: u64,
}

impl std::fmt::Display for Shortfall {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "not enough free space on the destination drive: this needs {} and {} is free", size(self.needed), size(self.free))
    }
}

/// Like the panels show sizes: "340 KB", "4.1 GB".
pub fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut unit = "B";
    for u in ["KB", "MB", "GB", "TB"] {
        if v < 1024.0 && unit != "B" {
            break;
        }
        v /= 1024.0;
        unit = u;
    }
    if v < 10.0 { format!("{v:.1} {unit}") } else { format!("{v:.0} {unit}") }
}

/// What a source holds, from the job's first count: its folders and the sizes of its files.
#[derive(Default)]
pub struct Measured {
    pub dirs: u64,
    pub files: Vec<u64>,
}

/// Checks that each destination drive has room for what `work` (sources with their exact
/// targets) will write there, after the conflict policy and moves that are just renames.
/// Files too big for FAT aren't counted: they fail on their own without writing anything.
/// Returns the drives that are short, with each work item that goes there.
///
/// `known[i]`, if there, is what `work[i]` holds. That is enough to see that everything fits,
/// so the source isn't walked a second time (minutes for a big tree on a USB drive, and on
/// FUSE drives such as NTFS every file's details take a round trip). Only when it doesn't fit
/// and something is at the target already (files that would be skipped or replaced need less
/// room) are the trees walked to tell exactly; `tick` is called along the way, and stops the
/// check when it returns false (Cancel).
pub fn check(
    work: &[(PathBuf, PathBuf)],
    known: &[Option<&Measured>],
    moving: bool,
    rules: Rules,
    src: &Fs,
    dst: &Fs,
    tick: &mut dyn FnMut() -> bool,
) -> Vec<(Shortfall, Vec<usize>)> {
    let short = |drives: Vec<(Volume, i128, Vec<usize>)>| -> Vec<_> {
        drives
            .into_iter()
            .filter(|(vol, need, _)| *need > vol.free as i128)
            .map(|(vol, need, items)| (Shortfall { needed: need as u64, free: vol.free }, items))
            .collect()
    };
    let rough = short(tally(work, known, moving, rules, src, dst, false, tick));
    if rough.is_empty() {
        return rough;
    }
    short(tally(work, known, moving, rules, src, dst, true, tick))
}

/// What to do with files already there: the choice for all, and those made for single files
/// (by where they would go).
pub type Rules<'a> = (Conflict, &'a HashMap<PathBuf, Conflict>);

/// Per destination drive: the volume, bytes needed (net of files replaced), and work items.
/// Not `exact`: what is already at a target is left out of it where `known` has the source's
/// sizes, which gives at least what is needed.
#[allow(clippy::too_many_arguments)]
fn tally(
    work: &[(PathBuf, PathBuf)],
    known: &[Option<&Measured>],
    moving: bool,
    (conflict, choices): Rules,
    src_fs: &Fs,
    dst_fs: &Fs,
    exact: bool,
    tick: &mut dyn FnMut() -> bool,
) -> Vec<(Volume, i128, Vec<usize>)> {
    let mut drives: Vec<(Volume, i128, Vec<usize>)> = Vec::new();
    for (i, (src, target)) in work.iter().enumerate() {
        let Some(vol) = dst_fs.volume(target) else { continue };
        let Ok(src_meta) = src_fs.lstat(src) else { continue };
        let idx = match drives.iter().position(|d| d.0.dev == vol.dev) {
            Some(i) => i,
            None => {
                drives.push((vol, 0, Vec::new()));
                drives.len() - 1
            }
        };
        drives[idx].2.push(i);
        let vol = &drives[idx].0;
        // A move on the same drive is a rename unless it merges into an existing folder.
        let same_drive = src_fs.same_as(dst_fs) && (!src_fs.is_local() || src_meta.id.is_some_and(|(dev, _)| dev == vol.dev));
        let target_exists = dst_fs.exists(target);
        if moving && same_drive && !target_exists {
            continue;
        }
        if let (false, Some(Some(m))) = (exact && target_exists, known.get(i)) {
            let files = m.files.iter().filter(|&&len| !(vol.fat && len > FAT_MAX_FILE)).map(|&len| vol.on_disk(len)).sum::<i128>();
            drives[idx].1 += m.dirs as i128 * vol.block as i128 + files;
            continue;
        }
        let mut need: i128 = 0;
        let finished = src_fs.walk_until(src, &mut |path, m| {
            if !tick() {
                return false;
            }
            let rel = path.strip_prefix(src).unwrap_or(Path::new(""));
            let dst = if rel.as_os_str().is_empty() { target.clone() } else { target.join(rel) };
            let existing = dst_fs.lstat(&dst).ok();
            if m.is_dir {
                if existing.is_none() {
                    need += vol.block as i128;
                }
                return true;
            }
            if !m.is_file || (vol.fat && m.len > FAT_MAX_FILE) {
                return true;
            }
            let new = vol.on_disk(m.len);
            need += match existing {
                None => new,
                Some(old) => {
                    let replaced = if old.is_file { vol.on_disk(old.len) } else { 0 };
                    match choices.get(&dst).copied().unwrap_or(conflict) {
                        Conflict::Skip => 0,
                        Conflict::Rename | Conflict::RenameOld => new,
                        Conflict::Different if old.is_file && old.len == m.len && same_time(old.mtime, m.mtime) => 0,
                        Conflict::Older if !older_by_more_than_precision(old.mtime, m.mtime) => 0,
                        Conflict::Resume if old.is_file && old.len == m.len => 0,
                        _ => new - replaced,
                    }
                }
            };
            true
        });
        if !finished {
            // Cancelled: no answer, and none needed.
            return Vec::new();
        }
        drives[idx].1 += need;
    }
    drives
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sizes_read_like_the_panels() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(2048), "2.0 KB");
        assert_eq!(size(340 * 1024), "340 KB");
        assert_eq!(size(4_400_000_000), "4.1 GB");
    }

    #[test]
    fn counts_only_what_will_be_written() {
        let root = std::env::temp_dir().join(format!("qommander-test-space-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/sub")).unwrap();
        fs::create_dir_all(root.join("dst/src/sub")).unwrap();
        fs::write(root.join("src/sub/a"), vec![1; 10_000]).unwrap();
        fs::write(root.join("src/b"), vec![1; 20_000]).unwrap();
        // An older, smaller copy of a is already there.
        fs::write(root.join("dst/src/sub/a"), vec![1; 4_000]).unwrap();
        let old = fs::File::options().write(true).open(root.join("dst/src/sub/a")).unwrap();
        old.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        let blk = volume(&root).unwrap().block as i128;
        let disk = |n: i128| (n + blk - 1) / blk * blk;
        let need = |conflict, moving, target: &str| tally(&[(root.join("src"), root.join(target))], &[], moving, (conflict, &HashMap::new()), &Fs::Local, &Fs::Local, true, &mut || true)[0].1;

        assert_eq!(need(Conflict::Rename, false, "dst/src"), disk(10_000) + disk(20_000));
        assert_eq!(need(Conflict::Skip, false, "dst/src"), disk(20_000));
        assert_eq!(need(Conflict::Overwrite, false, "dst/src"), disk(10_000) - disk(4_000) + disk(20_000));
        assert_eq!(need(Conflict::Older, false, "dst/src"), disk(10_000) - disk(4_000) + disk(20_000));
        // A date within what a drive can blur isn't older.
        let close = fs::metadata(root.join("src/sub/a")).unwrap().modified().unwrap() - std::time::Duration::from_secs(1);
        old.set_modified(close).unwrap();
        assert_eq!(need(Conflict::Older, false, "dst/src"), disk(20_000));
        old.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        // An answer for one file goes before the one for all.
        let one = HashMap::from([(root.join("dst/src/sub/a"), Conflict::Skip)]);
        assert_eq!(tally(&[(root.join("src"), root.join("dst/src"))], &[], false, (Conflict::Overwrite, &one), &Fs::Local, &Fs::Local, true, &mut || true)[0].1, disk(20_000));
        // A new folder: both directories have to be made too.
        assert_eq!(need(Conflict::Skip, false, "new"), disk(10_000) + disk(20_000) + 2 * blk);
        // Moving to a new name on the same drive is a rename.
        assert_eq!(need(Conflict::Skip, true, "new"), 0);
        assert!(check(&[(root.join("src"), root.join("new"))], &[], false, (Conflict::Skip, &HashMap::new()), &Fs::Local, &Fs::Local, &mut || true).is_empty());

        // The job's first count gives the same answer without walking again. For an existing
        // target it gives at least what is needed; the exact count walks, looking at what is there.
        let measured = Measured { dirs: 2, files: vec![10_000, 20_000] };
        let known = |target: &str, exact| tally(&[(root.join("src"), root.join(target))], &[Some(&measured)], false, (Conflict::Skip, &HashMap::new()), &Fs::Local, &Fs::Local, exact, &mut || true)[0].1;
        assert_eq!(known("new", false), need(Conflict::Skip, false, "new"));
        assert_eq!(known("new", true), need(Conflict::Skip, false, "new"));
        assert_eq!(known("dst/src", false), need(Conflict::Skip, false, "new"));
        assert_eq!(known("dst/src", true), disk(20_000));
        // Cancelled during the exact walk: no shortfall made up.
        assert!(tally(&[(root.join("src"), root.join("dst/src"))], &[Some(&measured)], false, (Conflict::Skip, &HashMap::new()), &Fs::Local, &Fs::Local, true, &mut || false).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
