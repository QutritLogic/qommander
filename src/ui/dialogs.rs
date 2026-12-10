// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Dialogs over the window. One is shown at a time (the last one opened); Esc closes it.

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
}

impl Item {
    pub fn new(group: &str, label: &str, detail: &str, action: ItemAction) -> Item {
        Item { group: group.into(), label: label.into(), detail: detail.into(), keys: vec![], action, delete: None }
    }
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
    Ask { label: String, text: String, select: Option<usize>, first: bool, on_ok: Option<OnText> },
    Confirm { text: String, ok: String, danger: bool, on_ok: Option<OnOk> },
    Errors { items: Vec<(String, String)> },
    Transfer { op: String, sources: Vec<String>, dest: String, conflict: String, verify: String, first: bool, src_dir: String },
    Pick { hint: String, items: Vec<Item>, query: String, cur: usize, first: bool },
    Find(Box<super::finders::Find>),
    Fuzzy(Box<super::finders::Fuzzy>),
    Tool(Box<super::tools::Tool>),
    Server(Box<super::servers::Server>),
    Colors(Box<super::colors::Colors>),
    Failures(Box<super::jobs::Failures>),
    Preferences(Box<super::prefs::Prefs>),
    About,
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
        Dialog { title: title.into(), kind: Kind::Ask { label: label.into(), text: value.into(), select, first: true, on_ok: Some(Box::new(on_ok)) } }
    }

    pub fn confirm(title: &str, text: &str, ok: &str, danger: bool, on_ok: impl FnOnce(&mut App) + 'static) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Confirm { text: text.into(), ok: ok.into(), danger, on_ok: Some(Box::new(on_ok)) } }
    }

    pub fn errors(title: &str, items: Vec<(String, String)>) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Errors { items } }
    }

    pub fn transfer(title: String, op: &str, sources: Vec<String>, dest: String, conflict: String, verify: String, src_dir: String) -> Dialog {
        Dialog { title, kind: Kind::Transfer { op: op.into(), sources, dest, conflict, verify, first: true, src_dir } }
    }

    pub fn pick(title: &str, hint: &str, items: Vec<Item>) -> Dialog {
        Dialog { title: title.into(), kind: Kind::Pick { hint: hint.into(), items, query: String::new(), cur: 0, first: true } }
    }

    pub fn palette() -> Dialog {
        let items = PALETTE
            .iter()
            .flat_map(|(group, cmds)| {
                cmds.iter().map(|(cmd, label)| Item {
                    group: group.to_string(),
                    label: label.to_string(),
                    detail: String::new(),
                    keys: commands::keys_for(*cmd),
                    action: ItemAction::Cmd(*cmd),
                    delete: None,
                })
            })
            .collect();
        Dialog::pick("Commands and keyboard shortcuts", "↑↓ choose, Enter runs, Esc closes. Typing filters, e.g. “tab” or “ctrl+q”.", items)
    }

    pub fn folder_history(app: &App) -> Dialog {
        let t = app.tab();
        let items = t
            .history
            .iter()
            .enumerate()
            .rev()
            .map(|(i, p)| Item {
                group: String::new(),
                label: fmt::tilde(p),
                detail: if i == t.hpos { "here".into() } else { String::new() },
                keys: vec![],
                action: ItemAction::Go(p.clone()),
                delete: None,
            })
            .collect();
        Dialog::pick("Folder history of this tab", "↑↓ choose, Enter goes there", items)
    }

    pub fn places(app: &App) -> Dialog {
        let mut items: Vec<Item> = app
            .settings
            .favourites
            .iter()
            .map(|f| Item {
                group: "Favourites".into(),
                label: fmt::tilde(f),
                detail: String::new(),
                keys: vec![],
                action: ItemAction::Go(f.clone()),
                delete: None,
            })
            .collect();
        for p in crate::system::list_places() {
            let group = match p.kind {
                "drive" | "volume" => "Drives",
                "bookmark" => "Bookmarks",
                _ => "Places",
            };
            let action =
                if p.path.is_empty() { p.device.clone().map(ItemAction::Mount).unwrap_or(ItemAction::None) } else { ItemAction::Go(p.path.clone()) };
            let detail = if p.path.is_empty() { format!("{} · not mounted", p.detail) } else { p.detail.clone() };
            items.push(Item { group: group.into(), label: p.name, detail, keys: vec![], action, delete: None });
        }
        items.extend(super::servers::place_items(app));
        Dialog::pick(
            "Places",
            "↑↓ choose, Enter opens in this panel. Ctrl+B adds the current folder to favourites; Delete removes a saved server.",
            items,
        )
    }

    pub fn preferences(app: &mut App) -> Dialog {
        super::prefs::dialog(app)
    }

    pub fn about() -> Dialog {
        Dialog { title: "About Qommander".into(), kind: Kind::About }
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
        Kind::Pick { .. } | Kind::Errors { .. } | Kind::Find(_) | Kind::Fuzzy(_) | Kind::Colors(_) | Kind::Failures(_)
    );
    let t = &app.theme;
    let frame = egui::Frame::new()
        .fill(t.elev)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(18, 16))
        .shadow(egui::epaint::Shadow { offset: [0, 20], blur: 50, spread: 0, color: egui::Color32::from_black_alpha(128) });
    let title = RichText::new(&d.title).font(super::fonts::semibold_at(15.0)).color(t.text);
    let prefs_size = matches!(d.kind, Kind::Preferences(_)).then(|| super::prefs::size(ctx));
    // Esc on an open drop-down list closes the list, not the dialog.
    let popup_open = egui::Popup::is_any_open(ctx);
    // Dialogs opened while this one draws go on top of it.
    let below = app.dialogs.len();
    let modal = egui::Modal::new(id).frame(frame).backdrop_color(egui::Color32::from_black_alpha(115)).show(ctx, |ui| {
        match prefs_size {
            Some(size) => {
                ui.set_width(size.x - 38.0);
                ui.set_height(size.y - 34.0);
            }
            None if matches!(d.kind, Kind::Transfer { .. }) => ui.set_width(710.0),
            // The web window's dialog: at least 440 px with its padding and border.
            None => ui.set_width(if wide { 620.0 } else { 402.0 }),
        }
        // The heading's line is 21 px (15 px text at 1.4), then 10 px to the body.
        ui.add_sized(egui::vec2(ui.available_width(), 21.0), egui::Label::new(title).halign(egui::Align::Min));
        ui.add_space(6.0);
        outcome = body(app, ui, &mut d.kind, cmds);
    });
    // Find files takes Esc itself while it searches (it stops the search).
    let busy = matches!(&d.kind, Kind::Find(f) if f.busy()) || matches!(&d.kind, Kind::Tool(t) if t.busy());
    if matches!(outcome, Outcome::Keep) && !busy && !popup_open && (modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape))) {
        outcome = Outcome::Close;
    }
    match outcome {
        Outcome::Keep => app.dialogs.insert(below.min(app.dialogs.len()), d),
        Outcome::Close => {}
        Outcome::Then(f) => f(app),
    }
}

