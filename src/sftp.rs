// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Files on SSH servers (SFTP). A remote path is written `sftp://user@host:port/abs/path`; the
//! user defaults to the local one and the port to 22. A connection stays open per server while
//! Qommander runs and reconnects by itself when it can log in without asking (agent, keys, or a
//! password given earlier in the session).
//!
//! Everything here is synchronous: the SSH work runs on this module's own tokio runtime and the
//! callers (commands, the copy engine) block on it from their worker threads.

use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey};
use russh::MethodKind;
use russh::keys::PublicKeyOrCertificate;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File as SftpFile;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

// ── addresses ─────────────────────────────────────────────────────────────────

#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct Site {
    pub user: String,
    pub host: String,
    pub port: u16,
}

impl Site {
    /// `user@host`, with `:port` unless it is 22.
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == 22 { format!("{}@{host}", self.user) } else { format!("{}@{host}:{}", self.user, self.port) }
    }

    pub fn url(&self, path: &str) -> String {
        format!("sftp://{}{path}", self.authority())
    }
}

fn local_user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "root".into())
}

/// Splits `sftp://user@host:port/path` into the server and a normalised absolute path.
pub fn parse(s: &str) -> Option<(Site, String)> {
    let rest = s.strip_prefix("sftp://")?;
    let (auth, path) = rest.find('/').map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
    let (user, hostport) = auth.rsplit_once('@').map_or((local_user(), auth), |(u, h)| (u.to_string(), h));
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (h, after) = v6.split_once(']')?;
        (h, after.strip_prefix(':').map_or(Some(22), |p| p.parse().ok())?)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (hostport, 22),
        }
    };
    if host.is_empty() || user.is_empty() {
        return None;
    }
    Some((Site { user, host: host.to_string(), port }, normalise(path)))
}

/// Lexically resolves `.` and `..`: "/a/./b/../c" → "/a/c".
pub fn normalise(path: &str) -> String {
    let mut out = PathBuf::from("/");
    for c in Path::new(path).components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out.to_string_lossy().into_owned()
}

pub fn is_remote(s: &str) -> bool {
    s.starts_with("sftp://")
}

// ── runtime ───────────────────────────────────────────────────────────────────

static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("sftp").enable_all().build().expect("tokio runtime")
});

/// Runs `f` to completion. From inside another async runtime, it blocks on a helper thread,
/// as a runtime can't be blocked on from within one.
fn block<F: Future + Send>(f: F) -> F::Output
where
    F::Output: Send,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|s| s.spawn(|| RT.block_on(f)).join().expect("sftp thread"))
    } else {
        RT.block_on(f)
    }
}

// ── errors ────────────────────────────────────────────────────────────────────

/// The message that tells the page to run the login flow for a server.
pub fn not_connected(site: &Site) -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, format!("not connected: {}", site.url("/")))
}

fn io_err(conn: &Conn, e: SftpError) -> io::Error {
    use io::ErrorKind::*;
    match e {
        SftpError::Status(s) => {
            let kind = match s.status_code {
                StatusCode::NoSuchFile => NotFound,
                StatusCode::PermissionDenied => PermissionDenied,
                StatusCode::Eof => UnexpectedEof,
                StatusCode::OpUnsupported => Unsupported,
                _ => Other,
            };
            let msg = if s.error_message.is_empty() { s.status_code.to_string() } else { s.error_message };
            io::Error::new(kind, msg)
        }
        // The connection went away: forget it, so the next use reconnects.
        SftpError::IO(_) | SftpError::Timeout => {
            drop_this(conn);
            io::Error::new(ConnectionAborted, format!("lost the connection to {}: {e}", conn.site.authority()))
        }
        other => io::Error::other(other.to_string()),
    }
}

// ── connections ───────────────────────────────────────────────────────────────

pub struct Conn {
    site: Site,
    sftp: SftpSession,
    handle: Handle<Client>,
    /// The login folder, where `~` points.
    pub home: String,
}

static POOL: LazyLock<Mutex<HashMap<Site, Arc<Conn>>>> = LazyLock::new(Default::default);
/// Held while connecting to a server.
static CONNECTING: LazyLock<Mutex<HashMap<Site, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
/// The last login that worked per server, so a dropped connection can come back by itself.
static LOGINS: LazyLock<Mutex<HashMap<Site, Login>>> = LazyLock::new(Default::default);

fn drop_conn(site: &Site) {
    POOL.lock().unwrap().remove(site);
}

/// Forgets this connection, if it is still the pool's one (a newer, working connection to
/// the same server stays).
fn drop_this(conn: &Conn) {
    let mut pool = POOL.lock().unwrap();
    if pool.get(&conn.site).is_some_and(|c| std::ptr::eq(&**c, conn)) {
        pool.remove(&conn.site);
    }
}

