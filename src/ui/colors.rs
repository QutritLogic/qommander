// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! File colours: rules of masks and colours, the first match wins (Preferences → File colours).

use super::dialogs::{Dialog, Kind, Outcome};
use super::settings::FileColor;
use super::theme::FILE_PALETTE;
use super::{App, fmt};
use eframe::egui::{self, Color32, RichText};

const PRESETS: &[(&str, &[(&str, &str)])] = &[
    (
        "Common file types",
        &[
            ("*.iso;*.img;*.dmg;*.vdi;*.vmdk;*.qcow2", "orange"),
            ("*.zip;*.tar;*.gz;*.tgz;*.xz;*.bz2;*.zst;*.7z;*.rar", "purple"),
            ("*.deb;*.rpm;*.AppImage;*.flatpak;*.snap;*.exe;*.msi;*.sh", "red"),
            ("*.jpg;*.jpeg;*.png;*.gif;*.webp;*.svg;*.heic;*.tif;*.tiff;*.bmp", "cyan"),
            ("*.mp3;*.flac;*.wav;*.ogg;*.opus;*.m4a;*.mp4;*.mkv;*.webm;*.mov;*.avi", "pink"),
            ("*.pdf;*.odt;*.ods;*.odp;*.doc;*.docx;*.xls;*.xlsx;*.ppt;*.pptx;*.txt;*.md", "blue"),
            ("*.rs;*.py;*.js;*.ts;*.c;*.h;*.cpp;*.go;*.java;*.html;*.css;*.json;*.toml;*.yaml;*.yml", "green"),
        ],
    ),
    (
        "Downloads: disk images, installers, archives",
        &[
            ("*.iso;*.img;*.dmg;*.vdi;*.vmdk;*.qcow2", "orange"),
            ("*.deb;*.rpm;*.AppImage;*.flatpak;*.snap;*.exe;*.msi", "red"),
            ("*.zip;*.tar;*.gz;*.tgz;*.xz;*.bz2;*.zst;*.7z;*.rar", "purple"),
        ],
    ),
    (
        "Media: pictures, music, video",
        &[
            ("*.jpg;*.jpeg;*.png;*.gif;*.webp;*.svg;*.heic;*.tif;*.tiff;*.bmp;*.raw;*.cr2;*.nef", "cyan"),
            ("*.mp3;*.flac;*.wav;*.ogg;*.opus;*.m4a;*.aac;*.aiff", "pink"),
            ("*.mp4;*.mkv;*.webm;*.mov;*.avi;*.m4v", "purple"),
        ],
    ),
];

/// Compiled rules, kept by the app so the file list doesn't parse masks for every row.
pub struct Rules(Vec<(fmt::Masks, String)>);

impl Rules {
    pub fn new(rules: &[FileColor]) -> Rules {
        Rules(rules.iter().filter(|r| !r.mask.trim().is_empty()).map(|r| (fmt::Masks::types(&r.mask), r.color.clone())).collect())
    }

    /// The rule colour for a file name: Some("none") exempts it, None means no rule matched.
    pub fn color_of(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(m, _)| m.matches(name)).map(|(_, c)| c.as_str())
    }
}

pub struct Colors {
    rules: Vec<FileColor>,
    focus: Option<usize>,
    /// The rule whose custom colour is being picked.
    custom: Option<usize>,
}

/// The open File colours dialog, for its menus' actions.
fn open(app: &mut App) -> Option<&mut Colors> {
    app.dialogs.iter_mut().rev().find_map(|d| match &mut d.kind {
        Kind::Colors(c) => Some(&mut **c),
        _ => None,
    })
}

/// The colour menu of rule `i`, as 0.39.0's: the palette with dots, No colour, Custom colour….
fn color_menu(app: &App, i: usize, at: egui::Pos2) -> super::menu::Menu {
    let mut m = super::menu::Menu::new(at);
    let set = move |c: &'static str| move |app: &mut App| {
        if let Some(r) = open(app).and_then(|d| d.rules.get_mut(i)) {
            r.color = c.to_string();
        }
    };
    for (name, label) in FILE_PALETTE {
        m.item(label, "", set(name)).swatch = app.theme.file_color(name);
    }
    m.sep();
    m.item("No colour", "", set("none"));
    m.item("Custom colour…", "", move |app: &mut App| {
        if let Some(d) = open(app) {
            d.custom = Some(i);
        }
    });
    m
}

