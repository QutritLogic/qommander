// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The recorder: what the computer plays (an output) or an input, recorded into WAV files.
//!
//! `pw-record` captures 32-bit float samples to its stdout. Outputs are captured from the sink
//! itself (`stream.capture.sink`), not from its `.monitor` source, which on pro-audio sinks
//! such as an RME Babyface delivers only silence. Every channel of the device is captured and
//! the chosen ones are kept, since asking PipeWire for two channels of an `aux0…auxN` device
//! doesn't map them to left and right.
//!
//! While the recorder is open it only listens: the meters, loudness and spectrum go to the
//! page about 25 times a second as `rec-meter` events. Record writes a WAV file; Pause keeps
//! listening but stops writing, and Continue carries on in the same file. A writer thread does
//! the disk work, so a slow disk never holds up the capture. The header is brought up to date
//! every second, so a file is playable even if Qommander stops mid-recording, and a recording
//! that would pass the 4 GB WAV limit continues in a new file ("… (part 2).wav").

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use realfft::RealFftPlanner;
use serde::Serialize;
use crate::bus::{AppHandle, Emitter, State};

use crate::audiolevels::{self, WavFormat};

// ── sources ──────────────────────────────────────────────────────────────────

/// Something to record: an output (what is played to it) or an input.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub name: String,
    pub description: String,
    pub output: bool,
    pub channels: u32,
    pub rate: u32,
    pub default: bool,
}