/// The open connection to `site`, reconnecting quietly if that needs no questions.
pub fn conn(site: &Site) -> io::Result<Arc<Conn>> {
    if let Some(c) = POOL.lock().unwrap().get(site).filter(|c| !c.handle.is_closed()).cloned() {
        return Ok(c);
    }
    // One connect per server at a time: callers arriving meanwhile wait for it and use it,
    // instead of each opening a connection (servers that limit new connections lock you out).
    let gate = CONNECTING.lock().unwrap().entry(site.clone()).or_default().clone();
    let _held = gate.lock().unwrap();
    if let Some(c) = POOL.lock().unwrap().get(site).filter(|c| !c.handle.is_closed()).cloned() {
        return Ok(c);
    }
    drop_conn(site);
    let login = LOGINS.lock().unwrap().get(site).cloned().unwrap_or_default();
    match connect(site, &login) {
        Ok(Outcome::Connected { .. }) => POOL.lock().unwrap().get(site).cloned().ok_or_else(|| not_connected(site)),
        _ => Err(not_connected(site)),
    }
}

pub struct Client {
    host: String,
    port: u16,
    trust: Option<String>,
    seen: Arc<Mutex<Option<HostKey>>>,
}

#[derive(Clone)]
enum HostKey {
    Unknown { fingerprint: String, algorithm: String },
    Changed { fingerprint: String, line: usize, file: PathBuf },
    Failed(String),
}

/// `~/.ssh/known_hosts`, or `QOMMANDER_KNOWN_HOSTS` (tests, so they don't touch the real one).
fn known_hosts() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = tests::KNOWN_HOSTS.lock().unwrap().clone() {
        return p;
    }
    std::env::var_os("QOMMANDER_KNOWN_HOSTS").map(PathBuf::from).unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".ssh/known_hosts"))
}

/// The user's known_hosts, and the system's.
fn known_hosts_files() -> Vec<PathBuf> {
    let mut files = vec![known_hosts()];
    if cfg!(not(test)) && std::env::var_os("QOMMANDER_KNOWN_HOSTS").is_none() {
        files.push(PathBuf::from("/etc/ssh/ssh_known_hosts"));
    }
    files
}

/// The host key types to ask a server for: those on file for it first, as OpenSSH does, so one
/// known by an RSA key alone isn't taken to have changed because it also has a newer one.
fn host_key_order(known: &[String]) -> Vec<russh::keys::Algorithm> {
    let mut order = russh::Preferred::DEFAULT.key.to_vec();
    order.sort_by_key(|a| {
        let name = if matches!(a, russh::keys::Algorithm::Rsa { .. }) { "ssh-rsa" } else { a.as_str() };
        !known.iter().any(|k| k == name)
    });
    order
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            *self.seen.lock().unwrap() = Some(HostKey::Failed("the server offers only a host certificate, which isn't supported".into()));
            return Ok(false);
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let path = known_hosts();
        // The key as known_hosts writes it: "algorithm base64".
        let openssh = key.to_openssh().unwrap_or_default();
        let mut parts = openssh.split_whitespace();
        let (alg, blob) = (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string());
        let files = known_hosts_files();
        let seen = match crate::known_hosts::check(&files, &self.host, self.port, &alg, &blob) {
            crate::known_hosts::Verdict::Known => return Ok(true),
            crate::known_hosts::Verdict::Unknown if self.trust.as_deref() == Some(fingerprint.as_str()) => {
                let config = dirs::home_dir().unwrap_or_default().join(".ssh/config");
                return match crate::known_hosts::learn(&path, &config, &self.host, self.port, &alg, &blob) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        *self.seen.lock().unwrap() = Some(HostKey::Failed(format!("couldn't add the key to {}: {e}", path.display())));
                        Ok(false)
                    }
                };
            }
            crate::known_hosts::Verdict::Unknown => HostKey::Unknown { fingerprint, algorithm: key.algorithm().to_string() },
            crate::known_hosts::Verdict::Changed { file, line } => HostKey::Changed { fingerprint, line, file },
            crate::known_hosts::Verdict::Revoked { file, line } => {
                HostKey::Failed(format!("this server's key is marked as revoked (line {line} of {}): not connecting", file.display()))
            }
        };
        *self.seen.lock().unwrap() = Some(seen);
        Ok(false)
    }
}

/// What the page knows to log in with. Empty fields are tried without (agent, key files).
#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct Login {
    pub password: Option<String>,
    pub passphrase: Option<String>,
    /// A host key fingerprint the user accepted.
    pub trust: Option<String>,
    /// A private key to use instead of the default ones in ~/.ssh.
    pub key_file: Option<String>,
}

#[derive(Serialize, Debug)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Outcome {
    #[serde(rename_all = "camelCase")]
    Connected { home: String },
    /// An unknown server: show the fingerprint and ask.
    #[serde(rename_all = "camelCase")]
    HostKey { fingerprint: String, algorithm: String, known_hosts: String },
    /// Keys didn't do it: ask for a password and/or the passphrase of these keys.
    #[serde(rename_all = "camelCase")]
    Login { password: bool, keys: Vec<String>, error: Option<String> },
}

