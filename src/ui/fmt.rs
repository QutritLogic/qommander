// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Formatting and small path and name helpers, shared by the panels and dialogs.

use std::cmp::Ordering;

/// 1023 B, 1.5 KB, 12 MB …
pub fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    v /= 1024.0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 { format!("{v:.1} {}", units[i]) } else { format!("{v:.0} {}", units[i]) }
}

/// 1234567 → "1,234,567".
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Local time as "2026-12-10 14:05".
pub fn date(t: i64) -> String {
    if t == 0 {
        return String::new();
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = t as libc::time_t;
    if unsafe { libc::localtime_r(&tt, &mut tm) }.is_null() {
        return String::new();
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

/// "drwxr-xr-x", with l for a link.
pub fn mode(is_dir: bool, is_link: bool, mode: u32) -> String {
    let rwx = b"rwxrwxrwx";
    let mut s = String::with_capacity(10);
    s.push(if is_link {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    for (i, c) in rwx.iter().enumerate() {
        s.push(if mode & (1 << (8 - i)) != 0 { *c as char } else { '-' });
    }
    s
}

/// m:ss or h:mm:ss.
pub fn duration_ms(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// An ETA in words: "12 s", "3 min", "1 h 5 min".
pub fn eta(s: f64) -> String {
    if !s.is_finite() || s < 0.0 {
        return String::new();
    }
    let s = s.round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s.div_ceil(60))
    } else {
        format!("{} h {} min", s / 3600, s / 60 % 60)
    }
}

// ── paths ─────────────────────────────────────────────────────────────────

pub fn is_server(p: &str) -> bool {
    p.starts_with("sftp://")
}

pub fn is_proton(p: &str) -> bool {
    p.starts_with("proton:/")
}

pub fn is_remote(p: &str) -> bool {
    is_server(p) || is_proton(p)
}

/// `/`, `proton:/` or a server's `sftp://host/`.
pub fn is_root(p: &str) -> bool {
    if p == "/" || p == "proton:/" {
        return true;
    }
    p.strip_prefix("sftp://").is_some_and(|rest| rest.ends_with('/') && rest.matches('/').count() == 1)
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// A name typed in a dialog: absolute (/…, ~… or a server) as it is, otherwise inside `dir`.
pub fn resolve(dir: &str, name: &str) -> String {
    if name.starts_with('/') || name == "~" || name.starts_with("~/") || is_remote(name) { name.to_string() } else { join(dir, name) }
}

pub fn parent(p: &str) -> String {
    if is_root(p) {
        return p.to_string();
    }
    let up = match p.rfind('/') {
        Some(i) => &p[..i],
        None => "",
    };
    if up == "proton:" {
        return "proton:/".into();
    }
    if let Some(rest) = up.strip_prefix("sftp://")
        && !rest.contains('/')
    {
        return format!("{up}/");
    }
    if up.is_empty() { "/".into() } else { up.to_string() }
}

pub fn base_name(p: &str) -> &str {
    if is_root(p) {
        return p;
    }
    p.rsplit('/').next().unwrap_or(p)
}

/// `~/x` for paths in the home folder.
pub fn tilde(p: &str) -> String {
    match dirs::home_dir().map(|h| h.to_string_lossy().into_owned()) {
        Some(h) if p == h => "~".into(),
        Some(h) if p.starts_with(&format!("{h}/")) => format!("~{}", &p[h.len()..]),
        _ => p.to_string(),
    }
}

const DOUBLE_EXT: [&str; 10] = ["gz", "bz2", "xz", "zst", "lz4", "lzma", "lzo", "lz", "z", "Z"];

/// Name and extension; compressed tarballs keep both parts: "backup.tar.gz" → ("backup", "tar.gz").
/// In a results panel names are paths ("src/main.rs"): only the last part has the extension.
pub fn split_ext(name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (name.to_string(), String::new());
    }
    let dir_len = name.rfind('/').map_or(0, |i| i + 1);
    let file = &name[dir_len..];
    let lower = file.to_ascii_lowercase();
    if let Some(i) = lower.rfind(".tar.") {
        let ext = &lower[i + 5..];
        if i > 0 && DOUBLE_EXT.iter().any(|d| d.eq_ignore_ascii_case(ext)) {
            return (name[..dir_len + i].to_string(), file[i + 1..].to_string());
        }
    }
    match file.rfind('.') {
        Some(i) if i > 0 => (name[..dir_len + i].to_string(), file[i + 1..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

// ── matching and order ────────────────────────────────────────────────────

/// Natural, case-insensitive order: "file2" before "file10".
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(&c) = it.peek().filter(|c| c.is_ascii_digit()) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let ord = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                let ord = fold(c).cmp(&fold(d));
                if ord != Ordering::Equal {
                    return ord;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Lower case without accents, for comparing ("É" sorts with "e").
fn fold(c: char) -> char {
    let l = c.to_lowercase().next().unwrap_or(c);
    match l {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        'ý' | 'ÿ' => 'y',
        _ => l,
    }
}

/// A list of wildcard masks ("*.txt;*.md", case-insensitive). "*.*" means everything.
#[derive(Clone, Debug)]
pub struct Masks(Vec<Vec<char>>);

impl Masks {
    pub fn new(text: &str) -> Masks {
        Masks(
            text.split([';', ','])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| if p == "*.*" { "*" } else { p })
                .map(|p| p.to_lowercase().chars().collect())
                .collect(),
        )
    }

    /// Like `new`, but a part without wildcards is a file ending: ".iso" and "iso" match *.iso
    /// (and "iso" also a file named exactly that). For file colours and the type filter.
    pub fn types(text: &str) -> Masks {
        let mut parts = Vec::new();
        for p in text.split([';', ',', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
            if p.contains(['*', '?']) {
                parts.push(p.to_string());
            } else if let Some(e) = p.strip_prefix('.') {
                parts.push(format!("*.{e}"));
            } else {
                parts.push(p.to_string());
                parts.push(format!("*.{p}"));
            }
        }
        Masks::new(&parts.join(";"))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, name: &str) -> bool {
        let name: Vec<char> = name.to_lowercase().chars().collect();
        self.0.iter().any(|m| wild(m, &name))
    }
}

/// `*` and `?` wildcard match.
fn wild(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Name filter (Ctrl+I): names containing the text, where * and ? are wildcards.
pub fn contains_wild(text: &str, name: &str) -> bool {
    let mut p: Vec<char> = vec!['*'];
    p.extend(text.trim().to_lowercase().chars());
    p.push('*');
    wild(&p, &name.to_lowercase().chars().collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_paths() {
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(50 << 20), "50 MB");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(parent("/a/b"), "/a");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("sftp://u@h/x"), "sftp://u@h/");
        assert_eq!(parent("proton:/my-files"), "proton:/");
        assert!(is_root("sftp://u@h/"));
        assert_eq!(base_name("/a/b.txt"), "b.txt");
        assert_eq!(mode(true, false, 0o755), "drwxr-xr-x");
    }

    #[test]
    fn extensions() {
        assert_eq!(split_ext("backup.tar.gz", false), ("backup".into(), "tar.gz".into()));
        assert_eq!(split_ext(".bashrc", false), (".bashrc".into(), "".into()));
        assert_eq!(split_ext("src/main.rs", false), ("src/main".into(), "rs".into()));
        assert_eq!(split_ext("a.b", true), ("a.b".into(), "".into()));
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "File2", "file1", "écho", "eagle"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["eagle", "écho", "file1", "File2", "file10"]);
    }

    #[test]
    fn masks() {
        let m = Masks::new("*.txt; *.MD");
        assert!(m.matches("a.TXT") && m.matches("b.md") && !m.matches("c.rs"));
        assert!(Masks::new("*.*").matches("noext"));
        assert!(Masks::new("[1080p]*").matches("[1080p] clip.mkv"));
        let t = Masks::types("iso .img");
        assert!(t.matches("x.iso") && t.matches("iso") && t.matches("y.img") && !t.matches("img"));
        assert!(contains_wild("a*c", "xxabcxx"));
    }
}
