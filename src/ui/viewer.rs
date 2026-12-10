// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The lister (F3) and quick view (Ctrl+Q): text with syntax colours and line numbers, hex for
//! binary files, and pictures. Contents come from viewer.rs in the backend.

use super::list::galley;
use super::theme::Theme;
use super::{App, fmt};
use eframe::egui::{self, Color32, FontId, Key, RichText, text::LayoutJob};

/// A run of text and its colour class ("" plain, "c" comment, "k" keyword …).
type Run = (String, String);

pub enum Content {
    Loading,
    Text { lines: Vec<Vec<Run>>, syntax: String, truncated: bool, size: u64 },
    Hex { lines: Vec<String>, truncated: bool, size: u64 },
    Image { texture: egui::TextureHandle, size: [usize; 2], bytes: u64 },
    Folder { path: String, size: Option<(u64, u64, u64)> },
    Note(String),
}

pub struct Viewer {
    pub path: String,
    pub hex: bool,
    pub content: Content,
    seq: u64,
}

#[derive(Default)]
pub struct Quick {
    pub stale: bool,
    path: String,
    content: Option<Content>,
    seq: u64,
}

/// Decoded on a worker thread, turned into `Content` on the UI thread.
enum Loaded {
    Text(crate::viewer::Preview),
    Image(egui::ColorImage, u64),
    Err(String),
}

fn load(path: String, hex: bool, highlight: bool) -> Loaded {
    match crate::viewer::read_preview(path, hex, Some(highlight)) {
        Err(e) => Loaded::Err(e),
        Ok(p) if p.kind == "image" => {
            let Some((_, b64)) = p.data_url.split_once(',') else {
                return Loaded::Err("bad picture".into());
            };
            use base64::Engine;
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
                return Loaded::Err("bad picture".into());
            };
            match image::load_from_memory(&bytes) {
                Ok(img) => {
                    let img = img.to_rgba8();
                    let size = [img.width() as usize, img.height() as usize];
                    Loaded::Image(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), p.size)
                }
                Err(e) => Loaded::Err(format!("This picture can't be shown: {e}")),
            }
        }
        Ok(p) => Loaded::Text(p),
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// The backend's coloured HTML (spans with hl-* classes, never across lines) as runs per line.
fn parse_html(html: &str) -> Vec<Vec<Run>> {
    let mut lines = vec![Vec::new()];
    let mut class = String::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("<span class=\"") {
            let end = r.find("\">").unwrap_or(r.len());
            class = r[..end].split_whitespace().map(|c| c.trim_start_matches("hl-")).collect::<Vec<_>>().join(" ");
            rest = &r[(end + 2).min(r.len())..];
            continue;
        }
        if let Some(r) = rest.strip_prefix("</span>") {
            class.clear();
            rest = r;
            continue;
        }
        let stop = rest.find(['<', '\n']).unwrap_or(rest.len());
        let stop = if stop == 0 && rest.starts_with('<') { rest[1..].find(['<', '\n']).map_or(rest.len(), |i| i + 1) } else { stop };
        if stop > 0 {
            lines.last_mut().unwrap().push((unescape(&rest[..stop]), class.clone()));
            rest = &rest[stop..];
        }
        if let Some(r) = rest.strip_prefix('\n') {
            lines.push(Vec::new());
            rest = r;
        }
    }
    if lines.last().is_some_and(Vec::is_empty) && lines.len() > 1 {
        lines.pop();
    }
    lines
}

fn into_content(ctx: &egui::Context, name: &str, l: Loaded) -> Content {
    match l {
        Loaded::Err(e) => Content::Note(e),
        Loaded::Image(img, bytes) => {
            let size = img.resolution();
            Content::Image { texture: ctx.load_texture(name, img, egui::TextureOptions::LINEAR), size, bytes }
        }
        Loaded::Text(p) if p.kind == "hex" => {
            Content::Hex { lines: p.text.lines().map(str::to_string).collect(), truncated: p.truncated, size: p.size }
        }
        Loaded::Text(p) => {
            let lines = if !p.html.is_empty() {
                parse_html(&p.html)
            } else {
                let text = p.text.replace("\r\n", "\n");
                let mut v: Vec<Vec<Run>> = text.split('\n').map(|l| vec![(l.to_string(), String::new())]).collect();
                if text.ends_with('\n') {
                    v.pop();
                }
                v
            };
            Content::Text { lines, syntax: p.syntax, truncated: p.truncated, size: p.size }
        }
    }
}

