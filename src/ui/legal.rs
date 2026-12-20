// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! About, the disclaimer (asked for on the first start), the licence, the third-party licences
//! and "Report a problem", as 0.39.0 shows them.

use super::App;
use super::dialogs::{Dialog, Kind, Outcome};
use eframe::egui::{self, RichText, Stroke, vec2};

pub enum Legal {
    About,
    /// `accept`: the first start, where it can only be agreed to or quit.
    Disclaimer {
        accept: bool,
        agree: bool,
    },
    /// "license" or "licences".
    Text {
        which: &'static str,
        text: String,
    },
}

fn push(app: &mut App, title: &str, l: Legal) {
    app.dialogs.push(Dialog { title: title.into(), kind: Kind::Legal(Box::new(l)) });
}

pub fn about(app: &mut App) {
    push(app, "About Qommander", Legal::About);
}

/// The disclaimer's title: its "# " line.
fn disclaimer_title(text: &str) -> String {
    text.lines().find_map(|l| l.strip_prefix("# ")).unwrap_or("Disclaimer").trim().to_string()
}

pub fn disclaimer(app: &mut App, accept: bool) {
    let text = crate::legal::legal_text("disclaimer".into()).unwrap_or_default();
    // On the first start it's the window's first word: plainly what it is for. The document's
    // own title then heads the text.
    let title = if accept { "Before you start".to_string() } else { disclaimer_title(&text) };
    push(app, &title, Legal::Disclaimer { accept, agree: false });
}

/// On the first start (or when the disclaimer has changed since it was accepted).
pub fn check_disclaimer(app: &mut App) {
    if !crate::legal::disclaimer_accepted() {
        disclaimer(app, true);
    }
}

pub fn text(app: &mut App, which: &'static str) {
    let text = crate::legal::legal_text(which.into()).unwrap_or_else(|e| e);
    let title = if which == "license" { "GNU General Public License, version 3" } else { "Third-party licences" };
    push(app, title, Legal::Text { which, text });
}

pub fn report(app: &mut App) {
    app.spawn(crate::report::report_problem, |app, r| match r {
        Ok(()) => app.toast("The bug-report form opens in your browser"),
        Err(e) => app.error(e),
    });
}

pub fn user_guide(app: &mut App) {
    let h = app.handle.clone();
    app.spawn(
        move || crate::legal::open_user_guide(h),
        |app, r| match r {
            Ok(()) => app.toast("Opening the user guide (PDF)…"),
            Err(e) => app.error(e),
        },
    );
}

/// The legal dialogs are as wide as 0.39.0's: About fits its row of buttons, the disclaimer's
/// paragraphs widen it to 94 % of the window (less its padding), the licences are wide.
pub fn width(l: &Legal, screen_w: f32) -> Option<f32> {
    match l {
        // The row of six buttons sets it; the splash stays 560 px.
        Legal::About => Some(795.0),
        Legal::Disclaimer { .. } => Some(screen_w * 0.94 - 38.0),
        Legal::Text { which: "license", .. } => Some(620.0),
        Legal::Text { .. } => None,
    }
}

/// Whether Esc may close it: not the first start's disclaimer, which must be answered.
pub fn closable(l: &Legal) -> bool {
    !matches!(l, Legal::Disclaimer { accept: true, .. })
}

/// The disclaimer's paragraphs and "## " headings (the "# " title line is left out).
fn blocks(text: &str) -> Vec<(bool, String)> {
    text.split("\n\n")
        .map(str::trim)
        .filter(|b| !b.is_empty() && !b.starts_with("# "))
        .map(|b| match b.strip_prefix("## ") {
            Some(h) => (true, h.to_string()),
            None => (false, b.split_whitespace().collect::<Vec<_>>().join(" ")),
        })
        .collect()
}

/// A box on the panel colour with a border, as 0.39.0's .viewer-body and .disclaimer-text.
fn text_box(ui: &mut egui::Ui, app: &App, max_h: f32, margin: egui::Margin, body: impl FnOnce(&mut egui::Ui)) {
    let t = &app.theme;
    egui::Frame::new().fill(t.bg).stroke(Stroke::new(1.0, t.border)).corner_radius(6).inner_margin(margin).show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, body);
    });
}

