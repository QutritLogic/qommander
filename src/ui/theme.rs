// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Colour themes: the built-in ones, the bundled kitty themes and the user's own (themes.rs),
//! turned into egui's visuals plus the few colours the panels paint themselves.

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

/// The theme colours, in the order of the built-in table.
pub const KEYS: [&str; 21] = [
    "bg",
    "bg-pane",
    "bg-alt",
    "bg-elev",
    "hover",
    "border",
    "text",
    "muted",
    "accent",
    "on-accent",
    "ok",
    "danger",
    "selected",
    "link",
    "fc-red",
    "fc-orange",
    "fc-green",
    "fc-cyan",
    "fc-blue",
    "fc-purple",
    "fc-pink",
];

/// The palette names for file colours, in order.
pub const FILE_PALETTE: [(&str, &str); 7] =
    [("red", "Red"), ("orange", "Orange"), ("green", "Green"), ("cyan", "Cyan"), ("blue", "Blue"), ("purple", "Purple"), ("pink", "Pink")];

#[derive(Clone, Debug)]
pub struct Theme {
    /// Which theme this is: the tests ask.
    #[cfg_attr(not(test), allow(dead_code))]
    pub id: String,
    pub name: String,
    pub dark: bool,
    pub bg: Color32,
    pub pane: Color32,
    pub alt: Color32,
    pub elev: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub ok: Color32,
    pub danger: Color32,
    pub selected: Color32,
    pub link: Color32,
    /// red, orange, green, cyan, blue, purple, pink
    pub palette: [Color32; 7],
}

fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub fn parse_hex(s: &str) -> Option<Color32> {
    let h = s.trim().strip_prefix('#')?;
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok().map(rgb),
        3 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            let d = |n: u32| (((v >> n) & 15) * 17) as u8;
            Some(Color32::from_rgb(d(8), d(4), d(0)))
        }
        _ => None,
    }
}

pub fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

impl Theme {
    fn from_values(id: &str, name: &str, dark: bool, v: [Color32; 21]) -> Theme {
        Theme {
            id: id.into(),
            name: name.into(),
            dark,
            bg: v[0],
            pane: v[1],
            alt: v[2],
            elev: v[3],
            hover: v[4],
            border: v[5],
            text: v[6],
            muted: v[7],
            accent: v[8],
            on_accent: v[9],
            ok: v[10],
            danger: v[11],
            selected: v[12],
            link: v[13],
            palette: [v[14], v[15], v[16], v[17], v[18], v[19], v[20]],
        }
    }

    fn values(&self) -> [Color32; 21] {
        let p = self.palette;
        [
            self.bg,
            self.pane,
            self.alt,
            self.elev,
            self.hover,
            self.border,
            self.text,
            self.muted,
            self.accent,
            self.on_accent,
            self.ok,
            self.danger,
            self.selected,
            self.link,
            p[0],
            p[1],
            p[2],
            p[3],
            p[4],
            p[5],
            p[6],
        ]
    }

    /// The built-in theme `id`; "system" follows the desktop's light or dark.
    pub fn built_in(id: &str, system_dark: bool) -> Option<Theme> {
        let want = if id == "system" && !system_dark { "system-light" } else { id };
        super::builtin_themes::BUILT_IN.iter().find(|t| t.0 == want).map(|(tid, name, dark, vals)| {
            let id = if *tid == "system-light" { "system" } else { tid };
            let name = if id == "system" { SYSTEM_NAME } else { name };
            Theme::from_values(id, name, *dark, vals.map(rgb))
        })
    }

    /// A theme from themes.rs: CSS variables and colours. Missing ones keep the system theme's.
    pub fn from_vars(id: &str, name: &str, dark: bool, vars: &[(String, String)]) -> Theme {
        let mut v = Theme::built_in("system", dark).expect("system theme").values();
        for (var, val) in vars {
            let key = var.trim_start_matches("--");
            if let (Some(i), Some(c)) = (KEYS.iter().position(|k| *k == key), parse_hex(val)) {
                v[i] = c;
            }
        }
        Theme::from_values(id, name, dark, v)
    }

