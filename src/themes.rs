// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Colour themes of the user's own, from ~/.config/qommander/themes:
//!
//! - `*.toml`: Qommander's format (`docs/user-guide.typ`, "Your own themes"). Only `text`,
//!   `accent` and `panel` or `background` are needed; the rest is mixed from those.
//! - `*.conf`: a kitty terminal theme as it is (background, foreground, color0–15).
//!
//! The page gets each theme as CSS variables, the same ones the built-in themes set in
//! style.css. Colours a theme leaves out are mixed by the rules the built-in kitty themes were
//! made by, and lifted until text on them is readable; colours it sets are kept as they are,
//! with a note when text in them is hard to read. The folder is watched, so a saved file shows
//! at once.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use crate::bus::{AppHandle, Emitter, Manager};

/// The theme's keys, and the CSS variables they set.
const KEYS: [(&str, &str); 14] = [
    ("background", "--bg"),
    ("panel", "--bg-pane"),
    ("alt_row", "--bg-alt"),
    ("raised", "--bg-elev"),
    ("hover", "--hover"),
    ("border", "--border"),
    ("text", "--text"),
    ("muted", "--muted"),
    ("accent", "--accent"),
    ("on_accent", "--on-accent"),
    ("ok", "--ok"),
    ("danger", "--danger"),
    ("selected", "--selected"),
    ("link", "--link"),
];
/// The palette for file colours and syntax colours: `[palette]` red = … sets `--fc-red`.
const PALETTE: [&str; 7] = ["red", "orange", "green", "cyan", "blue", "purple", "pink"];
/// The system theme's palettes, for a theme that has none (dark, light).
const PALETTE_DARK: [u32; 7] = [0xf0707a, 0xf58c5a, 0x8fcf6e, 0x5ac8d8, 0x6aaaf0, 0xb48ef0, 0xe47ae0];
const PALETTE_LIGHT: [u32; 7] = [0xc4262e, 0x8a6100, 0x2f7d1f, 0x0a7480, 0x1d63c4, 0x7a3fc4, 0xb0207f];

#[derive(Clone, Copy, PartialEq, Debug)]
struct Rgb(f64, f64, f64);

impl Rgb {
    fn hex(v: u32) -> Rgb {
        Rgb(((v >> 16) & 255) as f64, ((v >> 8) & 255) as f64, (v & 255) as f64)
    }

    /// #rgb or #rrggbb.
    fn parse(s: &str) -> Option<Rgb> {
        let h = s.trim().strip_prefix('#')?;
        if !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        match h.len() {
            3 => {
                let v = u32::from_str_radix(h, 16).ok()?;
                let d = |n: u32| ((v >> n) & 15) as f64 * 17.0;
                Some(Rgb(d(8), d(4), d(0)))
            }
            6 => Some(Rgb::hex(u32::from_str_radix(h, 16).ok()?)),
            _ => None,
        }
    }

    fn css(self) -> String {
        let c = |v: f64| v.round().clamp(0.0, 255.0) as u8;
        format!("#{:02x}{:02x}{:02x}", c(self.0), c(self.1), c(self.2))
    }

    /// `t` of the way towards `o`.
    fn mix(self, o: Rgb, t: f64) -> Rgb {
        Rgb(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t)
    }

