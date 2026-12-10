// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Servers (SFTP) and Proton Drive: Connect (Ctrl+N), saved sites in Places, logging in (host key,
//! password, key passphrase), disconnecting, and editing a server's file (F4, uploaded on save).

use super::dialogs::{Dialog, Item, ItemAction, Kind, Outcome};
use super::{App, LoadOpts, fmt};
use crate::bus::Manager;
use eframe::egui::{self, Key, RichText};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A server saved in Places (settings.sites, as the web UI kept them).
#[derive(Clone, Default, PartialEq)]
pub struct Site {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_file: String,
    pub folder: String,
}

impl Site {
    fn from_value(v: &Value) -> Site {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let port = v["port"].as_u64().or_else(|| v["port"].as_str().and_then(|p| p.trim().parse().ok())).unwrap_or(22) as u16;
        Site {
            name: s("name"),
            host: s("host"),
            port: if port == 0 { 22 } else { port },
            user: s("user"),
            key_file: s("keyFile"),
            folder: s("folder"),
        }
    }

    fn to_value(&self) -> Value {
        json!({ "name": self.name, "host": self.host, "port": self.port, "user": self.user, "keyFile": self.key_file, "folder": self.folder })
    }

    /// The site's address, opening its folder (default: the login folder).
    pub fn url(&self) -> String {
        let f = self.folder.trim();
        let path = if f.is_empty() {
            "/~".to_string()
        } else if f.starts_with('/') {
            f.to_string()
        } else {
            format!("/~/{}", f.trim_start_matches('~').trim_start_matches('/'))
        };
        server_url(&self.user, &self.host, self.port, &path)
    }
}

/// sftp://user@host:port/path; user and port left out when empty or 22.
fn server_url(user: &str, host: &str, port: u16, path: &str) -> String {
    let h = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    let u = if user.is_empty() { String::new() } else { format!("{user}@") };
    let p = if port == 22 { String::new() } else { format!(":{port}") };
    format!("sftp://{u}{h}{p}{path}")
}

/// user, host, port of a server address; the user is empty when the address has none.
fn server_of(url: &str) -> Option<(String, String, u16)> {
    let rest = url.strip_prefix("sftp://")?;
    let auth = rest.split('/').next().unwrap_or("");
    let (user, hp) = auth.rsplit_once('@').map_or(("", auth), |(u, h)| (u, h));
    let (host, port) = if let Some(r) = hp.strip_prefix('[') {
        let (h, after) = r.split_once(']')?;
        (h.to_string(), after.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(22))
    } else {
        match hp.rsplit_once(':') {
            Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h.to_string(), p.parse().unwrap_or(22)),
            _ => (hp.to_string(), 22),
        }
    };
    (!host.is_empty()).then(|| (user.to_string(), host, port))
}

/// Whether two addresses are on the same server (a missing user matches any).
fn same_server(a: &str, b: &str) -> bool {
    match (server_of(a), server_of(b)) {
        (Some((ua, ha, pa)), Some((ub, hb, pb))) => ha == hb && pa == pb && (ua.is_empty() || ub.is_empty() || ua == ub),
        _ => false,
    }
}

pub fn sites(app: &App) -> Vec<Site> {
    app.settings.rest.get("sites").and_then(Value::as_array).map(|a| a.iter().map(Site::from_value).collect()).unwrap_or_default()
}

fn set_sites(app: &mut App, sites: &[Site]) {
    app.settings.rest.insert("sites".into(), Value::Array(sites.iter().map(Site::to_value).collect()));
    app.save_soon();
}

fn site_for(app: &App, url: &str) -> Option<Site> {
    let (user, host, port) = server_of(url)?;
    sites(app).into_iter().find(|s| s.host == host && s.port == port && (user.is_empty() || s.user.is_empty() || s.user == user))
}

type Done = Box<dyn FnOnce(&mut App, bool)>;

