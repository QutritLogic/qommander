// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Documents in quick view and the F3 lister, as 0.39.0 shows them: PDF and Word pages and
//! slides as pictures, a workbook's sheets as a table, drawn by the ArtCraft apps when they are
//! installed (see `crate::docview`). A bar above turns pages (‹ ›, and ←/→ in the lister) and
//! opens the file in its app. Without the app, the file shows as text with a line saying so.

use super::theme::Theme;
use crate::docview::{Kind, Sheet};
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};
use std::cell::OnceCell;
use std::sync::{Mutex, OnceLock};

/// The kind of document a file name is, by its extension.
pub fn kind_of(name: &str) -> Option<Kind> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "pdf" => Kind::Pdf,
        "docx" | "docm" | "dotx" | "dotm" | "doc" | "odt" | "rtf" => Kind::Word,
        "pptx" | "potx" | "ppsx" | "deckcraft" => Kind::Deck,
        "xlsx" | "xlsm" | "xltx" | "xls" | "ods" => Kind::Sheet,
        _ => return None,
    })
}

/// Whether the app for `kind` is installed (looked up once).
pub fn available(kind: Kind) -> bool {
    static KINDS: OnceLock<Vec<Kind>> = OnceLock::new();
    KINDS.get_or_init(crate::docview::doc_available).contains(&kind)
}

fn unit(kind: Kind) -> &'static str {
    match kind {
        Kind::Deck => "Slide",
        Kind::Sheet => "Sheet",
        Kind::Pdf | Kind::Word => "Page",
    }
}

/// The line over a document shown as text because its app isn't installed.
pub fn hint(kind: Kind) -> String {
    let what = match kind {
        Kind::Pdf => "PDF pages",
        Kind::Word => "Pages",
        Kind::Deck => "Slides",
        Kind::Sheet => "Sheets",
    };
    let app = kind.app();
    format!("{what} show here when {app} is installed (getartcraft.com/apps/{}).", app.to_lowercase())
}

/// The last document shown and its page, so coming back to it (or a refresh) keeps the page.
static LAST: Mutex<(String, u32)> = Mutex::new((String::new(), 0));

pub fn last_page(path: &str) -> u32 {
    let last = LAST.lock().unwrap();
    if last.0 == path { last.1.max(1) } else { 1 }
}

fn remember(path: &str, page: u32) {
    *LAST.lock().unwrap() = (path.to_string(), page);
}

/// A page as the worker thread has it: decoded, not yet a texture.
pub struct Fetched {
    page: u32,
    pages: u32,
    image: Option<egui::ColorImage>,
    sheet: Option<Sheet>,
}