fn pactl(args: &[&str]) -> Result<String, String> {
    // The C locale: `pactl list` translates its labels.
    let out = Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("can't run pactl ({e}); install it with {}", crate::system::install_hint("pulseaudio-utils", "libpulse")))?;
    if !out.status.success() {
        return Err(format!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Sinks or sources from `pactl list sinks|sources`. Monitor sources are left out: outputs are
/// recorded from the sink itself.
fn parse_sources(listing: &str, output: bool, default: &str) -> Vec<Source> {
    let mut list = Vec::new();
    let mut cur: Option<Source> = None;
    for line in listing.lines() {
        if !line.starts_with(char::is_whitespace) && (line.starts_with("Sink #") || line.starts_with("Source #")) {
            list.extend(cur.take());
            cur = Some(Source { name: String::new(), description: String::new(), output, channels: 0, rate: 0, default: false });
            continue;
        }
        let Some(s) = cur.as_mut() else { continue };
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Name:") {
            s.name = v.trim().to_owned();
            s.default = s.name == default;
        } else if let Some(v) = line.strip_prefix("Description:") {
            s.description = v.trim().to_owned();
        } else if let Some(v) = line.strip_prefix("Sample Specification:") {
            // "s32le 2ch 48000Hz"
            for word in v.split_whitespace() {
                if let Some(n) = word.strip_suffix("ch") {
                    s.channels = n.parse().unwrap_or(0);
                } else if let Some(n) = word.strip_suffix("Hz") {
                    s.rate = n.parse().unwrap_or(0);
                }
            }
        }
    }
    list.extend(cur);
    list.retain(|s| !s.name.is_empty() && s.channels > 0 && !(!output && s.name.ends_with(".monitor")));
    list
}

/// The outputs, then the inputs, each with the default one marked.
pub fn rec_sources() -> Result<Vec<Source>, String> {
    let sink = pactl(&["get-default-sink"]).unwrap_or_default();
    let source = pactl(&["get-default-source"]).unwrap_or_default();
    let mut all = parse_sources(&pactl(&["list", "sinks"])?, true, sink.trim());
    all.extend(parse_sources(&pactl(&["list", "sources"])?, false, source.trim()));
    Ok(all)
}

// ── meters ───────────────────────────────────────────────────────────────────

/// Meter updates per second.
const TICKS: u32 = 25;
/// Waveform columns per update, per channel.
const WAVE_COLS: usize = 4;
/// FFT size for the third-octave bands: about 6 Hz per bin at 48 kHz.
const FFT: usize = 8192;
/// Third-octave centres from 31.5 Hz to 20 kHz (ISO 266), as the page's analyser has them.
fn band_centres() -> impl Iterator<Item = f64> {
    (-15..=13).map(|k| 1000.0 * 2f64.powf(k as f64 / 3.0))
}

/// What the page shows, sent as the `rec-meter` event.
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Meter {
    /// Which opening of the recorder this comes from.
    pub session: u64,
    /// Sample peak per channel since the last update (linear).
    pub peak: Vec<f32>,
    /// RMS per channel since the last update (linear).
    pub rms: Vec<f32>,
    /// Per channel, `WAVE_COLS` pairs of min, max.
    pub wave: Vec<Vec<f32>>,
    /// Third-octave levels in dBFS (a full-scale sine reads 0), for the bands below Nyquist.
    pub bands: Vec<f32>,
    pub momentary: Option<f64>,
    pub short_term: Option<f64>,
    /// Integrated loudness of the recording so far (what is in the file).
    pub integrated: Option<f64>,
    /// "idle", "recording" or "paused".
    pub mode: &'static str,
    /// Frames written to the recording so far.
    pub frames: u64,
    /// Samples at or over full scale in the recording.
    pub overs: u64,
    pub rate: u32,
    /// The file being written.
    pub path: Option<String>,
    /// Why recording stopped by itself (a full disk, the device gone).
    pub error: Option<String>,
}

/// One channel's BS.1770 K-weighting filter, kept between chunks.
#[derive(Debug, Clone)]
struct KFilter {
    b: [f64; 3],
    a: [f64; 2],
    a2: [f64; 2],
    s: [f64; 6],
}

impl KFilter {
    fn new(rate: u32) -> Self {
        let [(b, a), (_, a2)] = audiolevels::k_weighting(rate as f64);
        Self { b, a, a2, s: [0.0; 6] }
    }

    /// The squared K-weighted sample.
    fn energy(&mut self, v: f32) -> f64 {
        let [x1, x2, y1, y2, z1, z2] = self.s;
        let (b, a, a2) = (self.b, self.a, self.a2);
        let v = v as f64;
        let y = b[0] * v + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
        let z = y - 2.0 * y1 + y2 - a2[0] * z1 - a2[1] * z2;
        self.s = [v, x1, y, y1, z, z1];
        z * z
    }
}

/// Loudness of 100 ms segments: momentary and short-term of what comes in, and integrated of
/// the recording.
#[derive(Debug)]
struct Loudness {
    seg: usize,
    weights: Vec<f64>,
    filters: Vec<KFilter>,
    /// The segment being filled: energy per channel and its length in frames.
    sum: Vec<f64>,
    filled: usize,
    /// Weighted energy of the last 30 segments, oldest first.
    recent: VecDeque<f64>,
    /// The recording's own segments (only while it records), and its momentary blocks.
    take: VecDeque<f64>,
    blocks: audiolevels::Gated,
}

impl Loudness {
    fn new(channels: usize, rate: u32) -> Self {
        Self {
            seg: (rate as f64 / 10.0).round() as usize,
            weights: audiolevels::channel_weights(channels),
            filters: vec![KFilter::new(rate); channels],
            sum: vec![0.0; channels],
            filled: 0,
            recent: VecDeque::with_capacity(31),
            take: VecDeque::with_capacity(5),
            blocks: audiolevels::Gated::new(),
        }
    }

    fn new_take(&mut self) {
        self.take.clear();
        self.blocks.clear();
    }

    /// One interleaved frame; `recording` says whether it goes into the file.
    fn frame(&mut self, frame: &[f32], recording: bool) {
        for (c, &v) in frame.iter().enumerate() {
            self.sum[c] += self.filters[c].energy(v);
        }
        self.filled += 1;
        if self.filled < self.seg {
            return;
        }
        let e: f64 = self.sum.iter().zip(&self.weights).map(|(s, w)| s * w).sum();
        self.sum.fill(0.0);
        self.filled = 0;
        if self.recent.len() == 30 {
            self.recent.pop_front();
        }
        self.recent.push_back(e);
        if recording {
            if self.take.len() == 4 {
                self.take.pop_front();
            }
            self.take.push_back(e);
            if self.take.len() == 4 {
                self.blocks.push(lufs(self.take.iter().sum::<f64>() / (4 * self.seg) as f64));
            }
        }
    }

    fn window(&self, len: usize) -> Option<f64> {
        (self.recent.len() >= len).then(|| lufs(self.recent.iter().rev().take(len).sum::<f64>() / (len * self.seg) as f64))
    }
}

fn lufs(z: f64) -> f64 {
    -0.691 + 10.0 * (if z == 0.0 { 1e-30 } else { z }).log10()
}

/// The meters of what comes in, between two updates (also the music player's analyzer).
pub(crate) struct Meters {
    channels: usize,
    rate: u32,
    tick: usize,
    frames: usize,
    peak: Vec<f32>,
    sumsq: Vec<f64>,
    wave: Vec<Vec<f32>>,
    col: Vec<(f32, f32)>,
    col_frames: usize,
    mono: VecDeque<f32>,
    loudness: Loudness,
    fft: Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    window_power: f64,
}

/// What the music player shows of the sound it plays (see `Meters::levels`).
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Levels {
    pub peak: Vec<f32>,
    pub rms: Vec<f32>,
    pub bands: Vec<f32>,
    pub momentary: Option<f64>,
    pub short_term: Option<f64>,
    pub integrated: Option<f64>,
    pub rate: u32,
}

impl Meters {
    /// The levels of the update just finished (call from `feed`'s `emit`).
    /// Without the spectrum's bands (and its FFT) when `bands` is false.
    pub(crate) fn levels(&self, bands: bool) -> Levels {
        let n = self.tick as f64;
        Levels {
            peak: self.peak.clone(),
            rms: self.sumsq.iter().map(|s| (s / n).sqrt() as f32).collect(),
            bands: if bands { self.bands() } else { Vec::new() },
            momentary: self.loudness.window(4),
            short_term: self.loudness.window(30),
            integrated: self.loudness.blocks.integrated(),
            rate: self.rate,
        }
    }

    /// Frames still to come before the next update, and frames per update: where in the
    /// stream each update of a `feed` falls (the music player times them by it).
    pub(crate) fn until_update(&self) -> (usize, usize) {
        (self.tick - self.frames, self.tick)
    }

    pub(crate) fn new(channels: usize, rate: u32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
        // Hann window.
        let window: Vec<f32> = (0..FFT).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FFT as f64).cos()) as f32).collect();
        let window_power = window.iter().map(|&w| (w as f64) * (w as f64)).sum();
        Self {
            channels,
            rate,
            tick: (rate / TICKS).max(WAVE_COLS as u32) as usize,
            frames: 0,
            peak: vec![0.0; channels],
            sumsq: vec![0.0; channels],
            wave: vec![Vec::with_capacity(WAVE_COLS * 2); channels],
            col: vec![(f32::MAX, f32::MIN); channels],
            col_frames: 0,
            mono: VecDeque::from(vec![0.0; FFT]),
            loudness: Loudness::new(channels, rate),
            fft,
            window,
            window_power,
        }
    }

    /// Takes interleaved frames; calls `emit` for each finished update.
    pub(crate) fn feed(&mut self, samples: &[f32], recording: bool, mut emit: impl FnMut(&mut Self)) {
        let per_col = self.tick / WAVE_COLS;
        for frame in samples.chunks_exact(self.channels) {
            let mut mix = 0.0;
            for (c, &v) in frame.iter().enumerate() {
                self.peak[c] = self.peak[c].max(v.abs());
                self.sumsq[c] += (v as f64) * (v as f64);
                let col = &mut self.col[c];
                *col = (col.0.min(v), col.1.max(v));
                mix += v;
            }
            self.mono.pop_front();
            self.mono.push_back(mix / self.channels as f32);
            self.loudness.frame(frame, recording);
            self.col_frames += 1;
            if self.col_frames == per_col && self.wave[0].len() < WAVE_COLS * 2 {
                for (c, col) in self.col.iter_mut().enumerate() {
                    self.wave[c].extend([col.0, col.1]);
                    *col = (f32::MAX, f32::MIN);
                }
                self.col_frames = 0;
            }
            self.frames += 1;
            if self.frames == self.tick {
                emit(self);
                self.frames = 0;
                self.col_frames = 0;
                self.peak.fill(0.0);
                self.sumsq.fill(0.0);
                for w in &mut self.wave {
                    w.clear();
                }
                self.col.fill((f32::MAX, f32::MIN));
            }
        }
    }

    /// Third-octave levels of the last `FFT` samples of the mono mix, in dBFS.
    fn bands(&self) -> Vec<f32> {
        let mut input: Vec<f32> = self.mono.iter().zip(&self.window).map(|(v, w)| v * w).collect();
        let mut spectrum = self.fft.make_output_vec();
        if self.fft.process(&mut input, &mut spectrum).is_err() {
            return Vec::new();
        }
        band_levels(&spectrum, self.rate, self.window_power)
    }
}

