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
    push(app, &disclaimer_title(&text), Legal::Disclaimer { accept, agree: false });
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
            let tex = splash(ui.ctx());
            let size = vec2(560.0, 340.0);
            ui.add(egui::Image::new(&tex).fit_to_exact_size(size).corner_radius(6));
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
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Qommander copies, moves, overwrites and deletes files, and an operation can't always be undone. Please read and accept the following before using it.",
                        )
                        .font(super::fonts::semibold_at(13.0))
                        .color(theme.text),
                    )
                    .wrap(),
                );
            }
            text_box(ui, app, screen_h * 0.52, egui::Margin::symmetric(14, 10), |ui| {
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
                super::widgets::check(ui, agree, "I have read and agree to this disclaimer, and I use Qommander at my own risk.", &theme);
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

/// The About splash, at twice the size for sharp edges at any zoom.
fn splash(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("qommander-about-splash");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let img = image::load_from_memory(include_bytes!("../../resources/about-splash@2x.png")).map(|i| i.to_rgba8()).ok();
    let color = match img {
        Some(i) => egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw()),
        None => egui::ColorImage::filled([2, 2], egui::Color32::TRANSPARENT),
    };
    let t = ctx.load_texture("about-splash", color, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disclaimer_reads() {
        let text = crate::legal::legal_text("disclaimer".into()).unwrap();
        assert!(!disclaimer_title(&text).is_empty());
        let b = blocks(&text);
        assert!(b.iter().any(|(h, _)| *h) && b.iter().any(|(h, _)| !*h));
        assert!(b.iter().all(|(_, t)| !t.contains('\n')));
    }
}
