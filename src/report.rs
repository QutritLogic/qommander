// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! "Report a problem…": opens the bug-report form on GitHub with the version, how Qommander
//! was installed and the system already filled in, the first things a report needs and the
//! ones users often can't tell. Nothing is sent by Qommander itself: the browser shows the form,
//! and the user decides what to submit. No paths, user names or files are included.

use std::path::Path;

const NEW_ISSUE: &str = "https://github.com/QutritLogic/qommander/issues/new";

/// How this copy was installed: what a bug often depends on.
fn install_kind() -> &'static str {
    if Path::new("/.flatpak-info").exists() {
        "Flatpak"
    } else if std::env::var_os("APPIMAGE").is_some() {
        "AppImage"
    } else if std::env::current_exe().is_ok_and(|p| p.starts_with("/usr/")) {
        ".deb package"
    } else {
        "built from source"
    }
}

/// "Linux Mint 22.3 · X-Cinnamon (x11) · kernel 7.0.0-31-generic". In the sandbox the host's
/// os-release is at /run/host/os-release.
fn system() -> String {
    let files: &[&str] = if Path::new("/.flatpak-info").exists() { &["/run/host/os-release", "/etc/os-release"] } else { &["/etc/os-release"] };
    let release = files
        .iter()
        .find_map(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| pretty_name(&s))
        .unwrap_or_else(|| "Linux".into());
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let mut parts = vec![release];
    match (desktop.is_empty(), session.is_empty()) {
        (false, false) => parts.push(format!("{desktop} ({session})")),
        (false, true) => parts.push(desktop),
        (true, false) => parts.push(session),
        (true, true) => {}
    }
    if let Some(k) = kernel() {
        parts.push(format!("kernel {k}"));
    }
    parts.join(" · ")
}

fn pretty_name(os_release: &str) -> Option<String> {
    os_release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
}

fn kernel() -> Option<String> {
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut u) } != 0 {
        return None;
    }
    let release = unsafe { std::ffi::CStr::from_ptr(u.release.as_ptr()) };
    Some(release.to_string_lossy().into_owned())
}

/// Percent-encodes a query value (RFC 3986 unreserved characters stay as they are).
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The form's address, with the version, the install kind and the system filled in (the
/// field ids are those of .github/ISSUE_TEMPLATE/bug.yml).
fn report_url(version: &str, install: &str, system: &str) -> String {
    format!("{NEW_ISSUE}?template=bug.yml&version={}&install={}&system={}", encode(version), encode(install), encode(system))
}

/// Opens the bug-report form in the browser.
#[tauri::command]
pub fn report_problem() -> Result<(), String> {
    let url = report_url(env!("CARGO_PKG_VERSION"), install_kind(), &system());
    launch("xdg-open", &url)
}

/// Starts `program` with a web address, from the home folder. (Opening it like a file would
/// take the address's "parent folder" as the working folder, which doesn't exist.)
fn launch(program: &str, url: &str) -> Result<(), String> {
    let home = dirs::home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| "/".into());
    let mut child = std::process::Command::new(program)
        .arg(url)
        .current_dir(home)
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("can't open the browser ({program}: {e})"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_is_filled_in() {
        let url = report_url("0.35.0", ".deb package", "Linux Mint 22.3 · X-Cinnamon (x11) · kernel 7.0.0");
        assert_eq!(
            url,
            "https://github.com/QutritLogic/qommander/issues/new?template=bug.yml&version=0.35.0&install=.deb%20package\
             &system=Linux%20Mint%2022.3%20%C2%B7%20X-Cinnamon%20%28x11%29%20%C2%B7%20kernel%207.0.0"
        );
    }

    /// The launch itself: a program gets the address as its argument (here `sh` writing it to
    /// a file stands in for the browser).
    #[test]
    fn starts_a_program_with_the_address() {
        let out = std::env::temp_dir().join(format!("qommander-report-{}", std::process::id()));
        let script = std::env::temp_dir().join(format!("qommander-report-{}.sh", std::process::id()));
        std::fs::write(&script, format!("#!/bin/sh\nprintf %s \"$1\" > {}\n", out.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let url = report_url("0.35.0", "Flatpak", "Linux");
        launch(script.to_str().unwrap(), &url).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !out.exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), url);
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&script);
        assert!(launch("no-such-browser-qommander", &url).is_err());
    }

    #[test]
    fn reads_the_distribution_name() {
        assert_eq!(pretty_name("NAME=\"Linux Mint\"\nPRETTY_NAME=\"Linux Mint 22.3\"\n").as_deref(), Some("Linux Mint 22.3"));
        assert_eq!(pretty_name("NAME=x\n"), None);
        assert!(!system().is_empty());
        assert!(kernel().is_some());
    }
}
