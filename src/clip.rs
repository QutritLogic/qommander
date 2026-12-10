// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Playback for the audio quick view: plays decoded samples from memory through PipeWire's
//! `pw-cat`, from any point, optionally looping a part without a gap (sample loops). The
//! music player (player.rs) streams whole tracks instead.

use crate::audiolevels::Pcm;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A stream's first sample is heard about this long after it opened (pw-cat's buffer).
const PLAYS_AFTER: f64 = 0.12;
/// Fades at start and stop: short enough not to be heard as one, long enough not to click.
const FADE: f64 = 0.012;
/// Frames written per chunk.
const CHUNK: usize = 1024;

/// What plays: `start..end` (frames) once, or that part over and over with `looping`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub from: u64,
    pub start: u64,
    pub end: u64,
    pub looping: bool,
}

impl Span {
    /// The frame heard `played` frames after `from`, or None once it has ended.
    pub fn at(&self, played: u64) -> Option<u64> {
        let first = self.end.saturating_sub(self.from);
        if played < first {
            return Some(self.from + played);
        }
        let len = self.end.saturating_sub(self.start);
        if !self.looping || len == 0 {
            return None;
        }
        Some(self.start + (played - first) % len)
    }
}

struct Playing {
    span: Span,
    rate: u32,
    started: Instant,
    stop: Sender<()>,
    ended: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Clip {
    now: Mutex<Option<Playing>>,
}

impl Clip {
    /// Plays `span` of `pcm`, stopping whatever played before.
    pub fn play(&self, pcm: Arc<Pcm>, span: Span) -> Result<(), String> {
        self.stop();
        let channels = pcm.channels.len().clamp(1, 8);
        let child = Command::new("pw-cat")
            .args(["--playback", "--format", "f32", "--latency", "60ms", "--media-category", "Playback", "--media-role", "Music"])
            .args(["--rate", &pcm.rate.to_string(), "--channels", &channels.to_string(), "-P", "{ media.name = \"Qommander quick view\" }", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("can't start pw-cat ({e}); playing needs PipeWire (the pipewire-bin package)"))?;
        let (tx, rx) = mpsc::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&ended);
        let rate = pcm.rate;
        std::thread::spawn(move || feed(child, &pcm, channels, span, &rx, &done));
        *self.now.lock().unwrap() = Some(Playing { span, rate, started: Instant::now(), stop: tx, ended });
        Ok(())
    }

    /// Stops with a short fade.
    pub fn stop(&self) {
        if let Some(p) = self.now.lock().unwrap().take() {
            let _ = p.stop.send(());
        }
    }

    /// The frame being heard, or None when nothing plays (or it has played out).
    pub fn position(&self) -> Option<u64> {
        let now = self.now.lock().unwrap();
        let p = now.as_ref()?;
        let heard = (p.started.elapsed().as_secs_f64() - PLAYS_AFTER).max(0.0);
        let pos = p.span.at((heard * p.rate as f64) as u64);
        if pos.is_none() && p.ended.load(Ordering::Relaxed) {
            return None;
        }
        Some(pos.unwrap_or(p.span.end))
    }

    pub fn playing(&self) -> bool {
        self.position().is_some()
    }

    /// What plays now, to restart it changed (loop on or off).
    pub fn span(&self) -> Option<Span> {
        self.now.lock().unwrap().as_ref().map(|p| p.span)
    }
}

fn feed(mut child: Child, pcm: &Pcm, channels: usize, span: Span, stop: &Receiver<()>, ended: &AtomicBool) {
    let Some(mut stdin) = child.stdin.take() else { return };
    let rate = pcm.rate as f64;
    let fade = ((FADE * rate) as usize).max(1);
    let frames = pcm.channels.first().map_or(0, Vec::len) as u64;
    let (start, end) = (span.start.min(frames), span.end.min(frames));
    let mut pos = span.from.min(end);
    let mut written: usize = 0;
    let mut buf: Vec<u8> = Vec::with_capacity(CHUNK * channels * 4);
    let mut fading_out: Option<usize> = None;
    loop {
        match stop.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) if fading_out.is_none() => fading_out = Some(0),
            _ => {}
        }
        if pos >= end {
            if span.looping && end > start {
                pos = start;
            } else {
                break;
            }
        }
        buf.clear();
        let n = (CHUNK as u64).min(end - pos) as usize;
        for i in 0..n {
            let f = (pos as usize) + i;
            // Fade in at the start, out when told to stop; never a jump from or to silence.
            let k_in = ((written + i) as f32 / fade as f32).min(1.0);
            let k_out = fading_out.map_or(1.0, |o| 1.0 - ((o + i) as f32 / fade as f32).min(1.0));
            let k = k_in * k_out;
            for c in 0..channels {
                let v = pcm.channels.get(c).or(pcm.channels.first()).map_or(0.0, |ch| ch[f]) * k;
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        if stdin.write_all(&buf).is_err() {
            break;
        }
        written += n;
        pos += n as u64;
        if let Some(o) = &mut fading_out {
            *o += n;
            if *o >= fade {
                // Faded out: end at once rather than play out the buffer.
                let _ = child.kill();
                let _ = child.wait();
                ended.store(true, Ordering::Relaxed);
                return;
            }
        }
    }
    // Played to the end: let pw-cat play out what it has.
    drop(stdin);
    let _ = child.wait();
    std::thread::sleep(Duration::from_millis(10));
    ended.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_in_a_span() {
        let once = Span { from: 10, start: 0, end: 100, looping: false };
        assert_eq!(once.at(0), Some(10));
        assert_eq!(once.at(89), Some(99));
        assert_eq!(once.at(90), None);
        let looped = Span { from: 30, start: 20, end: 40, looping: true };
        assert_eq!(looped.at(9), Some(39));
        assert_eq!(looped.at(10), Some(20));
        assert_eq!(looped.at(35), Some(25));
    }
}
