// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! The Permissions dialog: Read, Write and Execute for owner, group and others.

use super::dialogs::{Dialog, Kind, Outcome, buttons, enter_pressed, field_label};
use super::{App, fmt};
use crate::perms::{Change, Scan};
use eframe::egui::{self, RichText};

pub struct Perms {
    paths: Vec<String>,
    /// The folder they are listed in, to refresh it.
    dir: String,
    what: String,
    scan: Scan,
    /// What the user has set, from Owner Read (0o400) down; None: left as it is.
    change: [Option<bool>; 9],
    /// The number while it is being typed.
    number: String,
    inside: bool,
}

fn bit(i: usize) -> u32 {
    0o400 >> i
}

/// Reads the permissions on a thread (a server may be slow), then opens the dialog.
pub fn open(app: &mut App, paths: Vec<String>, dir: String, what: String) {
    let ask = paths.clone();
    app.spawn_work(
        format!("Reading permissions · {what}"),
        move || crate::perms::scan(&ask),
        move |app, scan| match scan {
            Err(e) => app.error(e),
            Ok(s) if s.modes.is_empty() => app.toast("A link has no permissions of its own"),
            Ok(scan) => {
                let title = format!("Permissions of {what}");
                let p = Perms { paths, dir, what, scan, change: [None; 9], number: String::new(), inside: false };
                app.dialogs.push(Dialog { title, kind: Kind::Permissions(Box::new(p)) });
            }
        },
    );
}

impl Perms {
    /// The items' own bit, if they agree.
    fn now(&self, i: usize) -> Option<bool> {
        let on = self.scan.modes.iter().filter(|&&m| m & bit(i) != 0).count();
        match on {
            0 => Some(false),
            n if n == self.scan.modes.len() => Some(true),
            _ => None,
        }
    }

    /// As the box shows it; None: mixed.
    pub(super) fn shown(&self, i: usize) -> Option<bool> {
        self.change[i].or_else(|| self.now(i))
    }

    pub(super) fn click(&mut self, i: usize) {
        self.change[i] = match (self.now(i), self.change[i]) {
            // Items that differ go round: on, off, and back to each its own.
            (None, None) => Some(true),
            (None, Some(true)) => Some(false),
            (None, Some(false)) => None,
            (Some(now), set) => Some(!set.unwrap_or(now)),
        };
    }

    /// The octal number; empty when the items differ.
    fn digits(&self) -> String {
        let mode = (0..9).try_fold(0, |mode, i| self.shown(i).map(|on| mode | if on { bit(i) } else { 0 }));
        mode.map_or_else(String::new, |m| format!("{m:03o}"))
    }

    /// Three octal digits set all nine boxes.
    pub(super) fn typed(&mut self, text: &str) {
        if text.len() == 3
            && let Ok(mode) = u32::from_str_radix(text, 8)
        {
            for (i, set) in self.change.iter_mut().enumerate() {
                *set = Some(mode & bit(i) != 0);
            }
        }
    }

    fn change(&self) -> Change {
        let mut c = Change::default();
        for (i, set) in self.change.iter().enumerate() {
            match set {
                Some(true) => c.set |= bit(i),
                Some(false) => c.clear |= bit(i),
                None => {}
            }
        }
        c
    }
}

