// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a sound engineer wants to know about an audio file, read from its headers: format,
//! sample rate, bit depth, bitrate, tags, and the chunks samplers and broadcast tools write
//! into WAV files (ACID, smpl, inst, bext, cue). Level analysis is in audiolevels.rs.

use crate::fsops::{err, expand};
use lofty::file::FileType;
use lofty::prelude::*;
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AudioInfo {
    /// "WAV", "MP3", "FLAC", …
    container: String,
    /// "PCM", "32-bit float", "MPEG-1 Layer III", "AAC", "ALAC", …
    codec: String,
    lossless: bool,
    sample_rate: Option<u32>,
    bit_depth: Option<u8>,
    channels: Option<u8>,
    duration_ms: u64,
    /// Exact length in samples per channel, where the header says.
    frames: Option<u64>,
    /// kbps of the audio stream.
    bitrate: Option<u32>,
    /// Rows for the info panel, grouped: ("Tags", "Title", "…").
    rows: Vec<(String, String, String)>,
    /// Sampler loops, cue points and regions, in sample frames, to draw on the waveform.
    markers: Vec<Marker>,
    /// The ACID chunk of a loop (not a one-shot), for bar lines and the loop length.
    acid: Option<Acid>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    /// "loop" (smpl), "cue" (a point) or "region" (a cue with a length).
    kind: &'static str,
    start: u64,
    /// One past the last frame, for loops and regions.
    end: Option<u64>,
    label: String,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Acid {
    beats: u32,
    tempo: f32,
    beats_per_bar: u16,
}

impl AudioInfo {
    fn row(&mut self, group: &str, label: &str, value: impl Into<String>) {
        let value = value.into();
        let value = value.trim().trim_matches('\0').trim();
        if !value.is_empty() {
            self.rows.push((group.into(), label.into(), value.into()));
        }
    }
}

#[tauri::command(async)]
pub fn audio_info(path: String) -> Result<AudioInfo, String> {
    let remote = crate::sftp::open(&path).transpose().map_err(err)?;
    let path = if remote.is_some() { std::path::PathBuf::from(&path) } else { expand(&path) };
    let mut info = AudioInfo::default();
    // A file inside an archive is read into memory; others straight from disk or the server
    // (only the headers and chunks are read).
    let bytes = match crate::archive::split(&path).filter(|_| remote.is_none() && !path.exists()) {
        // Shared, not copied, by each reader below.
        Some((arch, inner)) => Some(std::sync::Arc::<[u8]>::from(crate::archive::read_entry(&arch, &inner, 512 << 20).map_err(err)?)),
        None => None,
    };
    let open = || -> std::io::Result<Box<dyn ReadSeek>> {
        Ok(match (&bytes, &remote) {
            (Some(b), _) => Box::new(std::io::Cursor::new(std::sync::Arc::clone(b))),
            (None, Some((c, p))) => Box::new(c.open_read(p, 0)?),
            (None, None) if !crate::viewer::is_regular(&path) => {
                return Err(std::io::Error::other(crate::viewer::not_regular(&path)));
            }
            (None, None) => Box::new(File::open(&path)?),
        })
    };
    let tagged = lofty::probe::Probe::new(open().map_err(err)?).guess_file_type().map_err(err)?.read().map_err(err)?;
    let props = tagged.properties();
    info.sample_rate = props.sample_rate();
    info.bit_depth = props.bit_depth();
    info.channels = props.channels();
    info.duration_ms = props.duration().as_millis() as u64;
    info.bitrate = props.audio_bitrate().or(props.overall_bitrate());

    let (container, codec, lossless) = match tagged.file_type() {
        FileType::Wav => ("WAV", "PCM", true),
        FileType::Aiff => ("AIFF", "PCM", true),
        FileType::Flac => ("FLAC", "FLAC", true),
        FileType::Mpeg => ("MP3", "MPEG audio", false),
        FileType::Mp4 => ("MPEG-4", "AAC", false),
        FileType::Aac => ("AAC", "AAC (ADTS)", false),
        FileType::Opus => ("Ogg", "Opus", false),
        FileType::Vorbis => ("Ogg", "Vorbis", false),
        FileType::Speex => ("Ogg", "Speex", false),
        FileType::Ape => ("APE", "Monkey's Audio", true),
        FileType::WavPack => ("WavPack", "WavPack", true),
        FileType::Mpc => ("MPC", "Musepack", false),
        _ => ("Audio", "", false),
    };
    (info.container, info.codec, info.lossless) = (container.into(), codec.into(), lossless);

    match tagged.file_type() {
        FileType::Wav => read_riff(&mut open().map_err(err)?, &mut info).map_err(err)?,
        FileType::Mpeg => read_mpeg(&mut open().map_err(err)?, &mut info).map_err(err)?,
        FileType::Mp4 => {
            let mut f = open().map_err(err)?;
            if let Ok(mp4) = lofty::mp4::Mp4File::read_from(&mut f, lofty::config::ParseOptions::new()) {
                use lofty::mp4::Mp4Codec;
                (info.codec, info.lossless) = match mp4.properties().codec() {
                    Some(Mp4Codec::ALAC) => ("ALAC".into(), true),
                    Some(Mp4Codec::FLAC) => ("FLAC".into(), true),
                    Some(Mp4Codec::MP3) => ("MP3".into(), false),
                    _ => ("AAC".into(), false),
                };
            }
        }
        _ => {}
    }
    if info.lossless && info.frames.is_none() {
        info.frames = info.sample_rate.map(|r| (props.duration().as_secs_f64() * r as f64).round() as u64);
    }

    // Tags: the first non-empty value of each, from whichever tag the file has (ID3, Vorbis, RIFF INFO…).
    let keys = [
        (ItemKey::TrackTitle, "Title"),
        (ItemKey::TrackArtist, "Artist"),
        (ItemKey::AlbumTitle, "Album"),
        (ItemKey::RecordingDate, "Date"),
        (ItemKey::Year, "Year"),
        (ItemKey::Genre, "Genre"),
        (ItemKey::Bpm, "BPM"),
        (ItemKey::IntegerBpm, "BPM"),
        (ItemKey::InitialKey, "Key"),
        (ItemKey::Composer, "Composer"),
        (ItemKey::Label, "Label"),
        (ItemKey::Isrc, "ISRC"),
        (ItemKey::CopyrightMessage, "Copyright"),
        (ItemKey::Comment, "Comment"),
        (ItemKey::Description, "Description"),
        (ItemKey::EncodedBy, "Encoded by"),
        (ItemKey::EncoderSoftware, "Software"),
        (ItemKey::EncoderSettings, "Software"),
        (ItemKey::ReplayGainTrackGain, "ReplayGain"),
    ];
    for (key, label) in keys {
        if info.rows.iter().any(|(g, l, _)| g == "Tags" && l == label) {
            continue;
        }
        if let Some(v) = tagged.tags().iter().find_map(|t| t.get_string(key).filter(|s| !s.trim().is_empty())) {
            info.row("Tags", label, v);
        }
    }
    Ok(info)
}

const NOTES: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];