/// Draws page `page` about `px` pixels wide (on a worker thread).
pub fn fetch(path: &str, kind: Kind, page: u32, px: u32) -> Result<Fetched, String> {
    let p = crate::docview::doc_page(path.to_string(), kind, page, px)?;
    let image = match p.png {
        Some(png) => {
            let img = image::load_from_memory(&png).map_err(|e| format!("This page can't be shown: {e}"))?.to_rgba8();
            let size = [img.width() as usize, img.height() as usize];
            Some(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
        }
        None => None,
    };
    Ok(Fetched { page: p.page, pages: p.pages, image, sheet: p.sheet })
}

pub enum Body {
    Image {
        texture: egui::TextureHandle,
        size: [usize; 2],
    },
    /// A sheet's cells, and its columns' widths once measured.
    Sheet {
        sheet: Sheet,
        widths: OnceCell<Vec<f32>>,
    },
}

/// A document being shown.
pub struct Doc {
    pub path: String,
    pub kind: Kind,
    pub page: u32,
    pub pages: u32,
    /// The page shown (the previous one stays while the next loads), None before the first.
    body: Option<Body>,
    /// "Page 2 of 14", "Budget (1 of 3)", "Loading…" or what went wrong.
    label: String,
    /// The width pages are drawn at, in pixels.
    px: u32,
    seq: u64,
}

impl Doc {
    /// A document whose first page is loading.
    pub fn new(path: String, kind: Kind, px: u32) -> Doc {
        Doc { path, kind, page: 1, pages: 1, body: None, label: "Loading…".into(), px, seq: 0 }
    }

    /// Takes a page from the worker.
    pub fn set(&mut self, ctx: &egui::Context, res: Result<Fetched, String>) {
        match res {
            Err(e) => self.label = e,
            Ok(f) => {
                (self.page, self.pages) = (f.page, f.pages);
                remember(&self.path, f.page);
                if let Some(s) = f.sheet {
                    self.label = if f.pages > 1 { format!("{} ({} of {})", s.name, f.page, f.pages) } else { s.name.clone() };
                    self.body = Some(Body::Sheet { sheet: s, widths: OnceCell::new() });
                } else if let Some(img) = f.image {
                    self.label = format!("{} {} of {}", unit(self.kind), f.page, f.pages);
                    let size = img.resolution();
                    let texture = ctx.load_texture(format!("doc:{}:{}", self.path, f.page), img, egui::TextureOptions::LINEAR);
                    self.body = Some(Body::Image { texture, size });
                }
            }
        }
    }

    /// The page `delta` away, if there is one: (path, kind, page, px, seq) for the worker.
    pub fn turn(&mut self, delta: i32) -> Option<(String, Kind, u32, u32, u64)> {
        let to = self.page as i64 + delta as i64;
        if to < 1 || to > self.pages as i64 {
            return None;
        }
        self.seq += 1;
        Some((self.path.clone(), self.kind, to as u32, self.px, self.seq))
    }

    /// The page again at `px` wide (the box changed size).
    pub fn refit(&mut self, px: u32) -> Option<(String, Kind, u32, u32, u64)> {
        self.px = px;
        self.turn(0)
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// What the bar asks for.
pub enum Act {
    Step(i32),
    Open,
    /// The box is now this many pixels wide: draw the page again to fit.
    Refit(u32),
}

/// The document: its bar (‹ label › … Open in App), then the page, scrolling when larger.
pub fn draw(ui: &mut egui::Ui, theme: &Theme, doc: &Doc, id: &str) -> Option<Act> {
    let mut act = None;
    let what = unit(doc.kind).to_lowercase();
    // The bar: 12 px text, 6 px apart, 8 px under it.
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if ui.add_enabled(doc.page > 1, egui::Button::new("‹")).on_hover_text(format!("Previous {what}")).clicked() {
            act = Some(Act::Step(-1));
        }
        let g = ui.painter().layout_no_wrap(doc.label.clone(), FontId::proportional(12.0), theme.muted);
        let open = format!("Open in {}", doc.kind.app());
        let open_w = ui.painter().layout_no_wrap(open.clone(), FontId::proportional(13.0), theme.text).size().x + 20.0;
        let room = (ui.available_width() - open_w - 2.0 * 6.0 - 30.0).max(90.0);
        let (r, resp) = ui.allocate_exact_size(vec2(g.size().x.clamp(90.0, room), 20.0), Sense::hover());
        if g.size().x > r.width() {
            resp.on_hover_text(&doc.label);
        }
        ui.painter().with_clip_rect(r).galley(pos2(r.center().x - g.size().x.min(r.width()) / 2.0, r.center().y - g.size().y / 2.0), g, theme.muted);
        if ui.add_enabled(doc.page < doc.pages, egui::Button::new("›")).on_hover_text(format!("Next {what}")).clicked() {
            act = Some(Act::Step(1));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(open).clicked() {
                act = Some(Act::Open);
            }
        });
    });
    ui.add_space(8.0);
    // Pages are drawn as wide as the box less 20 px (0.39.0's); again when that changes.
    let want = ((ui.available_width() - 20.0) * ui.ctx().pixels_per_point()).max(200.0);
    if act.is_none() && matches!(doc.body, Some(Body::Image { .. })) && (doc.px as f32 - want).abs() > 8.0 * ui.ctx().pixels_per_point() {
        act = Some(Act::Refit(want as u32));
    }
    let id = (id, doc.path.as_str(), doc.page);
    match &doc.body {
        None => {}
        Some(Body::Image { texture, size }) => {
            let ppp = ui.ctx().pixels_per_point();
            // Drawn at the box's width in pixels, so shown 1:1; never wider than the box.
            let w = (size[0] as f32 / ppp).min(ui.available_width() - 4.0).max(1.0);
            let h = w * size[1] as f32 / size[0] as f32;
            egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(w, h + 6.0), Sense::hover());
                let page = Rect::from_min_size(r.min, vec2(w, h));
                let shadow = egui::epaint::Shadow { offset: [0, 1], blur: 6, spread: 0, color: Color32::from_black_alpha(89) };
                ui.painter().add(shadow.as_shape(page, 0.0));
                ui.painter().rect_filled(page, 0.0, Color32::WHITE);
                ui.painter().image(texture.id(), page, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            });
        }
        Some(Body::Sheet { sheet, widths }) => sheet_table(ui, theme, sheet, widths, id),
    }
    act
}

