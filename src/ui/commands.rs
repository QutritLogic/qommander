// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Every command, its keys, and what it does. Keys follow the web UI's KEYMAP (0.39).

use super::dialogs::Dialog;
use super::pane::{FilterMode, Tab};
use super::{App, LoadOpts, fmt};
use crate::bus::Manager;
use eframe::egui::{Key, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    SelUp,
    SelDown,
    SelPageUp,
    SelPageDown,
    SelTop,
    SelBottom,
    Open,
    Parent,
    SwitchPane,
    Back,
    Forward,
    Home,
    Root,
    ToggleSel,
    ToggleSelSize,
    SelectAll,
    SelectPattern,
    DeselectPattern,
    InvertSel,
    Escape,
    Help,
    Rename,
    View,
    Edit,
    NewFile,
    Copy,
    CopySame,
    Move,
    MkDir,
    Delete,
    DeletePerm,
    Terminal,
    Quit,
    Search,
    Filter,
    FilterName,
    QuickView,
    Swap,
    Refresh,
    ToggleHidden,
    NewTab,
    CloseTab,
    ReopenTab,
    JumpBack,
    SetJumpPoint,
    NextTab,
    PrevTab,
    MoveTabLeft,
    MoveTabRight,
    OpenInLeft,
    OpenInRight,
    OpenInOther,
    SyncOther,
    FolderHistory,
    Messages,
    FocusPath,
    FocusCmd,
    CmdHistory,
    NameToCmd,
    PathToCmd,
    CopyPaths,
    ClipCopy,
    ClipCut,
    ClipPaste,
    Preferences,
    SortName,
    SortExt,
    SortDate,
    SortSize,
    CalcAllSizes,
    Permissions,
    Favourite,
    Places,
    TogglePin,
    CloseOtherTabs,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    UserGuide,
    About,
    ReportProblem,
    Disclaimer,
    Licence,
    Licences,
    GoToFile,
    FileColors,
    AudioPlay,
    MultiRename,
    UserMenu,
    UserMenuEdit,
    Compare,
    Recorder,
    RecRecord,
    RecStop,
    AudioLoop,
    Connect,
    Pack,
    Unpack,
    ChecksumCreate,
    ChecksumVerify,
    GoToFolder,
    Popular,
    MusicPlay,
    MusicEnqueue,
    MusicToggle,
    MusicResume,
    MusicNext,
    MusicPrev,
    MusicQueue,
    Transfers,
    MusicFull,
    MusicSpectrum,
    MusicLevels,
}