/// Logs in to `site`, or says what is missing. A changed host key is an error, never a question.
pub fn connect(site: &Site, login: &Login) -> Result<Outcome, String> {
    block(connect_async(site.clone(), login.clone()))
}

async fn connect_async(site: Site, login: Login) -> Result<Outcome, String> {
    let config = client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        nodelay: true,
        preferred: russh::Preferred {
            key: host_key_order(&crate::known_hosts::algorithms(&known_hosts_files(), &site.host, site.port)).into(),
            ..russh::Preferred::DEFAULT
        },
        ..Default::default()
    };
    let seen = Arc::new(Mutex::new(None));
    let handler = Client { host: site.host.clone(), port: site.port, trust: login.trust.clone(), seen: seen.clone() };
    let addr = (site.host.as_str(), site.port);
    let connecting = tokio::time::timeout(Duration::from_secs(20), client::connect(Arc::new(config), addr, handler));
    let mut handle = match connecting.await {
        Err(_) => return Err(format!("{}: no answer within 20 s", site.authority())),
        Ok(Ok(h)) => h,
        Ok(Err(e)) => {
            return match seen.lock().unwrap().clone() {
                Some(HostKey::Unknown { fingerprint, algorithm }) => {
                    Ok(Outcome::HostKey { fingerprint, algorithm, known_hosts: known_hosts().to_string_lossy().into_owned() })
                }
                Some(HostKey::Changed { fingerprint, line, file }) => Err(format!(
                    "the host key of {} has CHANGED (now {fingerprint}). Someone may be intercepting the connection, or the server was \
                     reinstalled. If you know why it changed, remove line {line} of {} and connect again.",
                    site.host,
                    file.display()
                )),
                Some(HostKey::Failed(why)) => Err(format!("{}: {why}", site.authority())),
                None => Err(format!("{}: {e}", site.authority())),
            };
        }
    };
    // A server that stops answering during the login no longer holds the panel for minutes.
    let who = site.authority();
    let limit = |what: &'static str| {
        let who = who.clone();
        move |_| format!("{who}: no answer within 60 s while {what}")
    };
    let logging_in = tokio::time::timeout(Duration::from_secs(60), authenticate(&mut handle, &site, &login));
    match logging_in.await.map_err(limit("logging in"))?? {
        None => {}
        Some(need) => return Ok(need),
    }
    let opening = async {
        let channel = handle.channel_open_session().await.map_err(|e| e.to_string())?;
        channel.request_subsystem(true, "sftp").await.map_err(|e| e.to_string())?;
        SftpSession::new(channel.into_stream()).await.map_err(|e| format!("the server has no SFTP: {e}"))
    };
    let sftp = tokio::time::timeout(Duration::from_secs(60), opening).await.map_err(limit("starting SFTP"))??;
    sftp.set_timeout(60);
    let home = sftp.canonicalize(".").await.unwrap_or_else(|_| "/".into());
    let conn = Arc::new(Conn { site: site.clone(), sftp, handle, home: home.clone() });
    POOL.lock().unwrap().insert(site.clone(), conn);
    LOGINS.lock().unwrap().insert(site, Login { trust: None, ..login });
    Ok(Outcome::Connected { home })
}

