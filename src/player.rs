// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The music player's sound: decodes a track with symphonia and plays it through PipeWire's
//! `pw-cat --playback`, the way the recorder records with `pw-record`. It streams (a few MB of
//! memory whatever the length of the track), and when a track ends the next one follows on the
//! same stream if it has the same rate and channels, with no gap.
//!
//! (The page's <audio> element would have been simpler, but WebKitGTK's media player plays
//! nothing on some systems, Linux Mint 22 included; quick view decodes whole files, which is
//! fine for samples, not for hour-long mixes.)
//!
//! The page keeps the queue. It starts a track with `player_load`, tells which one follows with
//! `player_next`, and hears back through events: `player-track` when a track starts (also the
//! one that followed by itself), `player-position` a few times a second, `player-ended` when
//! nothing followed, and `player-error`.

use crate::fsops::expand;
use serde::Serialize;
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;
use crate::bus::{AppHandle, Emitter, State};

enum Cmd {
    Pause(bool),
    Seek(u64),
}

#[derive(Default)]
pub struct Player {
    /// The playing thread's controls; dropping the sender stops it.
    tx: Mutex<Option<Sender<Cmd>>>,
    /// The track to follow the current one (set by the page as the queue changes).
    next: Arc<Mutex<Option<String>>>,
    /// Volume 0..1 as f32 bits.
    volume: Arc<AtomicU32>,
    /// What of the analysis is switched off (`NO_SPECTRUM`, `NO_LEVELS`); 0, the default, is all on.
    analysis_off: Arc<AtomicU8>,
    /// Ends (disconnects) when the playing thread has finished, faded out and drained.
    done: Mutex<Option<Receiver<()>>>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct TrackEvent {
    /// Which `player_load` this comes from: the page ignores events of an earlier one (a
    /// thread still ending, or the same file queued twice).
    session: u64,
    path: String,
    duration_ms: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PositionEvent {
    session: u64,
    path: String,
    ms: u64,
    paused: bool,
}

/// Levels of what is playing, for the analyzer under the queue.
#[derive(Serialize, Clone)]
struct MeterEvent {
    session: u64,
    path: String,
    #[serde(flatten)]
    levels: crate::recorder::Levels,
}

/// The spectrum is off: the levels go out without bands, and the FFT isn't done.
const NO_SPECTRUM: u8 = 1;
/// The level meters and loudness are off. With the spectrum off too, nothing is analysed at all.
const NO_LEVELS: u8 = 2;

/// A stream's first sample is heard about this long after it opened (pw-cat's buffer).
const PLAYS_AFTER: Duration = Duration::from_millis(120);

#[derive(Serialize, Clone)]
struct ErrorEvent {
    session: u64,
    path: String,
    error: String,
}

#[derive(Serialize, Clone)]
struct EndEvent {
    session: u64,
    path: String,
}

/// What the timed thread sends when its sound is heard.
enum Timed {
    /// Dropped after a pause or seek (its generation is over).
    Meter(MeterEvent),
    /// A track that follows another on the stream: always sent.
    Track(TrackEvent),
}

/// One track being decoded.
struct Decoding {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    id: u32,
    duration_ms: u64,
    samples: Vec<f32>,
}

impl Decoding {
    fn open(path: &str, start_ms: u64) -> Result<Decoding, String> {
        let p = expand(path);
        if !crate::viewer::is_regular(&p) {
            return Err(crate::viewer::not_regular(&p));
        }
        let file = std::fs::File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = p.extension() {
            hint.with_extension(&ext.to_string_lossy());
        }
        let format = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| format!("{}: {e}", file_name(&p)))?;
        let track = format.default_track(TrackType::Audio).ok_or_else(|| format!("{}: no audio in it", file_name(&p)))?;
        let id = track.id;
        let params = track.codec_params.as_ref().and_then(|c| c.audio()).ok_or("no audio track")?.clone();
        let duration_ms = match (track.num_frames, params.sample_rate) {
            (Some(n), Some(r)) if r > 0 => n * 1000 / r as u64,
            _ => 0,
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| format!("{}: {e}", file_name(&p)))?;
        let mut d = Decoding { format, decoder, id, duration_ms, samples: Vec::new() };
        if start_ms > 0 {
            let _ = d.seek(start_ms);
        }
        Ok(d)
    }

    /// Whether the seek worked (the position only moves then).
    fn seek(&mut self, ms: u64) -> bool {
        let to = SeekTo::Time { time: Time::from_millis_u64(ms), track_id: Some(self.id) };
        let ok = self.format.seek(SeekMode::Accurate, to).is_ok();
        if ok {
            self.decoder.reset();
        }
        ok
    }

    /// The next decoded piece as interleaved samples, with its rate and channel count;
    /// None at the end.
    /// A new decoder for the file's (new) audio track: chained Ogg files change it at each link.
    fn reset(&mut self) -> Result<(), String> {
        let track = self.format.default_track(TrackType::Audio).ok_or("no audio track after a new link")?;
        self.id = track.id;
        let params = track.codec_params.as_ref().and_then(|c| c.audio()).ok_or("no audio track after a new link")?.clone();
        self.decoder = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn next(&mut self) -> Result<Option<(u32, usize)>, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(symphonia::core::errors::Error::ResetRequired) => {
                    self.reset()?;
                    continue;
                }
                Err(symphonia::core::errors::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id != self.id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    let spec = buf.spec();
                    let (rate, channels) = (spec.rate(), spec.channels().count());
                    // A header can say anything: 0 Hz or no channels can't be played (and would
                    // divide by zero below).
                    if rate == 0 || channels == 0 {
                        return Err(format!("the file says {rate} Hz and {channels} channels: it can't be played"));
                    }
                    buf.copy_to_vec_interleaved::<f32>(&mut self.samples);
                    return Ok(Some((rate, channels)));
                }
                // A damaged packet is skipped, as players do.
                Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The PipeWire stream: pw-cat reading float samples from its stdin.
struct Output {
    child: Child,
    stdin: ChildStdin,
    rate: u32,
    channels: usize,
    /// The stream's clock: frame n is heard at `started` + n / rate + PLAYS_AFTER (moved on by
    /// the time spent paused). The analyzer's levels are sent by it.
    started: Instant,
    fed: u64,
    shaper: Shaper,
    /// The last frame written, to ramp down from when the stream ends.
    last: Vec<f32>,
}

/// How long a fade takes: short enough not to be heard as one, long enough not to click.
const FADE: f32 = 0.015;

/// Every change in level is spread over a few milliseconds, never made from one sample to the
/// next: a jump in the signal is a click in speakers and headphones. The envelope fades in at
/// the start of a stream and out before a pause, a seek or a stop; the volume glides too.
struct Shaper {
    env: f32,
    target: f32,
    gain: f32,
    step: f32,
}

impl Shaper {
    fn new(rate: u32, volume: f32) -> Shaper {
        Shaper { env: 0.0, target: 1.0, gain: volume, step: 1.0 / (FADE * rate as f32) }
    }

    /// Applies the envelope and the volume (moving towards `volume`) to interleaved frames.
    fn apply(&mut self, samples: &mut [f32], channels: usize, volume: f32) {
        for frame in samples.chunks_exact_mut(channels.max(1)) {
            self.env = if self.env < self.target { (self.env + self.step).min(self.target) } else { (self.env - self.step).max(self.target) };
            self.gain += (volume - self.gain).clamp(-self.step, self.step);
            let k = self.env * self.gain;
            frame.iter_mut().for_each(|s| *s *= k);
        }
    }

    fn silent(&self) -> bool {
        self.env == 0.0 && self.target == 0.0
    }
}

impl Output {
    fn open(rate: u32, channels: usize, volume: f32) -> Result<Output, String> {
        let mut child = Command::new("pw-cat")
            .arg("--playback")
            .args(crate::pwcat::raw_arg())
            .args(["--format", "f32", "--latency", "100ms", "--media-category", "Playback", "--media-role", "Music"])
            .args(["--rate", &rate.to_string(), "--channels", &channels.to_string(), "-P", "{ media.name = \"Qommander music\" }", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("can't start pw-cat ({e}); the music player needs PipeWire (the pipewire-bin package)"))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        stdin.write_all(&crate::pwcat::header(rate, channels)).map_err(|e| format!("can't play through pw-cat ({e})"))?;
        // A small pipe (Linux gives 64 KB, about 0.4 s of sound): what is shown is what is heard,
        // and pause and seeking act at once. pw-cat's own buffer covers the rest.
        {
            use std::os::fd::AsRawFd;
            unsafe { libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, 16 * 1024) };
        }
        Ok(Output { child, stdin, rate, channels, started: Instant::now(), fed: 0, shaper: Shaper::new(rate, volume), last: vec![0.0; channels] })
    }

    /// Ends after playing out what was written, ramping from the last sample down to silence
    /// first (a track can end mid-wave), so the end is never a click.
    fn finish(mut self) {
        self.ramp_down();
        let Output { mut child, stdin, .. } = self;
        drop(stdin);
        let _ = child.wait();
    }

    /// Writes a short ramp from the last sample written down to silence.
    fn ramp_down(&mut self) {
        let n = (FADE * self.rate as f32) as usize;
        if self.last.iter().any(|v| v.abs() > 1e-4) {
            let last = &self.last;
            let ramp: Vec<u8> = (0..n).flat_map(|i| {
                let k = 1.0 - (i + 1) as f32 / n as f32;
                last.iter().flat_map(move |v| (v * k).to_le_bytes()).collect::<Vec<u8>>()
            }).collect();
            if self.stdin.write_all(&ramp).is_ok() {
                self.fed += n as u64;
            }
        }
        self.last.iter_mut().for_each(|v| *v = 0.0);
    }

    /// Ends at once (a new track was chosen).
    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Plays `path` from `start_ms`, then whatever `next` says, until told to stop.
#[allow(clippy::too_many_arguments)]
fn run(app: AppHandle, session: u64, path: String, start_ms: u64, rx: Receiver<Cmd>, next: Arc<Mutex<Option<String>>>, volume: Arc<AtomicU32>, analysis_off: Arc<AtomicU8>, _done: Sender<()>) {
    let mut out: Option<Output> = None;
    let mut path = path;
    let mut start = start_ms;
    let mut paused = false;
    let take_next = || next.lock().unwrap().take();
    // Levels go out from a thread of their own, each at the moment its sound is heard, so the
    // analyzer moves as evenly as the recorder's (decoding comes in uneven packets). After a
    // pause or a seek, the `generation` changes and the waiting ones are dropped.
    let generation = Arc::new(AtomicU64::new(0));
    // The same thread announces a track that follows another, when it starts being heard.
    let (levels_tx, levels_rx) = mpsc::channel::<(u64, Instant, Timed)>();
    {
        let (app, generation) = (app.clone(), Arc::clone(&generation));
        thread::Builder::new()
            .name("music-levels".into())
            .spawn(move || {
                for (g, due, ev) in levels_rx {
                    let now = Instant::now();
                    if due > now {
                        thread::sleep(due - now);
                    }
                    match ev {
                        Timed::Meter(m) if generation.load(Ordering::Relaxed) == g => {
                            let _ = app.emit("player-meter", m);
                        }
                        Timed::Meter(_) => {}
                        Timed::Track(t) => {
                            let _ = app.emit("player-track", t);
                        }
                    }
                }
            })
            .ok();
    }
    // When the next frame written will be heard: after what is already in the stream.
    let heard_at = |out: &Option<Output>| out.as_ref().map_or_else(Instant::now, |o| o.started + Duration::from_secs_f64(o.fed as f64 / o.rate as f64) + PLAYS_AFTER);
    // Frames of the stream not heard yet (in the pipe and pw-cat's buffer).
    let unheard = |o: &Output| {
        let played = Instant::now().saturating_duration_since(o.started).saturating_sub(PLAYS_AFTER).as_secs_f64() * o.rate as f64;
        o.fed.saturating_sub((played as u64).min(o.fed))
    };
    let mut paused_at: Option<Instant> = None;
    // Wishes that wait for the fade-out (see Shaper).
    let (mut pause_wanted, mut stop_wanted, mut seek_to) = (false, false, None::<u64>);
    // The next track, opened while the last one played out (see the end of a track below).
    let mut opened: Option<Result<Decoding, String>> = None;
    'tracks: loop {
        let mut dec = match opened.take().unwrap_or_else(|| Decoding::open(&path, start)) {
            Ok(d) => d,
            Err(error) => {
                let _ = app.emit("player-error", ErrorEvent { session, path: path.clone(), error });
                if let Some(o) = out.take() {
                    o.finish();
                }
                return;
            }
        };
        // The first track is announced now; one that follows on the stream when it is heard.
        let _ = levels_tx.send((0, heard_at(&out), Timed::Track(TrackEvent { session, path: path.clone(), duration_ms: dec.duration_ms })));
        // Where in the track we are: the start, plus what was written since.
        let (mut base_ms, mut frames) = (start, 0u64);
        let mut last = Instant::now() - Duration::from_secs(1);
        // Levels per track (the integrated loudness is this track's).
        let mut meters: Option<crate::recorder::Meters> = None;
        loop {
            // The page's commands. A pause, a seek or a stop first fades the sound out and
            // happens when it is silent (below); while paused, wait for the next command.
            loop {
                let msg = if paused {
                    let _ = app.emit("player-position", PositionEvent { session, path: path.clone(), ms: base_ms + frames * 1000 / out.as_ref().map_or(44_100, |o| o.rate as u64), paused: true });
                    match rx.recv() {
                        Ok(m) => m,
                        Err(_) => {
                            // Stopped while paused: the stream is silent already.
                            if let Some(o) = out.take() {
                                o.finish();
                            }
                            return;
                        }
                    }
                } else {
                    match rx.try_recv() {
                        Ok(m) => m,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            // Stopped (another track chosen, the player closed, Qommander quit).
                            stop_wanted = true;
                            break;
                        }
                    }
                };
                match msg {
                    Cmd::Pause(true) => pause_wanted = true,
                    Cmd::Pause(false) => {
                        pause_wanted = false;
                        if paused {
                            paused = false;
                            if let (Some(at), Some(o)) = (paused_at.take(), out.as_mut()) {
                                o.started += at.elapsed();
                            }
                        }
                        if let Some(o) = out.as_mut() {
                            o.shaper.target = 1.0;
                        }
                    }
                    Cmd::Seek(ms) if paused || out.is_none() => {
                        // Nothing is sounding: seek at once.
                        if dec.seek(ms) {
                            (base_ms, frames, meters) = (ms, 0, None);
                            generation.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Cmd::Seek(ms) => seek_to = Some(ms),
                }
            }
            let fading = pause_wanted || stop_wanted || seek_to.is_some();
            if fading {
                match out.as_mut() {
                    Some(o) => o.shaper.target = 0.0,
                    None if stop_wanted => return,
                    // No stream yet, nothing sounding: seek and pause at once.
                    None => {
                        if let Some(ms) = seek_to.take()
                            && dec.seek(ms)
                        {
                            (base_ms, frames, meters) = (ms, 0, None);
                        }
                        if pause_wanted {
                            (pause_wanted, paused) = (false, true);
                            continue;
                        }
                    }
                }
            }
            let piece = match dec.next() {
                Ok(p) => p,
                Err(error) => {
                    let _ = app.emit("player-error", ErrorEvent { session, path: path.clone(), error });
                    None
                }
            };
            let Some((rate, channels)) = piece else {
                if stop_wanted {
                    if let Some(o) = out.take() {
                        o.finish();
                    }
                    return;
                }
                // The end of the track: the next one follows on the same stream if it can.
                match take_next() {
                    Some(n) => {
                        // Opening it (a slow disk, a network share) can outlast the sound still
                        // in the stream, which would then run dry mid-wave: a click. It opens
                        // alongside; if the stream is about to run out first, the sound ramps
                        // down to silence and the next track fades in.
                        let (tx, ready) = mpsc::channel();
                        let p = n.clone();
                        thread::Builder::new().name("music-open".into()).spawn(move || drop(tx.send(Decoding::open(&p, 0)))).ok();
                        let left = out.as_ref().map_or(Duration::ZERO, |o| Duration::from_secs_f64(unheard(o) as f64 / o.rate as f64));
                        let gone = || Err(format!("{}: couldn't be opened", file_name(&expand(&n))));
                        opened = Some(match ready.recv_timeout(left.saturating_sub(Duration::from_millis(40))) {
                            Ok(r) => r,
                            Err(_) => {
                                if let Some(o) = out.as_mut() {
                                    o.ramp_down();
                                    o.shaper.env = 0.0;
                                }
                                let r = ready.recv().unwrap_or_else(|_| gone());
                                // The stream ran dry while waiting: what is written next is
                                // heard as soon as it gets there.
                                if let Some(o) = out.as_mut()
                                    && unheard(o) == 0
                                {
                                    o.started = Instant::now().checked_sub(PLAYS_AFTER + Duration::from_secs_f64(o.fed as f64 / o.rate as f64)).unwrap_or(o.started);
                                }
                                r
                            }
                        });
                        (path, start) = (n, 0);
                        continue 'tracks;
                    }
                    None => {
                        if let Some(o) = out.take() {
                            o.finish();
                        }
                        let _ = app.emit("player-ended", EndEvent { session, path: path.clone() });
                        return;
                    }
                }
            };
            let volume_now = f32::from_bits(volume.load(Ordering::Relaxed));
            if out.as_ref().is_none_or(|o| o.rate != rate || o.channels != channels) {
                if let Some(o) = out.take() {
                    o.finish();
                }
                match Output::open(rate, channels, volume_now) {
                    Ok(o) => out = Some(o),
                    Err(error) => {
                        let _ = app.emit("player-error", ErrorEvent { session, path: path.clone(), error });
                        return;
                    }
                }
                if fading {
                    out.as_mut().expect("opened").shaper.target = 0.0;
                }
            }
            let o = out.as_mut().expect("opened above");
            // The levels are of the music itself, before the fades and the volume.
            let mut shaped = dec.samples.clone();
            o.shaper.apply(&mut shaped, channels, volume_now);
            if let Some(tail) = shaped.chunks_exact(channels).last() {
                o.last.clear();
                o.last.extend_from_slice(tail);
            }
            let bytes: Vec<u8> = shaped.iter().flat_map(|s| s.to_le_bytes()).collect();
            let (fed_before, started) = (o.fed, o.started);
            // pw-cat reads as fast as it plays, so this paces the decoding.
            if let Err(e) = o.stdin.write_all(&bytes) {
                let _ = app.emit("player-error", ErrorEvent { session, path: path.clone(), error: format!("the sound stream stopped: {e}") });
                if let Some(o) = out.take() {
                    o.stop();
                }
                return;
            }
            let n = (dec.samples.len() / channels.max(1)) as u64;
            frames += n;
            o.fed += n;
            let silent = o.shaper.silent();
            let off = analysis_off.load(Ordering::Relaxed);
            if off & (NO_SPECTRUM | NO_LEVELS) == NO_SPECTRUM | NO_LEVELS {
                // Switched off: no analysis, no events. Back on, it starts afresh (loudness too).
                meters = None;
            } else {
                let m = meters.get_or_insert_with(|| crate::recorder::Meters::new(channels, rate));
                // Each update covers the frames up to its end: it is due when that frame is heard.
                let (first, tick) = m.until_update();
                let mut k = 0;
                let g = generation.load(Ordering::Relaxed);
                m.feed(&dec.samples, true, |m| {
                    let frame = fed_before + (first + k * tick) as u64;
                    k += 1;
                    let due = started + Duration::from_secs_f64(frame as f64 / rate as f64) + PLAYS_AFTER;
                    let levels = m.levels(off & NO_SPECTRUM == 0);
                    let _ = levels_tx.send((g, due, Timed::Meter(MeterEvent { session, path: path.clone(), levels })));
                });
            }
            if last.elapsed() >= Duration::from_millis(250) {
                last = Instant::now();
                // What is heard, not what was written: the stream holds about 0.15 s more.
                let behind = out.as_ref().map_or(0, unheard);
                let ms = base_ms + frames.saturating_sub(behind) * 1000 / rate as u64;
                let _ = app.emit("player-position", PositionEvent { session, path: path.clone(), ms, paused: false });
            }
            // Faded out: now stop, seek or pause.
            if fading && silent {
                if stop_wanted {
                    if let Some(o) = out.take() {
                        o.finish();
                    }
                    return;
                }
                if let Some(ms) = seek_to.take()
                    && dec.seek(ms)
                {
                    (base_ms, frames, meters) = (ms, 0, None);
                    generation.fetch_add(1, Ordering::Relaxed);
                }
                if pause_wanted {
                    pause_wanted = false;
                    paused = true;
                    paused_at.get_or_insert_with(Instant::now);
                    generation.fetch_add(1, Ordering::Relaxed);
                } else if let Some(o) = out.as_mut() {
                    // After a seek: fade in at the new place.
                    o.shaper.target = 1.0;
                }
            }
        }
    }
}

/// For tests elsewhere: whether opening `p` to play fails (without blocking).
#[cfg(test)]
pub fn open_refuses(p: &Path) -> bool {
    Decoding::open(&p.to_string_lossy(), 0).is_err()
}

/// Starts `path` from `start_ms` (stopping what played), with `next` to follow it.
#[allow(clippy::too_many_arguments)]
pub fn player_load(app: AppHandle, player: State<Player>, session: u64, path: String, next: Option<String>, start_ms: u64, paused: bool) {
    let (tx, rx) = mpsc::channel();
    if paused {
        let _ = tx.send(Cmd::Pause(true));
    }
    // Dropping the old sender ends the old thread (its stream with it).
    *player.tx.lock().unwrap() = Some(tx);
    *player.next.lock().unwrap() = next;
    let (n, v, a) = (Arc::clone(&player.next), Arc::clone(&player.volume), Arc::clone(&player.analysis_off));
    let (done_tx, done_rx) = mpsc::channel();
    *player.done.lock().unwrap() = Some(done_rx);
    thread::Builder::new().name("music".into()).spawn(move || run(app, session, path, start_ms, rx, n, v, a, done_tx)).ok();
}

/// What follows the current track (None: nothing, it ends there).
pub fn player_next(player: State<Player>, next: Option<String>) {
    *player.next.lock().unwrap() = next;
}

pub fn player_pause(player: State<Player>, paused: bool) {
    if let Some(tx) = player.tx.lock().unwrap().as_ref() {
        let _ = tx.send(Cmd::Pause(paused));
    }
}

pub fn player_seek(player: State<Player>, ms: u64) {
    if let Some(tx) = player.tx.lock().unwrap().as_ref() {
        let _ = tx.send(Cmd::Seek(ms));
    }
}

pub fn player_volume(player: State<Player>, volume: f32) {
    player.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

/// Switches the spectrum and the level meters on or off; it takes effect at the next packet.
pub fn player_analysis(player: State<Player>, spectrum: bool, levels: bool) {
    let off = if spectrum { 0 } else { NO_SPECTRUM } | if levels { 0 } else { NO_LEVELS };
    player.analysis_off.store(off, Ordering::Relaxed);
}

pub fn player_stop(player: State<Player>) {
    player.tx.lock().unwrap().take();
    player.next.lock().unwrap().take();
}

impl Player {
    /// At exit: the music fades out and the stream plays out before Qommander ends (a stream
    /// cut off mid-wave clicks in the speakers). Waits 0.6 s at most.
    pub fn shut(&self) {
        self.tx.lock().unwrap().take();
        if let Some(done) = self.done.lock().unwrap().take() {
            let _ = done.recv_timeout(Duration::from_millis(600));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 s 440 Hz tone as a 16-bit WAV.
    fn wav(path: &Path, rate: u32) {
        let n = rate as usize;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n as u32 * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n as u32 * 2).to_le_bytes());
        for i in 0..n {
            let s = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 8000.0) as i16;
            b.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    /// A full-scale sine faded out and in, and a volume jump: no step between two samples may
    /// be larger than the sine's own steepest one (that would be a click).
    #[test]
    fn fades_never_jump() {
        let rate = 48_000;
        let w = std::f32::consts::TAU * 1000.0 / rate as f32;
        let steepest = w * 1.0 + 1e-4; // |d/dn sin(wn)| ≤ w
        let mut sh = Shaper::new(rate, 1.0);
        let mut out = Vec::new();
        let mut n = 0usize;
        let mut chunk = |sh: &mut Shaper, frames: usize, volume: f32, out: &mut Vec<f32>| {
            let mut s: Vec<f32> = (0..frames).map(|i| ((n + i) as f32 * w).sin()).collect();
            n += frames;
            sh.apply(&mut s, 1, volume);
            out.extend(s);
        };
        chunk(&mut sh, 4800, 1.0, &mut out); // fades in, then plays
        sh.target = 0.0;
        chunk(&mut sh, 4800, 1.0, &mut out); // a pause or stop: fades out
        assert!(sh.silent(), "silent after the fade");
        let fade = (FADE * rate as f32) as usize;
        assert!(out[4800 + fade + 1..].iter().all(|v| *v == 0.0), "and silent within {FADE} s");
        sh.target = 1.0;
        chunk(&mut sh, 4800, 1.0, &mut out); // resumed
        chunk(&mut sh, 4800, 0.1, &mut out); // the volume slider pulled down at once
        let worst = out.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f32::max);
        assert!(worst <= steepest, "a step of {worst} (the sine's own is at most {steepest})");
        assert!(out[0].abs() < 1e-3, "a stream starts from silence");
    }

    /// D12: a header that says 0 Hz is an error, not a crash.
    #[test]
    fn a_zero_hertz_file_is_refused() {
        let p = std::env::temp_dir().join(format!("qommander-player-0hz-{}.wav", std::process::id()));
        wav(&p, 48_000);
        let mut b = std::fs::read(&p).unwrap();
        b[24..28].copy_from_slice(&0u32.to_le_bytes()); // sample rate
        std::fs::write(&p, b).unwrap();
        let path = p.to_string_lossy().into_owned();
        let r = Decoding::open(&path, 0).and_then(|mut d| d.next().map(|_| ()));
        std::fs::remove_file(&p).unwrap();
        assert!(r.is_err(), "refused, not played");
    }

    /// B9: a chained Ogg file (two files joined, mono then stereo) plays through its links.
    #[test]
    fn chained_ogg_plays_through() {
        let dir = std::env::temp_dir().join(format!("qommander-chained-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, ch: &str| {
            std::process::Command::new("ffmpeg")
                .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-ac", ch, "-c:a", "libvorbis"])
                .arg(dir.join(name))
                .status()
                .is_ok_and(|s| s.success())
        };
        if !(make("a.ogg", "1") && make("b.ogg", "2")) {
            eprintln!("ffmpeg with Vorbis isn't installed: skipped");
            return;
        }
        let mut joined = std::fs::read(dir.join("a.ogg")).unwrap();
        joined.extend(std::fs::read(dir.join("b.ogg")).unwrap());
        let chained = dir.join("chained.ogg");
        std::fs::write(&chained, joined).unwrap();
        let mut d = Decoding::open(&chained.to_string_lossy(), 0).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        let mut frames = 0;
        while let Some((_, ch)) = d.next().unwrap() {
            seen.insert(ch);
            frames += d.samples.len() / ch;
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [1, 2], "both links, mono then stereo");
        assert!(frames > 80_000, "about two seconds: {frames} frames");
    }

    #[test]
    fn decodes_seeks_and_ends() {
        let p = std::env::temp_dir().join(format!("qommander-player-{}.wav", std::process::id()));
        wav(&p, 48_000);
        let path = p.to_string_lossy().into_owned();
        let mut d = Decoding::open(&path, 0).unwrap();
        assert_eq!(d.duration_ms, 1000);
        let mut frames = 0;
        while let Some((rate, ch)) = d.next().unwrap() {
            assert_eq!((rate, ch), (48_000, 1));
            frames += d.samples.len();
        }
        assert_eq!(frames, 48_000, "every sample, once");
        let mut d = Decoding::open(&path, 750).unwrap();
        let mut rest = 0;
        while d.next().unwrap().is_some() {
            rest += d.samples.len();
        }
        assert!((11_000..=13_000).contains(&rest), "a start at 750 ms leaves about a quarter: {rest}");
        assert!(Decoding::open("/nonexistent/x.flac", 0).is_err());
        std::fs::remove_file(p).unwrap();
    }
}
