// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The multi-rename tool (Ctrl+M), as in 0.39.0: name and extension masks ([N] name, [N2-5]
//! characters 2–5, [E] extension, [P] parent folder, [C] counter, [Y][M][D][h][m][s] the
//! modification time), search and replace (plain or regular expressions), a case change and a
//! counter. The table shows every old and new name as you type; clashes are red and stop it.

use super::dialogs::{Dialog, Kind, Outcome, field_label};
use super::pane::Row;
use super::theme::Theme;
use super::{App, fmt};
use eframe::egui::{self, Color32, FontId, Rect, RichText, Sense, Stroke, class::HasClasses, pos2, vec2};
use std::collections::{HashMap, HashSet};

/// What the fields say.
pub struct Opts {
    pub name_mask: String,
    pub ext_mask: String,
    pub search: String,
    pub replace: String,
    /// "", "lower", "upper" or "title".
    pub case: String,
    pub start: String,
    pub step: String,
    pub digits: String,
    pub regex: bool,
    pub case_sensitive: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            name_mask: "[N]".into(),
            ext_mask: "[E]".into(),
            search: String::new(),
            replace: String::new(),
            case: String::new(),
            start: "1".into(),
            step: "1".into(),
            digits: "1".into(),
            regex: false,
            case_sensitive: false,
        }
    }
}

pub struct Rename {
    opts: Opts,
    /// The folder, its name ([P]) and the files, in the panel's order.
    dir: String,
    parent: String,
    rows: Vec<Row>,
    /// Names in the folder (to catch a new name that is an untouched file's).
    existing: HashSet<String>,
    pane: usize,
    first: bool,
}

/// Ctrl+M on the selected files (or the one under the cursor).
pub fn open(app: &mut App) {
    let t = app.tab();
    if t.archive.is_some() {
        return app.toast("Archives open read-only: copy the files out to rename them");
    }
    if t.list.is_some() {
        return app.error("The multi-rename tool works in a folder, not in a results panel. Press Backspace to show the folder.");
    }
    let rows = t.targets();
    if rows.is_empty() {
        return;
    }
    let what = if rows.len() == 1 { format!("“{}”", rows[0].name) } else { format!("{} items", rows.len()) };
    let r = Rename {
        opts: Opts::default(),
        dir: t.path.clone(),
        parent: fmt::base_name(&t.path).to_string(),
        existing: t.raw.iter().map(|r| r.name.clone()).collect(),
        rows,
        pane: app.active,
        first: true,
    };
    app.dialogs.push(Dialog { title: format!("Multi-rename {what}"), kind: Kind::Rename(Box::new(r)) });
}

// ── the rules ──────────────────────────────────────────────────────────

/// Characters `a`, or `a`..=`b` (to the end without `b`), 1-based, of `s`.
fn part(s: &str, a: Option<usize>, dash: bool, b: Option<usize>) -> String {
    let Some(a) = a else { return s.to_string() };
    let chars: Vec<char> = s.chars().collect();
    let from = a.saturating_sub(1);
    if !dash {
        return chars.get(from).map(|c| c.to_string()).unwrap_or_default();
    }
    let to = b.unwrap_or(chars.len()).min(chars.len());
    if from >= to { String::new() } else { chars[from..to].iter().collect() }
}

/// Local date and time parts of `mtime`: (Y, M, D, h, m, s).
fn local(mtime: i64) -> [String; 6] {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = mtime as libc::time_t;
    // SAFETY: both pointers are to live locals; localtime_r only writes `tm`.
    unsafe { libc::localtime_r(&t, &mut tm) };
    [
        (tm.tm_year + 1900).to_string(),
        format!("{:02}", tm.tm_mon + 1),
        format!("{:02}", tm.tm_mday),
        format!("{:02}", tm.tm_hour),
        format!("{:02}", tm.tm_min),
        format!("{:02}", tm.tm_sec),
    ]
}