thread_local! {
    /// Logins in progress per server, so two panels opening one server ask only once.
    static LOGINS: RefCell<HashMap<String, Vec<Done>>> = RefCell::new(HashMap::new());
    /// Logins whose dialog was closed without an answer (Esc), finished at the next frame.
    static DROPPED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn finish(app: &mut App, key: &str, ok: bool) {
    let waiting = LOGINS.with(|l| l.borrow_mut().remove(key)).unwrap_or_default();
    for done in waiting {
        done(app, ok);
    }
}

/// Finishes logins whose dialog went away unanswered.
pub fn finish_dropped(app: &mut App) {
    let keys: Vec<String> = DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    for k in keys {
        finish(app, &k, false);
    }
}

/// The login dialogs; `answered` is set when they hand the login on.
pub struct Ask {
    key: String,
    url: String,
    login: crate::sftp::Login,
    answered: bool,
    first: bool,
    step: Step,
}

enum Step {
    HostKey { fingerprint: String, algorithm: String, known_hosts: String },
    Login { name: String, password: bool, keys: Vec<String>, error: Option<String>, pw: String, pps: Vec<String> },
    Proton,
}

impl Drop for Ask {
    fn drop(&mut self) {
        if !self.answered {
            DROPPED.with(|d| d.borrow_mut().push(self.key.clone()));
        }
    }
}

/// A folder failed to list because its server isn't connected (or Proton wants a sign-in):
/// logs in, then `then(app, true)` lists it again.
pub fn needs_login(err: &str) -> bool {
    err.starts_with("not connected: ") || err.starts_with(crate::proton::SIGNED_OUT)
}

pub fn login(app: &mut App, url: &str, err: &str, then: impl FnOnce(&mut App, bool) + 'static) {
    let proton = err.starts_with(crate::proton::SIGNED_OUT);
    let key = if proton { "proton".to_string() } else { crate::sftp::parse(url).map_or_else(|| url.to_string(), |(s, _)| s.authority()) };
    let started = LOGINS.with(|l| {
        let mut l = l.borrow_mut();
        let first = !l.contains_key(&key);
        l.entry(key.clone()).or_default().push(Box::new(then));
        first
    });
    if !started {
        return;
    }
    if proton {
        let ask = Ask { key, url: url.into(), login: Default::default(), answered: false, first: true, step: Step::Proton };
        app.dialogs.push(Dialog { title: "Sign in to Proton Drive".into(), kind: Kind::Server(Box::new(Server::Ask(ask))) });
        return;
    }
    let login = crate::sftp::Login { key_file: site_for(app, url).map(|s| s.key_file).filter(|k| !k.is_empty()), ..Default::default() };
    attempt(app, key, url.to_string(), login);
}

fn attempt(app: &mut App, key: String, url: String, login: crate::sftp::Login) {
    let (u, l) = (url.clone(), login.clone());
    app.spawn(
        move || crate::sftp::sftp_connect(u, l),
        move |app, r| {
            let name = server_of(&url).map_or_else(|| url.clone(), |(u, h, _)| if u.is_empty() { h } else { format!("{u}@{h}") });
            let step = match r {
                Ok(crate::sftp::Outcome::Connected { .. }) => return finish(app, &key, true),
                Ok(crate::sftp::Outcome::HostKey { fingerprint, algorithm, known_hosts }) => Step::HostKey { fingerprint, algorithm, known_hosts },
                Ok(crate::sftp::Outcome::Login { password, keys, error }) => {
                    let pps = vec![String::new(); keys.len()];
                    Step::Login { name, password, keys, error, pw: String::new(), pps }
                }
                Err(e) => {
                    app.dialogs.push(Dialog::errors(&format!("Can't connect to {name}"), vec![(String::new(), e)]));
                    return finish(app, &key, false);
                }
            };
            let title = match &step {
                Step::HostKey { .. } => format!("First connection to {}", server_of(&url).map_or(url.clone(), |s| s.1)),
                Step::Login { name, .. } => format!("Log in to {name}"),
                Step::Proton => String::new(),
            };
            let ask = Ask { key, url, login, answered: false, first: true, step };
            app.dialogs.push(Dialog { title, kind: Kind::Server(Box::new(Server::Ask(ask))) });
        },
    );
}

pub enum Server {
    Ask(Ask),
    /// Connect to a server, or change a saved one (`editing`: its place in the list).
    Connect {
        site: Site,
        host: String,
        port: String,
        editing: Option<usize>,
        first: bool,
    },
}

/// Ctrl+N, or "Edit" on a saved site.
pub fn connect_dialog(app: &mut App, editing: Option<usize>) {
    let site = editing.and_then(|i| sites(app).get(i).cloned()).unwrap_or(Site { port: 22, ..Default::default() });
    let title = if editing.is_some() { format!("Edit {}", site.name) } else { "Connect to server (SSH)".into() };
    let (host, port) = (site.host.clone(), site.port.to_string());
    app.dialogs.push(Dialog { title, kind: Kind::Server(Box::new(Server::Connect { site, host, port, editing, first: true })) });
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, focus: bool) -> egui::Response {
    ui.label(label);
    let r = ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(f32::INFINITY));
    if focus {
        r.request_focus();
    }
    ui.end_row();
    r
}

