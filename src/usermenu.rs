// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The user menu (Ctrl+F2): the user's own commands, kept in a plain text file that the
//! UI parses (see `DEFAULT_MENU` for the format). This side only reads the file, creating it
//! with examples the first time, and runs an entry's commands with their output captured.

use crate::fsops::{err, expand};
use serde::Serialize;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Written the first time the menu is opened, so the format explains itself.
const DEFAULT_MENU: &str = r#"# Qommander user menu. Ctrl+F2 opens it; "Edit the user menu" at its end opens this file.
#
# An entry is a title on a line of its own, followed by its commands, indented with spaces
# or a tab. The commands run through sh in the panel's folder, on this computer.
# Lines just above a title change the entry:
#   when *.iso;*.img   show it only when the name under the cursor matches (masks as for file colours)
#   when dir           show it only when the cursor is on a folder
#   when file          show it only when the cursor is on a file
#   terminal           run it in a terminal (for commands that ask questions or take a long time);
#                      otherwise Qommander shows what the commands printed when they finish
# Lines starting with # are comments.
#
# Macros in the commands. File names are quoted for the shell, so don't put quotes around them:
#   %f  the name under the cursor       %s  the selected names (or the one under the cursor)
#   %d  the panel's folder              %b  the name without its extension, %x the extension
#   %F %S %D %B %X  the same for the other panel
#   %{Question}     asks you for text when the entry runs (quoted too)
#   %%              a percent sign: printf and date need it, e.g. date +%%Y-%%m-%%d

Disk usage of the selection
    du -sh -- %s

Count lines, words and bytes
    wc -- %s

when file
SHA-256 of the file
    sha256sum -- %f

Find files containing text
    grep -rIl -- %{Text to look for} . | head -n 500

Make the selection executable
    chmod +x -- %s

Copy the selection to the other panel, keeping dates and permissions
    cp -a -- %s %D

when dir
terminal
Git status of the folder
    cd -- %f && git status
"#;

pub fn menu_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| expand("~/.config")).join("qommander/menu")
}

#[derive(Serialize)]
pub struct MenuFile {
    path: String,
    text: String,
}

/// The menu file and its text; written with the examples above if there is none yet.
#[tauri::command(async)]
pub fn user_menu_read() -> Result<MenuFile, String> {
    let path = menu_path();
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        std::fs::write(&path, DEFAULT_MENU).map_err(err)?;
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(MenuFile { path: path.to_string_lossy().into_owned(), text })
}

/// What a command printed is cut off after this much, so a runaway command can't fill memory.
const OUTPUT_MAX: usize = 1 << 20;

#[derive(Serialize)]
pub struct RunResult {
    /// The exit status; None when the shell was ended by a signal.
    code: Option<i32>,
    /// Standard output and error together, as they came.
    output: String,
    truncated: bool,
}

/// Runs `script` through `sh` in `cwd` and waits for it, with output and errors captured
/// together. Input is empty, so a command that asks something gets end-of-file at once.
#[tauri::command(async)]
pub fn run_captured(script: String, cwd: String) -> Result<RunResult, String> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(format!("exec 2>&1\n{script}"))
        .current_dir(expand(&cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(err)?;
    // The output is read on a thread of its own: a program started in the background
    // (`gimp %f &`) keeps the pipe open after sh has finished, and waiting for the pipe to
    // close would show "Running…" until that program exits. The result is ready when sh is.
    let pipe = child.stdout.take().expect("piped stdout");
    let kept = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    {
        let kept = kept.clone();
        std::thread::spawn(move || {
            let mut pipe = pipe;
            let mut buf = vec![0u8; 64 << 10];
            // Keeps up to the limit and drains the rest, so the command isn't stopped by a
            // full pipe and memory stays bounded.
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut k = kept.lock().unwrap();
                let room = (OUTPUT_MAX + 1).saturating_sub(k.len());
                k.extend_from_slice(&buf[..n.min(room)]);
            }
            let _ = done_tx.send(());
        });
    }
    let status = child.wait().map_err(err)?;
    // What sh and its foreground commands wrote is in the pipe by now; a moment more for the
    // reader to take it, then background programs that keep the pipe open aren't waited for.
    let _ = done_rx.recv_timeout(std::time::Duration::from_millis(200));
    let mut out = std::mem::take(&mut *kept.lock().unwrap());
    let truncated = out.len() > OUTPUT_MAX;
    out.truncate(OUTPUT_MAX);
    Ok(RunResult { code: status.code(), output: String::from_utf8_lossy(&out).into_owned(), truncated })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// H3: a program started in the background doesn't keep the menu waiting.
    #[test]
    fn background_programs_are_not_waited_for() {
        let start = std::time::Instant::now();
        let r = run_captured("sleep 5 & echo started".into(), "/".into()).unwrap();
        assert_eq!(r.output, "started\n");
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "returned when sh did: {:?}", start.elapsed());
    }

    #[test]
    fn captures_output_errors_and_status() {
        let r = run_captured("echo out; echo err >&2; exit 3".into(), "/".into()).unwrap();
        assert_eq!(r.code, Some(3));
        assert_eq!(r.output, "out\nerr\n");
        assert!(!r.truncated);
    }

    #[test]
    fn runs_in_the_folder_without_input() {
        let r = run_captured("pwd; read x || echo no-input".into(), "/usr".into()).unwrap();
        assert_eq!(r.output, "/usr\nno-input\n");
    }

    #[test]
    fn cuts_long_output() {
        let r = run_captured("head -c 3000000 /dev/zero".into(), "/".into()).unwrap();
        assert!(r.truncated);
        assert_eq!(r.output.len(), OUTPUT_MAX);
        assert_eq!(r.code, Some(0));
    }
}
