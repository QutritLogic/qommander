// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Dialogs over the window. One is shown at a time (the last one opened); Esc closes it.

use crate::bus::Manager;
use super::commands::{self, Cmd, PALETTE};
use super::{App, LoadOpts, fmt};
use eframe::egui::{self, Key, RichText};

type OnText = Box<dyn FnOnce(&mut App, String)>;
type OnOk = Box<dyn FnOnce(&mut App)>;

/// A row in a searchable list.
#[derive(Clone)]
pub struct Item {
    pub group: String,
    pub label: String,
    pub detail: String,
    pub keys: Vec<String>,
    pub action: ItemAction,
    /// Delete on the item: removes it (a saved server, a popular folder).
    pub delete: Option<std::rc::Rc<dyn Fn(&mut App)>>,
    /// Not run, and marked "in the panels": a shortcut that only works in the panels.
    pub info: bool,
    /// A bar on the left, 0–1 (how popular a folder is).
    pub bar: Option<f32>,
    pub look: Look,
    /// `keys` is a muted note ("here") instead of keys.
    pub here: bool,
}

/// How a row's text is drawn.
#[derive(Clone, Copy, Default)]
pub enum Look {
    /// The label, then the detail small and muted.
    #[default]
    Plain,
    /// A folder: the label (its name) in bold, the detail (where it is) muted.
    Path,
    /// A command line.
    Code,
}

impl Item {
    pub fn new(group: &str, label: &str, detail: &str, action: ItemAction) -> Item {
        Item {
            group: group.into(),
            label: label.into(),
            detail: detail.into(),
            keys: vec![],
            action,
            delete: None,
            info: false,
            bar: None,
            look: Look::Plain,
            here: false,
        }
    }
}

/// Mounts a drive, then opens it in the active panel.
pub fn mount_and_go(app: &mut App, dev: String) {
    app.toast("Mounting…");
    app.spawn(
        move || crate::system::mount_volume(dev),
        |app, r| match r {
            Ok(path) => {
                let a = app.active;
                app.load_dir(a, path, LoadOpts::default());
            }
            Err(e) => app.error(e),
        },
    );
}

#[derive(Clone)]
pub enum ItemAction {
    Cmd(Cmd),
    Go(String),
    Mount(String),
    Run(std::rc::Rc<dyn Fn(&mut App)>),
    None,
}

pub enum Kind {
    Ask { label: String, text: String, select: Option<usize>, first: bool, secret: bool, on_ok: Option<OnText> },
    Confirm { text: String, ok: String, danger: bool, on_ok: Option<OnOk> },
    Errors { items: Vec<(String, String)> },
    /// Closing while jobs are unfinished.
    Quit,
    /// The transfers have finished, and a suspend or shutdown is about to follow.
    Countdown,
    Transfer { op: String, sources: Vec<String>, dest: String, conflict: String, verify: String, first: bool, src_dir: String },
    Pick(Box<super::picklist::PickList>),
    Find(Box<super::finders::Find>),
    Fuzzy(Box<super::finders::Fuzzy>),
    Tool(Box<super::tools::Tool>),
    Rename(Box<super::rename::Rename>),
    Output(Box<super::usermenu::Output>),
    Server(Box<super::servers::Server>),
    Colors(Box<super::colors::Colors>),
    Failures(Box<super::jobs::Failures>),
    Preferences(Box<super::prefs::Prefs>),
    Legal(Box<super::legal::Legal>),
}

pub struct Dialog {
    pub title: String,
    pub kind: Kind,
}

pub enum Outcome {
    Keep,
    Close,
    /// Closes and then runs this.
    Then(Box<dyn FnOnce(&mut App)>),
}

impl Dialog {
    pub fn ask(title: &str, label: &str, value: &str, on_ok: impl FnOnce(&mut App, String) + 'static) -> Dialog {
        Dialog::ask_select(title, label, value, None, on_ok)
    }

    /// `select`: how many characters to select at first (the name without its extension).
    pub fn ask_select(title: &str, label: &str, value: &str, select: Option<usize>, on_ok: impl FnOnce(&mut App, String) + 'static) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Ask { label: label.into(), text: value.into(), select, first: true, secret: false, on_ok: Some(Box::new(on_ok)) } }
    }