fn secret(ui: &mut egui::Ui, label: &str, value: &mut String, focus: bool) {
    ui.label(label);
    let r = ui.add(egui::TextEdit::singleline(value).password(true).desired_width(f32::INFINITY));
    if focus {
        r.request_focus();
    }
    ui.end_row();
}

fn buttons(ui: &mut egui::Ui, app: &App, ok: &str, danger: bool) -> (bool, bool) {
    let theme = &app.theme;
    let mut res = (false, false);
    ui.add_space(10.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let fill = if danger { theme.danger } else { theme.accent };
        if ui.add(egui::Button::new(RichText::new(ok).color(theme.on_accent).strong()).fill(fill).min_size(egui::vec2(90.0, 26.0))).clicked() {
            res.0 = true;
        }
        if ui.add(egui::Button::new("Cancel").min_size(egui::vec2(80.0, 26.0))).clicked() {
            res.1 = true;
        }
    });
    res
}

pub fn draw(app: &mut App, ui: &mut egui::Ui, s: &mut Server) -> Outcome {
    let theme = app.theme.clone();
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    match s {
        Server::Connect { site, host, port, editing, first } => {
            egui::Grid::new("connect").num_columns(2).spacing([10.0, 6.0]).min_col_width(90.0).show(ui, |ui| {
                field(ui, "Server", host, "host name or address, or user@host:port", *first);
                field(ui, "User name", &mut site.user, "the same as here", false);
                field(ui, "Port", port, "22", false);
                field(ui, "Folder", &mut site.folder, "the login folder (~)", false);
                field(ui, "Private key", &mut site.key_file, "the ssh-agent's keys and ~/.ssh/id_*", false);
                field(ui, "Name in Places", &mut site.name, "leave empty to not save it", false);
            });
            *first = false;
            ui.label(
                RichText::new(
                    "Logs in with your SSH agent or keys first, then asks for a password if the server allows one. Passwords are never saved.",
                )
                .size(11.5)
                .color(theme.muted),
            );
            let (ok, cancel) = buttons(ui, app, if editing.is_some() { "Save" } else { "Connect" }, false);
            if cancel {
                return Outcome::Close;
            }
            if !(ok || enter) {
                return Outcome::Keep;
            }
            // "anna@example.com:2222" in the server field fills in the rest.
            let typed = host.trim().to_string();
            let Some((user, h, p)) = server_of(&format!("sftp://{typed}")) else {
                app.error("Enter a server name or address");
                return Outcome::Keep;
            };
            let port_typed = typed.rsplit_once(':').is_some_and(|(_, p)| p.chars().all(|c| c.is_ascii_digit()));
            let mut entry = site.clone();
            entry.host = h;
            entry.port = if port_typed { p } else { port.trim().parse().unwrap_or(22) };
            if !user.is_empty() {
                entry.user = user;
            }
            entry.user = entry.user.trim().to_string();
            entry.name = entry.name.trim().to_string();
            entry.key_file = entry.key_file.trim().to_string();
            entry.folder = entry.folder.trim().to_string();
            let mut all = sites(app);
            if let Some(i) = *editing {
                if entry.name.is_empty() {
                    entry.name = all.get(i).map(|s| s.name.clone()).unwrap_or_default();
                }
                if i < all.len() {
                    all[i] = entry;
                }
                set_sites(app, &all);
                return Outcome::Close;
            }
            if !entry.name.is_empty() {
                all.push(entry.clone());
                set_sites(app, &all);
            }
            let url = entry.url();
            return Outcome::Then(Box::new(move |app| {
                let a = app.active;
                app.load_dir(a, url, LoadOpts::default());
            }));
        }
        Server::Ask(ask) => {
            let first = std::mem::replace(&mut ask.first, false);
            match &mut ask.step {
                Step::Proton => {
                    ui.label("Proton Drive asks you to sign in. Qommander starts Proton's proton-drive program, which opens your browser: sign in there, then come back here. Qommander never sees your password.");
                    let (ok, cancel) = buttons(ui, app, "Sign in", false);
                    if cancel {
                        return Outcome::Close;
                    }
                    if ok || enter {
                        ask.answered = true;
                        let key = ask.key.clone();
                        return Outcome::Then(Box::new(move |app| {
                            app.toast("Finish signing in to Proton Drive in your browser…");
                            app.spawn(crate::proton::proton_sign_in, move |app, r| match r {
                                Ok(()) => {
                                    app.toast("Signed in to Proton Drive");
                                    finish(app, &key, true);
                                }
                                Err(e) => {
                                    app.error(e);
                                    finish(app, &key, false);
                                }
                            });
                        }));
                    }
                }
                Step::HostKey { fingerprint, algorithm, known_hosts } => {
                    ui.label("This server isn't known yet. Check that its key fingerprint is the one the server's owner gave you, then trust it:");
                    ui.add_space(6.0);
                    egui::Frame::new().fill(theme.pane).corner_radius(4).inner_margin(8).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(format!("{algorithm}  {fingerprint}")).monospace()).wrap());
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Trusting adds it to {}, as ssh does. If the key ever changes, Qommander refuses to connect.",
                            fmt::tilde(known_hosts)
                        ))
                        .size(11.5)
                        .color(theme.muted),
                    );
                    let (ok, cancel) = buttons(ui, app, "Trust and connect", false);
                    if cancel {
                        return Outcome::Close;
                    }
                    if ok {
                        ask.answered = true;
                        let mut login = ask.login.clone();
                        login.trust = Some(fingerprint.clone());
                        let (key, url) = (ask.key.clone(), ask.url.clone());
                        return Outcome::Then(Box::new(move |app| attempt(app, key, url, login)));
                    }
                }
                Step::Login { name, password, keys, error, pw, pps } => {
                    if let Some(e) = error {
                        ui.label(RichText::new(e.as_str()).color(theme.danger));
                        ui.add_space(4.0);
                    }
                    egui::Grid::new("login").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        if *password {
                            secret(ui, &format!("Password for {name}"), pw, first);
                        }
                        for (i, k) in keys.iter().enumerate() {
                            secret(ui, &format!("Passphrase for {}", fmt::tilde(k)), &mut pps[i], first && !*password && i == 0);
                        }
                    });
                    if *password && !keys.is_empty() {
                        ui.label(RichText::new("Fill in one of them.").size(11.5).color(theme.muted));
                    }
                    let (ok, cancel) = buttons(ui, app, "Log in", false);
                    if cancel {
                        return Outcome::Close;
                    }
                    if ok || enter {
                        ask.answered = true;
                        let mut login = ask.login.clone();
                        login.password = Some(std::mem::take(pw)).filter(|p| !p.is_empty());
                        if let Some(i) = pps.iter().position(|p| !p.is_empty()) {
                            login.passphrase = Some(std::mem::take(&mut pps[i]));
                            login.key_file = Some(keys[i].clone());
                        }
                        let (key, url) = (ask.key.clone(), ask.url.clone());
                        return Outcome::Then(Box::new(move |app| attempt(app, key, url, login)));
                    }
                }
            }
        }
    }
    Outcome::Keep
}

