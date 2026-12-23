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

/// What the panels do with a key press, and the text it types.
fn press(a: &mut App, ctx: &egui::Context, key: Key, typed: Option<&str>) {
    let mut events = vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }];
    events.extend(typed.map(|t| egui::Event::Text(t.into())));
    let mut cmds = Vec::new();
    let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| cmds.extend(a.panel_keys(&ui.ctx().clone())));
    out.textures_delta.clear();
    for c in cmds {
        commands::run(a, c);
    }
}

/// An App with its left panel in `dir`/a, and `dir`/b beside it.
fn in_a(ctx: &egui::Context, name: &str) -> (App, Dir) {
    let dir = Dir::new(name);
    dir.file("a/my file.txt", "x");
    dir.file("a/my.aaa", "x");
    dir.file("b/there.txt", "x");
    let mut a = app(ctx);
    a.active = 0;
    a.load_dir(0, text(&dir.0.join("a")), LoadOpts::default());
    pump(&mut a);
    (a, dir)
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_a_refresh_leaves_a_folder_that_is_opening_alone() {
    let (mut a, dir) = in_a(&egui::Context::default(), "refresh");
    let b = text(&dir.0.join("b"));
    a.load_dir(0, b.clone(), LoadOpts::default());
    a.refresh(0); // what a changed folder or a finished job does meanwhile
    pump(&mut a);
    assert_eq!(a.tab().path, b);
    // The folder being opened turns out to be gone: the one still shown gets its refresh.
    a.load_dir(0, text(&dir.0.join("gone")), LoadOpts::default());
    dir.file("b/new.txt", "x");
    a.refresh(0);
    pump(&mut a);
    assert_eq!(a.tab().path, b);
    assert!(a.tab().rows().any(|r| r.name == "new.txt"));
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_esc_stops_waiting_for_a_folder() {
    let ctx = egui::Context::default();
    let (mut a, dir) = in_a(&ctx, "esc");
    a.load_dir(0, text(&dir.0.join("b")), LoadOpts::default());
    press(&mut a, &ctx, Key::Escape, None);
    assert!(a.tab().reading.is_none());
    pump(&mut a);
    assert_eq!(a.tab().path, text(&dir.0.join("a")));
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_quick_search_takes_a_space() {
    let ctx = egui::Context::default();
    let (mut a, _dir) = in_a(&ctx, "space");
    for (key, typed) in [(Key::M, "m"), (Key::Y, "y"), (Key::Space, " "), (Key::F, "f")] {
        press(&mut a, &ctx, key, Some(typed));
    }
    assert_eq!(a.pane().qs.as_deref(), Some("my f"));
    assert_eq!(a.tab().cursor_row().map(|r| r.name.as_str()), Some("my file.txt"));
    assert!(a.tab().selected.is_empty(), "Space didn't select anything");
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_cd_takes_names_as_tab_writes_them() {
    let (mut a, dir) = in_a(&egui::Context::default(), "cd");
    dir.file("a/My Folder/x", "x");
    dir.file("a/R&D/x", "x");
    let at = |a: &mut App, line: &str| {
        commands::run_command_line(a, line.into());
        pump(a);
        a.tab().path.clone()
    };
    let start = text(&dir.0.join("a"));
    assert_eq!(at(&mut a, "cd My\\ Folder/"), format!("{start}/My Folder"));
    assert_eq!(at(&mut a, "cd .."), start);
    assert_eq!(at(&mut a, "cd R&D"), format!("{start}/R&D"));
    assert_eq!(at(&mut a, "cd .."), start);
    // Two commands: the shell runs them, and the panel stays.
    assert_eq!(at(&mut a, "cd R\\&D && touch made"), start);
    assert!(dir.0.join("a/R&D/made").exists());
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_back_keeps_its_place_when_a_folder_is_gone() {
    let (mut a, dir) = in_a(&egui::Context::default(), "back");
    let (in_folder, b) = (text(&dir.0.join("a")), text(&dir.0.join("b")));
    a.load_dir(0, b.clone(), LoadOpts::default());
    pump(&mut a);
    let pos = a.tab().hpos;
    fs::remove_dir_all(&in_folder).unwrap();
    commands::run(&mut a, commands::Cmd::Back);
    pump(&mut a);
    assert_eq!((a.tab().path.clone(), a.tab().hpos), (b.clone(), pos));
    // Back twice before the first has arrived goes two steps.
    fs::create_dir_all(&in_folder).unwrap();
    let c = text(&dir.0.join("c"));
    fs::create_dir_all(&c).unwrap();
    a.load_dir(0, c, LoadOpts::default());
    pump(&mut a);
    commands::run(&mut a, commands::Cmd::Back);
    commands::run(&mut a, commands::Cmd::Back);
    pump(&mut a);
    assert_eq!(a.tab().path, in_folder);
    // On a pinned tab, Back opens a new tab, and the pinned one stays put.
    commands::run(&mut a, commands::Cmd::Forward);
    pump(&mut a);
    a.tab_mut().pinned = true;
    let (path, pos, tabs) = (a.tab().path.clone(), a.tab().hpos, a.pane().tabs.len());
    commands::run(&mut a, commands::Cmd::Back);
    pump(&mut a);
    assert_eq!(a.pane().tabs.len(), tabs + 1);
    assert_eq!((a.tab().path.clone(), a.tab().hpos), (in_folder, pos - 1));
    let pinned = &a.pane().tabs[a.pane().cur - 1];
    assert_eq!((pinned.path.clone(), pinned.hpos), (path, pos));
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_a_folder_size_stays_with_its_folder() {
    let (mut a, dir) = in_a(&egui::Context::default(), "sizes");
    dir.file("a/same/big", [0; 5000]);
    dir.file("b/same/small", "x");
    a.refresh(0);
    pump(&mut a);
    commands::run(&mut a, commands::Cmd::CalcAllSizes);
    pump(&mut a);
    assert_eq!(a.tab().dir_sizes.get("same"), Some(&5000));
    // Asked for in one folder, answered after the panel has moved on.
    commands::run(&mut a, commands::Cmd::CalcAllSizes);
    a.load_dir(0, text(&dir.0.join("b")), LoadOpts::default());
    while a.tab().reading.is_some() {
        if let Ok(done) = a.done_rx.try_recv() {
            done(&mut a);
        }
    }
    a.tab_mut().dir_sizes.clear();
    pump(&mut a);
    assert_ne!(a.tab().dir_sizes.get("same"), Some(&5000));
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_tab_completes_a_name_on_the_command_line() {
    let (mut a, _dir) = in_a(&egui::Context::default(), "complete");
    a.cmdline = "cat my.a".into();
    cmdline::complete(&mut a, 8, egui::Pos2::ZERO);
    pump(&mut a);
    assert_eq!(a.cmdline, "cat my.aaa ");
    // What was typed while the folder was read stays.
    a.cmdline = "cat my.a".into();
    cmdline::complete(&mut a, 8, egui::Pos2::ZERO);
    a.cmdline = "ls".into();
    pump(&mut a);
    assert_eq!(a.cmdline, "ls");
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_enter_in_an_open_list_does_not_start_the_action() {
    let ctx = egui::Context::default();
    let (mut a, dir) = in_a(&ctx, "combo");
    a.load_dir(0, text(&dir.0.join("a")), LoadOpts { focus: Some("my.aaa".into()), ..Default::default() });
    pump(&mut a);
    commands::run(&mut a, commands::Cmd::Pack);
    assert_eq!(a.dialogs.len(), 1);
    let frame = |a: &mut App, key: Option<Key>| {
        let events = key.into_iter().map(|key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }).collect();
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| dialogs::draw(a, &ui.ctx().clone(), &mut Vec::new()));
        out.textures_delta.clear();
    };
    frame(&mut a, None);
    frame(&mut a, None);
    // As when one of the dialog's drop-down lists is open (it counts as open until a pass
    // ends without it).
    egui::Popup::open_id(&ctx, egui::Id::unique("a list"));
    frame(&mut a, Some(Key::Enter));
    assert!(!a.dialogs.is_empty(), "the dialog stays: nothing was packed yet");
}

#[test]
#[ignore = "builds a real App: see ui/apptests.rs"]
fn app_the_cursor_fades_only_while_the_window_has_focus() {
    let ctx = egui::Context::default();
    let (mut a, _dir) = in_a(&ctx, "phase");
    a.animations = true;
    // Seconds until the panels ask to be drawn again.
    let mut again = |focused: bool| {
        let mut out = ctx.run_ui(egui::RawInput { focused, ..Default::default() }, |ui| list::draw_panes(&mut a, ui, &mut Vec::new()));
        out.textures_delta.clear();
        out.viewport_output[&egui::ViewportId::ROOT].repaint_delay.as_secs_f64()
    };
    again(true);
    // The fade starts after half a second.
    std::thread::sleep(Duration::from_millis(600));
    for _ in 0..3 {
        again(true);
    }
    assert!(again(true) < 0.05, "it fades");
    for _ in 0..3 {
        again(false);
    }
    assert!(again(false) > 1.0, "and rests");
}