/// A mask with its [..] fields filled in; anything else stays as written.
fn expand(mask: &str, base: &str, ext: &str, parent: &str, counter: &str, date: &[String; 6]) -> String {
    let mut out = String::new();
    let mut rest = mask;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let field = &after[..close];
        match field_value(field, base, ext, parent, counter, date) {
            Some(v) => {
                out.push_str(&v);
                rest = &after[close + 1..];
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn field_value(field: &str, base: &str, ext: &str, parent: &str, counter: &str, date: &[String; 6]) -> Option<String> {
    let mut chars = field.chars();
    let k = chars.next()?;
    let spec = chars.as_str();
    let s = match k {
        'C' => return spec.is_empty().then(|| counter.to_string()),
        'Y' | 'M' | 'D' | 'h' | 'm' | 's' if spec.is_empty() => return Some(date["YMDhms".find(k)?].clone()),
        'N' => base,
        'E' => ext,
        'P' => parent,
        _ => return None,
    };
    if spec.is_empty() {
        return Some(s.to_string());
    }
    // [N3], [N2-5], [N2-]
    let (a, rest) = spec.split_at(spec.find(|c: char| !c.is_ascii_digit()).unwrap_or(spec.len()));
    let a: usize = a.parse().ok()?;
    if rest.is_empty() {
        return Some(part(s, Some(a), false, None));
    }
    let b = rest.strip_prefix('-')?;
    if !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(part(s, Some(a), true, if b.is_empty() { None } else { b.parse().ok() }))
}

/// A replacement as JavaScript writes it ($1, $&) in the regex crate's form (${1}, ${0}).
fn js_replacement(r: &str) -> String {
    let mut out = String::new();
    let mut chars = r.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => {
                chars.next();
                out.push_str("$$");
            }
            Some('&') => {
                chars.next();
                out.push_str("${0}");
            }
            Some(d) if d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    n.push(*d);
                    chars.next();
                }
                out.push_str(&format!("${{{n}}}"));
            }
            _ => out.push_str("$$"),
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.chars().fold(String::new(), |mut o, c| {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            o.push('\\');
        }
        o.push(c);
        o
    })
}

/// The search as a pattern, or None when there is none (or it doesn't parse yet).
pub fn search_regex(o: &Opts) -> Option<regex_lite::Regex> {
    if o.search.is_empty() {
        return None;
    }
    let pat = if o.regex { o.search.clone() } else { escape(&o.search) };
    let pat = if o.case_sensitive { pat } else { format!("(?i){pat}") };
    regex_lite::Regex::new(&pat).ok()
}

fn title_case(s: &str) -> String {
    let mut out = String::new();
    let mut boundary = true;
    for c in s.to_lowercase().chars() {
        if boundary && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            boundary = false;
        } else {
            out.push(c);
            boundary = c.is_whitespace() || matches!(c, '_' | '-' | '.');
        }
    }
    out
}

/// The new name of `row`, the `i`th file.
pub fn new_name(row: &Row, i: usize, o: &Opts, parent: &str, re: Option<&regex_lite::Regex>) -> String {
    let num = |s: &str| s.trim().parse::<i64>().unwrap_or(0);
    let digits = (num(&o.digits).max(1) as usize).min(10);
    let n = num(&o.start) + i as i64 * num(&o.step);
    let counter = if n < 0 { format!("-{:0digits$}", -n) } else { format!("{n:0digits$}") };
    let date = local(row.mtime);
    let name = expand(&o.name_mask, &row.base, &row.ext, parent, &counter, &date);
    let ext = expand(&o.ext_mask, &row.base, &row.ext, parent, &counter, &date);
    let mut full = if ext.is_empty() { name } else { format!("{name}.{ext}") };
    if let Some(re) = re {
        full = if o.regex {
            re.replace_all(&full, js_replacement(&o.replace).as_str()).into_owned()
        } else {
            re.replace_all(&full, regex_lite::NoExpand(&o.replace)).into_owned()
        };
    }
    match o.case.as_str() {
        "lower" => full.to_lowercase(),
        "upper" => full.to_uppercase(),
        "title" => title_case(&full),
        _ => full,
    }
}

/// Every (old, new) name, and which new ones can't be: empty, with a /, twice, or a file that
/// stays.
fn plan(r: &Rename) -> (Vec<(String, String)>, Vec<bool>) {
    let re = search_regex(&r.opts);
    let plan: Vec<(String, String)> =
        r.rows.iter().enumerate().map(|(i, row)| (row.name.clone(), new_name(row, i, &r.opts, &r.parent, re.as_ref()))).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (_, to) in &plan {
        *counts.entry(to.as_str()).or_default() += 1;
    }
    let renamed: HashSet<&str> = plan.iter().filter(|(f, t)| f != t).map(|(f, _)| f.as_str()).collect();
    let bad = plan
        .iter()
        .map(|(from, to)| {
            counts[to.as_str()] > 1 || to.is_empty() || to.contains('/') || (from != to && r.existing.contains(to) && !renamed.contains(to.as_str()))
        })
        .collect();
    (plan, bad)
}

