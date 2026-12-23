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
    /// `hint`: a document shown as text, as its app isn't installed.
    Text { lines: Vec<Vec<Run>>, syntax: String, truncated: bool, size: u64, hint: Option<String> },
    Hex { lines: Vec<String>, truncated: bool, size: u64 },
    Image { texture: egui::TextureHandle, size: [usize; 2], bytes: u64 },
    /// A folder in quick view: its name, size once counted, and "Modified …\nmode".
    Folder { path: String, size: Option<(u64, u64, u64)>, info: String },
    Note(String),
    Doc(Box<super::docs::Doc>),
}

pub struct Viewer {
    pub path: String,
    pub hex: bool,
    /// Long lines wrap (W).
    pub wrap: bool,
    pub content: Content,
    seq: u64,
}

#[derive(Default)]
pub struct Quick {
    pub stale: bool,
    path: String,
    content: Option<Content>,
    seq: u64,
    /// The panel's inner width when last drawn: documents are drawn to fit it.
    width: f32,
}

/// Decoded on a worker thread, turned into `Content` on the UI thread.
enum Loaded {
    Text(crate::viewer::Preview, Option<String>),
    Doc(String, crate::docview::Kind, u32, Result<super::docs::Fetched, String>),
    Image(egui::ColorImage, u64),
    Err(String),
}

