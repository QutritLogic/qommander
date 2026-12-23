// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Host keys of SSH servers, read from `~/.ssh/known_hosts` and `/etc/ssh/ssh_known_hosts`
//! the way OpenSSH reads them: fields split on spaces or tabs, hashed host names
//! (`|1|salt|hash`), patterns with `*`, `?` and `!`, `[host]:port` for other ports, and the
//! `@revoked` and `@cert-authority` markers. A server with entries none of which match the
//! key it offers (whatever their key type) has CHANGED, never "unknown": offering to trust it
//! would let someone in the middle through. A key learned is written hashed when
//! `~/.ssh/config` says `HashKnownHosts yes`, as OpenSSH would.

use base64::Engine;
use sha1::{Digest, Sha1};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// An entry for this server has this key.
    Known,
    /// No entry names this server.
    Unknown,
    /// Entries name this server, none with this key: the first such entry.
    Changed { file: PathBuf, line: usize },
    /// This key is marked @revoked.
    Revoked { file: PathBuf, line: usize },
}

/// The name a known_hosts entry uses for a server: `host`, or `[host]:port` off port 22.
fn host_name(host: &str, port: u16) -> String {
    if port == 22 { host.to_string() } else { format!("[{host}]:{port}") }
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// HMAC-SHA1, which hashed host names use.
fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |x: u8| k.iter().map(|b| b ^ x).collect::<Vec<u8>>();
    let inner = Sha1::new().chain_update(pad(0x36)).chain_update(msg).finalize();
    Sha1::new().chain_update(pad(0x5c)).chain_update(inner).finalize().into()
}

/// `*` and `?` wildcards, case-insensitive, as OpenSSH matches host patterns.
fn wildcard(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

/// Whether an entry's host field names `name`: a hashed name, or a list of patterns where
/// one must match and none of the negated ones (`!pattern`).
fn names(field: &str, name: &str) -> bool {
    if let Some(rest) = field.strip_prefix("|1|") {
        let Some((salt, hash)) = rest.split_once('|') else { return false };
        let (Ok(salt), Ok(hash)) = (b64().decode(salt), b64().decode(hash)) else { return false };
        return hmac_sha1(&salt, name.as_bytes()).as_slice() == hash.as_slice();
    }
    let mut hit = false;
    for p in field.split(',') {
        if let Some(neg) = p.strip_prefix('!') {
            if wildcard(neg, name) {
                return false;
            }
        } else if wildcard(p, name) {
            hit = true;
        }
    }
    hit
}

/// The key types the files have for this server.
pub fn algorithms(files: &[PathBuf], host: &str, port: u16) -> Vec<String> {
    let name = host_name(host, port);
    let mut found = Vec::new();
    for text in files.iter().filter_map(|f| std::fs::read_to_string(f).ok()) {
        for line in text.lines().map(str::trim).filter(|l| !l.starts_with(['#', '@'])) {
            let mut fields = line.split_whitespace();
            if let (Some(hosts), Some(alg)) = (fields.next(), fields.next())
                && names(hosts, &name)
            {
                found.push(alg.to_string());
            }
        }
    }
    found
}

/// Checks the key a server offers (`algorithm`, base64 `blob`) against the files, in order.
pub fn check(files: &[PathBuf], host: &str, port: u16, algorithm: &str, blob: &str) -> Verdict {
    let name = host_name(host, port);
    let (mut known, mut other) = (false, None);
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let mut first = fields.next().unwrap_or_default();
            let marker = first.strip_prefix('@').map(str::to_string);
            if marker.is_some() {
                first = fields.next().unwrap_or_default();
            }
            let (Some(alg), Some(key)) = (fields.next(), fields.next()) else { continue };
            if !names(first, &name) {
                continue;
            }
            let same = alg == algorithm && key == blob;
            match marker.as_deref() {
                Some("revoked") if same => return Verdict::Revoked { file: file.clone(), line: i + 1 },
                Some(_) => {} // @revoked of another key, @cert-authority: certificates aren't used
                None if same => known = true,
                None => {
                    other.get_or_insert((file.clone(), i + 1));
                }
            }
        }
    }
    match (known, other) {
        (true, _) => Verdict::Known,
        (false, Some((file, line))) => Verdict::Changed { file, line },
        (false, None) => Verdict::Unknown,
    }
}

/// Whether `~/.ssh/config` asks for hashed known_hosts entries.
fn hash_wanted(config: &Path) -> bool {
    std::fs::read_to_string(config).is_ok_and(|t| {
        t.lines().any(|l| {
            let mut w = l.split_whitespace();
            w.next().is_some_and(|k| k.eq_ignore_ascii_case("HashKnownHosts")) && w.next().is_some_and(|v| v.eq_ignore_ascii_case("yes"))
        })
    })
}