fn presets_menu(at: egui::Pos2) -> super::menu::Menu {
    let mut m = super::menu::Menu::new(at);
    for (label, rules) in PRESETS {
        m.item(label, "", move |app: &mut App| {
            if let Some(d) = open(app) {
                d.rules = rules.iter().map(|(m, col)| FileColor { mask: m.to_string(), color: col.to_string() }).collect();
                d.custom = None;
            }
        })
        .kind = format!("{} rules", rules.len());
    }
    m
}

pub fn dialog(app: &mut App) {
    let rules = app.settings.file_colors.clone();
    let focus = (!rules.is_empty()).then_some(0);
    app.dialogs.push(Dialog { title: "File colours".into(), kind: Kind::Colors(Box::new(Colors { rules, focus, custom: None })) });
}

fn swatch_of(app: &App, color: &str) -> Option<Color32> {
    if color == "none" { None } else { app.theme.file_color(color) }
}

fn color_label(color: &str) -> String {
    if color == "none" {
        "No colour".into()
    } else if color.starts_with('#') {
        color.to_uppercase()
    } else {
        FILE_PALETTE.iter().find(|(n, _)| *n == color).map_or(color.to_string(), |(_, l)| l.to_string())
    }
}

/// The File colours dialog as 0.39.0 draws it, 560 px wide: a row per rule (swatch, mask in
/// mono type, matches here, ↑ ↓ ✕), Add rule and Presets…, two hints, Reset, Cancel and Save.
pub fn draw(app: &mut App, ui: &mut egui::Ui, c: &mut Colors) -> Outcome {
    use egui::class::HasClasses;
    let theme = app.theme.clone();
    let t = app.tab();
    let names: Vec<String> = (0..t.len()).map(|i| t.row(i)).filter(|r| !r.is_dir && !r.up).map(|r| r.name.clone()).collect();
    let theme_name = app.theme_names().into_iter().find(|(id, _)| *id == app.settings.theme).map_or("this theme".to_string(), |(_, l)| l);
    let mut remove = None;
    let mut swap = None;
    let mut menu = None;
    let mut done_custom = false;
    let mono = egui::FontId::monospace(13.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    let total = ui.available_width();
    if !c.rules.is_empty() {
        let max_h = ui.ctx().content_rect().height() * 0.5;
        egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            let n = c.rules.len();
            for (i, rule) in c.rules.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // 34×26, bordered; no colour is a diagonal stroke.
                    let sw = swatch_of(app, &rule.color);
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(34.0, 26.0), egui::Sense::click());
                    if let Some(col) = sw {
                        ui.painter().rect_filled(rect, 4.0, col);
                    } else {
                        ui.painter().line_segment([rect.left_bottom(), rect.right_top()], egui::Stroke::new(2.0, theme.muted));
                    }
                    ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
                    let resp = resp.on_hover_text(format!("{} — click to change", color_label(&rule.color)));
                    if resp.clicked() {
                        menu = Some(color_menu(app, i, rect.left_bottom() + egui::vec2(0.0, 2.0)));
                    }
                    // The mask fills the row up to the count and the three buttons.
                    let mask_w = total - 34.0 - 52.0 - 3.0 * 28.0 - 5.0 * 4.0;
                    let r = ui.add_sized([mask_w, 26.0], egui::TextEdit::singleline(&mut rule.mask).hint_text("Mask, e.g. *.iso").font(mono.clone()));
                    if c.focus == Some(i) {
                        r.request_focus();
                    }
                    let hits = if rule.mask.trim().is_empty() {
                        String::new()
                    } else {
                        let m = fmt::Masks::types(&rule.mask);
                        format!("{} here", names.iter().filter(|n| m.matches(n)).count())
                    };
                    let (hr, _) = ui.allocate_exact_size(egui::vec2(52.0, 26.0), egui::Sense::hover());
                    ui.painter().text(egui::pos2(hr.max.x, hr.center().y), egui::Align2::RIGHT_CENTER, hits, egui::FontId::proportional(11.0), theme.muted);
                    let b = |ui: &mut egui::Ui, text: &str, tip: &str| ui.add_sized([28.0, 26.0], egui::Button::new(RichText::new(text).size(12.0))).on_hover_text(tip).clicked();
                    if b(ui, "↑", "Earlier (wins over later rules)") && i > 0 {
                        swap = Some((i, i - 1));
                    }
                    if b(ui, "↓", "Later") && i + 1 < n {
                        swap = Some((i, i + 1));
                    }
                    if b(ui, "✕", "Remove") {
                        remove = Some(i);
                    }
                });
                if c.custom == Some(i) {
                    ui.horizontal(|ui| {
                        ui.add_space(38.0);
                        let mut col = swatch_of(app, &rule.color).filter(|_| rule.color.starts_with('#')).unwrap_or(egui::Color32::from_rgb(0xe8, 0x74, 0x3b));
                        if egui::color_picker::color_picker_color32(ui, &mut col, egui::color_picker::Alpha::Opaque) {
                            rule.color = format!("#{:02x}{:02x}{:02x}", col.r(), col.g(), col.b());
                        }
                        if ui.button("Done").clicked() {
                            done_custom = true;
                        }
                    });
                }
            }
        });
    } else {
        ui.label(RichText::new("No rules: every file uses the theme's colours.").size(12.0).color(theme.muted));
    }
    c.focus = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if ui.button("Add rule").clicked() {
            let color = FILE_PALETTE[c.rules.len() % FILE_PALETTE.len()].0.to_string();
            c.rules.push(FileColor { mask: String::new(), color });
            c.focus = Some(c.rules.len() - 1);
        }
        let presets = ui.button("Presets…");
        if presets.clicked() {
            menu = Some(presets_menu(presets.rect.left_bottom() + egui::vec2(0.0, 2.0)));
        }
    });
    let hint = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).size(12.0).color(theme.muted));
    hint(
        ui,
        "Files whose names match a mask are shown in its colour; separate masks with ;, and a plain ending such as .iso means *.iso. The first matching rule wins, \
         so a rule with no colour exempts its files from the rules below it. Folders keep their colour, and selected files show the selection colour.",
    );
    hint(
        ui,
        &format!(
            "The named colours are picked for readability in each theme and change with it; they are shown here for {theme_name}. Custom colours stay the same in every theme."
        ),
    );
    if done_custom {
        c.custom = None;
    }
    if menu.is_some() {
        app.menu = menu;
    }
    if let Some((a, b)) = swap {
        c.custom = None;
        c.rules.swap(a, b);
    }
    if let Some(i) = remove {
        c.custom = None;
        c.rules.remove(i);
    }
    let mut out = Outcome::Keep;
    ui.add_space(2.0);
    // In a row of its own, so the dialog shrinks again when the colour picker closes.
    let row = egui::vec2(ui.available_width(), 26.0);
    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if ui.add(egui::Button::new("Save").with_class(super::style::PRIMARY)).clicked() {
            if let Some(i) = c.rules.iter().position(|r| r.mask.trim().is_empty()) {
                c.focus = Some(i);
                app.error("Type a mask such as *.iso for this rule, or remove it with ✕");
            } else {
                for r in &mut c.rules {
                    r.mask = r.mask.trim().to_string();
                }
                app.settings.file_colors = std::mem::take(&mut c.rules);
                app.colors_changed();
                out = Outcome::Close;
            }
        }
        if ui.button("Cancel").clicked() {
            out = Outcome::Close;
        }
        if ui.button("Reset").clicked() {
            c.rules.clear();
            c.custom = None;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_rule_wins() {
        let r = Rules::new(&[
            FileColor { mask: "keep.iso".into(), color: "none".into() },
            FileColor { mask: ".iso; img".into(), color: "orange".into() },
            FileColor { mask: "".into(), color: "red".into() },
        ]);
        assert_eq!(r.color_of("keep.iso"), Some("none"));
        assert_eq!(r.color_of("Mint.ISO"), Some("orange"));
        assert_eq!(r.color_of("disk.img"), Some("orange"));
        assert_eq!(r.color_of("img"), Some("orange"));
        assert_eq!(r.color_of("notes.txt"), None);
    }
}
