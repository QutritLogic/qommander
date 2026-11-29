// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The music player's side here: the tracks in files, folders and playlists, with their tags;
//! cover art; and saving the queue as a playlist (.m3u8). Playback itself is the page's
//! <audio> element, which gets each file's bytes through the audio:// scheme (viewer.rs).

use crate::fsops::{err, expand};
use base64::Engine;
use lofty::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

/// What can be played: the formats symphonia decodes (player.rs). Not Opus, which it lacks.
const MUSIC_EXT: &[&str] = &["mp3", "flac", "ogg", "oga", "m4a", "aac", "wav", "aif", "aiff"];
const PLAYLIST_EXT: &[&str] = &["m3u", "m3u8"];
/// More than anyone queues by hand; a whole drive selected by mistake stops here.
const MAX_TRACKS: usize = 20_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disc: Option<u32>,
    pub duration_ms: u64,
    pub cover: bool,
}

fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn is_music(p: &Path) -> bool {
    MUSIC_EXT.contains(&ext_of(p).as_str())
}

fn is_playlist(p: &Path) -> bool {
    PLAYLIST_EXT.contains(&ext_of(p).as_str())
}

/// A track's tags; the file name stands in for a missing title.
fn read_track(p: &Path) -> Track {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut t = Track { path: p.to_string_lossy().into_owned(), title: stem, artist: String::new(), album: String::new(), track: None, disc: None, duration_ms: 0, cover: false };
    if !crate::viewer::is_regular(p) {
        return t;
    }
    let Ok(tagged) = lofty::read_from_path(p) else { return t };
    t.duration_ms = tagged.properties().duration().as_millis() as u64;
    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        let text = |v: Option<std::borrow::Cow<str>>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if let Some(title) = text(tag.title()) {
            t.title = title;
        }
        t.artist = text(tag.artist()).unwrap_or_default();
        t.album = text(tag.album()).unwrap_or_default();
        t.track = tag.track();
        t.disc = tag.disk();
        t.cover = !tag.pictures().is_empty();
    }
    t
}

/// The files a playlist lists, in order: relative to its folder, or absolute, or file:// URIs.
/// Web addresses and lines that aren't files are left out.
pub fn read_playlist(p: &Path) -> std::io::Result<Vec<PathBuf>> {
    let text = std::fs::read(p)?;
    let text = String::from_utf8_lossy(&text);
    let dir = p.parent().unwrap_or(Path::new("/"));
    Ok(text
        .lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}'))
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains("://") || l.starts_with("file://"))
        .map(|l| match l.strip_prefix("file://") {
            // A URI says exactly what the name is, backslashes and all.
            Some(u) => PathBuf::from(std::ffi::OsString::from_vec(crate::viewer::percent_decode(u.strip_prefix("localhost").unwrap_or(u)))),
            None => {
                let l = l.replace('\\', "/");
                if l.starts_with('/') { PathBuf::from(l) } else { dir.join(l) }
            }
        })
        .filter(|p| is_music(p))
        .collect())
}

/// The tracks of one folder and those below it: each folder's tracks by disc, track number and
/// name, folders in name order.
fn folder_tracks(dir: &Path, out: &mut Vec<Track>) {
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut here: Vec<Track> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    // Linked folders aren't followed: a link to a parent folder made this walk endless (or
    // queue the same songs thousands of times). Linked files play as usual.
    let mut items: Vec<(PathBuf, bool)> = rd.flatten().map(|e| (e.path(), e.file_type().is_ok_and(|t| t.is_dir()))).collect();
    items.sort();
    for (p, real_dir) in items {
        if out.len() + here.len() >= MAX_TRACKS {
            break;
        }
        let name_hidden = p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if name_hidden {
            continue;
        }
        if real_dir {
            folders.push(p);
        } else if is_music(&p) && crate::viewer::is_regular(&p) {
            here.push(read_track(&p));
        }
    }
    here.sort_by(|a, b| (a.disc.unwrap_or(0), a.track.unwrap_or(u32::MAX), &a.path).cmp(&(b.disc.unwrap_or(0), b.track.unwrap_or(u32::MAX), &b.path)));
    out.extend(here);
    for f in folders {
        folder_tracks(&f, out);
    }
}