    /// WCAG relative luminance.
    fn luminance(self) -> f64 {
        let ch = |v: f64| {
            let v = v / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(self.0) + 0.7152 * ch(self.1) + 0.0722 * ch(self.2)
    }

    fn contrast(self, o: Rgb) -> f64 {
        let (a, b) = (self.luminance(), o.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

const BLACK: Rgb = Rgb(0.0, 0.0, 0.0);
const WHITE: Rgb = Rgb(255.0, 255.0, 255.0);

/// A theme as the page uses it.
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UserTheme {
    /// `user:<file name without extension>`
    pub id: String,
    pub name: String,
    pub file: String,
    pub dark: bool,
    /// CSS variable and colour.
    pub vars: Vec<(String, String)>,
    /// Readability notes about colours the theme sets.
    pub notes: Vec<String>,
    /// Why the file can't be used; then `vars` is empty.
    pub error: Option<String>,
    /// For a theme that comes with Qommander: who made it and its licence (`file` is empty).
    pub credit: Option<String>,
}

/// Themes that come with Qommander: kitty theme files from kitty-themes, kept as they are
/// (their headers name author and licence; see THIRD-PARTY-NOTICES.md). File stem, name, text.
const BUNDLED: &[(&str, &str, &str)] = &[
    ("adwaita_light", "Adwaita Light", include_str!("../resources/themes/adwaita_light.conf")),
    ("Alabaster", "Alabaster", include_str!("../resources/themes/Alabaster.conf")),
    ("Carbonfox", "Carbonfox", include_str!("../resources/themes/Carbonfox.conf")),
    ("Catppuccin-Frappe", "Catppuccin Frappé", include_str!("../resources/themes/Catppuccin-Frappe.conf")),
    ("Catppuccin-Macchiato", "Catppuccin Macchiato", include_str!("../resources/themes/Catppuccin-Macchiato.conf")),
    ("Cobalt2", "Cobalt2", include_str!("../resources/themes/Cobalt2.conf")),
    ("Dawnfox", "Dawnfox", include_str!("../resources/themes/Dawnfox.conf")),
    ("Dayfox", "Dayfox", include_str!("../resources/themes/Dayfox.conf")),
    ("Doom_One", "Doom One", include_str!("../resources/themes/Doom_One.conf")),
    ("everforest_light_medium", "Everforest Light", include_str!("../resources/themes/everforest_light_medium.conf")),
    ("flexoki_dark", "Flexoki Dark", include_str!("../resources/themes/flexoki_dark.conf")),
    ("flexoki_light", "Flexoki Light", include_str!("../resources/themes/flexoki_light.conf")),
    ("GitHub_Dark", "GitHub Dark", include_str!("../resources/themes/GitHub_Dark.conf")),
    ("GitHub_Dark_Dimmed", "GitHub Dark Dimmed", include_str!("../resources/themes/GitHub_Dark_Dimmed.conf")),
    ("GitHub_Light", "GitHub Light", include_str!("../resources/themes/GitHub_Light.conf")),
    ("gruvbox-dark-hard", "Gruvbox Dark Hard", include_str!("../resources/themes/gruvbox-dark-hard.conf")),
    ("gruvbox-light", "Gruvbox Light", include_str!("../resources/themes/gruvbox-light.conf")),
    ("GruvboxMaterialDarkMedium", "Gruvbox Material Dark", include_str!("../resources/themes/GruvboxMaterialDarkMedium.conf")),
    ("GruvboxMaterialLightMedium", "Gruvbox Material Light", include_str!("../resources/themes/GruvboxMaterialLightMedium.conf")),
    ("kanagawa_dragon", "Kanagawa Dragon", include_str!("../resources/themes/kanagawa_dragon.conf")),
    ("kanagawa_light", "Kanagawa Lotus", include_str!("../resources/themes/kanagawa_light.conf")),
    ("Modus_Operandi", "Modus Operandi", include_str!("../resources/themes/Modus_Operandi.conf")),
    ("Modus_Vivendi", "Modus Vivendi", include_str!("../resources/themes/Modus_Vivendi.conf")),
    ("night_owl", "Night Owl", include_str!("../resources/themes/night_owl.conf")),
    ("Nightfox", "Nightfox", include_str!("../resources/themes/Nightfox.conf")),
    ("OneHalfLight", "One Half Light", include_str!("../resources/themes/OneHalfLight.conf")),
    ("PaperColor_light", "PaperColor Light", include_str!("../resources/themes/PaperColor_light.conf")),
    ("Solarized_Light", "Solarized Light", include_str!("../resources/themes/Solarized_Light.conf")),
    ("tokyo_night_day", "Tokyo Night Day", include_str!("../resources/themes/tokyo_night_day.conf")),
    ("tokyo_night_moon", "Tokyo Night Moon", include_str!("../resources/themes/tokyo_night_moon.conf")),
    ("tokyo_night_storm", "Tokyo Night Storm", include_str!("../resources/themes/tokyo_night_storm.conf")),
    ("VSCode_Dark", "VS Code Dark", include_str!("../resources/themes/VSCode_Dark.conf")),
];

/// A `## key: value` line of a kitty theme's header.
fn kitty_header(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.strip_prefix("##")?.split_once(':')?;
        (k.trim().eq_ignore_ascii_case(key) && !v.trim().is_empty()).then(|| v.trim().to_string())
    })
}

fn bundled(stem: &str, name: &str, text: &str) -> UserTheme {
    let mut theme = UserTheme {
        id: format!("kitty:{stem}"),
        name: name.to_string(),
        file: String::new(),
        dark: true,
        vars: Vec::new(),
        notes: Vec::new(),
        error: None,
        credit: Some(
            [kitty_header(text, "author").map(|a| format!("By {a}")), kitty_header(text, "license").map(|l| format!("{l} licence"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
        ),
    };
    match from_kitty(text).and_then(|(_, given)| complete(&given, None, true)) {
        Ok((dark, vars, notes)) => (theme.dark, theme.vars, theme.notes) = (dark, vars, notes),
        Err(e) => theme.error = Some(e),
    }
    theme
}

/// The themes that come with Qommander, read once.
fn bundled_themes() -> &'static [UserTheme] {
    static LIST: std::sync::OnceLock<Vec<UserTheme>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| BUNDLED.iter().map(|(stem, name, text)| bundled(stem, name, text)).collect())
}

/// The colours a file gives: by key, and whether the file set it (else it was derived and may
/// be lifted for readability). Palette keys are `palette.red` and so on.
type Given = HashMap<String, Rgb>;

fn themes_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| crate::fsops::expand("~/.config")).join("qommander/themes")
}

/// Fills in a theme from the colours given. `lift_given` (kitty themes) lets given colours be
/// lifted too, as the built-in kitty themes were.
/// A finished theme: dark or not, its CSS variables, and the readability notes.
type Completed = (bool, Vec<(String, String)>, Vec<String>);

fn complete(given: &Given, dark: Option<bool>, lift_given: bool) -> Result<Completed, String> {
    let get = |k: &str| given.get(k).copied();
    let text = get("text").ok_or("it needs a text colour (text = \"#rrggbb\")")?;
    let accent = get("accent").ok_or("it needs an accent colour (accent = \"#rrggbb\")")?;
    let (panel, background) = match (get("panel"), get("background")) {
        (Some(p), Some(b)) => (p, b),
        (Some(p), None) => (p, p.mix(BLACK, if p.luminance() < 0.18 { 0.2 } else { 0.07 })),
        (None, Some(b)) => (b.mix(text, 0.03), b),
        (None, None) => return Err("it needs a background or panel colour (panel = \"#rrggbb\")".into()),
    };
    let dark = dark.unwrap_or(panel.luminance() < 0.18);
    let mut c: Vec<(&str, Rgb, bool)> = Vec::new(); // key, colour, set by the file
    let put = |c: &mut Vec<(&str, Rgb, bool)>, k: &'static str, def: Rgb| {
        let g = get(k);
        c.push((k, g.unwrap_or(def), g.is_some() && !lift_given));
    };
    put(&mut c, "background", background);
    put(&mut c, "panel", panel);
    put(&mut c, "alt_row", panel.mix(text, 0.06));
    put(&mut c, "raised", panel.mix(text, 0.08));
    put(&mut c, "hover", panel.mix(text, 0.05));
    put(&mut c, "border", panel.mix(text, 0.16));
    put(&mut c, "text", text);
    put(&mut c, "muted", text.mix(panel, 0.35));
    put(&mut c, "accent", accent);
    let on_accent = [panel, text, BLACK, WHITE]
        .into_iter()
        .find(|o| o.contrast(accent) >= 4.5)
        .unwrap_or(if accent.contrast(BLACK) > accent.contrast(WHITE) { BLACK } else { WHITE });
    put(&mut c, "on_accent", on_accent);
    let base = if dark { PALETTE_DARK } else { PALETTE_LIGHT };
    let palette: Vec<Rgb> = PALETTE
        .iter()
        .zip(base)
        .map(|(k, d)| get(&format!("palette.{k}")).unwrap_or(Rgb::hex(d)))
        .collect();
    put(&mut c, "ok", palette[2]);
    put(&mut c, "danger", palette[0]);
    put(&mut c, "selected", Rgb::hex(if dark { 0xf3b54a } else { 0xa83a08 }));
    put(&mut c, "link", palette[3]);
    let mut pal: Vec<(String, Rgb, bool)> = PALETTE
        .iter()
        .zip(palette)
        .map(|(k, v)| (format!("palette.{k}"), v, given.contains_key(&format!("palette.{k}")) && !lift_given))
        .collect();