    /// Asks for a passphrase: the field hides what is typed.
    pub fn ask_secret(title: &str, label: &str, on_ok: impl FnOnce(&mut App, String) + 'static) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Ask { label: label.into(), text: String::new(), select: None, first: true, secret: true, on_ok: Some(Box::new(on_ok)) } }
    }

    pub fn confirm(title: &str, text: &str, ok: &str, danger: bool, on_ok: impl FnOnce(&mut App) + 'static) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Confirm { text: text.into(), ok: ok.into(), danger, on_ok: Some(Box::new(on_ok)) } }
    }

    pub fn quit() -> Dialog {
        Dialog { title: "Quit while work is unfinished?".into(), kind: Kind::Quit }
    }

    pub fn countdown() -> Dialog {
        Dialog { title: "Transfers finished".into(), kind: Kind::Countdown }
    }

    pub fn errors(title: &str, items: Vec<(String, String)>) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Errors { items } }
    }

    pub fn transfer(title: String, op: &str, sources: Vec<String>, dest: String, conflict: String, verify: String, src_dir: String) -> Dialog {
        Dialog { title, kind: Kind::Transfer { op: op.into(), sources, dest, conflict, verify, first: true, src_dir } }
    }

    pub fn pick(title: &str, placeholder: &str, hint: &str, items: Vec<Item>) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Pick(Box::new(super::picklist::PickList::new(placeholder, hint, items))) }
    }

    pub fn palette() -> Dialog {
        let items = PALETTE
            .iter()
            .flat_map(|(group, rows)| {
                rows.iter().map(|(cmd, label, extra)| {
                    let mut keys = cmd.map(commands::keys_for).unwrap_or_default();
                    keys.extend(extra.iter().map(|k| k.to_string()));
                    Item {
                        keys,
                        info: cmd.is_none(),
                        ..Item::new(group, label, "", cmd.map_or(ItemAction::None, ItemAction::Cmd))
                    }
                })
            })
            .collect();
        let mut d = Dialog::pick(
            "Commands and keyboard shortcuts",
            "Search commands and keys, e.g. “tab” or “ctrl+q”",
            "↑↓ choose, Enter runs, Esc closes. Shortcuts marked “in the panels” work only in the file lists.",
            items,
        );
        if let Kind::Pick(p) = &mut d.kind {
            p.buttons = vec![("User guide (PDF)".into(), Cmd::UserGuide), ("About Qommander".into(), Cmd::About)];
        }
        d
    }

    /// The folders this tab has been to, latest first.
    pub fn folder_history(app: &App) -> Dialog {
        let t = app.tab();
        let mut seen = std::collections::HashSet::new();
        let items = t
            .history
            .iter()
            .rev()
            .filter(|p| seen.insert(p.as_str()))
            .map(|p| {
                let here = *p == t.path;
                let name = fmt::base_name(p);
                let at = if p == "/" { String::new() } else { fmt::tilde(&fmt::parent(p)) };
                Item {
                    keys: if here { vec!["here".into()] } else { vec![] },
                    here,
                    look: Look::Path,
                    ..Item::new("", if name.is_empty() { "/" } else { name }, &at, ItemAction::Go(p.clone()))
                }
            })
            .collect();
        Dialog::pick(
            "Folder history",
            "Type part of a path",
            "The folders this tab has been to, latest first. Enter opens, Ctrl+Enter opens in a new tab. Alt+← and Alt+→ step back and forward.",
            items,
        )
    }

    /// This session's toasts, latest first; Enter copies one.
    pub fn messages(app: &App) -> Dialog {
        let items = app
            .messages
            .iter()
            .rev()
            .map(|m| {
                let when = super::fmt::date(m.at);
                let detail = if m.error { format!("{when}, error") } else { when };
                let text = m.text.clone();
                Item::new(
                    "",
                    &m.text,
                    &detail,
                    ItemAction::Run(std::rc::Rc::new(move |app: &mut App| {
                        app.ctx.copy_text(text.clone());
                        app.toast("Copied the message");
                    })),
                )
            })
            .collect();
        Dialog::pick(
            "Messages",
            "Type part of a message",
            "The notes and errors of this session, latest first. Enter copies one.",
            items,
        )
    }

    pub fn preferences(app: &mut App) -> Dialog {
        super::prefs::dialog(app)
    }

}