/// The tracks of the given files, folders (everything below them) and playlists, in order.
#[tauri::command(async)]
pub fn music_tracks(paths: Vec<String>) -> Result<Vec<Track>, String> {
    let mut out = Vec::new();
    for p in paths {
        if out.len() >= MAX_TRACKS {
            break;
        }
        let p = expand(&p);
        if p.is_dir() {
            folder_tracks(&p, &mut out);
        } else if is_playlist(&p) {
            let listed = read_playlist(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            out.extend(listed.iter().filter(|f| f.is_file()).take(MAX_TRACKS - out.len()).map(|f| read_track(f)));
        } else if is_music(&p) && p.is_file() {
            out.push(read_track(&p));
        }
    }
    Ok(out)
}

/// The track's embedded cover picture as a data: URL, if it has one.
#[tauri::command(async)]
pub fn music_cover(path: String) -> Result<Option<String>, String> {
    let p = expand(&path);
    if !crate::viewer::is_regular(&p) {
        return Ok(None);
    }
    let tagged = lofty::read_from_path(p).map_err(err)?;
    Ok(front_cover(&tagged).map(|(mime, data)| format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data))))
}

/// The embedded cover: its MIME type and bytes (for the desktop's player, see mpris.rs).
pub(crate) fn cover_picture(p: &Path) -> Option<(String, Vec<u8>)> {
    if !crate::viewer::is_regular(p) {
        return None;
    }
    let tagged = lofty::read_from_path(p).ok()?;
    front_cover(&tagged)
}

/// The front cover if it is marked, else the first picture.
fn front_cover(tagged: &lofty::file::TaggedFile) -> Option<(String, Vec<u8>)> {
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pics = tag.pictures();
    let pic = pics.iter().find(|p| p.pic_type() == lofty::picture::PictureType::CoverFront).or_else(|| pics.first())?;
    let mime = pic.mime_type().map(|m| m.as_str().to_string()).unwrap_or_else(|| "image/jpeg".into());
    Some((mime, pic.data().to_vec()))
}

/// The playlist line for a track: relative to the playlist's folder when it is below it.
fn playlist_entry(t: &Track, dir: &Path) -> String {
    let p = Path::new(&t.path);
    let shown = p.strip_prefix(dir).map(Path::to_path_buf).unwrap_or_else(|_| p.to_path_buf());
    let who = if t.artist.is_empty() { t.title.clone() } else { format!("{} - {}", t.artist, t.title) };
    let shown = shown.to_string_lossy();
    // A name that would read back as something else (a comment, a web address, a Windows
    // separator, two lines, trimmed spaces) is written as a file:// URI instead.
    let plain = !shown.starts_with('#')
        && !shown.contains("://")
        && !shown.contains(['\\', '\n', '\r'])
        && shown.trim() == shown
        && !shown.starts_with('\u{feff}');
    let line = if plain { shown.into_owned() } else { file_uri(p) };
    format!("#EXTINF:{},{}\n{line}\n", t.duration_ms.div_ceil(1000), who.replace(['\n', '\r'], " "))
}