fn class_color(theme: &Theme, class: &str) -> Color32 {
    let p = theme.palette;
    let first = class.split_whitespace().find(|c| c.len() == 1).unwrap_or("");
    match first {
        "c" => theme.muted,
        "k" => p[5],
        "s" => p[2],
        "n" => p[1],
        "e" | "a" => p[6],
        "f" => p[4],
        "t" => p[3],
        "r" => p[0],
        _ => theme.text,
    }
}

/// Opens the lister on the file under the cursor (folders: their size).
pub fn open_viewer(app: &mut App) {
    let Some(r) = app.tab().cursor_row().cloned().filter(|r| !r.up) else {
        return;
    };
    if r.is_dir {
        return;
    }
    let path = app.tab().full(&r.name);
    app.viewer = Some(Viewer { path, hex: false, content: Content::Loading, seq: 0 });
    reload_viewer(app);
}

/// Opens the lister on any file (e.g. a Find files hit).
pub fn open_path(app: &mut App, path: String) {
    app.viewer = Some(Viewer { path, hex: false, content: Content::Loading, seq: 0 });
    reload_viewer(app);
}

fn reload_viewer(app: &mut App) {
    let Some(v) = app.viewer.as_mut() else { return };
    v.seq += 1;
    v.content = Content::Loading;
    let (path, hex, seq) = (v.path.clone(), v.hex, v.seq);
    let hl = app.settings.syntax_colors;
    app.spawn(
        move || load(path, hex, hl),
        move |app, l| {
            let ctx = app.ctx.clone();
            if let Some(v) = app.viewer.as_mut().filter(|v| v.seq == seq) {
                v.content = into_content(&ctx, &v.path, l);
            }
        },
    );
}

pub fn draw_viewer(app: &mut App, ui: &mut egui::Ui) {
    let theme = app.theme.clone();
    let (close, hex, numbers) = ui.input_mut(|i| {
        let close = i.consume_key(egui::Modifiers::NONE, Key::Escape)
            || i.consume_key(egui::Modifiers::NONE, Key::F3)
            || i.consume_key(egui::Modifiers::NONE, Key::F10)
            || i.consume_key(egui::Modifiers::NONE, Key::Q);
        (close, i.consume_key(egui::Modifiers::NONE, Key::H), i.consume_key(egui::Modifiers::NONE, Key::L))
    });
    if close {
        app.viewer = None;
        return;
    }
    if hex {
        if let Some(v) = app.viewer.as_mut() {
            v.hex = !v.hex;
        }
        reload_viewer(app);
    }
    if numbers {
        app.settings.line_numbers = !app.settings.line_numbers;
        app.save_soon();
    }
    let Some(v) = app.viewer.as_ref() else { return };
    let rect = ui.max_rect();
    ui.painter().rect(rect, 8.0, theme.pane, egui::Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(8.0)));
    ui.horizontal(|ui| {
        ui.label(RichText::new(fmt::tilde(&v.path)).monospace().strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new("Esc closes · H hex · L line numbers").size(11.5).color(theme.muted));
            ui.label(RichText::new(describe(&v.content)).size(11.5).color(theme.muted));
        });
    });
    ui.separator();
    let numbers = app.settings.line_numbers;
    show_content(&mut ui, &theme, &v.content, numbers, true, ("viewer", v.path.as_str()));
}

fn describe(c: &Content) -> String {
    match c {
        Content::Text { lines, syntax, truncated, size } => {
            let n = lines.len() as u64;
            let mut s = format!("{} line{} · {}", fmt::thousands(n), if n == 1 { "" } else { "s" }, fmt::size(*size));
            if !syntax.is_empty() {
                s = format!("{syntax} · {s}");
            }
            if *truncated {
                s.push_str(" · showing the start");
            }
            s
        }
        Content::Hex { size, truncated, .. } => format!("hex · {}{}", fmt::size(*size), if *truncated { " · showing the start" } else { "" }),
        Content::Image { size, bytes, .. } => {
            format!("{} × {} · {}", size[0], size[1], fmt::size(*bytes))
        }
        _ => String::new(),
    }
}

