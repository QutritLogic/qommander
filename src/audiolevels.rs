// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Level analysis for the audio quick view: decoding (symphonia), sample and true peak, RMS,
//! DC, clipping, silence, stereo image, effective bit depth, and loudness after ITU-R BS.1770-4 /
//! EBU R128 (integrated, momentary, short-term, loudness range). Formats symphonia can't decode
//! (Opus) are decoded by the page and their samples sent here instead.

use crate::fsops::{err, expand};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;

/// Decoded audio at the file's own rate, one vector per channel, scaled to ±1.0.
pub struct Pcm {
    pub channels: Vec<Vec<f32>>,
    pub rate: u32,
    /// Bits per sample of integer formats; 0 for float and lossy ones.
    pub bits: u32,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Loudness {
    pub integrated: Option<f64>,
    pub range: Option<f64>,
    pub momentary_max: Option<f64>,
    pub short_term_max: Option<f64>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ChannelStats {
    pub peak: f64,
    pub rms: f64,
    pub dc: f64,
    /// Runs of three or more samples in a row at full scale.
    pub clips: u64,
    /// Samples over full scale (float files).
    pub overs: u64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Stereo {
    /// +1 mono-like, 0 wide, −1 out of phase.
    pub correlation: Option<f64>,
    /// dB, positive when the left is louder.
    pub balance: Option<f64>,
    pub identical: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub channels: Vec<ChannelStats>,
    pub true_peak: f64,
    /// Seconds of silence (below −60 dBFS on every channel) at the start and the end.
    pub lead: f64,
    pub tail: f64,
    pub silent: bool,
    pub stereo: Option<Stereo>,
    /// Integer files whose samples all fit a coarser grid (16-bit padded to 24).
    pub effective_bits: Option<u32>,
}

/// Minimum, maximum and RMS per column of a waveform picture.
#[derive(Serialize, Debug)]
pub struct Lane {
    pub min: Vec<f32>,
    pub max: Vec<f32>,
    pub rms: Vec<f32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Levels {
    pub sample_rate: u32,
    pub channel_count: usize,
    pub frames: u64,
    /// The whole file in `columns` columns, for the first two channels; empty if none asked.
    pub overview: Vec<Lane>,
    /// None when the file is too short to measure (under 0.4 s).
    pub loudness: Option<Loudness>,
    /// Everything else; only when asked for (true peak is slow).
    pub analysis: Option<Analysis>,
}

// ── cancelling ────────────────────────────────────────────────────────────────

/// The single-file view and the multi-file view each cancel their own older analyses.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Single,
    Multi,
}

static LATEST: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// An analysis with `epoch` stops once one with a later epoch starts in its group.
struct Ticket(usize, u64);

impl Ticket {
    fn new(group: Group, epoch: u64) -> Self {
        LATEST[group as usize].fetch_max(epoch, Ordering::Relaxed);
        Ticket(group as usize, epoch)
    }
    fn cancelled(&self) -> bool {
        LATEST[self.0].load(Ordering::Relaxed) > self.1
    }
    fn check(&self) -> Result<(), String> {
        if self.cancelled() { Err("cancelled".into()) } else { Ok(()) }
    }
}

// ── decoding ──────────────────────────────────────────────────────────────────

/// Decodes the default audio track. `stop` is polled between packets.
pub fn decode(source: Box<dyn MediaSource>, ext: &str, stop: &dyn Fn() -> bool) -> Result<Pcm, String> {
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let (rate, bits, playable) = decode_each(source, ext, stop, &mut |planes, _| {
        // Every channel keeps the same length, also when a link changes their number (a
        // channel that appears starts with silence, one that ends continues with it).
        let before = channels.first().map_or(0, Vec::len);
        if channels.len() < planes.len() {
            channels.resize_with(planes.len(), || vec![0.0; before]);
        }
        let frames = planes.first().map_or(0, Vec::len);
        for (k, c) in channels.iter_mut().enumerate() {
            match planes.get(k) {
                Some(p) => c.extend_from_slice(p),
                None => c.resize(before + frames, 0.0),
            }
        }
    })?;
    // Some decoders leave the encoder's padding at the end; the container knows the true length.
    if let Some(n) = playable.filter(|&n| n > 0) {
        channels.iter_mut().for_each(|c| c.truncate(n as usize));
    }
    if channels.first().is_none_or(Vec::is_empty) || rate == 0 {
        return Err("no audio in this file".into());
    }
    Ok(Pcm { channels, rate, bits })
}

/// Decodes the default audio track, giving each piece to `each` as planar samples. Returns
/// the rate, the bits per sample (0 for float) and the length the container gives, if any.
fn decode_each(source: Box<dyn MediaSource>, ext: &str, stop: &dyn Fn() -> bool, each: &mut dyn FnMut(&[Vec<f32>], u32)) -> Result<(u32, u32, Option<u64>), String> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| e.to_string())?;
    let track = format.default_track(TrackType::Audio).ok_or("no audio track")?;
    let (mut id, playable) = (track.id, track.num_frames);
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("no audio track")?.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| e.to_string())?;
    let mut float = false;
    let mut rate = params.sample_rate.unwrap_or(0);
    let mut planes: Vec<Vec<f32>> = Vec::new();
    loop {
        if stop() {
            return Err("cancelled".into());
        }
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            // A chained Ogg file's next link: its own track and a decoder for it.
            Err(symphonia::core::errors::Error::ResetRequired) => {
                let track = format.default_track(TrackType::Audio).ok_or("no audio track after a new link")?;
                id = track.id;
                let p = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("no audio track after a new link")?.clone();
                decoder = symphonia::default::get_codecs().make_audio_decoder(&p, &AudioDecoderOptions::default()).map_err(|e| e.to_string())?;
                continue;
            }
            // Some files end in a truncated packet; what came before is still good.
            Err(symphonia::core::errors::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // A damaged packet is skipped, as players do.
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        };
        rate = decoded.spec().rate();
        float |= matches!(decoded, GenericAudioBufferRef::F32(_) | GenericAudioBufferRef::F64(_));
        decoded.copy_to_vecs_planar::<f32>(&mut planes);
        each(&planes, rate);
    }
    let bits = if float { 0 } else { params.bits_per_sample.unwrap_or(0) };
    Ok((rate, bits, playable))
}