pub fn draw(app: &mut App, ui: &mut egui::Ui, p: &mut Perms) -> Outcome {
    let theme = app.theme.clone();
    let enter = enter_pressed(ui);
    let note = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).size(11.5).color(theme.muted));
    if !p.scan.stored {
        note(ui, "This drive (FAT or exFAT) doesn't store permissions, so there is nothing to change.");
        ui.add_space(10.0);
        let close = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.button("Close").clicked()).inner;
        return if close || enter { Outcome::Close } else { Outcome::Keep };
    }
    let mut clicked = None;
    egui::Grid::new("perms").num_columns(4).spacing([18.0, 6.0]).show(ui, |ui| {
        ui.label("");
        for name in ["Read", "Write", "Execute"] {
            ui.label(RichText::new(name).size(12.0).color(theme.muted));
        }
        ui.end_row();
        for (who, name) in ["Owner", "Group", "Others"].into_iter().enumerate() {
            ui.label(name);
            for what in 0..3 {
                let i = who * 3 + what;
                let shown = p.shown(i);
                let mut on = shown == Some(true);
                if ui.add(egui::Checkbox::new(&mut on, "").indeterminate(shown.is_none())).changed() {
                    clicked = Some(i);
                }
            }
            ui.end_row();
        }
    });
    if let Some(i) = clicked {
        p.click(i);
    }
    ui.add_space(6.0);
    field_label(ui, "As a number", &theme);
    let id = ui.make_persistent_id("perms-number");
    if !ui.memory(|m| m.has_focus(id)) {
        p.number = p.digits();
    }
    let mut out = egui::TextEdit::singleline(&mut p.number).id(id).hint_text("mixed").desired_width(70.0).char_limit(3).show(ui);
    if out.response.gained_focus() {
        // All of it, so that typing replaces it (there is no room for a fourth digit).
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(p.number.chars().count()));
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), id);
    }
    if out.response.changed() {
        let text = p.number.clone();
        p.typed(&text);
    }
    if p.scan.any_folder {
        ui.add_space(4.0);
        note(ui, "A folder needs Execute to be opened, and Write for files to be added or removed.");
        ui.checkbox(&mut p.inside, "Apply to everything inside");
        if p.inside {
            note(ui, "Only the boxes you click, or the number you type, are applied. Execute is not added to files that have none.");
        }
    }
    if (0..9).any(|i| p.shown(i).is_none()) {
        note(ui, "A dash means the items differ: each keeps its own unless you click the box.");
    }
    let (ok, cancel) = buttons(ui, "Apply", false, &theme);
    if ok || enter {
        let change = p.change();
        if change.set | change.clear == 0 {
            return Outcome::Close;
        }
        let (paths, dir, what, inside) = (p.paths.clone(), p.dir.clone(), p.what.clone(), p.inside);
        return Outcome::Then(Box::new(move |app| run(app, paths, dir, what, change, inside)));
    }
    if cancel { Outcome::Close } else { Outcome::Keep }
}

fn run(app: &mut App, paths: Vec<String>, dir: String, what: String, change: Change, inside: bool) {
    app.spawn_work(
        format!("Changing permissions · {what}"),
        move || crate::perms::apply(&paths, change, inside),
        move |app, failed| {
            if failed.is_empty() {
                app.toast(format!("Permissions of {what} changed"));
            } else {
                let title = format!("{} permission(s) couldn't be changed", failed.len());
                let failed = failed.into_iter().map(|(p, why)| (fmt::tilde(&p), why)).collect();
                app.dialogs.push(Dialog::errors(&title, failed));
            }
            app.refresh_showing(&[dir]);
            let o = app.other();
            app.refresh(o);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perms(modes: &[u32]) -> Perms {
        let scan = Scan { modes: modes.to_vec(), any_folder: false, stored: true };
        Perms { paths: Vec::new(), dir: String::new(), what: String::new(), scan, change: [None; 9], number: String::new(), inside: false }
    }

    #[test]
    fn boxes_that_differ_go_round_and_the_number_sets_them_all() {
        let mut p = perms(&[0o644, 0o600]);
        assert_eq!(p.digits(), "", "the items differ");
        // Group Read differs: on, off, then each its own again.
        for want in [Some(true), Some(false), None, Some(true)] {
            p.click(3);
            assert_eq!(p.shown(3), want);
        }
        // Owner Write is the same in both: off, on.
        p.click(1);
        assert_eq!((p.shown(1), p.change().clear), (Some(false), 0o200));
        p.click(1);
        assert_eq!((p.shown(1), p.change().set), (Some(true), 0o240));

        p.typed("75");
        assert_eq!(p.change().set, 0o240, "not until there are three digits");
        p.typed("750");
        assert_eq!((p.change().set, p.change().clear, p.digits()), (0o750, 0o027, "750".to_string()));
        p.typed("789");
        assert_eq!(p.digits(), "750", "not an octal number");
    }
}