pub fn draw(app: &mut App, ctx: &egui::Context, cmds: &mut Vec<Cmd>) {
    let Some(mut d) = app.dialogs.pop() else {
        return;
    };
    let id = egui::Id::unique(("dialog", app.dialogs.len(), d.title.clone()));
    let mut outcome = Outcome::Keep;
    let wide = matches!(
        d.kind,
        Kind::Errors { .. } | Kind::Output(_) | Kind::Find(_) | Kind::Fuzzy(_) | Kind::Colors(_) | Kind::Failures(_)
    );
    let t = &app.theme;
    let frame = egui::Frame::new()
        .fill(t.elev)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(18, 16))
        .shadow(egui::epaint::Shadow { offset: [0, 20], blur: 50, spread: 0, color: egui::Color32::from_black_alpha(128) });
    let title = RichText::new(&d.title).font(super::fonts::semibold_at(15.0)).color(t.text);
    let prefs_size = (matches!(d.kind, Kind::Preferences(_) | Kind::Pick(_) | Kind::Find(_) | Kind::Rename(_) | Kind::Output(_))
        || matches!(&d.kind, Kind::Legal(l) if super::legal::width(l, ctx.content_rect().width()).is_none()))
    .then(|| super::prefs::size(ctx));
    // Esc on an open drop-down list closes the list, not the dialog.
    let popup_open = egui::Popup::is_any_open(ctx) || app.menu.is_some();
    // Dialogs opened while this one draws go on top of it.
    let below = app.dialogs.len();
    let modal = egui::Modal::new(id).frame(frame).backdrop_color(egui::Color32::from_black_alpha(115)).show(ctx, |ui| {
        match prefs_size {
            Some(size) => {
                ui.set_width(size.x - 38.0);
                ui.set_height(size.y - 34.0);
            }
            None if matches!(d.kind, Kind::Transfer { .. }) => ui.set_width(710.0),
            None if matches!(d.kind, Kind::Colors(_)) => ui.set_width(560.0),
            None if let Kind::Legal(l) = &d.kind => ui.set_width(super::legal::width(l, ctx.content_rect().width()).unwrap_or(620.0)),
            // The web window's dialog: at least 440 px with its padding and border.
            None => ui.set_width(if wide { 620.0 } else { 402.0 }),
        }
        // The heading's line is 21 px (15 px text at 1.4), then 10 px to the body.
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 21.0), egui::Sense::hover());
        let g = egui::WidgetText::from(title).into_galley(ui, Some(egui::TextWrapMode::Truncate), r.width(), egui::FontSelection::Default);
        ui.painter().galley(egui::pos2(r.min.x, r.center().y - g.size().y / 2.0), g, app.theme.text);
        ui.add_space(6.0);
        outcome = body(app, ui, &mut d.kind, cmds);
    });
    // Find files takes Esc itself while it searches (it stops the search).
    let busy = matches!(&d.kind, Kind::Find(f) if f.busy()) || matches!(&d.kind, Kind::Tool(t) if t.busy());
    let busy = busy || matches!(&d.kind, Kind::Legal(l) if !super::legal::closable(l));
    if matches!(outcome, Outcome::Keep) && !busy && !popup_open && (modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape))) {
        outcome = Outcome::Close;
    }
    // However the countdown's dialog is closed while it counts, that cancels it.
    if matches!(outcome, Outcome::Close) && matches!(d.kind, Kind::Countdown) {
        let when = app.handle.state::<crate::when_done::WhenDone>();
        if when.counting().is_some() {
            when.cancel();
        }
    }
    match outcome {
        Outcome::Keep => app.dialogs.insert(below.min(app.dialogs.len()), d),
        Outcome::Close => {}
        Outcome::Then(f) => f(app),
    }
}

/// Cancel and the dialog's own button (accent, or red when it deletes), on the right.
pub(super) fn buttons(ui: &mut egui::Ui, ok: &str, danger: bool, _theme: &super::theme::Theme) -> (bool, bool) {
    use egui::class::HasClasses;
    let mut res = (false, false);
    ui.add_space(10.0 - ui.spacing().item_spacing.y);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let class = if danger { super::style::DANGER } else { super::style::PRIMARY };
        if ui.add(egui::Button::new(ok).with_class(class)).clicked() {
            res.0 = true;
        }
        if ui.button("Cancel").clicked() {
            res.1 = true;
        }
    });
    res
}