/// `doc_px`: how wide a document's pages are drawn, in pixels.
fn load(path: String, hex: bool, highlight: bool, doc_px: u32) -> Loaded {
    let kind = if hex { None } else { super::docs::kind_of(fmt::base_name(&path)) };
    if let Some(kind) = kind.filter(|k| super::docs::available(*k)) {
        let page = super::docs::last_page(&path);
        let res = super::docs::fetch(&path, kind, page, doc_px);
        return Loaded::Doc(path, kind, doc_px, res);
    }
    let hint = kind.map(super::docs::hint);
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
        Ok(p) => Loaded::Text(p, hint),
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
        Loaded::Doc(path, kind, px, res) => {
            let mut d = super::docs::Doc::new(path, kind, px);
            d.set(ctx, res);
            Content::Doc(Box::new(d))
        }
        Loaded::Text(p, _) if p.kind == "hex" => {
            Content::Hex { lines: p.text.lines().map(str::to_string).collect(), truncated: p.truncated, size: p.size }
        }
        Loaded::Text(p, hint) => {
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
            Content::Text { lines, syntax: p.syntax, truncated: p.truncated, size: p.size, hint }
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
    app.viewer = Some(Viewer { path, hex: false, wrap: false, content: Content::Loading, seq: 0 });
    reload_viewer(app);
}

/// Opens the lister on any file (e.g. a Find files hit).
pub fn open_path(app: &mut App, path: String) {
    app.viewer = Some(Viewer { path, hex: false, wrap: false, content: Content::Loading, seq: 0 });
    reload_viewer(app);
}

fn reload_viewer(app: &mut App) {
    let Some(v) = app.viewer.as_mut() else { return };
    v.seq += 1;
    v.content = Content::Loading;
    let (path, hex, seq) = (v.path.clone(), v.hex, v.seq);
    let hl = app.settings.syntax_colors;
    // The lister's box, less 0.39.0's 10 px around a document.
    let px = ((super::prefs::size(&app.ctx).x - 38.0 - 2.0 - 20.0 - 20.0) * app.ctx.pixels_per_point()) as u32;
    app.spawn(
        move || load(path, hex, hl, px),
        move |app, l| {
            let ctx = app.ctx.clone();
            if let Some(v) = app.viewer.as_mut().filter(|v| v.seq == seq) {
                v.content = into_content(&ctx, &v.path, l);
            }
        },
    );
}

/// The lister, as 0.39.0 shows it: a wide dialog titled with the file's name, the contents in a
/// framed box, a line of keys and the buttons. T text, H hex, W wrap, L line numbers, N/P the
/// next or previous file, Esc, F3 or Q close.
pub fn draw_viewer(app: &mut App, ctx: &egui::Context) {
    if app.viewer.is_none() {
        return;
    }
    #[derive(PartialEq)]
    enum Do {
        Nothing,
        Close,
        Hex(bool),
        Wrap,
        Numbers,
        Step(isize),
        External,
    }
    let mut act = ctx.input_mut(|i| {
        let mut k = |key: Key| i.consume_key(egui::Modifiers::NONE, key);
        if k(Key::Escape) || k(Key::F3) || k(Key::Q) {
            Do::Close
        } else if k(Key::H) {
            Do::Hex(true)
        } else if k(Key::T) {
            Do::Hex(false)
        } else if k(Key::W) {
            Do::Wrap
        } else if k(Key::L) {
            Do::Numbers
        } else if k(Key::N) {
            Do::Step(1)
        } else if k(Key::P) {
            Do::Step(-1)
        } else {
            Do::Nothing
        }
    });
    let theme = app.theme.clone();
    let numbers = app.settings.line_numbers;
    let size = super::prefs::size(ctx);
    let frame = egui::Frame::new()
        .fill(theme.elev)
        .stroke(egui::Stroke::new(1.0, theme.border))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(18, 16))
        .shadow(egui::epaint::Shadow { offset: [0, 20], blur: 50, spread: 0, color: Color32::from_black_alpha(128) });
    let v = app.viewer.as_ref().unwrap();
    let title = fmt::base_name(&v.path).to_string();
    let mut page_act = None;
    // ←/→ turn a document's pages.
    if matches!(v.content, Content::Doc(_)) {
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                page_act = Some(super::docs::Act::Step(-1));
            } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                page_act = Some(super::docs::Act::Step(1));
            }
        });
    }
    egui::Modal::new(egui::Id::unique("viewer")).frame(frame).backdrop_color(Color32::from_black_alpha(115)).show(ctx, |ui| {
        ui.set_width(size.x - 38.0);
        ui.set_height(size.y - 34.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 21.0), egui::Sense::hover());
        let g = galley(ui, &title, super::fonts::semibold_at(15.0), theme.text, r.width());
        ui.painter().galley(egui::pos2(r.min.x, r.center().y - g.size().y / 2.0), g, theme.text);
        ui.add_space(2.0);
        let hint = "T text · H hex · W wrap · L line numbers · N/P next/previous file · ←/→ page, slide or sheet · Esc close";
        let body_h = ui.available_height() - 17.0 - 8.0 - 10.0 - 28.0;
        let (outer, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), body_h), egui::Sense::hover());
        ui.painter().rect(outer, 6.0, theme.bg, egui::Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
        let inner = outer.shrink(1.0);
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
        body.set_clip_rect(inner);
        if matches!(v.content, Content::Doc(_)) {
            // 0.39.0's .viewer-body .doc: 10 px in.
            body = body.new_child(egui::UiBuilder::new().max_rect(inner.shrink(10.0)).layout(egui::Layout::top_down(egui::Align::Min)));
        }
        if let Some(a) = show_content(&mut body, &theme, &v.content, numbers, v.wrap, true, ("viewer", v.path.as_str())) {
            page_act = Some(a);
        }
        ui.add(egui::Label::new(RichText::new(hint).size(12.0).color(theme.muted)).truncate());
        ui.add_space(2.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            use egui::class::HasClasses;
            ui.spacing_mut().item_spacing.x = 8.0;
            if ui.add(egui::Button::new("Close").with_class(super::style::PRIMARY)).clicked() {
                act = Do::Close;
            }
            if ui.button("Open externally").clicked() {
                act = Do::External;
            }
            if ui.button("Wrap").clicked() {
                act = Do::Wrap;
            }
            if ui.button("Text / Hex").clicked() {
                act = Do::Hex(!v.hex);
            }
        });
    });
    if let Some(a) = page_act {
        doc_act(app, Place::Viewer, a);
    }
    match act {
        Do::Nothing => {}
        Do::Close => app.viewer = None,
        Do::Hex(h) => {
            if let Some(v) = app.viewer.as_mut().filter(|v| v.hex != h) {
                v.hex = h;
                reload_viewer(app);
            }
        }
        Do::Wrap => {
            if let Some(v) = app.viewer.as_mut() {
                v.wrap = !v.wrap;
            }
        }
        Do::Numbers => {
            app.settings.line_numbers = !app.settings.line_numbers;
            app.save_soon();
        }
        Do::Step(d) => {
            let t = app.tab();
            let mut i = t.cursor as isize + d;
            while i >= 0 && (i as usize) < t.len() {
                let r = t.row(i as usize);
                if !r.is_dir && !r.up {
                    let path = t.full(&r.name);
                    app.tab_mut().set_cursor(i);
                    app.quick.stale = true;
                    if let Some(v) = app.viewer.as_mut() {
                        v.path = path;
                    }
                    reload_viewer(app);
                    break;
                }
                i += d;
            }
        }
        Do::External => {
            let p = app.viewer.as_ref().map(|v| v.path.clone()).unwrap_or_default();
            if let Err(e) = crate::system::open_path(p) {
                app.error(e);
            }
        }
    }
}