    // Readable on the panel, and the cursor row (the accent over the panel).
    let cursor_row = panel.mix(accent, 0.22);
    let mut notes = Vec::new();
    let mut check = |key: &str, colour: &mut Rgb, kept: bool, on: Rgb, on_name: &str, min: f64| {
        if colour.contrast(on) >= min {
            return;
        }
        if kept {
            notes.push(format!("{key} is hard to read on {on_name} (contrast {:.1}:1, {min}:1 or more is easier)", colour.contrast(on)));
            return;
        }
        // Towards whichever of black and white stands out more from what it is on.
        let to = if on.contrast(WHITE) > on.contrast(BLACK) { WHITE } else { BLACK };
        for i in 1..=20 {
            let lifted = colour.mix(to, i as f64 * 0.05);
            if lifted.contrast(on) >= min {
                *colour = lifted;
                return;
            }
        }
    };
    for (key, colour, kept) in c.iter_mut() {
        let min = match *key {
            "text" | "muted" | "selected" | "link" => 4.5,
            "accent" | "ok" | "danger" => 3.0,
            "on_accent" => {
                check(key, colour, *kept, accent, "the accent", 4.5);
                continue;
            }
            _ => continue,
        };
        check(key, colour, *kept, panel, "the panel", min);
        if matches!(*key, "text" | "selected") {
            check(key, colour, *kept, cursor_row, "the cursor row", 3.5);
        }
    }
    for (key, colour, kept) in pal.iter_mut() {
        check(key, colour, *kept, panel, "the panel", 4.5);
    }

