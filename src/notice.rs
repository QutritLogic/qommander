// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! A desktop notification when a job ends while the window isn't the one in use.

use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// A job that ran shorter than this is only mentioned if something failed.
const WORTH_TELLING: f64 = 10.0;

static FOCUSED: AtomicBool = AtomicBool::new(true);

/// The window says whether it has the keyboard.
pub fn set_focused(focused: bool) {
    FOCUSED.store(focused, Relaxed);
}

/// Title and text for a finished job, if it is worth a notification.
fn message(done: &Value) -> Option<(String, String)> {
    let failed = done["failed"].as_array().map_or(0, Vec::len);
    let secs = done["secs"].as_f64().unwrap_or(0.0);
    if done["cancelled"].as_bool().unwrap_or(false) || (failed == 0 && secs < WORTH_TELLING) {
        return None;
    }
    let what = match done["op"].as_str().unwrap_or("copy") {
        "move" => "Move",
        "extract" => "Unpacking",
        "pack" => "Packing",
        _ => "Copy",
    };
    let title = match failed {
        0 => format!("{what} finished"),
        1 => format!("{what} finished with 1 failure"),
        n => format!("{what} finished with {n} failures"),
    };
    let files = done["doneFiles"].as_u64().unwrap_or(0);
    let s = secs.round() as u64;
    Some((title, format!("{files} file{} in {}:{:02}", if files == 1 { "" } else { "s" }, s / 60, s % 60)))
}

/// A job waits for an answer about files already there.
pub fn job_asks(question: &Value) {
    let n = question["total"].as_u64().unwrap_or(0);
    let files = if n == 1 { "1 file is".to_string() } else { format!("{n} files are") };
    send("A copy is waiting for you".to_string(), format!("{files} already there."));
}

/// Called for every finished job, from the job's thread's side: the window may not be drawing.
pub fn job_done(done: &Value) {
    if let Some((title, body)) = message(done) {
        send(title, body);
    }
}

pub fn send(title: String, body: String) {
    if FOCUSED.load(Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        // No session bus or nobody to show it: nothing to do about either.
        let Ok(conn) = zbus::blocking::Connection::session() else { return };
        let hints = HashMap::from([("desktop-entry", zbus::zvariant::Value::from("qommander"))]);
        let _ = conn.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &("Qommander", 0u32, "qommander", title.as_str(), body.as_str(), Vec::<&str>::new(), hints, -1i32),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn long_jobs_and_failures_are_worth_telling() {
        let done = |secs: f64, failed: Value, cancelled: bool| message(&json!({"op": "move", "secs": secs, "failed": failed, "cancelled": cancelled, "doneFiles": 3}));
        assert_eq!(done(2.0, json!([]), false), None);
        assert_eq!(done(75.0, json!([]), false), Some(("Move finished".into(), "3 files in 1:15".into())));
        assert_eq!(done(2.0, json!([{}]), false).unwrap().0, "Move finished with 1 failure");
        assert_eq!(done(75.0, json!([{}]), true), None);
    }
}
