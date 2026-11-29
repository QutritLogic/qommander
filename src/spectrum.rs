// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Spectrogram for the audio quick view. The single-file analysis (audiolevels.rs) leaves a
//! mono mix of the file here, so zooming and scrolling the spectrogram doesn't decode again.

use crate::audiolevels::Pcm;
use realfft::RealFftPlanner;
use std::sync::{Arc, Mutex};

/// Lowest frequency shown; the axis is logarithmic from here to half the sample rate.
pub const MIN_HZ: f64 = 20.0;
/// Level shown as the darkest colour; 0 dB (a full-scale sine) is the brightest.
const FLOOR_DB: f32 = -120.0;
/// Longest mix kept: 2^27 frames of 16-bit samples, 256 MB (about 46 minutes at 48 kHz).
const MAX_FRAMES: usize = 1 << 27;

struct Mix {
    path: String,
    rate: u32,
    /// Longer than MAX_FRAMES: no samples kept.
    too_long: bool,
    /// The channels averaged, as 16-bit samples: at the FFT sizes used here, rounding stays
    /// below the darkest colour, and it halves the memory of 32-bit floats.
    samples: Arc<Vec<i16>>,
}

static MIX: Mutex<Option<Mix>> = Mutex::new(None);

/// Keeps a mono mix of `pcm` for spectrograms of `path`, replacing any earlier file.
pub fn remember(path: &str, pcm: &Pcm) {
    let frames = pcm.channels.first().map_or(0, Vec::len);
    if frames > MAX_FRAMES {
        *MIX.lock().unwrap() = Some(Mix { path: path.to_string(), rate: pcm.rate, too_long: true, samples: Arc::default() });
        return;
    }
    let scale = 32767.0 / pcm.channels.len() as f32;
    let samples = (0..frames)
        .map(|i| (pcm.channels.iter().map(|c| c[i]).sum::<f32>() * scale).round().clamp(-32768.0, 32767.0) as i16)
        .collect();
    *MIX.lock().unwrap() = Some(Mix { path: path.to_string(), rate: pcm.rate, too_long: false, samples: Arc::new(samples) });
}

/// Frees the mix (the quick view moved to another file or closed).
pub fn forget() {
    *MIX.lock().unwrap() = None;
}

/// FFT size: about 1/6 s for detail down to hum and rumble (8192 at 48 kHz, 6 Hz per bin),
/// shorter only when zoomed in so far that a window would smear over more than 16 columns.
fn fft_size(rate: u32, per_column: f64) -> usize {
    let longest = ((rate as f64 / 6.0) as usize).next_power_of_two().clamp(1024, 16384);
    // `longest` is 1024 for rates up to 6144 Hz: the lower bound must never pass it.
    ((per_column * 16.0) as usize).next_power_of_two().clamp(2048.min(longest), longest)
}