/// Agent keys, then key files, then the password. None when logged in.
async fn authenticate(h: &mut Handle<Client>, site: &Site, login: &Login) -> Result<Option<Outcome>, String> {
    let user = site.user.as_str();
    let rsa_hash = |key: &PublicKey| key.algorithm().is_rsa();
    let mut methods: Option<Vec<MethodKind>> = None;
    let mut tried: Vec<PublicKey> = Vec::new();

    // 1. The ssh-agent (the desktop's keyring unlocks keys there at login).
    if login.key_file.is_none()
        && let Ok(mut agent) = AgentClient::connect_env().await
    {
        for id in agent.request_identities().await.unwrap_or_default() {
            let AgentIdentity::PublicKey { key, .. } = id else { continue };
            let hash = if rsa_hash(&key) { h.best_supported_rsa_hash().await.ok().flatten().flatten() } else { None };
            tried.push(key.clone());
            match h.authenticate_publickey_with(user, key, hash, &mut agent).await {
                Ok(russh::client::AuthResult::Success) => return Ok(None),
                Ok(russh::client::AuthResult::Failure { remaining_methods, .. }) => methods = Some(remaining_methods.to_vec()),
                Err(_) => {}
            }
        }
    }

    // 2. Key files: the one given, or the usual ones in ~/.ssh.
    let ssh = dirs::home_dir().unwrap_or_default().join(".ssh");
    let files: Vec<PathBuf> = match &login.key_file {
        Some(f) => vec![crate::fsops::expand(f)],
        None => ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|n| ssh.join(n)).filter(|p| p.exists()).collect(),
    };
    let mut locked = Vec::new();
    let mut error = None;
    for file in files {
        // A key the agent already offered won't do better from its file: don't ask for its passphrase.
        let public = std::fs::read_to_string(file.with_extension("pub")).ok().and_then(|s| PublicKey::from_openssh(&s).ok());
        if public.as_ref().is_some_and(|p| tried.iter().any(|t| t.key_data() == p.key_data())) {
            continue;
        }
        let key = match russh::keys::load_secret_key(&file, login.passphrase.as_deref()) {
            Ok(k) => k,
            Err(russh::keys::Error::KeyIsEncrypted) => {
                locked.push(file.to_string_lossy().into_owned());
                continue;
            }
            Err(e) => {
                if login.passphrase.is_some() {
                    locked.push(file.to_string_lossy().into_owned());
                    error = Some(format!("{}: {e}", file.display()));
                }
                continue;
            }
        };
        let hash = if key.algorithm().is_rsa() { h.best_supported_rsa_hash().await.ok().flatten().flatten() } else { None };
        match h.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await {
            Ok(russh::client::AuthResult::Success) => return Ok(None),
            Ok(russh::client::AuthResult::Failure { remaining_methods, .. }) => methods = Some(remaining_methods.to_vec()),
            Err(e) => error = Some(e.to_string()),
        }
    }

    // 3. The password, plainly or through keyboard-interactive (how PAM servers ask for it).
    if methods.is_none() {
        // Learn what the server accepts.
        if let Ok(russh::client::AuthResult::Failure { remaining_methods, .. }) = h.authenticate_none(user).await {
            methods = Some(remaining_methods.to_vec());
        } else if h.is_closed() {
            return Err(format!("{} closed the connection", site.authority()));
        }
    }
    let methods = methods.unwrap_or_default();
    let can_password = methods.contains(&MethodKind::Password) || methods.contains(&MethodKind::KeyboardInteractive);
    if let Some(pw) = login.password.as_deref().filter(|_| can_password) {
        if methods.contains(&MethodKind::Password)
            && let Ok(russh::client::AuthResult::Success) = h.authenticate_password(user, pw).await
        {
            return Ok(None);
        }
        if methods.contains(&MethodKind::KeyboardInteractive) && keyboard_interactive(h, user, pw).await {
            return Ok(None);
        }
        error = Some("wrong user name or password".into());
    }
    if !can_password && locked.is_empty() {
        return Err(format!(
            "{} didn't accept any of your keys{}",
            site.authority(),
            error.map(|e| format!(" ({e})")).unwrap_or_default()
        ));
    }
    Ok(Some(Outcome::Login { password: can_password, keys: locked, error }))
}

/// Answers every hidden prompt with the password.
async fn keyboard_interactive(h: &mut Handle<Client>, user: &str, password: &str) -> bool {
    let mut reply = h.authenticate_keyboard_interactive_start(user, None).await;
    for _ in 0..5 {
        match reply {
            Ok(KeyboardInteractiveAuthResponse::Success) => return true,
            Ok(KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. }) => {
                let answers = prompts.iter().map(|p| if p.echo { String::new() } else { password.to_string() }).collect();
                reply = h.authenticate_keyboard_interactive_respond(answers).await;
            }
            _ => return false,
        }
    }
    false
}

pub fn disconnect(site: &Site) {
    if let Some(c) = POOL.lock().unwrap().remove(site) {
        let _ = block(async move { c.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await });
    }
    // The password and passphrase are overwritten, not just dropped.
    if let Some(mut login) = LOGINS.lock().unwrap().remove(site) {
        for secret in [login.password.as_mut(), login.passphrase.as_mut()].into_iter().flatten() {
            unsafe { secret.as_bytes_mut().fill(0) };
        }
    }
}

pub fn connected() -> Vec<Site> {
    POOL.lock().unwrap().values().filter(|c| !c.handle.is_closed()).map(|c| c.site.clone()).collect()
}

// ── file operations ───────────────────────────────────────────────────────────

/// What the copy engine and listings need to know about a file.
#[derive(Clone, Debug)]
pub struct Meta {
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub mtime: i64,
    pub mode: u32,
}

fn meta_of(a: &FileAttributes) -> Meta {
    let mode = a.permissions.unwrap_or(0);
    let kind = mode & 0o170000;
    Meta {
        is_dir: kind == 0o040000,
        is_file: kind == 0o100000,
        is_symlink: kind == 0o120000,
        len: a.size.unwrap_or(0),
        mtime: a.mtime.unwrap_or(0) as i64,
        mode,
    }
}

impl Conn {
    pub fn site(&self) -> &Site {
        &self.site
    }

    /// `~` and `~/x` are relative to the login folder.
    pub fn path(&self, p: &str) -> String {
        match p.strip_prefix("/~") {
            Some("") => self.home.clone(),
            Some(rest) if rest.starts_with('/') => format!("{}{rest}", self.home.trim_end_matches('/')),
            _ => p.to_string(),
        }
    }

