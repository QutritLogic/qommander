// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! "When done": eject, suspend or shut down once the last transfer has finished.
//!
//! Decided and done here rather than in the window, which doesn't draw while hidden or behind a
//! locked screen. The choice is for the transfers under way only, and is never saved.

use crate::transfer::Done;
use crate::bus::{AppHandle, Event, Manager};
use crate::system::Place;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

/// Seconds to call a suspend or shutdown off.
const COUNTDOWN: u32 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Eject,
    Suspend,
    ShutDown,
}

#[derive(Default)]
struct Inner {
    action: Option<Action>,
    /// A transfer of this run failed or was cancelled: then nothing is done.
    spoiled: bool,
    /// The folders files arrived in, on this computer's drives.
    targets: BTreeSet<PathBuf>,
    /// Bumped to call off a countdown.
    token: u64,
    /// Seconds left of a suspend's or shutdown's countdown.
    left: Option<u32>,
    /// A transfer has finished, and what to do about it isn't decided yet.
    waiting: bool,
}

/// What the window is told.
pub enum Report {
    /// How it went, to show.
    Say { text: String, error: bool },
    /// The countdown to suspending or shutting down has started.
    Counting,
    /// The drive mounted here is about to be ejected: panels showing it leave.
    Leave(String),
}

/// What to do about a run that has just ended.
#[derive(Debug, PartialEq)]
enum Verdict {
    Nothing,
    /// Asked for, but not done because of a failure or a cancel.
    Spoiled(Action),
    Start(Action, u64),
}

impl Inner {
    fn note(&mut self, done: &Done) {
        self.waiting = true;
        self.targets.extend(done.to.iter().cloned());
        self.spoiled |= done.cancelled || !done.failed.is_empty();
    }

    /// No transfer is left.
    fn ended(&mut self) -> Verdict {
        self.waiting = false;
        self.token += 1;
        self.left = None;
        match self.action {
            Some(a) if !self.spoiled => Verdict::Start(a, self.token),
            chosen => {
                self.clear();
                chosen.map_or(Verdict::Nothing, Verdict::Spoiled)
            }
        }
    }

    /// Some other job ended (a search, a checksum), and `idle` says nothing else runs: it may
    /// have been all that finished transfers were waiting for.
    fn other_ended(&mut self, idle: bool) -> Verdict {
        if self.waiting && idle { self.ended() } else { Verdict::Nothing }
    }

    /// Ready for the next run.
    fn clear(&mut self) {
        (self.action, self.spoiled, self.left) = (None, false, None);
        self.targets.clear();
        self.token += 1;
    }
}

#[derive(Default)]
pub struct WhenDone(Mutex<Inner>);

impl WhenDone {
    pub fn choice(&self) -> Option<Action> {
        self.0.lock().unwrap().action
    }

    pub fn choose(&self, action: Option<Action>) {
        let mut s = self.0.lock().unwrap();
        s.action = action;
        s.left = None;
        s.token += 1;
    }

    /// The folders files have arrived in so far.
    pub fn targets(&self) -> BTreeSet<PathBuf> {
        self.0.lock().unwrap().targets.clone()
    }

    /// The suspend or shutdown being counted down to, and the seconds left.
    pub fn counting(&self) -> Option<(Action, u32)> {
        let s = self.0.lock().unwrap();
        Some((s.action?, s.left?))
    }

    pub fn cancel(&self) {
        self.0.lock().unwrap().clear();
    }

    /// Ends the countdown now: "Suspend now".
    pub fn hurry(&self) {
        if let Some(left) = self.0.lock().unwrap().left.as_mut() {
            *left = 0;
        }
    }
}

/// Every finished transfer passes by here.
pub fn job_done(app: &AppHandle, done: &Done) {
    let (Some(state), Some(jobs)) = (app.try_state::<WhenDone>(), app.try_state::<crate::jobs::Jobs>()) else { return };
    let verdict = {
        let mut s = state.0.lock().unwrap();
        s.note(done);
        if !jobs.idle() {
            return;
        }
        s.ended()
    };
    act(app, verdict);
}