/// Brightness 0–255 per pixel, `rows` × `columns`, top row first (highest frequency), for the
/// frames `start`..`end` of `x` at `rate`.
pub fn render(x: &[i16], rate: u32, start: f64, end: f64, columns: usize, rows: usize) -> Vec<u8> {
    let mut out = vec![0u8; rows * columns];
    if columns == 0 || rows == 0 || end <= start || x.is_empty() {
        return out;
    }
    let per_column = (end - start) / columns as f64;
    let n = fft_size(rate, per_column);
    // Up to four windows per column when a column spans more than one, so short events
    // between windows still show; each bin keeps its loudest.
    let windows = ((per_column / n as f64).ceil() as usize).clamp(1, 4);
    let hann: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos() as f32).collect();
    // A full-scale sine through a Hann window peaks at n/4 in its bin: that's 0 dB.
    let full = (n as f32 / 4.0 * 32767.0).powi(2);

    // Each pixel row covers a slice of the log axis: the bins inside it, or the nearest bin
    // when the row is narrower than a bin (low frequencies).
    let nyquist = rate as f64 / 2.0;
    let edge = |i: usize| MIN_HZ * (nyquist / MIN_HZ).powf(i as f64 / rows as f64);
    let hz_per_bin = rate as f64 / n as f64;
    let bins: Vec<(usize, usize)> = (0..rows)
        .map(|r| {
            let (lo, hi) = (edge(rows - 1 - r) / hz_per_bin, edge(rows - r) / hz_per_bin);
            let a = lo.ceil() as usize;
            let b = (hi.floor() as usize).min(n / 2);
            if a <= b { (a, b) } else { let m = ((lo + hi) / 2.0).round() as usize; (m.min(n / 2), m.min(n / 2)) }
        })
        .collect();

    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(columns);
    let chunk = columns.div_ceil(threads);
    std::thread::scope(|scope| {
        // Each thread renders a run of whole columns; they're copied into the rows below.
        let mut parts = Vec::new();
        let mut col0 = 0;
        while col0 < columns {
            let cols = chunk.min(columns - col0);
            parts.push((col0, cols));
            col0 += cols;
        }
        let results: Vec<_> = parts
            .into_iter()
            .map(|(c0, cols)| {
                let (hann, bins) = (&hann, &bins);
                scope.spawn(move || {
                    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
                    let mut input = fft.make_input_vec();
                    let mut spectrum = fft.make_output_vec();
                    let mut scratch = fft.make_scratch_vec();
                    let mut power = vec![0f32; n / 2 + 1];
                    let mut column = vec![0u8; cols * rows];
                    for c in 0..cols {
                        power.fill(0.0);
                        for w in 0..windows {
                            let centre = start + ((c0 + c) as f64 + (w as f64 + 0.5) / windows as f64) * per_column;
                            let first = centre as i64 - n as i64 / 2;
                            for (i, v) in input.iter_mut().enumerate() {
                                let at = first + i as i64;
                                *v = if at >= 0 && (at as usize) < x.len() { x[at as usize] as f32 * hann[i] } else { 0.0 };
                            }
                            if fft.process_with_scratch(&mut input, &mut spectrum, &mut scratch).is_err() {
                                continue;
                            }
                            for (p, s) in power.iter_mut().zip(&spectrum) {
                                *p = p.max(s.norm_sqr());
                            }
                        }
                        for (r, &(a, b)) in bins.iter().enumerate() {
                            let p = power[a..=b].iter().copied().fold(0.0, f32::max);
                            let db = 10.0 * (p / full).max(1e-20).log10();
                            column[c * rows + r] = ((db - FLOOR_DB) / -FLOOR_DB * 255.0).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                    (c0, cols, column)
                })
            })
            .collect();
        for h in results {
            let (c0, cols, column) = h.join().expect("spectrogram thread");
            for c in 0..cols {
                for r in 0..rows {
                    out[r * columns + c0 + c] = column[c * rows + r];
                }
            }
        }
    });
    out
}

/// The spectrogram from `start` to `end` seconds of the file in the single-file quick view,
/// as `rows` × `columns` bytes. Fails with "not ready" until that file's analysis has run,
/// and with "too long" for files over MAX_FRAMES.
#[tauri::command(async)]
pub fn audio_spectrogram(path: String, start: f64, end: f64, columns: usize, rows: usize) -> Result<tauri::ipc::Response, String> {
    let (rate, samples) = {
        let mix = MIX.lock().unwrap();
        match mix.as_ref() {
            Some(m) if m.path == path && m.too_long => return Err("too long".into()),
            Some(m) if m.path == path => (m.rate, Arc::clone(&m.samples)),
            _ => return Err("not ready".into()),
        }
    };
    let (columns, rows) = (columns.min(8192), rows.min(2048));
    let r = rate as f64;
    Ok(tauri::ipc::Response::new(render(&samples, rate, start * r, end * r, columns, rows)))
}

#[cfg(test)]
mod tests {
    /// D11: low sample rates (4 kHz sampler sounds) don't panic the FFT size.
    #[test]
    fn fft_size_for_low_rates() {
        for rate in [1, 4000, 5512, 6144, 8000, 48_000, 192_000] {
            for per_column in [1.0, 100.0, 10_000.0] {
                let n = super::fft_size(rate, per_column);
                assert!(n.is_power_of_two() && (1024..=16384).contains(&n), "{rate} Hz: {n}");
            }
        }
    }

    use super::*;

    fn sine(freq: f64, rate: u32, secs: f64, amp: f64) -> Vec<i16> {
        (0..(rate as f64 * secs) as usize).map(|i| (amp * 32767.0 * (std::f64::consts::TAU * freq * i as f64 / rate as f64).sin()) as i16).collect()
    }

    /// The row a frequency lands in, top row 0.
    fn row_of(freq: f64, rate: u32, rows: usize) -> usize {
        let pos = (freq / MIN_HZ).ln() / (rate as f64 / 2.0 / MIN_HZ).ln();
        rows - 1 - (pos * rows as f64) as usize
    }

    #[test]
    fn a_sine_lights_its_own_row() {
        let rate = 48000;
        let x = sine(1000.0, rate, 2.0, 1.0);
        let (cols, rows) = (40, 200);
        let img = render(&x, rate, 0.0, x.len() as f64, cols, rows);
        let r = row_of(1000.0, rate, rows);
        let mid = cols / 2;
        let at = |row: usize| img[row * cols + mid];
        assert!(at(r) >= 250, "full-scale sine should be near 0 dB, got {}", at(r));
        assert!(at(row_of(4000.0, rate, rows)) < 60, "far from the sine should be dark");
        assert!(at(row_of(100.0, rate, rows)) < 60);
    }

    #[test]
    fn hum_at_50_hz_is_resolved() {
        let rate = 44100;
        let x = sine(50.0, rate, 4.0, 0.1);
        let rows = 300;
        let img = render(&x, rate, 0.0, x.len() as f64, 10, rows);
        let r = row_of(50.0, rate, rows);
        // −20 dBFS: about 200 on the 0–255 scale of −120…0 dB.
        let v = img[r * 10 + 5];
        assert!((185..=215).contains(&v), "50 Hz at −20 dBFS gave {v}");
        assert!(img[row_of(200.0, rate, rows) * 10 + 5] < v / 2);
    }

    #[test]
    fn silence_and_empty_input() {
        assert!(render(&vec![0; 48000], 48000, 0.0, 48000.0, 8, 8).iter().all(|&v| v == 0));
        assert_eq!(render(&[], 48000, 0.0, 1.0, 4, 4), vec![0; 16]);
    }

    #[test]
    fn fft_size_follows_the_zoom() {
        assert_eq!(fft_size(48000, 10.0), 2048);
        assert_eq!(fft_size(48000, 200.0), 4096);
        assert_eq!(fft_size(48000, 436.0), 8192);
        assert_eq!(fft_size(48000, 100_000.0), 8192);
        assert_eq!(fft_size(192_000, 100_000.0), 16384);
    }
}
