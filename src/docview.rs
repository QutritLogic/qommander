// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

//! Documents in quick view (Ctrl+Q) and the F3 lister, drawn by the ArtCraft apps when they
//! are installed: PDF pages by PdfCraft, Word pages by WordCraft, slides by DeckCraft, and
//! spreadsheets by GridCraft (as a table of what the cells show, one sheet at a time). A PDF
//! page PdfCraft won't draw is drawn by poppler's pdftoppm, when that is installed.
//! Qommander bundles none of them: it runs their command-line programs from PATH, and
//! without one its files show as before (text or hex).

use crate::fsops::{err, expand};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Larger server files aren't downloaded just to show a page.
const REMOTE_LIMIT: u64 = 200 << 20;
/// A sheet shows at most this much of its used range.
const MAX_ROWS: u32 = 500;
const MAX_COLS: u32 = 60;

/// The kinds of document, each with the app that draws it.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Pdf,
    Word,
    Deck,
    Sheet,
}

impl Kind {
    pub fn app(self) -> &'static str {
        match self {
            Kind::Pdf => "PdfCraft",
            Kind::Word => "WordCraft",
            Kind::Deck => "DeckCraft",
            Kind::Sheet => "GridCraft",
        }
    }
    /// The desktop program; its command-line sibling is `<program>-cli`.
    fn program(self) -> &'static str {
        match self {
            Kind::Pdf => "pdfcraft",
            Kind::Word => "wordcraft",
            Kind::Deck => "deckcraft",
            Kind::Sheet => "gridcraft",
        }
    }
    fn cli(self) -> Option<PathBuf> {
        find_program(&format!("{}-cli", self.program()))
    }
}

