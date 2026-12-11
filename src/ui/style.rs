// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! How buttons and text fields look, after the web window's stylesheet:
//!
//! - a button is flat (no fill, no border) until hovered, then the hover colour with a border;
//! - `PRIMARY` is filled with the accent, `SELECTED` (toggles that are on) too;
//! - buttons inside a `BOXED` container (the function keys) are always framed, and their border
//!   turns accent on hover;
//! - a text field has the window's background and a border, and when focused an accent border
//!   with a soft accent ring around it.
//!
//! Sizes: 13 px text, buttons padded 3 × 9 px with a 1 px border (26 px high), fields 4 × 8 px.

use super::theme::{Theme, mix};
use eframe::egui::{
    self, Color32, CornerRadius, Margin, Stroke,
    class::HasClasses,
    theme::{DefaultStyle, StyleProvider},
    widget_style::{ButtonStyle, StyleArgs, TextEditStyle, WidgetState},
};

pub const PRIMARY: &str = "q::primary";
/// Filled with the danger colour: the button that deletes.
pub const DANGER: &str = "q::danger";
pub const BOXED: &str = "q::boxed";
/// A toggle that is on but not filled: accent text and border (the ".*" hidden-files button).
pub const ON: &str = "q::on";
/// Narrower padding (3 × 7 px): the ☰ places button.
pub const SLIM: &str = "q::slim";
/// Always framed with the border, but not filled until hovered (the zoom buttons).
pub const FRAMED: &str = "q::framed";
/// The big search field of a pick list: 14 px text, padded 7 × 10 px.
pub const SEARCH: &str = "q::search";

/// The look of buttons and fields in `theme`; registered again whenever the theme changes.
pub fn install(ctx: &egui::Context, theme: &Theme) {
    ctx.replace_widget_theme::<ButtonStyle>(Look(theme.clone()));
    ctx.replace_widget_theme::<TextEditStyle>(Look(theme.clone()));
}

struct Look(Theme);

/// The accent, 22 % over transparent (the stylesheet's --accent-soft).
pub fn accent_soft(t: &Theme) -> Color32 {
    t.accent.gamma_multiply(0.22)
}

impl StyleProvider<ButtonStyle> for Look {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let t = &self.0;
        let mut s: ButtonStyle = DefaultStyle.style(args);
        let frame = &mut s.atom_layout.frame;
        let hovered = matches!(args.state, WidgetState::Hovered | WidgetState::Active);
        let selected = args.classes.has_class(egui::Button::CLASS_SELECTED.as_str());
        let (fill, stroke, text) = if args.has_class(DANGER) {
            (if hovered { mix(t.danger, Color32::WHITE, 0.1) } else { t.danger }, t.danger, t.on_accent)
        } else if args.has_class(PRIMARY) || selected {
            let fill = if hovered { mix(t.accent, Color32::WHITE, 0.1) } else { t.accent };
            (fill, t.accent, if selected { t.bg } else { t.on_accent })
        } else if args.has_class(ON) {
            (if hovered { t.hover } else { Color32::TRANSPARENT }, t.accent, t.accent)
        } else if args.has_class(BOXED) {
            (t.pane, if hovered { t.accent } else { t.border }, t.text)
        } else if hovered {
            (t.hover, t.border, t.text)
        } else if args.has_class(FRAMED) {
            (Color32::TRANSPARENT, t.border, t.text)
        } else {
            (Color32::TRANSPARENT, Color32::TRANSPARENT, t.text)
        };
        let small = args.classes.has_class(egui::Button::CLASS_SMALL.as_str());
        frame.fill = fill;
        frame.stroke = Stroke::new(1.0, stroke);
        frame.corner_radius = CornerRadius::same(5);
        // The border sits inside the padding, so it never moves the text.
        frame.inner_margin = if small {
            Margin::symmetric(7, 0)
        } else if args.has_class(SLIM) {
            Margin::symmetric(8, 4)
        } else {
            Margin::symmetric(10, 4)
        };
        s.atom_layout.text_style.color = text;
        if !small {
            s.atom_layout.min_size.y = 26.0;
        }
        s
    }
}

impl StyleProvider<TextEditStyle> for Look {
    fn style(&mut self, args: &StyleArgs<'_>) -> TextEditStyle {
        let t = &self.0;
        let mut s: TextEditStyle = DefaultStyle.style(args);
        let read_only = args.classes.has_class(egui::TextEdit::CLASS_READ_ONLY.as_str());
        let focused = args.state == WidgetState::Active;
        let frame = &mut s.atom_layout.frame;
        frame.fill = if read_only { Color32::TRANSPARENT } else { t.bg };
        frame.stroke = Stroke::new(1.0, if focused { t.accent } else { t.border });
        frame.corner_radius = CornerRadius::same(5);
        frame.inner_margin = Margin::symmetric(7, 4);
        frame.shadow =
            if focused { egui::epaint::Shadow { offset: [0, 0], blur: 0, spread: 2, color: accent_soft(t) } } else { egui::epaint::Shadow::NONE };
        s.atom_layout.text_style.color = t.text;
        // 13 px text at line height 1.4, padded 4 px, with its border: 28 px.
        s.atom_layout.min_size.y = 28.0;
        if args.has_class(SEARCH) {
            s.atom_layout.frame.inner_margin = Margin::symmetric(9, 7);
            s.atom_layout.min_size.y = 36.0;
        }
        s.hint_text_color = t.muted;
        s
    }
}
