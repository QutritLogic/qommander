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
}

pub fn dialog(app: &mut App) {
    let rules = app.settings.file_colors.clone();
    let focus = (!rules.is_empty()).then_some(0);
    app.dialogs.push(Dialog { title: "File colours".into(), kind: Kind::Colors(Box::new(Colors { rules, focus })) });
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

pub fn draw(app: &mut App, ui: &mut egui::Ui, c: &mut Colors) -> Outcome {
    let theme = app.theme.clone();
    let t = app.tab();
    let names: Vec<String> = (0..t.len()).map(|i| t.row(i)).filter(|r| !r.is_dir && !r.up).map(|r| r.name.clone()).collect();
    let mut remove = None;
    let mut swap = None;
    egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
        if c.rules.is_empty() {
            ui.label(RichText::new("No rules: every file uses the theme's colours.").color(theme.muted));
        }
        let n = c.rules.len();
        for (i, rule) in c.rules.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                // The colour: a swatch that opens the palette.
                let sw = swatch_of(app, &rule.color);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 20.0), egui::Sense::click());
                match sw {
                    Some(col) => {
                        ui.painter().rect_filled(rect, 4.0, col);
                    }
                    None => {
                        ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, theme.muted), egui::StrokeKind::Inside);
                        ui.painter().line_segment([rect.left_bottom(), rect.right_top()], egui::Stroke::new(1.0, theme.muted));
                    }
                }
                let resp = resp.on_hover_text(color_label(&rule.color));
                egui::Popup::menu(&resp).show(|ui| {
                    for (name, label) in FILE_PALETTE {
                        let col = app.theme.file_color(name).unwrap_or(theme.text);
                        if ui.button(RichText::new(format!("■ {label}")).color(col)).clicked() {
                            rule.color = name.to_string();
                        }
                    }
                    ui.separator();
                    if ui.button("No colour (exempt from the rules below)").clicked() {
                        rule.color = "none".into();
                    }
                    ui.horizontal(|ui| {
                        ui.label("Custom:");
                        let mut col = if rule.color.starts_with('#') { sw.unwrap_or(theme.text) } else { theme.text };
                        if egui::color_picker::color_edit_button_srgba(ui, &mut col, egui::color_picker::Alpha::Opaque).changed() {
                            rule.color = format!("#{:02x}{:02x}{:02x}", col.r(), col.g(), col.b());
                        }
                    });
                });
                let text_col = sw.unwrap_or(theme.text);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut rule.mask)
                        .hint_text("*.iso;*.img, or just .iso")
                        .text_color(text_col)
                        .desired_width(ui.available_width() - 160.0),
                );
                if c.focus == Some(i) {
                    r.request_focus();
                }
                let hits = if rule.mask.trim().is_empty() {
                    String::new()
                } else {
                    let m = fmt::Masks::types(&rule.mask);
                    format!("{} here", names.iter().filter(|n| m.matches(n)).count())
                };
                ui.add_sized([56.0, 20.0], egui::Label::new(RichText::new(hits).size(11.5).color(theme.muted)));
                if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text("Earlier: checked first").clicked() {
                    swap = Some((i, i - 1));
                }
                if ui.add_enabled(i + 1 < n, egui::Button::new("↓").small()).clicked() {
                    swap = Some((i, i + 1));
                }
                if ui.small_button("✕").on_hover_text("Remove this rule").clicked() {
                    remove = Some(i);
                }
            });
        }
    });
    c.focus = None;
    if let Some((a, b)) = swap {
        c.rules.swap(a, b);
    }
    if let Some(i) = remove {
        c.rules.remove(i);
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.button("Add rule").clicked() {
            let color = FILE_PALETTE[c.rules.len() % FILE_PALETTE.len()].0.to_string();
            c.rules.push(FileColor { mask: String::new(), color });
            c.focus = Some(c.rules.len() - 1);
        }
        let presets = ui.button("Presets…");
        egui::Popup::menu(&presets).show(|ui| {
            for (label, rules) in PRESETS {
                if ui.button(format!("{label} ({} rules)", rules.len())).clicked() {
                    c.rules = rules.iter().map(|(m, col)| FileColor { mask: m.to_string(), color: col.to_string() }).collect();
                }
            }
        });
    });
    ui.add_space(6.0);
    let hint = "Files whose names match a mask are shown in its colour; separate masks with ;, and a plain ending such as .iso means *.iso. \
        The first matching rule wins, so a rule with no colour exempts its files from the rules below it. Folders keep their colour. \
        The named colours change with the theme; custom colours stay the same in every theme.";
    ui.label(RichText::new(hint).size(11.5).color(theme.muted));
    ui.add_space(10.0);
    let mut out = Outcome::Keep;
    ui.horizontal(|ui| {
        if ui.button("Reset").on_hover_text("Remove every rule").clicked() {
            c.rules.clear();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let save = egui::Button::new(RichText::new("Save").color(theme.on_accent).strong()).fill(theme.accent).min_size(egui::vec2(90.0, 26.0));
            if ui.add(save).clicked() {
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
            if ui.add(egui::Button::new("Cancel").min_size(egui::vec2(80.0, 26.0))).clicked() {
                out = Outcome::Close;
            }
        });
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