pub fn draw(app: &mut App, ui: &mut egui::Ui, l: &mut Legal) -> Outcome {
    use egui::class::HasClasses;
    let theme = app.theme.clone();
    let screen_h = ui.ctx().content_rect().height();
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
    let mut close = false;
    match l {
        Legal::About => {
            splash(ui, &theme);
            ui.spacing_mut().item_spacing.y = 10.0;
            let small = |t: String| RichText::new(t).size(12.0).color(theme.muted);
            ui.label(small(format!("Version {} · egui {}", env!("CARGO_PKG_VERSION"), EGUI)));
            ui.add(
                egui::Label::new(small(
                    "© 2026 Daniel Sandberg (QutritLogic). Free software under the GNU GPL v3 or later, used at your own risk. New versions at qutrit.se/qommander."
                        .into(),
                ))
                .wrap(),
            );
            let mut go: Option<fn(&mut App)> = None;
            ui.add_space(10.0 - ui.spacing().item_spacing.y);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                close = ui.add(egui::Button::new("Close").with_class(super::style::PRIMARY)).clicked() || enter;
                for (label, f) in [
                    ("Third-party licences", (|a: &mut App| text(a, "licences")) as fn(&mut App)),
                    ("Disclaimer", |a| disclaimer(a, false)),
                    ("Licence", |a| text(a, "license")),
                    ("Report a problem…", report),
                    ("User guide", user_guide),
                ] {
                    if ui.button(label).clicked() {
                        go = Some(f);
                    }
                }
            });
            if let Some(f) = go {
                // Opens over About, which stays (as in 0.39.0).
                f(app);
            }
        }
        Legal::Disclaimer { accept, agree } => {
            let text = crate::legal::legal_text("disclaimer".into()).unwrap_or_default();
            ui.spacing_mut().item_spacing.y = 10.0;
            if *accept {
                // The gist in plain words first; the full text below is what is agreed to.
                ui.label(
                    RichText::new("Qommander changes and removes files, and not every change can be undone.")
                        .font(super::fonts::semibold_at(14.0))
                        .color(theme.text),
                );
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for point in [
                        "Keep your own backups of anything you care about.",
                        "Check what an operation will do before you start it.",
                        "Qommander comes with no warranty; you use it at your own risk.",
                    ] {
                        ui.label(RichText::new(format!("•  {point}")).size(13.0).color(theme.text));
                    }
                });
                ui.add_space(2.0);
                ui.label(RichText::new(disclaimer_title(&text)).font(super::fonts::semibold_at(13.0)).color(theme.muted));
            }
            text_box(ui, app, screen_h * if *accept { 0.42 } else { 0.52 }, egui::Margin::symmetric(14, 10), |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (head, b) in blocks(&text) {
                    if head {
                        // h3: 6 px more above it than between paragraphs.
                        ui.add_space(6.0);
                        ui.label(RichText::new(b).font(super::fonts::bold_at(13.0)).color(theme.text));
                    } else {
                        ui.add(egui::Label::new(RichText::new(b).size(12.0).line_height(Some(17.4)).color(theme.text)).wrap());
                    }
                }
            });
            if *accept {
                super::widgets::check(ui, agree, "I have read and agree to the disclaimer above, and I use Qommander at my own risk.", &theme);
            }
            let (mut ok, mut quit) = (false, false);
            ui.add_space(10.0 - ui.spacing().item_spacing.y);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if *accept {
                    ok = ui.add_enabled(*agree, egui::Button::new("I agree").with_class(super::style::PRIMARY)).clicked();
                    quit = ui.button("Quit").clicked();
                } else {
                    close = ui.add(egui::Button::new("Close").with_class(super::style::PRIMARY)).clicked() || enter;
                }
            });
            if *accept && enter && *agree {
                ok = true;
            }
            if ok {
                if let Err(e) = crate::legal::accept_disclaimer() {
                    app.error(e);
                }
                return Outcome::Close;
            }
            if quit {
                app.quit = true;
                return Outcome::Close;
            }
        }
        Legal::Text { which, text } => {
            // The GPL's dialog grows to 90 % of the window (title, padding and buttons take
            // about 110 px); the wide one for the licences has its own height.
            let max_h = if *which == "license" { screen_h * 0.9 - 110.0 } else { (ui.available_height() - 48.0).max(200.0) };
            text_box(ui, app, max_h, egui::Margin::symmetric(12, 10), |ui| {
                ui.add(egui::Label::new(RichText::new(text.as_str()).monospace().size(12.5).line_height(Some(18.1)).color(theme.text)).wrap());
            });
            ui.add_space((ui.available_height() - 28.0).max(10.0 - ui.spacing().item_spacing.y));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.add(egui::Button::new("Close").with_class(super::style::PRIMARY)).clicked() || enter;
            });
        }
    }
    if close { Outcome::Close } else { Outcome::Keep }
}