/// `file:///…` for an absolute path, with everything but letters, digits and `/-._~` escaped.
pub(crate) fn file_uri(p: &Path) -> String {
    let mut out = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Writes the queue as an extended M3U playlist in UTF-8 (.m3u8), which other players read too.
#[tauri::command(async)]
pub fn music_save_playlist(path: String, tracks: Vec<Track>) -> Result<(), String> {
    let p = expand(&path);
    let dir = p.parent().unwrap_or(Path::new("/")).to_path_buf();
    let mut text = String::from("#EXTM3U\n");
    for t in &tracks {
        text.push_str(&playlist_entry(t, &dir));
    }
    std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str, title: &str, artist: &str, ms: u64) -> Track {
        Track { path: path.into(), title: title.into(), artist: artist.into(), album: String::new(), track: None, disc: None, duration_ms: ms, cover: false }
    }

    /// H1 and H2: a link back to a parent folder doesn't make the walk endless, and a named
    /// pipe with a music name is passed over instead of blocking.
    #[test]
    fn loops_and_pipes_are_harmless() {
        let dir = std::env::temp_dir().join(format!("qommander-music-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("album")).unwrap();
        std::fs::write(dir.join("album/01 song.mp3"), b"").unwrap();
        std::os::unix::fs::symlink("..", dir.join("album/up1")).unwrap();
        std::os::unix::fs::symlink("..", dir.join("album/up2")).unwrap();
        let fifo = dir.join("album/pipe.mp3");
        let c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        let start = std::time::Instant::now();
        let got = music_tracks(vec![dir.to_string_lossy().into_owned()]).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!(got.len(), 1, "the song once, not the pipe: {:?}", got.iter().map(|t| &t.path).collect::<Vec<_>>());
        assert!(crate::player::open_refuses(&fifo), "the player refuses the pipe at once");
        assert!(music_cover(fifo.to_string_lossy().into_owned()).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn playlists_round_trip() {
        let dir = std::env::temp_dir().join(format!("qommander-music-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Album")).unwrap();
        for f in ["Album/01 One.flac", "Album/02 Two.mp3"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let elsewhere = "/music/elsewhere.ogg";
        let tracks = vec![
            track(&dir.join("Album/01 One.flac").to_string_lossy(), "One", "Band", 61_200),
            track(&dir.join("Album/02 Two.mp3").to_string_lossy(), "Two", "", 1_000),
            track(elsewhere, "Far", "Other", 0),
        ];
        let list = dir.join("mix.m3u8");
        music_save_playlist(list.to_string_lossy().into_owned(), tracks.clone()).unwrap();
        let text = std::fs::read_to_string(&list).unwrap();
        assert_eq!(text, "#EXTM3U\n#EXTINF:62,Band - One\nAlbum/01 One.flac\n#EXTINF:1,Two\nAlbum/02 Two.mp3\n#EXTINF:0,Other - Far\n/music/elsewhere.ogg\n");
        let back = read_playlist(&list).unwrap();
        assert_eq!(back, vec![dir.join("Album/01 One.flac"), dir.join("Album/02 Two.mp3"), PathBuf::from(elsewhere)]);
        // Other players' lists: file:// URIs, Windows separators, web streams (left out).
        std::fs::write(dir.join("other.m3u"), "\u{feff}#EXTM3U\nfile:///music/A%20B.mp3\nAlbum\\01 One.flac\nhttp://radio.example/stream.mp3\n\nnotes.txt\n").unwrap();
        assert_eq!(read_playlist(&dir.join("other.m3u")).unwrap(), vec![PathBuf::from("/music/A B.mp3"), dir.join("Album/01 One.flac")]);
        // Only files that exist become tracks; untagged ones are named after the file.
        let got = music_tracks(vec![list.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(got.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["01 One", "02 Two"]);
        let got = music_tracks(vec![dir.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(got.len(), 2, "a folder gives the music below it, not its playlists");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// B11: names that a plain line can't hold survive a save and a read.
    #[test]
    fn playlists_keep_awkward_names() {
        let dir = std::env::temp_dir().join(format!("qommander-music-odd-{}", std::process::id()));
        let names = ["#1 hit.mp3", "back\\slash.mp3", "two\nlines.mp3", "http://x.mp3", " spaced .mp3", "50% off.mp3", "plain.mp3"];
        let tracks: Vec<Track> = names.iter().map(|n| track(&dir.join(n).to_string_lossy(), n, "", 0)).collect();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("odd.m3u8");
        music_save_playlist(list.to_string_lossy().into_owned(), tracks).unwrap();
        assert!(std::fs::read_to_string(&list).unwrap().contains("\nplain.mp3\n"), "plain names stay plain");
        assert_eq!(read_playlist(&list).unwrap(), names.iter().map(|n| dir.join(n)).collect::<Vec<_>>());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