    /// The theme as CSS variables, for saving it as a user theme.
    pub fn vars(&self) -> std::collections::HashMap<String, String> {
        KEYS.iter().zip(self.values()).map(|(k, c)| (format!("--{k}"), hex(c))).collect()
    }

    pub fn file_color(&self, name: &str) -> Option<Color32> {
        if name.starts_with('#') {
            return parse_hex(name);
        }
        FILE_PALETTE.iter().position(|(n, _)| *n == name).map(|i| self.palette[i])
    }

    /// Text in `c` mixed `t` of the way towards the panel.
    pub fn fade(&self, c: Color32, t: f32) -> Color32 {
        mix(c, self.pane, t)
    }

    pub fn visuals(&self) -> Visuals {
        let mut v = if self.dark { Visuals::dark() } else { Visuals::light() };
        // No override_text_color: every widget state's fg_stroke below is the text colour already,
        // and an override would win over the colour a button's style gives its label (the dark
        // text on a primary button, the accent on a toggle that is on).
        v.panel_fill = self.bg;
        v.window_fill = self.elev;
        v.extreme_bg_color = self.pane;
        v.faint_bg_color = self.alt;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.hyperlink_color = self.accent;
        v.warn_fg_color = self.selected;
        v.error_fg_color = self.danger;
        v.selection.bg_fill = mix(self.accent, self.pane, 0.55);
        v.selection.stroke = Stroke::new(1.0, self.text);
        v.text_cursor.stroke = Stroke::new(2.0, self.accent);
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        v.popup_shadow =
            egui::epaint::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(if self.dark { 110 } else { 50 }) };
        v.window_shadow =
            egui::epaint::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if self.dark { 130 } else { 60 }) };
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = self.elev;
        w.noninteractive.weak_bg_fill = self.elev;
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        w.inactive.bg_fill = self.alt;
        w.inactive.weak_bg_fill = self.alt;
        w.inactive.bg_stroke = Stroke::new(1.0, self.border);
        w.inactive.fg_stroke = Stroke::new(1.0, self.text);
        w.hovered.bg_fill = self.hover;
        w.hovered.weak_bg_fill = self.hover;
        w.hovered.bg_stroke = Stroke::new(1.0, self.accent);
        w.hovered.fg_stroke = Stroke::new(1.5, self.text);
        w.active.bg_fill = mix(self.accent, self.pane, 0.6);
        w.active.weak_bg_fill = mix(self.accent, self.pane, 0.6);
        w.active.bg_stroke = Stroke::new(1.0, self.accent);
        w.active.fg_stroke = Stroke::new(2.0, self.text);
        w.open.bg_fill = self.hover;
        w.open.weak_bg_fill = self.hover;
        w.open.bg_stroke = Stroke::new(1.0, self.border);
        w.open.fg_stroke = Stroke::new(1.0, self.text);
        for s in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            s.corner_radius = CornerRadius::same(4);
        }
        v
    }
}

/// `t` of the way from `a` to `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// The System theme's name where it follows the desktop's light or dark mode.
const SYSTEM_NAME: &str = "System (follows light or dark)";

/// Every theme to choose from: (id, name) of the built-in ones, then the bundled and user ones.
pub struct Catalogue {
    pub user: Vec<crate::themes::UserTheme>,
    /// On Omarchy, the desktop's current theme, which System follows.
    pub omarchy: Option<crate::themes::UserTheme>,
}

impl Catalogue {
    pub fn load() -> Catalogue {
        Catalogue { user: crate::themes::user_themes(), omarchy: crate::themes::omarchy_theme() }
    }

    /// The System theme's name: "System (Omarchy: Nord)" on Omarchy.
    pub fn system_name(&self) -> String {
        match &self.omarchy {
            Some(t) if t.name.is_empty() => "System (Omarchy)".into(),
            Some(t) => format!("System (Omarchy: {})", t.name),
            None => SYSTEM_NAME.into(),
        }
    }