/// Files bigger than this are measured as they are decoded, never held whole: loudness and
/// the waveform overview, not the rest (true peak, statistics) nor the spectrogram.
pub const STREAMED: u64 = crate::viewer::AUDIO_LIMIT;

/// Frames per block of the streamed overview: 1024 frames of a 48 kHz file are 21 ms.
const BLOCK: usize = 1024;

/// Loudness and overview of a big file, decoded piece by piece. Memory: the 100 ms segment
/// energies and min/max/sum of squares per 1024 frames, some 20 MB for a 4 GB recording.
fn stream_levels(source: Box<dyn MediaSource>, ext: &str, columns: usize, stop: &dyn Fn() -> bool) -> Result<Levels, String> {
    struct Chan {
        /// K-weighting state, as in segment_energy.
        s: [f64; 6],
        seg_sum: f64,
        energy: Vec<f64>,
        /// Per block of BLOCK frames: min, max, sum of squares; `cur` the one being filled.
        blocks: Vec<(f32, f32, f64)>,
        cur: (f32, f32, f64),
    }
    const EMPTY: (f32, f32, f64) = (f32::MAX, f32::MIN, 0.0);
    let mut chans: Vec<Chan> = Vec::new();
    let (mut seg, mut filled, mut in_block, mut frames) = (0usize, 0usize, 0usize, 0u64);
    let mut k: Option<(u32, [Biquad; 2])> = None;
    let (rate, _, playable) = decode_each(source, ext, stop, &mut |planes, rate| {
        if chans.is_empty() {
            chans = (0..planes.len().max(1)).map(|_| Chan { s: [0.0; 6], seg_sum: 0.0, energy: Vec::new(), blocks: Vec::new(), cur: EMPTY }).collect();
        }
        if k.is_none_or(|(r, _)| r != rate) && rate > 0 {
            k = Some((rate, k_weighting(rate as f64)));
            seg = (rate as f64 / 10.0).round() as usize;
        }
        let Some((_, [(b, a), (_, a2)])) = k else { return };
        let n = planes.first().map_or(0, Vec::len);
        for i in 0..n {
            for (c, ch) in chans.iter_mut().enumerate() {
                let v = planes.get(c).and_then(|p| p.get(i)).copied().unwrap_or(0.0);
                ch.cur = (ch.cur.0.min(v), ch.cur.1.max(v), ch.cur.2 + v as f64 * v as f64);
                let [x1, x2, y1, y2, z1, z2] = ch.s;
                let x = v as f64;
                let y = b[0] * x + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
                let z = y - 2.0 * y1 + y2 - a2[0] * z1 - a2[1] * z2;
                ch.s = [x, x1, y, y1, z, z1];
                ch.seg_sum += z * z;
            }
            in_block += 1;
            if in_block == BLOCK {
                in_block = 0;
                for ch in chans.iter_mut() {
                    ch.blocks.push(std::mem::replace(&mut ch.cur, EMPTY));
                }
            }
            filled += 1;
            if filled == seg {
                filled = 0;
                for ch in chans.iter_mut() {
                    ch.energy.push(std::mem::take(&mut ch.seg_sum));
                }
            }
        }
        frames += n as u64;
    })?;
    if in_block > 0 {
        for ch in chans.iter_mut() {
            ch.blocks.push(ch.cur);
        }
    }
    let frames = playable.filter(|&n| n > 0).map_or(frames, |n| n.min(frames));
    if frames == 0 || rate == 0 {
        return Err("no audio in this file".into());
    }
    let loudness = loudness_of(&chans.iter().map(|c| c.energy.clone()).collect::<Vec<_>>(), seg);
    let overview = if columns == 0 {
        Vec::new()
    } else {
        chans
            .iter()
            .take(2)
            .map(|ch| {
                let step = ch.blocks.len() as f64 / columns as f64;
                let mut lane = Lane { min: vec![0.0; columns], max: vec![0.0; columns], rms: vec![0.0; columns] };
                for x in 0..columns {
                    let start = (x as f64 * step) as usize;
                    let end = (((x + 1) as f64 * step) as usize).max(start + 1).min(ch.blocks.len());
                    let part = ch.blocks.get(start..end).unwrap_or_default();
                    if part.is_empty() {
                        continue;
                    }
                    lane.min[x] = part.iter().map(|b| b.0).fold(f32::MAX, f32::min);
                    lane.max[x] = part.iter().map(|b| b.1).fold(f32::MIN, f32::max);
                    lane.rms[x] = (part.iter().map(|b| b.2).sum::<f64>() / (part.len() * BLOCK) as f64).sqrt() as f32;
                }
                lane
            })
            .collect()
    };
    Ok(Levels { sample_rate: rate, channel_count: chans.len(), frames, overview, loudness, analysis: None })
}