/// A line over the text, as 0.39.0's pre.hint.
fn above(ui: &mut egui::Ui, theme: &Theme, text: &str) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(RichText::new(text).font(FontId::monospace(12.5)).color(theme.muted));
    });
}

/// Said when a file is too long to be read to its end.
fn first_part(size: u64) -> String {
    format!("… truncated — showing the first part of {}", fmt::size(size))
}

/// Draws `c`; a document's bar may ask for another page or its app.
fn show_content(ui: &mut egui::Ui, theme: &Theme, c: &Content, numbers: bool, wrap: bool, keys: bool, id: (&str, &str)) -> Option<super::docs::Act> {
    match c {
        Content::Doc(d) => return super::docs::draw(ui, theme, d, id.0),
        Content::Loading => {
            ui.label(RichText::new("Reading…").color(theme.muted));
        }
        Content::Note(t) => {
            ui.label(RichText::new(t).color(theme.muted));
        }
        Content::Folder { path, size, info } => {
            // As 0.39.0's pre: the name, then the size, the counts, the date and the mode.
            let name = fmt::base_name(path);
            let text = match size {
                Some((b, f, d)) => format!("{name}/\n\n{} ({} bytes)\n{f} files, {d} folders\n{info}", fmt::size(*b), fmt::thousands(*b)),
                None => format!("{name}/\n\nCalculating…"),
            };
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            text_rows(ui, theme, lines.len(), false, false, false, ("folder", path.as_str()), |i| vec![(lines[i].clone(), String::new())]);
        }
        Content::Image { texture, size, .. } => {
            // Fitted and centred, 10 px in, over a checkerboard for transparent parts.
            let room = ui.max_rect().shrink(10.0);
            let scale = (room.width() / size[0] as f32).min(room.height() / size[1] as f32).min(1.0);
            let s = egui::vec2(size[0] as f32 * scale, size[1] as f32 * scale);
            let r = egui::Rect::from_center_size(room.center(), s);
            checkerboard(ui.painter(), r);
            ui.painter().image(texture.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            ui.allocate_rect(ui.max_rect(), egui::Sense::hover());
        }
        Content::Hex { lines, truncated, size } => {
            if *truncated {
                above(ui, theme, &first_part(*size));
            }
            text_rows(ui, theme, lines.len(), false, wrap, keys, id, |i| vec![(lines[i].clone(), String::new())]);
        }
        Content::Text { lines, hint, truncated, size, .. } => {
            if let Some(h) = hint {
                above(ui, theme, h);
            }
            if *truncated {
                above(ui, theme, &first_part(*size));
            }
            text_rows(ui, theme, lines.len(), numbers, wrap, keys, id, |i| lines[i].clone());
        }
    }
    None
}

/// Where a document is shown: the lister or quick view.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Viewer,
    Quick,
}

fn doc_mut(app: &mut App, at: Place) -> Option<&mut super::docs::Doc> {
    let c = match at {
        Place::Viewer => app.viewer.as_mut().map(|v| &mut v.content),
        Place::Quick => app.quick.content.as_mut(),
    };
    match c {
        Some(Content::Doc(d)) => Some(d),
        _ => None,
    }
}

/// Turns a document's page, or opens it in its app.
fn doc_act(app: &mut App, at: Place, act: super::docs::Act) {
    use super::docs::Act;
    let Some(d) = doc_mut(app, at) else { return };
    match act {
        Act::Open => {
            let (path, kind, page) = (d.path.clone(), d.kind, d.page);
            app.spawn(move || crate::docview::open_in_app(path, kind, page), |app, r| {
                if let Err(e) = r {
                    app.error(e);
                }
            });
        }
        Act::Step(_) | Act::Refit(_) => {
            let next = match act {
                Act::Refit(px) => d.refit(px),
                Act::Step(delta) => d.turn(delta),
                Act::Open => None,
            };
            let Some((path, kind, page, px, seq)) = next else { return };
            let p2 = path.clone();
            app.spawn(move || super::docs::fetch(&p2, kind, page, px), move |app, res| {
                let ctx = app.ctx.clone();
                if let Some(d) = doc_mut(app, at).filter(|d| d.path == path && d.seq() == seq) {
                    d.set(&ctx, res);
                }
            });
        }
    }
}