/// Logs out of a server; panels showing it go home.
pub fn disconnect(app: &mut App, url: String) {
    for pi in 0..2 {
        if fmt::is_server(&app.panes[pi].tab().path) && same_server(&app.panes[pi].tab().path, &url) {
            app.load_dir(pi, "~".into(), LoadOpts::default());
        }
    }
    let host = server_of(&url).map(|s| s.1).unwrap_or_default();
    app.spawn(move || crate::sftp::sftp_disconnect(url), move |app, ()| app.toast(format!("Disconnected from {host}")));
}

fn run(f: impl Fn(&mut App) + 'static) -> ItemAction {
    ItemAction::Run(Rc::new(f))
}

/// The Servers and Proton Drive groups of Places, opening in panel `pi`.
pub fn place_lines(app: &App, m: &mut super::menu::Menu, pi: usize) {
    let go = move |path: String| {
        move |app: &mut App| {
            app.set_active(pi);
            app.load_dir(pi, path.clone(), LoadOpts::default());
        }
    };
    let open = crate::sftp::sftp_connected();
    let is_open = |url: &str| open.iter().any(|o| same_server(url, o));
    let all = sites(app);
    m.sep();
    m.header("Servers");
    for site in &all {
        let url = site.url();
        let port = if site.port == 22 { String::new() } else { format!(":{}", site.port) };
        let user = if site.user.is_empty() { String::new() } else { format!("{}@", site.user) };
        // Found by its details, not its place: the list may change while Places is open.
        let me = site.clone();
        let e = m.item(&format!("{} {}", if is_open(&url) { "●" } else { "○" }, site.name), "", go(url.clone()));
        e.kind = format!("{user}{}{port}", site.host);
        e.tip = "Enter opens it; Delete removes it from Places".into();
        e.delete = Some(Rc::new(move |app: &mut App| {
            let mut all = sites(app);
            if let Some(i) = all.iter().position(|s| *s == me) {
                all.remove(i);
                set_sites(app, &all);
            }
        }));
        if is_open(&url) {
            let u = url.clone();
            m.item("⏏ Disconnect", "", move |app| disconnect(app, u.clone())).class = super::menu::Class::Sub;
        }
    }
    for url in open.iter().filter(|u| !all.iter().any(|s| same_server(&s.url(), u))) {
        let label = format!("● {}", url.trim_start_matches("sftp://").trim_end_matches('/'));
        m.item(&label, "", go(format!("{url}~"))).kind = "connected".into();
        let u = url.clone();
        m.item("⏏ Disconnect", "", move |app| disconnect(app, u.clone())).class = super::menu::Class::Sub;
    }
    m.item("Connect to server…", "Ctrl+N", |app| connect_dialog(app, None));
    if !all.is_empty() {
        m.item("Edit a saved server…", "", pick_site);
    }
    m.sep();
    m.header("Proton Drive");
    let cli = app.settings.rest.get("protonCli").and_then(Value::as_str).map(str::to_string);
    if crate::proton::proton_status(cli, false).installed {
        m.item("My files", "", go("proton:/my-files".into())).kind = "Proton Drive".into();
        m.item("Shared with me", "", go("proton:/shared-with-me".into())).kind = "Proton Drive".into();
    } else {
        let e = m.item("Proton Drive", "", |app| app.error(super::prefs::PROTON_MISSING));
        e.kind = "needs proton-drive".into();
        e.class = super::menu::Class::Off;
        e.tip = super::prefs::PROTON_MISSING.into();
    }
}