/// Enter, for the dialog's own button: not while a drop-down list is open, where it picks
/// from the list.
pub(super) fn enter_pressed(ui: &egui::Ui) -> bool {
    ui.input(|i| i.key_pressed(Key::Enter)) && !egui::Popup::is_any_open(ui.ctx())
}

/// A field's label: small and muted, 3 px above the field.
pub(super) fn field_label(ui: &mut egui::Ui, text: &str, theme: &super::theme::Theme) {
    // 17 px a line; a long label (a path) wraps onto more lines.
    let w = ui.available_width();
    let g = ui.painter().layout(text.to_string(), egui::FontId::proportional(12.0), theme.muted, w);
    let lines = g.rows.len().max(1) as f32;
    let (r, _) = ui.allocate_exact_size(egui::vec2(w, 17.0 * lines), egui::Sense::hover());
    ui.painter().galley(egui::pos2(r.min.x, r.center().y - g.size().y / 2.0), g, theme.muted);
}

fn body(app: &mut App, ui: &mut egui::Ui, kind: &mut Kind, cmds: &mut Vec<Cmd>) -> Outcome {
    let theme = app.theme.clone();
    let enter = enter_pressed(ui);
    match kind {
        Kind::Ask { label, text, select, first, secret, on_ok } => {
            ui.spacing_mut().item_spacing.y = 3.0;
            field_label(ui, label.as_str(), &theme);
            let out = egui::TextEdit::singleline(text).password(*secret).desired_width(f32::INFINITY).show(ui);
            ui.spacing_mut().item_spacing.y = 8.0;
            if *first {
                out.response.request_focus();
                let end = select.unwrap_or(text.chars().count());
                let mut state = out.state.clone();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
                state.store(ui.ctx(), out.response.id);
                *first = false;
            }
            let (ok, cancel) = buttons(ui, "OK", false, &theme);
            if ok || (enter && out.response.lost_focus()) {
                let f = on_ok.take().unwrap();
                let t = std::mem::take(text);
                return Outcome::Then(Box::new(move |app| f(app, t)));
            }
            if cancel {
                return Outcome::Close;
            }
        }
        Kind::Confirm { text, ok, danger, on_ok } => {
            ui.label(text.as_str());
            let (yes, no) = buttons(ui, ok, *danger, &theme);
            if yes || enter {
                return Outcome::Then(on_ok.take().unwrap());
            }
            if no {
                return Outcome::Close;
            }
        }
        Kind::Quit => {
            use egui::class::HasClasses;
            // Read every time: jobs go on, and may finish, while this is open.
            let mut lines = app.jobs.unfinished(&app.handle.state::<crate::jobs::Jobs>());
            lines.extend(app.working.iter().cloned());
            if lines.is_empty() {
                ui.label("They have all finished.");
            } else {
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    for line in &lines {
                        ui.add(egui::Label::new(line.as_str()).truncate());
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Quitting stops them. What is finished stays, and nothing starts again by itself.").color(theme.muted));
            }
            ui.add_space(10.0);
            let (mut quit, mut keep) = (false, false);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (text, class) = if lines.is_empty() { ("Quit", super::style::PRIMARY) } else { ("Quit anyway", super::style::DANGER) };
                quit = ui.add(egui::Button::new(text).with_class(class)).clicked();
                if !lines.is_empty() {
                    keep = ui.add(egui::Button::new("Keep running").with_class(super::style::PRIMARY)).clicked();
                }
            });
            if quit {
                return Outcome::Then(Box::new(commands::quit));
            }
            // Enter keeps running: quitting has to be clicked.
            if keep || enter {
                return Outcome::Close;
            }
        }
        Kind::Countdown => {
            use egui::class::HasClasses;
            let when = app.handle.state::<crate::when_done::WhenDone>();
            // Over once it has happened, or something else started.
            let Some((action, left)) = when.counting() else { return Outcome::Close };
            let (doing, now) = match action {
                crate::when_done::Action::ShutDown => ("Shutting down", "Shut down now"),
                _ => ("Suspending", "Suspend now"),
            };
            ui.label(format!("{doing} in {left} second{}.", if left == 1 { "" } else { "s" }));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            ui.add_space(10.0);
            let (mut go, mut stop) = (false, false);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                go = ui.add(egui::Button::new(now).with_class(super::style::DANGER)).clicked();
                stop = ui.add(egui::Button::new("Cancel").with_class(super::style::PRIMARY)).clicked();
            });
            if go {
                when.hurry();
            }
            // Enter cancels: going ahead early has to be clicked.
            if stop || enter {
                return Outcome::Close;
            }
        }
        Kind::Errors { items } => {
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for (what, why) in items.iter() {
                    ui.label(RichText::new(what).strong());
                    ui.label(RichText::new(why).color(theme.danger));
                    ui.add_space(4.0);
                }
            });
            ui.add_space(8.0);
            if ui.button("Close").clicked() || enter {
                return Outcome::Close;
            }
        }
        Kind::Transfer { op, sources, dest, conflict, verify, first, src_dir } => {
            let verb = if op == "move" { "Move" } else { "Copy" };
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                field_label(ui, &format!("{verb} to folder (or new name)"), &theme);
            });
            ui.add_space(-5.0);
            let out = egui::TextEdit::singleline(dest).desired_width(f32::INFINITY).show(ui);
            let r = out.response.clone();
            if *first {
                // All of it selected, so typing replaces it.
                r.request_focus();
                let mut state = out.state.clone();
                let end = egui::text::CCursor::new(dest.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
                state.store(ui.ctx(), r.id);
                *first = false;
            }
            let w = (ui.available_width() - 8.0) / 2.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 3.0);
                for (label, value, options, id) in [
                    ("When a file already exists", &mut *conflict, &super::prefs::CONFLICTS[..], "conflict"),
                    ("Verify after copying", &mut *verify, &super::prefs::VERIFY[..], "verify"),
                ] {
                    ui.allocate_ui_with_layout(egui::vec2(w, 52.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.label(RichText::new(label).size(12.0).color(theme.muted));
                        super::widgets::select(ui, id, value, options, w);
                    });
                }
            });
            ui.label(
                RichText::new("Jobs that use the same disk are queued and run one at a time. Verification re-reads each copy from disk and compares checksums.")
                    .size(12.0)
                    .color(theme.muted),
            );
            let (ok, cancel) = buttons(ui, if op == "move" { "Move" } else { "Copy" }, false, &theme);
            if ok || (enter && r.lost_focus()) {
                let dest = fmt::resolve(src_dir, dest.trim());
                if dest.is_empty() {
                    return Outcome::Keep;
                }
                let (op, sources, conflict, verify) = (op.clone(), std::mem::take(sources), conflict.clone(), verify.clone());
                let from = src_dir.clone();
                return Outcome::Then(Box::new(move |app| {
                    app.settings.conflict = conflict.clone();
                    app.settings.verify = verify.clone();
                    app.save_soon();
                    commands::start_transfer(app, &op, sources, dest, &conflict, &verify);
                    // The files are on their way: the panel they came from starts afresh.
                    for p in &mut app.panes {
                        if p.tab().path == from {
                            p.tab_mut().selected.clear();
                        }
                    }
                }));
            }
            if cancel {
                return Outcome::Close;
            }
        }
        Kind::Find(f) => return super::finders::draw_find(app, ui, f),
        Kind::Tool(t) => return super::tools::draw(app, ui, t),
        Kind::Rename(r) => return super::rename::draw(app, ui, r),
        Kind::Output(o) => return super::usermenu::draw_output(app, ui, o),
        Kind::Server(s) => return super::servers::draw(app, ui, s),
        Kind::Colors(c) => return super::colors::draw(app, ui, c),
        Kind::Failures(f) => return super::jobs::draw_failures(app, ui, f),
        Kind::Fuzzy(f) => return super::finders::draw_fuzzy(app, ui, f),
        Kind::Pick(p) => return super::picklist::draw(app, ui, p, cmds),
        Kind::Preferences(p) => return super::prefs::show(app, ui, p),
        Kind::Legal(l) => return super::legal::draw(app, ui, l),
    }
    Outcome::Keep
}

fn combo(ui: &mut egui::Ui, id: &str, value: &mut String, options: &[(&str, &str)]) {
    let shown = options.iter().find(|(v, _)| v == value).map_or(value.as_str(), |(_, l)| l).to_string();
    egui::ComboBox::from_id_salt(id).selected_text(shown).width(260.0).show_ui(ui, |ui| {
        for (v, l) in options {
            ui.selectable_value(value, v.to_string(), *l);
        }
    });
}
