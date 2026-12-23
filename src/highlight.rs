// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Syntax colours for text previews in quick view and F3.
//!
//! The syntax definitions are the bat collection that two-face bundles for syntect.
//! The scopes are sorted into a few kinds (keyword, string, comment …) by rules like those
//! of an editor theme; each run of text gets a short class (`hl-k`), and the stylesheet colours
//! those from the app theme's palette, so the code follows the theme.
//! The definitions' licences are in licenses/syntaxes.md (licenses/generate.sh).
//! Qommander adds its own (resources/syntaxes: Abaqus input files) and any `*.sublime-syntax`
//! in ~/.config/qommander/syntaxes; a later one wins an extension both claim.

use std::str::FromStr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use syntect::highlighting::{Color, FontStyle, HighlightIterator, HighlightState, Highlighter, ScopeSelectors, StyleModifier, Theme, ThemeItem};
use syntect::parsing::{ParseState, ScopeStack, SyntaxDefinition, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// Only this much of a file is coloured; the rest is shown plain.
const LIMIT: usize = 1 << 20;
/// A line longer than this (minified code) ends the colouring: one line can't be cut short.
const LONG_LINE: usize = 16 << 10;
/// Colouring stops after this long, so a slow grammar never holds up the preview.
const BUDGET: Duration = Duration::from_millis(500);

/// The colour classes, `hl-<letter>` in the stylesheet. A theme's colour stands for its index here.
const CLASSES: [&str; 10] = ["", "c", "k", "s", "n", "e", "f", "t", "r", "a"];

/// Which scopes get which class, like the rules of an editor theme; the most specific match wins.
const RULES: &[(usize, &str)] = &[
    (2, "keyword, storage"),
    (3, "string, markup.inserted, markup.raw"),
    (4, "constant, variable.other.constant, support.constant"),
    (5, "constant.character.escape, string.regexp, constant.other.placeholder"),
    (6, "entity.name.function, support.function, variable.function, meta.mapping.key string, \
         support.type.property-name, entity.name.tag.yaml, entity.name.label, markup.underline.link"),
    (7, "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, entity.name.trait, \
         entity.name.union, entity.other.inherited-class, support.type, support.class, \
         storage.type.numeric, storage.type.primitive, keyword.operator, punctuation.accessor, \
         entity.name.abaqus"),
    (8, "entity.name.tag, markup.deleted, invalid, variable.language, entity.name.section, markup.heading"),
    (9, "entity.other.attribute-name, variable.parameter, meta.annotation, entity.name.decorator, \
         meta.decorator, support.macro, support.other.macro, entity.name.macro, keyword.other.directive, \
         storage.modifier.lifetime"),
    (1, "comment"),
];

fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        let item = |scope: &str, style| ThemeItem { scope: ScopeSelectors::from_str(scope).expect("rule"), style };
        let mut scopes: Vec<ThemeItem> = RULES
            .iter()
            .map(|&(class, scope)| {
                let foreground = Some(Color { r: class as u8, g: 0, b: 0, a: 0xff });
                item(scope, StyleModifier { foreground, ..Default::default() })
            })
            .collect();
        scopes.push(item("markup.bold", StyleModifier { font_style: Some(FontStyle::BOLD), ..Default::default() }));
        scopes.push(item("markup.italic", StyleModifier { font_style: Some(FontStyle::ITALIC), ..Default::default() }));
        let mut theme = Theme { scopes, ..Default::default() };
        theme.settings.foreground = Some(Color { r: 0, g: 0, b: 0, a: 0xff });
        theme
    })
}

/// The classes of a run of text: its colour, and bold or italic for markup.
fn classes(style: syntect::highlighting::Style) -> String {
    let mut out = String::new();
    let class = CLASSES.get(style.foreground.r as usize).copied().unwrap_or("");
    for (on, name) in [
        (!class.is_empty(), class),
        (style.font_style.contains(FontStyle::BOLD), "b"),
        (style.font_style.contains(FontStyle::ITALIC), "i"),
    ] {
        if on {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(name);
        }
    }
    out
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(|| {
        let mut builder = two_face::syntax::extra_newlines().into_builder();
        let ours = [include_str!("../resources/syntaxes/Abaqus.sublime-syntax")];
        for text in ours {
            builder.add(SyntaxDefinition::load_from_str(text, true, None).expect("bundled syntax"));
        }
        for (path, text) in user_syntaxes() {
            match SyntaxDefinition::load_from_str(&text, true, None) {
                Ok(def) => builder.add(def),
                Err(e) => eprintln!("qommander: skipping syntax {}: {e}", path.display()),
            }
        }
        builder.build()
    })
}