    let mut vars: Vec<(String, String)> = c
        .iter()
        .map(|(k, v, _)| (KEYS.iter().find(|(n, _)| n == k).expect("key").1.to_string(), v.css()))
        .collect();
    vars.extend(pal.iter().map(|(k, v, _)| (format!("--fc-{}", &k["palette.".len()..]), v.css())));
    Ok((dark, vars, notes))
}

/// A theme in Qommander's TOML format.
fn from_toml(text: &str) -> Result<(String, Option<bool>, Given), String> {
    let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
    let mut given = Given::new();
    let mut name = String::new();
    let mut dark = None;
    let colour = |k: &str, v: &toml::Value| -> Result<Rgb, String> {
        v.as_str().and_then(Rgb::parse).ok_or_else(|| format!("{k} should be a colour such as \"#1e2227\""))
    };
    for (k, v) in &doc {
        match k.as_str() {
            "name" => name = v.as_str().ok_or("name should be text in quotes")?.to_string(),
            "dark" => dark = Some(v.as_bool().ok_or("dark should be true or false")?),
            "palette" => {
                let t = v.as_table().ok_or("palette should be a [palette] section")?;
                for (pk, pv) in t {
                    if !PALETTE.contains(&pk.as_str()) {
                        return Err(format!("the palette has no colour {pk} (it has {})", PALETTE.join(", ")));
                    }
                    given.insert(format!("palette.{pk}"), colour(pk, pv)?);
                }
            }
            _ if KEYS.iter().any(|(n, _)| n == k) => {
                given.insert(k.clone(), colour(k, v)?);
            }
            _ => return Err(format!("unknown key {k}")),
        }
    }
    Ok((name, dark, given))
}

/// A kitty terminal theme: `background #1a1b26`, `color4 #7aa2f7`, `## name: Tokyo Night`.
fn from_kitty(text: &str) -> Result<(String, Given), String> {
    let mut name = String::new();
    let mut k: HashMap<&str, Rgb> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(n) = line.strip_prefix("## name:") {
            name = n.trim().to_string();
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(key), Some(value)) = (parts.next(), parts.next())
            && let Some(c) = Rgb::parse(value)
        {
            k.insert(key, c);
        }
    }
    let need = |key: &str| k.get(key).copied().ok_or(format!("the kitty theme has no {key} colour"));
    let (bg, fg) = (need("background")?, need("foreground")?);
    let ansi = |n: u8, fallback: u32| k.get(format!("color{n}").as_str()).copied().unwrap_or(Rgb::hex(fallback));
    let (red, green, yellow, blue, magenta, cyan) =
        (ansi(1, 0xcc6666), ansi(2, 0x8fcf6e), ansi(3, 0xe0af68), ansi(4, 0x6aaaf0), ansi(5, 0xb48ef0), ansi(6, 0x5ac8d8));
    let bright_magenta = ansi(13, 0xe47ae0);
    let pink = if bright_magenta == magenta { magenta.mix(red, 0.4) } else { bright_magenta };
    let mut given = Given::new();
    for (key, c) in [
        ("panel", bg),
        ("text", fg),
        ("accent", blue),
        ("selected", yellow),
        ("link", cyan),
        ("ok", green),
        ("danger", red),
        ("palette.red", red),
        ("palette.orange", red.mix(yellow, 0.5)),
        ("palette.green", green),
        ("palette.cyan", cyan),
        ("palette.blue", blue),
        ("palette.purple", magenta),
        ("palette.pink", pink),
    ] {
        given.insert(key.to_string(), c);
    }
    Ok((name, given))
}

fn load(path: &Path) -> Option<UserTheme> {
    let ext = path.extension()?.to_str()?;
    if ext != "toml" && ext != "conf" {
        return None;
    }
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let mut theme = UserTheme {
        id: format!("user:{stem}"),
        name: stem.replace(['_', '-'], " "),
        file: path.to_string_lossy().into_owned(),
        dark: true,
        vars: Vec::new(),
        notes: Vec::new(),
        error: None,
        credit: None,
    };
    let result = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| {
        let (name, dark, given, kitty) = if ext == "toml" {
            let (n, d, g) = from_toml(&text)?;
            (n, d, g, false)
        } else {
            let (n, g) = from_kitty(&text)?;
            (n, None, g, true)
        };
        if !name.trim().is_empty() {
            theme.name = name.trim().to_string();
        }
        complete(&given, dark, kitty)
    });
    match result {
        Ok((dark, vars, notes)) => (theme.dark, theme.vars, theme.notes) = (dark, vars, notes),
        Err(e) => theme.error = Some(e),
    }
    Some(theme)
}