// ── analysis ──────────────────────────────────────────────────────────────────

/// BS.1770 K-weighting (high shelf, then high-pass) for any sample rate, as in libebur128:
/// two biquads as ([b0, b1, b2], [a1, a2]).
/// A biquad as ([b0, b1, b2], [a1, a2]).
pub(crate) type Biquad = ([f64; 3], [f64; 2]);

pub(crate) fn k_weighting(fs: f64) -> [Biquad; 2] {
    use std::f64::consts::PI;
    let k = (PI * 1681.974450955533 / fs).tan();
    let q = 0.7071752369554196;
    let vh = 10f64.powf(3.999843853973347 / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = (
        [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    );
    let k = (PI * 38.13547087602444 / fs).tan();
    let q = 0.5003270373238773;
    let a0 = 1.0 + k / q + k * k;
    let hp = ([1.0, -2.0, 1.0], [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]);
    [shelf, hp]
}

/// Squared K-weighted samples summed per segment of `seg` samples, for one channel.
fn segment_energy(x: &[f32], fs: f64, seg: usize) -> Vec<f64> {
    let [(b, a), (_, a2)] = k_weighting(fs);
    let (mut x1, mut x2, mut y1, mut y2, mut z1, mut z2) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    x.chunks_exact(seg)
        .map(|chunk| {
            let mut sum = 0.0;
            for &v in chunk {
                let v = v as f64;
                let y = b[0] * v + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
                (x2, x1) = (x1, v);
                let z = y - 2.0 * y1 + y2 - a2[0] * z1 - a2[1] * z2;
                (y2, y1) = (y1, y);
                (z2, z1) = (z1, z);
                sum += z * z;
            }
            sum
        })
        .collect()
}

/// Loudness of windows `len` segments long, stepped one segment (100 ms) at a time.
fn windows(energy: &[Vec<f64>], weights: &[f64], len: usize, seg: usize) -> Vec<f64> {
    let n = (energy[0].len() + 1).saturating_sub(len);
    (0..n)
        .map(|k| {
            let z: f64 = energy.iter().zip(weights).map(|(e, w)| w * e[k..k + len].iter().sum::<f64>() / (len * seg) as f64).sum();
            -0.691 + 10.0 * (if z == 0.0 { 1e-30 } else { z }).log10()
        })
        .collect()
}

/// Channel weights by the usual layout for that many, as libebur128 takes them: quad
/// (L R Ls Rs), 5.0 (L R C Ls Rs), else the WAV order (L R C LFE Ls Rs). The surrounds count
/// for more, and the LFE not at all.
pub(crate) fn channel_weights(count: usize) -> Vec<f64> {
    let layout: &[f64] = match count {
        4 => &[1.0, 1.0, 1.41, 1.41],
        5 => &[1.0, 1.0, 1.0, 1.41, 1.41],
        6.. => &[1.0, 1.0, 1.0, 0.0, 1.41, 1.41],
        _ => &[],
    };
    (0..count).map(|c| layout.get(c).copied().unwrap_or(1.0)).collect()
}

/// The power mean of loudness values, as a loudness.
fn mean(ls: &[f64]) -> f64 {
    -0.691 + 10.0 * (ls.iter().map(|l| 10f64.powf((l + 0.691) / 10.0)).sum::<f64>() / ls.len() as f64).log10()
}

/// Integrated loudness from the momentary blocks (400 ms, stepped 100 ms): blocks above
/// −70 LUFS, then those within 10 LU of their mean.
pub(crate) fn integrated(momentary: &[f64]) -> Option<f64> {
    let abs: Vec<f64> = momentary.iter().copied().filter(|&l| l > -70.0).collect();
    if abs.is_empty() {
        return None;
    }
    let gate = mean(&abs) - 10.0;
    let rel: Vec<f64> = abs.iter().copied().filter(|&l| l > gate).collect();
    (!rel.is_empty()).then(|| mean(&rel))
}

/// Integrated loudness kept up to date block by block, for a recording that may run for
/// hours: blocks are counted in bins of 0.01 LU (their power summed), so each reading costs
/// the same however long it ran, as in libebur128. Blocks within the bin of the relative gate
/// all count or all don't, which moves the result by well under 0.01 LU.
#[derive(Debug, Clone)]
pub(crate) struct Gated {
    /// Per bin from −70 LUFS up: summed power and count.
    bins: Vec<(f64, u64)>,
}

impl Gated {
    const STEP: f64 = 0.01;
    const TOP: f64 = 30.0;

    pub(crate) fn new() -> Self {
        Gated { bins: vec![(0.0, 0); ((Self::TOP + 70.0) / Self::STEP) as usize + 1] }
    }

    pub(crate) fn clear(&mut self) {
        self.bins.fill((0.0, 0));
    }

    /// One momentary block's loudness.
    pub(crate) fn push(&mut self, l: f64) {
        if l > -70.0 {
            let i = (((l + 70.0) / Self::STEP) as usize).min(self.bins.len() - 1);
            self.bins[i].0 += 10f64.powf((l + 0.691) / 10.0);
            self.bins[i].1 += 1;
        }
    }

    pub(crate) fn integrated(&self) -> Option<f64> {
        let mean = |bins: &[(f64, u64)]| {
            let (p, n) = bins.iter().fold((0.0, 0u64), |(p, n), b| (p + b.0, n + b.1));
            (n > 0).then(|| -0.691 + 10.0 * (p / n as f64).log10())
        };
        let gate = mean(&self.bins)? - 10.0;
        let from = (((gate + 70.0) / Self::STEP).max(0.0) as usize + 1).min(self.bins.len());
        mean(&self.bins[from..])
    }
}

/// Loudness after BS.1770-4 / EBU R128 and EBU Tech 3342; None under 0.4 s.
pub fn loudness(channels: &[Vec<f32>], fs: u32) -> Option<Loudness> {
    let seg = (fs as f64 / 10.0).round() as usize;
    if seg == 0 || channels[0].len() < seg * 4 {
        return None;
    }
    let energy: Vec<Vec<f64>> = channels.iter().map(|x| segment_energy(x, fs as f64, seg)).collect();
    loudness_of(&energy, seg)
}

/// Loudness from each channel's K-weighted energy per 100 ms segment of `seg` frames.
fn loudness_of(energy: &[Vec<f64>], seg: usize) -> Option<Loudness> {
    if seg == 0 || energy.first().is_none_or(|e| e.len() < 4) {
        return None;
    }
    let weights = channel_weights(energy.len());
    let momentary = windows(energy, &weights, 4, seg);
    let short_term = windows(energy, &weights, 30, seg);
    let integrated = integrated(&momentary);
    // Loudness range: short-term values above −70 and within 20 LU of their mean, 10th to 95th percentile.
    let st: Vec<f64> = short_term.iter().copied().filter(|&l| l > -70.0).collect();
    let range = (!st.is_empty()).then(|| {
        let gate = mean(&st) - 20.0;
        let mut g: Vec<f64> = st.iter().copied().filter(|&l| l > gate).collect();
        g.sort_by(f64::total_cmp);
        let at = |p: f64| g[((p * (g.len() - 1) as f64).round() as usize).min(g.len() - 1)];
        (!g.is_empty()).then(|| at(0.95) - at(0.1))
    });
    let max = |v: &[f64]| v.iter().copied().reduce(f64::max);
    Some(Loudness { integrated, range: range.flatten(), momentary_max: max(&momentary), short_term_max: max(&short_term) })
}

/// True peak: the peak of the signal oversampled 4× with a 48-tap windowed-sinc interpolator.
pub fn true_peak(x: &[f32]) -> f64 {
    use std::f64::consts::PI;
    const TAPS: usize = 12;
    const PHASES: usize = 4;
    let half = (TAPS * PHASES / 2) as f64;
    let h: Vec<[f64; TAPS]> = (1..PHASES)
        .map(|p| {
            std::array::from_fn(|j| {
                let n = (j * PHASES + p) as f64 - half;
                let t = n / PHASES as f64;
                let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
                sinc * (0.5 + 0.5 * (PI * n / (half + 1.0)).cos())
            })
        })
        .collect();
    let mut peak = x.iter().fold(0f64, |m, &v| m.max((v as f64).abs()));
    // Only stretches near the sample peak can hold a higher true peak, so skip quiet ones.
    let floor = peak * 0.5;
    for i in TAPS..x.len() {
        if ((x[i - TAPS / 2] as f64).abs() < floor) && ((x[i - TAPS / 2 - 1] as f64).abs() < floor) {
            continue;
        }
        for ph in &h {
            let s: f64 = (0..TAPS).map(|j| ph[j] * x[i - j] as f64).sum();
            peak = peak.max(s.abs());
        }
    }
    peak
}

fn channel_stats(x: &[f32]) -> ChannelStats {
    let (mut peak, mut sum, mut sq, mut clips, mut run, mut overs) = (0f64, 0f64, 0f64, 0u64, 0u32, 0u64);
    for &v in x {
        let v = v as f64;
        let a = v.abs();
        peak = peak.max(a);
        sum += v;
        sq += v * v;
        if a > 1.0 {
            overs += 1;
        }
        if a >= 0.99996 {
            run += 1;
            if run == 3 {
                clips += 1;
            }
        } else {
            run = 0;
        }
    }
    let n = x.len().max(1) as f64;
    ChannelStats { peak, rms: (sq / n).sqrt(), dc: sum / n, clips, overs }
}

fn stereo(l: &[f32], r: &[f32]) -> Stereo {
    let (mut lr, mut ll, mut rr, mut same) = (0f64, 0f64, 0f64, true);
    for (&a, &b) in l.iter().zip(r) {
        let (a64, b64) = (a as f64, b as f64);
        lr += a64 * b64;
        ll += a64 * a64;
        rr += b64 * b64;
        same &= a == b;
    }
    let both = ll > 0.0 && rr > 0.0;
    Stereo {
        correlation: both.then(|| lr / (ll * rr).sqrt()),
        balance: both.then(|| 10.0 * (ll / rr).log10()),
        identical: same,
    }
}

/// The coarsest of 8, 16, 20 or 24 bits whose grid every 7th sample sits on.
fn effective_bits(channels: &[Vec<f32>], bits: u32) -> Option<u32> {
    if bits <= 16 {
        return None;
    }
    [8, 16, 20, 24].into_iter().take_while(|&b| b < bits).find(|&b| {
        let scale = 2f64.powi(b as i32 - 1);
        channels.iter().all(|x| x.iter().step_by(7).all(|&v| {
            let v = v as f64 * scale;
            (v - v.round()).abs() <= 1e-4
        }))
    })
}

pub fn analyse(pcm: &Pcm) -> Analysis {
    let ch = &pcm.channels;
    let n = ch[0].len();
    let loud = |i: usize| ch.iter().any(|x| x[i].abs() > 0.001);
    let lead = (0..n).find(|&i| loud(i)).unwrap_or(n);
    let tail = (lead..n).rev().position(loud).unwrap_or(n - lead);
    // Channels in parallel: true peak is the slow part.
    let (channels, peaks): (Vec<_>, Vec<_>) = std::thread::scope(|s| {
        let jobs: Vec<_> = ch.iter().map(|x| s.spawn(move || (channel_stats(x), true_peak(x)))).collect();
        jobs.into_iter().map(|j| j.join().unwrap()).unzip()
    });
    Analysis {
        channels,
        true_peak: peaks.into_iter().fold(0.0, f64::max),
        lead: lead as f64 / pcm.rate as f64,
        tail: tail as f64 / pcm.rate as f64,
        silent: lead == n,
        stereo: (ch.len() == 2).then(|| stereo(&ch[0], &ch[1])),
        effective_bits: effective_bits(ch, pcm.bits),
    }
}

/// The first two channels squeezed into `columns` columns.
pub fn overview(channels: &[Vec<f32>], columns: usize) -> Vec<Lane> {
    if columns == 0 {
        return Vec::new();
    }
    channels
        .iter()
        .take(2)
        .map(|data| {
            let step = data.len() as f64 / columns as f64;
            let mut lane = Lane { min: vec![0.0; columns], max: vec![0.0; columns], rms: vec![0.0; columns] };
            for x in 0..columns {
                let start = (x as f64 * step) as usize;
                let end = (((x + 1) as f64 * step) as usize).max(start + 1).min(data.len());
                let part = data.get(start..end).unwrap_or_default();
                if part.is_empty() {
                    continue;
                }
                lane.min[x] = part.iter().copied().fold(f32::MAX, f32::min);
                lane.max[x] = part.iter().copied().fold(f32::MIN, f32::max);
                lane.rms[x] = (part.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / part.len() as f64).sqrt() as f32;
            }
            lane
        })
        .collect()
}

fn levels(pcm: Pcm, full: bool, columns: usize, ticket: &Ticket, path: Option<&str>) -> Result<Levels, String> {
    // The single-file view keeps a mix for its spectrogram.
    if let (Some(path), Ticket(0, _)) = (path, ticket) {
        ticket.check()?;
        crate::spectrum::remember(path, &pcm);
    }
    let loudness = loudness(&pcm.channels, pcm.rate);
    ticket.check()?;
    let analysis = if full { Some(analyse(&pcm)) } else { None };
    ticket.check()?;
    Ok(Levels {
        sample_rate: pcm.rate,
        channel_count: pcm.channels.len(),
        frames: pcm.channels[0].len() as u64,
        overview: overview(&pcm.channels, columns),
        loudness,
        analysis,
    })
}

// ── commands ──────────────────────────────────────────────────────────────────

/// Decodes and measures an audio file (or one inside an archive). `full` adds everything
/// beyond loudness; `columns` asks for a waveform overview that wide.
pub fn audio_levels(path: String, full: bool, columns: usize, group: Group, epoch: u64) -> Result<Levels, String> {
    let ticket = Ticket::new(group, epoch);
    if let Some(remote) = crate::sftp::open(&path) {
        let shown = std::path::PathBuf::from(&path);
        let ext = shown.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let bytes = crate::viewer::audio_bytes_remote(remote.map_err(err)?, &shown)?;
        let pcm = decode(Box::new(Cursor::new(bytes)), &ext, &|| ticket.cancelled())?;
        return levels(pcm, full, columns, &ticket, Some(&path));
    }
    let shown = path.clone();
    let path = expand(&path);
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let source: Box<dyn MediaSource> = match crate::archive::split(&path).filter(|_| !path.exists()) {
        Some((arch, inner)) => Box::new(Cursor::new(crate::archive::read_entry(&arch, &inner, crate::viewer::AUDIO_LIMIT).map_err(err)?)),
        None if !crate::viewer::is_regular(&path) => return Err(crate::viewer::not_regular(&path)),
        None if std::fs::metadata(&path).is_ok_and(|m| m.len() > STREAMED) => {
            return stream_levels(Box::new(File::open(&path).map_err(err)?), &ext, columns, &|| ticket.cancelled());
        }
        None => Box::new(File::open(&path).map_err(err)?),
    };
    let pcm = decode(source, &ext, &|| ticket.cancelled())?;
    levels(pcm, full, columns, &ticket, Some(&shown))
}

/// Decodes a whole audio file (on this computer, in an archive or on a server) into memory,
/// for the native quick view's waveform and playback. Files over `STREAMED` are refused.
pub fn decode_path(path: &str, stop: &dyn Fn() -> bool) -> Result<Pcm, String> {
    if let Some(remote) = crate::sftp::open(path) {
        let shown = std::path::PathBuf::from(path);
        let ext = shown.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let bytes = crate::viewer::audio_bytes_remote(remote.map_err(err)?, &shown)?;
        return decode(Box::new(Cursor::new(bytes)), &ext, stop);
    }
    let path = expand(path);
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let source: Box<dyn MediaSource> = match crate::archive::split(&path).filter(|_| !path.exists()) {
        Some((arch, inner)) => Box::new(Cursor::new(crate::archive::read_entry(&arch, &inner, crate::viewer::AUDIO_LIMIT).map_err(err)?)),
        None if !crate::viewer::is_regular(&path) => return Err(crate::viewer::not_regular(&path)),
        None if std::fs::metadata(&path).is_ok_and(|m| m.len() > STREAMED) => {
            return Err(format!("too big to play here (over {} MB): play it in the music player", STREAMED >> 20));
        }
        None => Box::new(File::open(&path).map_err(err)?),
    };
    decode(source, &ext, stop)
}

/// Measures decoded samples the way `audio_levels` does (`full`: everything, not only loudness).
pub fn measure(pcm: &Pcm, full: bool) -> Levels {
    let fs = pcm.rate;
    Levels {
        sample_rate: fs,
        channel_count: pcm.channels.len(),
        frames: pcm.channels.first().map_or(0, Vec::len) as u64,
        overview: Vec::new(),
        loudness: loudness(&pcm.channels, fs),
        analysis: full.then(|| analyse(pcm)),
    }
}

/// The same for audio the page decoded itself: the body holds each channel's 32-bit float
/// samples one channel after the other; the headers say how they're laid out.
pub fn audio_levels_pcm(request: crate::bus::RawRequest) -> Result<Levels, String> {
    let header = |name: &str| -> Result<u64, String> {
        request.header(name).and_then(|v| v.parse().ok()).ok_or(format!("missing {name}"))
    };
    let body = &request.body;
    let (rate, count, bits) = (header("x-rate")? as u32, header("x-channels")? as usize, header("x-bits")? as u32);
    let ticket = Ticket::new(if header("x-multi")? == 1 { Group::Multi } else { Group::Single }, header("x-epoch")?);
    if count == 0 || body.len() % (4 * count) != 0 {
        return Err("bad sample data".into());
    }
    if body.is_empty() {
        return Err("the file holds no sound".into());
    }
    let samples: Vec<f32> = body.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let frames = samples.len() / count;
    let channels: Vec<Vec<f32>> = samples.chunks_exact(frames.max(1)).map(<[f32]>::to_vec).collect();
    // x-path (URI-encoded) names the file, for the spectrogram of the single-file view.
    let path = request.header("x-path").map(crate::system::percent_decode);
    levels(Pcm { channels, rate, bits }, header("x-full")? == 1, header("x-columns")? as usize, &ticket, path.as_deref())
}

/// Sample formats a WAV file can be written in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WavFormat {
    Int16,
    Int24,
    Float32,
}

impl WavFormat {
    /// Bytes per sample.
    pub fn bytes(self) -> usize {
        match self {
            WavFormat::Int16 => 2,
            WavFormat::Int24 => 3,
            WavFormat::Float32 => 4,
        }
    }

    /// Appends one sample. Integer formats round and clip; samples that came from integers
    /// of that size come back unchanged.
    pub fn push(self, out: &mut Vec<u8>, v: f32) {
        match self {
            WavFormat::Int16 => out.extend_from_slice(&((v * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()),
            WavFormat::Int24 => out.extend_from_slice(&((v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32).to_le_bytes()[..3]),
            WavFormat::Float32 => out.extend_from_slice(&v.to_le_bytes()),
        }
    }
}

/// The 44-byte header of a WAV file whose data chunk holds `data` bytes.
pub fn wav_header(count: usize, rate: u32, format: WavFormat, data: usize) -> Vec<u8> {
    let tag: u16 = if format == WavFormat::Float32 { 3 } else { 1 };
    let bytes = format.bytes();
    let mut out = Vec::with_capacity(44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data + (data & 1)) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(count as u16).to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&((rate as usize * count * bytes) as u32).to_le_bytes());
    out.extend_from_slice(&((count * bytes) as u16).to_le_bytes());
    out.extend_from_slice(&((bytes * 8) as u16).to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data as u32).to_le_bytes());
    out
}

/// A complete WAV file: `channels` planar, all the same length, at `rate`. Integer formats
/// round and clip; samples that came from integers of that size come back unchanged.
pub fn wav_bytes(channels: &[&[f32]], rate: u32, format: WavFormat) -> Vec<u8> {
    let count = channels.len();
    let frames = channels.first().map_or(0, |c| c.len());
    let data = frames * count * format.bytes();
    let mut out = wav_header(count, rate, format, data);
    out.reserve(data + 1);
    for i in 0..frames {
        for c in channels {
            format.push(&mut out, c[i]);
        }
    }
    if data & 1 == 1 {
        out.push(0);
    }
    out
}

/// Writes a part of the audio the page decoded as a new WAV file. The body holds each
/// channel's 32-bit float samples one after the other; headers: x-rate, x-channels,
/// x-format (int16, int24, float32) and x-dest (URI-encoded path, which must not exist).
pub fn audio_export_wav(request: crate::bus::RawRequest) -> Result<(), String> {
    let header = |name: &str| request.header(name).map(str::to_string).ok_or(format!("missing {name}"));
    let body = &request.body;
    let rate: u32 = header("x-rate")?.parse().map_err(err)?;
    let count: usize = header("x-channels")?.parse().map_err(err)?;
    let format = match header("x-format")?.as_str() {
        "int16" => WavFormat::Int16,
        "int24" => WavFormat::Int24,
        _ => WavFormat::Float32,
    };
    let dest = expand(&crate::system::percent_decode(&header("x-dest")?));
    if count == 0 || body.len() % (4 * count) != 0 {
        return Err("bad sample data".into());
    }
    if body.is_empty() {
        return Err("the file holds no sound".into());
    }
    let samples: Vec<f32> = body.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let frames = samples.len() / count;
    let channels: Vec<&[f32]> = samples.chunks_exact(frames.max(1)).collect();
    let bytes = wav_bytes(&channels, rate, format);
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists { format!("{} already exists", dest.display()) } else { err(e) }
    })?;
    f.write_all(&bytes).and_then(|_| f.sync_all()).map_err(|e| {
        let _ = std::fs::remove_file(&dest);
        err(e)
    })
}

