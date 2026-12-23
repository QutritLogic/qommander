// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The user menu (Ctrl+F2): the user's own commands from ~/.config/qommander/menu (its format
//! is explained at its top, see src/usermenu.rs), with %f %s %d %b %x macros for this panel,
//! the same in capitals for the other one, and %{Question} asked when the entry runs.

use super::dialogs::{Dialog, Kind, Outcome};
use super::menu::{Class, Menu};
use super::pane::Tab;
use super::{App, fmt};
use eframe::egui::{self, RichText};

enum When {
    Dir,
    File,
    Mask(fmt::Masks),
}

pub struct Entry {
    title: String,
    script: String,
    when: Vec<When>,
    terminal: bool,
}

/// The entries of a menu file, and what is wrong in it.
fn parse(text: &str) -> (Vec<Entry>, Vec<String>) {
    struct Cur {
        entry: Entry,
        lines: Vec<String>,
        line: usize,
    }
    let mut out: Vec<Cur> = Vec::new();
    let mut errors = Vec::new();
    let (mut when, mut terminal) = (Vec::new(), false);
    // Whether the last line was a title or one of its commands (indented lines go to it).
    let mut open = false;
    for (n, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with(char::is_whitespace) {
            if line.trim().is_empty() && !open {
                continue;
            }
            match out.last_mut().filter(|_| open) {
                Some(c) => c.lines.push(line.to_string()),
                None => errors.push(format!("Line {}: a command without a title above it", n + 1)),
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let w = line.strip_prefix("when").filter(|r| r.starts_with(char::is_whitespace)).map(str::trim);
        if w.is_some() || line == "terminal" {
            open = false;
            match w {
                Some("dir") => when.push(When::Dir),
                Some("file") => when.push(When::File),
                Some(m) => when.push(When::Mask(fmt::Masks::types(m))),
                None => terminal = true,
            }
            continue;
        }
        let entry =
            Entry { title: line.trim().into(), script: String::new(), when: std::mem::take(&mut when), terminal: std::mem::take(&mut terminal) };
        out.push(Cur { entry, lines: Vec::new(), line: n + 1 });
        open = true;
    }
    let mut entries = Vec::new();
    for mut c in out {
        while c.lines.last().is_some_and(|l| l.trim().is_empty()) {
            c.lines.pop();
        }
        // The first command's indent comes off them all, so here-documents keep their shape.
        let indent: String = c.lines.first().map(|l| l.chars().take_while(|ch| ch.is_whitespace()).collect()).unwrap_or_default();
        c.entry.script = c
            .lines
            .iter()
            .map(|l| l.strip_prefix(indent.as_str()).map_or_else(|| l.trim_start().to_string(), str::to_string))
            .collect::<Vec<_>>()
            .join("\n");
        if c.entry.script.trim().is_empty() {
            errors.push(format!("Line {}: “{}” has no commands under it", c.line, c.entry.title));
        } else {
            entries.push(c.entry);
        }
    }
    (entries, errors)
}

/// One macro: a letter (f s d b x, capitals for the other panel, or %), or a question.
enum Macro {
    Key(char),
    Ask(String),
}

/// The script split into text and macros.
fn macros(script: &str) -> Vec<Result<String, Macro>> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = script;
    while let Some(i) = rest.find('%') {
        text.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let mut chars = after.chars();
        match chars.next() {
            Some(k) if "fsdbxFSDBX%".contains(k) => {
                out.push(Ok(std::mem::take(&mut text)));
                out.push(Err(Macro::Key(k)));
                rest = &after[1..];
            }
            Some('{') if after.contains('}') => {
                let end = after.find('}').unwrap();
                out.push(Ok(std::mem::take(&mut text)));
                out.push(Err(Macro::Ask(after[1..end].to_string())));
                rest = &after[end + 1..];
            }
            _ => {
                text.push('%');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    out.push(Ok(text));
    out
}

fn questions(script: &str) -> Vec<String> {
    let mut qs: Vec<String> = Vec::new();
    for m in macros(script) {
        if let Err(Macro::Ask(q)) = m
            && !qs.contains(&q)
        {
            qs.push(q);
        }
    }
    qs
}

fn used_keys(script: &str) -> Vec<char> {
    macros(script).into_iter().filter_map(|m| if let Err(Macro::Key(k)) = m { Some(k) } else { None }).collect()
}

/// `s` as one word for the shell. = is quoted too: a first word with one is an assignment.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+:,./-".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// %f %s %d %b %x of one panel. The ".." row is no file: %f, %b and %x are then empty, never
/// ".." (which made `rm -rf %f` into `rm -rf ..`).
fn values(t: &Tab) -> [String; 5] {
    let at = t.cursor_row().filter(|r| !r.up);
    let s = t.targets().iter().map(|r| shell_quote(&r.name)).collect::<Vec<_>>().join(" ");
    match at {
        Some(r) => [
            r.name.clone(),
            s,
            t.real_dir(),
            if r.is_dir { r.name.clone() } else { r.base.clone() },
            if r.is_dir { String::new() } else { r.ext.clone() },
        ],
        None => [String::new(), s, t.real_dir(), String::new(), String::new()],
    }
}

/// The script with its macros filled in; `answers` go with `questions(script)` in order.
fn expand(script: &str, mine: &[String; 5], theirs: &[String; 5], answers: &[(String, String)]) -> String {
    let mut out = String::new();
    for m in macros(script) {
        match m {
            Ok(t) => out.push_str(&t),
            Err(Macro::Ask(q)) => out.push_str(&shell_quote(answers.iter().find(|a| a.0 == q).map_or("", |a| a.1.as_str()))),
            Err(Macro::Key('%')) => out.push('%'),
            Err(Macro::Key(k)) => {
                let v = if k.is_lowercase() { mine } else { theirs };
                let i = "fsdbx".find(k.to_ascii_lowercase()).unwrap_or(0);
                // %s is a list already quoted name by name.
                out.push_str(&if i == 1 { v[1].clone() } else { shell_quote(&v[i]) });
            }
        }
    }
    out
}

/// The commands run on this computer in the active panel's folder, so that panel, and the other
/// one if a macro names it, must not show a server; file macros can't reach into an archive.
fn panes_ok(app: &mut App, script: &str) -> bool {
    let used = used_keys(script);
    for (pi, keys) in [(app.active, "fsdbx"), (app.other(), "FSDBX")] {
        let t = app.panes[pi].tab();
        let any = pi == app.active || keys.chars().any(|k| used.contains(&k));
        if any && fmt::is_remote(&t.path) {
            app.error("User menu commands run on this computer, so they can’t use a panel that shows a server.");
            return false;
        }
        if t.archive.is_some() && keys.chars().any(|k| !k.eq_ignore_ascii_case(&'d') && used.contains(&k)) {
            app.error("User menu commands can’t reach files inside an archive. Copy them out first (F5).");
            return false;
        }
    }
    true
}

/// Asks the questions one by one, then runs the entry.
fn ask_then_run(app: &mut App, title: String, script: String, terminal: bool, mut left: Vec<String>, answers: Vec<(String, String)>) {
    if left.is_empty() {
        return run(app, &title, &script, terminal, &answers);
    }
    let q = left.remove(0);
    let label = if q.is_empty() { "Text".to_string() } else { q.clone() };
    let t2 = title.clone();
    app.dialogs.push(Dialog::ask(&title, &label, "", move |app, a| {
        let mut answers = answers;
        answers.push((q, a));
        ask_then_run(app, t2, script, terminal, left, answers);
    }));
}

fn run(app: &mut App, title: &str, script: &str, terminal: bool, answers: &[(String, String)]) {
    let mine = values(app.tab());
    let theirs = values(app.panes[app.other()].tab());
    let script = expand(script, &mine, &theirs, answers);
    let cwd = app.tab().real_dir();
    if terminal {
        let custom = (!app.settings.terminal.is_empty()).then(|| app.settings.terminal.clone());
        if let Err(e) = crate::system::run_in_terminal(script, cwd, custom) {
            app.error(e);
        }
        return;
    }
    app.toast(format!("Running “{title}”…"));
    let title = title.to_string();
    app.spawn(
        move || crate::usermenu::run_captured(script, cwd),
        move |app, r| {
            app.refresh_all();
            let r = match r {
                Ok(r) => r,
                Err(e) => return app.error(e),
            };
            let failed = r.code != Some(0);
            if r.output.trim().is_empty() && !failed {
                return app.toast(format!("“{title}” finished"));
            }
            let status = match r.code {
                None => "It was stopped by a signal.".to_string(),
                Some(0) => String::new(),
                Some(c) => format!("It ended with exit status {c}."),
            };
            let out = Output { status, failed, output: r.output, truncated: r.truncated };
            app.dialogs.push(Dialog { title, kind: Kind::Output(Box::new(out)) });
        },
    );
}

fn start(app: &mut App, e: &Entry) {
    if !panes_ok(app, &e.script) {
        return;
    }
    ask_then_run(app, e.title.clone(), e.script.clone(), e.terminal, questions(&e.script), Vec::new());
}

/// Opens the menu file in the editor (it is written with examples the first time).
pub fn edit(app: &mut App) {
    match crate::usermenu::user_menu_read() {
        Ok(m) => {
            if let Err(e) = crate::system::edit_path(m.path) {
                app.error(e);
            }
        }
        Err(e) => app.error(e),
    }
}

/// Ctrl+F2: the entries that fit the name under the cursor, filtered by typing.
pub fn show(app: &mut App) {
    if fmt::is_remote(&app.tab().path) {
        return app.toast("The user menu works on this computer only");
    }
    let file = match crate::usermenu::user_menu_read() {
        Ok(f) => f,
        Err(e) => return app.error(e),
    };
    let (entries, errors) = parse(&file.text);
    if !errors.is_empty() {
        app.error(format!("{}: {}", file.path, errors.join("; ")));
    }
    let cur = app.tab().cursor_row().filter(|r| !r.up).cloned();
    let fits = |e: &Entry| {
        e.when.iter().all(|w| match (w, &cur) {
            (_, None) => false,
            (When::Dir, Some(r)) => r.is_dir,
            (When::File, Some(r)) => !r.is_dir,
            (When::Mask(m), Some(r)) => !r.is_dir && m.matches(&r.name),
        })
    };
    let a = app.active;
    let mut m = Menu::new(app.menu_anchor(a, true) + egui::vec2(0.0, 66.0));
    m.header("User menu");
    let total = entries.len();
    let mut any = false;
    for e in entries.into_iter().filter(|e| fits(e)) {
        any = true;
        let (label, terminal, tip) = (e.title.clone(), e.terminal, e.script.clone());
        let e = std::rc::Rc::new(e);
        let item = m.item(&label, "", move |app| start(app, &e));
        item.kind = if terminal { "terminal".into() } else { String::new() };
        item.tip = tip;
    }
    if !any {
        m.item(if total > 0 { "No entries for this file" } else { "No entries yet" }, "", |_| {}).class = Class::Off;
    }
    m.sep();
    m.item("Edit the user menu…", "", edit);
    app.menu = Some(m.first());
}

/// What an entry printed.
pub struct Output {
    status: String,
    failed: bool,
    output: String,
    truncated: bool,
}

pub fn draw_output(app: &mut App, ui: &mut egui::Ui, o: &mut Output) -> Outcome {
    let theme = app.theme.clone();
    if !o.status.is_empty() {
        ui.label(RichText::new(&o.status).color(if o.failed { theme.danger } else { theme.muted }));
    }
    // 0.39.0's run output: the wide dialog, the output box at most 60 % of the window high
    // and the buttons at the bottom.
    let max_h = ui.ctx().content_rect().height() * 0.6;
    egui::Frame::new()
        .fill(theme.bg)
        .stroke(egui::Stroke::new(1.0, theme.border))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            egui::ScrollArea::both().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
                if o.output.is_empty() {
                    ui.label(RichText::new("(it printed nothing)").color(theme.muted));
                } else {
                    ui.add(egui::Label::new(RichText::new(o.output.trim_end_matches('\n')).monospace().size(12.5).color(theme.text)).extend());
                }
            });
        });
    if o.truncated {
        ui.label(RichText::new("Only the first 1 MB of the output is shown.").size(12.0).color(theme.muted));
    }
    use egui::class::HasClasses;
    let (mut copy, mut close) = (false, false);
    ui.add_space((ui.available_height() - 28.0).max(10.0 - ui.spacing().item_spacing.y));
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        close = ui.add(egui::Button::new("Close").with_class(super::style::PRIMARY)).clicked();
        copy = ui.button("Copy output").clicked();
    });
    if copy {
        ui.ctx().copy_text(o.output.clone());
        app.toast("Output copied");
    }
    if close || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        return Outcome::Close;
    }
    Outcome::Keep
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_format() {
        let text = "# c\nFirst\n    echo 1\n\n    echo 2\n\nwhen *.iso;img\nterminal\nBurn\n\tcat <<X\n\t  in\n\tX\nEmpty\n  \nwhen dir\nGit\n  git status\n   stray\n";
        let (e, errors) = parse(text);
        assert_eq!(e.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["First", "Burn", "Git"]);
        assert_eq!(e[0].script, "echo 1\necho 2", "an empty line is skipped, as in 0.39.0");
        assert!(e[1].terminal && !e[0].terminal && !e[2].terminal);
        assert_eq!(e[1].script, "cat <<X\n  in\nX");
        assert!(matches!(&e[1].when[0], When::Mask(m) if m.matches("a.ISO") && m.matches("b.img")));
        assert!(matches!(e[2].when[..], [When::Dir]));
        assert_eq!(e[2].script, "git status\n stray");
        assert_eq!(errors, ["Line 13: “Empty” has no commands under it"]);
        assert_eq!(parse("  echo\n").1, ["Line 1: a command without a title above it"]);
    }

    #[test]
    fn fills_in_macros() {
        let mine = ["it's.txt".to_string(), "a 'b c' d".into(), "/home/x".into(), "it's".into(), "txt".into()];
        let theirs = ["".to_string(), "".into(), "/tmp/o d".into(), "".into(), "".into()];
        let s = "cp -- %s %D; echo %f %b.%x %% %{Name} %{Name} %q %{";
        assert_eq!(questions(s), ["Name"]);
        assert_eq!(
            expand(s, &mine, &theirs, &[("Name".into(), "x y".into())]),
            "cp -- a 'b c' d '/tmp/o d'; echo 'it'\\''s.txt' 'it'\\''s'.txt % 'x y' 'x y' %q %{"
        );
        assert_eq!(expand("rm -rf %F", &mine, &theirs, &[]), "rm -rf ''");
    }
}
