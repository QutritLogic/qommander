// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading and changing Read/Write/Execute permissions, on this computer and on servers.

use crate::sftp;
use crate::vfs::Fs;
use std::path::{Path, PathBuf};

/// The bits to turn on and off; the rest of each item's permissions stay as they are.
#[derive(Clone, Copy, Default, Debug)]
pub struct Change {
    pub set: u32,
    pub clear: u32,
}

/// What the dialog shows about the items.
pub struct Scan {
    /// The permissions of each item that isn't a link.
    pub modes: Vec<u32>,
    pub any_folder: bool,
    /// False on FAT and exFAT, which have no permissions of their own.
    pub stored: bool,
}

/// A path as the panels write it, as a file system and a path in it.
fn locate(path: &str) -> Result<(Fs, PathBuf), String> {
    match sftp::parse(path) {
        Some((site, p)) => sftp::conn(&site).map(|c| (Fs::Remote(c), PathBuf::from(p))).map_err(|e| e.to_string()),
        None => Ok((Fs::Local, crate::fsops::expand(path))),
    }
}

pub fn scan(paths: &[String]) -> Result<Scan, String> {
    let mut scan = Scan { modes: Vec::new(), any_folder: false, stored: true };
    for path in paths {
        let (fs, p) = locate(path)?;
        let m = fs.lstat(&p).map_err(|e| format!("{path}: {e}"))?;
        if fs.is_local() && !crate::space::keeps_permissions(&p) {
            scan.stored = false;
        }
        if !m.is_symlink {
            scan.modes.push(m.mode & 0o777);
            scan.any_folder |= m.is_dir;
        }
    }
    Ok(scan)
}

/// Makes the change to each item, and with `inside` to everything in the folders among them.
/// Returns what couldn't be changed, with why.
pub fn apply(paths: &[String], change: Change, inside: bool) -> Vec<(String, String)> {
    let mut failed = Vec::new();
    for path in paths {
        match locate(path) {
            Ok((fs, p)) => walk(&fs, &p, change, inside, true, &mut failed),
            Err(e) => failed.push((path.clone(), e)),
        }
    }
    failed
}

/// `top`: one of the items chosen, not something found inside one.
fn walk(fs: &Fs, p: &Path, change: Change, inside: bool, top: bool, failed: &mut Vec<(String, String)>) {
    let m = match fs.lstat(p) {
        Ok(m) => m,
        Err(e) => return failed.push((fs.display(p), e.to_string())),
    };
    if m.is_symlink {
        // chmod would change what the link leads to, which may be anywhere.
        if top {
            failed.push((fs.display(p), "a link has no permissions of its own".into()));
        }
        return;
    }
    let old = m.mode & 0o7777;
    // Inside, "execute" is mostly there to open folders: it doesn't make documents programs.
    let set = if !top && !m.is_dir && old & 0o111 == 0 { change.set & !0o111 } else { change.set };
    let new = (old | set) & !change.clear;
    let mut now = old;
    if inside && m.is_dir {
        // The folder has to be listed and entered meanwhile, whatever it was and will be.
        let open = new | 0o500;
        if open != now && fs.try_set_mode(p, open).is_ok() {
            now = open;
        }
        match fs.read_dir(p) {
            Ok(children) => {
                for child in children {
                    walk(fs, &child, change, inside, false, failed);
                }
            }
            Err(e) => failed.push((fs.display(p), e.to_string())),
        }
    }
    if new == now {
        return;
    }
    if let Err(why) = set_and_check(fs, p, new) {
        failed.push((fs.display(p), why));
    }
}