/// Adds the server's key to `file`, hashed if `config` says so.
pub fn learn(file: &Path, config: &Path, host: &str, port: u16, algorithm: &str, blob: &str) -> std::io::Result<()> {
    let name = host_name(host, port);
    let field = if hash_wanted(config) {
        let mut salt = [0u8; 20];
        std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut salt))?;
        format!("|1|{}|{}", b64().encode(salt), b64().encode(hmac_sha1(&salt, name.as_bytes())))
    } else {
        name
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let needs_newline = std::fs::read(file).is_ok_and(|b| !b.is_empty() && !b.ends_with(b"\n"));
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    if needs_newline {
        f.write_all(b"\n")?;
    }
    writeln!(f, "{field} {algorithm} {blob}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const RSA: &str = "AAAAB3NzaC1yc2EAAAADAQABAAABAQDexample";

    fn file(name: &str, text: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("qommander-kh-{name}-{}", std::process::id()));
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn hmac_matches_openssh() {
        // `ssh-keygen -H` style: a known salt and host give this hash.
        let salt = b64().decode("dGVzdHNhbHR0ZXN0c2FsdHRlc3Q=").unwrap();
        let h = hmac_sha1(&salt, b"example.com");
        assert_eq!(h.len(), 20);
        let line = format!("|1|{}|{} ssh-ed25519 {ED}\n", b64().encode(&salt), b64().encode(h));
        let f = file("hashed", &line);
        assert_eq!(check(std::slice::from_ref(&f), "example.com", 22, "ssh-ed25519", ED), Verdict::Known);
        assert_eq!(check(std::slice::from_ref(&f), "other.com", 22, "ssh-ed25519", ED), Verdict::Unknown);
        std::fs::remove_file(f).unwrap();
        // Lines hashed by OpenSSH's own `ssh-keygen -H` (port 22, and [host]:2222).
        let f = file(
            "ssh-keygen",
            &format!(
                "|1|fuYgqBBkxbSjnDs3774J3DC/96E=|wNF5sJB52vyh8R3Zjonix39a5dk= ssh-ed25519 {ED}\n\
                 |1|oYZD0vW4ElMVfW+wLkrU3zdQFVg=|v/eq+qjj3HQmzBwznGf4BAYAGr4= ssh-ed25519 {ED}\n"
            ),
        );
        assert_eq!(check(std::slice::from_ref(&f), "example.com", 22, "ssh-ed25519", ED), Verdict::Known);
        assert_eq!(check(std::slice::from_ref(&f), "example.com", 2222, "ssh-ed25519", ED), Verdict::Known);
        assert_eq!(check(std::slice::from_ref(&f), "example.com", 2200, "ssh-ed25519", ED), Verdict::Unknown);
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn reads_like_openssh() {
        let f = file(
            "cases",
            &format!(
                "# comment\n\
                 host1\tssh-ed25519\t{ED}\n\
                 [host2]:2222 ssh-ed25519 {ED}\n\
                 host3 ssh-rsa {RSA}\n\
                 host4 ssh-ed25519 AAAAstale\n\
                 host4 ssh-ed25519 {ED}\n\
                 *.lan,!nas.lan ssh-ed25519 {ED}\n\
                 @revoked host5 ssh-ed25519 {ED}\n\
                 host5 ssh-ed25519 {ED}\n\
                 @cert-authority *.corp ssh-ed25519 {ED}\n"
            ),
        );
        let fs = std::slice::from_ref(&f);
        let v = |h: &str, port: u16, alg: &str, key: &str| check(fs, h, port, alg, key);
        assert_eq!(v("host1", 22, "ssh-ed25519", ED), Verdict::Known, "tabs separate fields");
        assert_eq!(v("host2", 2222, "ssh-ed25519", ED), Verdict::Known, "[host]:port");
        assert_eq!(v("host2", 22, "ssh-ed25519", ED), Verdict::Unknown, "another port is another server");
        assert!(matches!(v("host3", 22, "ssh-ed25519", ED), Verdict::Changed { line: 4, .. }), "another key type is a change, not a new server");
        assert_eq!(v("host4", 22, "ssh-ed25519", ED), Verdict::Known, "a stale line doesn't hide the right one");
        assert_eq!(v("pc.lan", 22, "ssh-ed25519", ED), Verdict::Known, "wildcards");
        assert_eq!(v("nas.lan", 22, "ssh-ed25519", ED), Verdict::Unknown, "negated");
        assert!(matches!(v("host5", 22, "ssh-ed25519", ED), Verdict::Revoked { line: 8, .. }), "revoked wins");
        assert_eq!(v("x.corp", 22, "ssh-ed25519", ED), Verdict::Unknown, "a CA line isn't a host key");
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn learns_hashed_when_asked() {
        let kh = std::env::temp_dir().join(format!("qommander-kh-learn-{}", std::process::id()));
        let _ = std::fs::remove_file(&kh);
        let cfg = file("cfg", "Host *\n    HashKnownHosts yes\n");
        learn(&kh, &cfg, "vps.example", 22, "ssh-ed25519", ED).unwrap();
        let text = std::fs::read_to_string(&kh).unwrap();
        assert!(text.starts_with("|1|") && !text.contains("vps.example"), "{text}");
        assert_eq!(check(std::slice::from_ref(&kh), "vps.example", 22, "ssh-ed25519", ED), Verdict::Known);
        let plain = file("cfg-plain", "");
        learn(&kh, &plain, "other", 2200, "ssh-ed25519", ED).unwrap();
        assert!(std::fs::read_to_string(&kh).unwrap().contains("[other]:2200 ssh-ed25519"));
        for p in [kh, cfg, plain] {
            std::fs::remove_file(p).unwrap();
        }
    }
}