/// A MIDI note number as a name, e.g. 60 → "C3 (60)" (the octave numbering most DAWs use).
fn note_name(n: u32) -> String {
    if n > 127 {
        return n.to_string();
    }
    format!("{}{} ({n})", NOTES[(n % 12) as usize], n as i32 / 12 - 2)
}

fn u16le(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) as u32)
}
fn u32le(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn f32le(b: &[u8], i: usize) -> f32 {
    f32::from_bits(u32le(b, i))
}
/// A fixed-size text field: up to the first NUL, and nothing at all if it isn't text (some tools,
/// e.g. Logic, leave uninitialised memory after the NUL or in unused fields).
fn text(b: &[u8], range: std::ops::Range<usize>) -> String {
    let Some(field) = b.get(range.start..range.end.min(b.len())) else { return String::new() };
    let field = &field[..field.iter().position(|&c| c == 0).unwrap_or(field.len())];
    match std::str::from_utf8(field) {
        Ok(s) if !s.chars().any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')) => s.trim().to_string(),
        _ => String::new(),
    }
}

/// Seconds as h:mm:ss.mmm.
fn clock(secs: f64) -> String {
    let ms = (secs * 1000.0).round() as u64;
    format!("{}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// Walks the chunks of a RIFF/WAVE file. Only small chunks are read; `data` is skipped.
trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

fn read_riff<R: Read + Seek>(f: &mut R, info: &mut AudioInfo) -> std::io::Result<()> {
    let mut head = [0u8; 12];
    f.read_exact(&mut head)?;
    if &head[8..12] != b"WAVE" {
        return Ok(());
    }
    let mut block_align = 0;
    let mut data_len = None;
    // Cue points and their names (LIST adtl) can come in either order, so they're joined at the end.
    let mut cues: Vec<(u32, u64)> = Vec::new();
    let mut labels: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut lengths: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    loop {
        let mut ch = [0u8; 8];
        if f.read_exact(&mut ch).is_err() {
            break;
        }
        let id = [ch[0], ch[1], ch[2], ch[3]];
        let len = u32le(&ch, 4) as u64;
        let next = f.stream_position()? + len + (len & 1);
        if &id == b"data" {
            data_len = Some(len);
        } else if len <= 1 << 20 {
            let mut b = vec![0u8; len as usize];
            f.read_exact(&mut b)?;
            match &id {
                b"fmt " => {
                    block_align = u16le(&b, 12);
                    let bits = u16le(&b, 14);
                    let mut tag = u16le(&b, 0);
                    if tag == 0xFFFE {
                        // WAVE_FORMAT_EXTENSIBLE: the real format is the first two bytes of the sub-format GUID.
                        tag = u16le(&b, 24);
                        let valid = u16le(&b, 18);
                        if valid != 0 && valid != bits {
                            info.row("Format", "Valid bits", format!("{valid} of {bits}"));
                        }
                        let mask = u32le(&b, 20);
                        if mask != 0 {
                            info.row("Format", "Channel mask", speakers(mask));
                        }
                    }
                    info.codec = match tag {
                        1 => "PCM".into(),
                        3 => format!("{bits}-bit float"),
                        2 => "ADPCM".into(),
                        6 => "A-law".into(),
                        7 => "µ-law".into(),
                        0x50 | 0x55 => "MPEG audio".into(),
                        other => format!("format 0x{other:04x}"),
                    };
                    info.lossless = matches!(tag, 1 | 3);
                }
                b"acid" => {
                    let flags = u32le(&b, 0);
                    let one_shot = flags & 1 != 0;
                    let tempo = f32le(&b, 20);
                    // One-shots carry a leftover tempo and beat count that mean nothing.
                    if tempo > 0.0 && !one_shot {
                        info.row("ACID", "Tempo", format!("{} BPM", (tempo * 100.0).round() / 100.0));
                    }
                    let beats = u32le(&b, 12);
                    if beats > 0 && !one_shot {
                        info.row("ACID", "Length", format!("{beats} beats"));
                    }
                    let (den, num) = (u16le(&b, 16), u16le(&b, 18));
                    if den > 0 && num > 0 && !one_shot {
                        info.row("ACID", "Meter", format!("{num}/{den}"));
                    }
                    if flags & 2 != 0 {
                        info.row("ACID", "Root note", note_name(u16le(&b, 4)));
                    }
                    info.row("ACID", "Type", if one_shot { "One-shot" } else { "Loop" });
                    if !one_shot && tempo > 0.0 && beats > 0 {
                        info.acid = Some(Acid { beats, tempo, beats_per_bar: if num > 0 { num as u16 } else { 4 } });
                    }
                }
                b"smpl" => {
                    let unity = u32le(&b, 12);
                    if unity > 0 {
                        info.row("Sampler", "Root note", note_name(unity));
                    }
                    let loops = u32le(&b, 28) as usize;
                    for i in 0..loops.min(8) {
                        let o = 36 + i * 24;
                        let kind = match u32le(&b, o + 4) {
                            0 => "forward",
                            1 => "ping-pong",
                            2 => "backward",
                            _ => "loop",
                        };
                        let (start, end) = (u32le(&b, o + 8), u32le(&b, o + 12));
                        let count = match u32le(&b, o + 20) {
                            0 => String::new(),
                            n => format!(", {n}×"),
                        };
                        info.row("Sampler", &format!("Loop {}", i + 1), format!("{start}–{end} samples, {kind}{count}"));
                        // smpl's end is the last frame played.
                        if end > start {
                            info.markers.push(Marker { kind: "loop", start: start as u64, end: Some(end as u64 + 1), label: format!("Loop {}", i + 1) });
                        }
                    }
                }
                b"inst" if b.len() >= 7 => {
                    info.row("Sampler", "Root note", note_name(b[0] as u32));
                    let fine = b[1] as i8;
                    if fine != 0 {
                        info.row("Sampler", "Fine tune", format!("{fine:+} cents"));
                    }
                    if b[3] != 0 || b[4] != 127 {
                        info.row("Sampler", "Key range", format!("{} – {}", note_name(b[3] as u32), note_name(b[4] as u32)));
                    }
                }
                b"bext" => {
                    info.row("Broadcast WAV", "Description", text(&b, 0..256));
                    info.row("Broadcast WAV", "Originator", text(&b, 256..288));
                    info.row("Broadcast WAV", "Reference", text(&b, 288..320));
                    info.row("Broadcast WAV", "Recorded", format!("{} {}", text(&b, 320..330), text(&b, 330..338)));
                    let tref = u32le(&b, 338) as u64 | (u32le(&b, 342) as u64) << 32;
                    if let Some(rate) = info.sample_rate.filter(|_| tref > 0) {
                        info.row("Broadcast WAV", "Timecode", clock(tref as f64 / rate as f64));
                    }
                    // Version 2 adds the loudness the recorder measured (hundredths, 0x7fff when unset).
                    if u16le(&b, 346) >= 2 {
                        let v = |i: usize| b.get(i..i + 2).map(|s| i16::from_le_bytes([s[0], s[1]])).filter(|&n| n != 0x7fff && n != 0);
                        if let Some(n) = v(412) {
                            info.row("Broadcast WAV", "Loudness", format!("{:.1} LUFS", n as f64 / 100.0));
                        }
                        if let Some(n) = v(416) {
                            info.row("Broadcast WAV", "True peak", format!("{:.1} dBTP", n as f64 / 100.0));
                        }
                    }
                    info.row("Broadcast WAV", "Coding history", text(&b, 602..b.len()).replace("\r\n", " · "));
                }
                b"cue " => {
                    let n = (u32le(&b, 0) as usize).min((b.len().saturating_sub(4)) / 24);
                    for i in 0..n {
                        let o = 4 + i * 24;
                        // dwSampleOffset is the frame in the data chunk; a few writers leave it 0
                        // and put the frame in dwPosition instead.
                        let (position, offset) = (u32le(&b, o + 4), u32le(&b, o + 20));
                        cues.push((u32le(&b, o), if offset == 0 { position } else { offset } as u64));
                    }
                }
                b"LIST" if b.len() >= 4 && &b[0..4] == b"adtl" => {
                    let mut o = 4;
                    while o + 8 <= b.len() {
                        let sub = &b[o..o + 4];
                        let n = u32le(&b, o + 4) as usize;
                        let body = &b[(o + 8).min(b.len())..(o + 8 + n).min(b.len())];
                        if body.len() >= 4 {
                            let id = u32le(body, 0);
                            match sub {
                                b"labl" => {
                                    labels.insert(id, text(body, 4..body.len()));
                                }
                                b"ltxt" if body.len() >= 8 => {
                                    lengths.insert(id, u32le(body, 4) as u64);
                                }
                                _ => {}
                            }
                        }
                        o += 8 + n + (n & 1);
                    }
                }
                _ => {}
            }
        }
        f.seek(SeekFrom::Start(next))?;
    }
    if let (Some(len), true) = (data_len, block_align > 0) {
        info.frames = Some(len / block_align as u64);
    }
    cues.sort_by_key(|c| c.1);
    for (i, (id, at)) in cues.iter().enumerate() {
        let name = labels.get(id).filter(|s| !s.is_empty()).cloned();
        let len = lengths.get(id).copied().filter(|&n| n > 0);
        if i < 32 {
            let when = info.sample_rate.map(|r| format!("{} · ", clock(*at as f64 / r as f64))).unwrap_or_default();
            let what = match len {
                Some(n) => format!("{when}{n} samples long"),
                None => format!("{when}sample {at}"),
            };
            info.row("Markers", &name.clone().unwrap_or(format!("Cue {}", i + 1)), what);
        }
        info.markers.push(Marker {
            kind: if len.is_some() { "region" } else { "cue" },
            start: *at,
            end: len.map(|n| at + n),
            label: name.unwrap_or(format!("{}", i + 1)),
        });
    }
    if cues.len() > 32 {
        info.row("Markers", "More", format!("{} cue points in all", cues.len()));
    }
    Ok(())
}

/// WAVE_FORMAT_EXTENSIBLE speaker bits as names: "FL FR FC LFE BL BR".
fn speakers(mask: u32) -> String {
    const NAMES: [&str; 18] = ["FL", "FR", "FC", "LFE", "BL", "BR", "FLC", "FRC", "BC", "SL", "SR", "TC", "TFL", "TFC", "TFR", "TBL", "TBC", "TBR"];
    NAMES.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, n)| *n).collect::<Vec<_>>().join(" ")
}

/// The first MPEG frame: version, layer and channel mode, and its Xing/Info or VBRI header, which
/// says whether the file is VBR or CBR and (from LAME) the encoder and the gapless delay/padding.
fn read_mpeg<R: Read + Seek>(f: &mut R, info: &mut AudioInfo) -> std::io::Result<()> {
    let mut buf = vec![0u8; 256 << 10];
    let n = f.read(&mut buf)?;
    buf.truncate(n);
    let mut start = 0;
    if buf.starts_with(b"ID3") && buf.len() > 10 {
        let size = buf[6..10].iter().fold(0usize, |acc, &b| acc << 7 | (b & 0x7f) as usize);
        start = 10 + size + if buf[5] & 0x10 != 0 { 10 } else { 0 };
        if start + 4 > buf.len() {
            f.seek(SeekFrom::Start(start as u64))?;
            buf = vec![0u8; 64 << 10];
            let n = f.read(&mut buf)?;
            buf.truncate(n);
            start = 0;
        }
    }
    let Some(pos) = (start..buf.len().saturating_sub(4)).find(|&i| buf[i] == 0xff && buf[i + 1] & 0xe0 == 0xe0 && buf[i + 1] & 0x06 != 0)
    else {
        return Ok(());
    };
    let h = &buf[pos..];
    let version = match (h[1] >> 3) & 3 {
        3 => "MPEG-1",
        2 => "MPEG-2",
        0 => "MPEG-2.5",
        _ => "MPEG",
    };
    let layer = match (h[1] >> 1) & 3 {
        1 => "Layer III",
        2 => "Layer II",
        3 => "Layer I",
        _ => "",
    };
    info.codec = format!("{version} {layer}");
    let mode = (h[3] >> 6) & 3;
    info.row("Format", "Channel mode", ["Stereo", "Joint stereo", "Dual channel", "Mono"][mode as usize]);
    let side = match (version == "MPEG-1", mode == 3) {
        (true, false) => 32,
        (true, true) => 17,
        (false, false) => 17,
        (false, true) => 9,
    };
    let xing = 4 + side;
    let tag = h.get(xing..xing + 4).unwrap_or_default();
    if tag == b"Xing" || tag == b"Info" {
        info.row("Format", "Bitrate mode", if tag == b"Xing" { "VBR" } else { "CBR" });
        let flags = h.get(xing + 4..xing + 8).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap_or_default()));
        let mut o = xing + 8;
        for (bit, size) in [(1, 4), (2, 4), (4, 100), (8, 4)] {
            if flags & bit != 0 {
                o += size;
            }
        }
        let encoder = text(h, o..o + 9);
        if encoder.starts_with("LAME") || encoder.starts_with("Lavc") || encoder.starts_with("Lavf") {
            info.row("Format", "Encoder", encoder);
            if let Some(d) = h.get(o + 21..o + 24) {
                let delay = (d[0] as u32) << 4 | (d[1] as u32) >> 4;
                let padding = ((d[1] & 0x0f) as u32) << 8 | d[2] as u32;
                info.row("Format", "Gapless", format!("{delay} samples delay, {padding} padding"));
            }
        }
    } else if h.get(36..40) == Some(b"VBRI") {
        info.row("Format", "Bitrate mode", "VBR (Fraunhofer)");
    } else {
        info.row("Format", "Bitrate mode", "CBR (no VBR header)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut c = id.to_vec();
        c.extend_from_slice(&(body.len() as u32).to_le_bytes());
        c.extend_from_slice(body);
        if body.len() % 2 == 1 {
            c.push(0);
        }
        c
    }

    fn le(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn reads_loops_cues_regions_and_acid() {
        // fmt: PCM, stereo, 48 kHz, 24-bit.
        let mut fmt = vec![1, 0, 2, 0];
        fmt.extend_from_slice(&le(&[48000, 48000 * 6]));
        fmt.extend_from_slice(&[6, 0, 24, 0]);
        // smpl: 36-byte header with one loop at 1000–1999 (inclusive end).
        let mut smpl = le(&[0, 0, 0, 60, 0, 0, 0, 1, 0]);
        smpl.extend_from_slice(&le(&[0, 0, 1000, 1999, 0, 0]));
        // cue: id 7 at 24000 (dwSampleOffset), id 3 at 4800 (only dwPosition set).
        let mut cue = le(&[2]);
        cue.extend_from_slice(&le(&[7, 0]));
        cue.extend_from_slice(b"data");
        cue.extend_from_slice(&le(&[0, 0, 24000]));
        cue.extend_from_slice(&le(&[3, 4800]));
        cue.extend_from_slice(b"data");
        cue.extend_from_slice(&le(&[0, 0, 0]));
        // LIST adtl: a name for 7, and a length (a region) and name for 3.
        let mut adtl = b"adtl".to_vec();
        adtl.extend(chunk(b"labl", &[le(&[7]), b"Verse\0".to_vec()].concat()));
        adtl.extend(chunk(b"ltxt", &[le(&[3, 9600, 0]), vec![0; 8]].concat()));
        adtl.extend(chunk(b"labl", &[le(&[3]), b"Intro\0".to_vec()].concat()));
        // acid: a loop of 8 beats at 120 BPM in 3/4.
        let mut acid = le(&[0]);
        acid.extend_from_slice(&[60, 0, 0, 0, 0, 0, 0, 0]);
        acid.extend_from_slice(&le(&[8]));
        acid.extend_from_slice(&[4, 0, 3, 0]);
        acid.extend_from_slice(&120f32.to_le_bytes());

        let mut body = b"WAVE".to_vec();
        for c in [chunk(b"fmt ", &fmt), chunk(b"LIST", &adtl), chunk(b"cue ", &cue), chunk(b"smpl", &smpl), chunk(b"acid", &acid), chunk(b"data", &[0; 12])] {
            body.extend(c);
        }
        let file = chunk(b"RIFF", &body);
        let mut info = AudioInfo { sample_rate: Some(48000), ..Default::default() };
        read_riff(&mut std::io::Cursor::new(file), &mut info).unwrap();

        assert_eq!(
            info.markers,
            vec![
                Marker { kind: "loop", start: 1000, end: Some(2000), label: "Loop 1".into() },
                Marker { kind: "region", start: 4800, end: Some(14400), label: "Intro".into() },
                Marker { kind: "cue", start: 24000, end: None, label: "Verse".into() },
            ]
        );
        assert_eq!(info.acid, Some(Acid { beats: 8, tempo: 120.0, beats_per_bar: 3 }));
        assert_eq!(info.frames, Some(2));
        let row = |label: &str| info.rows.iter().find(|r| r.0 == "Markers" && r.1 == label).map(|r| r.2.clone());
        assert_eq!(row("Verse").as_deref(), Some("0:00:00.500 · sample 24000"));
        assert_eq!(row("Intro").as_deref(), Some("0:00:00.100 · 9600 samples long"));
    }
}
