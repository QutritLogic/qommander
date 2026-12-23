// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests that drive a real App, named app_*. It reads and writes the settings in HOME, so they are ignored
//! by default and refuse to run unless HOME is a throwaway folder named qommander-test-home:
//!
//! ```sh
//! mkdir -p /tmp/qommander-test-home
//! env -u DBUS_SESSION_BUS_ADDRESS -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME \
//!     -u XDG_STATE_HOME HOME=/tmp/qommander-test-home \
//!     cargo test app_ -- --ignored --test-threads=1
//! ```
//!
//! (With HOME changed, cargo may need CARGO_HOME and RUSTUP_HOME set to where they are.)

use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) fn app(ctx: &egui::Context) -> App {
    let home = std::env::var("HOME").unwrap_or_default();
    assert!(home.ends_with("qommander-test-home"), "run with HOME set to a throwaway folder named qommander-test-home (see ui/apptests.rs)");
    let (handle, events) = crate::bus::AppHandle::new();
    handle.manage(crate::jobs::Jobs::default());
    handle.manage(crate::when_done::WhenDone::default());
    handle.manage(crate::fuzzy::Fuzzy::default());
    handle.manage(crate::watch::Watchers::default());
    handle.manage(crate::remote_edit::Edits::default());
    handle.manage(crate::recorder::Recorder::default());
    handle.manage(crate::player::Player::default());
    handle.manage(crate::clip::Clip::default());
    handle.manage(crate::mpris::Mpris::default());
    handle.manage(crate::themes::ThemeWatch::default());
    let mut a = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()), handle, events, None, None);
    pump(&mut a);
    a.dialogs.clear();
    a
}

/// Lets the work started on other threads finish and report back.
pub(super) fn pump(a: &mut App) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(700) {
        while let Ok(done) = a.done_rx.try_recv() {
            done(a);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Answers the dialog on top, which asks for a line of text.
pub(super) fn answer(a: &mut App, value: &str) {
    let mut d = a.dialogs.pop().expect("a dialog");
    let dialogs::Kind::Ask { on_ok, .. } = &mut d.kind else { panic!("“{}” doesn't ask for text", d.title) };
    (on_ok.take().unwrap())(a, value.to_string());
}

/// Presses the dialog's own button, on the confirmation on top.
pub(super) fn confirm(a: &mut App) {
    let mut d = a.dialogs.pop().expect("a dialog");
    let dialogs::Kind::Confirm { on_ok, .. } = &mut d.kind else { panic!("“{}” isn't a confirmation", d.title) };
    (on_ok.take().unwrap())(a);
}

/// An empty folder of the test's own, removed when it goes.
pub(super) struct Dir(pub PathBuf);

impl Dir {
    pub(super) fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("qommander-apptest-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Dir(p)
    }

    pub(super) fn file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_quitting_asks_while_a_delete_runs() {
    let dir = Dir::new("busy");
    dir.file("a.txt", "x");
    let mut a = app(&egui::Context::default());
    a.active = 0;
    a.load_dir(0, text(&dir.0), LoadOpts { focus: Some("a.txt".into()), ..Default::default() });
    pump(&mut a);
    assert!(!a.busy());
    commands::run(&mut a, commands::Cmd::DeletePerm);
    confirm(&mut a);
    assert!(a.busy(), "until the delete has reported back");
    commands::run(&mut a, commands::Cmd::Quit);
    assert!(a.dialogs.last().is_some_and(|d| matches!(d.kind, dialogs::Kind::Quit)));
    pump(&mut a);
    assert!(!a.busy());
    assert!(!dir.0.join("a.txt").exists());
}
