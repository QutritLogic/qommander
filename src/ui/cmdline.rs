// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The command line's history (↑↓, Alt+H) and Tab completion of file names, as in 0.39.0.

use super::dialogs::{Dialog, Item, ItemAction, Look};
use super::menu::Menu;
use super::{App, fmt};
use std::rc::Rc;

/// Puts `line` on the command line with the caret at its end, focused.
pub fn set_line(app: &mut App, line: String) {
    app.cmd_caret = Some(line.chars().count());
    app.cmdline = line;
    app.cmd_focus = true;
}

/// ↑ (-1) or ↓ (+1) through the history; past the newest the line is empty.
pub fn step(app: &mut App, d: isize) {
    let n = app.settings.cmd_history.len();
    app.cmd_pos = (app.cmd_pos as isize + d).clamp(0, n as isize) as usize;
    let line = app.settings.cmd_history.get(app.cmd_pos).cloned().unwrap_or_default();
    set_line(app, line);
}

/// Alt+H: earlier command lines, newest first. Enter puts one on the command line.
pub fn history(app: &mut App) {
    let items = app
        .settings
        .cmd_history
        .iter()
        .rev()
        .map(|line| {
            let pick = line.clone();
            let gone = line.clone();
            Item {
                look: Look::Code,
                delete: Some(Rc::new(move |app: &mut App| {
                    let h = &mut app.settings.cmd_history;
                    if let Some(i) = h.iter().rposition(|l| *l == gone) {
                        h.remove(i);
                    }
                    app.cmd_pos = app.settings.cmd_history.len();
                    app.save_soon();
                })),
                ..Item::new(
                    "",
                    line,
                    "",
                    ItemAction::Run(Rc::new(move |app: &mut App| {
                        app.cmd_pos = app.settings.cmd_history.iter().rposition(|l| *l == pick).unwrap_or(0);
                        set_line(app, pick.clone());
                    })),
                )
            }
        })
        .collect();
    app.dialogs.push(Dialog::pick(
        "Command line history",
        "Type part of a command",
        "Enter puts the command on the command line, ready to run or change. Delete removes it from the list.",
        items,
    ));
}

fn shell_escape(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_whitespace() || "'\"$&|;<>()*?\\`!#~{}[]".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The word before the caret (back to a space that isn't escaped), from which char, unescaped.
fn word_at(line: &str, caret: usize) -> (usize, String) {
    let chars: Vec<char> = line.chars().collect();
    let caret = caret.min(chars.len());
    let mut start = caret;
    while start > 0 && !(chars[start - 1].is_whitespace() && (start < 2 || chars[start - 2] != '\\')) {
        start -= 1;
    }
    let mut word = String::new();
    let mut it = chars[start..caret].iter();
    while let Some(&c) = it.next() {
        if c == '\\' {
            if let Some(&n) = it.next() {
                word.push(n);
            }
        } else {
            word.push(c);
        }
    }
    (start, word)
}

enum Completion {
    None,
    Insert(String),
    /// Several that share no more: (label, what goes in).
    Choose(Vec<(String, String)>),
}

/// What Tab does for `word` among the names of its folder (`hits`: name, is a folder).
fn complete_word(word: &str, mut hits: Vec<(String, bool)>) -> Completion {
    let slash = word.rfind('/').map_or(0, |i| i + 1);
    let (dir_part, prefix) = word.split_at(slash);
    hits.retain(|(n, _)| n.starts_with(prefix));
    hits.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()).then(a.0.cmp(&b.0)));
    // A leading ~ stays unescaped, so the shell still expands it.
    let esc = |t: &str| {
        let e = shell_escape(t);
        e.strip_prefix("\\~").map_or(e.clone(), |r| format!("~{r}"))
    };
    let full = |(n, d): &(String, bool)| format!("{}{}", esc(&format!("{dir_part}{n}")), if *d { "/" } else { " " });
    match hits.len() {
        0 => Completion::None,
        1 => Completion::Insert(full(&hits[0])),
        _ => {
            let mut common: Vec<char> = hits[0].0.chars().collect();
            for (n, _) in &hits {
                let k = common.iter().zip(n.chars()).take_while(|(a, b)| **a == *b).count();
                common.truncate(k);
            }
            if common.len() > prefix.chars().count() {
                return Completion::Insert(esc(&format!("{dir_part}{}", common.iter().collect::<String>())));
            }
            Completion::Choose(hits.iter().take(200).map(|h| (format!("{}{}", h.0, if h.1 { "/" } else { "" }), full(h))).collect())
        }
    }
}

