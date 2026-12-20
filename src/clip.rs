// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Playback for the audio quick view: plays decoded samples from memory through PipeWire's
//! `pw-cat`, from any point, optionally looping a part without a gap (sample loops). The
//! music player (player.rs) streams whole tracks instead.

use crate::audiolevels::Pcm;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::collections::VecDeque;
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
    /// Whether the part plays over and over; changed while it plays (Loop on or off) without
    /// restarting the stream, so nothing is heard twice or skipped.
    looping: Arc<AtomicBool>,
    /// What was written, chunk by chunk: (frames written before it, its first frame, its length).
    /// The playhead comes from this, as the loop can change while the stream plays.
    marks: Arc<Mutex<VecDeque<(u64, u64, u64)>>>,
}

/// Chunks of the written stream kept for the playhead: about 10 s at 48 kHz, far more than
/// pw-cat buffers ahead of what is heard.
const MARKS: usize = 512;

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
            .arg("--playback")
            .args(crate::pwcat::raw_arg())
            .args(["--format", "f32", "--latency", "60ms", "--media-category", "Playback", "--media-role", "Music"])
            .args(["--rate", &pcm.rate.to_string(), "--channels", &channels.to_string(), "-P", "{ media.name = \"Qommander quick view\" }", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("can't start pw-cat ({e}); playing needs PipeWire (the pipewire-bin package)"))?;
        let (tx, rx) = mpsc::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let looping = Arc::new(AtomicBool::new(span.looping));
        let marks = Arc::new(Mutex::new(VecDeque::new()));
        let feeder = Feeder { span, stop: rx, ended: Arc::clone(&ended), looping: Arc::clone(&looping), marks: Arc::clone(&marks) };
        let rate = pcm.rate;
        std::thread::spawn(move || feed(child, &pcm, channels, &feeder));
        *self.now.lock().unwrap() = Some(Playing { span, rate, started: Instant::now(), stop: tx, ended, looping, marks });
        Ok(())
    }

    /// Stops with a short fade.
    pub fn stop(&self) {
        if let Some(p) = self.now.lock().unwrap().take() {
            let _ = p.stop.send(());
        }
    }

    /// Stops with the fade and waits for it, at most `limit`: on quitting, when the feeding
    /// thread would otherwise die mid-stream and leave pw-cat to end the sound with a click.
    pub fn stop_and_wait(&self, limit: Duration) {
        let Some(p) = self.now.lock().unwrap().take() else { return };
        let _ = p.stop.send(());
        let until = Instant::now() + limit;
        while !p.ended.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The frame being heard, or None when nothing plays (or it has played out).
    pub fn position(&self) -> Option<u64> {
        let now = self.now.lock().unwrap();
        let p = now.as_ref()?;
        let heard = ((p.started.elapsed().as_secs_f64() - PLAYS_AFTER).max(0.0) * p.rate as f64) as u64;
        let marks = p.marks.lock().unwrap();
        // Chunks follow each other without gaps, so only the last can end before `heard`.
        let pos = match marks.iter().rev().find(|m| m.0 <= heard) {
            Some(&(at, first, n)) if heard < at + n => Some(first + (heard - at)),
            // Past all that was written: it has played out (or is fading out).
            Some(_) => None,
            // Nothing written yet.
            None => p.span.at(heard),
        };
        if pos.is_none() && p.ended.load(Ordering::Relaxed) {
            return None;
        }
        Some(pos.unwrap_or_else(|| marks.back().map_or(p.span.end, |b| b.1 + b.2)))
    }

    /// Turns looping on or off for what plays, carrying on from where it is. Returns whether
    /// anything plays.
    pub fn set_looping(&self, on: bool) -> bool {
        let mut now = self.now.lock().unwrap();
        let Some(p) = now.as_mut() else { return false };
        p.looping.store(on, Ordering::Relaxed);
        p.span.looping = on;
        true
    }

    pub fn playing(&self) -> bool {
        self.position().is_some()
    }

    /// What plays now, to restart it changed (loop on or off).
    pub fn span(&self) -> Option<Span> {
        self.now.lock().unwrap().as_ref().map(|p| p.span)
    }
}

/// What the feeding thread shares with [`Clip`].
struct Feeder {
    span: Span,
    stop: Receiver<()>,
    ended: Arc<AtomicBool>,
    looping: Arc<AtomicBool>,
    marks: Arc<Mutex<VecDeque<(u64, u64, u64)>>>,
}

fn feed(mut child: Child, pcm: &Pcm, channels: usize, f: &Feeder) {
    let (span, stop, ended) = (f.span, &f.stop, &*f.ended);
    let Some(mut stdin) = child.stdin.take() else { return };
    if stdin.write_all(&crate::pwcat::header(pcm.rate, channels)).is_err() {
        ended.store(true, Ordering::Relaxed);
        return;
    }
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
            if f.looping.load(Ordering::Relaxed) && end > start {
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
        {
            let mut marks = f.marks.lock().unwrap();
            marks.push_back((written as u64, pos, n as u64));
            if marks.len() > MARKS {
                marks.pop_front();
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