/// Picks a saved server to change its details.
fn pick_site(app: &mut App) {
    let all = sites(app);
    if all.len() == 1 {
        return connect_dialog(app, Some(0));
    }
    let items = all
        .iter()
        .enumerate()
        .map(|(i, s)| Item::new("", &s.name, &s.host, run(move |app| connect_dialog(app, Some(i)))))
        .collect();
    let d = Dialog::pick("Edit a saved server", "Type part of a name", "Enter edits the server.", items);
    app.dialogs.push(d);
}

/// F4 (or Enter, `open`) on a server's file: downloads it, opens it, and uploads every save.
pub fn edit_remote(app: &mut App, path: String, open: bool) {
    if fmt::is_proton(&path) {
        app.error(format!("{} is on Proton Drive: copy it to this computer (F5) to open, view or edit it.", fmt::base_name(&path)));
        return;
    }
    let host = server_of(&path).map(|s| s.1).unwrap_or_default();
    app.toast(format!("Opening {} from {host}… Saved changes are uploaded.", fmt::base_name(&path)));
    let handle = app.handle.clone();
    app.spawn(
        move || crate::remote_edit::sftp_edit(handle.clone(), handle.state::<crate::remote_edit::Edits>(), path, open),
        |app, r| {
            if let Err(e) = r {
                app.error(e);
            }
        },
    );
}

