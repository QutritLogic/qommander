// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod audioinfo;
mod audiolevels;
mod spectrum;
mod checksum;
mod fsops;
mod fuzzy;
mod hash;
mod highlight;
mod jobs;
mod known_hosts;
mod legal;
mod mpris;
mod music;
mod player;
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
mod watch;

use tauri::{Emitter, Manager};
use tauri_plugin_window_state::StateFlags;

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

fn main() {
    migrate_from_xcommander();
    remote_edit::clear_cache();
    tauri::Builder::default()
        // Must be the first plugin. Launching Qommander again (e.g. Nemo's "Open in Qommander")
        // hands its folder to the running window as a new tab instead of opening a second window.
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            if let Some(start) = system::resolve_start(argv.into_iter().skip(1), std::path::Path::new(&cwd)) {
                let _ = app.emit("open-path", start);
            }
        }))
        // Opens the window at the size, place and maximized state it had when it was closed
        // (kept in ~/.config/se.qutrit.qommander/.window-state.json). Not its visibility: a
        // missing or odd state file must never leave the window hidden.
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
        .manage(jobs::Jobs::default())
        .manage(fuzzy::Fuzzy::default())
        .manage(watch::Watchers::default())
        .manage(remote_edit::Edits::default())
        .manage(recorder::Recorder::default())
        .manage(player::Player::default())
        .manage(mpris::Mpris::default())
        .manage(themes::ThemeWatch::default())
        .setup(|app| {
            // The music player on the desktop (sound applet, media keys).
            mpris::start(app.handle().clone());
            highlight::warm_up();
            themes::watch(app.handle());
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("audio", |_ctx, request, responder| viewer::serve_audio(request, responder))
        .invoke_handler(tauri::generate_handler![
            fsops::list_dir,
            fsops::make_dir,
            fsops::create_file,
            fsops::rename_path,
            fsops::delete_paths,
            fsops::dir_size,
            fsops::dir_size_stop,
            jobs::start_transfer,
            jobs::unpack_archive,
            jobs::pack_files,
            jobs::cancel_job,
            jobs::pause_job,
            jobs::move_job,
            search::start_search,
            fuzzy::fuzzy_open,
            fuzzy::fuzzy_query,
            fuzzy::fuzzy_close,
            fuzzy::stat_paths,
            viewer::read_preview,
            themes::user_themes,
            themes::open_themes_folder,
            themes::save_theme,
            music::music_tracks,
            music::music_cover,
            music::music_save_playlist,
            player::player_load,
            player::player_next,
            player::player_pause,
            player::player_seek,
            player::player_volume,
            mpris::mpris_update,
            player::player_analysis,
            player::player_stop,
            docview::doc_available,
            docview::doc_page,
            docview::open_in_app,
            audioinfo::audio_info,
            audiolevels::audio_levels,
            audiolevels::audio_levels_pcm,
            audiolevels::audio_cancel,
            spectrum::audio_spectrogram,
            audiolevels::audio_export_wav,
            recorder::rec_sources,
            recorder::rec_open,
            recorder::rec_close,
            recorder::rec_record,
            recorder::rec_pause,
            recorder::rec_stop,
            checksum::checksum_create,
            checksum::checksum_verify,
            checksum::checksum_of,
            system::list_places,
            system::open_path,
            system::edit_path,
            system::open_terminal,
            system::default_terminal,
            system::zoxide_dirs,
            system::existing_dirs,
            system::mount_volume,
            system::unlock_volume,
            system::eject_volume,
            system::run_command,
            system::run_in_terminal,
            usermenu::user_menu_read,
            usermenu::run_captured,
            system::startup_path,
            watch::watch_dir,
            sftp::sftp_connect,
            sftp::sftp_disconnect,
            sftp::sftp_connected,
            proton::proton_status,
            proton::proton_sign_in,
            remote_edit::sftp_edit,
            remote_edit::sftp_edit_upload,
            legal::legal_text,
            report::report_problem,
            legal::disclaimer_accepted,
            legal::accept_disclaimer,
            legal::open_user_guide,
        ])
        .build(tauri::generate_context!())
        .expect("error while running Qommander")
        .run(|app, event| {
            // A recording still running when the window closes is finished, not cut off.
            if let tauri::RunEvent::Exit = event {
                app.state::<recorder::Recorder>().shut();
                app.state::<player::Player>().shut();
            }
        });
}