/// The themes that come with Qommander (in `BUNDLED`'s order, by name), then the user's, by name.
pub fn user_themes() -> Vec<UserTheme> {
    let mut list: Vec<UserTheme> = std::fs::read_dir(themes_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| load(&e.path()))
        .collect();
    list.sort_by_key(|t| t.name.to_lowercase());
    bundled_themes().iter().cloned().chain(list).collect()
}

/// Where Omarchy keeps the desktop's current theme: `theme/`, `theme.name`, `theme.generation`.
fn omarchy_dir() -> PathBuf {
    dirs::state_dir().unwrap_or_else(|| crate::fsops::expand("~/.local/state")).join("omarchy/current")
}

/// An Omarchy theme's `colors.toml`: `mode`, `accent`, `background`, `dark_background`,
/// `foreground` and the terminal colours. Its other shades are left out, as themes use them
/// differently (in some light themes `lighter_background` is darker than `background`).
fn from_omarchy(text: &str) -> Result<(Option<bool>, Given), String> {
    let doc: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
    let colour = |k: &str| doc.get(k).and_then(|v| v.as_str()).and_then(Rgb::parse);
    let dark = doc.get("mode").and_then(|v| v.as_str()).map(|m| m != "light");
    let mut given = Given::new();
    for (key, from) in [
        ("panel", "background"),
        ("background", "dark_background"),
        ("text", "foreground"),
        ("accent", "accent"),
        ("selected", "yellow"),
        ("link", "cyan"),
        ("ok", "green"),
        ("danger", "red"),
        ("palette.red", "red"),
        ("palette.orange", "orange"),
        ("palette.green", "green"),
        ("palette.cyan", "cyan"),
        ("palette.blue", "blue"),
        ("palette.purple", "magenta"),
    ] {
        if let Some(c) = colour(from) {
            given.insert(key.to_string(), c);
        }
    }
    if !given.contains_key("palette.orange")
        && let (Some(r), Some(y)) = (colour("red"), colour("yellow"))
    {
        given.insert("palette.orange".into(), r.mix(y, 0.5));
    }
    match (colour("bright_magenta"), colour("magenta"), colour("red")) {
        (Some(b), Some(m), _) if b != m => given.insert("palette.pink".into(), b),
        (_, Some(m), Some(r)) => given.insert("palette.pink".into(), m.mix(r, 0.4)),
        _ => None,
    };
    if !given.contains_key("text") {
        return Err("its colors.toml has no foreground colour".into());
    }
    Ok((dark, given))
}

/// `tokyo-night` → `Tokyo Night`.
fn omarchy_name(slug: &str) -> String {
    slug.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Omarchy desktop's current theme, read from `dir` (see `omarchy_dir`): its `colors.toml`,
/// or its kitty theme when it has none. None when there is no such folder (not Omarchy).
fn omarchy_theme_in(dir: &Path) -> Option<UserTheme> {
    let theme_dir = dir.join("theme");
    if !theme_dir.is_dir() {
        return None;
    }
    let slug = std::fs::read_to_string(dir.join("theme.name")).unwrap_or_default();
    let mut theme = UserTheme {
        id: "system".into(),
        name: omarchy_name(slug.trim()),
        file: theme_dir.to_string_lossy().into_owned(),
        dark: true,
        vars: Vec::new(),
        notes: Vec::new(),
        error: None,
        credit: None,
    };
    let colors = std::fs::read_to_string(theme_dir.join("colors.toml"));
    let result = match colors {
        Ok(text) => from_omarchy(&text).and_then(|(dark, given)| complete(&given, dark, true)),
        Err(_) => std::fs::read_to_string(theme_dir.join("kitty.conf"))
            .map_err(|_| "the theme has neither colors.toml nor kitty.conf".to_string())
            .and_then(|text| from_kitty(&text))
            .and_then(|(_, given)| complete(&given, None, true)),
    };
    match result {
        Ok((dark, vars, notes)) => (theme.dark, theme.vars, theme.notes) = (dark, vars, notes),
        Err(e) => theme.error = Some(e),
    }
    Some(theme)
}

/// The Omarchy desktop's current theme, which the System theme follows; None elsewhere.
pub fn omarchy_theme() -> Option<UserTheme> {
    omarchy_theme_in(&omarchy_dir())
}

/// Whether this is the Omarchy desktop: then monospace text uses its font (`fc-match monospace`).
pub fn is_omarchy() -> bool {
    omarchy_dir().join("theme").is_dir()
}

/// The fontconfig file `omarchy-font-set` writes the desktop's monospace font to.
fn omarchy_fonts_conf() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| crate::fsops::expand("~/.config")).join("fontconfig/fonts.conf")
}

