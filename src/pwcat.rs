// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! What PipeWire's `pw-cat` and `pw-record` take for a stream of bare float samples. Since
//! PipeWire 1.2 they take `--raw`; before it (Linux Mint 22 and Ubuntu 24.04 have 1.0) there is
//! no such option, and `pw-cat` exits at once when given one. Without it, `pw-cat` reads its
//! stdin as a sound file, so the stream starts with a WAV header for float samples of unknown
//! length; `pw-record` writes bare samples to stdout either way.

use std::process::Command;
use std::sync::OnceLock;

/// Whether this `pw-cat` takes `--raw` (asked once, from its help). When it can't be asked,
/// as if it did: then starting it fails with the usual message.
fn takes_raw() -> bool {
    static RAW: OnceLock<bool> = OnceLock::new();
    *RAW.get_or_init(|| match Command::new("pw-cat").arg("--help").output() {
        Ok(out) => help_has_raw(&out.stdout) || help_has_raw(&out.stderr),
        Err(_) => true,
    })
}

fn help_has_raw(help: &[u8]) -> bool {
    String::from_utf8_lossy(help).contains("--raw")
}

/// `--raw` when this PipeWire has it, else nothing: for the arguments of `pw-cat --playback`
/// and `pw-record` reading or writing bare samples.
pub fn raw_arg() -> &'static [&'static str] {
    if takes_raw() { &["--raw"] } else { &[] }
}

/// What to write to `pw-cat --playback` before the samples: nothing when it takes `--raw`,
/// else a WAV header for 32-bit float samples.
pub fn header(rate: u32, channels: usize) -> Vec<u8> {
    if takes_raw() { Vec::new() } else { wav_header(rate, channels) }
}

/// A WAV header for interleaved 32-bit float samples (format 3, IEEE float), its sizes the
/// largest there are, as for a stream whose length isn't known.
fn wav_header(rate: u32, channels: usize) -> Vec<u8> {
    let channels = channels as u16;
    let block = channels * 4;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&u32::MAX.to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&3u16.to_le_bytes());
    h.extend_from_slice(&channels.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * block as u32).to_le_bytes());
    h.extend_from_slice(&block.to_le_bytes());
    h.extend_from_slice(&32u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&u32::MAX.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_for_floats() {
        let h = wav_header(48000, 2);
        assert_eq!(h.len(), 44);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(&h[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([h[20], h[21]]), 3, "IEEE float");
        assert_eq!(u16::from_le_bytes([h[22], h[23]]), 2);
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 48000);
        assert_eq!(u32::from_le_bytes([h[28], h[29], h[30], h[31]]), 48000 * 8);
        assert_eq!(u16::from_le_bytes([h[32], h[33]]), 8);
        assert_eq!(u16::from_le_bytes([h[34], h[35]]), 32);
        assert_eq!(&h[36..40], b"data");
    }

    #[test]
    fn finds_raw_in_the_help() {
        // PipeWire 1.2's help has the option; 1.0's doesn't.
        assert!(help_has_raw(b"  -a, --raw                             RAW mode\n"));
        assert!(!help_has_raw(b"  -p, --playback                        Playback mode\n  -d, --dsd                             DSD mode\n"));
    }
}