fn set_and_check(fs: &Fs, p: &Path, mode: u32) -> Result<(), String> {
    fs.try_set_mode(p, mode).map_err(|e| {
        if e.raw_os_error() == Some(libc::EPERM) { "only its owner can change this".to_string() } else { e.to_string() }
    })?;
    // Some drives accept the change and keep nothing of it.
    match fs.lstat(p) {
        Ok(m) if m.mode & 0o777 != mode & 0o777 => Err("the drive doesn't keep this permission".into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn set(p: &Path, mode: u32) {
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    struct Tmp(PathBuf);

    impl Tmp {
        fn new(name: &str) -> Tmp {
            let p = std::env::temp_dir().join(format!("qommander-perms-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(p.join("dir/sub")).unwrap();
            for f in ["dir/doc", "dir/sub/tool", "outside"] {
                fs::write(p.join(f), "x").unwrap();
                set(&p.join(f), 0o644);
            }
            set(&p.join("dir"), 0o755);
            set(&p.join("dir/sub"), 0o755);
            set(&p.join("dir/sub/tool"), 0o744);
            symlink("../outside", p.join("dir/link")).unwrap();
            Tmp(p)
        }

        fn path(&self, rel: &str) -> String {
            self.0.join(rel).to_string_lossy().into_owned()
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Only the bits asked for change; links are left alone, and what they lead to.
    #[test]
    fn only_what_is_asked_changes() {
        let t = Tmp::new("one");
        let failed = apply(&[t.path("dir/doc"), t.path("dir/sub/tool")], Change { set: 0o020, clear: 0o004 }, false);
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!((mode(&t.0.join("dir/doc")), mode(&t.0.join("dir/sub/tool"))), (0o660, 0o760));
        let failed = apply(&[t.path("dir/link")], Change { set: 0o111, clear: 0 }, false);
        assert_eq!(failed.len(), 1);
        assert_eq!(mode(&t.0.join("outside")), 0o644);
    }

    /// Everything inside: read-only and back, and execute only where it means something.
    #[test]
    fn everything_inside() {
        let t = Tmp::new("inside");
        let dir = [t.path("dir")];
        let modes = || ["dir", "dir/sub", "dir/doc", "dir/sub/tool", "outside"].map(|f| mode(&t.0.join(f)));

        assert!(apply(&dir, Change { set: 0, clear: 0o222 }, true).is_empty());
        assert_eq!(modes(), [0o555, 0o555, 0o444, 0o544, 0o644]);
        assert!(apply(&dir, Change { set: 0o200, clear: 0 }, true).is_empty());
        assert_eq!(modes(), [0o755, 0o755, 0o644, 0o744, 0o644]);

        // Execute for the group: folders and programs get it, the document doesn't.
        assert!(apply(&dir, Change { set: 0o070, clear: 0 }, true).is_empty());
        assert_eq!(modes(), [0o775, 0o775, 0o664, 0o774, 0o644]);

        // Taking away the owner's own way in still reaches what is inside first.
        assert!(apply(&dir, Change { set: 0, clear: 0o500 }, true).is_empty());
        assert_eq!(mode(&t.0.join("dir")), 0o275);
        set(&t.0.join("dir"), 0o755);
        assert_eq!(mode(&t.0.join("dir/sub")), 0o275);
        set(&t.0.join("dir/sub"), 0o755);
        assert_eq!(mode(&t.0.join("dir/doc")), 0o264);
    }

    /// The same on a server (see sftp::tests).
    #[test]
    fn on_a_server() {
        let Some((conn, base)) = crate::sftp::tests::test_server() else { return };
        let remote = Fs::Remote(conn.clone());
        let dir = PathBuf::from(sftp::join(&base, &format!("perms-{}", std::process::id())));
        remote.create_dir_all(&dir.join("sub")).unwrap();
        drop(remote.open_write(&dir.join("sub/doc"), 0).unwrap());
        remote.try_set_mode(&dir.join("sub/doc"), 0o644).unwrap();
        let url = [conn.site().url(&dir.to_string_lossy())];
        let mode = |rel: &str| remote.lstat(&dir.join(rel)).unwrap().mode & 0o777;

        assert!(apply(&url, Change { set: 0, clear: 0o222 }, true).is_empty());
        assert_eq!((mode("sub"), mode("sub/doc")), (0o555, 0o444));
        let s = scan(&url).unwrap();
        assert!(s.any_folder && s.stored && s.modes[0] & 0o222 == 0);
        assert!(apply(&url, Change { set: 0o200, clear: 0 }, true).is_empty());
        assert_eq!((mode("sub"), mode("sub/doc")), (0o755, 0o644));
        remote.remove_all(&dir).unwrap();
    }

    #[test]
    fn a_scan_skips_links_and_sees_folders() {
        let t = Tmp::new("scan");
        let s = scan(&[t.path("dir/doc"), t.path("dir/link"), t.path("dir/sub")]).unwrap();
        assert_eq!((s.modes, s.any_folder, s.stored), (vec![0o644, 0o755], true, true));
        assert!(scan(&[t.path("nothing")]).is_err());
    }
}