/// Opens the themes folder in the file manager of the desktop, making it first.
pub fn open_themes_folder() -> Result<String, String> {
    let dir = themes_dir();
    std::fs::create_dir_all(&dir).map_err(crate::fsops::err)?;
    Ok(dir.to_string_lossy().into_owned())
}

/// Writes the colours shown now as a theme file, `name`.toml (made unique), and returns its id.
pub fn save_theme(name: String, dark: bool, vars: HashMap<String, String>) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the theme a name.".into());
    }
    let dir = themes_dir();
    std::fs::create_dir_all(&dir).map_err(crate::fsops::err)?;
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() { "theme".to_string() } else { slug };
    let mut path = dir.join(format!("{slug}.toml"));
    for n in 2.. {
        if !path.exists() {
            break;
        }
        path = dir.join(format!("{slug}-{n}.toml"));
    }
    std::fs::write(&path, theme_text(name, dark, &vars)).map_err(crate::fsops::err)?;
    Ok(format!("user:{}", path.file_stem().unwrap_or_default().to_string_lossy()))
}

/// A theme file with the colours given by CSS variable, each with a word on what it colours.
fn theme_text(name: &str, dark: bool, vars: &HashMap<String, String>) -> String {
    let colour = |var: &str| vars.get(var).and_then(|v| Rgb::parse(v)).map(Rgb::css);
    let what = [
        "behind the panels and bars",
        "the file lists",
        "every other row, headers",
        "menus, dialogs, buttons",
        "under the mouse",
        "lines between parts",
        "names and text",
        "sizes, dates, hints",
        "cursor, buttons, focus",
        "text on the accent",
        "done, verified",
        "errors, deleting",
        "selected files",
        "symlinks",
    ];
    let mut out = format!(
        "# A Qommander theme. Change a colour and save: Qommander shows it at once.\n\
         # Leave a colour out and it is mixed from text, accent and panel.\n\
         name = {:?}\ndark = {dark}\n\n",
        name
    );
    for ((key, var), what) in KEYS.iter().zip(what) {
        if let Some(c) = colour(var) {
            out.push_str(&format!("{key:<11}= \"{c}\"   # {what}\n"));
        }
    }
    out.push_str("\n[palette]   # file colours and syntax colours\n");
    for k in PALETTE {
        if let Some(c) = colour(&format!("--fc-{k}")) {
            out.push_str(&format!("{k:<7}= \"{c}\"\n"));
        }
    }
    out
}

/// Keeps the watcher of the themes folder alive.
#[derive(Default)]
pub struct ThemeWatch(std::sync::Mutex<Option<notify::RecommendedWatcher>>);