/// Third-octave levels in dBFS of the last `FFT` samples of `mono` (fewer are padded with
/// silence), for an analyser of sound already in memory (the audio quick view).
pub fn bands_of(mono: &[f32], rate: u32) -> Vec<f32> {
    thread_local! {
        static FFT_PLAN: (Arc<dyn realfft::RealToComplex<f32>>, Vec<f32>, f64) = {
            let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
            let window: Vec<f32> = (0..FFT).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FFT as f64).cos()) as f32).collect();
            let power = window.iter().map(|&w| (w as f64) * (w as f64)).sum();
            (fft, window, power)
        };
    }
    FFT_PLAN.with(|(fft, window, power)| {
        let tail = &mono[mono.len().saturating_sub(FFT)..];
        let mut input = vec![0f32; FFT];
        for (i, v) in tail.iter().enumerate() {
            let k = FFT - tail.len() + i;
            input[k] = v * window[k];
        }
        let mut spectrum = fft.make_output_vec();
        if fft.process(&mut input, &mut spectrum).is_err() {
            return Vec::new();
        }
        band_levels(&spectrum, rate, *power)
    })
}

/// The ISO names of the bands `bands_of` measures, lowest first.
pub const BAND_NAMES: [&str; 29] = [
    "31.5", "40", "50", "63", "80", "100", "125", "160", "200", "250", "315", "400", "500", "630", "800", "1k", "1.25k", "1.6k", "2k", "2.5k", "3.15k",
    "4k", "5k", "6.3k", "8k", "10k", "12.5k", "16k", "20k",
];