/// remote-edit events: an edited copy was uploaded, failed, or the server's file changed meanwhile.
pub fn remote_edit_event(app: &mut App, p: &Value) {
    let url = p["url"].as_str().unwrap_or_default().to_string();
    let local = p["local"].as_str().unwrap_or_default().to_string();
    let host = server_of(&url).map(|s| s.1).unwrap_or_default();
    let name = fmt::base_name(&url).to_string();
    let where_ = format!("{name} on {host}");
    match p["status"].as_str().unwrap_or_default() {
        "uploaded" => {
            app.toast(format!("Saved {where_}"));
            for pi in 0..2 {
                if url.starts_with(&format!("{}/", app.panes[pi].tab().path)) {
                    app.refresh(pi);
                }
            }
        }
        "failed" => app.error(format!("Couldn't upload {where_}: {}. Save it again to retry.", p["error"].as_str().unwrap_or_default())),
        _ => {
            let text = format!(
                "Someone changed {where_} after you opened it. Upload your version anyway and replace theirs? If not, nothing is uploaded; your edits stay in the editor."
            );
            app.dialogs.push(Dialog::confirm(&format!("{name} changed on the server"), &text, "Replace with mine", true, move |app| {
                let h = app.handle.clone();
                std::thread::spawn(move || crate::remote_edit::sftp_edit_upload(h, local, true));
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(server_of("sftp://anna@example.com:2222/~/x"), Some(("anna".into(), "example.com".into(), 2222)));
        assert_eq!(server_of("sftp://[::1]:23/"), Some((String::new(), "::1".into(), 23)));
        assert_eq!(server_of("sftp://host"), Some((String::new(), "host".into(), 22)));
        assert!(same_server("sftp://host/~", "sftp://anna@host/"));
        assert!(!same_server("sftp://bob@host/", "sftp://anna@host/"));
        let s = Site { user: "anna".into(), host: "h".into(), port: 22, folder: "~/www".into(), ..Default::default() };
        assert_eq!(s.url(), "sftp://anna@h/~/www");
        assert_eq!(server_url("", "::1", 2222, "/"), "sftp://[::1]:2222/");
    }
}