/// A job that isn't a transfer passes by here when it ends.
pub fn other_job_done(app: &AppHandle) {
    let (Some(state), Some(jobs)) = (app.try_state::<WhenDone>(), app.try_state::<crate::jobs::Jobs>()) else { return };
    let verdict = state.0.lock().unwrap().other_ended(jobs.idle());
    act(app, verdict);
}

fn act(app: &AppHandle, verdict: Verdict) {
    match verdict {
        Verdict::Nothing => {}
        Verdict::Spoiled(a) => {
            let what = match a {
                Action::Eject => "Nothing was ejected",
                Action::Suspend => "Not suspending",
                Action::ShutDown => "Not shutting down",
            };
            say(app, what, "A transfer failed or was cancelled.", true);
        }
        Verdict::Start(a, token) => {
            let app = app.clone();
            thread::spawn(move || run(&app, a, token));
        }
    }
}

/// Tells the user, in the window and (when another is in use) on the desktop.
fn say(app: &AppHandle, title: &str, text: &str, error: bool) {
    crate::notice::send(title.to_string(), text.to_string());
    app.send(Event::WhenDone(Report::Say { text: format!("{title}: {text}"), error }));
}

fn run(app: &AppHandle, action: Action, token: u64) {
    let state = app.state::<WhenDone>().arc();
    let jobs = app.state::<crate::jobs::Jobs>().arc();
    if action == Action::Eject {
        // A moment for a job ending at the same time to say that it failed.
        thread::sleep(Duration::from_secs(2));
        let targets = {
            let mut s = state.0.lock().unwrap();
            if s.token != token || !jobs.idle() {
                return;
            }
            let spoiled = s.spoiled;
            let targets = std::mem::take(&mut s.targets);
            s.clear();
            if spoiled {
                drop(s);
                return say(app, "Nothing was ejected", "A transfer failed or was cancelled.", true);
            }
            targets
        };
        return eject(app, &targets);
    }
    let what = if action == Action::Suspend { "Suspending" } else { "Shutting down" };
    state.0.lock().unwrap().left = Some(COUNTDOWN);
    crate::notice::send("Transfers finished".into(), format!("{what} in {COUNTDOWN} seconds. Open Qommander to cancel."));
    app.send(Event::WhenDone(Report::Counting));
    loop {
        thread::sleep(Duration::from_secs(1));
        let mut s = state.0.lock().unwrap();
        if s.token != token {
            return;
        }
        // Something else started (its end starts over, or calls this off).
        if !jobs.idle() {
            s.left = None;
            return;
        }
        if s.spoiled {
            s.clear();
            return;
        }
        match s.left {
            Some(n) if n > 1 => s.left = Some(n - 1),
            _ => {
                s.clear();
                break;
            }
        }
        drop(s);
        app.repaint();
    }
    if app.try_state::<crate::recorder::Recorder>().is_some_and(|r| r.recording()) {
        let not = if action == Action::Suspend { "Not suspending" } else { "Not shutting down" };
        return say(app, not, "A recording is running.", true);
    }
    let verb = if action == Action::Suspend { "suspend" } else { "poweroff" };
    let failed = match std::process::Command::new("systemctl").arg(verb).output() {
        Ok(o) if o.status.success() => return,
        Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_string(),
        Err(e) => e.to_string(),
    };
    say(app, &format!("{what} failed"), &failed, true);
}

/// The removable drives among those the folders are on, each once. Never the one the home
/// folder is on.
fn drives_for<'a>(places: &'a [Place], folders: &BTreeSet<PathBuf>, home: &Path) -> Vec<&'a Place> {
    let drives: Vec<&Place> = places.iter().filter(|p| p.kind == "drive").collect();
    let mut found: Vec<&Place> = Vec::new();
    for folder in folders {
        // The drive mounted deepest is the one the folder is on.
        let Some(on) = drives.iter().filter(|p| folder.starts_with(&p.path)).max_by_key(|p| p.path.len()) else { continue };
        if on.removable && on.device.is_some() && on.path != "/" && !home.starts_with(&on.path) && !found.iter().any(|f| f.device == on.device) {
            found.push(on);
        }
    }
    found
}