/// The user's own syntax definitions, in name order.
fn user_syntaxes() -> Vec<(std::path::PathBuf, String)> {
    let dir = dirs::config_dir().unwrap_or_else(|| crate::fsops::expand("~/.config")).join("qommander/syntaxes");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sublime-syntax"))
        .collect();
    paths.sort();
    paths.into_iter().filter_map(|p| std::fs::read_to_string(&p).ok().map(|t| (p, t))).collect()
}

/// Whether a file starts like an Abaqus deck: its first line that isn't blank begins with *.
fn looks_like_abaqus(text: &str) -> bool {
    text.lines().find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim_start().starts_with('*'))
}

/// Loads the syntax definitions in the background, so the first preview doesn't wait for them.
pub fn warm_up() {
    std::thread::spawn(|| {
        syntaxes();
    });
}

/// Names whose type neither their extension nor their first line tells.
fn by_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "Cargo.lock" | "uv.lock" | "poetry.lock" | "Pipfile" => "TOML",
        "PKGBUILD" | "APKBUILD" | ".envrc" => "Bourne Again Shell (bash)",
        _ => return None,
    })
}

fn find<'a>(set: &'a SyntaxSet, name: &str, text: &str) -> Option<&'a SyntaxReference> {
    let ext = name.rsplit_once('.').map(|(_, e)| e);
    // .inc is an Abaqus include as well as an assembly one: the contents decide.
    if ext.is_some_and(|e| e.eq_ignore_ascii_case("inc")) && looks_like_abaqus(text) {
        return set.find_syntax_by_name("Abaqus");
    }
    by_name(name)
        .and_then(|s| set.find_syntax_by_name(s))
        // The whole name first: Makefile, Dockerfile, .bashrc, CMakeLists.txt.
        .or_else(|| set.find_syntax_by_extension(name))
        .or_else(|| ext.and_then(|e| set.find_syntax_by_extension(e)))
        // #!/usr/bin/env python, <?xml, and the like.
        .or_else(|| set.find_syntax_by_first_line(text))
        .filter(|s| s.name != "Plain Text")
}

/// A piece of a line, and the names of its colour and style ("" for plain text).
pub type Run = (String, String);

/// A coloured file: the language's name and its lines in runs.
pub struct Highlighted {
    pub syntax: String,
    pub lines: Vec<Vec<Run>>,
}

/// Adds `text` to the last line, to its last run when that is the same kind.
fn add(lines: &mut [Vec<Run>], text: &str, class: &str) {
    let Some(line) = lines.last_mut().filter(|_| !text.is_empty()) else { return };
    match line.last_mut() {
        Some(run) if run.1 == class => run.0.push_str(text),
        _ => line.push((text.to_string(), class.to_string())),
    }
}