    fn run<T: Send, F: Future<Output = Result<T, SftpError>> + Send>(&self, f: F) -> io::Result<T> {
        block(f).map_err(|e| {
            // A closed session answers with odd errors ("session closed"): any error then means
            // the connection is gone, so it is forgotten and the next use reconnects.
            if self.handle.is_closed() {
                drop_this(self);
                io::Error::new(io::ErrorKind::ConnectionAborted, format!("lost the connection to {}: {e}", self.site.authority()))
            } else {
                io_err(self, e)
            }
        })
    }

    /// Whether the connection has gone away.
    pub fn closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub fn stat(&self, p: &str) -> io::Result<Meta> {
        self.run(self.sftp.metadata(self.path(p))).map(|a| meta_of(&a))
    }

    pub fn lstat(&self, p: &str) -> io::Result<Meta> {
        self.run(self.sftp.symlink_metadata(self.path(p))).map(|a| meta_of(&a))
    }

    /// Names and metadata in a folder (symlinks with their target's type and size).
    pub fn list(&self, dir: &str) -> io::Result<Vec<(String, Meta, bool)>> {
        let dir = self.path(dir);
        let entries = self.run(self.sftp.read_dir(dir.clone()))?;
        let entries: Vec<(String, Meta)> = entries.map(|e| (e.file_name(), meta_of(&e.metadata()))).filter(|(n, _)| plain_name(n)).collect();
        // Where the links lead is asked for many at a time: one by one, each is a trip to the server.
        let links: Vec<String> = entries.iter().filter(|(_, m)| m.is_symlink).map(|(n, _)| join(&dir, n)).collect();
        let mut targets = Vec::with_capacity(links.len());
        for some in links.chunks(64) {
            targets.extend(block(futures_util::future::join_all(some.iter().map(|p| self.sftp.metadata(p.clone())))));
        }
        let mut targets = targets.into_iter();
        Ok(entries
            .into_iter()
            .map(|(name, m)| {
                if !m.is_symlink {
                    return (name, m, false);
                }
                // One that leads nowhere shows as itself.
                let target = targets.next().and_then(Result::ok).map(|a| meta_of(&a));
                (name, target.unwrap_or(m), true)
            })
            .collect())
    }

    /// Paths of a folder's entries.
    pub fn read_dir(&self, dir: &str) -> io::Result<Vec<String>> {
        let dir = self.path(dir);
        let entries = self.run(self.sftp.read_dir(dir.clone()))?;
        Ok(entries.map(|e| e.file_name()).filter(|n| plain_name(n)).map(|n| join(&dir, &n)).collect())
    }

    pub fn mkdir_all(&self, p: &str) -> io::Result<()> {
        let p = self.path(p);
        if self.stat(&p).is_ok_and(|m| m.is_dir) {
            return Ok(());
        }
        if let Some(parent) = Path::new(&p).parent().filter(|q| q != &Path::new("/")) {
            self.mkdir_all(&parent.to_string_lossy())?;
        }
        match self.run(self.sftp.create_dir(p.clone())) {
            Err(e) if self.stat(&p).is_ok_and(|m| m.is_dir) => {
                let _ = e;
                Ok(())
            }
            r => r,
        }
    }

    pub fn create_new(&self, p: &str) -> io::Result<()> {
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        let f = self.run(self.sftp.open_with_flags(self.path(p), flags))?;
        block(f.close())
    }

