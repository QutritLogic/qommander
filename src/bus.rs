// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the backend needs from the app: a way to send events to the window and shared state.
//!
//! `send` queues an [`Event`] for the window and wakes it, and `state::<T>()` hands out the
//! app's long-lived state objects.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// An event for the window.
pub enum Event {
    /// Something asked of the window itself.
    Window(WindowAsk),
    /// A second launch: the folder to open in a new tab.
    OpenPath(crate::system::StartPath),
    /// A watched folder changed: its panel, "left" or "right".
    DirChanged(String),
    /// How many entries a slow listing has read so far, for the panel's "Reading…" card.
    ListProgress { token: u64, count: u64 },
    ThemesChanged,
    FontsChanged,
    JobProgress(Box<crate::transfer::Progress>),
    /// A job asks what to do about files already there.
    JobAsk(crate::jobs::Question),
    JobDone(Box<crate::transfer::Done>),
    /// What "When done" reports.
    WhenDone(crate::when_done::Report),
    ChecksumProgress(crate::checksum::Progress),
    ChecksumDone(crate::checksum::Done),
    SearchResult(crate::search::Batch),
    SearchDone(crate::search::SearchDone),
    Player(crate::player::Event),
    /// What the desktop asks of the player.
    Mpris(crate::mpris::Ask),
    RecMeter(Box<crate::recorder::Meter>),
    /// The recorder stopped listening, with the take it finished, if any.
    RecEnded { session: u64, done: Option<crate::recorder::Done> },
    /// A file edited from a server was uploaded, or couldn't be.
    RemoteEdit(crate::remote_edit::EditEvent),
}

/// Something the backend asks of the window itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAsk {
    /// Unminimize, show and focus (MPRIS Raise, a second launch).
    Raise,
}

struct Inner {
    tx: Mutex<Sender<Event>>,
    ctx: OnceLock<eframe::egui::Context>,
    states: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

/// A cheap, cloneable handle to the running app.
#[derive(Clone)]
pub struct AppHandle(Arc<Inner>);

impl AppHandle {
    /// The handle and the receiving end of its events.
    pub fn new() -> (AppHandle, Receiver<Event>) {
        let (tx, rx) = channel();
        let inner = Inner { tx: Mutex::new(tx), ctx: OnceLock::new(), states: Mutex::new(HashMap::new()) };
        (AppHandle(Arc::new(inner)), rx)
    }

    /// Ties the handle to the window, so events wake it.
    pub fn attach(&self, ctx: eframe::egui::Context) {
        let _ = self.0.ctx.set(ctx);
    }

    /// Adds a long-lived state object, reachable with `state::<T>()`.
    pub fn manage<T: Send + Sync + 'static>(&self, value: T) {
        self.0.states.lock().unwrap().insert(TypeId::of::<T>(), Arc::new(value));
    }

    pub fn repaint(&self) {
        if let Some(ctx) = self.0.ctx.get() {
            ctx.request_repaint();
        }
    }

    pub fn window(&self, ask: WindowAsk) {
        self.send(Event::Window(ask));
    }

    /// Sends an event to the window. Finished and waiting jobs are also told to the desktop
    /// from here: the window may not be drawing.
    pub fn send(&self, event: Event) {
        match &event {
            Event::JobDone(done) => {
                crate::notice::job_done(done);
                crate::when_done::job_done(self, done);
            }
            Event::JobAsk(question) => crate::notice::job_asks(question.total),
            _ => {}
        }
        // Nobody is listening once the window has closed.
        let _ = self.0.tx.lock().unwrap().send(event);
        self.repaint();
    }

    pub fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
}

/// Reaches the app's state objects.
pub trait Manager {
    fn state<T: Send + Sync + 'static>(&self) -> State<'_, T>;
    fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'_, T>>;
}

impl Manager for AppHandle {
    fn state<T: Send + Sync + 'static>(&self) -> State<'_, T> {
        self.try_state().unwrap_or_else(|| panic!("state {} is not managed", std::any::type_name::<T>()))
    }

    fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'_, T>> {
        let any = self.0.states.lock().unwrap().get(&TypeId::of::<T>()).cloned()?;
        let arc = any.downcast::<T>().ok()?;
        Some(State(arc, PhantomData))
    }
}

/// A state object, borrowed for a while.
pub struct State<'a, T>(Arc<T>, PhantomData<&'a ()>);

impl<T> State<'_, T> {
    /// The object itself, to keep beyond the borrow.
    pub fn arc(&self) -> Arc<T> {
        Arc::clone(&self.0)
    }
}

impl<T> Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_reach_the_window_and_state_is_shared() {
        let (app, rx) = AppHandle::new();
        app.manage(41u32);
        app.send(Event::DirChanged("left".into()));
        assert!(matches!(rx.recv(), Ok(Event::DirChanged(side)) if side == "left"));
        assert_eq!(*app.state::<u32>(), 41);
        assert!(app.try_state::<u8>().is_none());
    }
}