/// "B" → 2, "AA" → 27.
fn col_number(letters: &str) -> u32 {
    letters.bytes().fold(0, |n, b| n * 26 + (b.to_ascii_uppercase().saturating_sub(b'A') as u32 + 1))
}

/// 2 → "B", 27 → "AA".
fn col_letters(mut n: u32) -> String {
    let mut s = Vec::new();
    while n > 0 {
        n -= 1;
        s.push(b'A' + (n % 26) as u8);
        n /= 26;
    }
    s.reverse();
    String::from_utf8(s).expect("ASCII")
}

/// Whether a cell shows a number (an amount, a percentage, a date as figures), which a
/// spreadsheet puts on the right; an accounting zero ("$ -") too.
fn looks_numeric(v: &str) -> bool {
    const CUR: [char; 4] = ['$', '€', '£', '¥'];
    let t = v.trim();
    if t.strip_prefix(CUR).is_some_and(|rest| rest.trim() == "-") {
        return true;
    }
    let mut s = t;
    s = s.strip_prefix(['-', '+', '(']).unwrap_or(s);
    s = s.strip_prefix(CUR).unwrap_or(s).trim_start();
    s = s.strip_prefix(['-', '+', '(']).unwrap_or(s);
    s = s.strip_suffix([')', '%']).unwrap_or(s);
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' ')) && s.chars().any(|c| c.is_ascii_digit())
}