    /// Renames, never replacing an existing file.
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        if self.lstat(to).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{to} already exists")));
        }
        self.run(self.sftp.rename(self.path(from), self.path(to)))
    }

    /// One rename request, whatever is at `to`: most servers then refuse (OpenSSH does), some
    /// replace it. For putting a finished copy in place, where either is fine.
    pub fn rename_plain(&self, from: &str, to: &str) -> io::Result<()> {
        self.run(self.sftp.rename(self.path(from), self.path(to)))
    }

    pub fn remove_file(&self, p: &str) -> io::Result<()> {
        self.run(self.sftp.remove_file(self.path(p)))
    }

    pub fn remove_dir(&self, p: &str) -> io::Result<()> {
        self.run(self.sftp.remove_dir(self.path(p)))
    }

    /// Removes a file, link or whole folder tree.
    pub fn remove_all(&self, p: &str) -> io::Result<()> {
        let p = self.path(p);
        let m = self.lstat(&p)?;
        if !m.is_dir {
            return self.remove_file(&p);
        }
        for child in self.read_dir(&p)? {
            self.remove_all(&child)?;
        }
        self.run(self.sftp.remove_dir(p))
    }

    pub fn read_link(&self, p: &str) -> io::Result<String> {
        self.run(self.sftp.read_link(self.path(p)))
    }

    /// The path `p` leads to through links (`p` itself when it is none).
    pub fn follow(&self, p: &str) -> io::Result<String> {
        let mut at = p.to_string();
        for _ in 0..40 {
            if !self.lstat(&at)?.is_symlink {
                return Ok(at);
            }
            let to = self.read_link(&at)?;
            at = match at.rsplit_once('/') {
                Some((dir, _)) if !to.starts_with('/') => format!("{dir}/{to}"),
                _ => to,
            };
        }
        Err(io::Error::other(format!("{p}: too many links")))
    }

    /// Makes `link` point to `target`. OpenSSH's server takes the two the other way round from
    /// the SFTP draft, and russh-sftp sends them in draft order, so swap them.
    pub fn symlink(&self, target: &str, link: &str) -> io::Result<()> {
        self.run(self.sftp.symlink(target.to_string(), self.path(link)))
    }

    /// Sets permissions and modification time, as far as the server allows.
    pub fn set_attrs(&self, p: &str, mode: Option<u32>, mtime: Option<SystemTime>) -> io::Result<()> {
        let mut a = FileAttributes::empty();
        a.permissions = mode.map(|m| m & 0o7777);
        if let Some(t) = mtime {
            let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
            (a.mtime, a.atime) = (Some(secs), Some(secs));
        }
        self.run(self.sftp.set_metadata(self.path(p), a))
    }

    /// Free bytes, if the server tells (OpenSSH does).
    pub fn free_space(&self, p: &str) -> Option<u64> {
        let v = self.run(self.sftp.fs_info(self.path(p))).ok()??;
        Some(v.blocks_avail.saturating_mul(v.fragment_size))
    }

    /// Reads from `offset` on.
    pub fn open_read(self: &Arc<Self>, p: &str, offset: u64) -> io::Result<RemoteRead> {
        let mut f = self.run(self.sftp.open(self.path(p)))?;
        if offset > 0 {
            block(f.seek(SeekFrom::Start(offset)))?;
        }
        Ok(RemoteRead { conn: self.clone(), file: Some(f) })
    }

    /// Writes a new file, or (offset > 0) continues an existing one from `offset`.
    pub fn open_write(self: &Arc<Self>, p: &str, offset: u64) -> io::Result<RemoteWrite> {
        let flags = if offset == 0 { OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE } else { OpenFlags::WRITE };
        let mut f = self.run(self.sftp.open_with_flags(self.path(p), flags))?;
        if offset > 0 {
            block(f.seek(SeekFrom::Start(offset)))?;
        }
        Ok(RemoteWrite { conn: self.clone(), file: Some(f), path: self.path(p) })
    }

    /// Up to `limit` bytes from the start of a file.
    pub fn read_head(self: &Arc<Self>, p: &str, limit: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.open_read(p, 0)?.take(limit).read_to_end(&mut out)?;
        Ok(out)
    }
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// A remote file read synchronously. Requests are pipelined by russh-sftp underneath.
pub struct RemoteRead {
    conn: Arc<Conn>,
    file: Option<SftpFile>,
}

impl Read for RemoteRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("closed"))?;
        block(f.read(buf)).map_err(|e| lost(&self.conn, e))
    }
}

impl Seek for RemoteRead {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("closed"))?;
        block(f.seek(pos))
    }
}

impl Drop for RemoteRead {
    fn drop(&mut self) {
        if let Some(f) = self.file.take() {
            let _ = block(f.close());
        }
    }
}

/// A remote file written synchronously. `finish` sets its time and permissions.
pub struct RemoteWrite {
    conn: Arc<Conn>,
    file: Option<SftpFile>,
    path: String,
}

impl Write for RemoteWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("closed"))?;
        block(f.write(buf)).map_err(|e| lost(&self.conn, e))
    }

    fn flush(&mut self) -> io::Result<()> {
        let f = self.file.as_mut().ok_or_else(|| io::Error::other("closed"))?;
        block(f.flush()).map_err(|e| lost(&self.conn, e))
    }
}

impl RemoteWrite {
    /// Waits for every write to land, closes the file, then sets its mode and time.
    pub fn finish(mut self, mode: Option<u32>, mtime: Option<SystemTime>) -> io::Result<()> {
        let f = self.file.take().ok_or_else(|| io::Error::other("closed"))?;
        let conn = self.conn.clone();
        block(async move {
            let mut f = f;
            f.flush().await?;
            f.shutdown().await?;
            f.close().await
        })
        .map_err(|e| lost(&conn, e))?;
        // Some servers refuse to change times or modes; the data is what matters.
        let _ = self.conn.set_attrs(&self.path, mode, mtime);
        Ok(())
    }
}

impl Drop for RemoteWrite {
    fn drop(&mut self) {
        if let Some(f) = self.file.take() {
            let _ = block(f.close());
        }
    }
}

/// I/O errors from a file handle: a broken connection is forgotten so it reconnects.
fn lost(conn: &Conn, e: io::Error) -> io::Error {
    let gone = matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::TimedOut)
        || e.to_string().contains("session closed");
    if gone {
        drop_this(conn);
        return io::Error::new(io::ErrorKind::ConnectionAborted, format!("lost the connection to {}: {e}", conn.site.authority()));
    }
    e
}