/// Cancel and the dialog's own button (accent, or red when it deletes), on the right.
fn buttons(ui: &mut egui::Ui, ok: &str, danger: bool, _theme: &super::theme::Theme) -> (bool, bool) {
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

/// A field's label: small and muted, 3 px above the field.
fn field_label(ui: &mut egui::Ui, text: &str, theme: &super::theme::Theme) {
    let label = egui::Label::new(RichText::new(text).size(12.0).color(theme.muted)).halign(egui::Align::Min);
    ui.add_sized(egui::vec2(ui.available_width(), 17.0), label);
}

fn body(app: &mut App, ui: &mut egui::Ui, kind: &mut Kind, cmds: &mut Vec<Cmd>) -> Outcome {
    let theme = app.theme.clone();
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    match kind {
        Kind::Ask { label, text, select, first, on_ok } => {
            ui.spacing_mut().item_spacing.y = 3.0;
            field_label(ui, label.as_str(), &theme);
            let out = egui::TextEdit::singleline(text).desired_width(f32::INFINITY).show(ui);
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
                field_label(ui, &format!("{verb} to folder (or new name):"), &theme);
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
                    ("When a file already exists:", &mut *conflict, &super::prefs::CONFLICTS[..], "conflict"),
                    ("Verify after copying:", &mut *verify, &super::prefs::VERIFY[..], "verify"),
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
        Kind::Server(s) => return super::servers::draw(app, ui, s),
        Kind::Colors(c) => return super::colors::draw(app, ui, c),
        Kind::Failures(f) => return super::jobs::draw_failures(app, ui, f),
        Kind::Fuzzy(f) => return super::finders::draw_fuzzy(app, ui, f),
        Kind::Pick { hint, items, query, cur, first } => {
            let before = query.clone();
            let r = ui.add(egui::TextEdit::singleline(query).hint_text("Type to filter").desired_width(f32::INFINITY));
            if *first {
                r.request_focus();
                *first = false;
            }
            let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
            let shown: Vec<&Item> = items
                .iter()
                .filter(|it| {
                    let text = format!("{} {} {} {}", it.group, it.label, it.detail, it.keys.join(" ")).to_lowercase();
                    words.iter().all(|w| text.contains(w))
                })
                .collect();
            if *query != before {
                *cur = 0;
            }
            let (down, up, pgdn, pgup) =
                ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::PageDown), i.key_pressed(Key::PageUp)));
            let n = shown.len();
            if n > 0 {
                let step: isize = if down {
                    1
                } else if up {
                    -1
                } else if pgdn {
                    10
                } else if pgup {
                    -10
                } else {
                    0
                };
                *cur = (*cur as isize + step).clamp(0, n as isize - 1) as usize;
            }
            ui.add_space(6.0);
            let mut picked: Option<ItemAction> = None;
            let grouped = items.iter().any(|it| !it.group.is_empty());
            egui::ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                let mut prev_group = "";
                for (i, it) in shown.iter().enumerate() {
                    let selected = i == *cur;
                    let resp = ui
                        .horizontal(|ui| {
                            if grouped {
                                let g = if it.group != prev_group { it.group.as_str() } else { "" };
                                ui.add_sized([90.0, 20.0], egui::Label::new(RichText::new(g).color(theme.muted).size(11.5)).truncate());
                            }
                            ui.label(RichText::new(&it.label).color(if selected { theme.accent } else { theme.text }));
                            if !it.detail.is_empty() {
                                ui.label(RichText::new(&it.detail).color(theme.muted).size(11.5));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                for k in it.keys.iter().rev() {
                                    ui.label(RichText::new(k).monospace().size(11.0).color(theme.muted));
                                }
                            });
                        })
                        .response;
                    let resp = ui.interact(resp.rect, ui.scope_id().with(("pick", i)), egui::Sense::click());
                    if selected {
                        ui.painter().rect_stroke(resp.rect.expand(2.0), 4.0, egui::Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
                        if down || up || pgdn || pgup {
                            resp.scroll_to_me(None);
                        }
                    }
                    if resp.clicked() {
                        picked = Some(it.action.clone());
                    }
                    prev_group = &it.group;
                }
                if shown.is_empty() {
                    ui.label(RichText::new("Nothing matches").color(theme.muted));
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(hint.as_str()).size(11.5).color(theme.muted));
            if enter && let Some(it) = shown.get(*cur) {
                picked = Some(it.action.clone());
            }
            // Delete removes the item unless it is deleting typed text.
            let delete = ui.input(|i| i.key_pressed(Key::Delete)) && (query.is_empty() || !r.has_focus());
            if delete && let Some(del) = shown.get(*cur).and_then(|it| it.delete.clone()) {
                let target = std::rc::Rc::as_ptr(&del) as *const () as usize;
                del(app);
                items.retain(|it| it.delete.as_ref().is_none_or(|d| std::rc::Rc::as_ptr(d) as *const () as usize != target));
                *cur = (*cur).min(items.len().saturating_sub(1));
            }
            if let Some(action) = picked {
                return match action {
                    ItemAction::Cmd(c) => {
                        cmds.push(c);
                        Outcome::Close
                    }
                    ItemAction::Go(p) => Outcome::Then(Box::new(move |app| {
                        let a = app.active;
                        app.load_dir(a, p, LoadOpts::default());
                    })),
                    ItemAction::Mount(dev) => Outcome::Then(Box::new(move |app| {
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
                    })),
                    ItemAction::Run(f) => Outcome::Then(Box::new(move |app| f(app))),
                    ItemAction::None => Outcome::Keep,
                };
            }
        }
        Kind::Preferences(p) => return super::prefs::show(app, ui, p),
        Kind::About => {
            ui.label(RichText::new(format!("Qommander {}", env!("CARGO_PKG_VERSION"))).strong());
            ui.label("A two-panel file manager for Linux, by QutritLogic.");
            ui.label("Copyright © 2026 Daniel Sandberg. Free software under the GNU GPL, version 3 or later.");
            ui.hyperlink_to("qutrit.se/qommander", "https://qutrit.se/qommander/");
            ui.add_space(4.0);
            ui.label(RichText::new("This is the native build (Rust + egui), a work in progress.").color(theme.muted));
            ui.add_space(8.0);
            if ui.button("Close").clicked() || enter {
                return Outcome::Close;
            }
        }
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