const EGUI: &str = "0.38";

/// The About splash, 560 × 340, drawn in the theme's colours. Its text is in masks cut from
/// the earlier splash image (twice the size, set in Space Grotesk and JetBrains Mono), tinted
/// here; the panels, rules and outlines are drawn. Each grey is the theme's background mixed
/// that far towards its text colour, as in the original on its dark background. The Q and the
/// first bar are in the icon's Frost on dark backgrounds, and a deeper Nord blue on light ones,
/// as the QutritLogic mark is.
fn splash(ui: &mut egui::Ui, t: &super::theme::Theme) {
    use egui::{Color32, CornerRadius, Rect, Sense, StrokeKind};
    let dark = is_dark(t.bg);
    let frost = if dark { Color32::from_rgb(0x88, 0xC0, 0xD0) } else { Color32::from_rgb(0x5E, 0x81, 0xAC) };
    let (rect, _) = ui.allocate_exact_size(vec2(560.0, 340.0), Sense::hover());
    let ctx = ui.ctx().clone();
    let p = ui.painter_at(rect);
    let ink = |k: f32| mix(t.bg, t.text, k);
    // Places on the splash, in the pixels of the twice-size original.
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(rect.min + vec2(x, y) / 2.0, vec2(w, h) / 2.0);
    let image = |name: &str, bytes: &'static [u8], place: Rect, tint: Color32| {
        egui::Image::new((texture(&ctx, name, bytes).id(), place.size())).tint(tint).paint_at(ui, place);
    };

    p.rect_filled(rect, 6.0, t.bg);
    // The two panels behind, with their lines.
    let faint = ink(0.055);
    p.rect_filled(at(0.0, 590.0, 1120.0, 2.0), 0.0, ink(0.075));
    for x in [680.0, 886.0] {
        p.rect_stroke(at(x, 48.0, 186.0, 584.0), 8.0, Stroke::new(1.0, faint), StrokeKind::Inside);
    }
    for (i, (x, y, w)) in [
        (706.0, 78.0, 80.0),
        (706.0, 106.0, 108.0),
        (706.0, 134.0, 68.0),
        (706.0, 162.0, 94.0),
        (706.0, 190.0, 54.0),
        (912.0, 78.0, 94.0),
        (912.0, 106.0, 60.0),
        (912.0, 134.0, 114.0),
        (912.0, 162.0, 74.0),
    ]
    .into_iter()
    .enumerate()
    {
        let colour = if i == 0 { mix(t.bg, frost, 0.5) } else { faint };
        p.rect_filled(at(x, y, w, 8.0), CornerRadius::same(2), colour);
    }
    // The icon in its ring, the name, what it is, and "Built with Rust" in a pill.
    let icon = at(88.0, 122.0, 144.0, 144.0);
    image("icon", include_bytes!("../../icons/256x256.png"), icon, Color32::WHITE);
    p.rect_stroke(icon, 14.0, Stroke::new(1.0, ink(0.11)), StrokeKind::Inside);
    image("q", include_bytes!("../../resources/splash/q.png"), at(92.0, 316.0, 48.0, 84.0), frost);
    image("wordmark", include_bytes!("../../resources/splash/wordmark.png"), at(140.0, 316.0, 384.0, 84.0), t.text);
    image("subtitle", include_bytes!("../../resources/splash/subtitle.png"), at(84.0, 414.0, 524.0, 40.0), ink(0.67));
    p.rect_stroke(at(88.0, 496.0, 260.0, 52.0), 13.0, Stroke::new(1.0, ink(0.17)), StrokeKind::Inside);
    image("pill-text", include_bytes!("../../resources/splash/pill-text.png"), at(104.0, 504.0, 228.0, 36.0), ink(0.84));
    // The footer: the QutritLogic mark and copyright, and the website.
    let (mark, bytes): (&str, &'static [u8]) = if dark {
        ("mark-dark", include_bytes!("../../resources/splash/mark-dark@4x.png"))
    } else {
        ("mark-light", include_bytes!("../../resources/splash/mark-light@4x.png"))
    };
    // The mark's trace fills x 8–112 and y 26–94 of its 120-unit square.
    let trace = Rect::from_min_max(egui::pos2(8.0 / 120.0, 26.0 / 120.0), egui::pos2(112.0 / 120.0, 94.0 / 120.0));
    let place = at(89.0, 625.0, 34.0, 22.0);
    egui::Image::new((texture(&ctx, mark, bytes).id(), place.size())).uv(trace).paint_at(ui, place);
    image("copyright", include_bytes!("../../resources/splash/copyright.png"), at(132.0, 620.0, 228.0, 34.0), ink(0.53));
    image("site", include_bytes!("../../resources/splash/site.png"), at(896.0, 620.0, 142.0, 34.0), ink(0.53));
}