/// Renames them. When a new name is another file's old name (renumbering, swapping), all go
/// through temporary names first; a file whose new name can't be taken gets its old one back.
fn run(dir: &str, moves: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut errors = Vec::new();
    let olds: HashSet<&str> = moves.iter().map(|(f, _)| f.as_str()).collect();
    let staged = moves.iter().any(|(_, t)| olds.contains(t.as_str()));
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let mut step = |from: &str, to: &str, label: &str| match crate::fsops::rename_path(fmt::join(dir, from), fmt::join(dir, to)) {
        Ok(()) => true,
        Err(e) => {
            errors.push((label.to_string(), e));
            false
        }
    };
    if !staged {
        for (from, to) in &moves {
            step(from, to, from);
        }
        return errors;
    }
    let mut ready = Vec::new();
    for (i, (from, to)) in moves.iter().enumerate() {
        let tmp = format!(".qommander-rename-{stamp}-{i}");
        if step(from, &tmp, from) {
            ready.push((from, tmp, to));
        }
    }
    for (from, tmp, to) in ready {
        if !step(&tmp, to, from) {
            step(&tmp, from, from);
        }
    }
    errors
}

// ── the dialog ─────────────────────────────────────────────────────────

pub fn draw(app: &mut App, ui: &mut egui::Ui, r: &mut Rename) -> Outcome {
    let theme = app.theme.clone();
    let gap = 8.0;
    // 0.39.0's four grid columns came out 7 : 10 : 7 : 7, the second widened by the two
    // counter fields side by side in it.
    let unit = (ui.available_width() - 3.0 * gap) / 31.0;
    let (col_w, wide_w) = (7.0 * unit, 10.0 * unit);
    ui.spacing_mut().item_spacing = vec2(gap, 8.0);
    // Fields in four columns, each label 3 px over its field.
    let field = |ui: &mut egui::Ui, label: &str, value: &mut String, w: f32| -> egui::Response {
        ui.allocate_ui_with_layout(vec2(w, 46.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            field_label(ui, label, &theme);
            ui.add(egui::TextEdit::singleline(value).desired_width(w))
        })
        .inner
    };
    let o = &mut r.opts;
    let mut name_id = None;
    ui.horizontal(|ui| {
        let name = field(ui, "Name mask", &mut o.name_mask, col_w);
        name_id = Some(name.id);
        if r.first {
            name.request_focus();
            if let Some(mut s) = egui::TextEdit::load_state(ui.ctx(), name.id) {
                let n = o.name_mask.chars().count();
                s.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                s.store(ui.ctx(), name.id);
            }
            r.first = false;
        }
        field(ui, "Extension mask", &mut o.ext_mask, wide_w);
        field(ui, "Search for", &mut o.search, col_w);
        field(ui, "Replace with", &mut o.replace, col_w);
    });
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(col_w, 46.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            field_label(ui, "Case", &theme);
            let opts = [("", "Unchanged"), ("lower", "lower case"), ("upper", "UPPER CASE"), ("title", "First Letter Upper")];
            super::widgets::select(ui, "mr-case", &mut o.case, &opts, col_w);
        });
        let half = (wide_w - gap) / 2.0;
        field(ui, "Counter start", &mut o.start, half);
        field(ui, "Step", &mut o.step, half);
        field(ui, "Counter digits", &mut o.digits, col_w);
        ui.allocate_ui_with_layout(vec2(col_w, 46.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            super::widgets::check(ui, &mut o.regex, "Regular expressions", &theme);
            super::widgets::check(ui, &mut o.case_sensitive, "Case sensitive search", &theme);
        });
    });
    // The codes as buttons: a click puts one into the name mask where its caret was.
    const CODES: [(&str, &str); 12] = [
        ("[N]", "The name, without its extension"),
        ("[N2-5]", "Characters 2 to 5 of the name"),
        ("[N3]", "The name's 3rd character"),
        ("[E]", "The extension"),
        ("[P]", "The parent folder's name"),
        ("[C]", "The counter (start, step and digits below the masks)"),
        ("[Y]", "Year modified"),
        ("[M]", "Month modified"),
        ("[D]", "Day modified"),
        ("[h]", "Hour modified"),
        ("[m]", "Minute modified"),
        ("[s]", "Second modified"),
    ];
    let mut insert = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        ui.label(RichText::new("Insert into the name mask").size(12.0).color(theme.muted));
        for (code, what) in CODES {
            if ui.add(egui::Button::new(RichText::new(code).monospace().size(11.5)).small().with_class(super::style::FRAMED)).on_hover_text(what).clicked() {
                insert = Some(code);
            }
        }
    });
    if let (Some(code), Some(id)) = (insert, name_id) {
        let state = egui::TextEdit::load_state(ui.ctx(), id);
        let n = o.name_mask.chars().count();
        let (a, b) = state
            .as_ref()
            .and_then(|s| s.cursor.char_range())
            .map_or((n, n), |r| {
                let (p, q): (usize, usize) = (r.primary.index.into(), r.secondary.index.into());
                (p.min(q).min(n), p.max(q).min(n))
            });
        let byte = |i: usize| o.name_mask.char_indices().nth(i).map_or(o.name_mask.len(), |(b, _)| b);
        let (ba, bb) = (byte(a), byte(b));
        o.name_mask.replace_range(ba..bb, code);
        let mut st = state.unwrap_or_default();
        let at = a + code.chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at))));
        st.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
    }

    let (plan, bad) = plan(r);
    let conflicts = bad.iter().filter(|b| **b).count();
    let table_h = (ui.available_height() - 10.0 - 28.0).max(120.0);
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), table_h), Sense::hover());
    table(ui, outer, &plan, &bad, &theme);

    let (ok, cancel) = super::dialogs::buttons(ui, "Rename", false, &theme);
    if cancel {
        return Outcome::Close;
    }
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)) && !egui::Popup::is_any_open(ui.ctx());
    if ok || enter {
        if conflicts > 0 {
            app.error("Fix the names marked in red first");
            return Outcome::Keep;
        }
        let moves: Vec<(String, String)> = plan.into_iter().filter(|(f, t)| f != t).collect();
        let (dir, pane) = (r.dir.clone(), r.pane);
        return Outcome::Then(Box::new(move |app| {
            app.panes[pane].tab_mut().selected.clear();
            let d2 = dir.clone();
            app.spawn_work(
                format!("Renaming · {} files in {}", moves.len(), fmt::base_name(&dir)),
                move || run(&d2, moves),
                move |app, errors| {
                    for i in 0..2 {
                        if app.panes[i].tab().path == dir {
                            app.refresh(i);
                        }
                    }
                    if !errors.is_empty() {
                        app.dialogs.push(Dialog::errors("Some files could not be renamed", errors));
                    }
                },
            );
        }));
    }
    Outcome::Keep
}