/// Colours `text` from the file named `name`, or None when its language isn't known.
pub fn colour(name: &str, text: &str) -> Option<Highlighted> {
    // Windows line ends: the CR would end up in a run apart from its LF, and show.
    let text = &*if text.contains('\r') { std::borrow::Cow::Owned(text.replace("\r\n", "\n")) } else { std::borrow::Cow::Borrowed(text) };
    let set = syntaxes();
    let syntax = find(set, name, text)?;
    let highlighter = Highlighter::new(theme());
    let mut parse = ParseState::new(syntax);
    let mut state = HighlightState::new(&highlighter, ScopeStack::new());
    let mut lines = vec![Vec::new()];
    // The open run's kind: runs of the same kind (and the spaces between them) share one. It
    // ends with its line.
    let mut open = String::new();
    let start = Instant::now();
    let mut done = 0;
    for line in LinesWithEndings::from(text) {
        if done >= LIMIT || line.len() > LONG_LINE || start.elapsed() > BUDGET {
            break;
        }
        let Ok(ops) = parse.parse_line(line, set) else { break };
        for (style, run) in HighlightIterator::new(&mut state, &ops, line, &highlighter) {
            let want = classes(style);
            if want != open && !run.trim().is_empty() {
                open = want;
            }
            match run.strip_suffix('\n') {
                Some(body) => {
                    add(&mut lines, body, &open);
                    lines.push(Vec::new());
                    open.clear();
                }
                None => add(&mut lines, run, &open),
            }
        }
        done += line.len();
    }
    if done == 0 && !text.is_empty() {
        return None;
    }
    // What is past the limits stays plain.
    for (i, rest) in text[done..].split('\n').enumerate() {
        if i > 0 {
            lines.push(Vec::new());
        }
        add(&mut lines, rest, "");
    }
    if lines.len() > 1 && lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    Some(Highlighted { syntax: syntax.name.clone(), lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines written out with their runs marked, one line each.
    fn marked(h: &Highlighted) -> String {
        let run = |(text, class): &Run| {
            if class.is_empty() {
                return text.clone();
            }
            let class: Vec<String> = class.split(' ').map(|c| format!("hl-{c}")).collect();
            format!("<span class=\"{}\">{text}</span>", class.join(" "))
        };
        h.lines.iter().map(|l| l.iter().map(run).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn finds_languages() {
        let set = syntaxes();
        let name = |file: &str, text: &str| find(set, file, text).map(|s| s.name.as_str());
        assert_eq!(name("main.rs", ""), Some("Rust"));
        assert_eq!(name("app.py", ""), Some("Python"));
        assert_eq!(name("APP.PY", ""), Some("Python"));
        assert_eq!(name("Cargo.toml", ""), Some("TOML"));
        assert_eq!(name("Cargo.lock", ""), Some("TOML"));
        assert_eq!(name("Makefile", ""), Some("Makefile"));
        assert_eq!(name("PKGBUILD", ""), Some("Bourne Again Shell (bash)"));
        assert_eq!(name("run", "#!/usr/bin/env python3\nprint(1)\n"), Some("Python"));
        assert_eq!(name("notes.txt", "hello\n"), None);
        assert_eq!(name("README", "hello\n"), None);
        assert_eq!(name("bracket.inp", ""), Some("Abaqus"));
        assert_eq!(name("MESH.INCL", ""), Some("Abaqus"));
        assert_eq!(name("nodes.inc", "** mesh\n*Node\n1, 0., 0.\n"), Some("Abaqus"));
        assert_eq!(name("macros.inc", "%macro foo 0\n"), Some("x86_64 Assembly"));
    }

    #[test]
    fn colours() {
        let h = colour("a.py", "def f(x):\n    return x < 1  # 'ok'\n").unwrap();
        assert_eq!((h.syntax.as_str(), h.lines.len()), ("Python", 2));
        let m = marked(&h);
        assert!(m.starts_with("<span class=\"hl-k\">def </span><span class=\"hl-f\">f</span>"), "{m}");
        assert!(m.ends_with("<span class=\"hl-c\"># 'ok'</span>"), "{m}");
        assert!(m.contains("x <"), "the text itself, not escaped: {m}");
    }

    /// Writes licenses/syntaxes.md, the licences of the bundled syntax definitions.
    /// Run by licenses/generate.sh.
    #[test]
    #[ignore]
    fn write_syntax_licences() {
        let mut md = String::from(
            "# Licences of the syntax definitions in Qommander\n\n\
             Generated by licenses/generate.sh from the two-face library. Do not edit.\n\n\
             The syntax colours in quick view and F3 use the syntax definitions collected by the\n\
             bat project (<https://github.com/sharkdp/bat>), as bundled by two-face\n\
             (<https://codeberg.org/CosmicHarper/two-face>). These are the licences that ask to be\n\
             reproduced; the definitions under other licences are listed at\n",
        );
        md.push_str(&format!("<{}>.\n", two_face::acknowledgement::url()));
        for licence in two_face::acknowledgement::listing().for_syntaxes() {
            let path = licence.rel_path.display().to_string();
            let path = path.strip_prefix("syntaxes/").unwrap_or(&path);
            md.push_str(&format!("\n## {path}\n\n```text\n{}\n```\n", licence.text.trim_end()));
        }
        let out = concat!(env!("CARGO_MANIFEST_DIR"), "/licenses/syntaxes.md");
        std::fs::write(out, md).unwrap();
    }

    /// An Abaqus deck, sorted the way Qinp's editor colours it.
    #[test]
    fn abaqus() {
        let text = "** c\n*Part, name=Bracket-1\n*Node\n  2, 10.0000005, -1.25e-03, 2.5D+1\n\
                    *Nset, nset=Set-1,\n  generate, internal\n 1, 100, 1\n*Shell Section, elset=\"Skin Set\", material=Steel\n\
                    <thickness>, 5\n*Step, name=Load, nlgeom=YES\n*End Step\n";
        let t = std::time::Instant::now();
        let h = colour("a.inp", text).unwrap();
        let m = marked(&h);
        eprintln!("{:?} {m}", t.elapsed());
        let lines: Vec<&str> = m.lines().collect();
        let k = |t: &str| format!("<span class=\"hl-k\">{t}</span>");
        let p = |t: &str| format!("<span class=\"hl-f\">{t}</span>");
        let v = |t: &str| format!("<span class=\"hl-n\">{t}</span>");
        assert_eq!(lines[0], "<span class=\"hl-c\">** c</span>");
        assert_eq!(lines[1], format!("{}, {}={}", k("*Part"), p("name"), v("Bracket-1")));
        assert_eq!(lines[2], k("*Node"));
        // Numbers in data lines stay plain.
        assert_eq!(lines[3], "  2, 10.0000005, -1.25e-03, 2.5D+1");
        // A keyword line ending in a comma goes on: generate is a parameter, not data.
        assert_eq!(lines[5], format!("  {}, {}", p("generate"), p("internal")));
        assert!(lines[7].contains("<span class=\"hl-s\">\"Skin Set\"</span>"), "{}", lines[7]);
        assert_eq!(lines[8], "<span class=\"hl-a\"><thickness></span>, 5");
        assert!(lines[9].ends_with(&format!("{}={}", p("nlgeom"), v("YES"))), "{}", lines[9]);
        assert_eq!(lines[10], k("*End Step"));
        // Names in data lines (sets, surfaces) have their own colour.
        let h = colour("a.inp", "*Surface, type=ELEMENT, name=Load-Surf\n_Surf_S2, S2\n").unwrap();
        assert!(marked(&h).ends_with("<span class=\"hl-t\">_Surf_S2</span>, <span class=\"hl-t\">S2</span>"), "{}", marked(&h));
    }

    #[test]
    fn windows_line_ends() {
        let h = colour("a.incl", "** c\r\n*Step, name=Load\r\n*Static\r\n").unwrap();
        let m = marked(&h);
        assert!(!m.contains('\r'), "{m:?}");
        assert_eq!(h.lines.len(), 3);
        assert!(m.ends_with("<span class=\"hl-k\">*Static</span>"), "{m:?}");
    }

    #[test]
    fn runs_end_with_their_line() {
        let h = colour("a.py", "\"\"\"one\ntwo\"\"\"\nx = 1\n").unwrap();
        assert_eq!(h.lines.len(), 3);
        assert!(h.lines.iter().flatten().all(|r| !r.0.contains('\n') && !r.0.is_empty()));
    }

    #[test]
    fn long_lines_stay_plain() {
        let text = format!("let a = 1;\nlet b = \"{}\";\n", "<".repeat(LONG_LINE + 1));
        let h = colour("a.rs", &text).unwrap();
        assert!(marked(&h).starts_with("<span class=\"hl-k\">let</span>"), "{}", marked(&h));
        assert_eq!(h.lines.len(), 2);
        assert_eq!(h.lines[1], [(format!("let b = \"{}\";", "<".repeat(LONG_LINE + 1)), String::new())]);
    }
}