/// The removable drives these folders are on. (Reads the drive list: not for the window's
/// own thread.)
fn removable_under(folders: &BTreeSet<PathBuf>) -> Vec<Place> {
    let real: BTreeSet<PathBuf> = folders.iter().map(|t| std::fs::canonicalize(t).unwrap_or_else(|_| t.clone())).collect();
    let places = crate::system::list_places();
    drives_for(&places, &real, &dirs::home_dir().unwrap_or_else(|| "/".into())).into_iter().cloned().collect()
}

/// Their names: what "Eject" offers.
pub fn ejectable(folders: &BTreeSet<PathBuf>) -> Vec<String> {
    removable_under(folders).into_iter().map(|p| p.name).collect()
}

fn eject(app: &AppHandle, targets: &BTreeSet<PathBuf>) {
    let drives = removable_under(targets);
    if drives.is_empty() {
        return say(app, "Nothing to eject", "The files went to no removable drive.", false);
    }
    for d in drives {
        // Panels showing it leave first.
        app.send(Event::WhenDone(Report::Leave(d.path.clone())));
        thread::sleep(Duration::from_millis(300));
        match crate::system::eject_volume(d.device.clone().unwrap_or_default()) {
            Ok(()) => say(app, "Ejected", &format!("{} can be removed safely.", d.name), false),
            Err(e) => say(app, &format!("Couldn't eject {}", d.name), &e, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_or_a_cancel_calls_it_off() {
        let fine = Done { to: vec!["/mnt/usb/a".into()], ..Default::default() };
        let mut s = Inner { action: Some(Action::ShutDown), ..Default::default() };
        s.note(&fine);
        assert!(matches!(s.ended(), Verdict::Start(Action::ShutDown, _)));
        for bad in [Done { failed: vec![Default::default()], ..Default::default() }, Done { cancelled: true, ..Default::default() }] {
            let mut s = Inner { action: Some(Action::ShutDown), ..Default::default() };
            s.note(&bad);
            s.note(&fine);
            assert_eq!(s.ended(), Verdict::Spoiled(Action::ShutDown));
            // And the next run starts afresh, with nothing chosen.
            assert_eq!(s.ended(), Verdict::Nothing);
            assert!(!s.spoiled && s.targets.is_empty());
        }
    }

    #[test]
    fn a_search_that_outlives_the_transfers_is_waited_for() {
        let mut s = Inner { action: Some(Action::Suspend), ..Default::default() };
        // A search that ends before any transfer has starts nothing.
        assert_eq!(s.other_ended(true), Verdict::Nothing);
        s.note(&Done::default()); // the last transfer, with the search still running
        assert_eq!(s.other_ended(false), Verdict::Nothing);
        assert!(matches!(s.other_ended(true), Verdict::Start(Action::Suspend, _)));
        assert_eq!(s.other_ended(true), Verdict::Nothing, "once");
    }

    #[test]
    fn only_other_drives_are_ejected() {
        let place = |path: &str, device: Option<&str>, removable: bool| Place {
            name: path.into(),
            path: path.into(),
            kind: "drive",
            device: device.map(Into::into),
            removable,
            encrypted: false,
            detail: String::new(),
        };
        let places = [
            place("/", None, false),
            place("/home", Some("/dev/h"), true),
            place("/mnt/usb", Some("/dev/u"), true),
            place("/mnt/data", Some("/dev/d"), false),
            place("/mnt/nas", None, false),
        ];
        let to = |list: &[&str]| -> Vec<String> {
            let folders = list.iter().map(PathBuf::from).collect();
            drives_for(&places, &folders, Path::new("/home/me")).iter().map(|p| p.path.clone()).collect()
        };
        assert_eq!(to(&["/mnt/usb/a", "/mnt/usb/b", "/mnt/usbx"]), ["/mnt/usb"]);
        assert!(to(&["/home/me/x", "/mnt/data/z", "/mnt/nas/y", "/tmp"]).is_empty());
    }
}