/// Stops analyses of `group` older than `epoch` (the view moved on or closed).
pub fn audio_cancel(group: Group, epoch: u64) {
    if matches!(group, Group::Single) {
        crate::spectrum::forget();
    }
    Ticket::new(group, epoch);
}


#[cfg(test)]
mod tests {
    use super::*;

    /// P4: a big file measured as it is decoded gives what the whole file does.
    #[test]
    fn every_channel_counts_but_the_lfe() {
        assert_eq!(channel_weights(2), [1.0, 1.0]);
        assert_eq!(channel_weights(3), [1.0, 1.0, 1.0]);
        assert_eq!(channel_weights(4), [1.0, 1.0, 1.41, 1.41]);
        assert_eq!(channel_weights(5), [1.0, 1.0, 1.0, 1.41, 1.41]);
        assert_eq!(channel_weights(8), [1.0, 1.0, 1.0, 0.0, 1.41, 1.41, 1.0, 1.0]);
    }

    #[test]
    fn streamed_levels_match_the_whole_file() {
        let rate = 48_000;
        let n = rate as usize * 7 + 123;
        let l: Vec<f32> = (0..n).map(|i| 0.5 * (i as f32 * 0.031).sin() * if i > n / 2 { 0.3 } else { 1.0 }).collect();
        let r: Vec<f32> = (0..n).map(|i| 0.25 * (i as f32 * 0.007).cos()).collect();
        let wav = wav_bytes(&[&l, &r], rate, WavFormat::Float32);
        let whole = decode(Box::new(Cursor::new(wav.clone())), "wav", &|| false).unwrap();
        let want = loudness(&whole.channels, rate).unwrap();
        let want_view = overview(&whole.channels, 300);
        let got = stream_levels(Box::new(Cursor::new(wav)), "wav", 300, &|| false).unwrap();
        let have = got.loudness.unwrap();
        assert_eq!((got.frames, got.channel_count, got.sample_rate), (n as u64, 2, rate));
        for (a, b) in [(want.integrated, have.integrated), (want.range, have.range), (want.momentary_max, have.momentary_max), (want.short_term_max, have.short_term_max)] {
            assert!((a.unwrap() - b.unwrap()).abs() < 1e-9, "{a:?} {b:?}");
        }
        // Columns fall on 1024-frame blocks here, so their edges move a little.
        let (a, b) = (&want_view[0], &got.overview[0]);
        let close = (0..300).filter(|&x| (a.max[x] - b.max[x]).abs() < 0.02 && (a.rms[x] - b.rms[x]).abs() < 0.02).count();
        assert!(close >= 295, "{close} of 300 columns alike");
    }

