// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the backend needs from the app: a way to send events to the window and shared state.
//!
//! Up to 0.39 the backend ran under Tauri and spoke to a web page. The native window keeps that
//! shape: `emit` queues an event (name + JSON payload) for the window and wakes it, and
//! `state::<T>()` hands out the app's long-lived state objects, so the backend modules read
//! almost as they did.

use serde::Serialize;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// An event for the window: what happened and its details as JSON.
#[derive(Debug, Clone)]
pub struct Event {
    pub name: String,
    pub payload: serde_json::Value,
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
        let _ = self.emit("window", ask_name(ask));
    }

    pub fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
}

fn ask_name(ask: WindowAsk) -> &'static str {
    match ask {
        WindowAsk::Raise => "raise",
    }
}

/// Sends events to the window.
pub trait Emitter {
    fn emit<S: Serialize>(&self, name: &str, payload: S) -> Result<(), String>;
}

impl Emitter for AppHandle {
    fn emit<S: Serialize>(&self, name: &str, payload: S) -> Result<(), String> {
        let payload = serde_json::to_value(payload).map_err(|e| e.to_string())?;
        match name {
            "job-done" => {
                crate::notice::job_done(&payload);
                crate::when_done::job_done(self, &payload);
            }
            "job-ask" => crate::notice::job_asks(&payload),
            _ => {}
        }
        self.0.tx.lock().unwrap().send(Event { name: name.to_string(), payload }).map_err(|e| e.to_string())?;
        self.repaint();
        Ok(())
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

    #[derive(Default)]
    struct Counter(std::sync::atomic::AtomicU32);

    #[test]
    fn emits_and_manages() {
        let (app, rx) = AppHandle::new();
        app.manage(Counter::default());
        app.state::<Counter>().arc().0.fetch_add(2, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(app.state::<Counter>().arc().0.load(std::sync::atomic::Ordering::Relaxed), 2);
        app.emit("x", serde_json::json!({ "a": 1 })).unwrap();
        let e = rx.recv().unwrap();
        assert_eq!(e.name, "x");
        assert_eq!(e.payload["a"], 1);
        assert!(app.try_state::<String>().is_none());
    }
}

/// Bytes with named details, for backend calls that take raw sample data.
#[derive(Debug, Default, Clone)]
pub struct RawRequest {
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl RawRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}