fn show_content(ui: &mut egui::Ui, theme: &Theme, c: &Content, numbers: bool, keys: bool, id: (&str, &str)) {
    match c {
        Content::Loading => {
            ui.label(RichText::new("Reading…").color(theme.muted));
        }
        Content::Note(t) => {
            ui.label(RichText::new(t).color(theme.muted));
        }
        Content::Folder { path, size } => {
            ui.label(RichText::new(fmt::tilde(path)).strong());
            match size {
                Some((b, f, d)) => ui.label(format!("{} in {} files and {} folders", fmt::size(*b), fmt::thousands(*f), fmt::thousands(*d))),
                None => ui.label(RichText::new("Counting…").color(theme.muted)),
            };
        }
        Content::Image { texture, size, .. } => {
            let avail = ui.available_size();
            let scale = (avail.x / size[0] as f32).min(avail.y / size[1] as f32).min(1.0);
            let s = egui::vec2(size[0] as f32 * scale, size[1] as f32 * scale);
            ui.centered_and_justified(|ui| ui.add(egui::Image::new(texture).fit_to_exact_size(s)));
        }
        Content::Hex { lines, .. } => text_rows(ui, theme, lines.len(), false, keys, id, |i| vec![(lines[i].clone(), String::new())]),
        Content::Text { lines, .. } => text_rows(ui, theme, lines.len(), numbers, keys, id, |i| lines[i].clone()),
    }
}

fn text_rows(ui: &mut egui::Ui, theme: &Theme, n: usize, numbers: bool, keys: bool, id: (&str, &str), line: impl Fn(usize) -> Vec<Run>) {
    let font = FontId::monospace(12.5);
    let row_h = ui.fonts_mut(|f| f.row_height(&font)) + 1.0;
    let digits = n.max(1).to_string().len();
    let mut area = egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]);
    if keys {
        let page = (ui.available_height() / row_h).floor().max(1.0) - 1.0;
        let step = ui.input(|i| {
            if i.key_pressed(Key::ArrowDown) {
                row_h
            } else if i.key_pressed(Key::ArrowUp) {
                -row_h
            } else if i.key_pressed(Key::PageDown) || i.key_pressed(Key::Space) {
                page * row_h
            } else if i.key_pressed(Key::PageUp) {
                -page * row_h
            } else if i.key_pressed(Key::Home) {
                f32::MIN
            } else if i.key_pressed(Key::End) {
                f32::MAX
            } else {
                0.0
            }
        });
        if step != 0.0 {
            let sid = ui.scope_id().with(id).with("offset");
            let cur: f32 = ui.data(|d| d.get_temp(sid)).unwrap_or(0.0);
            let max = (n as f32 * row_h - ui.available_height()).max(0.0);
            let to = (if step == f32::MIN {
                0.0
            } else if step == f32::MAX {
                max
            } else {
                cur + step
            })
            .clamp(0.0, max);
            area = area.vertical_scroll_offset(to);
        }
    }
    let out = area.show_rows(ui, row_h, n, |ui, range| {
        for i in range {
            let mut job = LayoutJob::default();
            if numbers {
                job.append(&format!("{:>digits$}  ", i + 1), 0.0, egui::TextFormat::simple(font.clone(), theme.fade(theme.muted, 0.35)));
            }
            for (text, class) in line(i) {
                let mut f = egui::TextFormat::simple(font.clone(), class_color(theme, &class));
                f.italics = class.split_whitespace().any(|c| c == "c" || c == "i");
                job.append(&text.replace('\t', "    "), 0.0, f);
            }
            job.wrap.max_width = f32::INFINITY;
            ui.add(egui::Label::new(job).extend());
        }
    });
    let sid = ui.scope_id().with(id).with("offset");
    ui.data_mut(|d| d.insert_temp(sid, out.state.clamped_offset().y));
}