/// One palette row: the command (None for a shortcut that only works in the panels, so marked),
/// its description and keys beyond those in the key table.
pub type PaletteRow = (Option<Cmd>, &'static str, &'static [&'static str]);

/// Commands, grouped, with their description, for the palette (F1), in 0.39.0's order and words.
/// Features not in the native version yet are left out.
pub const PALETTE: &[(&str, &[PaletteRow])] = &[
    (
        "Navigation",
        &[
            (Some(Cmd::Open), "Open folder / file", &[]),
            (Some(Cmd::Parent), "Parent folder", &[]),
            (Some(Cmd::Back), "History back", &[]),
            (Some(Cmd::Forward), "History forward", &[]),
            (Some(Cmd::Home), "Home folder", &[]),
            (Some(Cmd::Root), "Root folder", &[]),
            (Some(Cmd::SwitchPane), "Switch panel", &[]),
            (Some(Cmd::Swap), "Swap panels", &[]),
            (Some(Cmd::OpenInLeft), "Open in left panel", &[]),
            (Some(Cmd::OpenInRight), "Open in right panel", &[]),
            (Some(Cmd::OpenInOther), "Open folder under the cursor in the other panel", &[]),
            (Some(Cmd::SyncOther), "Show this folder in the other panel", &[]),
            (Some(Cmd::FolderHistory), "Folder history of this tab", &[]),
            (Some(Cmd::Places), "Places, favourites & mounts", &[]),
            (Some(Cmd::Favourite), "Add or remove favourite folder", &[]),
            (Some(Cmd::Popular), "Popular folders (most visited, also from zoxide)", &[]),
            (Some(Cmd::GoToFile), "Go to file: fuzzy search of every name below this folder, like fzf", &[]),
            (Some(Cmd::GoToFolder), "Go to folder: fuzzy, the ones you visit often first", &[]),
            (Some(Cmd::FocusPath), "Edit path", &[]),
            (Some(Cmd::Refresh), "Refresh", &[]),
            (None, "Quick search (↑↓ next match)", &["Typing"]),
        ],
    ),
    (
        "Selection",
        &[
            (Some(Cmd::ToggleSel), "Select and move down", &[]),
            (Some(Cmd::ToggleSelSize), "Select (+ folder size); plays audio in quick view", &[]),
            (None, "Extend selection", &["Shift+↑↓"]),
            (Some(Cmd::SelectAll), "Select all", &[]),
            (Some(Cmd::SelectPattern), "Select by mask", &[]),
            (Some(Cmd::DeselectPattern), "Deselect by mask", &[]),
            (Some(Cmd::InvertSel), "Invert selection", &[]),
            (Some(Cmd::Escape), "Clear selection", &[]),
            (Some(Cmd::CopyPaths), "Copy full paths", &[]),
        ],
    ),
    (
        "Files",
        &[
            (Some(Cmd::Rename), "Rename", &[]),
            (Some(Cmd::View), "View (lister)", &[]),
            (Some(Cmd::Edit), "Edit", &[]),
            (Some(Cmd::NewFile), "New file", &[]),
            (Some(Cmd::Copy), "Copy to other panel", &[]),
            (Some(Cmd::CopySame), "Copy in same folder", &[]),
            (Some(Cmd::Move), "Move / rename", &[]),
            (Some(Cmd::MkDir), "New folder", &[]),
            (Some(Cmd::Delete), "Move to Trash", &[]),
            (Some(Cmd::DeletePerm), "Delete permanently", &[]),
            (Some(Cmd::Permissions), "Permissions: read, write and execute", &[]),
            (Some(Cmd::ClipCopy), "Copy files", &[]),
            (Some(Cmd::ClipCut), "Cut files", &[]),
            (Some(Cmd::ClipPaste), "Paste files", &[]),
            (Some(Cmd::CalcAllSizes), "Calculate all folder sizes", &[]),
            (Some(Cmd::ChecksumCreate), "Create checksum file (SHA-256, MD5, BLAKE3, SFV…)", &[]),
            (Some(Cmd::ChecksumVerify), "Verify a checksum file, or a file against a pasted hash", &["Enter on a checksum file"]),
            (Some(Cmd::Pack), "Pack into an archive (zip, tar.gz, tar.xz, tar.zst, 7z)", &[]),
            (Some(Cmd::Unpack), "Unpack the selected archives (asks where to)", &[]),
            (None, "Open an archive as a folder (zip, tar.*, 7z, rar, iso)", &["Enter"]),
        ],
    ),
    (
        "Tools",
        &[
            (Some(Cmd::Terminal), "Terminal here", &[]),
            (Some(Cmd::Messages), "Messages: the notes and errors shown at the bottom of the window", &[]),
            (Some(Cmd::UserMenu), "User menu: your own commands (%f, %s, %d… macros)", &[]),
            (Some(Cmd::UserMenuEdit), "Edit the user menu", &[]),
            (Some(Cmd::Search), "Find files", &[]),
            (Some(Cmd::Filter), "Filter by file type", &[]),
            (Some(Cmd::FilterName), "Filter by name (* and ? wildcards)", &[]),
            (Some(Cmd::MultiRename), "Multi-rename tool", &[]),
            (Some(Cmd::Compare), "Compare folders", &[]),
            (Some(Cmd::Connect), "Connect to a server (SFTP)", &[]),
            (Some(Cmd::QuickView), "Quick view (plays audio files)", &[]),
            (Some(Cmd::AudioPlay), "Play or pause audio in quick view", &["Space"]),
            (Some(Cmd::AudioLoop), "Loop audio in quick view", &[]),
            (Some(Cmd::Recorder), "Recorder: record what you hear or an input", &[]),
            (Some(Cmd::RecRecord), "Recorder: record, pause, continue", &[]),
            (Some(Cmd::RecStop), "Recorder: stop and save", &[]),
            (Some(Cmd::FocusCmd), "Command line", &[]),
            (Some(Cmd::CmdHistory), "Command line history", &[]),
            (None, "Complete a file name in the command line", &["Tab"]),
            (Some(Cmd::NameToCmd), "Name to command line", &[]),
            (Some(Cmd::PathToCmd), "Full path to command line", &[]),
        ],
    ),
    (
        "Music",
        &[
            (Some(Cmd::MusicPlay), "Play the selected music (one file: the folder from there on); folders and .m3u playlists too", &[]),
            (Some(Cmd::MusicEnqueue), "Add the selected music to the queue", &[]),
            (Some(Cmd::MusicToggle), "Play or pause the music", &[]),
            (Some(Cmd::MusicResume), "Resume last played music", &[]),
            (Some(Cmd::MusicNext), "Next track", &[]),
            (Some(Cmd::MusicPrev), "Previous track (or back to the start)", &[]),
            (Some(Cmd::MusicQueue), "Show the queue in the other panel", &[]),
            (Some(Cmd::Transfers), "Transfers: running, queued and finished copies", &[]),
            (Some(Cmd::MusicFull), "Music player: the queue in the whole window (Esc returns)", &[]),
            (Some(Cmd::MusicSpectrum), "Music player: show or hide the spectrum", &[]),
            (Some(Cmd::MusicLevels), "Music player: show or hide the level meters and loudness", &[]),
            (None, "Play a playlist (.m3u, .m3u8)", &["Enter"]),
        ],
    ),
    (
        "Tabs",
        &[
            (Some(Cmd::NewTab), "New tab (copy of this one; or double-click a tab)", &[]),
            (Some(Cmd::CloseTab), "Close tab", &["Middle-click"]),
            (Some(Cmd::ReopenTab), "Reopen closed tab", &[]),
            (Some(Cmd::CloseOtherTabs), "Close other tabs", &[]),
            (Some(Cmd::TogglePin), "Pin or unpin tab (a pinned tab opens other folders in a new tab)", &[]),
            (Some(Cmd::NextTab), "Next tab", &[]),
            (Some(Cmd::PrevTab), "Previous tab", &[]),
            (Some(Cmd::MoveTabLeft), "Move tab left", &[]),
            (Some(Cmd::MoveTabRight), "Move tab right", &[]),
            (Some(Cmd::JumpBack), "Jump back to the tab’s home base", &[]),
            (Some(Cmd::SetJumpPoint), "Set the jump-back point here", &[]),
        ],
    ),
    (
        "View",
        &[
            (Some(Cmd::ToggleHidden), "Toggle hidden files", &[]),
            (Some(Cmd::SortName), "Sort by name", &[]),
            (Some(Cmd::SortExt), "Sort by extension", &[]),
            (Some(Cmd::SortDate), "Sort by date", &[]),
            (Some(Cmd::SortSize), "Sort by size", &[]),
            (Some(Cmd::ZoomIn), "Zoom in", &["Ctrl+wheel"]),
            (Some(Cmd::ZoomOut), "Zoom out", &[]),
            (Some(Cmd::ZoomReset), "Reset zoom", &[]),
            (Some(Cmd::Preferences), "Preferences (themes, zoom, file list, file colours, copy defaults)", &[]),
            (Some(Cmd::FileColors), "File colours", &[]),
            (Some(Cmd::Help), "Command palette", &[]),
            (Some(Cmd::UserGuide), "User guide (PDF)", &[]),
            (Some(Cmd::ReportProblem), "Report a problem (opens a form on GitHub)", &[]),
            (Some(Cmd::About), "About Qommander", &[]),
            (Some(Cmd::Disclaimer), "Disclaimer", &[]),
            (Some(Cmd::Licence), "Licence", &[]),
            (Some(Cmd::Licences), "Third-party licences", &[]),
            (Some(Cmd::Quit), "Exit", &[]),
        ],
    ),
];

const C: Modifiers = Modifiers::CTRL;
const S: Modifiers = Modifiers::SHIFT;
const A: Modifiers = Modifiers::ALT;
const N: Modifiers = Modifiers::NONE;

fn cs() -> Modifiers {
    Modifiers { ctrl: true, shift: true, command: true, ..Default::default() }
}

/// The key table: key, modifiers, command.
fn keymap() -> Vec<(Key, Modifiers, Cmd)> {
    use Cmd::*;
    use Key as K;
    vec![
        (K::ArrowUp, N, Up),
        (K::ArrowDown, N, Down),
        (K::PageUp, N, PageUp),
        (K::PageDown, N, PageDown),
        (K::Home, N, Top),
        (K::End, N, Bottom),
        (K::ArrowUp, S, SelUp),
        (K::ArrowDown, S, SelDown),
        (K::PageUp, S, SelPageUp),
        (K::PageDown, S, SelPageDown),
        (K::Home, S, SelTop),
        (K::End, S, SelBottom),
        (K::Enter, N, Open),
        (K::Backspace, N, Parent),
        (K::PageUp, C, Parent),
        (K::Tab, N, SwitchPane),
        (K::Tab, S, SwitchPane),
        (K::ArrowLeft, A, Back),
        (K::ArrowRight, A, Forward),
        (K::Backtick, C, Home),
        (K::Backslash, C, Root),
        (K::Insert, N, ToggleSel),
        (K::Space, N, ToggleSelSize),
        (K::A, C, SelectAll),
        (K::Escape, N, Escape),
        (K::F1, N, Help),
        (K::F1, S, UserGuide),
        (K::F2, N, Rename),
        (K::F6, S, Rename),
        (K::F3, N, View),
        (K::F4, N, Edit),
        (K::F4, S, NewFile),
        (K::F5, N, Copy),
        (K::F5, S, CopySame),
        (K::F6, N, Move),
        (K::F7, N, MkDir),
        (K::F8, N, Delete),
        (K::Delete, N, Delete),
        (K::F8, S, DeletePerm),
        (K::Delete, S, DeletePerm),
        (K::F9, N, Terminal),
        (K::F10, N, Quit),
        (K::F7, A, Search),
        (K::F, cs(), Search),
        (K::F, C, Filter),
        (K::I, C, FilterName),
        (K::Q, C, QuickView),
        (K::U, C, Swap),
        (K::R, C, Refresh),
        (K::H, C, ToggleHidden),
        (K::T, C, NewTab),
        (K::W, C, CloseTab),
        (K::T, cs(), ReopenTab),
        (K::J, C, JumpBack),
        (K::J, cs(), SetJumpPoint),
        (K::Tab, C, NextTab),
        (K::Tab, cs(), PrevTab),
        (K::PageUp, cs(), MoveTabLeft),
        (K::PageDown, cs(), MoveTabRight),
        (K::ArrowLeft, C, OpenInLeft),
        (K::ArrowRight, C, OpenInRight),
        (K::O, A, OpenInOther),
        (K::I, A, SyncOther),
        (K::H, Modifiers { alt: true, shift: true, ..Default::default() }, FolderHistory),
        (K::D, C, Places),
        (K::B, C, Favourite),
        (K::L, C, FocusPath),
        (K::E, C, FocusCmd),
        (K::H, A, CmdHistory),
        (K::Enter, C, NameToCmd),
        (K::Enter, cs(), PathToCmd),
        (K::C, cs(), CopyPaths),
        // These come as egui's Copy, Cut and Paste events (see panel_keys); listed for the key names.
        (K::C, C, ClipCopy),
        (K::X, C, ClipCut),
        (K::V, C, ClipPaste),
        (K::Comma, C, Preferences),
        (K::F3, C, SortName),
        (K::F4, C, SortExt),
        (K::F5, C, SortDate),
        (K::F6, C, SortSize),
        (K::Enter, Modifiers { alt: true, shift: true, ..Default::default() }, CalcAllSizes),
        (K::G, C, GoToFile),
        (K::N, C, Connect),
        (K::F5, A, Pack),
        (K::P, A, Pack),
        (K::P, C, AudioPlay),
        (K::P, cs(), AudioLoop),
        (K::F9, A, Unpack),
        (K::U, A, Unpack),
        (K::K, C, ChecksumCreate),
        (K::K, cs(), ChecksumVerify),
        (K::R, cs(), Recorder),
        (K::M, C, MultiRename),
        (K::F2, C, UserMenu),
        (K::F2, Modifiers::SHIFT, Compare),
        (K::R, A, RecRecord),
        (K::S, A, RecStop),
        (K::C, A, GoToFolder),
        (K::ArrowDown, A, Popular),
        (K::Enter, A, MusicPlay),
        (K::Q, A, MusicEnqueue),
        (K::M, A, MusicToggle),
        (K::N, A, MusicNext),
        (K::B, A, MusicPrev),
        (K::Q, Modifiers { alt: true, shift: true, ..Default::default() }, MusicQueue),
        (K::M, Modifiers { alt: true, shift: true, ..Default::default() }, MusicFull),
    ]
}

pub fn for_key(key: Key, mods: Modifiers) -> Option<Cmd> {
    let norm = |m: Modifiers| (m.ctrl || m.command, m.shift, m.alt);
    keymap().into_iter().find(|(k, m, _)| *k == key && norm(*m) == norm(mods)).map(|(.., c)| c)
}

/// "Ctrl+Shift+F5" for each key bound to `cmd`.
pub fn keys_for(cmd: Cmd) -> Vec<String> {
    let mut out: Vec<String> = keymap()
        .into_iter()
        .filter(|(.., c)| *c == cmd)
        .map(|(k, m, _)| {
            let mut s = String::new();
            if m.ctrl || m.command {
                s.push_str("Ctrl+");
            }
            if m.alt {
                s.push_str("Alt+");
            }
            if m.shift {
                s.push_str("Shift+");
            }
            s.push_str(match k {
                Key::ArrowUp => "↑",
                Key::ArrowDown => "↓",
                Key::ArrowLeft => "←",
                Key::ArrowRight => "→",
                Key::PageUp => "PgUp",
                Key::PageDown => "PgDn",
                Key::Escape => "Esc",
                Key::Delete => "Del",
                Key::Backtick => "`",
                Key::Backslash => "\\",
                Key::Comma => ",",
                k => k.name(),
            });
            s
        })
        .collect();
    match cmd {
        Cmd::ZoomIn => out.push("Ctrl++".into()),
        Cmd::ZoomOut => out.push("Ctrl+-".into()),
        Cmd::ZoomReset => out.push("Ctrl+0".into()),
        Cmd::SelectPattern => out.push("+".into()),
        Cmd::DeselectPattern => out.push("-".into()),
        Cmd::InvertSel => out.push("*".into()),
        _ => {}
    }
    out
}

pub fn step_zoom(app: &mut App, dir: i32) {
    const STEPS: [f32; 11] = [0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5];
    let z = app.settings.zoom;
    let next = match dir {
        0 => 1.0,
        d if d > 0 => STEPS.iter().copied().find(|s| *s > z + 0.001).unwrap_or(z),
        _ => STEPS.iter().rev().copied().find(|s| *s < z - 0.001).unwrap_or(z),
    };
    app.set_zoom(next);
}

fn move_cursor(app: &mut App, delta: isize, select: bool) {
    let page = app.pane().page_rows.max(1) as isize;
    let delta = match delta {
        isize::MAX => isize::MAX / 2,
        isize::MIN => isize::MIN / 2,
        d if d.abs() == 1000 => d.signum() * page,
        d => d,
    };
    let tab = app.tab_mut();
    let from = tab.cursor;
    let to = (from as isize).saturating_add(delta).clamp(0, tab.len().saturating_sub(1) as isize) as usize;
    if select {
        // Shift+movement marks from where the cursor was up to (not including) where it lands,
        // like holding Insert.
        let on = !tab.selected.contains(&tab.row(from).name);
        let (a, b) = if to > from { (from, to) } else { (to + 1, from + 1) };
        for i in a..b.min(tab.len()) {
            tab.set_selected(i, on);
        }
        if to == from {
            tab.set_selected(from, on);
        }
    }
    tab.set_cursor(to as isize);
    app.quick.stale = true;
}

pub fn add_tab(app: &mut App) {
    let p = app.pane_mut();
    let t = p.tab().duplicate();
    p.tabs.insert(p.cur + 1, t);
    p.cur += 1;
    app.save_soon();
}

fn switch_tab(app: &mut App, i: usize) {
    let p = app.pane_mut();
    if i < p.tabs.len() && i != p.cur {
        p.cur = i;
        p.qs = None;
        p.watched = None;
        let a = app.active;
        app.refresh(a);
        app.quick.stale = true;
        app.save_soon();
    }
}

pub fn close_tab(app: &mut App, pi: usize, i: usize) {
    let p = &mut app.panes[pi];
    if p.tabs.len() <= 1 {
        return;
    }
    let t = p.tabs.remove(i);
    CLOSED.with(|c| c.borrow_mut().push((pi, t.saved())));
    if p.cur >= p.tabs.len() || p.cur > i {
        p.cur = p.cur.saturating_sub(1);
    }
    p.watched = None;
    app.refresh(pi);
    app.save_soon();
}

thread_local! {
    static CLOSED: std::cell::RefCell<Vec<(usize, super::settings::SavedTab)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn targets_paths(app: &App) -> Vec<String> {
    let t = app.tab();
    t.targets().iter().map(|r| t.full(&r.name)).collect()
}

/// Shift+F2: in each panel, selects the files missing on the other side or newer than there
/// (2 s leeway for FAT times; the same time but another size counts too), as 0.39.0 does.
fn compare(app: &mut App) {
    use std::collections::HashMap;
    let files = |t: &super::pane::Tab| -> HashMap<String, (i64, u64)> { t.rows().filter(|r| !r.is_dir && !r.up).map(|r| (r.name.clone(), (r.mtime, r.size))).collect() };
    let (left, right) = (files(app.panes[0].tab()), files(app.panes[1].tab()));
    let newer = |mine: &HashMap<String, (i64, u64)>, theirs: &HashMap<String, (i64, u64)>| -> Vec<String> {
        mine.iter()
            .filter(|(n, (t, s))| theirs.get(*n).is_none_or(|(ot, os)| *t > ot + 2 || ((t - ot).abs() <= 2 && s != os)))
            .map(|(n, _)| n.clone())
            .collect()
    };
    let (a, b) = (newer(&left, &right), newer(&right, &left));
    let (na, nb) = (a.len(), b.len());
    for (i, names) in [(0, a), (1, b)] {
        let t = app.panes[i].tab_mut();
        t.selected.clear();
        t.selected.extend(names);
    }
    app.toast(if na + nb > 0 {
        format!("Selected {na} file(s) left and {nb} right that are newer or missing on the other side")
    } else {
        "Directories contain identical files".to_string()
    });
}

fn describe(rows: &[super::pane::Row]) -> String {
    if rows.len() == 1 { format!("“{}”", rows[0].name) } else { format!("{} items", rows.len()) }
}

/// Opens what is under the cursor: a folder, an archive as a folder, or a file in its app.
fn open_cursor(app: &mut App) {
    let Some(r) = app.tab().cursor_row().cloned() else {
        return;
    };
    let a = app.active;
    if r.up {
        go_parent(app);
        return;
    }
    let path = app.tab().full(&r.name);
    if r.is_dir {
        app.load_dir(a, path, LoadOpts::default());
        return;
    }
    if crate::archive::kind_of(&r.name).is_some() && !fmt::is_proton(&path) {
        app.load_dir(a, path, LoadOpts::default());
        return;
    }
    if super::tools::sum_of_name(&r.name).is_some() && app.tab().archive.is_none() && !fmt::is_remote(&path) {
        super::tools::verify_file(app, path, r.name);
        return;
    }
    // A playlist plays in the music player.
    if super::music::is_playlist(&r.name) && app.tab().archive.is_none() && !fmt::is_remote(&path) {
        super::music::start(app, vec![path], false, None);
        return;
    }
    if fmt::is_remote(&path) && app.tab().archive.is_none() {
        super::servers::edit_remote(app, path, true);
        return;
    }
    if app.tab().archive.is_some() || fmt::is_remote(&path) {
        app.toast("Copy the file out first to open it in an app (F5)");
        return;
    }
    app.spawn(
        move || crate::system::open_path(path),
        |app, r| {
            if let Err(e) = r {
                app.error(e);
            }
        },
    );
}

fn go_parent(app: &mut App) {
    let a = app.active;
    let t = app.tab();
    if t.list.is_some() {
        let p = t.path.clone();
        app.tab_mut().list = None;
        app.load_dir(a, p, LoadOpts::default());
        return;
    }
    if fmt::is_root(&t.path) {
        return;
    }
    let up = fmt::parent(&t.path);
    app.load_dir(a, up, LoadOpts::default());
}

fn go_history(app: &mut App, d: isize) {
    let a = app.active;
    let t = app.tab();
    let from = t.going.filter(|_| t.reading.is_some()).unwrap_or(t.hpos);
    let to = from as isize + d;
    if to < 0 || to as usize >= t.history.len() {
        return;
    }
    let path = t.history[to as usize].clone();
    app.load_dir(a, path, LoadOpts { no_history: true, hpos: Some(to as usize), ..Default::default() });
}

/// Adds up what is in the folders `names` of panel `pi`, a few at a time.
fn calc_sizes(app: &mut App, pi: usize, names: Vec<String>) {
    let tab = app.panes[pi].tab();
    let (tab_id, dir) = (tab.id, tab.path.clone());
    let folders = names.into_iter().map(|n| (tab.full(&n), n)).collect();
    app.spawn_each(
        folders,
        4,
        |(path, _): &(String, String)| crate::fsops::dir_size(path.clone(), None).bytes,
        move |app, (_, name), bytes| {
            // Only where it was asked for: the tab may show another folder by now, with one
            // of the same name.
            if let Some(t) = app.panes[pi].tabs.iter_mut().find(|t| t.id == tab_id && t.path == dir) {
                t.dir_sizes.insert(name, bytes);
                if t.sort.key == "size" {
                    t.resort();
                }
            }
        },
    );
}

pub fn run(app: &mut App, cmd: Cmd) {
    use Cmd::*;
    let a = app.active;
    match cmd {
        Up => move_cursor(app, -1, false),
        Down => move_cursor(app, 1, false),
        PageUp => move_cursor(app, -1000, false),
        PageDown => move_cursor(app, 1000, false),
        Top => move_cursor(app, isize::MIN, false),
        Bottom => move_cursor(app, isize::MAX, false),
        SelUp => move_cursor(app, -1, true),
        SelDown => move_cursor(app, 1, true),
        SelPageUp => move_cursor(app, -1000, true),
        SelPageDown => move_cursor(app, 1000, true),
        SelTop => move_cursor(app, isize::MIN, true),
        SelBottom => move_cursor(app, isize::MAX, true),
        Open => open_cursor(app),
        Parent => go_parent(app),
        // In music mode the file panel is hidden: Tab has nowhere to go.
        SwitchPane if app.music.full => {}
        SwitchPane => {
            let o = app.other();
            app.set_active(o);
        }
        MusicPlay => super::music::play_selection(app, false),
        MusicEnqueue => super::music::play_selection(app, true),
        MusicToggle => super::music::toggle(app),
        MusicResume => super::music::resume(app),
        MusicNext => super::music::next(app),
        MusicPrev => super::music::prev(app),
        MusicQueue => super::music::toggle_queue(app, None),
        Transfers => app.jobs.window = true,
        MusicFull => super::music::toggle_full(app),
        MusicSpectrum => super::music::toggle_analysis(app, true),
        MusicLevels => super::music::toggle_analysis(app, false),
        Back => go_history(app, -1),
        Forward => go_history(app, 1),
        Home => app.load_dir(a, "~".into(), LoadOpts::default()),
        Root => app.load_dir(a, "/".into(), LoadOpts::default()),
        ToggleSel => {
            let c = app.tab().cursor;
            app.tab_mut().toggle_selected(c);
            move_cursor(app, 1, false);
        }
        ToggleSelSize => {
            let c = app.tab().cursor;
            let r = app.tab().row(c).clone();
            app.tab_mut().toggle_selected(c);
            if r.is_dir && !r.up && app.tab().selected.contains(&r.name) {
                calc_sizes(app, a, vec![r.name]);
            }
        }
        SelectAll => {
            let t = app.tab_mut();
            let names: Vec<String> = t.rows().filter(|r| !r.up).map(|r| r.name.clone()).collect();
            t.selected.extend(names);
        }
        SelectPattern | DeselectPattern => {
            let on = cmd == SelectPattern;
            let mask = app.settings.select_mask.clone();
            app.dialogs.push(Dialog::ask(if on { "Select" } else { "Deselect" }, "Files matching (e.g. *.txt;*.md)", &mask, move |app, text| {
                let n = app.tab_mut().select_mask(&text, on);
                app.settings.select_mask = text;
                app.save_soon();
                app.toast(format!("{n} {}", if on { "selected" } else { "deselected" }));
            }));
        }
        InvertSel => app.tab_mut().invert_selection(),
        Escape => {
            if app.stop_waiting() {
                return;
            }
            let p = app.pane_mut();
            if p.quick_view {
                p.quick_view = false;
            } else if !p.tab().filter.is_empty() || p.filter_open || p.filter_editing {
                p.filter_open = false;
                p.filter_editing = false;
                p.tab_mut().filter.clear();
                p.tab_mut().resort();
            } else {
                p.tab_mut().selected.clear();
            }
            let o = app.other();
            app.panes[o].quick_view = false;
        }
        Help => app.dialogs.push(Dialog::palette()),
        Rename => {
            let Some(r) = app.tab().cursor_row().cloned().filter(|r| !r.up) else {
                return;
            };
            if app.tab().archive.is_some() {
                app.toast("Archives open read-only: copy the files out to change them");
                return;
            }
            let dir = app.tab().path.clone();
            let base_len = r.base.chars().count();
            let (label, value) = (format!("New name for “{}”", r.name), r.name.clone());
            app.dialogs.push(Dialog::ask_select("Rename", &label, &value, Some(base_len), move |app, name| {
                let name = name.trim().to_string();
                if name.is_empty() || name == r.name {
                    return;
                }
                let (from, to) = (fmt::join(&dir, &r.name), fmt::resolve(&dir, &name));
                let focus = fmt::base_name(&to).to_string();
                let dir2 = dir.clone();
                app.spawn(
                    move || crate::fsops::rename_path(from, to),
                    move |app, res| match res {
                        Ok(()) => {
                            for i in 0..2 {
                                if app.panes[i].tab().path == dir2 {
                                    let p = dir2.clone();
                                    app.load_dir(i, p, LoadOpts { focus: Some(focus.clone()), silent: true, no_history: true, ..Default::default() });
                                }
                            }
                        }
                        Err(e) => app.error(e),
                    },
                );
            }));
        }
        View => super::viewer::open_viewer(app),
        Edit => {
            let Some(r) = app.tab().cursor_row().cloned().filter(|r| !r.up && !r.is_dir) else {
                return;
            };
            let path = app.tab().full(&r.name);
            if app.tab().archive.is_some() {
                app.toast("Archives open read-only: copy the file out first to edit it (F5)");
                return;
            }
            if fmt::is_remote(&path) {
                super::servers::edit_remote(app, path, false);
                return;
            }
            if let Err(e) = crate::system::edit_path(path) {
                app.error(e);
            }
        }
        NewFile | MkDir => {
            if app.tab().archive.is_some() {
                app.toast("Archives open read-only");
                return;
            }
            let dir = app.tab().path.clone();
            let folder = cmd == MkDir;
            let enter = app.settings.mkdir_enter;
            app.dialogs.push(Dialog::ask(
                if folder { "New folder" } else { "New file" },
                if folder { "Folder name (a/b/c creates nested folders)" } else { "File name" },
                "",
                move |app, name| {
                    let name = name.trim().to_string();
                    if name.is_empty() {
                        return;
                    }
                    let path = fmt::resolve(&dir, &name);
                    let first = name.split('/').next().unwrap_or(&name).to_string();
                    let p2 = path.clone();
                    let dir2 = dir.clone();
                    app.spawn(
                        move || {
                            if folder { crate::fsops::make_dir(p2) } else { crate::fsops::create_file(p2) }
                        },
                        move |app, res| match res {
                            Err(e) => app.error(e),
                            Ok(()) => {
                                let a = app.active;
                                if folder && enter {
                                    app.load_dir(a, path, LoadOpts::default());
                                } else {
                                    app.load_dir(a, dir2, LoadOpts { focus: Some(first), silent: true, no_history: true, ..Default::default() });
                                }
                                let o = app.other();
                                app.refresh(o);
                            }
                        },
                    );
                },
            ));
        }
        Copy | Move | CopySame => transfer(app, cmd),
        Delete | DeletePerm => delete(app, cmd == DeletePerm),
        Permissions => permissions(app),
        Terminal => {
            let dir = app.tab().real_dir();
            if fmt::is_remote(&dir) {
                app.toast("A terminal opens on this computer only");
                return;
            }
            if let Err(e) = crate::system::open_terminal(dir, (!app.settings.terminal.is_empty()).then(|| app.settings.terminal.clone())) {
                app.error(e);
            }
        }
        Quit => {
            if app.busy() {
                ask_quit(app);
            } else {
                quit(app);
            }
        }
        Search => super::finders::find_dialog(app),
        Connect => super::servers::connect_dialog(app, None),
        FileColors => super::colors::dialog(app),
        Recorder => super::recorder::toggle(app, None),
        RecRecord => super::recorder::record(app, false),
        RecStop => super::recorder::stop(app),
        MultiRename => super::rename::open(app),
        UserMenu => super::usermenu::show(app),
        UserMenuEdit => super::usermenu::edit(app),
        Compare => compare(app),
        AudioPlay => super::audio::toggle_play(app),
        AudioLoop => super::audio::toggle_loop(app),
        Pack => super::tools::pack_dialog(app),
        Unpack => super::tools::unpack_dialog(app),
        ChecksumCreate => super::tools::create_checksums(app),
        ChecksumVerify => super::tools::verify_cursor(app),
        GoToFile => super::finders::fuzzy_dialog(app, false),
        GoToFolder => super::finders::fuzzy_dialog(app, true),
        Popular => super::finders::popular_dialog(app),
        Filter | FilterName => {
            let p = app.pane_mut();
            p.filter_open = true;
            p.filter_editing = true;
            let mode = if cmd == Filter { FilterMode::Types } else { FilterMode::Name };
            // As in 0.39.0: switching between types and names starts afresh.
            if p.tab().filter_mode != mode {
                p.tab_mut().filter_mode = mode;
                if !p.tab().filter.is_empty() {
                    p.tab_mut().filter.clear();
                    p.tab_mut().resort();
                }
            }
        }
        QuickView => {
            let o = app.other();
            if !app.panes[o].quick_view && super::recorder::pane(app).is_some() && !super::recorder::close(app) {
                return;
            }
            if app.panes[o].queue_view {
                super::music::toggle_queue(app, Some(false));
            }
            app.panes[o].quick_view = !app.panes[o].quick_view;
            app.quick.stale = true;
        }
        Swap => {
            app.panes.swap(0, 1);
            app.panes[0].id = "left";
            app.panes[1].id = "right";
            for p in &mut app.panes {
                p.watched = None;
            }
            app.active = 1 - app.active;
            app.refresh_all();
            app.save_soon();
        }
        Refresh => app.refresh_all(),
        ToggleHidden => {
            app.settings.show_hidden = !app.settings.show_hidden;
            app.toast(if app.settings.show_hidden { "Showing hidden files" } else { "Hiding hidden files" });
            app.refresh_all();
            app.save_soon();
        }
        NewTab => add_tab(app),
        CloseTab => {
            let cur = app.pane().cur;
            close_tab(app, a, cur);
        }
        ReopenTab => {
            if let Some((pi, t)) = CLOSED.with(|c| c.borrow_mut().pop()) {
                let p = &mut app.panes[pi];
                p.tabs.insert(p.cur + 1, Tab::from_saved(&t));
                p.cur += 1;
                p.watched = None;
                app.set_active(pi);
                app.refresh(pi);
            }
        }
        JumpBack => {
            let j = app.tab().jump.clone();
            if !j.is_empty() {
                app.load_dir(a, j, LoadOpts::default());
            }
        }
        SetJumpPoint => {
            let p = app.tab().path.clone();
            app.toast(format!("Jump-back point set: Ctrl+J returns to {}", fmt::tilde(&p)));
            app.tab_mut().jump = p;
            app.save_soon();
        }
        NextTab | PrevTab => {
            let p = app.pane();
            let n = p.tabs.len();
            let i = if cmd == NextTab { (p.cur + 1) % n } else { (p.cur + n - 1) % n };
            switch_tab(app, i);
        }
        MoveTabLeft | MoveTabRight => {
            let p = app.pane_mut();
            let to = if cmd == MoveTabLeft { p.cur.checked_sub(1) } else { Some(p.cur + 1).filter(|&i| i < p.tabs.len()) };
            if let Some(to) = to {
                p.tabs.swap(p.cur, to);
                p.cur = to;
                app.save_soon();
            }
        }
        OpenInLeft | OpenInRight | OpenInOther => {
            let target = match cmd {
                OpenInLeft => 0,
                OpenInRight => 1,
                _ => app.other(),
            };
            let t = app.tab();
            let path = match t.cursor_row() {
                Some(r) if r.up => fmt::parent(&t.path),
                Some(r) if r.is_dir => t.full(&r.name),
                _ => t.path.clone(),
            };
            app.load_dir(target, path, LoadOpts::default());
        }
        SyncOther => {
            let (o, p) = (app.other(), app.tab().path.clone());
            app.load_dir(o, p, LoadOpts::default());
        }
        FolderHistory => app.dialogs.push(Dialog::folder_history(app)),
        Messages => {
            app.unseen_errors = 0;
            app.dialogs.push(Dialog::messages(app));
        }
        Places => {
            let a = app.active;
            let at = app.menu_anchor(a, true);
            super::menu::places(app, a, at, true);
        }
        Favourite => {
            let p = app.tab().path.clone();
            if let Some(i) = app.settings.favourites.iter().position(|f| f.path == p) {
                app.settings.favourites.remove(i);
                app.toast(format!("Removed {} from favourites", fmt::tilde(&p)));
                app.save_soon();
            } else {
                // As in 0.39.0: asks for the name it shows under in Places.
                let name = fmt::base_name(&p).to_string();
                let name = if name.is_empty() { "/".to_string() } else { name };
                let d = Dialog::ask("Add to favourites", &format!("Name for {}", fmt::tilde(&p)), &name, move |app, name| {
                    let name = if name.trim().is_empty() { p.clone() } else { name.trim().to_string() };
                    app.settings.favourites.push(super::settings::Favourite { name, path: p.clone() });
                    app.toast(format!("Added {} to favourites (Ctrl+D)", fmt::tilde(&p)));
                    app.save_soon();
                });
                app.dialogs.push(d);
            }
        }
        FocusPath => {
            let p = app.tab().path.clone();
            app.pane_mut().path_edit = Some(p);
            app.pane_mut().path_focus = true;
        }
        FocusCmd => app.cmd_focus = true,
        CmdHistory => super::cmdline::history(app),
        NameToCmd | PathToCmd => {
            if let Some(r) = app.tab().cursor_row().filter(|r| !r.up) {
                let text = if cmd == PathToCmd { app.tab().full(&r.name) } else { r.name.clone() };
                let q = super::usermenu::shell_quote(&text);
                if !app.cmdline.is_empty() && !app.cmdline.ends_with(' ') {
                    app.cmdline.push(' ');
                }
                app.cmdline.push_str(&q);
                app.cmdline.push(' ');
                app.cmd_focus = true;
            }
        }
        ClipCopy => super::dnd::clip_store(app, false),
        ClipCut => super::dnd::clip_store(app, true),
        ClipPaste => super::dnd::clip_paste(app),
        CopyPaths => {
            let paths = targets_paths(app);
            if !paths.is_empty() {
                app.ctx.copy_text(paths.join("\n"));
                app.toast(format!("Copied {} path{}", paths.len(), if paths.len() == 1 { "" } else { "s" }));
            }
        }
        Preferences => {
            let d = Dialog::preferences(app);
            app.dialogs.push(d);
        },
        SortName | SortExt | SortDate | SortSize => {
            let key = match cmd {
                SortExt => "ext",
                SortDate => "date",
                SortSize => "size",
                _ => "name",
            };
            app.tab_mut().set_sort(key);
            app.save_soon();
        }
        CalcAllSizes => {
            let names: Vec<String> = app.tab().rows().filter(|r| r.is_dir && !r.up).map(|r| r.name.clone()).collect();
            calc_sizes(app, a, names);
        }
        TogglePin => {
            let t = app.tab_mut();
            t.pinned = !t.pinned;
            app.save_soon();
        }
        CloseOtherTabs => {
            let p = app.pane_mut();
            let keep = p.tabs.remove(p.cur);
            p.tabs = vec![keep];
            p.cur = 0;
            app.save_soon();
        }
        ZoomIn => step_zoom(app, 1),
        ZoomOut => step_zoom(app, -1),
        ZoomReset => step_zoom(app, 0),
        UserGuide => super::legal::user_guide(app),
        About => super::legal::about(app),
        ReportProblem => super::legal::report(app),
        Disclaimer => super::legal::disclaimer(app, false),
        Licence => super::legal::text(app, "license"),
        Licences => super::legal::text(app, "licences"),
    }
}

/// What follows `cd`, with quotes and backslashes undone as the shell (and Tab completion)
/// mean them, and whether something outside them would make it more than one command. A quote
/// that is never closed is part of the name (Bob's).
fn cd_argument(rest: &str) -> (String, bool) {
    let (mut name, mut more, mut quote) = (String::new(), false, None);
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') if chars.peek().is_some_and(|n| "\"\\$`".contains(*n)) => name.extend(chars.next()),
            (Some(_), c) => name.push(c),
            (None, '\'' | '"') if chars.clone().any(|n| n == c) => quote = Some(c),
            (None, '\\') => name.push(chars.next().unwrap_or('\\')),
            (None, c) => {
                more |= "&;|<>".contains(c);
                name.push(c);
            }
        }
    }
    (name, more)
}

/// F5 / F6 / Shift+F5: asks where to, then queues the job.
fn transfer(app: &mut App, cmd: Cmd) {
    let rows = app.tab().targets();
    if rows.is_empty() {
        return;
    }
    let op = if cmd == Cmd::Move { "move" } else { "copy" };
    if op == "move" && app.tab().archive.is_some() {
        app.toast("Archives open read-only: copy the files out instead");
        return;
    }
    let src_dir = app.tab().path.clone();
    let sources: Vec<String> = rows.iter().map(|r| fmt::join(&src_dir, &r.name)).collect();
    let dest = if cmd == Cmd::CopySame {
        if rows.len() == 1 { fmt::join(&src_dir, &format!("Copy of {}", rows[0].name)) } else { src_dir.clone() }
    } else {
        let other = app.panes[app.other()].tab();
        if other.list.is_some() || other.archive.is_some() { String::new() } else { format!("{}/", other.path.trim_end_matches('/')) }
    };
    transfer_dialog(app, op, &rows, sources, dest, src_dir, false);
}

/// The copy or move dialog for `rows` (also for rows dropped on a panel or a folder).
pub fn transfer_dialog(app: &mut App, op: &str, rows: &[super::pane::Row], sources: Vec<String>, dest: String, src_dir: String, from_archive: bool) {
    if op == "move" && from_archive {
        app.error("Files can only be copied out of an archive (F5), not moved: archives are read-only here.");
        return;
    }
    let title = format!("{} {}", if op == "move" { "Move" } else { "Copy" }, describe(rows));
    let conflict = app.settings.conflict.clone();
    let verify = app.settings.verify.clone();
    app.dialogs.push(Dialog::transfer(title, op, sources, dest, conflict, verify, src_dir));
}

/// Closes the app, whatever is running.
pub fn quit(app: &mut App) {
    // A recording still running is finished and kept.
    super::recorder::quit(app);
    app.quit = true;
}

/// Asks first; once, however often closing is tried.
pub fn ask_quit(app: &mut App) {
    if !app.dialogs.iter().any(|d| matches!(d.kind, super::dialogs::Kind::Quit)) {
        app.dialogs.push(Dialog::quit());
    }
}

/// Starts a copy or move job (called by the transfer dialog).
pub fn start_transfer(app: &mut App, op: &str, sources: Vec<String>, dest: String, conflict: &str, verify: &str) {
    let opv: Result<crate::transfer::Op, _> = serde_json::from_value(op.into());
    let conf: Result<crate::transfer::Conflict, _> = serde_json::from_value(conflict.into());
    let (Ok(opv), Ok(conf)) = (opv, conf) else {
        app.error("unknown copy option");
        return;
    };
    let verify: Option<crate::hash::Algo> = if verify.is_empty() { None } else { serde_json::from_value(verify.into()).ok() };
    let jobs = app.handle.state::<crate::jobs::Jobs>();
    let id = crate::jobs::start_transfer(app.handle.clone(), jobs, opv, sources.clone(), dest.clone(), conf, verify, None, false);
    app.jobs.track(id, op, super::jobs::name_of(&sources, "items"));
    let cant = sources.iter().chain([&dest]).any(|p| fmt::is_proton(p)) || app.tab().archive.is_some();
    if conf == crate::transfer::Conflict::Ask && cant {
        app.toast("This job can't ask: files already there are skipped");
    }
}

fn permissions(app: &mut App) {
    let rows = app.tab().targets();
    if rows.is_empty() {
        return;
    }
    let paths = targets_paths(app);
    if app.tab().archive.is_some() || paths.iter().any(|p| fmt::is_proton(p)) {
        app.toast("Permissions can't be changed in archives or on Proton Drive");
        return;
    }
    let (dir, what) = (app.tab().path.clone(), describe(&rows));
    super::perms::open(app, paths, dir, what);
}

fn delete(app: &mut App, permanent: bool) {
    let rows = app.tab().targets();
    if rows.is_empty() {
        return;
    }
    if app.tab().archive.is_some() {
        app.toast("Archives open read-only");
        return;
    }
    let paths = targets_paths(app);
    let remote = paths.iter().any(|p| fmt::is_server(p));
    let permanent = permanent || remote;
    let what = describe(&rows);
    let (title, text, ok) = if permanent {
        ("Delete permanently", format!("Delete {what} permanently? This can't be undone."), "Delete")
    } else {
        ("Move to Trash", format!("Move {what} to the Trash?"), "Move to Trash")
    };
    let dir = app.tab().path.clone();
    app.dialogs.push(Dialog::confirm(title, &text, ok, permanent, move |app| {
        let n = paths.len();
        app.toast(format!("Deleting {n} item{}…", if n == 1 { "" } else { "s" }));
        run_delete(app, paths, permanent, false, what, dir);
    }));
}

/// Deletes on a thread. A read-only folder in the way is asked about first, with nothing
/// deleted until then.
fn run_delete(app: &mut App, paths: Vec<String>, permanent: bool, unlock: bool, what: String, dir: String) {
    let (all, label) = (paths.clone(), format!("Deleting · {what}"));
    app.spawn_work(
        label,
        move || {
            if unlock {
                return (None, crate::fsops::delete_unlocked(paths, permanent));
            }
            match crate::fsops::locked_for_delete(&paths, permanent) {
                Some(folder) => (Some(folder), Ok(())),
                None => (None, crate::fsops::delete_paths(paths, permanent)),
            }
        },
        move |app, (locked, res)| {
            if let Some(folder) = locked {
                let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
                let (then, ok) = if permanent {
                    (format!("delete {what} permanently? This can't be undone."), "Allow and delete")
                } else {
                    (format!("move {what} to the Trash? Folders stay writable there, so the Trash can be emptied."), "Allow and move to Trash")
                };
                let text = format!("The folder \u{201c}{name}\u{201d} is read-only. Allow writing and {then}");
                app.dialogs.push(Dialog::confirm("Read-only folder", &text, ok, permanent, move |app| run_delete(app, all, permanent, true, what, dir)));
                return;
            }
            if let Err(e) = res {
                app.error(e);
            }
            app.refresh_showing(&[dir]);
            let o = app.other();
            app.refresh(o);
        },
    );
}

/// The command line: `cd dir` navigates, anything else runs via sh in the active folder.
pub fn run_command_line(app: &mut App, line: String) {
    let line = line.trim().to_string();
    if line.is_empty() {
        return;
    }
    app.settings.cmd_history.retain(|h| *h != line);
    app.settings.cmd_history.push(line.clone());
    let excess = app.settings.cmd_history.len().saturating_sub(200);
    app.settings.cmd_history.drain(..excess);
    app.save_soon();
    let a = app.active;
    let dir = app.tab().real_dir();
    if line == "cd" || line.starts_with("cd ") {
        let (name, more) = cd_argument(line[2..].trim());
        let to = if name.is_empty() { "~".to_string() } else { fmt::resolve(&dir, &name) };
        // "cd a && ls" is for the shell; "cd R&D" is a folder.
        if !more || fmt::is_remote(&to) || crate::fsops::expand(&to).is_dir() {
            app.load_dir(a, to, LoadOpts::default());
            return;
        }
    }
    if fmt::is_remote(&dir) {
        app.toast("Commands run on this computer only");
        return;
    }
    if let Err(e) = crate::system::run_command(line, dir) {
        app.error(e);
    }
    app.refresh_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cd_takes() {
        let plain = |s: &str| (s.to_string(), false);
        assert_eq!(cd_argument("My\\ Folder/"), plain("My Folder/"));
        assert_eq!(cd_argument("'My Folder'"), plain("My Folder"));
        assert_eq!(cd_argument("\"a \\\"b\\\"\"/c"), plain("a \"b\"/c"));
        assert_eq!(cd_argument("My Folder"), plain("My Folder"));
        assert_eq!(cd_argument("Bob's stuff"), plain("Bob's stuff"));
        assert_eq!(cd_argument("R\\&D"), plain("R&D"));
        assert_eq!(cd_argument("R&D"), ("R&D".into(), true));
        assert_eq!(cd_argument("a && ls"), ("a && ls".into(), true));
    }
}
