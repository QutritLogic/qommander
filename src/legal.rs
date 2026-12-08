// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The user guide, licence, disclaimer and third-party licences, built into the binary so
//! they are there however Qommander was installed (.deb, AppImage or ~/.local).

use crate::fsops::err;
use std::fs;
use std::path::PathBuf;

/// Version of DISCLAIMER.md that users must accept before using the app. Increase it
/// whenever the disclaimer text changes, so everyone is asked again.
const DISCLAIMER_VERSION: u32 = 2;

const GUIDE: &[u8] = include_bytes!("../resources/user-guide.pdf");

fn accepted_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| "/tmp".into()).join("qommander/disclaimer-accepted")
}

#[tauri::command]
pub fn legal_text(which: String) -> Result<String, String> {
    Ok(match which.as_str() {
        "disclaimer" => include_str!("../DISCLAIMER.md").into(),
        "license" => include_str!("../LICENSE").into(),
        "licences" => [include_str!("../THIRD-PARTY-NOTICES.md"), include_str!("../licenses/rust.md"), include_str!("../licenses/syntaxes.md")].join("\n\n"),
        _ => return Err(format!("unknown text {which}")),
    })
}

/// Whether the current disclaimer has been accepted on this computer.
#[tauri::command]
pub fn disclaimer_accepted() -> bool {
    fs::read_to_string(accepted_file()).ok().and_then(|s| s.trim().parse::<u32>().ok()).is_some_and(|v| v >= DISCLAIMER_VERSION)
}

#[tauri::command]
pub fn accept_disclaimer() -> Result<(), String> {
    let f = accepted_file();
    fs::create_dir_all(f.parent().unwrap()).map_err(err)?;
    fs::write(f, DISCLAIMER_VERSION.to_string()).map_err(err)
}

/// Writes the built-in PDF to the cache folder and opens it in the default PDF viewer.
#[tauri::command]
pub fn open_user_guide(app: tauri::AppHandle) -> Result<(), String> {
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("qommander");
    fs::create_dir_all(&dir).map_err(err)?;
    let path = dir.join(format!("qommander-user-guide-{}.pdf", app.package_info().version));
    if fs::read(&path).ok().as_deref() != Some(GUIDE) {
        fs::write(&path, GUIDE).map_err(err)?;
    }
    crate::system::open_path(path.to_string_lossy().into_owned())
}