/// Replaces chars `start..caret` of the command line with `text`.
fn insert(app: &mut App, start: usize, caret: usize, text: &str) {
    let chars: Vec<char> = app.cmdline.chars().collect();
    let caret = caret.min(chars.len());
    let line: String = chars[..start].iter().chain(text.chars().collect::<Vec<_>>().iter()).chain(chars[caret..].iter()).collect();
    app.cmdline = line;
    app.cmd_caret = Some(start + text.chars().count());
    app.cmd_focus = true;
}

/// Tab: completes the file or folder name before the caret, like a shell. Several matches
/// complete as far as they agree, then a menu over the command line offers them.
pub fn complete(app: &mut App, caret: usize, menu_at: eframe::egui::Pos2) {
    let (start, word) = word_at(&app.cmdline, caret);
    let slash = word.rfind('/').map_or(0, |i| i + 1);
    let dir_part = &word[..slash];
    let mut dir = if dir_part == "~" || dir_part.starts_with("~/") {
        format!("{}{}", dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default(), &dir_part[1..])
    } else {
        dir_part.to_string()
    };
    if !dir.starts_with('/') {
        let here = app.tab().real_dir();
        // Commands run on this computer, so only absolute paths complete there.
        if fmt::is_remote(&here) {
            return;
        }
        dir = if dir.is_empty() { here } else { fmt::join(&here, &dir) };
    }
    let hidden = app.settings.show_hidden || word[slash..].starts_with('.');
    // Read on a thread: a drive or share that stopped answering would hang the window.
    let line = app.cmdline.clone();
    app.spawn(
        move || names_in(&dir, hidden),
        move |app, names| {
            // Not if the line was changed meanwhile.
            let Some(names) = names.filter(|_| app.cmdline == line) else { return };
            match complete_word(&word, names) {
                Completion::None => {}
                Completion::Insert(t) => insert(app, start, caret, &t),
                Completion::Choose(list) => {
                    let mut m = Menu::new(menu_at);
                    m.above = true;
                    for (label, text) in list {
                        m.item(&label, "", move |app| insert(app, start, caret, &text));
                    }
                    app.menu = Some(m);
                }
            }
        },
    );
}

/// The names in `dir`, and which are folders.
fn names_in(dir: &str, hidden: bool) -> Option<Vec<(String, bool)>> {
    let names = std::fs::read_dir(dir).ok()?.flatten().map(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        let d = std::fs::metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false);
        (n, d)
    });
    Some(names.filter(|(n, _)| hidden || !n.starts_with('.')).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[(&str, bool)]) -> Vec<(String, bool)> {
        v.iter().map(|(n, d)| (n.to_string(), *d)).collect()
    }

    #[test]
    fn words() {
        assert_eq!(word_at("ls my\\ fi", 9), (3, "my fi".into()));
        assert_eq!(word_at("cat a b", 5), (4, "a".into()));
        assert_eq!(word_at("x", 0), (0, String::new()));
    }

    #[test]
    fn completes() {
        let list = names(&[("My File.txt", false), ("Music", true), ("mix", false)]);
        assert!(matches!(complete_word("My", list.clone()), Completion::Insert(t) if t == "My\\ File.txt "));
        assert!(matches!(complete_word("~/Mu", list.clone()), Completion::Insert(t) if t == "~/Music/"));
        assert!(
            matches!(complete_word("x/M", list.clone()), Completion::Choose(c) if c.len() == 2 && c[0].0 == "Music/" && c[1].1 == "x/My\\ File.txt ")
        );
        let shared = names(&[("report-2025.pdf", false), ("report-2026.pdf", false)]);
        assert!(matches!(complete_word("rep", shared), Completion::Insert(t) if t == "report-202"));
        assert!(matches!(complete_word("zz", list), Completion::None));
    }
}