/// Loads what quick view shows: the file under the active panel's cursor.
pub fn update_quick(app: &mut App) {
    app.quick.stale = false;
    let o = app.other();
    if !app.panes[o].quick_view {
        super::audio::close(app);
        super::audio_multi::close(app);
        app.quick.content = None;
        app.quick.path.clear();
        return;
    }
    let Some(r) = app.tab().cursor_row().cloned() else {
        return;
    };
    let path = if r.up { fmt::parent(&app.tab().path) } else { app.tab().full(&r.name) };
    // Several selected audio files: stacked, unless one was opened in full; that one then
    // follows the cursor through the selected files until "back" or the selection changes.
    let several = super::audio_multi::selected(app);
    if several.len() > 1 {
        let base = app.tab().path.clone();
        let key = super::audio_multi::key_of(&base, &several);
        let on_selected = several.iter().any(|(n, _)| *n == r.name);
        let focus = app.audio_focus.as_ref().filter(|(k, _)| *k == key).map(|(_, p)| p.clone());
        if let Some(fp) = focus {
            let shown = if on_selected { path.clone() } else { fp };
            app.audio_focus = Some((key, shown.clone()));
            if app.audio.as_ref().is_none_or(|v| v.path != shown) {
                let name = fmt::base_name(&shown).to_string();
                let size = several.iter().find(|(n, _)| *n == name).map_or(0, |(_, s)| *s);
                app.quick.path = shown.clone();
                app.quick.content = Some(Content::Note(String::new()));
                let resume = app.audio_resume.take();
                super::audio::open(app, shown, name, size, several.len(), resume);
            }
            return;
        }
        app.audio_focus = None;
        app.quick.path = base.clone();
        app.quick.content = Some(Content::Note(String::new()));
        super::audio_multi::show(app, &base, several, on_selected.then_some(path));
        return;
    }
    app.audio_focus = None;
    super::audio_multi::close(app);
    if path == app.quick.path && app.quick.content.is_some() {
        return;
    }
    app.quick.path = path.clone();
    app.quick.seq += 1;
    let seq = app.quick.seq;
    if !r.is_dir && !r.up && super::audio::is_audio(&r.name) && !fmt::is_proton(&path) {
        app.quick.content = Some(Content::Note(String::new()));
        super::audio::open(app, path, r.name.clone(), r.size, 0, None);
        return;
    }
    super::audio::close(app);
    if r.is_dir {
        app.quick.content = Some(Content::Folder { path: path.clone(), size: None });
        let epoch = seq;
        app.spawn(
            move || crate::fsops::dir_size(path, Some(epoch)),
            move |app, s| {
                if app.quick.seq == seq {
                    let p = app.quick.path.clone();
                    app.quick.content = Some(Content::Folder { path: p, size: Some((s.bytes, s.files, s.dirs)) });
                }
            },
        );
        return;
    }
    app.quick.content = Some(Content::Loading);
    let hl = app.settings.syntax_colors;
    app.spawn(
        move || load(path, false, hl),
        move |app, l| {
            if app.quick.seq == seq {
                let ctx = app.ctx.clone();
                let p = app.quick.path.clone();
                app.quick.content = Some(into_content(&ctx, &p, l));
            }
        },
    );
}

pub fn draw_quick(app: &mut App, ui: &mut egui::Ui) {
    let theme = app.theme.clone();
    let path = app.quick.path.clone();
    if super::audio::showing(app) {
        return super::audio::draw(app, ui);
    }
    match &app.quick.content {
        Some(c) => {
            let d = describe(c);
            if !d.is_empty() {
                let g = galley(ui, &d, FontId::proportional(11.5), theme.muted, ui.available_width());
                ui.label(egui::WidgetText::Galley(g));
                ui.add_space(4.0);
            }
            show_content(ui, &theme, c, false, false, ("quick", path.as_str()));
        }
        None => {
            ui.label(RichText::new("Move the cursor in the other panel to see its files here.").color(theme.muted));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_coloured_html() {
        let lines = parse_html("<span class=\"hl-k\">fn</span> main() &lt;x&gt;\n<span class=\"hl-c hl-i\">// hi</span>\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0], ("fn".to_string(), "k".to_string()));
        assert_eq!(lines[0][1].0, " main() <x>");
        assert_eq!(lines[1][0], ("// hi".to_string(), "c i".to_string()));
    }
}