/// Third-octave band levels from a one-sided spectrum of a window with power `window_power`
/// (the sum of its squares): a full-scale sine reads 0 dB.
fn band_levels(spectrum: &[realfft::num_complex::Complex<f32>], rate: u32, window_power: f64) -> Vec<f32> {
    let n = (spectrum.len() - 1) * 2;
    let hz = rate as f64 / n as f64;
    let scale = 4.0 / (n as f64 * window_power);
    let power = |k: usize| spectrum.get(k).map_or(0.0, |c| c.norm_sqr() as f64);
    band_centres()
        .take_while(|fc| fc * 2f64.powf(1.0 / 6.0) < rate as f64 / 2.0)
        .map(|fc| {
            let lo = (fc * 2f64.powf(-1.0 / 6.0) / hz).ceil() as usize;
            let hi = (fc * 2f64.powf(1.0 / 6.0) / hz).floor() as usize;
            // A band narrower than a bin takes the nearest bin.
            let sum: f64 = if hi < lo { power((fc / hz).round() as usize) } else { (lo..=hi).map(power).sum() };
            (10.0 * (sum * scale).max(1e-12).log10()).max(-120.0) as f32
        })
        .collect()
}

// ── the WAV file ─────────────────────────────────────────────────────────────

/// Bytes of samples in one file; past this the recording goes on in a new file.
const MAX_DATA: u64 = 4_000_000_000;

/// A recording being written: one or more WAV files.
struct Take {
    file: BufWriter<File>,
    /// The first file's path without ".wav", for the next parts.
    stem: PathBuf,
    path: PathBuf,
    part: u32,
    format: WavFormat,
    channels: usize,
    rate: u32,
    data: u64,
    frames: u64,
    patched: Instant,
    buf: Vec<u8>,
}

impl Take {
    fn create(path: PathBuf, format: WavFormat, channels: usize, rate: u32) -> Result<Self, String> {
        let file = open_new(&path, format, channels, rate)?;
        let stem = path.with_extension("");
        Ok(Self { file, stem, path, part: 1, format, channels, rate, data: 0, frames: 0, patched: Instant::now(), buf: Vec::new() })
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        self.buf.clear();
        for &v in samples {
            self.format.push(&mut self.buf, v);
        }
        if self.data + self.buf.len() as u64 > MAX_DATA {
            self.close_file()?;
            self.part += 1;
            self.path = unique(&PathBuf::from(format!("{} (part {}).wav", self.stem.display(), self.part)));
            self.file = open_new(&self.path, self.format, self.channels, self.rate)?;
            self.data = 0;
        }
        self.file.write_all(&self.buf).map_err(|e| write_error(&self.path, &e))?;
        self.data += self.buf.len() as u64;
        self.frames += (samples.len() / self.channels) as u64;
        if self.patched.elapsed() >= Duration::from_secs(1) {
            self.patch()?;
        }
        Ok(())
    }

