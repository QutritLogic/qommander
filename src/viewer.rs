// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! File previews for the F3 lister and Ctrl+Q quick view.

use crate::fsops::{err, expand};
use base64::Engine;
use serde::Serialize;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use tauri::http;

const TEXT_LIMIT: u64 = 2 << 20;
const HEX_LIMIT: u64 = 256 << 10;
const IMAGE_LIMIT: u64 = 40 << 20;
pub const AUDIO_LIMIT: u64 = 512 << 20;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    kind: &'static str,
    text: String,
    data_url: String,
    size: u64,
    truncated: bool,
    /// The text with syntax colours, as HTML, when its language is known.
    html: String,
    /// The language's name, when `html` is set.
    syntax: String,
}

fn image_mime(p: &Path) -> Option<&'static str> {
    let ext = p.extension()?.to_string_lossy().to_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

fn hex_dump(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 4);
    for (i, line) in data.chunks(16).enumerate() {
        out.push_str(&format!("{:08x}  ", i * 16));
        for j in 0..16 {
            match line.get(j) {
                Some(b) => out.push_str(&format!("{b:02x} ")),
                None => out.push_str("   "),
            }
            if j == 7 {
                out.push(' ');
            }
        }
        out.push_str(" │");
        out.extend(line.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '·' }));
        out.push_str("│\n");
    }
    out
}

#[tauri::command(async)]
pub fn read_preview(path: String, hex: bool, highlight: Option<bool>) -> Result<Preview, String> {
    let remote = crate::sftp::open(&path).transpose().map_err(err)?;
    let path = if remote.is_some() { PathBuf::from(&path) } else { expand(&path) };
    // Inside an archive the bytes come from the archive; otherwise from the file.
    let inside = crate::archive::split(&path).filter(|_| remote.is_none() && !path.exists());
    let read = |limit: u64| -> Result<Vec<u8>, String> {
        if let Some((c, p)) = &remote {
            return c.read_head(p, limit).map_err(err);
        }
        match &inside {
            Some((arch, inner)) => crate::archive::read_entry(arch, inner, limit).map_err(err),
            None => {
                if !is_regular(&path) {
                    return Err(not_regular(&path));
                }
                let mut data = Vec::new();
                File::open(&path).map_err(err)?.take(limit).read_to_end(&mut data).map_err(err)?;
                Ok(data)
            }
        }
    };
    let size = match &inside {
        _ if remote.is_some() => {
            let (c, p) = remote.as_ref().unwrap();
            c.stat(p).map_err(|e| match c.read_link(p) {
                Ok(target) => format!("This link points to {target}, which doesn't exist."),
                Err(_) => err(e),
            })?.len
        }
        Some((arch, inner)) => crate::archive::entry_size(arch, inner).map_err(err)?,
        None => path.metadata().map_err(|e| match std::fs::read_link(&path) {
            Ok(target) => format!("This link points to {}, which doesn't exist.", target.display()),
            Err(_) => err(e),
        })?.len(),
    };
    let mut preview = Preview {
        kind: "text",
        text: String::new(),
        data_url: String::new(),
        size,
        truncated: false,
        html: String::new(),
        syntax: String::new(),
    };

    if let Some(mime) = image_mime(&path).filter(|_| !hex && size <= IMAGE_LIMIT) {
        let data = read(IMAGE_LIMIT)?;
        preview.kind = "image";
        preview.data_url = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data));
        return Ok(preview);
    }

    let mut data = read(TEXT_LIMIT)?;
    let binary = data[..data.len().min(8000)].contains(&0);
    if hex || binary {
        data.truncate(HEX_LIMIT as usize);
        preview.kind = "hex";
        preview.truncated = size > HEX_LIMIT;
        preview.text = hex_dump(&data);
    } else {
        preview.truncated = size > TEXT_LIMIT;
        preview.text = String::from_utf8_lossy(&data).into_owned();
        let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        if let Some(h) = highlight.unwrap_or(false).then(|| crate::highlight::to_html(&name, &preview.text)).flatten() {
            preview.html = h.html;
            preview.syntax = h.syntax;
            preview.text.clear();
        }
    }
    Ok(preview)
}

const AUDIO_EXT: &[&str] = &["wav", "mp3", "flac", "ogg", "oga", "opus", "aif", "aiff", "m4a", "aac"];

/// Decodes %XX escapes in a URL path segment.
/// Whether `p` is (or links to) a regular file. Named pipes, sockets and devices are never
/// opened for a preview: opening a pipe waits forever for something to write into it.
pub fn is_regular(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file())
}

/// The error for something that isn't a regular file.
pub fn not_regular(p: &Path) -> String {
    format!("{} isn't a regular file (a named pipe, socket or device): it can't be shown", p.display())
}

pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn read_audio(uri_path: &str) -> Result<Vec<u8>, String> {
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_vec(percent_decode(uri_path.trim_start_matches('/'))));
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !AUDIO_EXT.contains(&ext.as_str()) {
        return Err(format!("{} is not an audio file", path.display()));
    }
    if let Some(remote) = crate::sftp::open(&path.to_string_lossy()) {
        return audio_bytes_remote(remote.map_err(err)?, &path);
    }
    let inside = crate::archive::split(&path).filter(|_| !path.exists());
    let size = match &inside {
        Some((arch, inner)) => crate::archive::entry_size(arch, inner).map_err(err)?,
        None => path.metadata().map_err(err)?.len(),
    };
    if size > AUDIO_LIMIT {
        return Err(format!("{} is too large to play ({} MB; the limit is {} MB)", path.display(), size >> 20, AUDIO_LIMIT >> 20));
    }
    match inside {
        Some((arch, inner)) => crate::archive::read_entry(&arch, &inner, AUDIO_LIMIT).map_err(err),
        None if !is_regular(&path) => Err(not_regular(&path)),
        None => std::fs::read(&path).map_err(err),
    }
}

/// A server's audio file, read whole (it plays from memory either way).
pub fn audio_bytes_remote((c, p): (std::sync::Arc<crate::sftp::Conn>, String), shown: &Path) -> Result<Vec<u8>, String> {
    let size = c.stat(&p).map_err(err)?.len;
    if size > AUDIO_LIMIT {
        return Err(format!("{} is too large to play ({} MB; the limit is {} MB)", shown.display(), size >> 20, AUDIO_LIMIT >> 20));
    }
    c.read_head(&p, AUDIO_LIMIT).map_err(err)
}

/// The `audio://localhost/<percent-encoded path>` scheme: raw bytes of an audio file for the
/// quick view player. Command results reach the page as JSON on Linux, which turns bytes into
/// a huge number array; a URI scheme is fetched as binary. Only audio files are served.
pub fn serve_audio(request: http::Request<Vec<u8>>, responder: tauri::UriSchemeResponder) {
    let uri_path = request.uri().path().to_string();
    std::thread::spawn(move || {
        let response = match read_audio(&uri_path) {
            Ok(data) => http::Response::builder().header("Content-Type", "application/octet-stream").body(data),
            Err(e) => http::Response::builder().status(http::StatusCode::NOT_FOUND).body(e.into_bytes()),
        };
        let mut response = response.expect("valid response");
        response.headers_mut().insert("Access-Control-Allow-Origin", http::HeaderValue::from_static("*"));
        responder.respond(response);
    });
}