/// Old and new names, as 0.39.0's results table: new names that change in the selection colour,
/// impossible ones in red.
fn table(ui: &mut egui::Ui, outer: Rect, plan: &[(String, String)], bad: &[bool], theme: &Theme) {
    ui.painter().rect(outer, 6.0, theme.bg, Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let inner = outer.shrink(1.0);
    let mut t = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    t.set_clip_rect(inner);
    let row_h = 22.0;
    let font = FontId::proportional(13.0);
    let half = inner.width() / 2.0;
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), row_h));
    t.painter().rect_filled(head, egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, theme.alt);
    for (x, l) in [(head.min.x, "Old name"), (head.min.x + half, "New name")] {
        t.painter().text(pos2(x + 8.0, head.center().y), egui::Align2::LEFT_CENTER, l, font.clone(), theme.muted);
    }
    t.spacing_mut().item_spacing.y = 0.0;
    t.advance_cursor_after_rect(head);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(&mut t, row_h, plan.len(), |ui, range| {
        for i in range {
            let (from, to) = &plan[i];
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
            let color = if bad[i] {
                theme.danger
            } else if from != to {
                theme.selected
            } else {
                theme.text
            };
            for (x, text, c) in [(rect.min.x, from.as_str(), theme.text), (rect.min.x + half, to.as_str(), color)] {
                let cell = Rect::from_min_max(pos2(x + 8.0, rect.min.y), pos2(x + half - 8.0, rect.max.y));
                let g = ui.painter().layout_no_wrap(text.to_string(), font.clone(), Color32::PLACEHOLDER);
                ui.painter().with_clip_rect(cell.intersect(ui.clip_rect())).galley(pos2(cell.min.x, cell.center().y - g.size().y / 2.0), g, c);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> Row {
        let (base, ext) = match name.rsplit_once('.') {
            Some((b, e)) if !b.is_empty() => (b.to_string(), e.to_string()),
            _ => (name.to_string(), String::new()),
        };
        Row { name: name.into(), base, ext, is_dir: false, is_link: false, size: 0, mtime: 0, mode: 0, up: false }
    }

    fn opts() -> Opts {
        Opts::default()
    }

    #[test]
    fn masks() {
        let r = row("Holiday Photo.JPG");
        let n = |name: &str, ext: &str| new_name(&r, 2, &Opts { name_mask: name.into(), ext_mask: ext.into(), ..opts() }, "Trip", None);
        assert_eq!(n("[N]", "[E]"), "Holiday Photo.JPG");
        assert_eq!(n("[N3]", "[E]"), "l.JPG");
        assert_eq!(n("[N2-5]", "[E]"), "olid.JPG");
        assert_eq!(n("[N9-]", ""), "Photo");
        assert_eq!(n("[P] [C]", "[E]"), "Trip 3.JPG");
        assert_eq!(n("[X] [N", "x"), "[X] [N.x", "unknown fields stay as written");
        let padded =
            new_name(&r, 4, &Opts { name_mask: "img_[C]".into(), start: "10".into(), step: "5".into(), digits: "4".into(), ..opts() }, "", None);
        assert_eq!(padded, "img_0030.JPG");
    }

    #[test]
    fn search_and_case() {
        let r = row("my_song-final.WAV");
        let with = |o: Opts| {
            let re = search_regex(&o);
            new_name(&r, 0, &o, "", re.as_ref())
        };
        assert_eq!(with(Opts { search: "final".into(), replace: "v2".into(), ..opts() }), "my_song-v2.WAV");
        assert_eq!(with(Opts { search: "FINAL".into(), replace: "$1".into(), ..opts() }), "my_song-$1.WAV", "plain text is replaced as written");
        assert_eq!(with(Opts { search: "FINAL".into(), replace: "x".into(), case_sensitive: true, ..opts() }), "my_song-final.WAV");
        assert_eq!(with(Opts { search: "(\\w+)_(\\w+)".into(), replace: "$2_$1x".into(), regex: true, ..opts() }), "song_myx-final.WAV");
        assert_eq!(with(Opts { search: "song".into(), replace: "<$&>".into(), regex: true, ..opts() }), "my_<song>-final.WAV");
        assert_eq!(
            with(Opts { search: "(".into(), replace: "x".into(), regex: true, ..opts() }),
            "my_song-final.WAV",
            "a pattern being typed changes nothing"
        );
        assert_eq!(with(Opts { case: "lower".into(), ..opts() }), "my_song-final.wav");
        assert_eq!(with(Opts { case: "title".into(), ..opts() }), "My_Song-Final.Wav");
        assert_eq!(title_case("1abc def"), "1abc Def");
    }

    #[test]
    fn clashes_and_swaps() {
        let dir = crate::testtree::scratch("multirename", false);
        for (n, body) in [("a.txt", "A"), ("b.txt", "B"), ("c.txt", "C")] {
            std::fs::write(dir.join(n), body).unwrap();
        }
        let d = dir.display().to_string();
        let mut r = Rename {
            opts: opts(),
            dir: d.clone(),
            parent: String::new(),
            rows: vec![row("a.txt"), row("b.txt")],
            existing: ["a.txt", "b.txt", "c.txt"].map(String::from).into_iter().collect(),
            pane: 0,
            first: false,
        };
        // Both to the same name, and onto c.txt which stays: all red.
        r.opts.name_mask = "c".into();
        assert_eq!(plan(&r).1, vec![true, true]);
        // a ⇄ b swaps through temporary names.
        assert!(run(&d, vec![("a.txt".into(), "b.txt".into()), ("b.txt".into(), "a.txt".into())]).is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "B");
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "A");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "no temporary names left");
        crate::testtree::remove_tree(&dir);
    }
}