    fn sine(freq: f64, rate: u32, secs: f64, amp: f64) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32).collect()
    }

    /// EBU Tech 3341: a 1 kHz sine at −23 dBFS in both channels of a stereo file reads −23 LUFS.
    #[test]
    fn loudness_of_the_reference_sine() {
        let amp = 10f64.powf(-23.0 / 20.0);
        let s = sine(1000.0, 48000, 20.0, amp);
        let l = loudness(&[s.clone(), s], 48000).unwrap();
        assert!((l.integrated.unwrap() + 23.0).abs() < 0.1, "{l:?}");
        assert!(l.range.unwrap() < 0.1);
        assert!(loudness(&[sine(1000.0, 48000, 0.3, 0.5)], 48000).is_none(), "under 0.4 s");
    }

    /// Tech 3341 test 2 at 44.1 kHz: rate independence of the K-weighting.
    #[test]
    fn loudness_at_other_rates() {
        let amp = 10f64.powf(-33.0 / 20.0);
        let s = sine(1000.0, 44100, 20.0, amp);
        let l = loudness(&[s.clone(), s], 44100).unwrap();
        assert!((l.integrated.unwrap() + 33.0).abs() < 0.1, "{l:?}");
    }

    #[test]
    fn true_peak_finds_the_peak_between_samples() {
        // fs/4 sine at 45°: every sample lands at ±0.707 of the true peak 1.0.
        let x: Vec<f32> = (0..4800).map(|i| (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin() as f32).collect();
        let sample_peak = x.iter().fold(0f32, |m, v| m.max(v.abs())) as f64;
        assert!((sample_peak - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.001);
        assert!((true_peak(&x) - 1.0).abs() < 0.05, "{}", true_peak(&x));
    }

    #[test]
    fn levels_silence_stereo_and_bits() {
        let rate = 1000;
        let mut l = vec![0f32; 100];
        l.extend(sine(50.0, rate, 1.0, 0.5));
        l.extend(vec![0f32; 50]);
        let r: Vec<f32> = l.iter().map(|v| -v).collect();
        // 16-bit content in a 24-bit file.
        let l: Vec<f32> = l.iter().map(|v| (v * 32768.0).round() / 32768.0).collect();
        let r: Vec<f32> = r.iter().map(|v| (v * 32768.0).round() / 32768.0).collect();
        let a = analyse(&Pcm { channels: vec![l, r], rate, bits: 24 });
        assert!((a.lead - 0.1).abs() < 0.002 && (a.tail - 0.05).abs() < 0.002, "{} {}", a.lead, a.tail);
        let s = a.stereo.unwrap();
        assert!((s.correlation.unwrap() + 1.0).abs() < 1e-6 && s.balance.unwrap().abs() < 1e-6 && !s.identical);
        assert_eq!(a.effective_bits, Some(16));
        assert!((a.channels[0].peak - 0.5).abs() < 0.001 && a.channels[0].clips == 0);
    }

    #[test]
    fn counts_clipped_runs() {
        let x = [0.0, 1.0, 1.0, 1.0, 1.0, 0.0, -1.0, -1.0, 0.5, 1.0, 1.0, 1.0f32];
        assert_eq!(channel_stats(&x).clips, 2);
    }

    #[test]
    fn exported_wav_decodes_to_the_same_samples() {
        let l: Vec<f32> = (0..1000).map(|i| ((i * 37 % 2001) as f32 - 1000.0) / 8_388_608.0 * 4096.0).collect();
        let r: Vec<f32> = l.iter().map(|v| -v).collect();
        for (format, bits) in [(WavFormat::Int24, 24), (WavFormat::Int16, 16), (WavFormat::Float32, 0)] {
            // Values representable at that depth survive exactly.
            let q = |v: f32| match format {
                WavFormat::Int16 => (v * 32768.0).round() / 32768.0,
                WavFormat::Int24 => (v * 8_388_608.0).round() / 8_388_608.0,
                WavFormat::Float32 => v,
            };
            let (ql, qr): (Vec<f32>, Vec<f32>) = (l.iter().map(|&v| q(v)).collect(), r.iter().map(|&v| q(v)).collect());
            let bytes = wav_bytes(&[&ql, &qr], 44100, format);
            let pcm = decode(Box::new(Cursor::new(bytes)), "wav", &|| false).unwrap();
            assert_eq!(pcm.rate, 44100);
            assert_eq!(pcm.bits, bits);
            assert_eq!(pcm.channels, vec![ql, qr], "{format:?}");
        }
    }

    #[test]
    fn decodes_a_wav_file() {
        // 16-bit stereo, 8 kHz, 0.5 s, left at half scale.
        let frames = 4000u32;
        let mut wav = Vec::new();
        let data_len = frames * 4;
        wav.extend(b"RIFF");
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(8000u32.to_le_bytes());
        wav.extend((8000u32 * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        for _ in 0..frames {
            wav.extend(16384i16.to_le_bytes());
            wav.extend(0i16.to_le_bytes());
        }
        let pcm = decode(Box::new(Cursor::new(wav)), "wav", &|| false).unwrap();
        assert_eq!((pcm.rate, pcm.bits, pcm.channels.len(), pcm.channels[0].len()), (8000, 16, 2, 4000));
        assert_eq!(pcm.channels[0][10], 0.5);
        let ov = overview(&pcm.channels, 100);
        assert_eq!((ov.len(), ov[0].max.len(), ov[0].max[50], ov[1].max[50]), (2, 100, 0.5, 0.0));
    }
}