/// Watches the themes folder (made if missing), and on Omarchy the desktop's theme and font, and
/// tells the page when a theme or the font changes. Omarchy writes `theme.generation` once a new
/// theme is in place, and the font to fontconfig's `fonts.conf`.
pub fn watch(app: &AppHandle) {
    use notify::{RecursiveMode, Watcher};
    let dir = themes_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let handle = app.clone();
    let themes = dir.clone();
    let fonts_conf = omarchy_fonts_conf();
    let font_file = fonts_conf.clone();
    let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(e) = res else { return };
        if e.kind.is_access() {
            return;
        }
        let ours = |p: &PathBuf| p.starts_with(&themes) || p.file_name().is_some_and(|n| n == "theme.generation");
        if e.paths.iter().any(ours) {
            let _ = handle.emit("themes-changed", ());
        }
        if e.paths.contains(&font_file) {
            let _ = handle.emit("fonts-changed", ());
        }
    }) else {
        return;
    };
    let omarchy = omarchy_dir();
    if omarchy.is_dir() {
        let _ = watcher.watch(&omarchy, RecursiveMode::NonRecursive);
        // The folder, as the file is written anew; made if missing, as omarchy-font-set does.
        if let Some(fontconfig) = fonts_conf.parent()
            && std::fs::create_dir_all(fontconfig).is_ok()
        {
            let _ = watcher.watch(fontconfig, RecursiveMode::NonRecursive);
        }
    }
    if watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok()
        && let Some(state) = app.try_state::<ThemeWatch>()
        && let Ok(mut slot) = state.0.lock()
    {
        *slot = Some(watcher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var<'a>(vars: &'a [(String, String)], name: &str) -> &'a str {
        &vars.iter().find(|(k, _)| k == name).unwrap_or_else(|| panic!("{name}")).1
    }

    #[test]
    fn a_few_colours_make_a_theme() {
        let (_, dark, given) = from_toml("text = \"#eceff4\"\naccent = \"#88c0d0\"\npanel = \"#3b4252\"\n").unwrap();
        let (dark, vars, notes) = complete(&given, dark, false).unwrap();
        assert!(dark);
        assert_eq!(vars.len(), 14 + 7);
        assert_eq!(var(&vars, "--bg-pane"), "#3b4252");
        assert_eq!(var(&vars, "--text"), "#eceff4");
        assert!(notes.is_empty(), "{notes:?}");
        // Every derived text colour is readable on the panel.
        let panel = Rgb::parse("#3b4252").unwrap();
        for v in ["--muted", "--selected", "--link", "--fc-red", "--fc-purple"] {
            assert!(Rgb::parse(var(&vars, v)).unwrap().contrast(panel) >= 4.5, "{v} {}", var(&vars, v));
        }
    }

    #[test]
    fn colours_set_are_kept_with_a_note() {
        let (_, dark, given) = from_toml("text = \"#555\"\naccent = \"#88c0d0\"\npanel = \"#444444\"\n[palette]\nred = \"#500\"\n").unwrap();
        let (_, vars, notes) = complete(&given, dark, false).unwrap();
        assert_eq!(var(&vars, "--text"), "#555555");
        assert_eq!(var(&vars, "--fc-red"), "#550000");
        assert!(notes.iter().any(|n| n.starts_with("text is hard to read on the panel")), "{notes:?}");
        assert!(notes.iter().any(|n| n.starts_with("palette.red is hard to read")), "{notes:?}");
    }

    #[test]
    fn mistakes_are_explained() {
        let err = |t: &str| from_toml(t).and_then(|(_, d, g)| complete(&g, d, false).map(|_| ())).unwrap_err();
        assert_eq!(err("text = \"#fff\"\npanel = \"#000\"\n"), "it needs an accent colour (accent = \"#rrggbb\")");
        assert_eq!(err("text = \"white\"\n"), "text should be a colour such as \"#1e2227\"");
        assert_eq!(err("txt = \"#fff\"\n"), "unknown key txt");
        assert!(err("text = \n").contains("string"), "{}", err("text = \n"));
    }

    #[test]
    fn light_themes_are_light() {
        let (_, dark, given) = from_toml("text = \"#1f2328\"\naccent = \"#1675aa\"\npanel = \"#ffffff\"\n").unwrap();
        let (dark, vars, _) = complete(&given, dark, false).unwrap();
        assert!(!dark);
        assert_eq!(var(&vars, "--fc-red"), "#c4262e");
        assert_eq!(var(&vars, "--on-accent"), "#ffffff");
    }

    /// The Tokyo Night kitty theme, as the built-in one was made from.
    #[test]
    fn kitty_themes() {
        let conf = "## name: Tokyo Night\nbackground #1a1b26\nforeground #c0caf5\ncolor1 #f7768e\ncolor2 #9ece6a\n\
                    color3 #e0af68\ncolor4 #7aa2f7\ncolor5 #bb9af7\ncolor6 #7dcfff\ncolor13 #bb9af7\n";
        let (name, given) = from_kitty(conf).unwrap();
        assert_eq!(name, "Tokyo Night");
        let (dark, vars, notes) = complete(&given, None, true).unwrap();
        assert!(dark && notes.is_empty());
        assert_eq!(var(&vars, "--bg-pane"), "#1a1b26");
        assert_eq!(var(&vars, "--accent"), "#7aa2f7");
        assert_eq!(var(&vars, "--selected"), "#e0af68");
        assert_eq!(from_kitty("foreground #fff\n").unwrap_err(), "the kitty theme has no background colour");
    }

    #[test]
    fn saved_themes_load_again() {
        let dir = std::env::temp_dir().join(format!("qommander-theme-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.toml");
        let mut vars = HashMap::new();
        for (k, v) in [("--bg-pane", "#202020"), ("--text", "#e0e0e0"), ("--accent", "#3399ff"), ("--fc-red", "#ff6060")] {
            vars.insert(k.to_string(), v.to_string());
        }
        let text = theme_text("T", true, &vars);
        std::fs::write(&path, text).unwrap();
        let t = load(&path).unwrap();
        assert_eq!((t.id.as_str(), t.name.as_str(), t.error.as_deref()), ("user:t", "T", None));
        assert_eq!(var(&t.vars, "--fc-red"), "#ff6060");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Omarchy's Nord, as `~/.local/state/omarchy/current/theme/colors.toml` has it.
    const NORD: &str = "mode = \"dark\"\naccent = \"#81a1c1\"\nselection = \"#434c5e\"\nmuted = \"#4c566a\"\n\
        background = \"#2e3440\"\ndark_background = \"#222730\"\nlighter_background = \"#3b4252\"\n\
        foreground = \"#d8dee9\"\nlight_foreground = \"#adb5c4\"\nred = \"#bf616a\"\nyellow = \"#ebcb8b\"\n\
        orange = \"#d5967a\"\ngreen = \"#a3be8c\"\ncyan = \"#88c0d0\"\nblue = \"#81a1c1\"\nmagenta = \"#b48ead\"\n\
        bright_magenta = \"#b48ead\"\n";

    #[test]
    fn omarchy_colours() {
        let (dark, given) = from_omarchy(NORD).unwrap();
        let (dark, vars, _) = complete(&given, dark, true).unwrap();
        assert!(dark);
        assert_eq!(var(&vars, "--bg-pane"), "#2e3440");
        assert_eq!(var(&vars, "--bg"), "#222730");
        assert_eq!(var(&vars, "--text"), "#d8dee9");
        assert_eq!(var(&vars, "--accent"), "#81a1c1");
        assert_eq!(var(&vars, "--selected"), "#ebcb8b");
        assert_eq!(var(&vars, "--fc-orange"), "#d5967a");
        // The same magenta twice: pink is mixed from it and red, and lifted to be readable.
        let pink = Rgb::parse(var(&vars, "--fc-pink")).unwrap();
        assert_ne!(pink, Rgb::parse(var(&vars, "--fc-purple")).unwrap());
        assert!(pink.contrast(Rgb::parse("#2e3440").unwrap()) >= 4.5);

        // Omarchy's "white": light, no orange, a grey accent that is lifted to be readable.
        let white = "mode = \"light\"\naccent = \"#6e6e6e\"\nbackground = \"#ffffff\"\ndark_background = \"#f5f5f5\"\n\
                     foreground = \"#000000\"\nred = \"#2a2a2a\"\nyellow = \"#c0c0c0\"\ngreen = \"#6e6e6e\"\n";
        let (dark, given) = from_omarchy(white).unwrap();
        assert_eq!(dark, Some(false));
        let (dark, vars, notes) = complete(&given, dark, true).unwrap();
        assert!(!dark && notes.is_empty());
        assert!(given.contains_key("palette.orange"));
        let panel = Rgb::parse(var(&vars, "--bg-pane")).unwrap();
        assert!(Rgb::parse(var(&vars, "--selected")).unwrap().contrast(panel) >= 4.5);

        assert_eq!(from_omarchy("background = \"#000000\"\n").unwrap_err(), "its colors.toml has no foreground colour");
        assert_eq!(omarchy_name("tokyo-night"), "Tokyo Night");
        assert_eq!(omarchy_name("catppuccin-latte"), "Catppuccin Latte");
    }

    #[test]
    fn omarchy_current_theme() {
        let dir = std::env::temp_dir().join(format!("qommander-omarchy-test-{}", std::process::id()));
        assert!(omarchy_theme_in(&dir).is_none(), "no folder, not Omarchy");
        std::fs::create_dir_all(dir.join("theme")).unwrap();
        std::fs::write(dir.join("theme.name"), "nord\n").unwrap();
        std::fs::write(dir.join("theme/colors.toml"), NORD).unwrap();
        let t = omarchy_theme_in(&dir).unwrap();
        assert_eq!((t.id.as_str(), t.name.as_str(), t.error.as_deref(), t.dark), ("system", "Nord", None, true));
        assert_eq!(var(&t.vars, "--bg-pane"), "#2e3440");

        // A theme without colors.toml: its kitty theme.
        std::fs::remove_file(dir.join("theme/colors.toml")).unwrap();
        std::fs::write(dir.join("theme/kitty.conf"), "background #fafafa\nforeground #383a42\ncolor4 #4078f2\n").unwrap();
        let t = omarchy_theme_in(&dir).unwrap();
        assert_eq!((t.error.as_deref(), t.dark), (None, false));
        assert_eq!(var(&t.vars, "--bg-pane"), "#fafafa");

        std::fs::remove_file(dir.join("theme/kitty.conf")).unwrap();
        assert_eq!(omarchy_theme_in(&dir).unwrap().error.as_deref(), Some("the theme has neither colors.toml nor kitty.conf"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bundled_themes_are_readable_and_credited() {
        assert_eq!(bundled_themes().len(), 32);
        for t in bundled_themes() {
            assert_eq!(t.error, None, "{}", t.name);
            let credit = t.credit.as_deref().unwrap_or_default();
            assert!(credit.starts_with("By ") && credit.contains("licence"), "{}: {credit}", t.name);
            let c = |k: &str| Rgb::parse(var(&t.vars, k)).unwrap();
            assert!(c("--text").contrast(c("--bg-pane")) >= 4.5, "{}", t.name);
            assert!(c("--on-accent").contrast(c("--accent")) >= 4.5, "{}", t.name);
        }
        let light = bundled_themes().iter().filter(|t| !t.dark).count();
        assert!((12..=16).contains(&light), "{light} light");
    }
}