    pub fn names(&self) -> Vec<(String, String)> {
        let built = super::builtin_themes::BUILT_IN.iter().filter(|t| t.0 != "system-light").map(|t| {
            let name = if t.0 == "system" { self.system_name() } else { t.1.to_string() };
            (t.0.to_string(), name)
        });
        built.chain(self.user.iter().filter(|t| t.error.is_none()).map(|t| (t.id.clone(), t.name.clone()))).collect()
    }

    pub fn theme(&self, id: &str, system_dark: bool) -> Theme {
        if id == "system"
            && let Some(t) = self.omarchy.as_ref().filter(|t| t.error.is_none())
        {
            return Theme::from_vars("system", &self.system_name(), t.dark, &t.vars);
        }
        if let Some(t) = Theme::built_in(id, system_dark) {
            return t;
        }
        match self.user.iter().find(|t| t.id == id && t.error.is_none()) {
            Some(t) => Theme::from_vars(&t.id, &t.name, t.dark, &t.vars),
            None => Theme::built_in("system", system_dark).expect("system theme"),
        }
    }
}

/// Whether the desktop uses a dark theme (Cinnamon's GTK theme name, then GNOME's colour scheme).
/// Whether the desktop wants animations (the web window's prefers-reduced-motion).
pub fn animations_enabled() -> bool {
    let out = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "enable-animations"]).output();
    out.map(|o| !String::from_utf8_lossy(&o.stdout).trim().eq_ignore_ascii_case("false")).unwrap_or(true)
}

pub fn desktop_is_dark() -> bool {
    let get = |schema: &str, key: &str| {
        std::process::Command::new("gsettings").args(["get", schema, key]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
    };
    if let Some(s) = get("org.cinnamon.desktop.interface", "gtk-theme").filter(|s| !s.trim().is_empty()) {
        return s.contains("dark");
    }
    if let Some(s) = get("org.gnome.desktop.interface", "color-scheme") {
        return s.contains("dark");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_themes() {
        let dark = Theme::built_in("system", true).unwrap();
        let light = Theme::built_in("system", false).unwrap();
        assert!(dark.dark && !light.dark);
        assert_eq!(light.id, "system");
        assert_eq!(hex(dark.accent), "#1f9ede");
        assert_eq!(Catalogue { user: vec![], omarchy: None }.names().len(), 11);
    }

    #[test]
    fn system_follows_omarchy() {
        let nord = crate::themes::UserTheme {
            id: "system".into(),
            name: "Nord".into(),
            file: String::new(),
            dark: true,
            vars: vec![("--bg-pane".into(), "#2e3440".into()), ("--accent".into(), "#81a1c1".into())],
            notes: vec![],
            error: None,
            credit: None,
        };
        let c = Catalogue { user: vec![], omarchy: Some(nord.clone()) };
        assert_eq!(c.names()[0], ("system".to_string(), "System (Omarchy: Nord)".to_string()));
        let t = c.theme("system", false);
        assert_eq!((t.name.as_str(), t.dark, hex(t.pane), hex(t.accent)), ("System (Omarchy: Nord)", true, "#2e3440".into(), "#81a1c1".into()));
        // Other themes are kept whatever the desktop uses.
        assert_eq!(c.theme("dracula", false).id, "dracula");
        // A theme Qommander can't read: System follows the desktop's light or dark, as elsewhere.
        let broken = Catalogue { user: vec![], omarchy: Some(crate::themes::UserTheme { error: Some("x".into()), ..nord }) };
        assert_eq!(hex(broken.theme("system", true).accent), "#1f9ede");
    }

    #[test]
    fn user_vars() {
        let t = Theme::from_vars("user:x", "X", true, &[("--accent".into(), "#ff0000".into()), ("--fc-red".into(), "#00ff00".into())]);
        assert_eq!(t.accent, Color32::from_rgb(255, 0, 0));
        assert_eq!(t.file_color("red"), Some(Color32::from_rgb(0, 255, 0)));
        assert_eq!(t.vars()["--accent"], "#ff0000");
    }
}