/// A name a server may give a folder entry: not empty, ".", "..", and without "/" or NUL. A
/// server sending others (broken or hostile) would make paths point elsewhere or loop.
fn plain_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains('/') && !n.contains('\0')
}

/// The connection and path for an `sftp://` address; None for local paths.
pub fn open(url: &str) -> Option<io::Result<(Arc<Conn>, String)>> {
    let (site, path) = parse(url)?;
    Some(conn(&site).map(|c| {
        let p = c.path(&path);
        (c, p)
    }))
}

/// Bytes, files and folders below a remote folder.
pub fn tree_size(c: &Conn, p: &str) -> io::Result<(u64, u64, u64)> {
    let (mut bytes, mut files, mut dirs) = (0, 0, 0);
    let mut todo = vec![p.to_string()];
    while let Some(dir) = todo.pop() {
        for (name, m, link) in c.list(&dir)? {
            if m.is_dir && !link {
                dirs += 1;
                todo.push(join(&dir, &name));
            } else {
                files += 1;
                bytes += if link { 0 } else { m.len };
            }
        }
    }
    Ok((bytes, files, dirs))
}

// ── commands ──────────────────────────────────────────────────────────────────

pub fn sftp_connect(url: String, login: Login) -> Result<Outcome, String> {
    let (site, _) = parse(&url).ok_or_else(|| format!("not a server address: {url}"))?;
    connect(&site, &login)
}

pub fn sftp_disconnect(url: String) {
    if let Some((site, _)) = parse(&url) {
        disconnect(&site);
    }
}