/// `a` mixed `k` of the way towards `b`.
fn mix(a: egui::Color32, b: egui::Color32, k: f32) -> egui::Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round() as u8;
    egui::Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// Whether a background is dark, by its relative luminance (sRGB, WCAG).
fn is_dark(c: egui::Color32) -> bool {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b()) < 0.18
}

/// A PNG as a texture, decoded once.
fn texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> egui::TextureHandle {
    let id = egui::Id::unique(("qommander-splash", name));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let img = image::load_from_memory(bytes).map(|i| i.to_rgba8()).ok();
    let color = match img {
        Some(i) => egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw()),
        None => egui::ColorImage::filled([2, 2], egui::Color32::TRANSPARENT),
    };
    let t = ctx.load_texture(name, color, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splash_pieces() {
        for bytes in [
            &include_bytes!("../../resources/splash/q.png")[..],
            include_bytes!("../../resources/splash/wordmark.png"),
            include_bytes!("../../resources/splash/subtitle.png"),
            include_bytes!("../../resources/splash/pill-text.png"),
            include_bytes!("../../resources/splash/copyright.png"),
            include_bytes!("../../resources/splash/site.png"),
            include_bytes!("../../resources/splash/mark-dark@4x.png"),
            include_bytes!("../../resources/splash/mark-light@4x.png"),
        ] {
            assert!(image::load_from_memory(bytes).is_ok());
        }
        let (nord_bg, nord_text) = (egui::Color32::from_rgb(0x2E, 0x34, 0x40), egui::Color32::from_rgb(0xEC, 0xEF, 0xF4));
        assert_eq!(mix(nord_bg, nord_text, 0.0), nord_bg);
        assert_eq!(mix(nord_bg, nord_text, 1.0), nord_text);
        assert!(is_dark(nord_bg) && !is_dark(nord_text));
    }

    #[test]
    fn disclaimer_reads() {
        let text = crate::legal::legal_text("disclaimer".into()).unwrap();
        assert!(!disclaimer_title(&text).is_empty());
        let b = blocks(&text);
        assert!(b.iter().any(|(h, _)| *h) && b.iter().any(|(h, _)| !*h));
        assert!(b.iter().all(|(_, t)| !t.contains('\n')));
    }
}
