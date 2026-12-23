// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

// While the native window is being built, backend functions it doesn't call yet are expected.
// Remove once every feature of the web UI is ported.
#![allow(dead_code)]

mod archive;
mod bus;
mod audioinfo;
mod audiolevels;
mod spectrum;
mod checksum;
mod clip;
mod fsops;
mod fuzzy;
mod hash;
mod highlight;
mod instance;
mod jobs;
mod known_hosts;
mod legal;
mod mpris;
mod notice;
mod music;
mod player;
mod pwcat;
mod docview;
mod recorder;
mod report;
mod search;
mod proton;
mod proton_jobs;
mod remote_edit;
mod sftp;
mod space;
mod system;
#[cfg(test)]
mod testtree;
mod themes;
mod transfer;
mod udisks;
mod usermenu;
mod vfs;
mod viewer;
mod ui;
mod watch;
mod when_done;

use bus::Manager;
use eframe::egui;

/// Qommander was called xcommander up to 0.15. Moves its settings, disclaimer acceptance and
/// cache to the new names, once, so an upgrade keeps them.
fn migrate_from_xcommander() {
    let dirs = [
        (dirs::config_dir(), "xcommander", "qommander"),
        (dirs::data_dir(), "se.qutrit.xcommander", "se.qutrit.qommander"),
        (dirs::cache_dir(), "xcommander", "qommander"),
    ];
    for (base, old, new) in dirs {
        let Some(base) = base else { continue };
        let (old, new) = (base.join(old), base.join(new));
        if old.is_dir() && !new.exists() {
            let _ = std::fs::rename(old, new);
        }
    }
}

fn main() -> eframe::Result {
    migrate_from_xcommander();
    let (app, events) = bus::AppHandle::new();
    app.manage(jobs::Jobs::default());
    app.manage(when_done::WhenDone::default());
    app.manage(fuzzy::Fuzzy::default());
    app.manage(watch::Watchers::default());
    app.manage(remote_edit::Edits::default());
    app.manage(recorder::Recorder::default());
    app.manage(player::Player::default());
    app.manage(clip::Clip::default());
    app.manage(mpris::Mpris::default());
    app.manage(themes::ThemeWatch::default());

    let start = system::startup_path();
    let instance = match instance::claim(&app, start.as_ref()) {
        instance::Claim::Other => return Ok(()),
        instance::Claim::Mine(conn) => Some(conn),
        instance::Claim::NoBus => None,
    };
    // Only once this is known to be the only one: another's files open for editing are there.
    // (Without a session bus that can't be known, and they are left.)
    if instance.is_some() {
        remote_edit::clear_cache();
    }
    // The music player on the desktop (sound applet, media keys).
    mpris::start(app.clone());
    highlight::warm_up();
    themes::watch(&app);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Qommander")
        .with_app_id("qommander")
        .with_inner_size([1400.0, 860.0])
        .with_min_inner_size([800.0, 480.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128.png")) {
        viewport = viewport.with_icon(icon);
    }
    // Size, place and maximized state are kept between runs (eframe's persistence).
    let options = eframe::NativeOptions {
        viewport,
        persist_window: true,
        ..Default::default()
    };
    let _ = app.state::<jobs::Jobs>();
    eframe::run_native(
        "Qommander",
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, app, events, start, instance)))),
    )
}