/// A sheet as 0.39.0's table: 12 px cells in a grid, column letters on top and row numbers on
/// the left (both staying in view while it scrolls), numbers to the right, long cells cut.
fn sheet_table(ui: &mut egui::Ui, theme: &Theme, s: &Sheet, widths: &OnceCell<Vec<f32>>, id: impl std::hash::Hash + std::fmt::Debug) {
    if s.rows.is_empty() {
        ui.label(RichText::new("This sheet is empty.").color(theme.muted));
        return;
    }
    let font = FontId::proportional(12.0);
    let row_h = 21.0;
    let pad = 6.0;
    let cols = s.rows.iter().map(Vec::len).max().unwrap_or(0);
    let first_col = col_number(&s.first_col);
    let letters: Vec<String> = (0..cols).map(|j| col_letters(first_col + j as u32)).collect();
    let measure = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), theme.text).size().x;
    // 32 characters at most, as the page's max-width: 32ch.
    let max_w = measure("0") * 32.0;
    let ws = widths.get_or_init(|| {
        (0..cols)
            .map(|j| {
                let widest = s.rows.iter().filter_map(|r| r.get(j)).map(|c| measure(c)).fold(measure(&letters[j]), f32::max);
                widest.min(max_w) + 2.0 * pad + 1.0
            })
            .collect()
    });
    let last_row = s.first_row as usize + s.rows.len() - 1;
    let head_w = measure(&last_row.to_string()) + 2.0 * pad + 1.0;
    let xs: Vec<f32> = std::iter::once(head_w)
        .chain(ws.iter().scan(head_w, |x, w| {
            *x += w;
            Some(*x)
        }))
        .collect();
    let table_w = *xs.last().unwrap_or(&head_w);
    let table_h = row_h * (s.rows.len() + 1) as f32;
    let more = [
        (s.more_rows > 0).then(|| format!("{} more rows", super::fmt::thousands(s.more_rows as u64))),
        (s.more_cols > 0).then(|| format!("{} more columns", s.more_cols)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" and ");
    let note_h = if more.is_empty() { 0.0 } else { 8.0 + 18.0 };
    let line = Stroke::new(1.0, theme.border);
    egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]).show_viewport(ui, |ui, view| {
        ui.set_min_size(vec2(table_w, table_h + note_h));
        let o = ui.max_rect().min;
        let p = ui.painter();
        let cell = |p: &egui::Painter, r: Rect, text: &str, right: bool, color: Color32| {
            p.rect_stroke(r, 0.0, line, egui::StrokeKind::Inside);
            if text.is_empty() {
                return;
            }
            let g = p.layout_no_wrap(text.to_string(), font.clone(), color);
            let inner = r.shrink2(vec2(pad, 0.0));
            let x = if right { inner.max.x - g.size().x.min(inner.width()) } else { inner.min.x };
            p.with_clip_rect(inner.intersect(p.clip_rect())).galley(pos2(x, r.center().y - g.size().y / 2.0), g, color);
        };
        // The cells in view.
        let first = ((view.min.y / row_h).floor() as usize).saturating_sub(1).min(s.rows.len());
        let last = (((view.max.y / row_h).ceil() as usize) + 1).min(s.rows.len());
        for (i, row) in s.rows.iter().enumerate().take(last).skip(first) {
            let y = o.y + row_h * (i + 1) as f32;
            for j in 0..cols {
                let (x0, x1) = (o.x + xs[j], o.x + xs[j + 1]);
                if x1 < o.x + view.min.x || x0 > o.x + view.max.x {
                    continue;
                }
                let v = row.get(j).map_or("", String::as_str);
                cell(p, Rect::from_min_max(pos2(x0, y), pos2(x1, y + row_h)), v, looks_numeric(v), theme.text);
            }
        }
        // Row numbers, kept at the left edge of the view.
        let left = o.x + view.min.x;
        for i in first..last {
            let y = o.y + row_h * (i + 1) as f32;
            let r = Rect::from_min_max(pos2(left, y), pos2(left + head_w, y + row_h));
            p.rect_filled(r, 0.0, theme.pane);
            cell(p, r, &(s.first_row as usize + i).to_string(), true, theme.muted);
        }
        // Column letters, kept at the top of the view, and the corner over the row numbers.
        let top = o.y + view.min.y;
        for j in 0..cols {
            let r = Rect::from_min_max(pos2(o.x + xs[j], top), pos2(o.x + xs[j + 1], top + row_h));
            p.rect_filled(r, 0.0, theme.pane);
            p.rect_stroke(r, 0.0, line, egui::StrokeKind::Inside);
            p.text(r.center(), Align2::CENTER_CENTER, &letters[j], font.clone(), theme.muted);
        }
        let corner = Rect::from_min_size(pos2(left, top), vec2(head_w, row_h));
        p.rect_filled(corner, 0.0, theme.pane);
        p.rect_stroke(corner, 0.0, line, egui::StrokeKind::Inside);
        if !more.is_empty() {
            let text = format!("{more} not shown: Open in GridCraft for the whole sheet.");
            p.text(pos2(o.x, o.y + table_h + 8.0), Align2::LEFT_TOP, text, font.clone(), theme.muted);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_columns() {
        assert_eq!(kind_of("Report.PDF"), Some(Kind::Pdf));
        assert_eq!(kind_of("a.b.xlsx"), Some(Kind::Sheet));
        assert_eq!(kind_of("notes.txt"), None);
        assert_eq!(kind_of("pdf"), None);
        assert_eq!((col_number("A"), col_number("Z"), col_number("AA"), col_number("ab")), (1, 26, 27, 28));
        assert_eq!((col_letters(1), col_letters(26), col_letters(27), col_letters(703)), ("A".into(), "Z".into(), "AA".into(), "AAA".into()));
    }

    #[test]
    fn numbers_go_right() {
        for v in ["12", "1,234.50", "-3", "(45)", "12%", "$ 1,200", "€12", " $ - ", "2026 12 11"] {
            assert!(looks_numeric(v), "{v}");
        }
        for v in ["", "Category", "12 apples", "$", "-", "N/A", "3-4"] {
            assert!(!looks_numeric(v), "{v}");
        }
    }
}