    /// Writes the sizes into the header, so the file plays as far as it has come.
    fn patch(&mut self) -> Result<(), String> {
        self.patched = Instant::now();
        let header = audiolevels::wav_header(self.channels, self.rate, self.format, self.data as usize);
        let err = |e: std::io::Error| write_error(&self.path, &e);
        self.file.flush().map_err(err)?;
        let f = self.file.get_mut();
        f.seek(SeekFrom::Start(0)).map_err(err)?;
        f.write_all(&header).map_err(err)?;
        f.seek(SeekFrom::End(0)).map_err(err)?;
        Ok(())
    }

    fn close_file(&mut self) -> Result<(), String> {
        if self.data & 1 == 1 {
            self.file.write_all(&[0]).map_err(|e| write_error(&self.path, &e))?;
        }
        self.patch()?;
        self.file.get_ref().sync_data().map_err(|e| write_error(&self.path, &e))
    }

    fn finish(mut self) -> Result<Done, String> {
        self.close_file()?;
        Ok(Done { path: self.path.to_string_lossy().into_owned(), frames: self.frames, rate: self.rate, parts: self.part })
    }
}

fn write_error(path: &Path, e: &std::io::Error) -> String {
    format!("can't write {}: {e}", path.display())
}

fn open_new(path: &Path, format: WavFormat, channels: usize, rate: u32) -> Result<BufWriter<File>, String> {
    let file = OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| write_error(path, &e))?;
    let mut w = BufWriter::with_capacity(1 << 20, file);
    w.write_all(&audiolevels::wav_header(channels, rate, format, 0)).map_err(|e| write_error(path, &e))?;
    Ok(w)
}

/// `path`, or "name (2).wav", "name (3).wav"… if it exists.
fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_owned();
    }
    let stem = path.with_extension("");
    (2..).map(|n| PathBuf::from(format!("{} ({n}).wav", stem.display()))).find(|p| !p.exists()).expect("some name is free")
}

/// A finished recording.
#[derive(Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Done {
    /// The last file written (the only one unless the recording passed 4 GB).
    pub path: String,
    pub frames: u64,
    pub rate: u32,
    pub parts: u32,
}

// ── the session ──────────────────────────────────────────────────────────────

const IDLE: u8 = 0;
const RECORDING: u8 = 1;
const PAUSED: u8 = 2;

enum Msg {
    Start(Take),
    Data(Vec<f32>),
    Stop(mpsc::Sender<Result<Option<Done>, String>>),
}

#[derive(Default)]
struct Shared {
    mode: AtomicU8,
    /// Bumped by each new recording, so the reader starts its loudness afresh.
    take: AtomicU64,
    frames: AtomicU64,
    overs: AtomicU64,
    path: Mutex<Option<String>>,
    error: Mutex<Option<String>>,
}

/// The open recorder: `pw-record` and the threads reading and writing.
struct Session {
    child: Child,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Msg>,
    channels: usize,
    rate: u32,
}

impl Session {
    fn stop(&self) -> Result<Option<Done>, String> {
        self.shared.mode.store(IDLE, Ordering::SeqCst);
        let (reply, done) = mpsc::channel();
        self.tx.send(Msg::Stop(reply)).map_err(|_| "the recorder has stopped".to_owned())?;
        done.recv_timeout(Duration::from_secs(30)).map_err(|_| "the recording didn't finish in time".to_owned())?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
pub struct Recorder(Mutex<Option<Session>>);

impl Recorder {
    /// Whether a recording is being made (paused too).
    pub fn recording(&self) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|s| s.shared.mode.load(Ordering::SeqCst) != IDLE)
    }

    /// Closes the recorder, finishing a recording that is still running (at exit).
    pub fn shut(&self) {
        drop(self.0.lock().unwrap().take());
    }
}

/// Numbers the openings of the recorder.
static SESSIONS: AtomicU64 = AtomicU64::new(0);

