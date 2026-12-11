// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! One Qommander at a time. The first one owns a name on the session bus; launching it again
//! (e.g. Nemo's "Open in Qommander") hands the folder to that one, which opens it in a new tab
//! and comes to the front, and the new process ends.

use crate::bus::{AppHandle, Emitter, WindowAsk};
use crate::system::StartPath;

const NAME: &str = "se.qutrit.Qommander";
const PATH: &str = "/se/qutrit/Qommander";

struct Instance {
    app: AppHandle,
}

#[zbus::interface(name = "se.qutrit.Qommander")]
impl Instance {
    /// Opens `dir` in a new tab, with the cursor on `focus` (may be empty), and raises the window.
    fn open(&self, dir: String, focus: String) {
        if !dir.is_empty() {
            let focus = (!focus.is_empty()).then_some(focus);
            let _ = self.app.emit("open-path", StartPath { dir, focus });
        }
        self.app.window(WindowAsk::Raise);
    }
}

pub enum Claim {
    /// This is the only one; keep the connection for as long as the app runs.
    Mine(zbus::blocking::Connection),
    /// Another one runs and has the folder now.
    Other,
    /// No session bus: just run.
    NoBus,
}

pub fn claim(app: &AppHandle, start: Option<&StartPath>) -> Claim {
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return Claim::NoBus;
    };
    if conn.object_server().at(PATH, Instance { app: app.clone() }).is_err() {
        return Claim::NoBus;
    }
    use zbus::fdo::RequestNameFlags;
    match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(zbus::fdo::RequestNameReply::PrimaryOwner | zbus::fdo::RequestNameReply::AlreadyOwner) => Claim::Mine(conn),
        Ok(_) => {
            let (dir, focus) = start.map(|s| (s.dir.clone(), s.focus.clone().unwrap_or_default())).unwrap_or_default();
            let sent = conn.call_method(Some(NAME), PATH, Some(NAME), "Open", &(dir, focus));
            if sent.is_ok() { Claim::Other } else { Claim::NoBus }
        }
        Err(_) => Claim::NoBus,
    }
}