/// Servers with an open connection, as `sftp://user@host/` URLs.
pub fn sftp_connected() -> Vec<String> {
    connected().iter().map(|s| s.url("/")).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Replaces known_hosts for one test (a changed host key).
    pub static KNOWN_HOSTS: Mutex<Option<PathBuf>> = Mutex::new(None);

    #[test]
    fn asks_first_for_the_host_key_types_on_file() {
        let first = |known: &[&str]| host_key_order(&known.iter().map(|k| k.to_string()).collect::<Vec<_>>())[0].as_str().to_string();
        assert_eq!(first(&[]), "ssh-ed25519");
        assert!(first(&["ssh-rsa"]).contains("rsa"));
        assert_eq!(first(&["ecdsa-sha2-nistp384"]), "ecdsa-sha2-nistp384");
        assert_eq!(first(&["ssh-rsa", "ssh-ed25519"]), "ssh-ed25519");
        let f = std::env::temp_dir().join(format!("qommander-kh-types-{}", std::process::id()));
        std::fs::write(&f, "# c\nhost ssh-rsa AAAA\n@revoked host ssh-ed25519 AAAA\nother ssh-ed25519 AAAA\n").unwrap();
        assert_eq!(crate::known_hosts::algorithms(std::slice::from_ref(&f), "host", 22), ["ssh-rsa"]);
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn parses_addresses() {
        let (s, p) = parse("sftp://anna@example.com:2222/home/anna/../x/").unwrap();
        assert_eq!((s.user.as_str(), s.host.as_str(), s.port, p.as_str()), ("anna", "example.com", 2222, "/home/x"));
        let (s, p) = parse("sftp://example.com").unwrap();
        assert_eq!((s.port, p.as_str(), s.user), (22, "/", local_user()));
        let (s, _) = parse("sftp://bo@[::1]:23/").unwrap();
        assert_eq!((s.host.as_str(), s.port), ("::1", 23));
        assert_eq!(s.url("/a"), "sftp://bo@[::1]:23/a");
        assert!(parse("sftp://").is_none() && parse("/local").is_none() && parse("sftp://h:x/").is_none());
        assert_eq!(Site { user: "a".into(), host: "h".into(), port: 22 }.url("/"), "sftp://a@h/");
    }

    /// The test server from QOMMANDER_TEST_SFTP ("sftp://user@127.0.0.1:2222/some/dir"), logged
    /// in with the key in QOMMANDER_TEST_SFTP_KEY and its host key trusted in a scratch
    /// known_hosts. None when not set up.
    pub fn test_server() -> Option<(Arc<Conn>, String)> {
        let url = std::env::var("QOMMANDER_TEST_SFTP").ok()?;
        let key = std::env::var("QOMMANDER_TEST_SFTP_KEY").ok()?;
        assert!(std::env::var_os("QOMMANDER_KNOWN_HOSTS").is_some(), "set QOMMANDER_KNOWN_HOSTS to a scratch file");
        let (site, dir) = parse(&url).unwrap();
        let mut login = Login { key_file: Some(key), ..Default::default() };
        loop {
            match connect(&site, &login).unwrap() {
                Outcome::Connected { .. } => break,
                Outcome::HostKey { fingerprint, .. } => login.trust = Some(fingerprint),
                other => panic!("{other:?}"),
            }
        }
        Some((conn(&site).unwrap(), dir))
    }

    #[test]
    fn remote_file_operations() {
        let Some((c, base)) = test_server() else { return };
        let dir = join(&base, &format!("ops-{}", std::process::id()));
        let _ = c.remove_all(&dir);
        c.mkdir_all(&join(&dir, "a/b")).unwrap();
        c.create_new(&join(&dir, "a/new.txt")).unwrap();
        assert!(c.create_new(&join(&dir, "a/new.txt")).is_err(), "create_new never replaces");
        let mut w = c.open_write(&join(&dir, "a/data.bin"), 0).unwrap();
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        w.write_all(&data).unwrap();
        let t = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        w.finish(Some(0o640), Some(t)).unwrap();
        let m = c.stat(&join(&dir, "a/data.bin")).unwrap();
        assert_eq!((m.len, m.mtime, m.mode & 0o777, m.is_file), (3_000_000, 1_600_000_000, 0o640, true));
        let mut back = Vec::new();
        c.open_read(&join(&dir, "a/data.bin"), 0).unwrap().read_to_end(&mut back).unwrap();
        assert!(back == data, "read back what was written");
        let mut tail = Vec::new();
        c.open_read(&join(&dir, "a/data.bin"), 2_999_990).unwrap().read_to_end(&mut tail).unwrap();
        assert_eq!(tail, data[2_999_990..]);
        // Continue a partial file.
        let mut w = c.open_write(&join(&dir, "a/part.bin"), 0).unwrap();
        w.write_all(&data[..1000]).unwrap();
        w.finish(None, None).unwrap();
        let mut w = c.open_write(&join(&dir, "a/part.bin"), 1000).unwrap();
        w.write_all(&data[1000..5000]).unwrap();
        w.finish(None, None).unwrap();
        assert_eq!(c.read_head(&join(&dir, "a/part.bin"), 10_000).unwrap(), data[..5000]);
        c.symlink("data.bin", &join(&dir, "a/link")).unwrap();
        assert_eq!(c.read_link(&join(&dir, "a/link")).unwrap(), "data.bin");
        let list = c.list(&join(&dir, "a")).unwrap();
        let link = list.iter().find(|e| e.0 == "link").unwrap();
        assert!(link.2 && link.1.is_file && link.1.len == 3_000_000, "links show their target");
        assert!(c.rename(&join(&dir, "a/new.txt"), &join(&dir, "a/data.bin")).is_err(), "rename never replaces");
        c.rename(&join(&dir, "a/new.txt"), &join(&dir, "a/renamed.txt")).unwrap();
        assert!(c.free_space(&dir).is_some());
        assert!(c.stat("/~").unwrap().is_dir, "~ is the login folder");
        c.remove_all(&dir).unwrap();
        assert_eq!(c.stat(&dir).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    /// Passphrase prompts and a changed host key, against the test server.
    #[test]
    fn login_flows() {
        let Some((c, _)) = test_server() else { return };
        // Its own name for the server, so logging out doesn't disturb the other tests' connection.
        let site = Site { host: "localhost".into(), ..c.site.clone() };
        let pp = std::env::var("QOMMANDER_TEST_SFTP_KEY").unwrap() + "_pp";
        let login = |passphrase: Option<&str>| Login { key_file: Some(pp.clone()), passphrase: passphrase.map(String::from), ..Default::default() };
        if let Outcome::HostKey { fingerprint, .. } = connect(&site, &login(None)).unwrap() {
            connect(&site, &Login { trust: Some(fingerprint), ..login(None) }).unwrap();
        }
        match connect(&site, &login(None)).unwrap() {
            Outcome::Login { password: false, keys, error: None } => assert_eq!(keys, vec![pp.clone()]),
            other => panic!("{other:?}"),
        }
        match connect(&site, &login(Some("wrong"))).unwrap() {
            Outcome::Login { keys, error: Some(_), .. } => assert_eq!(keys, vec![pp.clone()]),
            other => panic!("{other:?}"),
        }
        assert!(matches!(connect(&site, &login(Some("secret"))).unwrap(), Outcome::Connected { .. }));
        // A known_hosts that records another key for this server: refused, with the line to fix.
        let kh = std::env::temp_dir().join(format!("qommander-kh-{}", std::process::id()));
        let other = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        std::fs::write(&kh, format!("[{}]:{} ssh-ed25519 {other}\n", site.host, site.port)).unwrap();
        *KNOWN_HOSTS.lock().unwrap() = Some(kh.clone());
        let changed = connect(&site, &login(Some("secret")));
        *KNOWN_HOSTS.lock().unwrap() = None;
        let _ = std::fs::remove_file(&kh);
        let msg = changed.unwrap_err();
        assert!(msg.contains("CHANGED") && msg.contains("line 1"), "{msg}");
    }
}