/// One page, slide or sheet: a picture (PNG), or for a sheet, its cells as text.
pub struct DocPage {
    pub page: u32,
    pub pages: u32,
    pub png: Option<Vec<u8>>,
    pub sheet: Option<Sheet>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Sheet {
    pub name: String,
    /// Row number and column letter of the first cell shown (the used range's corner).
    pub first_row: u32,
    pub first_col: String,
    pub rows: Vec<Vec<String>>,
    /// Rows and columns of the used range that weren't shown.
    pub more_rows: u32,
    pub more_cols: u32,
}

/// A program on PATH (or a path to one).
fn find_program(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|c| {
        use std::os::unix::fs::PermissionsExt;
        c.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("qommander/docs")
}

/// A local file for the document: the file itself, a copy extracted from an archive, or a
/// downloaded copy of a server file (kept in the cache while its size and date stay the
/// same). The copy keeps the extension, which the apps go by.
fn local_copy(path: &str) -> Result<PathBuf, String> {
    if let Some(remote) = crate::sftp::open(path) {
        use std::hash::{Hash, Hasher};
        let (c, p) = remote.map_err(err)?;
        let meta = c.stat(&p).map_err(err)?;
        let size = meta.len;
        if size > REMOTE_LIMIT {
            return Err(format!("This file is too large to preview from the server ({} MB).", size >> 20));
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (path, size, meta.mtime).hash(&mut h);
        let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("bin").to_lowercase();
        let out = cache_dir().join(format!("{:016x}.{ext}", h.finish()));
        if !out.exists() {
            std::fs::create_dir_all(cache_dir()).map_err(err)?;
            let tmp = out.with_extension("part");
            std::fs::write(&tmp, c.read_head(&p, REMOTE_LIMIT).map_err(err)?).map_err(err)?;
            std::fs::rename(&tmp, &out).map_err(err)?;
        }
        return Ok(out);
    }
    let p = expand(path);
    let local = crate::system::extracted(&p)?.unwrap_or(p);
    if !crate::viewer::is_regular(&local) {
        return Err(crate::viewer::not_regular(&local));
    }
    Ok(local)
}

/// Runs an app's command-line program and returns its standard output, or its message.
fn run(kind: Kind, cli: &Path, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let out = Command::new(cli).args(args).output().map_err(err)?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        // Its own name in front ("wordcraft-cli: …") says nothing to the reader.
        let msg = msg.trim().trim_start_matches(&format!("{}-cli:", kind.program())).trim();
        return Err(if msg.is_empty() { format!("{} couldn't read this file ({})", kind.app(), out.status) } else { msg.to_string() });
    }
    Ok(out.stdout)
}

fn json(kind: Kind, cli: &Path, args: &[&std::ffi::OsStr]) -> Result<serde_json::Value, String> {
    serde_json::from_slice(&run(kind, cli, args)?).map_err(err)
}

/// Which kinds can be shown (their programs are on PATH).
pub fn doc_available() -> Vec<Kind> {
    [Kind::Pdf, Kind::Word, Kind::Deck, Kind::Sheet].into_iter().filter(|k| k.cli().is_some()).collect()
}

/// Shows page `page` (1-based, clamped to the document) about `px` pixels wide: a PDF or
/// Word page, a slide, or a sheet's cells.
pub fn doc_page(path: String, kind: Kind, page: u32, px: u32) -> Result<DocPage, String> {
    let cli = kind.cli().ok_or_else(|| format!("{} isn't installed, so this file can't be previewed.", kind.app()))?;
    let file = local_copy(&path)?;
    let f = file.as_os_str();
    let px = px.clamp(200, 4000) as f64;
    if kind == Kind::Sheet {
        return sheet_page(&cli, f, page);
    }
    // The page count, and the size to draw at: dots per inch for a PDF (an A4 or Letter page
    // is 8.3 inches wide), pixels per point for the others (an A4 page is 595 points wide).
    let (pages, size) = match kind {
        Kind::Pdf => (json(kind, &cli, &["info".as_ref(), f])?["pages"].as_u64().unwrap_or(1), ((px / 8.3).round() as u32).clamp(24, 400).to_string()),
        Kind::Word => (json(kind, &cli, &["info".as_ref(), f])?["pages"].as_u64().unwrap_or(1), format!("{:.2}", (px / 595.0).clamp(0.3, 5.0))),
        Kind::Deck => {
            let info = json(kind, &cli, &["info".as_ref(), f])?;
            let width = info["slideSize"][0].as_f64().filter(|w| *w > 0.0).unwrap_or(960.0);
            (info["slides"].as_array().map_or(1, |s| s.len() as u64), format!("{:.2}", (px / width).clamp(0.2, 5.0)))
        }
        Kind::Sheet => unreachable!("handled above"),
    };
    let pages = pages.min(u32::MAX as u64) as u32;
    let pages = pages.max(1);
    let page = page.clamp(1, pages);
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(cache_dir()).map_err(err)?;
    let png = cache_dir().join(format!("page-{}-{}.png", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let (n, out) = (page.to_string(), png.as_os_str());
    // Slides are counted from 0 there.
    let slide = page.saturating_sub(1).to_string();
    let args: Vec<&std::ffi::OsStr> = match kind {
        Kind::Pdf => vec!["render".as_ref(), f, "--page".as_ref(), n.as_ref(), "--dpi".as_ref(), size.as_ref(), "--out".as_ref(), out],
        Kind::Word => vec!["render".as_ref(), f, out, "--page".as_ref(), n.as_ref(), "--scale".as_ref(), size.as_ref()],
        _ => vec!["render".as_ref(), f, "--slide".as_ref(), slide.as_ref(), "--scale".as_ref(), size.as_ref(), out],
    };
    let rendered = run(kind, &cli, &args)
        .or_else(|why| if kind == Kind::Pdf { render_with_poppler(f, page, &size, &png, why) } else { Err(why) })
        .and_then(|_| std::fs::read(&png).map_err(err));
    let _ = std::fs::remove_file(&png);
    Ok(DocPage { page, pages, png: Some(rendered?), sheet: None })
}

/// Draws a PDF page that PdfCraft wouldn't, for the reason `why`. PdfCraft counts drawing
/// a page as copying it, so it refuses documents that forbid copying (many manuals), which
/// PDF viewers show all the same.
fn render_with_poppler(f: &std::ffi::OsStr, page: u32, dpi: &str, png: &Path, why: String) -> Result<Vec<u8>, String> {
    let Some(pdftoppm) = find_program("pdftoppm") else {
        return Err(if why.contains("don't allow copying") {
            "PdfCraft won't draw a PDF that forbids copying. With poppler (pdftoppm) installed it shows here.".into()
        } else {
            why
        });
    };
    let n = page.to_string();
    // It adds the ".png" itself.
    let drawn = Command::new(pdftoppm)
        .args(["-png", "-singlefile", "-cropbox", "-r", dpi, "-f", &n, "-l", &n])
        .arg(f)
        .arg(png.with_extension(""))
        .output();
    match drawn {
        Ok(o) if o.status.success() => Ok(Vec::new()),
        _ => Err(why),
    }
}

/// A sheet (the visible ones count as pages): what its cells show, over its used range.
fn sheet_page(cli: &Path, f: &std::ffi::OsStr, page: u32) -> Result<DocPage, String> {
    let info = json(Kind::Sheet, cli, &["info".as_ref(), f, "--json".as_ref()])?;
    let sheets: Vec<&serde_json::Value> = info["sheets"]
        .as_array()
        .map(|a| a.iter().filter(|s| s["visibility"].as_str().is_none_or(|v| v == "Visible")).collect())
        .unwrap_or_default();
    if sheets.is_empty() {
        return Err("This workbook has no sheets to show.".into());
    }
    let pages = sheets.len() as u32;
    let page = page.clamp(1, pages);
    let s = sheets[page as usize - 1];
    let name = s["name"].as_str().unwrap_or("Sheet").to_string();
    let used = s["usedRange"].as_str().and_then(parse_range);
    let Some(((c0, r0), (c1, r1))) = used else {
        // Nothing in it.
        return Ok(DocPage { page, pages, png: None, sheet: Some(Sheet { name, first_row: 1, first_col: "A".into(), rows: Vec::new(), more_rows: 0, more_cols: 0 }) });
    };
    let (shown_c1, shown_r1) = (c1.min(c0 + MAX_COLS - 1), r1.min(r0 + MAX_ROWS - 1));
    let range = format!("{}{r0}:{}{shown_r1}", col_name(c0), col_name(shown_c1));
    let csv = run(Kind::Sheet, cli, &["cat".as_ref(), f, "--sheet".as_ref(), name.as_ref(), "--range".as_ref(), range.as_ref(), "--csv".as_ref()])?;
    let rows = parse_csv(&String::from_utf8_lossy(&csv));
    Ok(DocPage {
        page,
        pages,
        png: None,
        sheet: Some(Sheet { name, first_row: r0, first_col: col_name(c0), rows, more_rows: r1 - shown_r1, more_cols: c1 - shown_c1 }),
    })
}

/// "B2:F15" (or "C7" for one cell) as 1-based (column, row) corners.
fn parse_range(r: &str) -> Option<((u32, u32), (u32, u32))> {
    let cell = |c: &str| -> Option<(u32, u32)> {
        let c = c.trim().replace('$', "");
        let split = c.find(|ch: char| ch.is_ascii_digit())?;
        let (letters, digits) = c.split_at(split);
        if letters.is_empty() || !letters.chars().all(|ch| ch.is_ascii_alphabetic()) {
            return None;
        }
        let col = letters.to_ascii_uppercase().bytes().try_fold(0u32, |n, b| n.checked_mul(26)?.checked_add((b - b'A' + 1) as u32))?;
        let row: u32 = digits.parse().ok()?;
        (col > 0 && row > 0).then_some((col, row))
    };
    match r.split_once(':') {
        Some((a, b)) => {
            let (a, b) = (cell(a)?, cell(b)?);
            Some(((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1))))
        }
        None => cell(r).map(|c| (c, c)),
    }
}

/// 1 → A, 27 → AA.
fn col_name(mut n: u32) -> String {
    let mut s = Vec::new();
    while n > 0 {
        n -= 1;
        s.push(b'A' + (n % 26) as u8);
        n /= 26;
    }
    s.reverse();
    String::from_utf8(s).expect("ASCII")
}

/// RFC 4180 CSV: quoted fields may hold commas, doubled quotes and line breaks.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut field) = (Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => field.push(c),
            (false, '"') if field.is_empty() => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, c) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Opens the file in its app (a PDF at `page`; the others open at the start).
pub fn open_in_app(path: String, kind: Kind, page: u32) -> Result<(), String> {
    let app = find_program(kind.program()).ok_or_else(|| format!("{} isn't installed.", kind.app()))?;
    let file = local_copy(&path)?;
    let mut cmd = Command::new(app);
    if kind == Kind::Pdf {
        cmd.arg("--page").arg(page.max(1).to_string());
    }
    let mut child = cmd.arg(&file).current_dir(file.parent().unwrap_or(Path::new("/"))).spawn().map_err(err)?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_on_path() {
        assert!(find_program("sh").is_some());
        assert!(find_program("no-such-program-qommander").is_none());
        assert!(find_program("/no/such/program").is_none());
    }

    #[test]
    fn ranges_and_column_names() {
        assert_eq!(parse_range("B2:F15"), Some(((2, 2), (6, 15))));
        assert_eq!(parse_range("$AA$10"), Some(((27, 10), (27, 10))));
        assert_eq!(parse_range("F15:B2"), Some(((2, 2), (6, 15))));
        assert_eq!(parse_range(""), None);
        assert_eq!(parse_range("12"), None);
        for (n, s) in [(1, "A"), (26, "Z"), (27, "AA"), (52, "AZ"), (703, "AAA")] {
            assert_eq!(col_name(n), s);
        }
    }

    #[test]
    fn csv_with_quotes_commas_and_breaks() {
        let rows = parse_csv("a,\"b, c\",\"say \"\"hi\"\"\"\r\n\"two\nlines\",,x\n");
        assert_eq!(rows, vec![vec!["a", "b, c", "say \"hi\""], vec!["two\nlines", "", "x"]]);
        assert_eq!(parse_csv("last,row"), vec![vec!["last", "row"]]);
        assert!(parse_csv("").is_empty());
    }

    /// Renders the bundled user guide when PdfCraft is installed (skipped otherwise).
    #[test]
    fn renders_the_user_guide() {
        if Kind::Pdf.cli().is_none() {
            return;
        }
        let guide = concat!(env!("CARGO_MANIFEST_DIR"), "/resources/user-guide.pdf").to_string();
        let p = doc_page(guide.clone(), Kind::Pdf, 2, 400).unwrap();
        assert_eq!(p.page, 2);
        assert!(p.pages > 2);
        assert!(p.png.unwrap().starts_with(b"\x89PNG"));
        assert_eq!(doc_page(guide, Kind::Pdf, 9999, 400).unwrap().page, p.pages, "page is clamped");
    }

    /// A PDF that forbids copying its pages is still shown, by pdftoppm. (Skipped without
    /// PdfCraft, pdftoppm and qpdf, which makes the test's document.)
    #[test]
    fn renders_a_pdf_that_forbids_copying() {
        if Kind::Pdf.cli().is_none() || find_program("pdftoppm").is_none() || find_program("qpdf").is_none() {
            return;
        }
        let dir = crate::testtree::scratch("pdf-nocopy", false);
        let out = dir.join("manual.pdf");
        let made = Command::new("qpdf")
            .args(["--encrypt", "", "owner", "256", "--extract=n", "--"])
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/resources/user-guide.pdf"))
            .arg(&out)
            .status()
            .unwrap();
        assert!(made.success());
        let p = doc_page(out.display().to_string(), Kind::Pdf, 2, 400).unwrap();
        assert!(p.page == 2 && p.pages > 2);
        assert!(p.png.unwrap().starts_with(b"\x89PNG"));
        crate::testtree::remove_tree(&dir);
    }

    /// A PDF inside a zip is extracted to the cache and rendered.
    #[test]
    fn renders_a_pdf_inside_an_archive() {
        use std::io::Write;
        if Kind::Pdf.cli().is_none() {
            return;
        }
        let dir = crate::testtree::scratch("pdf-zip", false);
        let zip_path = dir.join("docs.zip");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        z.start_file("sub/guide.pdf", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/resources/user-guide.pdf")).unwrap()).unwrap();
        z.finish().unwrap();
        let p = doc_page(format!("{}/sub/guide.pdf", zip_path.display()), Kind::Pdf, 1, 400).unwrap();
        assert!(p.pages > 2);
        assert!(doc_page(format!("{}/sub/missing.pdf", zip_path.display()), Kind::Pdf, 1, 400).is_err());
        crate::testtree::remove_tree(&dir);
    }

    /// A document, a deck and a workbook made by the apps themselves, when installed.
    #[test]
    fn renders_word_deck_and_sheet() {
        let dir = crate::testtree::scratch("docview", false);
        let made = |kind: Kind, args: &[&str]| kind.cli().is_some_and(|cli| Command::new(cli).args(args).current_dir(&dir).output().is_ok_and(|o| o.status.success()));
        if made(Kind::Word, &["run", "--cmd", r#"text.insert={"text":"Hello"}"#, "--save", "w.docx"]) {
            let p = doc_page(dir.join("w.docx").display().to_string(), Kind::Word, 1, 600).unwrap();
            assert_eq!((p.page, p.pages), (1, 1));
            assert!(p.png.is_some());
        }
        if made(Kind::Deck, &["run", "--sample", "--save", "d.pptx"]) {
            let p = doc_page(dir.join("d.pptx").display().to_string(), Kind::Deck, 2, 600).unwrap();
            assert_eq!(p.page, 2);
            assert!(p.pages > 2 && p.png.is_some());
        }
        if made(Kind::Sheet, &["run", "--sample", "budget", "--out", "s.xlsx"]) {
            let p = doc_page(dir.join("s.xlsx").display().to_string(), Kind::Sheet, 1, 600).unwrap();
            let s = p.sheet.unwrap();
            assert!(!s.rows.is_empty() && !s.name.is_empty());
            assert!(s.rows.iter().flatten().any(|c| c == "Category"));
        }
        crate::testtree::remove_tree(&dir);
    }
}