/// A 16 px checkerboard (#8884 squares), behind pictures with transparent parts.
fn checkerboard(p: &egui::Painter, r: egui::Rect) {
    let c = Color32::from_rgba_unmultiplied(0x88, 0x88, 0x88, 0x44);
    let p = p.with_clip_rect(r);
    let (x0, y0) = (r.center().x - 8.0 * ((r.width() / 16.0).ceil() + 1.0), r.center().y - 8.0 * ((r.height() / 16.0).ceil() + 1.0));
    let mut y = y0;
    let mut row = 0;
    while y < r.max.y {
        let mut x = x0 + if row % 2 == 0 { 0.0 } else { 8.0 };
        while x < r.max.x {
            p.rect_filled(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(8.0, 8.0)), 0.0, c);
            x += 16.0;
        }
        y += 8.0;
        row += 1;
    }
}

/// Text as 0.39.0's pre: 12.5 px mono at line height 1.45, padded 10 × 12 px; line numbers in a
/// gutter on the left, right-aligned and faded.
#[allow(clippy::too_many_arguments)]
fn text_rows(ui: &mut egui::Ui, theme: &Theme, n: usize, numbers: bool, wrap: bool, keys: bool, id: (&str, &str), line: impl Fn(usize) -> Vec<Run>) {
    let font = FontId::monospace(12.5);
    let row_h = (12.5f32 * 1.45).round();
    let digits = n.max(1).to_string().len();
    let ch = ui.painter().layout_no_wrap("0".into(), font.clone(), Color32::WHITE).size().x;
    let ln_w = ch * digits as f32;
    let left = if numbers { ln_w + 26.0 } else { 12.0 };
    let mut area = egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]);
    if wrap {
        area = egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]);
    }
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
            let max = (n as f32 * row_h + 20.0 - ui.available_height()).max(0.0);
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
    let wrap_w = ui.available_width() - left - 12.0;
    let draw_line = |ui: &mut egui::Ui, i: usize| {
        let mut job = LayoutJob::default();
        for (text, class) in line(i) {
            let mut f = egui::TextFormat::simple(font.clone(), class_color(theme, &class));
            f.italics = class.split_whitespace().any(|c| c == "c" || c == "i");
            f.line_height = Some(row_h);
            job.append(&text.replace('\t', "    "), 0.0, f);
        }
        if job.text.is_empty() {
            job.append(" ", 0.0, egui::TextFormat { font_id: font.clone(), line_height: Some(row_h), ..Default::default() });
        }
        job.wrap.max_width = if wrap { wrap_w } else { f32::INFINITY };
        let g = ui.painter().layout_job(job);
        let w = if wrap { wrap_w } else { g.size().x };
        let (r, _) = ui.allocate_exact_size(egui::vec2(left + w + 12.0, g.size().y.max(row_h)), egui::Sense::hover());
        if numbers {
            let num = ui.painter().layout_no_wrap((i + 1).to_string(), font.clone(), theme.muted);
            let nx = r.min.x + 8.0 + ln_w - num.size().x;
            ui.painter().galley(egui::pos2(nx, r.min.y + (row_h - num.size().y) / 2.0), num, theme.muted.gamma_multiply(0.7));
        }
        ui.painter().galley(egui::pos2(r.min.x + left, r.min.y + (row_h - g.rows.first().map_or(row_h, |rw| rw.height())) / 2.0), g, theme.text);
    };
    let out = if wrap {
        area.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(10.0);
            for i in 0..n {
                draw_line(ui, i);
            }
            ui.add_space(10.0);
        })
    } else {
        // Only the lines in view are laid out; the content is exactly the lines plus the
        // 10 px padding above and below (egui's show_rows would count item spacing in).
        area.show_viewport(ui, |ui, view| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_min_height(n as f32 * row_h + 20.0);
            let first = (((view.min.y - 10.0) / row_h).floor().max(0.0) as usize).min(n);
            let last = ((((view.max.y - 10.0) / row_h).ceil().max(0.0)) as usize + 1).min(n);
            ui.add_space(10.0 + first as f32 * row_h);
            for i in first..last {
                draw_line(ui, i);
            }
        })
    };
    let sid = ui.scope_id().with(id).with("offset");
    ui.data_mut(|d| d.insert_temp(sid, out.state.clamped_offset().y));
}

/// Quick view's status line: "Quick view: path", with the syntax when it is coloured code.
pub fn quick_status(app: &App) -> String {
    if app.quick.path.is_empty() {
        return String::new();
    }
    match &app.quick.content {
        Some(Content::Text { syntax, .. }) if !syntax.is_empty() => format!("Quick view: {} · {syntax}", app.quick.path),
        _ => format!("Quick view: {}", app.quick.path),
    }
}