fn writer_loop(rx: mpsc::Receiver<Msg>, shared: Arc<Shared>) {
    let mut take: Option<Take> = None;
    let fail = |e: String| {
        shared.mode.store(IDLE, Ordering::SeqCst);
        *shared.error.lock().unwrap() = Some(e);
    };
    for msg in rx {
        match msg {
            Msg::Start(t) => take = Some(t),
            Msg::Data(samples) => {
                let Some(t) = take.as_mut() else { continue };
                match t.write(&samples) {
                    Ok(()) => {
                        shared.frames.store(t.frames, Ordering::Relaxed);
                        *shared.path.lock().unwrap() = Some(t.path.to_string_lossy().into_owned());
                    }
                    Err(e) => {
                        // Keep what was written: close the file as far as it got.
                        let _ = take.take().map(Take::finish);
                        fail(e);
                    }
                }
            }
            Msg::Stop(reply) => {
                let _ = reply.send(take.take().map(Take::finish).transpose());
            }
        }
    }
    if let Some(t) = take {
        let _ = t.finish();
    }
}

#[allow(clippy::too_many_arguments)]
fn read_loop(session: u64, mut stdout: ChildStdout, all: usize, keep: Vec<usize>, rate: u32, shared: Arc<Shared>, tx: mpsc::Sender<Msg>, app: AppHandle) {
    let frame_bytes = all * 4;
    let mut buf = vec![0u8; 1024 * frame_bytes];
    let mut filled = 0;
    let mut meters = Meters::new(keep.len(), rate);
    let mut take = shared.take.load(Ordering::SeqCst);
    loop {
        match stdout.read(&mut buf[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
        let whole = filled / frame_bytes * frame_bytes;
        let samples: Vec<f32> = buf[..whole]
            .chunks_exact(frame_bytes)
            .flat_map(|frame| keep.iter().map(move |&c| f32::from_le_bytes(frame[c * 4..c * 4 + 4].try_into().expect("4 bytes"))))
            .collect();
        buf.copy_within(whole..filled, 0);
        filled -= whole;

        let now = shared.take.load(Ordering::SeqCst);
        if now != take {
            take = now;
            meters.loudness.new_take();
        }
        let recording = shared.mode.load(Ordering::SeqCst) == RECORDING;
        if recording {
            let overs = samples.iter().filter(|v| v.abs() >= 1.0).count() as u64;
            shared.overs.fetch_add(overs, Ordering::Relaxed);
            if tx.send(Msg::Data(samples.clone())).is_err() {
                break;
            }
        }
        meters.feed(&samples, recording, |m| {
            let n = m.tick as f64;
            let event = Meter {
                session,
                peak: m.peak.clone(),
                rms: m.sumsq.iter().map(|s| (s / n).sqrt() as f32).collect(),
                wave: m.wave.clone(),
                bands: m.bands(),
                momentary: m.loudness.window(4),
                short_term: m.loudness.window(30),
                integrated: m.loudness.blocks.integrated(),
                mode: match shared.mode.load(Ordering::SeqCst) {
                    RECORDING => "recording",
                    PAUSED => "paused",
                    _ => "idle",
                },
                frames: shared.frames.load(Ordering::Relaxed),
                overs: shared.overs.load(Ordering::Relaxed),
                rate,
                path: shared.path.lock().unwrap().clone(),
                error: shared.error.lock().unwrap().take(),
            };
            let _ = app.emit("rec-meter", event);
        });
    }
    // pw-record ended: the device went away, or the recorder was closed. A take still open is
    // finished now (its header patched), not left until the recorder is closed.
    shared.mode.store(IDLE, Ordering::SeqCst);
    let (reply, finished) = mpsc::channel();
    let done = match tx.send(Msg::Stop(reply)) {
        Ok(()) => finished.recv_timeout(Duration::from_secs(30)).ok().and_then(Result::ok).flatten(),
        Err(_) => None,
    };
    *shared.path.lock().unwrap() = None;
    let _ = app.emit("rec-ended", Ended { session, done });
}

/// The `rec-ended` event: the recorder stopped listening, with the take it finished, if any.
#[derive(Serialize, Clone)]
struct Ended {
    session: u64,
    done: Option<Done>,
}

/// Opens the recorder on `source`, keeping the zero-based `keep` channels of its `channels`.
/// It listens from now on; nothing is written until `rec_record`. Returns the session number
/// that its events carry.
#[allow(clippy::too_many_arguments)]
pub fn rec_open(app: AppHandle, state: State<'_, Recorder>, source: String, output: bool, channels: u32, keep: Vec<usize>, rate: u32) -> Result<u64, String> {
    let mut slot = state.0.lock().unwrap();
    if slot.as_ref().is_some_and(|s| s.shared.mode.load(Ordering::SeqCst) != IDLE) {
        return Err("Stop the recording first".into());
    }
    *slot = None;
    let all = channels as usize;
    if keep.is_empty() || keep.iter().any(|&c| c >= all) || !(8000..=384_000).contains(&rate) {
        return Err("no such channels or sample rate".into());
    }
    let props = if output { "{ stream.capture.sink = true, media.name = \"Qommander recorder\" }" } else { "{ media.name = \"Qommander recorder\" }" };
    let mut child = Command::new("pw-record")
        .args(["--target", &source])
        .args(crate::pwcat::raw_arg())
        .args(["--format", "f32", "--latency", "20ms", "--media-category", "Capture"])
        .args(["--rate", &rate.to_string(), "--channels", &channels.to_string(), "-P", props, "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("can't start pw-record ({e}); recording needs PipeWire (the pipewire-bin package)"))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let shared = Arc::new(Shared::default());
    let (tx, rx) = mpsc::channel();
    let w = Arc::clone(&shared);
    thread::Builder::new().name("rec-writer".into()).spawn(move || writer_loop(rx, w)).map_err(|e| e.to_string())?;
    let (r, rtx) = (Arc::clone(&shared), tx.clone());
    let n = keep.len();
    let session = SESSIONS.fetch_add(1, Ordering::SeqCst) + 1;
    thread::Builder::new().name("rec-reader".into()).spawn(move || read_loop(session, stdout, all, keep, rate, r, rtx, app)).map_err(|e| e.to_string())?;
    *slot = Some(Session { child, shared, tx, channels: n, rate });
    Ok(session)
}

/// Closes the recorder; a recording still running is finished first.
pub fn rec_close(state: State<'_, Recorder>) -> Result<Option<Done>, String> {
    let session = state.0.lock().unwrap().take();
    let Some(s) = session else { return Ok(None) };
    let done = s.stop();
    drop(s);
    done
}

/// Starts recording into `dir`/`name`.wav (or "name (2).wav"… if it exists), as `format`:
/// "int16", "int24" or "float32". Returns the file's path.
pub fn rec_record(state: State<'_, Recorder>, dir: String, name: String, format: String) -> Result<String, String> {
    let slot = state.0.lock().unwrap();
    let s = slot.as_ref().ok_or("the recorder isn't open")?;
    if s.shared.mode.load(Ordering::SeqCst) != IDLE {
        return Err("already recording".into());
    }
    let format = match format.as_str() {
        "int16" => WavFormat::Int16,
        "int24" => WavFormat::Int24,
        "float32" => WavFormat::Float32,
        _ => return Err(format!("unknown format {format}")),
    };
    let dir = PathBuf::from(dir);
    if !dir.is_dir() {
        return Err(format!("{} isn't a folder on this computer", dir.display()));
    }
    let name = name.trim().trim_end_matches(".wav").trim();
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return Err("Give the recording a name (without / and not starting with a dot)".into());
    }
    let path = unique(&dir.join(format!("{name}.wav")));
    let take = Take::create(path.clone(), format, s.channels, s.rate)?;
    let shown = path.to_string_lossy().into_owned();
    s.shared.frames.store(0, Ordering::SeqCst);
    s.shared.overs.store(0, Ordering::SeqCst);
    *s.shared.path.lock().unwrap() = Some(shown.clone());
    s.shared.take.fetch_add(1, Ordering::SeqCst);
    s.tx.send(Msg::Start(take)).map_err(|_| "the recorder has stopped")?;
    s.shared.mode.store(RECORDING, Ordering::SeqCst);
    Ok(shown)
}

/// Pauses (true) or continues (false) the recording, in the same file. Off the main thread: a
/// stop that is flushing holds the recorder, and the window mustn't wait for it.
pub fn rec_pause(state: State<'_, Recorder>, pause: bool) -> Result<(), String> {
    let slot = state.0.lock().unwrap();
    let s = slot.as_ref().ok_or("the recorder isn't open")?;
    let (from, to) = if pause { (RECORDING, PAUSED) } else { (PAUSED, RECORDING) };
    s.shared.mode.compare_exchange(from, to, Ordering::SeqCst, Ordering::SeqCst).map(|_| ()).map_err(|_| "not recording".into())
}

/// Stops the recording and closes its file; the recorder keeps listening.
pub fn rec_stop(state: State<'_, Recorder>) -> Result<Option<Done>, String> {
    let slot = state.0.lock().unwrap();
    let s = slot.as_ref().ok_or("the recorder isn't open")?;
    let done = s.stop();
    *s.shared.path.lock().unwrap() = None;
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    const SINKS: &str = "\
Sink #51
\tState: RUNNING
\tName: alsa_output.babyface.pro-output-0
\tDescription: Babyface (23594934) Pro
\tSample Specification: s32le 12ch 48000Hz
Sink #57
\tName: alsa_output.hdmi-stereo
\tDescription: HDMI
\tSample Specification: s32le 2ch 44100Hz
";

    #[test]
    fn parses_sinks_and_marks_the_default() {
        let list = parse_sources(SINKS, true, "alsa_output.hdmi-stereo");
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].channels, list[0].rate, list[0].default), (12, 48000, false));
        assert_eq!(list[0].description, "Babyface (23594934) Pro");
        assert_eq!((list[1].channels, list[1].rate, list[1].default), (2, 44100, true));
    }

    #[test]
    fn leaves_out_monitor_sources() {
        let sources = "Source #1\n\tName: a.monitor\n\tSample Specification: f32le 2ch 48000Hz\nSource #2\n\tName: mic\n\tSample Specification: s16le 1ch 48000Hz\n";
        let list = parse_sources(sources, false, "mic");
        assert_eq!(list.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["mic"]);
        assert!(list[0].default);
    }

    fn sine(freq: f64, amp: f64, rate: u32, secs: f64) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32).collect()
    }

    #[test]
    fn a_full_scale_sine_reads_0_db_in_its_band() {
        let mut m = Meters::new(1, 48000);
        let x = sine(1000.0, 1.0, 48000, 0.5);
        m.feed(&x, false, |_| {});
        let bands = m.bands();
        assert_eq!(bands.len(), 29);
        let direct = bands_of(&x, 48000);
        assert!(direct[15].abs() < 0.5, "1 kHz band {}", direct[15]);
        assert!(bands[15].abs() < 0.5, "1 kHz band {}", bands[15]);
        assert!(bands[10] < -60.0 && bands[20] < -60.0);
    }

    #[test]
    fn live_loudness_matches_the_file_analysis() {
        // A stereo signal with a quiet and a loud part, fed in uneven chunks.
        let rate = 48000;
        let mut l = sine(997.0, 0.05, rate, 3.0);
        l.extend(sine(440.0, 0.5, rate, 5.0));
        let r: Vec<f32> = l.iter().map(|v| v * 0.7).collect();
        let interleaved: Vec<f32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
        let mut m = Meters::new(2, rate);
        for chunk in interleaved.chunks(2 * 777) {
            m.feed(chunk, true, |_| {});
        }
        let live = m.loudness.blocks.integrated().unwrap();
        let file = audiolevels::loudness(&[l, r], rate).unwrap().integrated.unwrap();
        assert!((live - file).abs() < 0.01, "live {live} file {file}");
    }

    #[test]
    fn writes_a_wav_that_reads_back_and_patches_its_header() {
        let dir = std::env::temp_dir().join(format!("qommander-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = unique(&dir.join("Take.wav"));
        let mut t = Take::create(path.clone(), WavFormat::Int24, 2, 48000).unwrap();
        let x: Vec<f32> = (0..2001).map(|i| (i % 7) as f32 / 8.0 - 0.4).collect();
        t.write(&x[..2000]).unwrap();
        t.write(&x[..1000]).unwrap();
        let done = t.finish().unwrap();
        assert_eq!(done.frames, 1500);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 1500 * 2 * 3);
        assert_eq!(&bytes[..44], &audiolevels::wav_header(2, 48000, WavFormat::Int24, 1500 * 6)[..]);
        // A second take with the same name gets "(2)".
        assert_eq!(unique(&dir.join("Take.wav")), dir.join("Take (2).wav"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