/// Stops quick view adding up a folder it no longer shows (and drops what was still being
/// read); returns the number of the next request.
fn stop_counting(app: &mut App) -> u64 {
    app.quick.seq += 1;
    crate::fsops::dir_size_stop(app.quick.seq);
    app.quick.seq
}

/// Loads what quick view shows: the file under the active panel's cursor.
pub fn update_quick(app: &mut App) {
    app.quick.stale = false;
    let o = app.other();
    if !app.panes[o].quick_view {
        stop_counting(app);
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
        stop_counting(app);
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
    let seq = stop_counting(app);
    if !r.is_dir && !r.up && super::audio::is_audio(&r.name) && !fmt::is_proton(&path) {
        app.quick.content = Some(Content::Note(String::new()));
        super::audio::open(app, path, r.name.clone(), r.size, 0, None);
        return;
    }
    super::audio::close(app);
    if r.is_dir {
        let info = format!("Modified {}\n{}", fmt::date(r.mtime), fmt::mode(r.is_dir, r.is_link, r.mode));
        app.quick.content = Some(Content::Folder { path: path.clone(), size: None, info: info.clone() });
        let epoch = seq;
        app.spawn(
            move || crate::fsops::dir_size(path, Some(epoch)),
            move |app, s| {
                if app.quick.seq == seq {
                    let p = app.quick.path.clone();
                    app.quick.content = Some(Content::Folder { path: p, size: Some((s.bytes, s.files, s.dirs)), info: info.clone() });
                }
            },
        );
        return;
    }
    app.quick.content = Some(Content::Loading);
    let hl = app.settings.syntax_colors;
    // Before quick view was first drawn: its panel's share of the window, less the padding.
    let w = if app.quick.width > 0.0 {
        app.quick.width
    } else {
        let share = if app.other() == 0 { app.settings.split } else { 1.0 - app.settings.split };
        app.ctx.content_rect().width() * share - 2.0 - 20.0
    } - 20.0;
    let px = (w * app.ctx.pixels_per_point()) as u32;
    app.spawn(
        move || load(path, false, hl, px),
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
    app.quick.width = ui.available_width();
    match &app.quick.content {
        Some(c) => {
            let numbers = app.settings.line_numbers;
            if let Some(a) = show_content(ui, &theme, c, numbers, false, false, ("quick", path.as_str())) {
                doc_act(app, Place::Quick, a);
            }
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
    #[ignore = "builds a real App: see ui/apptests.rs"]
    fn app_quick_view_stops_counting_a_folder_it_left() {
        use crate::ui::LoadOpts;
        use crate::ui::apptests::{Dir, app, pump, text};
        let dir = Dir::new("qv-count");
        dir.file("big/a", "x");
        dir.file("other", "x");
        let mut a = app(&egui::Context::default());
        a.active = 0;
        a.load_dir(0, text(&dir.0), LoadOpts { focus: Some("big".into()), ..Default::default() });
        pump(&mut a);
        a.panes[1].quick_view = true;
        update_quick(&mut a);
        let counting = a.quick.seq;
        pump(&mut a);
        a.load_dir(0, text(&dir.0), LoadOpts { focus: Some("other".into()), ..Default::default() });
        pump(&mut a);
        update_quick(&mut a);
        // A count still going on under that number sees it has been left.
        assert_eq!(crate::fsops::dir_size(text(&dir.0.join("big")), Some(counting)).files, 0);
    }

    #[test]
    fn says_when_only_the_first_part_is_shown() {
        let shown = |truncated| {
            let c = Content::Hex { lines: vec!["00".into()], truncated, size: 5 << 20 };
            let theme = Theme::built_in("system", true).unwrap();
            let mut out = egui::Context::default().run_ui(Default::default(), |ui| {
                show_content(ui, &theme, &c, false, false, false, ("t", "x"));
            });
            out.textures_delta.clear();
            out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("first part of 5.0 MB")))
        };
        assert!(shown(true));
        assert!(!shown(false));
    }

    #[test]
    fn parses_coloured_html() {
        let lines = parse_html("<span class=\"hl-k\">fn</span> main() &lt;x&gt;\n<span class=\"hl-c hl-i\">// hi</span>\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0], ("fn".to_string(), "k".to_string()));
        assert_eq!(lines[0][1].0, " main() <x>");
        assert_eq!(lines[1][0], ("// hi".to_string(), "c i".to_string()));
    }
}
