// Copyright (C) 2026 Daniel Sandberg
// SPDX-License-Identifier: GPL-3.0-or-later

'use strict';

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const appWindow = window.__TAURI__.window.getCurrentWindow();
const appWebview = window.__TAURI__.webview.getCurrentWebview();

const ROW_H = 22;
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

// ── utilities ──────────────────────────────────────────────────────────────

const $ = (sel, root = document) => root.querySelector(sel);
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const pad = (n, w = 2) => String(n).padStart(w, '0');

function fmtSize(n) {
  if (n < 1024) return `${n} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let i = -1;
  do { n /= 1024; i++; } while (n >= 1024 && i < units.length - 1);
  return `${n.toFixed(n < 10 ? 1 : 0)} ${units[i]}`;
}

function fmtDate(t) {
  if (!t) return '';
  const d = new Date(t * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function modeStr(e) {
  const rwx = 'rwxrwxrwx';
  let s = e.isLink ? 'l' : e.isDir ? 'd' : '-';
  for (let i = 0; i < 9; i++) s += e.mode & (1 << (8 - i)) ? rwx[i] : '-';
  return s;
}

/** Files on an SSH server: sftp://user@host:port/path. A server's root is sftp://user@host/. */
const isServer = (p) => p.startsWith('sftp://');
/** Proton Drive, through Proton's proton-drive program: proton:/my-files/… ; proton:/ lists its sections. */
const isProton = (p) => p.startsWith('proton:/');
/** Not on this computer: a server or Proton Drive. */
const isRemote = (p) => isServer(p) || isProton(p);
const isRoot = (p) => p === '/' || p === 'proton:/' || /^sftp:\/\/[^/]+\/$/.test(p);
const join = (dir, name) => (dir.endsWith('/') ? `${dir}${name}` : `${dir}/${name}`);
/** A name typed in a dialog: absolute (/…, ~… or sftp://…) as it is, otherwise inside `dir`. */
const resolvePath = (dir, name) => (name.startsWith('/') || name === '~' || name.startsWith('~/') || isRemote(name) ? name : join(dir, name));
const parentOf = (p) => {
  if (isRoot(p)) return p;
  const up = p.replace(/\/[^/]*$/, '');
  if (up === 'proton:') return 'proton:/';
  return /^sftp:\/\/[^/]+$/.test(up) ? `${up}/` : up || '/';
};
const baseName = (p) => (isRoot(p) ? p : p.slice(p.lastIndexOf('/') + 1));

/** Compressed tarballs keep both parts as their extension: "backup.tar.gz" → ["backup", "tar.gz"]. */
const DOUBLE_EXT = /\.tar\.(?:gz|bz2|xz|zst|lz4|lzma|lzo|lz|z)$/i;

function splitExt(e) {
  if (e.isDir) return [e.name, ''];
  // A results panel names files by their path ("src/main.rs"): only the last part has the extension.
  const dir = e.name.slice(0, e.name.lastIndexOf('/') + 1);
  const name = e.name.slice(dir.length);
  const d = DOUBLE_EXT.exec(name);
  if (d && d.index > 0) return [dir + name.slice(0, d.index), name.slice(d.index + 1)];
  const i = name.lastIndexOf('.');
  return i > 0 ? [dir + name.slice(0, i), name.slice(i + 1)] : [e.name, ''];
}

/** "*.txt;*.md" → RegExp. "*.*" means everything. */
function globToRegex(glob) {
  const parts = glob.split(/[;,]/).map((s) => s.trim()).filter(Boolean).map((p) => (p === '*.*' ? '*' : p));
  // Every regex character but * and ? is matched as itself, [ and ] too ("[1080p] clip.mkv"):
  // an unclosed [ made the pattern invalid, which stopped the app at start-up.
  const res = parts.map((p) => '^' + p.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*').replace(/\?/g, '.') + '$');
  return new RegExp(res.join('|') || '^$', 'i');
}

function toast(msg, isError = false) {
  const el = document.createElement('div');
  el.className = 'toast' + (isError ? ' error' : '');
  el.textContent = String(msg);
  $('#toasts').append(el);
  setTimeout(() => el.remove(), isError ? 6000 : 3000);
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const ta = document.createElement('textarea');
    ta.value = text;
    document.body.append(ta);
    ta.select();
    document.execCommand('copy');
    ta.remove();
  }
}

const ICON_DIR = '<svg class="icon folder" viewBox="0 0 16 16"><path fill="currentColor" d="M1.5 3.5A1.5 1.5 0 0 1 3 2h3.2l1.6 1.6H13a1.5 1.5 0 0 1 1.5 1.5v7.4A1.5 1.5 0 0 1 13 14H3a1.5 1.5 0 0 1-1.5-1.5z"/></svg>';
const ICON_FILE = '<svg class="icon file" viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.2" d="M4 1.6h5.2l3.2 3.2v9.6H4zM9 1.6V5h3.4"/></svg>';
const ICON_UP = '<svg class="icon folder" viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.6" d="M8 13.5V3M3.5 7.5 8 3l4.5 4.5"/></svg>';

// ── persisted state ────────────────────────────────────────────────────────

const STORE_KEY = 'qommander-state';
const settings = {
  showHidden: false, conflict: 'older', verify: '', selectMask: '*.*', search: '*', theme: 'system', themeFavs: [], zoom: 1, extInName: false, audioLoop: false, audioAutoplay: false, split: 0.5, favourites: [], sites: [], terminal: '', visits: {}, popularHidden: [], cursorPhase: true, phaseSpeed: 0.9, cursorWidth: 1,
  fileColors: [], packInto: 'other', mkdirEnter: true, cmdHistory: [], audioSpectrogram: false, spacePlays: true, syntaxColors: true, lineNumbers: true, checksumSum: 'sha256',
  translucent: false, opacity: 0.85, recSource: '', recKeep: '0,1', recRate: 0, recFormat: 'int24',
  protonCli: '', driveConflict: 'older', driveVerify: '',
  musicVolume: 0.8, music: null, queueSplit: 0.5, npFolded: false, npSpectrum: true, npLevels: true,
};

/** File colours: the first rule whose mask matches a file's name wins. Folders keep their colour.
 *  A rule's colour is a theme colour name (from --fc-* in style.css, so it follows the theme),
 *  a fixed '#rrggbb', or 'none', which leaves its files uncoloured and so exempts them from later rules. */
const FILE_PALETTE = [['red', 'Red'], ['orange', 'Orange'], ['green', 'Green'], ['cyan', 'Cyan'], ['blue', 'Blue'], ['purple', 'Purple'], ['pink', 'Pink']];

const COLOR_PRESETS = [
  ['Common file types', [
    ['*.iso;*.img;*.dmg;*.vdi;*.vmdk;*.qcow2', 'orange'],
    ['*.zip;*.tar;*.gz;*.tgz;*.xz;*.bz2;*.zst;*.7z;*.rar', 'purple'],
    ['*.deb;*.rpm;*.AppImage;*.flatpak;*.snap;*.exe;*.msi;*.sh', 'red'],
    ['*.jpg;*.jpeg;*.png;*.gif;*.webp;*.svg;*.heic;*.tif;*.tiff;*.bmp', 'cyan'],
    ['*.mp3;*.flac;*.wav;*.ogg;*.opus;*.m4a;*.mp4;*.mkv;*.webm;*.mov;*.avi', 'pink'],
    ['*.pdf;*.odt;*.ods;*.odp;*.doc;*.docx;*.xls;*.xlsx;*.ppt;*.pptx;*.txt;*.md', 'blue'],
    ['*.rs;*.py;*.js;*.ts;*.c;*.h;*.cpp;*.go;*.java;*.html;*.css;*.json;*.toml;*.yaml;*.yml', 'green'],
  ]],
  ['Downloads: disk images, installers, archives', [
    ['*.iso;*.img;*.dmg;*.vdi;*.vmdk;*.qcow2', 'orange'],
    ['*.deb;*.rpm;*.AppImage;*.flatpak;*.snap;*.exe;*.msi', 'red'],
    ['*.zip;*.tar;*.gz;*.tgz;*.xz;*.bz2;*.zst;*.7z;*.rar', 'purple'],
  ]],
  ['Media: pictures, music, video', [
    ['*.jpg;*.jpeg;*.png;*.gif;*.webp;*.svg;*.heic;*.tif;*.tiff;*.bmp;*.raw;*.cr2;*.nef', 'cyan'],
    ['*.mp3;*.flac;*.wav;*.ogg;*.opus;*.m4a;*.aac;*.aiff', 'pink'],
    ['*.mp4;*.mkv;*.webm;*.mov;*.avi;*.m4v', 'purple'],
  ]],
];

const isFileColor = (c) => c === 'none' || /^#[0-9a-f]{6}$/i.test(c) || FILE_PALETTE.some(([n]) => n === c);
const colorCss = (c) => (c.startsWith('#') ? c : `var(--fc-${c})`);

/** Like globToRegex, but a part without wildcards is a file ending: ".iso" and "iso" match
 *  *.iso (and "iso" also a file named exactly that). */
function colorMaskRegex(mask) {
  const parts = mask.split(/[;,]/).map((p) => p.trim()).filter(Boolean)
    .map((p) => (/[*?]/.test(p) ? p : p.startsWith('.') ? `*${p}` : `${p};*.${p}`));
  return globToRegex(parts.join(';'));
}

let colorRules = [];

function compileFileColors() {
  // A rule that can't be compiled is left out rather than stopping everything.
  colorRules = settings.fileColors
    .filter((r) => r.mask?.trim() && isFileColor(r.color))
    .flatMap((r) => { try { return [{ re: colorMaskRegex(r.mask), color: r.color }]; } catch { return []; } });
}

/** The CSS colour for a file, or null to leave it uncoloured. */
function fileColor(e) {
  const color = e.isDir ? null : colorRules.find((r) => r.re.test(e.name))?.color;
  return !color || color === 'none' ? null : colorCss(color);
}

/** Theme ids match the [data-theme] blocks in style.css. */
const THEMES = [
  ['system', 'System (Mint light or dark)'], ['dracula', 'Dracula'], ['catppuccin-mocha', 'Catppuccin Mocha'],
  ['catppuccin-latte', 'Catppuccin Latte'], ['tokyo-night', 'Tokyo Night'], ['gruvbox-dark', 'Gruvbox Dark'],
  ['one-dark-pro', 'One Dark Pro'], ['rose-pine', 'Rosé Pine'], ['kanagawa', 'Kanagawa'],
  ['everforest-dark', 'Everforest Dark'], ['solarized-dark', 'Solarized Dark'],
];

/** Whole-page zoom, so text, rows and dialogs scale together. */
const ZOOM_STEPS = [0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5];

function applyZoom(z, quiet = false) {
  settings.zoom = Math.min(2.5, Math.max(0.67, +z || 1));
  appWebview.setZoom(settings.zoom).catch((e) => toast(e, true));
  // The list's visible height changes, so redraw once the new zoom has taken effect.
  requestAnimationFrame(() => { Object.values(panes).forEach(renderRows); redrawAudio(); });
  document.querySelectorAll('.zoom-level').forEach((el) => { el.textContent = `${Math.round(settings.zoom * 100)}%`; });
  if (!quiet) {
    toast(`Zoom ${Math.round(settings.zoom * 100)}%`);
    saveState();
  }
}

function stepZoom(dir) {
  const z = settings.zoom;
  const next = dir > 0 ? ZOOM_STEPS.find((s) => s > z + 0.001) : [...ZOOM_STEPS].reverse().find((s) => s < z - 0.001);
  applyZoom(next ?? z);
}

/** Zoom keys work everywhere, including in fields and dialogs. */
const ZOOM_KEYS = { 'C-+': 1, 'C-=': 1, 'C--': -1, 'C-0': 0 };

function zoomKey(e) {
  const dir = ZOOM_KEYS[keyName(e)];
  if (dir === undefined) return false;
  e.preventDefault();
  if (dir) stepZoom(dir); else applyZoom(1);
  return true;
}

window.addEventListener('wheel', (e) => {
  if (!e.ctrlKey) return;
  e.preventDefault();
  stepZoom(e.deltaY < 0 ? 1 : -1);
}, { passive: false });

/** Full names (omarchy.iso) in the Name column instead of a separate Ext column. */
function applyExtInName(on) {
  settings.extInName = !!on;
  document.body.classList.toggle('ext-in-name', settings.extInName);
  for (const p of Object.values(panes)) { p.rendered = ''; renderRows(p); }
}

/** The left panel's share of the width; the splitter between the panels drags it. */
function applySplit(f) {
  settings.split = Math.min(0.85, Math.max(0.15, +f || 0.5));
  $('#panes').style.gridTemplateColumns = `minmax(0, ${settings.split}fr) 6px minmax(0, ${1 - settings.split}fr)`;
}

function initSplitter() {
  const bar = $('#splitter');
  let raf = 0;
  bar.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    bar.setPointerCapture(e.pointerId);
    bar.classList.add('dragging');
  });
  bar.addEventListener('pointermove', (e) => {
    if (!bar.hasPointerCapture(e.pointerId)) return;
    const r = $('#panes').getBoundingClientRect();
    applySplit((e.clientX - r.left - 6) / (r.width - 18));
    // The quick view waveform is sized in pixels, so redraw it at most once a frame.
    cancelAnimationFrame(raf);
    raf = requestAnimationFrame(drawWave);
  });
  const end = (e) => {
    if (!bar.hasPointerCapture(e.pointerId)) return;
    bar.releasePointerCapture(e.pointerId);
    bar.classList.remove('dragging');
    saveState();
  };
  bar.addEventListener('pointerup', end);
  bar.addEventListener('pointercancel', end);
  bar.addEventListener('dblclick', () => { applySplit(0.5); saveState(); redrawAudio(); });
}

const CURSOR_WIDTHS = [1, 1.5, 2, 3];

/** The cursor outline: its thickness, and whether and how slowly it phases (seconds to fade
 *  out, the same again to fade back in). */
function applyCursorPhase(on, speed = settings.phaseSpeed, width = settings.cursorWidth) {
  settings.cursorPhase = !!on;
  settings.phaseSpeed = Math.min(3, Math.max(0.4, +speed || 0.9));
  settings.cursorWidth = CURSOR_WIDTHS.includes(+width) ? +width : 1;
  document.body.classList.toggle('cursor-phase', settings.cursorPhase);
  document.documentElement.style.setProperty('--phase-half', `${settings.phaseSpeed}s`);
  document.documentElement.style.setProperty('--cursor-w', `${settings.cursorWidth}px`);
}

/** Effects: a see-through window background. */
function applyEffects({ translucent = settings.translucent, opacity = settings.opacity } = {}) {
  settings.translucent = !!translucent;
  settings.opacity = Math.min(0.95, Math.max(0.4, +opacity || 0.85));
  document.documentElement.classList.toggle('translucent', settings.translucent);
  document.documentElement.style.setProperty('--opacity', settings.opacity);
}

/** The user's own themes (src/themes.rs): { id: 'user:<file>', name, file, dark, vars, notes, error }. */
let userThemes = [];
/** Raised when a theme's colours change under the same id, so cached colours are read again. */
let themeGen = 0;
/** Called when the themes change while Preferences shows them. */
let themesShown = null;

/** Every theme that can be used: [id, name], built-in ones first. */
const allThemes = () => [...THEMES, ...userThemes.filter((t) => !t.error).map((t) => [t.id, t.name])];
const themeName = (id) => allThemes().find(([t]) => t === id)?.[1];

/** Reads the user's themes and puts their colours on the page as [data-theme] rules. */
async function loadUserThemes() {
  try { userThemes = await invoke('user_themes'); } catch (e) { userThemes = []; console.warn(e); }
  let style = document.getElementById('user-themes');
  if (!style) { style = document.createElement('style'); style.id = 'user-themes'; document.head.append(style); }
  style.textContent = userThemes.filter((t) => !t.error).map((t) => `[data-theme="${CSS.escape(t.id)}"] {\n${
    t.vars.map(([k, v]) => `  ${k}: ${v};`).join('\n')}\n  color-scheme: ${t.dark ? 'dark' : 'light'};\n}`).join('\n');
  themeGen++;
}

let themesTimer;
listen('themes-changed', () => {
  clearTimeout(themesTimer);
  themesTimer = setTimeout(async () => {
    await loadUserThemes();
    applyTheme(settings.theme);
    themesShown?.();
  }, 150);
});

function applyTheme(id) {
  settings.theme = allThemes().some(([t]) => t === id) ? id : 'system';
  document.documentElement.dataset.theme = settings.theme;
  for (const job of jobs.values()) if (job.p) renderJob(job);
  redrawAudio();
}

function loadStore() {
  // Up to 0.15 the app was called xcommander and saved its state under that name.
  try { return JSON.parse(localStorage.getItem(STORE_KEY) ?? localStorage.getItem('xcommander-state')) || {}; } catch { return {}; }
}

/** Saves tabs and settings soon: many changes in a row (a folder load, a pane switch, a key
 *  held down) are written once. Closing the window writes what is pending. */
let saveTimer = null, saveWarned = false;
function saveState() {
  saveTimer ??= setTimeout(writeState, 250);
}
function flushState() {
  if (saveTimer) writeState();
}
function writeState() {
  clearTimeout(saveTimer);
  saveTimer = null;
  const data = {
    settings,
    active,
    panes: Object.fromEntries(Object.values(panes).map((p) => [p.id, { cur: p.cur, tabs: p.tabs.map((t) => ({ path: t.path, sort: t.sort, pinned: t.pinned || undefined, jump: t.jump || undefined })) }])),
  };
  storeItem(STORE_KEY, JSON.stringify(data));
}
/** Writes to the page's storage; says so once if that fails (it is full, for one). */
function storeItem(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch (err) {
    if (!saveWarned) { saveWarned = true; toast(`Qommander couldn't save its settings and tabs: ${err?.message || err}`, true); }
  }
}
addEventListener('pagehide', flushState);
appWindow.onCloseRequested(() => { flushState(); flushMusic(); }).catch(() => {});

// ── panes and tabs ─────────────────────────────────────────────────────────

const panes = {};
let active = 'left';
const other = (id) => (id === 'left' ? 'right' : 'left');
const P = () => panes[active];
const T = (pane = P()) => pane.tabs[pane.cur];

const UP_ENTRY = { name: '..', base: '..', ext: '', isDir: true, isLink: false, size: 0, mtime: 0, mode: 0 };

function newTab(path, sort, { pinned = false, jump = '' } = {}) {
  return {
    path,
    pinned,
    jump,
    raw: [],
    entries: [],
    free: null,
    cursor: 0,
    selected: new Set(),
    sort: sort || { key: 'name', desc: false },
    history: [],
    hpos: -1,
    dirSizes: new Map(),
    filter: '',
    filterMode: 'types',
    version: 0,
  };
}

function buildPane(id) {
  const el = document.getElementById(`pane-${id}`);
  el.innerHTML = `
    <div class="tabs"></div>
    <div class="pathbar">
      <button class="places" title="Places, favourites & mounts (Ctrl+D)">☰</button>
      <input class="path" spellcheck="false" autocomplete="off">
      <span class="free"></span>
    </div>
    <div class="filterbar" hidden>
      <button class="label" tabindex="-1" title="Switch between filtering by file type (Ctrl+F) and by name (Ctrl+I)">Types</button>
      <input class="filter" spellcheck="false" autocomplete="off">
      <button class="clear" title="Clear filter (Esc)">✕</button>
      <div class="chips"></div>
    </div>
    <div class="cols">
      <span data-sort="name">Name</span><span data-sort="ext">Ext</span><span data-sort="size" class="num">Size</span><span data-sort="date">Modified</span><span>Attributes</span>
    </div>
    <div class="list"><div class="spacer"></div><div class="rows"></div></div>
    <div class="reading-ind" aria-live="polite">
      <div class="sweep"></div>
      <div class="reading-card">
        <div class="levels" aria-hidden="true"><i></i><i></i><i></i></div>
        <div class="reading-text">
          <div class="reading-what">Reading <b class="reading-name"></b></div>
          <div class="reading-where"></div>
          <div class="reading-meta"><span class="reading-count"></span><span class="reading-time"></span></div>
        </div>
        <div class="reading-hint">Esc stops waiting</div>
      </div>
    </div>
    <div class="qview" hidden></div>
    <div class="status"></div>`;
  const pane = {
    id, el, tabs: [], cur: 0, quickView: false, recorder: false, qs: null, watched: null, rendered: '',
    tabsEl: $('.tabs', el), pathEl: $('.path', el), freeEl: $('.free', el), colsEl: $('.cols', el),
    listEl: $('.list', el), spacerEl: $('.spacer', el), rowsEl: $('.rows', el), qviewEl: $('.qview', el), statusEl: $('.status', el),
    filterBarEl: $('.filterbar', el), filterEl: $('.filter', el), chipsEl: $('.chips', el), editingFilter: false,
  };

  // Clicks in quick view (e.g. on the audio player) keep the file panel active.
  el.addEventListener('mousedown', (e) => { if (pane.queueView || !((pane.quickView || pane.recorder) && pane.qviewEl.contains(e.target))) setActive(id); });
  pane.listEl.addEventListener('scroll', () => renderRows(pane));

  pane.listEl.addEventListener('mousedown', (e) => {
    closeQuickSearch(pane);
    if (document.activeElement?.tagName === 'INPUT') document.activeElement.blur();
    const row = e.target.closest('.row');
    if (!row) return;
    const tab = T(pane);
    const i = +row.dataset.i;
    const ent = tab.entries[i];
    // Middle-click a folder to open it in a new tab, as in a browser.
    if (e.button === 1 && ent?.isDir) {
      e.preventDefault();
      openInNewTab(pane, ent === UP_ENTRY ? parentOf(tab.path) : join(tab.path, ent.name));
      return;
    }
    if (e.button === 0 && e.ctrlKey) toggleSelected(tab, ent);
    else if (e.button === 0 && e.shiftKey) {
      for (let k = Math.min(tab.cursor, i); k <= Math.max(tab.cursor, i); k++) setSelected(tab, tab.entries[k], true);
    }
    setCursor(pane, i);
  });
  pane.listEl.addEventListener('dblclick', (e) => { if (e.target.closest('.row')) run('open'); });
  pane.listEl.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const row = e.target.closest('.row');
    if (row) setCursor(pane, +row.dataset.i);
    showContextMenu(e.clientX, e.clientY);
  });

  pane.colsEl.addEventListener('click', (e) => {
    const key = e.target.dataset.sort;
    if (key) setSort(pane, key);
  });

  pane.pathEl.addEventListener('keydown', async (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      if (await loadDir(pane, pane.pathEl.value.trim() || '/')) focusPanels();
    } else if (e.key === 'Escape' || e.key === 'Tab') {
      e.preventDefault();
      focusPanels();
    }
  });
  pane.pathEl.addEventListener('blur', () => { pane.pathEl.value = T(pane).path; });
  $('.places', el).addEventListener('click', (e) => {
    const r = e.currentTarget.getBoundingClientRect();
    showPlaces(pane, r.left, r.bottom + 2);
  });

  pane.tabsEl.addEventListener('mousedown', (e) => {
    const t = e.target.closest('.tab');
    if (!t) return;
    if (e.button === 1) { e.preventDefault(); closeTab(pane, +t.dataset.t); return; }
    if (e.button !== 0) return;
    // A double-click duplicates the tab. Counted here: switching re-renders the tab bar, and
    // WebKitGTK then never fires dblclick, as the second click lands on a new element.
    e.preventDefault(); // no text selection, which would start the web view's own drag
    if (e.detail === 2) { addTab(pane); return; }
    if (+t.dataset.t !== pane.cur) switchTab(pane, +t.dataset.t);
    startTabDrag(pane, +t.dataset.t, e);
  });
  // Double-click the empty part of the bar for a new tab (a copy of the current one).
  pane.tabsEl.addEventListener('dblclick', (e) => { if (!e.target.closest('.tab')) addTab(pane); });
  pane.tabsEl.addEventListener('contextmenu', (e) => {
    const t = e.target.closest('.tab');
    if (!t) return;
    e.preventDefault();
    setActive(pane.id);
    switchTab(pane, +t.dataset.t);
    showTabMenu(pane, e.clientX, e.clientY);
  });

  wireFilter(pane);
  wireDragDrop(pane);
  return pane;
}

// ── rendering ──────────────────────────────────────────────────────────────

function render(pane) {
  renderTabs(pane);
  pane.pathEl.value = T(pane).path;
  const free = T(pane).free;
  pane.freeEl.textContent = T(pane).list ? 'results' : T(pane).archive ? 'archive · read-only' : free == null ? '' : `${fmtSize(free)} free`;
  pane.freeEl.title = T(pane).list ? 'A results panel: names from the folders below this one. Backspace shows the folder itself.' : '';
  for (const s of pane.colsEl.children) {
    const sort = T(pane).sort;
    s.classList.toggle('sorted', s.dataset.sort === sort.key);
    s.textContent = s.textContent.replace(/ [▲▼]$/, '') + (s.dataset.sort === sort.key ? (sort.desc ? ' ▼' : ' ▲') : '');
  }
  pane.el.classList.toggle('active', pane.id === active);
  const shows = pane.quickView || pane.recorder || pane.queueView;
  pane.listEl.hidden = shows;
  pane.colsEl.hidden = shows;
  pane.qviewEl.hidden = !shows;
  renderFilterBar(pane);
  renderRows(pane);
  renderStatus(pane);
}

function renderTabs(pane) {
  pane.tabsEl.innerHTML = pane.tabs
    .map((t, i) => `<div class="tab${i === pane.cur ? ' current' : ''}${t.pinned ? ' pinned' : ''}${t.list ? ' results' : ''}" data-t="${i}" title="${t.list ? 'Results in ' : ''}${esc(t.path)}${t.pinned ? ' (pinned)' : ''}">`
      + `${t.list ? `Results (${t.raw.length.toLocaleString()})` : esc(baseName(t.path) || '/')}</div>`)
    .join('');
}

function rowClass(pane, tab, i) {
  const e = tab.entries[i];
  let c = 'row';
  if (e.isDir) c += ' dir';
  if (e.isLink) c += ' link';
  if (e.webOnly) c += ' webonly';
  if (fileColor(e)) c += ' colored';
  if (e.name[0] === '.' && e.name !== '..') c += ' hidden';
  if (i === tab.cursor) c += ' cursor';
  if (tab.selected.has(e.name)) c += ' selected';
  return c;
}

/** Virtualised list: only the visible rows exist in the DOM. Cursor and selection
 *  changes only touch classes so a row being dragged is never replaced. */
function renderRows(pane) {
  const tab = T(pane);
  const n = tab.entries.length;
  pane.spacerEl.style.height = `${n * ROW_H}px`;
  const top = pane.listEl.scrollTop;
  const h = pane.listEl.clientHeight || 800;
  const first = Math.max(0, Math.floor(top / ROW_H) - 4);
  const last = Math.min(n, Math.ceil((top + h) / ROW_H) + 4);
  const key = `${pane.cur}:${tab.version}:${first}:${last}`;
  if (key === pane.rendered) {
    for (const row of pane.rowsEl.children) row.className = rowClass(pane, tab, +row.dataset.i);
    return;
  }
  pane.rendered = key;
  let html = '';
  for (let i = first; i < last; i++) {
    const e = tab.entries[i];
    const up = e === UP_ENTRY;
    const size = up ? '' : e.isDir ? (tab.dirSizes.has(e.name) ? fmtSize(tab.dirSizes.get(e.name)) : '&lt;DIR&gt;') : fmtSize(e.size);
    const icon = up ? ICON_UP : e.isDir ? ICON_DIR : ICON_FILE;
    const color = fileColor(e);
    html += `<div class="${rowClass(pane, tab, i)}" data-i="${i}" style="top:${i * ROW_H}px${color ? `;--fc:${color}` : ''}" draggable="${!up}">`
      + `<span class="name">${icon}<span>${nameHtml(settings.extInName ? e.name : e.base)}</span></span><span class="ext">${esc(e.ext)}</span>`
      + `<span class="num" title="${up || e.isDir ? '' : e.size.toLocaleString() + ' bytes'}">${size}</span>`
      + `<span class="date">${up ? '' : fmtDate(e.mtime)}</span><span class="attr">${up ? '' : modeStr(e)}</span></div>`;
  }
  pane.rowsEl.innerHTML = html;
}

/** A name; in a results panel its folder part ("src/") is dimmed. */
function nameHtml(name) {
  const cut = name.lastIndexOf('/', name.length - 2) + 1;
  return cut ? `<span class="ldir">${esc(name.slice(0, cut))}</span>${esc(name.slice(cut))}` : esc(name);
}

function renderStatus(pane) {
  if (pane.recorder) return recStatus();
  if (pane.queueView) return;
  const tab = T(pane);
  let files = 0, dirs = 0, bytes = 0, sFiles = 0, sDirs = 0, sBytes = 0;
  for (const e of tab.entries) {
    if (e === UP_ENTRY) continue;
    const size = e.isDir ? tab.dirSizes.get(e.name) || 0 : e.size;
    const sel = tab.selected.has(e.name);
    if (e.isDir) { dirs++; if (sel) sDirs++; } else { files++; if (sel) sFiles++; }
    bytes += size;
    if (sel) sBytes += size;
  }
  const hidden = tab.filter ? tab.raw.length - files - dirs : 0;
  const hiddenSel = hidden ? tab.raw.filter((e) => tab.selected.has(e.name)).length - sFiles - sDirs : 0;
  pane.statusEl.textContent = `${fmtSize(sBytes)} / ${fmtSize(bytes)} in ${sFiles} / ${files} files, ${sDirs} / ${dirs} folders selected`
    + (hidden ? ` · ${hidden} hidden by the filter${hiddenSel ? ` (${hiddenSel} selected, left out of operations)` : ''}` : '');
  // Selecting several audio files shows them all in quick view.
  if (panes[other(pane.id)]?.quickView && (multi.el || sFiles > 1)) updateQuickView();
}

function ensureVisible(pane) {
  const l = pane.listEl;
  const y = T(pane).cursor * ROW_H;
  if (y < l.scrollTop) l.scrollTop = y;
  else if (y + ROW_H > l.scrollTop + l.clientHeight) l.scrollTop = y + ROW_H - l.clientHeight;
}

function setCursor(pane, i) {
  const tab = T(pane);
  tab.cursor = Math.max(0, Math.min(tab.entries.length - 1, i));
  ensureVisible(pane);
  renderRows(pane);
  renderStatus(pane);
  updateQuickView();
}

function setSelected(tab, e, on) {
  if (!e || e === UP_ENTRY) return;
  if (on) tab.selected.add(e.name); else tab.selected.delete(e.name);
}
const toggleSelected = (tab, e) => setSelected(tab, e, !tab.selected.has(e?.name));

function updateChrome() {
  const path = T().path;
  $('#cmd-path').innerHTML = `<bdi>${esc(path)}&gt;</bdi>`;
  $('#btn-hidden').classList.toggle('on', settings.showHidden);
  appWindow.setTitle(`Qommander — ${path}`).catch(() => {});
}

function setActive(id) {
  if (panes[id].quickView) toggleQuickView(false);
  // The recorder's panel stays the recorder while it records; the other panel stays active.
  if (panes[id].recorder && !closeRecorder()) return;
  const changed = active !== id;
  active = id;
  for (const p of Object.values(panes)) p.el.classList.toggle('active', p.id === active);
  if (changed) {
    for (const p of Object.values(panes)) renderRows(p);
    updateChrome();
    saveState();
  }
}

function focusPanels() {
  if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur();
}

// ── filter (Ctrl+F) ────────────────────────────────────────────────────────

/** Panel filter: file types separated by spaces, commas or ;. A plain "iso" or ".iso"
 *  means *.iso, and wildcards work too. Folders always stay visible. */
const filterTokens = (text) => text.split(/[\s,;]+/).filter(Boolean);
const filterRegex = (text) => colorMaskRegex(filterTokens(text).join(';'));
const tokenExt = (t) => t.replace(/^\*?\./, '').toLowerCase();
/** Name filter (Ctrl+I): names containing the text, where * and ? are wildcards ("a*b"). */
const nameRegex = (text) => new RegExp(text.trim().replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*').replace(/\?/g, '.'), 'i');

function setFilter(pane, text) {
  const tab = T(pane);
  tab.filter = text.trim();
  resort(pane);
}

function renderFilterBar(pane) {
  const tab = T(pane);
  pane.filterBarEl.hidden = !tab.filter && !pane.editingFilter;
  if (pane.filterBarEl.hidden) return;
  if (document.activeElement !== pane.filterEl) pane.filterEl.value = tab.filter;
  pane.filterEl.classList.toggle('invalid', !!tab.badFilter);
  pane.filterEl.title = tab.badFilter ? 'This filter isn’t a valid pattern, so nothing matches it' : '';
  const byName = tab.filterMode === 'name';
  $('.label', pane.filterBarEl).textContent = byName ? 'Name' : 'Types';
  pane.filterEl.placeholder = byName ? 'Part of the name; * and ? are wildcards, e.g. mix*final' : 'File types, e.g. iso deb';
  if (byName) { pane.chipsEl.innerHTML = ''; return; }
  // Chips for the file types in this folder, most common first.
  const counts = new Map();
  for (const e of tab.raw) if (!e.isDir && e.ext) counts.set(e.ext.toLowerCase(), (counts.get(e.ext.toLowerCase()) || 0) + 1);
  const on = new Set(filterTokens(tab.filter).map(tokenExt));
  pane.chipsEl.innerHTML = [...counts].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0, 16)
    .map(([ext, n]) => `<button class="chip${on.has(ext) ? ' on' : ''}" data-ext="${esc(ext)}" tabindex="-1">${esc(ext)} <span>${n}</span></button>`)
    .join('');
}

function openFilter(pane = P(), mode = 'types') {
  const tab = T(pane);
  if (tab.filterMode !== mode) {
    tab.filterMode = mode;
    pane.filterEl.value = '';
    if (tab.filter) setFilter(pane, '');
  }
  pane.editingFilter = true;
  renderFilterBar(pane);
  pane.filterEl.focus();
  pane.filterEl.select();
}

function closeFilter(pane, clear) {
  pane.editingFilter = false;
  if (clear) setFilter(pane, '');
  else renderFilterBar(pane);
  focusPanels();
}

function wireFilter(pane) {
  pane.filterEl.addEventListener('input', () => setFilter(pane, pane.filterEl.value));
  pane.filterEl.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') closeFilter(pane, true);
    else if (e.key === 'Enter' || e.key === 'ArrowDown' || e.key === 'Tab') closeFilter(pane, false);
    else return;
    e.preventDefault();
    e.stopPropagation();
  });
  pane.filterEl.addEventListener('blur', () => { if (pane.editingFilter) { pane.editingFilter = false; renderFilterBar(pane); } });
  $('.label', pane.filterBarEl).addEventListener('mousedown', (e) => e.preventDefault());
  $('.label', pane.filterBarEl).addEventListener('click', () => openFilter(pane, T(pane).filterMode === 'name' ? 'types' : 'name'));
  $('.clear', pane.filterBarEl).addEventListener('mousedown', (e) => e.preventDefault());
  $('.clear', pane.filterBarEl).addEventListener('click', () => closeFilter(pane, true));
  // Keep the input focused while clicking chips, so a chip click doesn't end editing.
  pane.chipsEl.addEventListener('mousedown', (e) => { if (e.target.closest('.chip')) e.preventDefault(); });
  pane.chipsEl.addEventListener('click', (e) => {
    const chip = e.target.closest('.chip');
    if (!chip) return;
    const tokens = filterTokens(T(pane).filter);
    const ext = chip.dataset.ext;
    const kept = tokens.filter((t) => tokenExt(t) !== ext);
    const text = (kept.length < tokens.length ? kept : [...tokens, ext]).join(' ');
    pane.filterEl.value = text;
    setFilter(pane, text);
  });
}

// ── loading and sorting ────────────────────────────────────────────────────

function applySort(tab) {
  const { key, desc } = tab.sort;
  const m = desc ? -1 : 1;
  const byName = (a, b) => collator.compare(a.name, b.name);
  const sizeOf = (e) => (e.isDir ? tab.dirSizes.get(e.name) ?? -1 : e.size);
  const cmp = {
    name: byName,
    ext: (a, b) => collator.compare(a.ext, b.ext) || byName(a, b),
    size: (a, b) => sizeOf(a) - sizeOf(b) || byName(a, b),
    date: (a, b) => a.mtime - b.mtime || byName(a, b),
  }[key];
  const nameFilter = tab.filter && tab.filterMode === 'name';
  // A filter that isn't a valid pattern matches nothing (and is marked), so the list always
  // follows the folder: before, the error left the old folder's rows on screen.
  let re = null;
  try { re = tab.filter ? (nameFilter ? nameRegex(tab.filter) : filterRegex(tab.filter)) : null; tab.badFilter = false; }
  catch { re = /(?!)/; tab.badFilter = true; }
  const dirs = tab.raw.filter((e) => e.isDir && (!nameFilter || re.test(e.name))).sort((a, b) => m * cmp(a, b));
  const files = tab.raw.filter((e) => !e.isDir && (!re || re.test(e.name))).sort((a, b) => m * cmp(a, b));
  // Selected files the filter hides stay selected, but operations only take visible ones (targetEntries).
  tab.entries = [...(!isRoot(tab.path) || tab.list ? [UP_ENTRY] : []), ...dirs, ...files];
  tab.version++;
}

function resort(pane) {
  const tab = T(pane);
  const name = tab.entries[tab.cursor]?.name;
  applySort(tab);
  tab.cursor = Math.max(0, tab.entries.findIndex((e) => e.name === name));
  render(pane);
  ensureVisible(pane);
}

function setSort(pane, key) {
  const tab = T(pane);
  tab.sort = { key, desc: tab.sort.key === key ? !tab.sort.desc : false };
  resort(pane);
  saveState();
}

/** Loads `path` into the pane's current tab. Keeps cursor and selection on a
 *  refresh; on navigating up, puts the cursor on the directory we came from. */
async function loadDir(pane, path, opts = {}) {
  let tab = T(pane);
  // Only the latest load of a tab counts: an older one (a refresh, or the folder a new tab
  // starts in) can finish after a newer one and must not take the tab back.
  const seq = (tab.loadSeq = (tab.loadSeq || 0) + 1);
  // A results panel (tab.list) stays one while it is refreshed; going anywhere else ends it.
  const list = tab.list && path === tab.path && !opts.leaveList ? tab.list : null;
  let res;
  const reading = readingStart(pane, tab, seq, path, opts);
  try {
    res = list
      ? { path, entries: await invoke('stat_paths', { root: path, paths: list.paths }), free: null, archive: null }
      : await invoke('list_dir', { path, showHidden: settings.showHidden, token: reading.token });
    readingEnd(pane, reading);
  } catch (e) {
    readingEnd(pane, reading);
    if (String(e).startsWith('not connected: ') && !opts.noLogin && tab.loadSeq === seq) {
      return (await connectServer(path)) ? loadDir(pane, path, { ...opts, noLogin: true }) : false;
    }
    if (String(e).startsWith(PROTON_SIGNED_OUT) && !opts.noLogin && !opts.silent && tab.loadSeq === seq) {
      return (await protonSignIn()) ? loadDir(pane, path, { ...opts, noLogin: true }) : false;
    }
    if (tab.loadSeq !== seq) return null;
    if (!opts.silent) toast(e, true);
    return false;
  }
  if (T(pane) !== tab || tab.loadSeq !== seq) return null;
  const webOnly = new Set(res.webOnly || []);
  for (const e of res.entries) {
    [e.base, e.ext] = splitExt(e);
    if (webOnly.has(e.name)) e.webOnly = true;
  }
  // A pinned tab stays where it is: going elsewhere opens a new tab next to it.
  if (tab.pinned && tab.path && res.path !== tab.path) {
    const next = newTab(tab.path, { ...tab.sort });
    pane.tabs.splice(pane.cur + 1, 0, next);
    pane.cur++;
    pane.rendered = '';
    tab = next;
  }

  const oldPath = tab.path;
  const oldName = tab.entries[tab.cursor]?.name;
  const changed = res.path !== oldPath;
  tab.raw = res.entries;
  tab.list = list;
  tab.free = res.free;
  tab.archive = res.archive;
  tab.jump ||= res.path;
  if (changed) {
    tab.path = res.path;
    if (!opts.silent) recordVisit(res.path);
    tab.selected.clear();
    tab.dirSizes.clear();
  } else {
    const names = new Set(res.entries.map((e) => e.name));
    for (const n of tab.selected) if (!names.has(n)) tab.selected.delete(n);
  }
  if ((changed || !tab.history.length) && opts.history !== false) {
    tab.history = tab.history.slice(0, tab.hpos + 1);
    tab.history.push(res.path);
    tab.hpos = tab.history.length - 1;
  }
  applySort(tab);

  let want = opts.focus ?? (changed ? null : oldName);
  const prefix = res.path.endsWith('/') ? res.path : `${res.path}/`;
  if (want == null && changed && oldPath.startsWith(prefix)) {
    want = oldPath.slice(prefix.length).split('/')[0];
  }
  let idx = want != null ? tab.entries.findIndex((e) => e.name === want) : -1;
  if (idx < 0) idx = changed ? 0 : Math.min(tab.cursor, tab.entries.length - 1);
  tab.cursor = Math.max(0, idx);
  if (changed) pane.listEl.scrollTop = 0;

  if (pane.watched !== tab.path) {
    pane.watched = tab.path;
    invoke('watch_dir', { pane: pane.id, path: tab.path }).catch(() => {});
  }
  render(pane);
  ensureVisible(pane);
  renderRows(pane);
  if (pane.id === active) updateChrome();
  updateQuickView();
  saveState();
  return true;
}

const refresh = (pane, silent = true) => loadDir(pane, T(pane).path, { silent });
const refreshAll = () => Promise.all(Object.values(panes).map((p) => refresh(p)));

const changeTimers = {};
/** A change in a watched folder reloads it once things settle, and during a long run of
 *  changes (a copy into it) still every so often: more seldom the bigger the folder, as
 *  listing and sorting 100 000 entries takes a good part of a second. */
function changed(id) {
  if (changeTimers[id]) return;
  const pane = panes[id];
  if (!pane) return;
  const delay = 250 + Math.min(4000, (T(pane).entries?.length || 0) / 40);
  changeTimers[id] = setTimeout(() => {
    changeTimers[id] = null;
    // Not while the panel is reading a folder: that would replace the folder being opened.
    if (pane.reading) return changed(id);
    loadDir(pane, T(pane).path, { silent: true, background: true });
  }, delay);
}
listen('dir-changed', ({ payload: id }) => changed(id));

// ── music player ───────────────────────────────────────────────────────────
// For listening, apart from quick view (which is for samples): keeps playing while you browse
// and works through a queue. Alt+Enter plays the selection (one file: the folder's music from
// there on), Alt+Q adds to the queue, Alt+M pauses, Alt+N / Alt+B next and previous,
// Alt+Shift+Q shows the queue in the other panel. The sound comes from player.rs (symphonia
// through PipeWire), which streams and goes on to the next track by itself without a gap;
// this side keeps the queue and tells it what follows. Playlists are .m3u8 files: Enter on one
// plays it, and the queue saves as one.

const MUSIC_RE = /\.(mp3|flac|ogg|oga|m4a|aac|wav|aiff?)$/i;
const isPlaylistName = (name) => /\.m3u8?$/i.test(name);
/** Drawn, so they match each other and the theme whatever the font has (⏮ ⏭ fall back to another font). */
const MUSIC_ICON_PLAY = '<svg class="m-icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M4.5 2.9v10.2a.7.7 0 0 0 1.05.6l8.2-5.1a.7.7 0 0 0 0-1.2l-8.2-5.1a.7.7 0 0 0-1.05.6z"/></svg>';
const MUSIC_ICON_EXPAND = '<svg class="m-icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M9.5 2.5h4v4M13.5 2.5 9 7M6.5 13.5h-4v-4M2.5 13.5 7 9" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>';
const MUSIC_ICON_COLLAPSE = '<svg class="m-icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M13 7H9V3M9 7l4.5-4.5M3 9h4v4M7 9l-4.5 4.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>';
/** The playing track in the queue: three bars bouncing like a meter. */
const QUEUE_PLAYING = '<span class="q-eq" aria-label="Playing"><i></i><i></i><i></i></span>';
const MUSIC_ICON_PAUSE = '<svg class="m-icon" viewBox="0 0 16 16" aria-hidden="true"><rect x="3.5" y="2.5" width="3.2" height="11" rx="0.8"/><rect x="9.3" y="2.5" width="3.2" height="11" rx="0.8"/></svg>';

const music = {
  queue: [], index: -1,
  /** The engine has the current track (playing or paused). */
  loaded: false, paused: true, ms: 0, failures: 0,
  /** Where to continue after a restart (ms), from the saved state. */
  resumeAt: 0, seeking: false, coverFor: null, savedAt: -1,
  /** Selected tracks in the queue (the track objects, so moves don't disturb it). */
  qsel: new Set(),
};

const fmtDur = (ms) => {
  const s = Math.round((ms || 0) / 1000);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
};

/** Tells the engine which track follows the current one. */
function musicSyncNext() {
  if (music.loaded) invoke('player_next', { next: music.queue[music.index + 1]?.path ?? null }).catch(() => {});
}

function musicPlay(i, fromMs = 0) {
  if (i < 0 || i >= music.queue.length) {
    // The end of the queue: stay on the last track, ready to play it again.
    invoke('player_stop').catch(() => {});
    Object.assign(music, { loaded: false, paused: true, ms: 0 });
    renderMusic();
    return;
  }
  Object.assign(music, { index: i, loaded: true, paused: false, ms: fromMs, resumeAt: 0 });
  // Events of earlier loads (a thread still fading out) are ignored by their session.
  music.session = (music.session || 0) + 1;
  invoke('player_load', { session: music.session, path: music.queue[i].path, next: music.queue[i + 1]?.path ?? null, startMs: Math.round(fromMs), paused: false })
    .catch((e) => toast(e, true));
  renderMusic();
  saveMusic();
}

/** Plays (or with `add`, queues) the music in `paths`: files, folders and playlists. */
async function musicStart(paths, { add = false, startPath = null } = {}) {
  if (paths.some((p) => isRemote(p) || archiveOf(p))) {
    toast('The music player plays files on this computer: copy them here first.', true);
    return;
  }
  let tracks;
  try { tracks = await invoke('music_tracks', { paths }); } catch (e) { toast(e, true); return; }
  if (!tracks.length) { toast('No music there: MP3, FLAC, Ogg, M4A, WAV or AIFF files, or .m3u playlists.', true); return; }
  if (add) {
    const was = music.queue.length;
    music.queue.push(...tracks);
    toast(`Added ${tracks.length === 1 ? `“${tracks[0].title}”` : `${tracks.length} tracks`} to the queue`);
    // Nothing playing (or the queue had run out): start with what was added.
    if (!music.loaded) musicPlay(was);
    else { musicSyncNext(); renderMusic(); saveMusic(); }
    return;
  }
  music.queue = tracks;
  music.qsel.clear();
  music.failures = 0;
  const at = startPath ? Math.max(0, tracks.findIndex((t) => t.path === startPath)) : 0;
  musicPlay(at);
}

/** Alt+Enter: the selection, or with one music file under the cursor, the folder's music from it on. */
function musicPlaySelection(add = false) {
  const pane = P(), tab = T(pane);
  const ents = targetEntries(pane);
  if (!ents.length) return;
  if (!add && !tab.selected.size && !ents[0].isDir && MUSIC_RE.test(ents[0].name)) {
    const files = tab.entries.filter((e) => e !== UP_ENTRY && !e.isDir && MUSIC_RE.test(e.name)).map((e) => join(tab.path, e.name));
    return musicStart(files, { startPath: join(tab.path, ents[0].name) });
  }
  musicStart(targetPaths(pane), { add });
}

function musicSetPaused(paused) {
  if (!music.loaded || music.paused === paused) return;
  music.paused = paused;
  invoke('player_pause', { paused }).catch(() => {});
  renderMusic();
  saveMusic();
}

function musicToggle() {
  if (!music.queue.length) { toast('Nothing to play: Alt+Enter plays the selected music, Alt+Q queues it'); return; }
  if (!music.loaded) return musicPlay(Math.max(0, music.index), music.resumeAt);
  musicSetPaused(!music.paused);
}

function musicNext() { if (music.queue.length) musicPlay(music.index + 1); }
function musicPrev() {
  if (!music.queue.length) return;
  // As players do: the first seconds go to the previous track, later ones back to the start.
  if (music.ms > 3000 || music.index <= 0) {
    if (music.loaded) musicSeekTo(0);
    else musicPlay(Math.max(0, music.index));
    return;
  }
  musicPlay(music.index - 1);
}

/** Jumps to `ms` in the current track (or, not loaded, where Play will start). */
function musicSeekTo(ms) {
  if (!Number.isFinite(ms)) return;
  ms = Math.max(0, Math.round(ms));
  if (music.loaded) { invoke('player_seek', { ms }).catch(() => {}); music.ms = ms; }
  else music.resumeAt = ms;
  musicTime();
  mprisSync(true);
}

/** Quick view is playing a sample: the music pauses (and stays paused). */
function musicPauseForPreview() {
  musicSetPaused(true);
}

function musicClose() {
  invoke('player_stop').catch(() => {});
  Object.assign(music, { queue: [], index: -1, loaded: false, paused: true, ms: 0, resumeAt: 0, coverFor: null });
  music.qsel.clear();
  toggleQueueView(false);
  renderMusic();
  saveMusic();
}

/** The queue and where it was, so it is there again after a restart (paused), under a key
 *  of its own: the queue (2.5 MB for 5000 tracks) is written only when it changed, the place
 *  in it at most every few seconds. At most 5000 tracks are kept: those around the current
 *  one, so it is among them. */
const MUSIC_KEY = 'qommander-music';
let musicSaved = { sig: '', from: -1 }, musicTimer = null;
function saveMusic() {
  musicTimer ??= setTimeout(flushMusic, 2000);
}
function flushMusic() {
  clearTimeout(musicTimer);
  musicTimer = null;
  if (!music.queue.length) {
    if (musicSaved.sig !== 'empty') { storeItem(MUSIC_KEY, 'null'); musicSaved = { sig: 'empty', from: -1 }; }
    return;
  }
  const from = Math.max(0, Math.min(music.index - 2500, music.queue.length - 5000));
  const queue = music.queue.slice(from, from + 5000);
  // A cheap fingerprint of the paths (FNV-1a), instead of writing them all every time.
  let h = 0x811c9dc5;
  for (const t of queue) for (let i = 0; i < t.path.length; i++) h = Math.imul(h ^ t.path.charCodeAt(i), 16777619);
  const sig = `${queue.length}:${h >>> 0}`;
  const at = { index: music.index - from, atMs: Math.floor(music.loaded ? music.ms : music.resumeAt) };
  if (sig !== musicSaved.sig || from !== musicSaved.from) {
    storeItem(MUSIC_KEY, JSON.stringify({ queue, ...at }));
    musicSaved = { sig, from };
  }
  storeItem(`${MUSIC_KEY}-at`, JSON.stringify(at));
}
/** What saveMusic kept: the queue, with the latest place in it. */
function loadMusic() {
  try {
    const m = JSON.parse(localStorage.getItem(MUSIC_KEY));
    if (!m?.queue) return settings.music ?? null; // saved inside the settings up to 0.31
    const at = JSON.parse(localStorage.getItem(`${MUSIC_KEY}-at`) || 'null');
    return at && at.index < m.queue.length ? { ...m, ...at } : m;
  } catch {
    return null;
  }
}

function renderMusic() {
  const bar = $('#music');
  const t = music.queue[music.index] ?? null;
  bar.hidden = !music.queue.length;
  if (!bar.hidden) {
    $('.m-title', bar).textContent = t ? t.title : 'Queue';
    $('.m-sub', bar).textContent = t ? [t.artist, t.album].filter(Boolean).join(' · ') || baseName(parentOf(t.path)) : '';
    $('.m-title', bar).title = t ? t.path : '';
    const playing = music.loaded && !music.paused;
    const play = $('.m-play', bar);
    if (play.dataset.state !== String(playing)) {
      play.dataset.state = String(playing);
      play.innerHTML = playing ? MUSIC_ICON_PAUSE : MUSIC_ICON_PLAY;
      play.setAttribute('aria-label', playing ? 'Pause' : 'Play');
    }
    $('.m-count', bar).textContent = `${music.index + 1}/${music.queue.length}`;
    bar.classList.toggle('playing', playing);
    $('.m-queue', bar).classList.toggle('on', !!queuePane());
    musicCover(t);
    musicTime();
  }
  renderQueue();
  mprisSync();
}

// ── the music player on the desktop (MPRIS, src/mpris.rs): the sound applet and media keys ──
let mprisSent = '';
/** Tells the desktop what plays, when something it shows changed (or with `seeked`, a jump). */
function mprisSync(seeked = false) {
  const t = music.queue[music.index] ?? null;
  const status = !music.queue.length ? 'stopped' : music.loaded && !music.paused ? 'playing' : 'paused';
  const update = {
    status,
    track: t && { index: music.index, path: t.path, title: t.title, artist: t.artist, album: t.album, track: t.track ?? null, durationMs: t.durationMs || 0, cover: !!t.cover },
    volume: settings.musicVolume ?? 0.8,
    canNext: music.index + 1 < music.queue.length,
    canPrev: music.queue.length > 0,
    canSeek: !!t?.durationMs,
  };
  const sig = JSON.stringify(update);
  if (sig === mprisSent && !seeked) return;
  mprisSent = sig;
  invoke('mpris_update', { update: { ...update, ms: Math.round(music.loaded ? music.ms : music.resumeAt), seeked } }).catch(() => {});
}

listen('mpris', ({ payload: a }) => {
  const d = music.queue[music.index]?.durationMs || 0;
  switch (a.action) {
    case 'play': return music.loaded ? musicSetPaused(false) : musicToggle();
    case 'pause': return musicSetPaused(true);
    case 'playPause': return musicToggle();
    // Stop: paused at the start (the queue stays, as with the music bar).
    case 'stop': musicSetPaused(true); return musicSeekTo(0);
    case 'next': return musicNext();
    case 'previous': return musicPrev();
    case 'seek': {
      const to = (music.loaded ? music.ms : music.resumeAt) + a.offsetMs;
      // Past the end goes to the next track, as the spec says.
      return d && to >= d ? musicNext() : musicSeekTo(to);
    }
    case 'setPosition': return musicSeekTo(a.ms);
    case 'volume': {
      settings.musicVolume = Math.min(1, Math.max(0, a.volume));
      $('#music .m-vol').value = Math.round(settings.musicVolume * 100);
      invoke('player_volume', { volume: settings.musicVolume }).catch(() => {});
      saveState();
      return mprisSync();
    }
  }
});

async function musicCover(t) {
  const img = $('#music .m-cover');
  if (music.coverFor === t?.path) return;
  music.coverFor = t?.path ?? null;
  img.hidden = true;
  if (!t?.cover) return;
  const url = await invoke('music_cover', { path: t.path }).catch(() => null);
  if (url && music.coverFor === t.path) { img.src = url; img.hidden = false; }
}

function musicTime() {
  const bar = $('#music');
  if (bar.hidden) return;
  const d = music.queue[music.index]?.durationMs || 0;
  const ms = music.loaded ? music.ms : music.resumeAt;
  $('.m-time', bar).textContent = fmtDur(ms);
  $('.m-dur', bar).textContent = fmtDur(d);
  if (!music.seeking) $('.m-seek', bar).value = d ? Math.round((ms / d) * 1000) : 0;
}

listen('player-track', ({ payload }) => {
  if (payload.session !== music.session) return;
  // The engine went on to the next track by itself (or started the one asked for). Looked up
  // from the current track on, so a queue reordered just then still finds it.
  if (music.queue[music.index]?.path !== payload.path) {
    // A reorder can also have put it before the current one.
    let i = music.queue.findIndex((t, k) => k > music.index && t.path === payload.path);
    if (i < 0) i = music.queue.findIndex((t) => t.path === payload.path);
    if (i >= 0) { music.index = i; music.ms = 0; }
  }
  const t = music.queue[music.index];
  if (t?.path === payload.path && payload.durationMs) t.durationMs = payload.durationMs;
  music.failures = 0;
  musicSyncNext();
  renderMusic();
  saveMusic();
});

listen('player-position', ({ payload }) => {
  if (payload.session !== music.session || music.queue[music.index]?.path !== payload.path) return;
  music.ms = payload.ms;
  musicTime();
  // Now and then, so quitting mid-song continues from about there.
  const s = Math.floor(payload.ms / 1000);
  if (!payload.paused && s % 15 === 0 && s !== music.savedAt) { music.savedAt = s; saveMusic(); }
});

listen('player-ended', ({ payload }) => {
  if (payload.session !== music.session) return;
  // Nothing followed: the end of the queue.
  Object.assign(music, { loaded: false, paused: true, ms: 0 });
  renderMusic();
  saveMusic();
});

listen('player-error', ({ payload }) => {
  if (payload.session !== music.session) return;
  // The track it's about: the current one, or the next (an error opening the one that follows).
  const at = [music.index, music.index + 1].find((k) => music.queue[k]?.path === payload.path);
  const i = at ?? music.queue.findIndex((t) => t.path === payload.path);
  toast(`${music.queue[i]?.title || baseName(payload.path)}: ${payload.error}`, true);
  // A few unplayable files are skipped; a whole queue of them stops.
  if (i >= 0 && ++music.failures < 3) musicPlay(i + 1);
  else { music.failures = 0; Object.assign(music, { loaded: false, paused: true }); renderMusic(); }
});

function initMusic() {
  const bar = $('#music');
  const volume = settings.musicVolume ?? 0.8;
  invoke('player_volume', { volume }).catch(() => {});
  playerAnalysis();
  $('.m-vol', bar).value = Math.round(volume * 100);
  bar.addEventListener('mousedown', (e) => { if (e.target.tagName === 'BUTTON') e.preventDefault(); });
  bar.addEventListener('click', (e) => {
    const a = e.target.closest('[data-m]')?.dataset.m;
    ({ prev: musicPrev, next: musicNext, toggle: musicToggle, queue: () => toggleQueueView(), close: musicClose })[a]?.();
  });
  const seek = $('.m-seek', bar);
  seek.addEventListener('input', () => { music.seeking = true; });
  seek.addEventListener('change', () => {
    music.seeking = false;
    const d = music.queue[music.index]?.durationMs || 0;
    musicSeekTo((seek.value / 1000) * d);
    seek.blur(); // keys go back to the file list
  });
  const vol = $('.m-vol', bar);
  vol.addEventListener('input', () => {
    settings.musicVolume = vol.value / 100;
    invoke('player_volume', { volume: settings.musicVolume }).catch(() => {});
    mprisSync();
  });
  vol.addEventListener('change', () => { saveState(); vol.blur(); });
  const saved = loadMusic();
  delete settings.music;
  if (saved?.queue?.length) {
    music.queue = saved.queue;
    music.index = Math.min(Math.max(saved.index ?? 0, 0), saved.queue.length - 1);
    music.resumeAt = saved.atMs || 0;
  }
  renderMusic();
}

// The queue, in the other panel (like the recorder).
const queuePane = () => Object.values(panes).find((p) => p.queueView);

function toggleQueueView(on) {
  const open = queuePane();
  const want = on ?? !open;
  if (!want) {
    if (music.full) toggleMusicFull(false);
    if (open) {
      open.queueView = false;
      music.an = music.lv = null;
      open.qviewEl.innerHTML = '';
      open.qviewEl.onclick = open.qviewEl.onmousedown = open.qviewEl.ondblclick = null;
      open.rendered = '';
      render(open);
      renderMusic();
    }
    return;
  }
  if (open) return;
  if (!music.queue.length) { toast('The queue is empty: Alt+Q adds the selected music'); return; }
  const target = panes[other(active)];
  if (target.quickView) toggleQuickView(false);
  if (target.recorder && !closeRecorder()) return;
  target.queueView = true;
  target.rendered = '';
  target.qviewEl.onclick = queueClick;
  target.qviewEl.onmousedown = queueMouseDown;
  target.qviewEl.ondblclick = (e) => {
    const li = e.target.closest('li[data-i]');
    if (li && !e.target.closest('button')) musicPlay(+li.dataset.i);
  };
  render(target);
  renderMusic();
}

function renderQueue() {
  const pane = queuePane();
  if (!pane) return;
  if (!music.queue.length) return toggleQueueView(false);
  // The frame is built once, so the analyzer's canvases keep their state; the parts change.
  if (!$('.queue', pane.qviewEl)) {
    pane.qviewEl.innerHTML = `<div class="queue${settings.npFolded ? ' folded' : ''}" style="--q-split:${Math.round((settings.queueSplit ?? 0.5) * 100)}%">
        <div class="q-head"><b>Queue</b><span class="muted q-sum"></span>
          <span class="grow"></span><button data-q="save">Save as playlist…</button><button data-q="clear">Clear</button><button data-q="full" class="q-full"></button><button data-q="hide" title="Close the queue (Alt+Shift+Q)">✕</button></div>
        <div class="q-body">
          <ol class="q-list"></ol>
          <div class="q-split" title="Drag to share the space between the queue and the details"></div>
          <div class="np">
            <div class="np-strip"><span>Details, spectrum and levels</span></div>
            <button class="np-fold" data-q="fold" title="${settings.npFolded ? 'Show the details, spectrum and levels' : 'Fold the details away'}" aria-label="${settings.npFolded ? 'Show the details, spectrum and levels' : 'Fold the details away'}"><svg class="m-icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 5.6a1 1 0 0 1 1.4 0L8 9l3.4-3.4a1 1 0 1 1 1.4 1.4l-4.1 4.1a1 1 0 0 1-1.4 0L3.2 7a1 1 0 0 1 0-1.4z"/></svg></button>
            <div class="np-show">${NP_SHOW.map(([k, label, key]) => `<button data-q="${k}" class="${settings[key] ? 'on' : ''}" aria-pressed="${!!settings[key]}" title="${settings[key] ? 'Hide' : 'Show'} the ${label.toLowerCase()}">${label}</button>`).join('')}</div>
            <div class="np-top">
              <div class="np-cover"><img alt="" hidden><span aria-hidden="true">♪</span></div>
              <div class="np-info">
                <div class="np-title"></div><div class="np-sub"></div><div class="np-tech"></div>
                <dl class="np-tags"></dl>
              </div>
            </div>
            <div class="np-meters${settings.npSpectrum ? '' : ' no-spec'}${settings.npLevels ? '' : ' no-lev'}">
              <canvas class="analyzer np-analyzer"></canvas>
              <div class="np-side"><canvas class="np-levels"></canvas><div class="np-loud"></div></div>
            </div>
          </div>
        </div>
      </div>`;
    music.npFor = null;
    initQueueSplit(pane);
  }
  const full = $('.q-full', pane.qviewEl);
  if (full.dataset.state !== String(!!music.full)) {
    full.dataset.state = String(!!music.full);
    full.innerHTML = music.full ? MUSIC_ICON_COLLAPSE : MUSIC_ICON_EXPAND;
    full.title = music.full ? 'Back to the file panels (Esc or Alt+Shift+M)' : 'Music player: the queue in the whole window (Alt+Shift+M)';
  }
  const list = $('.q-list', pane.qviewEl);
  const scroll = list.childElementCount ? list.scrollTop : null;
  const total = music.queue.reduce((s, t) => s + (t.durationMs || 0), 0);
  $('.q-sum', pane.qviewEl).textContent = `${music.queue.length} ${music.queue.length === 1 ? 'track' : 'tracks'} · ${fmtDur(total)}`;
  if (!(music.qcursor >= 0 && music.qcursor < music.queue.length)) music.qcursor = Math.max(0, music.index);
  for (const t of music.qsel) if (!music.queue.includes(t)) music.qsel.delete(t);
  list.innerHTML = music.queue.map((t, i) => `<li class="${i === music.index ? 'now' : ''}${i === music.qcursor ? ' cursor' : ''}${music.qsel.has(t) ? ' sel' : ''}" data-i="${i}" title="${esc(t.path)}">`
    + `<span class="q-n">${i === music.index ? (music.loaded && !music.paused ? QUEUE_PLAYING : MUSIC_ICON_PAUSE) : i + 1}</span>`
    + `<span class="q-t"><b>${esc(t.title)}</b>${t.artist ? ` <span class="muted">${esc(t.artist)}</span>` : ''}</span>`
    + `<span class="q-d">${fmtDur(t.durationMs)}</span>`
    + '<span class="q-b"><button data-q="up" title="Earlier">↑</button><button data-q="down" title="Later">↓</button><button data-q="remove" title="Remove from the queue">✕</button></span></li>').join('');
  if (scroll != null) list.scrollTop = scroll;
  else list.children[music.index]?.scrollIntoView({ block: 'center' });
  queueStatus(pane, total);
  renderNowPlaying(pane);
  drawMusicMeters();
}

/** The details under the queue: cover, tags and the format of the current track. */
async function renderNowPlaying(pane) {
  const np = $('.np', pane.qviewEl);
  const t = music.queue[music.index];
  if (!np || !t || music.npFor === t.path) return;
  music.npFor = t.path;
  $('.np-title', np).textContent = t.title;
  $('.np-sub', np).textContent = [t.artist, t.album].filter(Boolean).join(' · ');
  $('.np-tech', np).textContent = '';
  $('.np-tags', np).innerHTML = '';
  const img = $('.np-cover img', np);
  img.hidden = true;
  const [info, cover] = await Promise.all([
    invoke('audio_info', { path: t.path }).catch(() => null),
    t.cover ? invoke('music_cover', { path: t.path }).catch(() => null) : null,
  ]);
  if (music.npFor !== t.path || !np.isConnected) return;
  if (cover) { img.src = cover; img.hidden = false; }
  if (!info) return;
  const khz = (r) => `${(r / 1000).toLocaleString(undefined, { maximumFractionDigits: 1 })} kHz`;
  const ch = { 1: 'mono', 2: 'stereo' }[info.channels] || (info.channels ? `${info.channels} channels` : '');
  $('.np-tech', np).textContent = [
    info.codec && info.codec !== info.container ? `${info.container} · ${info.codec}` : info.container,
    info.lossless ? 'lossless' : '', info.bitDepth ? `${info.bitDepth}-bit` : '', info.sampleRate ? khz(info.sampleRate) : '', ch,
    info.bitrate ? `${info.bitrate.toLocaleString()} kbps` : '', info.durationMs ? fmtDur(info.durationMs) : '',
  ].filter(Boolean).join(' · ');
  let group = null, html = '';
  for (const [g, label, value] of info.rows) {
    if (g !== group) { group = g; html += `<dt class="np-group">${esc(g)}</dt><dd class="np-group"></dd>`; }
    html += `<dt>${esc(label)}</dt><dd title="${esc(value)}">${esc(value)}</dd>`;
  }
  $('.np-tags', np).innerHTML = html;
}

/** Music mode: the queue's panel takes the whole window; the file panel, the command line and
 *  the function keys step aside. Esc or the same button (Alt+Shift+M) brings them back. */
function toggleMusicFull(on = !music.full) {
  if (on && !queuePane()) toggleQueueView(true);
  const pane = queuePane();
  if (on && !pane) return;
  music.full = on;
  document.body.classList.toggle('music-full', on);
  for (const p of Object.values(panes)) p.el.classList.toggle('music-full-pane', on && p === pane);
  if (on) setActive(pane.id);
  renderQueue();
  drawMusicMeters();
}

/** The music player's analysis that can be switched off: queue action, label, setting. */
const NP_SHOW = [['spec', 'Spectrum', 'npSpectrum'], ['lev', 'Levels', 'npLevels']];

/** Tells the player what to analyse: what is switched off isn't worked out at all. */
const playerAnalysis = () => invoke('player_analysis', { spectrum: !!settings.npSpectrum, levels: !!settings.npLevels }).catch(() => {});

/** Shows or hides the music player's spectrum (`spec`) or level meters and loudness (`lev`). */
function toggleAnalysis(which) {
  const [, label, key] = NP_SHOW.find(([k]) => k === which);
  settings[key] = !settings[key];
  playerAnalysis();
  saveState();
  const root = queuePane()?.qviewEl, meters = root && $('.np-meters', root);
  if (meters) {
    meters.classList.toggle(which === 'spec' ? 'no-spec' : 'no-lev', !settings[key]);
    const b = $(`.np-show [data-q=${which}]`, root);
    b.classList.toggle('on', settings[key]);
    b.setAttribute('aria-pressed', String(settings[key]));
    b.title = `${settings[key] ? 'Hide' : 'Show'} the ${label.toLowerCase()}`;
  }
  // Back on, it starts from the floor rather than from what was drawn when it went off. Either
  // way the other one has a new width to be drawn at.
  if (settings[key]) { if (which === 'spec') music.an = null; else music.lv = null; }
  drawMusicMeters();
  toast(`${label} ${settings[key] ? 'shown' : 'hidden'}`);
}

/** Folds the details under the queue away (the queue takes the height) or back (remembered). */
function foldDetails(q) {
  settings.npFolded = !settings.npFolded;
  q.classList.toggle('folded', settings.npFolded);
  const b = $('.np-fold', q), label = settings.npFolded ? 'Show the details, spectrum and levels' : 'Fold the details away';
  b.title = label;
  b.setAttribute('aria-label', label);
  saveState();
  if (!settings.npFolded) drawMusicMeters();
}

/** The handle between the queue and the details: drag to share the space (remembered). */
function initQueueSplit(pane) {
  const q = $('.queue', pane.qviewEl), body = $('.q-body', q), handle = $('.q-split', q);
  handle.addEventListener('mousedown', (e) => {
    e.preventDefault();
    const box = body.getBoundingClientRect();
    const move = (ev) => {
      const f = Math.min(0.85, Math.max(0.15, (ev.clientY - box.top) / box.height));
      settings.queueSplit = f;
      q.style.setProperty('--q-split', `${Math.round(f * 100)}%`);
    };
    const up = () => { removeEventListener('mousemove', move); removeEventListener('mouseup', up); saveState(); };
    addEventListener('mousemove', move);
    addEventListener('mouseup', up);
  });
}

// The analyzer and meters of what is playing: levels come from player.rs as they are heard.
listen('player-meter', ({ payload }) => {
  if (payload.session !== music.session || music.queue[music.index]?.path !== payload.path) return;
  music.meter = payload;
  music.meterAt = performance.now();
  drawMusicMeters();
});

function drawMusicMeters() {
  if (music.raf) return;
  music.raf = requestAnimationFrame(() => {
    music.raf = 0;
    const pane = queuePane();
    const np = pane && $('.np', pane.qviewEl);
    // Nothing to draw while folded away; levels coming in start it again on unfolding.
    if (!np || settings.npFolded) return;
    // Without fresh levels (paused, between tracks) everything falls back to the floor.
    const fresh = music.meter && performance.now() - music.meterAt < 250;
    const m = fresh ? music.meter : { peak: music.meter?.peak.map(() => 0) || [0, 0], bands: [], rate: music.meter?.rate || 44100 };
    const bands = bandsBelow(m.rate);
    if (music.an?.peaks.length !== bands.length) music.an = bandState(bands.length);
    music.lv ??= { peaks: [], held: [], last: 0 };
    const busy = settings.npSpectrum && paintBands($('.np-analyzer', np), music.an, bands, bands.map((_, j) => Math.max(ANALYZER_FLOOR, m.bands[j] ?? ANALYZER_FLOOR)));
    const busyLv = settings.npLevels && paintMeters($('.np-levels', np), music.lv, m.peak);
    const lu = (v) => (v == null || v < -70 ? '—' : v.toFixed(1));
    const loud = $('.np-loud', np);
    const text = fresh || music.meter ? `M ${lu(music.meter?.momentary)} · S ${lu(music.meter?.shortTerm)} · I ${lu(music.meter?.integrated)} LUFS` : '';
    if (loud.textContent !== text) { loud.textContent = text; loud.title = 'Loudness after EBU R128: momentary (0.4 s), short-term (3 s), and integrated over this track so far'; }
    // Keep drawing while levels come in, and until the bars have fallen.
    if (fresh || busy || busyLv) drawMusicMeters();
  });
}

function queueClick(e) {
  const a = e.target.closest('[data-q]')?.dataset.q;
  const li = e.target.closest('li[data-i]');
  const i = li ? +li.dataset.i : -1;
  if (a === 'hide') return toggleQueueView(false);
  if (a === 'clear') return musicClose();
  if (a === 'save') return saveQueueAsPlaylist();
  if (a === 'fold') return foldDetails(e.target.closest('.queue'));
  if (a === 'full') return toggleMusicFull();
  if (a === 'spec' || a === 'lev') return toggleAnalysis(a);
  if (i < 0) return;
  music.qcursor = i;
  if (a === 'up') return queueMove(i, i - 1);
  if (a === 'down') return queueMove(i, i + 1);
  if (a === 'remove') return queueRemove(i);
  // A click on a track is handled on mousedown (cursor, selection, dragging); double-click plays.
}

function queueStatus(pane = queuePane(), total = music.queue.reduce((s, t) => s + (t.durationMs || 0), 0)) {
  if (!pane) return;
  const sel = music.qsel.size;
  pane.statusEl.textContent = `Queue: ${music.queue.length} tracks, ${fmtDur(total)}`
    + (sel ? ` · ${sel} selected: Delete removes them, drag or Alt+↑↓ moves them` : ' · Enter or double-click plays · Ctrl/Shift+click or Insert selects · drag to reorder · Delete removes');
}

/** Marks the selection and cursor in the list without building it again. */
function queueMarks() {
  const pane = queuePane();
  const list = pane && $('.q-list', pane.qviewEl);
  if (!list) return;
  [...list.children].forEach((li, i) => {
    li.classList.toggle('sel', music.qsel.has(music.queue[i]));
    li.classList.toggle('cursor', i === music.qcursor);
  });
  queueStatus();
}

/** Mouse in the queue: click puts the cursor, Ctrl+click and Shift+click select, and a drag
 *  moves the track (or the selected tracks, when it starts on one of them). */
function queueMouseDown(e) {
  if (e.button !== 0 || e.target.closest('button') || e.target.closest('.q-split')) return;
  const li = e.target.closest('.q-list li[data-i]');
  if (!li) return;
  e.preventDefault(); // no text selection while dragging
  const i = +li.dataset.i, t = music.queue[i];
  if (e.shiftKey) {
    const from = Math.max(0, music.qcursor ?? i);
    for (let k = Math.min(from, i); k <= Math.max(from, i); k++) music.qsel.add(music.queue[k]);
  } else if (e.ctrlKey) {
    if (music.qsel.has(t)) music.qsel.delete(t); else music.qsel.add(t);
  }
  music.qcursor = i;
  queueMarks();
  if (e.shiftKey || e.ctrlKey) return;
  // A drag: the selected tracks if it starts on one, otherwise this one.
  const list = li.parentElement, startY = e.clientY;
  const moving = music.qsel.has(t) ? music.queue.filter((x) => music.qsel.has(x)) : [t];
  let dragging = false, at = -1, scroll = 0, raf = 0;
  const mark = (y) => {
    const rows = [...list.children];
    at = rows.length;
    for (let k = 0; k < rows.length; k++) {
      const r = rows[k].getBoundingClientRect();
      if (y < r.top + r.height / 2) { at = k; break; }
    }
    rows.forEach((r, k) => {
      r.classList.toggle('drop-before', k === at);
      r.classList.toggle('drop-after', at === rows.length && k === rows.length - 1);
    });
  };
  const edge = () => {
    if (scroll) { list.scrollTop += scroll; raf = requestAnimationFrame(edge); } else raf = 0;
  };
  const move = (ev) => {
    if (!dragging && Math.abs(ev.clientY - startY) < 5) return;
    if (!dragging) { dragging = true; list.classList.add('dragging'); }
    // Near the top or bottom edge the list scrolls by itself.
    const box = list.getBoundingClientRect();
    scroll = ev.clientY < box.top + 28 ? -8 : ev.clientY > box.bottom - 28 ? 8 : 0;
    if (scroll && !raf) raf = requestAnimationFrame(edge);
    mark(ev.clientY);
  };
  const up = () => {
    removeEventListener('mousemove', move);
    removeEventListener('mouseup', up);
    scroll = 0;
    if (!dragging) return;
    list.classList.remove('dragging');
    [...list.children].forEach((r) => r.classList.remove('drop-before', 'drop-after'));
    if (at >= 0) queueMoveTracks(moving, at);
  };
  addEventListener('mousemove', move);
  addEventListener('mouseup', up);
}

/** Moves `tracks` (in queue order) so they stand together before position `at` of the queue as
 *  it was; the playing track and the cursor stay on their tracks. */
function queueMoveTracks(tracks, at) {
  const q = music.queue, set = new Set(tracks);
  const playing = q[music.index], cursor = q[music.qcursor];
  const before = q.slice(0, at).filter((t) => !set.has(t)), after = q.slice(at).filter((t) => !set.has(t));
  music.queue = [...before, ...tracks, ...after];
  music.index = music.queue.indexOf(playing);
  music.qcursor = music.queue.indexOf(cursor);
  musicSyncNext();
  renderMusic();
  saveMusic();
}

/** Removes several tracks; the playing one, if among them, is followed by the next left. */
function queueRemoveTracks(tracks) {
  const set = new Set(tracks), q = music.queue;
  if (!set.size) return;
  const playing = q[music.index], was = music.loaded && !music.paused;
  const kept = q.filter((t) => !set.has(t));
  // Where the playing track was, among those kept: the next one takes its place.
  const nextAt = q.slice(0, music.index).filter((t) => !set.has(t)).length;
  const cursorAt = q.slice(0, music.qcursor ?? 0).filter((t) => !set.has(t)).length;
  for (const t of set) music.qsel.delete(t);
  if (!kept.length) return musicClose();
  music.queue = kept;
  music.qcursor = Math.min(cursorAt, kept.length - 1);
  if (set.has(playing)) {
    music.index = Math.min(nextAt, kept.length - 1);
    if (was) return musicPlay(music.index);
    invoke('player_stop').catch(() => {});
    Object.assign(music, { loaded: false, paused: true, ms: 0, resumeAt: 0 });
  } else {
    music.index = kept.indexOf(playing);
  }
  if (set.size > 1) toast(`Removed ${set.size} tracks from the queue`);
  musicSyncNext();
  renderMusic();
  saveMusic();
}

/** Moves track `from` to `to` in the queue (the cursor goes with it). */
function queueMove(from, to) {
  const q = music.queue;
  if (to < 0 || to >= q.length) return;
  q.splice(to, 0, q.splice(from, 1)[0]);
  if (music.index === from) music.index = to;
  else if (music.index === to) music.index = from;
  if (music.qcursor === from) music.qcursor = to;
  musicSyncNext();
  renderMusic();
  saveMusic();
}

/** Takes track `i` out of the queue; the playing one is followed by the next. */
function queueRemove(i) {
  const q = music.queue;
  q.splice(i, 1);
  if (music.qcursor >= q.length) music.qcursor = q.length - 1;
  if (i < music.index) music.index--;
  else if (i === music.index) {
    // The playing track goes: the next one takes its place, playing if it was.
    if (!q.length) return musicClose();
    const was = music.loaded && !music.paused;
    music.index = Math.min(i, q.length - 1);
    if (was) return musicPlay(music.index);
    invoke('player_stop').catch(() => {});
    Object.assign(music, { loaded: false, paused: true, ms: 0, resumeAt: 0 });
  }
  musicSyncNext();
  renderMusic();
  saveMusic();
}

/** Commands that still make sense with the queue's panel active; the others act on files. */
const QUEUE_COMMANDS = new Set(['switchPane', 'musicToggle', 'musicNext', 'musicPrev', 'musicQueue', 'musicFull', 'musicSpectrum', 'musicLevels', 'quit', 'help', 'userGuide', 'preferences', 'recorder']);

/** Keys in the queue when its panel is active: like a file list, Enter plays. Returns
 *  whether the key was taken (everything is, apart from the commands above). */
function queueKey(e) {
  const n = music.queue.length;
  if (!n) return false;
  const k = keyName(e);
  const list = $('.q-list', queuePane().qviewEl);
  const page = Math.max(1, Math.floor((list?.clientHeight || 300) / (list?.firstElementChild?.offsetHeight || 22)) - 1);
  const go = (i) => {
    list?.children[music.qcursor]?.classList.remove('cursor');
    music.qcursor = Math.max(0, Math.min(n - 1, i));
    const li = list?.children[music.qcursor];
    li?.classList.add('cursor');
    li?.scrollIntoView({ block: 'nearest' });
  };
  const c = music.qcursor ?? Math.max(0, music.index);
  const sel = () => music.queue.filter((t) => music.qsel.has(t));
  const toggle = (i, on) => {
    const t = music.queue[i];
    if (on ?? !music.qsel.has(t)) music.qsel.add(t); else music.qsel.delete(t);
  };
  // Alt+↑↓ moves the selection as a block, or the track under the cursor.
  const shift = (d) => {
    const ts = sel().length ? sel() : [music.queue[c]];
    const idx = ts.map((t) => music.queue.indexOf(t));
    const at = d < 0 ? Math.min(...idx) - 1 : Math.max(...idx) + 2;
    if (at < 0 || at > n) return;
    queueMoveTracks(ts, at);
    queueMarks();
  };
  switch (k) {
    case 'Insert': toggle(c); go(c + 1); queueMarks(); return true;
    case 'S-ArrowUp': toggle(c, true); go(c - 1); toggle(music.qcursor, true); queueMarks(); return true;
    case 'S-ArrowDown': toggle(c, true); go(c + 1); toggle(music.qcursor, true); queueMarks(); return true;
    case 'C-A': music.queue.forEach((t) => music.qsel.add(t)); queueMarks(); return true;
    case 'ArrowUp': go(c - 1); return true;
    case 'ArrowDown': go(c + 1); return true;
    case 'PageUp': go(c - page); return true;
    case 'PageDown': go(c + page); return true;
    case 'Home': go(0); return true;
    case 'End': go(n - 1); return true;
    case 'Enter': musicPlay(c); return true;
    case 'Space': musicToggle(); return true;
    case 'Delete': if (music.qsel.size) queueRemoveTracks(sel()); else queueRemove(c); return true;
    case 'A-ArrowUp': shift(-1); return true;
    case 'A-ArrowDown': shift(1); return true;
    case 'Escape':
      if (music.qsel.size) { music.qsel.clear(); queueMarks(); } else if (music.full) toggleMusicFull(false); else setActive(other(active));
      return true;
  }
  const cmd = KEYMAP[k];
  // In music mode the file panel is hidden: Tab has nowhere to go.
  if (music.full && cmd === 'switchPane') return true;
  if (cmd && QUEUE_COMMANDS.has(cmd)) return false;
  // Letters and file commands have nothing to act on here.
  return !!cmd || (e.key.length === 1 && !e.ctrlKey && !e.altKey);
}

/** Writes the queue as an .m3u8 playlist into the active panel's folder. */
async function saveQueueAsPlaylist() {
  // Into the folder beside the queue when the queue itself is the active panel.
  const into = P().queueView ? panes[other(active)] : P();
  const tab = T(into);
  if (isRemote(tab.path) || tab.archive || tab.list) { toast('Playlists are saved into a folder on this computer: open one in the active panel', true); return; }
  let name = (await ask('Save the queue as a playlist', `File name, in ${tildePath(tab.path)}:`, 'Playlist.m3u8', 'Playlist'.length))?.trim();
  if (!name) return;
  if (!/\.m3u8?$/i.test(name)) name += '.m3u8';
  const path = resolvePath(tab.path, name);
  if (tab.raw.some((e) => e.name === name) && !(await confirmDlg('Replace the playlist?', `${name} already exists. Replace it?`, 'Replace', 'danger'))) return;
  try {
    await invoke('music_save_playlist', { path, tracks: music.queue });
    toast(`Saved ${name}: Enter on it plays it`);
    loadDir(into, tab.path, { focus: name });
  } catch (e) { toast(e, true); }
}

// ── reading a folder ───────────────────────────────────────────────────────
// A folder that takes a while to list (Proton Drive, a server, a network drive, a huge folder)
// shows it: after READ_BAR_MS a sweep along the top of the list and the old rows dimmed, after
// READ_CARD_MS a card with the folder, the time so far and, for folders here, how many entries
// have been read. Esc stops waiting and keeps the folder that was there. Quick listings show nothing.

const READ_BAR_MS = 150;
const READ_CARD_MS = 700;
let readToken = 0;

function readingStart(pane, tab, seq, path, opts) {
  const r = { tab, seq, path, token: ++readToken, start: performance.now(), timers: [], tick: null };
  if (pane.reading) readingEnd(pane, pane.reading);
  pane.reading = r;
  const ind = $('.reading-ind', pane.el);
  r.timers.push(setTimeout(() => {
    // Over the list, whatever the filter bar and quick view take.
    ind.style.top = `${pane.listEl.offsetTop}px`;
    ind.style.height = `${pane.listEl.offsetHeight}px`;
    pane.el.classList.add('reading');
  }, READ_BAR_MS));
  if (!opts.background) {
    r.timers.push(setTimeout(() => {
      $('.reading-name', ind).textContent = baseName(path) || path;
      $('.reading-where', ind).textContent = readingWhere(path);
      $('.reading-count', ind).textContent = '';
      const time = $('.reading-time', ind);
      const show = () => { time.textContent = fmtWait((performance.now() - r.start) / 1000); };
      show();
      r.tick = setInterval(show, 100);
      pane.el.classList.add('reading-card-on');
    }, READ_CARD_MS));
  }
  return r;
}

function readingEnd(pane, r) {
  if (!r || pane.reading !== r) return;
  r.timers.forEach(clearTimeout);
  clearInterval(r.tick);
  pane.reading = null;
  pane.el.classList.remove('reading', 'reading-card-on');
}

/** Where a slow folder is, in words. */
function readingWhere(path) {
  if (isProton(path)) return 'on Proton Drive, through Proton’s program, which takes a second or more per folder';
  if (isServer(path)) return `on ${serverOf(path)?.host || 'the server'}`;
  return tildePath(parentOf(path));
}

/** 0.8 s, 12 s, 1:05. */
function fmtWait(s) {
  if (s < 10) return `${s.toFixed(1)} s`;
  if (s < 60) return `${Math.floor(s)} s`;
  return `${Math.floor(s / 60)}:${pad(Math.floor(s % 60))}`;
}

listen('list-progress', ({ payload }) => {
  for (const pane of Object.values(panes)) {
    if (pane.reading?.token !== payload.token) continue;
    $('.reading-count', pane.el).textContent = `${payload.count.toLocaleString()} entries`;
  }
});

/** Esc while a folder is being read: stop waiting for it and keep what the panel shows. */
function stopReading(pane) {
  const r = pane.reading;
  if (!r) return false;
  r.tab.loadSeq++; // the listing's answer, when it comes, is dropped
  readingEnd(pane, r);
  toast(`Stopped waiting for ${baseName(r.path) || r.path}`);
  return true;
}

// ── tabs ───────────────────────────────────────────────────────────────────

function switchTab(pane, i) {
  if (i < 0 || i >= pane.tabs.length) return;
  pane.cur = i;
  pane.rendered = '';
  render(pane);
  refresh(pane);
}

function addTab(pane) {
  const cur = T(pane);
  const tab = newTab(cur.path, { ...cur.sort }, { jump: cur.jump });
  pane.tabs.splice(pane.cur + 1, 0, tab);
  switchTab(pane, pane.cur + 1);
}

/** Closed tabs, newest last, for Ctrl+Shift+T (this session only). */
const closedTabs = [];

function closeTab(pane, i = pane.cur) {
  const tab = pane.tabs[i];
  if (pane.tabs.length < 2) return;
  if (tab.pinned) { toast('This tab is pinned. Unpin it first (right-click the tab).'); return; }
  closedTabs.push({ pane: pane.id, index: i, path: tab.path, sort: tab.sort, jump: tab.jump });
  if (closedTabs.length > 20) closedTabs.shift();
  pane.tabs.splice(i, 1);
  switchTab(pane, Math.max(0, Math.min(i <= pane.cur ? pane.cur - 1 : pane.cur, pane.tabs.length - 1)));
  saveState();
}

/** Moves tab `from` of `src` so it sits before index `at` of `dst` (counted before the move);
 *  the moved tab becomes the current one there. */
function moveTab(src, from, dst, at) {
  if (src === dst) {
    const to = at > from ? at - 1 : at;
    if (to === from || to < 0 || to >= src.tabs.length) return;
    const curTab = T(src);
    src.tabs.splice(to, 0, ...src.tabs.splice(from, 1));
    src.cur = src.tabs.indexOf(curTab);
    renderTabs(src);
    saveState();
    return;
  }
  if (src.tabs.length < 2) { toast('A panel keeps at least one tab'); return; }
  const [tab] = src.tabs.splice(from, 1);
  if (from < src.cur || src.cur >= src.tabs.length) src.cur--;
  src.cur = Math.max(0, src.cur);
  dst.tabs.splice(at, 0, tab);
  for (const p of [src, dst]) { p.rendered = ''; p.watched = null; }
  switchTab(src, src.cur);
  setActive(dst.id);
  switchTab(dst, at);
  saveState();
}

/** Ctrl+Shift+PgUp / PgDn: the current tab one place left or right. */
function moveTabBy(pane, d) {
  const to = pane.cur + d;
  if (to < 0 || to >= pane.tabs.length) return;
  moveTab(pane, pane.cur, pane, d > 0 ? to + 1 : to);
}

/** Dragging a tab along its bar reorders it; dropping it on the other panel's bar moves it there.
 *  Done with mouse events: the bar is re-rendered on press, which HTML drag and drop can't survive. */
function startTabDrag(pane, from, down) {
  let drop = null, dragging = false;
  const clear = () => {
    for (const el of document.querySelectorAll('.tab.drop-before, .tab.drop-after, .tabs.drop-end, .tab.dragging')) el.classList.remove('drop-before', 'drop-after', 'drop-end', 'dragging');
  };
  const target = (ev) => {
    for (const p of Object.values(panes)) {
      const r = p.tabsEl.getBoundingClientRect();
      if (ev.clientX < r.left || ev.clientX > r.right || ev.clientY < r.top - 12 || ev.clientY > r.bottom + 12) continue;
      const tabs = [...p.tabsEl.children];
      let at = tabs.findIndex((el) => { const b = el.getBoundingClientRect(); return ev.clientX < b.left + b.width / 2; });
      if (at < 0) at = tabs.length;
      return { pane: p, at, tabs };
    }
    return null;
  };
  const move = (ev) => {
    if (!dragging) {
      if (Math.abs(ev.clientX - down.clientX) < 6 && Math.abs(ev.clientY - down.clientY) < 6) return;
      dragging = true;
      document.body.classList.add('tab-dragging');
    }
    clear();
    pane.tabsEl.children[pane.cur]?.classList.add('dragging');
    drop = target(ev);
    if (!drop) return;
    const { pane: p, at, tabs } = drop;
    if (p === pane && (at === pane.cur || at === pane.cur + 1)) return; // stays where it is
    if (at < tabs.length) tabs[at].classList.add('drop-before');
    else if (tabs.length) tabs[tabs.length - 1].classList.add('drop-after');
  };
  const up = () => {
    removeEventListener('mousemove', move);
    removeEventListener('mouseup', up);
    clear();
    document.body.classList.remove('tab-dragging');
    if (dragging && drop) moveTab(pane, pane.cur, drop.pane, drop.at);
  };
  addEventListener('mousemove', move);
  addEventListener('mouseup', up);
}

function reopenTab() {
  const t = closedTabs.pop();
  if (!t) { toast('No closed tabs to reopen'); return; }
  const pane = panes[t.pane];
  setActive(pane.id);
  pane.tabs.splice(Math.min(t.index, pane.tabs.length), 0, newTab(t.path, t.sort, t));
  switchTab(pane, Math.min(t.index, pane.tabs.length - 1));
  saveState();
}

function closeOtherTabs(pane) {
  for (let i = pane.tabs.length - 1; i >= 0; i--) if (i !== pane.cur && !pane.tabs[i].pinned) closeTab(pane, i);
}

function togglePin(pane = P()) {
  const tab = T(pane);
  tab.pinned = !tab.pinned;
  renderTabs(pane);
  saveState();
}

/** Jump back (Ctrl+J): each tab remembers a home base, by default where it started. */
function jumpBack() {
  const tab = T();
  if (tab.jump && tab.jump !== tab.path) loadDir(P(), tab.jump);
}

function setJumpPoint() {
  T().jump = T().path;
  saveState();
  toast(`Jump-back point set: Ctrl+J returns to ${tildePath(T().path)}`);
}

function showTabMenu(pane, x, y) {
  const tab = T(pane);
  showMenu([
    { label: 'New tab', kbd: 'Ctrl+T', action: () => addTab(pane) },
    { label: tab.pinned ? 'Unpin tab' : 'Pin tab', action: () => togglePin(pane) },
    { label: 'Set jump-back point here', kbd: 'Ctrl+Shift+J', action: setJumpPoint },
    '-',
    { label: 'Close tab', kbd: 'Ctrl+W', action: () => closeTab(pane) },
    { label: 'Close other tabs', action: () => closeOtherTabs(pane) },
    { label: 'Reopen closed tab', kbd: 'Ctrl+Shift+T', action: reopenTab },
  ], x, y);
}

// ── targets ────────────────────────────────────────────────────────────────

/** Selected entries, or the entry under the cursor when nothing is selected. */
function targetEntries(pane = P()) {
  const tab = T(pane);
  const sel = tab.entries.filter((e) => tab.selected.has(e.name));
  if (sel.length) return sel;
  const c = tab.entries[tab.cursor];
  return c && c !== UP_ENTRY ? [c] : [];
}
const targetPaths = (pane = P()) => targetEntries(pane).map((e) => join(T(pane).path, e.name));
const describe = (ents) => (ents.length === 1 ? `“${ents[0].name}”` : `${ents.length} items`);
const cursorEntry = (pane = P()) => T(pane).entries[T(pane).cursor];

// ── modal dialogs ──────────────────────────────────────────────────────────

const modalStack = [];

/** Resolves with { value, data, el } or null when cancelled.
 *  `onKey(e, ctx)` may return true to swallow a key. */
let modalIds = 0;
function modal({ title, body, buttons = [], wide = false, onKey, onOpen }) {
  return new Promise((resolve) => {
    const overlay = document.createElement('div');
    overlay.className = 'overlay';
    // Focus comes back here when the dialog closes over another one.
    const before = document.activeElement;
    const titleId = `dlg-${++modalIds}`;
    overlay.innerHTML = `<div class="dialog${wide ? ' wide' : ''}" role="dialog" aria-modal="true" aria-labelledby="${titleId}"><h2 id="${titleId}">${esc(title)}</h2><div class="body">${body}</div>`
      + `<div class="buttons">${buttons.map((b, i) => `<button data-b="${i}" class="${b.cls || ''}">${esc(b.label)}</button>`).join('')}</div></div>`;
    $('#modal-root').append(overlay);
    const el = $('.dialog', overlay);
    const ctx = {
      el,
      close(value) {
        const data = {};
        for (const f of el.querySelectorAll('[name]')) data[f.name] = f.type === 'checkbox' ? f.checked : f.value;
        overlay.remove();
        modalStack.splice(modalStack.indexOf(ctx), 1);
        if (!modalStack.length) focusPanels();
        else if (before?.isConnected && modalStack.at(-1).el.contains(before)) before.focus();
        resolve(value == null ? null : { value, data, el });
      },
      onKey(e) {
        if (onKey && onKey(e, ctx)) { e.preventDefault(); return; }
        // Long text (the viewer, licences, the disclaimer, result lists) scrolls from the keyboard too.
        const scroller = el.querySelector('.viewer-body, .disclaimer-text, .results');
        const typing = /^(INPUT|SELECT|TEXTAREA)$/.test(e.target.tagName) && e.target.type !== 'checkbox';
        const step = { ArrowDown: 40, ArrowUp: -40, PageDown: 0.9, PageUp: -0.9, Home: -Infinity, End: Infinity }[e.key];
        if (scroller && !typing && step !== undefined) {
          e.preventDefault();
          scroller.scrollTop = Math.max(0, Math.min(scroller.scrollHeight, scroller.scrollTop + (Math.abs(step) < 1 ? step * scroller.clientHeight : step)));
          return;
        }
        if (e.key === 'Tab') {
          // Tab goes round the dialog, never to the panels behind it.
          const all = [...el.querySelectorAll('button, input, select, textarea, a[href], [tabindex]:not([tabindex="-1"])')]
            .filter((x) => !x.disabled && x.offsetParent !== null);
          if (!all.length) { e.preventDefault(); return; }
          const i = all.indexOf(document.activeElement);
          const next = i < 0 ? (e.shiftKey ? all.length - 1 : 0) : (i + (e.shiftKey ? -1 : 1) + all.length) % all.length;
          e.preventDefault();
          all[next].focus();
          return;
        }
        if (e.key === 'Escape') { e.preventDefault(); ctx.close(null); }
        else if (e.key === 'Enter' && e.target.tagName !== 'BUTTON' && e.target.tagName !== 'TEXTAREA') {
          const primary = buttons.find((b) => b.cls === 'primary' || b.cls === 'danger');
          if (primary) { e.preventDefault(); primary.action ? primary.action(ctx) : ctx.close(primary.value); }
        }
      },
    };
    el.querySelectorAll('[data-b]').forEach((btn) => {
      const b = buttons[+btn.dataset.b];
      btn.addEventListener('click', () => (b.action ? b.action(ctx) : ctx.close(b.value)));
    });
    modalStack.push(ctx);
    if (onOpen) onOpen(el, ctx);
    else (el.querySelector('input, select') || el.querySelector('button.primary, button.danger'))?.focus();
  });
}

/** `cycle`: F2 selects the name, the extension and all of it in turn (for renaming a file). */
async function ask(title, label, value = '', selectTo, cycle = false) {
  let step = 0;
  const r = await modal({
    title,
    body: `<label>${esc(label)}<input name="v" value="${esc(value)}"></label>`
      + (cycle ? '<div class="hint">F2 selects the name, the extension or all of it, in turn.</div>' : ''),
    buttons: [{ label: 'Cancel', value: null }, { label: 'OK', value: 'ok', cls: 'primary' }],
    onOpen: (el) => {
      const i = $('input', el);
      i.focus();
      i.setSelectionRange(0, selectTo ?? value.length);
    },
    onKey: (e, ctx) => {
      if (e.key !== 'F2' || !cycle) return false;
      const i = $('input', ctx.el);
      // Worked out from the text as it is now, so it still fits after editing.
      const [base, ext] = splitExt({ name: i.value });
      const n = i.value.length;
      const ranges = ext ? [[0, base.length], [base.length + 1, n], [0, n]] : [[0, n]];
      step = (step + 1) % ranges.length;
      i.focus();
      i.setSelectionRange(...ranges[step]);
      return true;
    },
  });
  return r ? r.data.v : null;
}

async function confirmDlg(title, text, okLabel, cls = 'primary') {
  return !!(await modal({ title, body: `<div>${esc(text)}</div>`, buttons: [{ label: 'Cancel', value: null }, { label: okLabel, value: 'ok', cls }] }));
}

function showErrors(title, errors) {
  modal({
    title,
    body: `<div class="results"><table>${errors.map((e) => `<tr><td class="err">${esc(e)}</td></tr>`).join('')}</table></div>`,
    buttons: [{ label: 'Close', value: 'ok', cls: 'primary' }],
  });
}

// ── popup menus ────────────────────────────────────────────────────────────

let menu = null;

function closeMenu() {
  menu?.el.remove();
  menu = null;
}

/** items: { label, kbd?, kind?, title?, cls?, swatch? (a CSS colour), action, onDelete? (the Delete key) },
 *  { header } or '-' */
function showMenu(items, x, y) {
  closeMenu();
  const el = document.createElement('div');
  el.className = 'menu';
  const actions = [];
  for (const it of items) {
    if (it === '-') { el.append(document.createElement('hr')); continue; }
    if (it.header) {
      const h = document.createElement('h3');
      h.textContent = it.header;
      el.append(h);
      continue;
    }
    const d = document.createElement('div');
    if (it.title) d.title = it.title;
    if (it.cls) d.className = it.cls;
    d.innerHTML = `<span>${it.swatch ? `<i class="swatch-dot" style="background:${it.swatch}"></i>` : ''}${esc(it.label)}</span>${it.kbd ? `<kbd>${esc(it.kbd)}</kbd>` : it.kind ? `<span class="kind">${esc(it.kind)}</span>` : ''}`;
    d.addEventListener('mousedown', (e) => e.stopPropagation());
    d.addEventListener('click', () => { closeMenu(); it.action(); });
    el.append(d);
    actions.push({ el: d, action: it.action, onDelete: it.onDelete });
  }
  // Typing filters the entries; the line only shows while there is something typed.
  const filterLine = document.createElement('p');
  filterLine.className = 'menu-filter';
  filterLine.hidden = true;
  el.prepend(filterLine);
  for (const a of actions) a.text = a.el.textContent.toLowerCase();
  document.body.append(el);
  const r = el.getBoundingClientRect();
  el.style.left = `${Math.min(x, innerWidth - r.width - 6)}px`;
  el.style.top = `${Math.max(6, Math.min(y, innerHeight - r.height - 6))}px`;
  // Keep the width while filtering, so the menu doesn't jump about as entries come and go.
  el.style.minWidth = `${r.width}px`;
  menu = { el, actions, cur: -1, filter: '', filterLine };
}

function filterMenu(m, text) {
  m.filter = text;
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  let parentShown = true;
  for (const a of m.actions) {
    // A sub-entry (Eject, Disconnect) goes with the entry above it.
    const show = !words.length || (a.el.classList.contains('sub') ? parentShown : words.every((w) => a.text.includes(w)));
    if (!a.el.classList.contains('sub')) parentShown = show;
    a.el.hidden = !show;
  }
  for (const n of m.el.querySelectorAll(':scope > hr, :scope > h3')) n.hidden = !!words.length;
  m.filterLine.hidden = !text;
  m.filterLine.textContent = m.actions.some((a) => !a.el.hidden) ? `Filter: ${text}` : `Filter: ${text} (nothing matches)`;
  m.actions[m.cur]?.el.classList.remove('cur');
  m.cur = m.actions.findIndex((a) => !a.el.hidden && (!words.length || !a.el.classList.contains('sub')));
  m.actions[m.cur]?.el.classList.add('cur');
}

function menuKey(e) {
  const m = menu;
  const move = (d) => {
    if (!m.actions.some((a) => !a.el.hidden)) return;
    m.actions[m.cur]?.el.classList.remove('cur');
    do m.cur = (m.cur + d + m.actions.length) % m.actions.length; while (m.actions[m.cur].el.hidden);
    m.actions[m.cur].el.classList.add('cur');
  };
  if (e.key === 'ArrowDown') move(1);
  else if (e.key === 'ArrowUp') move(-1);
  else if (e.key === 'Enter' && m.cur >= 0) { closeMenu(); m.actions[m.cur].action(); }
  else if (e.key === 'Escape') closeMenu();
  else if (e.key === 'Delete' && m.actions[m.cur]?.onDelete) { closeMenu(); m.actions[m.cur].onDelete(); }
  else if (e.key === 'Backspace' && m.filter) filterMenu(m, m.filter.slice(0, -1));
  else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && (m.filter || e.key !== ' ')) filterMenu(m, m.filter + e.key);
  else return;
  e.preventDefault();
}

document.addEventListener('mousedown', (e) => { if (menu && !menu.el.contains(e.target)) closeMenu(); }, true);

let homeDir = '';
const tildePath = (path) => (homeDir && (path === homeDir || path.startsWith(`${homeDir}/`)) ? `~${path.slice(homeDir.length)}` : path);

/** Adds the active panel's folder to the favourites (asking for a name), or removes it. */
async function toggleFavourite() {
  const path = T().path;
  const favs = settings.favourites;
  const i = favs.findIndex((f) => f.path === path);
  if (i >= 0) {
    favs.splice(i, 1);
    toast(`Removed ${tildePath(path)} from favourites`);
  } else {
    const name = await ask('Add to favourites', `Name for ${tildePath(path)}`, path.split('/').pop() || '/');
    if (name == null) return;
    favs.push({ name: name.trim() || path, path });
    toast(`Added ${tildePath(path)} to favourites (Ctrl+D)`);
  }
  saveState();
}

async function showPlaces(pane, x, y, cur = 0) {
  const places = await invoke('list_places');
  const kinds = { home: 'home', folder: '', trash: 'trash', drive: 'mount', bookmark: 'bookmark' };
  const go = (path) => { setActive(pane.id); loadDir(pane, path); };
  const favs = settings.favourites;
  const items = favs.map((f, i) => ({
    label: `★ ${f.name}`,
    kind: ((t) => (t.length > 48 ? `…${t.slice(-47)}` : t))(tildePath(f.path)),
    action: () => go(f.path),
    onDelete: () => { favs.splice(i, 1); saveState(); showPlaces(pane, x, y, Math.min(i, favs.length)); },
  }));
  const isFav = favs.some((f) => f.path === T(pane).path);
  items.push({ label: isFav ? 'Remove this folder from favourites' : 'Add this folder to favourites…', kbd: 'Ctrl+B', action: () => { setActive(pane.id); toggleFavourite(); } }, '-');
  let lastKind = null;
  for (const p of places) {
    // "File System" (/) heads the folders; the other drives get a group of their own.
    const group = p.kind === 'bookmark' ? 'b' : (p.kind === 'drive' && p.path !== '/') || p.kind === 'volume' ? 'd' : 'f';
    if (lastKind && group !== lastKind) items.push('-');
    if (group === 'd' && lastKind !== 'd') items.push({ header: 'Drives' });
    lastKind = group;
    if (p.kind === 'volume') {
      items.push({
        label: `${p.encrypted ? '🔒' : '○'} ${p.name}`,
        kind: `${p.detail} · ${p.encrypted ? 'locked, Enter unlocks' : 'not mounted, Enter mounts'}`,
        cls: 'off',
        title: p.device,
        action: () => mountVolume(pane, p).catch((e) => toast(e, true)),
      });
      continue;
    }
    if (p.kind === 'drive' && p.path !== '/') {
      items.push({ label: `● ${p.name}`, kind: p.detail || p.path, title: `${p.path}${p.device ? ` (${p.device})` : ''}`, action: () => go(p.path) });
      if (p.device) items.push({ label: `⏏ ${p.removable ? 'Eject (safe to unplug after)' : 'Unmount'}`, cls: 'sub', action: () => ejectVolume(p).catch((e) => toast(e, true)) });
      continue;
    }
    items.push({ label: p.name, kind: p.kind === 'drive' ? p.path : kinds[p.kind], action: () => go(p.path) });
  }
  // Servers: saved sites, other open connections, and Connect.
  const open = await invoke('sftp_connected').catch(() => []);
  const isOpen = (u) => { const a = serverOf(u); return open.some((o) => { const b = serverOf(o); return b.host === a.host && b.port === a.port && (!a.user || a.user === b.user); }); };
  items.push('-', { header: 'Servers' });
  settings.sites.forEach((site, i) => {
    const url = serverUrl(site, site.folder ? (site.folder.startsWith('/') ? site.folder : `/~/${site.folder.replace(/^~\/?/, '')}`) : '/~');
    items.push({
      label: `${isOpen(url) ? '●' : '○'} ${site.name}`,
      kind: `${site.user ? `${site.user}@` : ''}${site.host}${+site.port !== 22 ? `:${site.port}` : ''}`,
      title: 'Enter opens it; Delete removes it from Places',
      action: () => go(url),
      onDelete: () => { settings.sites.splice(i, 1); saveState(); showPlaces(pane, x, y); },
    });
    if (isOpen(url)) items.push({ label: '⏏ Disconnect', cls: 'sub', action: () => disconnectServer(url).catch((e) => toast(e, true)) });
  });
  for (const url of open.filter((u) => !settings.sites.some((site) => { const a = serverOf(u); return a.host === site.host && a.port === +(site.port || 22); }))) {
    items.push({ label: `● ${url.replace(/^sftp:\/\/|\/$/g, '')}`, kind: 'connected', action: () => go(`${url}~`) });
    items.push({ label: '⏏ Disconnect', cls: 'sub', action: () => disconnectServer(url).catch((e) => toast(e, true)) });
  }
  items.push({ label: 'Connect to server…', kbd: 'Ctrl+N', action: () => connectDialog(pane) });
  if (settings.sites.length) items.push({ label: 'Edit a saved server…', action: () => pickSite(pane) });
  // Proton Drive, when Proton's program is installed.
  const drive = await protonStatus();
  items.push('-', { header: 'Proton Drive' });
  if (drive.installed) {
    items.push({ label: 'My files', kind: 'Proton Drive', action: () => go('proton:/my-files') });
    items.push({ label: 'Shared with me', kind: 'Proton Drive', action: () => go('proton:/shared-with-me') });
  } else {
    items.push({ label: 'Proton Drive', kind: 'needs proton-drive', cls: 'off', title: PROTON_MISSING, action: () => toast(PROTON_MISSING, true) });
  }
  showMenu(items, x, y);
  for (let k = 0; k <= cur; k++) menuKey({ key: 'ArrowDown', preventDefault() {} });
}

/** Picks a saved server to change its details. */
async function pickSite(pane) {
  if (settings.sites.length === 1) return connectDialog(pane, settings.sites[0]);
  const r = await modal({
    title: 'Edit a saved server',
    body: `<label>Server<select name="i">${settings.sites.map((s, i) => `<option value="${i}">${esc(s.name)} (${esc(s.host)})</option>`).join('')}</select></label>`,
    buttons: [{ label: 'Cancel', value: null }, { label: 'Edit', value: 'ok', cls: 'primary' }],
  });
  if (r) connectDialog(pane, settings.sites[+r.data.i]);
}

// ── Proton Drive ───────────────────────────────────────────────────────────

const PROTON_SIGNED_OUT = 'Not signed in to Proton Drive';
const PROTON_MISSING = 'Proton Drive needs Proton’s proton-drive program. Download it from Proton, put it in ~/.local/bin (or choose it in Preferences → Programs), and sign in with “proton-drive auth login”.';
const PROTON_WEB_ONLY = 'Proton Docs and Sheets open on the Proton Drive website only; they can’t be copied.';

/** Whether Proton's program is there (and, with `version`, which version). Tells the backend
 *  which program Preferences chose, so it is called first thing at startup. */
async function protonStatus(version = false) {
  return invoke('proton_status', { cli: settings.protonCli || null, version }).catch(() => ({ installed: false }));
}

/** A file on Proton Drive can't be opened, viewed or edited here yet. */
function protonFileNote(path) {
  const e = cursorEntry(P());
  if (e?.webOnly && join(T(P()).path, e.name) === path) return PROTON_WEB_ONLY;
  return `${baseName(path)} is on Proton Drive: copy it to this computer (F5) to open, view or edit it.`;
}

/** Signs in again through Proton's program, which opens the browser. */
async function protonSignIn() {
  const ok = await confirmDlg('Sign in to Proton Drive',
    'Proton Drive asks you to sign in. Qommander starts Proton’s proton-drive program, which opens your browser: sign in there, then come back here. Qommander never sees your password.',
    'Sign in');
  if (!ok) return false;
  toast('Finish signing in to Proton Drive in your browser…');
  try {
    await invoke('proton_sign_in');
    toast('Signed in to Proton Drive');
    return true;
  } catch (e) {
    toast(e, true);
    return false;
  }
}

// ── servers (SFTP) ─────────────────────────────────────────────────────────

/** user@host[:port] of an sftp:// address, split. User and port may be missing. */
function serverOf(url) {
  const m = /^sftp:\/\/(?:([^@/]+)@)?(\[[^\]]+\]|[^:/]+)(?::(\d+))?/.exec(url);
  return m && { user: m[1] || '', host: m[2].replace(/^\[|\]$/g, ''), port: +(m[3] || 22) };
}

/** The address of a server: sftp://user@host:port, then `path` (default: the login folder). */
function serverUrl({ user, host, port }, path = '/~') {
  const h = host.includes(':') ? `[${host}]` : host;
  return `sftp://${user ? `${user}@` : ''}${h}${port && +port !== 22 ? `:${port}` : ''}${path.startsWith('/') ? path : `/~/${path}`}`;
}

/** The saved site for an address (for its key file), if any. */
function siteFor(url) {
  const s = serverOf(url);
  return s && settings.sites.find((x) => x.host === s.host && +(x.port || 22) === s.port && (!s.user || !x.user || x.user === s.user));
}

/** Logins in progress per server, so two panels opening one server ask only once. */
const logins = new Map();

/** Logs in to the server of `url`, asking for what's needed. True when connected. */
function connectServer(url) {
  const s = serverOf(url);
  const key = s ? `${s.user}@${s.host}:${s.port}` : url;
  if (!logins.has(key)) logins.set(key, loginFlow(url).finally(() => logins.delete(key)));
  return logins.get(key);
}

async function loginFlow(url) {
  const s = serverOf(url);
  const login = { keyFile: siteFor(url)?.keyFile || null };
  const name = s ? (s.user ? `${s.user}@${s.host}` : s.host) : url;
  for (;;) {
    let r;
    try {
      r = await invoke('sftp_connect', { url, login });
    } catch (e) {
      await modal({ title: `Can't connect to ${name}`, body: `<div class="err">${esc(String(e))}</div>`, buttons: [{ label: 'Close', value: 'ok', cls: 'primary' }] });
      return false;
    }
    if (r.status === 'connected') return true;
    if (r.status === 'hostKey') {
      const ok = await modal({
        title: `First connection to ${s?.host || url}`,
        body: `<div>This server isn't known yet. Check that its key fingerprint is the one the server's owner gave you, then trust it:</div>
          <pre class="fingerprint">${esc(r.algorithm)}  ${esc(r.fingerprint)}</pre>
          <div class="hint">Trusting adds it to ${esc(tildePath(r.knownHosts))}, as ssh does. If the key ever changes, Qommander refuses to connect.</div>`,
        buttons: [{ label: 'Cancel', value: null }, { label: 'Trust and connect', value: 'ok', cls: 'primary' }],
      });
      if (!ok) return false;
      login.trust = r.fingerprint;
      continue;
    }
    // Keys didn't do it: a password, or the passphrase of a key.
    const fields = [
      r.password && `<label>Password for ${esc(name)}<input name="password" type="password" autocomplete="off"></label>`,
      ...r.keys.map((k, i) => `<label>Passphrase for ${esc(tildePath(k))}<input name="pp${i}" type="password" autocomplete="off"></label>`),
    ].filter(Boolean);
    const a = await modal({
      title: `Log in to ${name}`,
      body: `${r.error ? `<div class="err">${esc(r.error)}</div>` : ''}${fields.join('')}
        ${r.password && r.keys.length ? '<div class="hint">Fill in one of them.</div>' : ''}`,
      buttons: [{ label: 'Cancel', value: null }, { label: 'Log in', value: 'ok', cls: 'primary' }],
    });
    if (!a) return false;
    login.password = a.data.password || null;
    const i = r.keys.findIndex((_, k) => a.data[`pp${k}`]);
    if (i >= 0) Object.assign(login, { passphrase: a.data[`pp${i}`], keyFile: r.keys[i] });
  }
}

/** Ctrl+N: connects to a server, optionally saving it in Places. `site` fills in a saved one to edit. */
async function connectDialog(pane = P(), site = null) {
  const v = site || { name: '', host: '', port: 22, user: '', keyFile: '', folder: '' };
  const r = await modal({
    title: site ? `Edit ${site.name}` : 'Connect to server (SSH)',
    body: `<label>Server<input name="host" value="${esc(v.host)}" placeholder="host name or address, or user@host:port"></label>
      <div class="grid2">
        <label>User name<input name="user" value="${esc(v.user)}" placeholder="the same as here"></label>
        <label>Port<input name="port" value="${esc(String(v.port || 22))}" inputmode="numeric"></label>
      </div>
      <label>Folder<input name="folder" value="${esc(v.folder)}" placeholder="the login folder (~)"></label>
      <label>Private key<input name="keyFile" value="${esc(v.keyFile)}" placeholder="the ssh-agent's keys and ~/.ssh/id_*"></label>
      <label>Name in Places<input name="name" value="${esc(v.name)}" placeholder="leave empty to not save it"></label>
      <div class="hint">Logs in with your SSH agent or keys first, then asks for a password if the server allows one. Passwords are never saved.</div>`,
    buttons: [{ label: 'Cancel', value: null }, { label: site ? 'Save' : 'Connect', value: 'ok', cls: 'primary' }],
  });
  if (!r) return;
  const d = r.data;
  // "anna@example.com:2222" in the server field fills in the rest.
  const typed = serverOf(`sftp://${d.host.trim()}`);
  if (!typed?.host) return toast('Enter a server name or address', true);
  const entry = {
    name: d.name.trim(), host: typed.host, port: +(/:\d+$/.test(d.host.trim()) ? typed.port : d.port) || 22,
    user: (typed.user || d.user).trim(), keyFile: d.keyFile.trim(), folder: d.folder.trim(),
  };
  if (site) settings.sites.splice(settings.sites.indexOf(site), 1, { ...entry, name: entry.name || site.name });
  else if (entry.name) settings.sites.push(entry);
  saveState();
  if (site) return;
  const folder = entry.folder ? (entry.folder.startsWith('/') ? entry.folder : `/~/${entry.folder.replace(/^~\/?/, '')}`) : '/~';
  setActive(pane.id);
  loadDir(pane, serverUrl(entry, folder));
}

/** Logs out of a server; panels showing it go home. */
async function disconnectServer(url) {
  const s = serverOf(url);
  const same = (p) => { const o = serverOf(p); return o && o.host === s.host && o.port === s.port && (!s.user || o.user === s.user); };
  for (const pane of Object.values(panes)) if (isServer(T(pane).path) && same(T(pane).path)) await loadDir(pane, '~');
  await invoke('sftp_disconnect', { url });
  toast(`Disconnected from ${s.host}`);
}

/** F4 / Enter on a file. A server's file is downloaded, opened, and uploaded again when saved. */
function editFile(path, open = false) {
  if (isProton(path)) return toast(protonFileNote(path), true);
  if (!isRemote(path)) return invoke(open ? 'open_path' : 'edit_path', { path }).catch((e) => toast(e, true));
  toast(`Opening ${baseName(path)} from ${serverOf(path).host}… Saved changes are uploaded.`);
  return invoke('sftp_edit', { path, open }).catch((e) => toast(e, true));
}

listen('remote-edit', async ({ payload: e }) => {
  const where = `${baseName(e.url)} on ${serverOf(e.url).host}`;
  if (e.status === 'uploaded') {
    toast(`Saved ${where}`);
    for (const pane of Object.values(panes)) if (e.url.startsWith(`${T(pane).path}/`)) refresh(pane);
  } else if (e.status === 'failed') {
    toast(`Couldn't upload ${where}: ${e.error}. Save it again to retry.`, true);
  } else {
    const ok = await modal({
      title: `${baseName(e.url)} changed on the server`,
      body: `<div>Someone changed ${esc(where)} after you opened it. Upload your version anyway and replace theirs?</div>
        <div class="hint">If not, nothing is uploaded; your edits stay in the editor.</div>`,
      buttons: [{ label: 'Keep theirs', value: null }, { label: 'Replace with mine', value: 'ok', cls: 'danger' }],
    });
    if (ok) invoke('sftp_edit_upload', { local: e.local, force: true });
  }
});

/** Mounts a drive from the Places menu (unlocking it first if it's encrypted) and opens it. */
async function mountVolume(pane, place) {
  let device = place.device;
  if (place.encrypted) {
    const r = await modal({
      title: `Unlock ${place.name}`,
      body: `<label>Passphrase for ${esc(place.device)}<input name="v" type="password" autocomplete="off"></label>`,
      buttons: [{ label: 'Cancel', value: null }, { label: 'Unlock', value: 'ok', cls: 'primary' }],
    });
    if (!r) return;
    toast(`Unlocking ${place.name}…`);
    device = await invoke('unlock_volume', { device, passphrase: r.data.v });
  }
  toast(`Mounting ${place.name}…`);
  const path = await invoke('mount_volume', { device });
  setActive(pane.id);
  loadDir(pane, path);
}

/** Unmounts a drive (locking and powering it off where that applies). Panels showing it
 *  move to the home folder first, so they don't keep it busy. */
async function ejectVolume(place) {
  const inside = (p) => p === place.path || p.startsWith(`${place.path}/`);
  for (const pane of Object.values(panes)) if (inside(T(pane).path)) await loadDir(pane, '~');
  await invoke('eject_volume', { device: place.device });
  toast(place.removable ? `${place.name} can be removed safely` : `Unmounted ${place.name}`);
}

function showContextMenu(x, y) {
  const one = targetEntries().length === 1 ? cursorEntry() : null;
  const dir = one?.isDir ? (one === UP_ENTRY ? parentOf(T().path) : join(T().path, one.name)) : null;
  showMenu([
    { label: 'Open', kbd: 'Enter', action: () => run('open') },
    ...(dir ? [
      { label: 'Open in new tab', kbd: 'Middle-click', action: () => openInNewTab(P(), dir) },
      { label: 'Open in other panel', action: () => { const o = panes[other(active)]; setActive(o.id); loadDir(o, dir); } },
    ] : []),
    { label: 'View', kbd: 'F3', action: () => run('view') },
    { label: 'Edit', kbd: 'F4', action: () => run('edit') },
    // Music files, playlists and folders (their music) on this computer.
    ...(targetEntries().some((e) => e !== UP_ENTRY && (e.isDir || MUSIC_RE.test(e.name) || isPlaylistName(e.name))) && !isRemote(T().path) && !T().archive ? [
      '-',
      { label: 'Play', kbd: 'Alt+Enter', action: () => run('musicPlay') },
      { label: 'Add to queue', kbd: 'Alt+Q', action: () => run('musicEnqueue') },
    ] : []),
    '-',
    { label: 'Copy to other panel…', kbd: 'F5', action: () => run('copy') },
    { label: 'Move to other panel…', kbd: 'F6', action: () => run('move') },
    ...(one && !one.isDir && isArchiveName(one.name) ? [{ label: 'Unpack to other panel', kbd: 'Alt+F9', action: () => run('unpack') }] : []),
    { label: 'Pack into archive…', kbd: 'Alt+P', action: () => run('pack') },
    ...(one ? [{ label: 'Rename…', kbd: 'F2', action: () => run('rename') }] : []),
    { label: 'Move to Trash', kbd: 'F8', action: () => run('delete') },
    '-',
    { label: 'Copy', kbd: 'Ctrl+C', action: () => run('clipCopy') },
    { label: 'Cut', kbd: 'Ctrl+X', action: () => run('clipCut') },
    { label: 'Paste', kbd: 'Ctrl+V', action: () => run('clipPaste') },
    { label: 'Copy full path', kbd: 'Ctrl+Shift+C', action: () => run('copyPaths') },
    '-',
    { label: 'Calculate folder sizes', kbd: 'Alt+Shift+Enter', action: () => run('calcAllSizes') },
    { label: 'Create checksum file…', kbd: 'Ctrl+K', action: () => run('checksumCreate') },
    ...(one && !one.isDir ? [{ label: sumOfName(one.name) ? 'Verify checksums' : 'Check against a hash…', kbd: 'Ctrl+Shift+K', action: () => run('checksumVerify') }] : []),
    { label: 'New folder…', kbd: 'F7', action: () => run('mkdir') },
    { label: 'New file…', kbd: 'Shift+F4', action: () => run('newFile') },
    { label: 'Open terminal here', kbd: 'F9', action: () => run('terminal') },
  ], x, y);
}

// ── quick search (type to jump) ────────────────────────────────────────────

function quickSearchFind(pane, from, dir) {
  const tab = T(pane);
  const t = pane.qs.text.toLowerCase();
  const n = tab.entries.length;
  for (const test of [(s) => s.startsWith(t), (s) => s.includes(t)]) {
    for (let k = 0; k < n; k++) {
      const i = (((from + dir * k) % n) + n) % n;
      if (test(tab.entries[i].name.toLowerCase())) return i;
    }
  }
  return -1;
}

function updateQuickSearch(pane, from, dir = 1) {
  const i = quickSearchFind(pane, from, dir);
  if (i >= 0) setCursor(pane, i);
  let box = $('.quicksearch', pane.el);
  if (!box) {
    box = document.createElement('div');
    box.className = 'quicksearch';
    pane.el.append(box);
  }
  box.classList.toggle('miss', i < 0);
  box.innerHTML = `<b>Find:</b> <span>${esc(pane.qs.text)}</span>`;
}

function closeQuickSearch(pane) {
  pane.qs = null;
  $('.quicksearch', pane.el)?.remove();
}

/** Returns true if the key was consumed by the quick search box. */
function quickSearchKey(pane, e) {
  const cur = T(pane).cursor;
  if (e.key === 'Escape') closeQuickSearch(pane);
  else if (e.key === 'Backspace') {
    pane.qs.text = pane.qs.text.slice(0, -1);
    if (pane.qs.text) updateQuickSearch(pane, cur); else closeQuickSearch(pane);
  } else if (e.key === 'ArrowDown') updateQuickSearch(pane, cur + 1, 1);
  else if (e.key === 'ArrowUp') updateQuickSearch(pane, cur - 1, -1);
  else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
    pane.qs.text += e.key;
    updateQuickSearch(pane, cur);
  } else {
    closeQuickSearch(pane);
    return false;
  }
  return true;
}

// ── file operations ────────────────────────────────────────────────────────

/** Live job cards by id. Events can arrive before start_transfer returns,
 *  so they are buffered in `early` until the card exists. */
const jobs = new Map();
const early = new Map();

const CONFLICTS = [['older', 'Overwrite older'], ['skip', 'Skip existing'], ['overwrite', 'Overwrite all'], ['rename', 'Keep both (rename new)'],
  ['resume', 'Resume (skip complete files, continue partial ones)']];
const VERIFY = [['', 'Off'], ['xxh3', 'xxHash3 (fast)'], ['sha256', 'SHA-256'], ['blake3', 'BLAKE3']];
/** Proton Drive keeps a SHA-1 of each file, so that is what a Drive copy is checked with. */
const VERIFY_DRIVE = [['', 'Off'], ['sha1', 'SHA-1 (Proton Drive’s checksum)']];
const VERIFY_NAME = Object.fromEntries([...VERIFY, ['sha1', 'SHA-1']]);
const CONFLICTS_UPLOAD = [['older', 'Add a new revision if different (Drive keeps the old one)'], ['skip', 'Skip existing'], ['rename', 'Keep both (rename new)']];
const CONFLICTS_WITHIN = [['older', 'Replace older'], ['skip', 'Skip existing'], ['overwrite', 'Replace all (the old ones go to Drive’s trash)'], ['rename', 'Keep both (rename new)']];
const STATUS = {
  done: ['✓', 'Done'], verified: ['✓✓', 'Verified'], complete: ['=', 'Already complete'],
  skipped: ['–', 'Skipped'], failed: ['✕', 'Failed'],
};

function fmtEta(s) {
  if (!Number.isFinite(s) || s < 0) return '';
  s = Math.round(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

async function startJob({ op, sources = [], dest = '', conflict, verify = null, pairs = null }) {
  const id = await invoke('start_transfer', { op, sources, dest, conflict, verify: verify || null, pairs });
  // Copying out of an archive runs as an extract job.
  trackJob(id, sources.some((s) => archiveOf(s)) ? 'extract' : op, verify);
}

/** What each kind of job is called while running, when done, and in "could not be …". */
const JOB_WORDS = {
  copy: ['Copying', 'Copied', 'copied'],
  move: ['Moving', 'Moved', 'moved'],
  extract: ['Extracting', 'Extracted', 'extracted'],
  pack: ['Packing', 'Packed', 'packed'],
};

/** Adds a job to the jobs panel; its progress arrives as job-progress events. */
function trackJob(id, op, verify = null) {
  const job = { id, op, verify, files: [], counts: { all: 0, failed: 0, skipped: 0, verified: 0 }, failedCount: 0, samples: [], speeds: [], lastPoint: 0, paused: false, detail: null };
  job.el = document.createElement('div');
  job.el.className = 'job queued';
  job.el.innerHTML = `
    <div class="title"><span class="label">Queued</span><span class="state"></span><span class="grow"></span>
      <button data-a="up" class="q" title="Earlier in queue">↑</button><button data-a="down" class="q" title="Later in queue">↓</button>
      <button data-a="pause" title="Pause / resume">⏸</button><button data-a="details" title="File list">☰</button><button data-a="cancel" title="Cancel">✕</button>
    </div>
    <div class="bar"><div style="width:0"></div></div>
    <div class="stats"><span class="counts"></span><span class="speed"></span></div>
    <canvas class="graph"></canvas>
    <div class="current"></div>`;
  job.el.addEventListener('click', (e) => {
    const a = e.target.closest('[data-a]')?.dataset.a;
    if (a) jobAction(job, a);
  });
  $('#jobs').append(job.el);
  jobs.set(id, job);
  const pending = early.get(id);
  early.delete(id);
  for (const p of pending?.events || []) onProgress(job, p);
  if (pending?.done) onDone(pending.done);
}

async function jobAction(job, action) {
  if (action === 'cancel') invoke('cancel_job', { id: job.id });
  else if (action === 'pause') {
    job.paused = !job.paused;
    invoke('pause_job', { id: job.id, paused: job.paused });
    if (job.p) renderJob(job);
  } else if (action === 'details') showJobFiles(job);
  else {
    const order = await invoke('move_job', { id: job.id, delta: action === 'up' ? -1 : 1 });
    for (const id of order) if (jobs.has(id)) $('#jobs').append(jobs.get(id).el);
  }
}

const JOB_FILES_KEPT = 5000;
function onProgress(job, p) {
  job.p = p;
  for (const f of p.files) {
    job.files.push(f);
    job.counts.all++;
    if (f.status === 'failed') { job.failedCount++; job.counts.failed++; }
    else if (f.status === 'verified') job.counts.verified++;
    else if (f.status === 'skipped' || f.status === 'complete') job.counts.skipped++;
  }
  // A job over a million files: every failure is kept (to retry them), of the rest the latest.
  if (job.files.length > JOB_FILES_KEPT * 2) {
    const from = job.files.length - JOB_FILES_KEPT;
    job.files = job.files.filter((f, i) => i >= from || f.status === 'failed');
  }
  // Speed counts copying and verification reads alike, over a 5 s window.
  const work = p.doneBytes + p.verifiedBytes;
  const now = performance.now();
  if (p.state === 'running') {
    job.samples.push([now, work]);
    while (job.samples.length > 2 && now - job.samples[0][0] > 5000) job.samples.shift();
  } else {
    job.samples = [];
  }
  const [t0, w0] = job.samples[0] || [now, work];
  job.speed = now - t0 > 500 ? (work - w0) / ((now - t0) / 1000) : null;
  if (job.speed != null && now - job.lastPoint >= 1000) {
    job.speeds.push(job.speed);
    if (job.speeds.length > 90) job.speeds.shift();
    job.lastPoint = now;
  }
  renderJob(job);
  if (job.detail && p.files.length) job.detail.schedule();
}

function renderJob(job) {
  const { el, p } = job;
  const work = p.doneBytes + p.verifiedBytes;
  const total = p.totalBytes * (p.verify ? 2 : 1);
  const label = {
    scanning: 'Counting files…',
    queued: 'Queued — waiting for the disk',
    paused: 'Paused',
    running: p.phase === 'verifying' ? `Verifying (${VERIFY_NAME[p.verify]})`
      : p.phase === 'removing' ? 'Removing the moved originals'
      : p.phase === 'downloading' ? 'Downloading from Proton Drive'
      : p.phase === 'uploading' ? 'Uploading to Proton Drive'
      : (JOB_WORDS[p.op] || JOB_WORDS.copy)[0],
    done: 'Finishing',
    cancelled: 'Cancelling',
  }[p.state];
  $('.label', el).textContent = label;
  $('.state', el).textContent = job.paused && p.state !== 'paused' ? ((p.state === 'queued' || p.state === 'scanning') ? ' · will start paused' : ' · pausing…') : '';
  el.classList.toggle('queued', p.state === 'queued' || p.state === 'scanning');
  el.classList.toggle('paused', p.state === 'paused');
  // Only touch the glyph when it changes: WebKitGTK drops a click whose pressed text node
  // was replaced before release, and progress re-renders 10× a second.
  const pause = $('[data-a=pause]', el), glyph = job.paused ? '▶' : '⏸';
  if (pause.textContent !== glyph) pause.textContent = glyph;
  const pct = total ? (work / total) * 100 : p.totalFiles ? (p.doneFiles / p.totalFiles) * 100 : 0;
  $('.bar > div', el).style.width = `${Math.min(100, pct).toFixed(1)}%`;
  // A big tree takes a while to count (on a USB drive, minutes for some 100 000 files), so the count shows as it grows.
  const counts = p.state === 'scanning'
    ? `${p.totalFiles.toLocaleString()} files · ${fmtSize(p.totalBytes)} so far`
    : `${p.doneFiles}/${p.totalFiles} files · ${fmtSize(p.doneBytes)} of ${fmtSize(p.totalBytes)}` + (job.failedCount ? ` · ${job.failedCount} failed` : '');
  if ($('.counts', el).textContent !== counts) $('.counts', el).textContent = counts;
  $('.speed', el).textContent = job.speed ? `${fmtSize(job.speed)}/s · ${fmtEta((total - work) / job.speed)} left` : '';
  $('.current', el).innerHTML = `<bdi>${esc(p.current)}</bdi>`;
  drawGraph($('.graph', el), job.speeds);
}

function drawGraph(canvas, values) {
  const dpr = devicePixelRatio || 1;
  const w = canvas.clientWidth * dpr, h = canvas.clientHeight * dpr;
  if (canvas.width !== w || canvas.height !== h) Object.assign(canvas, { width: w, height: h });
  const g = canvas.getContext('2d');
  g.clearRect(0, 0, w, h);
  if (values.length < 2) return;
  const max = Math.max(...values) * 1.15 || 1;
  const x = (i) => (i / (values.length - 1)) * w;
  const y = (v) => h - (v / max) * h;
  const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
  g.beginPath();
  values.forEach((v, i) => (i ? g.lineTo(x(i), y(v)) : g.moveTo(x(i), y(v))));
  g.strokeStyle = accent;
  g.lineWidth = 1.5 * dpr;
  g.stroke();
  g.lineTo(w, h);
  g.lineTo(0, h);
  g.globalAlpha = 0.18;
  g.fillStyle = accent;
  g.fill();
  g.globalAlpha = 1;
}

function onDone(d) {
  const job = jobs.get(d.id);
  if (!job) {
    if (!early.has(d.id)) early.set(d.id, { events: [] });
    early.get(d.id).done = d;
    return;
  }
  job.el.remove();
  jobs.delete(d.id);
  job.detail?.schedule();
  refreshAll();
  const copied = d.doneFiles - d.skipped - d.failed.length;
  if (d.failed.length) showFailures(d);
  else if (d.cancelled) toast('Operation cancelled');
  else {
    toast(`${(JOB_WORDS[d.op] || JOB_WORDS.copy)[1]} ${copied} file(s)`
      + (d.verified ? `, ${d.verified} verified with ${VERIFY_NAME[d.verify]}` : '')
      + (d.skipped ? `, ${d.skipped} skipped` : ''));
  }
}

listen('job-progress', ({ payload: p }) => {
  const job = jobs.get(p.id);
  if (job) return onProgress(job, p);
  if (!early.has(p.id)) early.set(p.id, { events: [] });
  early.get(p.id).events.push(p);
});
listen('job-done', ({ payload: d }) => onDone(d));

function showFailures(d) {
  const rows = d.failed.map((f, i) => `<tr><td><input type="checkbox" data-i="${i}" checked></td>`
    + `<td class="path" title="${esc(f.src)}"><bdi>${esc(f.src)}</bdi></td><td class="err">${esc(f.error || '')}</td></tr>`).join('');
  modal({
    title: `${d.failed.length} item(s) could not be ${(JOB_WORDS[d.op] || JOB_WORDS.copy)[2]}`,
    wide: true,
    body: `<div class="results"><table><thead><tr><th><input type="checkbox" class="all" checked></th><th>File</th><th>Problem</th></tr></thead>
      <tbody>${rows}</tbody></table></div>
      <div class="hint">Everything else finished${d.op === 'move' ? '; folders containing failed files were left in place' : ''}. Retrying replaces any partial output at the destination.</div>`,
    buttons: [
      { label: 'Close', value: null },
      // Archive jobs start over from the start instead.
      ...(d.op === 'copy' || d.op === 'move' ? [{
        label: 'Retry selected',
        cls: 'primary',
        action: (ctx) => {
          const pairs = [...ctx.el.querySelectorAll('tbody input:checked')].map((c) => d.failed[+c.dataset.i]).map((f) => ({ src: f.src, dst: f.dst }));
          ctx.close(null);
          if (pairs.length) startJob({ op: d.op, conflict: 'overwrite', verify: d.verify, pairs }).catch((e) => toast(e, true));
        },
      }] : []),
    ],
    onOpen: (el) => {
      $('.all', el).addEventListener('change', (e) => el.querySelectorAll('tbody input').forEach((c) => { c.checked = e.target.checked; }));
      $('button.primary', el).focus();
    },
  });
}

/** Live list of per-file results for one job, filterable by outcome. */
function showJobFiles(job) {
  const LIMIT = 2000;
  let filter = 'all';
  let timer = null;
  const match = { all: () => true, failed: (f) => f.status === 'failed', skipped: (f) => f.status === 'skipped' || f.status === 'complete', verified: (f) => f.status === 'verified' };
  modal({
    title: `${job.op === 'copy' ? 'Copy' : 'Move'} — file list`,
    wide: true,
    body: `<div class="filters">${['all', 'failed', 'skipped', 'verified'].map((f) => `<button data-f="${f}">${f[0].toUpperCase() + f.slice(1)}</button>`).join('')}</div>
      <div class="results"><table><thead><tr><th></th><th>File</th><th>Size</th><th>Result</th></tr></thead><tbody></tbody></table></div>
      <div class="hint count"></div>`,
    buttons: [{ label: 'Close', value: 'ok', cls: 'primary' }],
    onOpen: (el) => {
      $('.filters', el).addEventListener('click', (e) => {
        if (e.target.dataset.f) { filter = e.target.dataset.f; draw(); }
      });
      job.detail = { schedule: () => { timer ??= setTimeout(() => { timer = null; draw(); }, 400); } };
      draw();
      $('button.primary', el).focus();

      function draw() {
        for (const b of el.querySelectorAll('.filters button')) b.classList.toggle('on', b.dataset.f === filter);
        const rows = job.files.filter(match[filter]);
        const shown = rows.slice(-LIMIT);
        $('tbody', el).innerHTML = shown.map((f) => {
          const [icon, label] = STATUS[f.status];
          return `<tr class="st-${f.status}"><td>${icon}</td><td class="path" title="${esc(f.src)} → ${esc(f.dst)}"><bdi>${esc(f.src)}</bdi></td>`
            + `<td>${fmtSize(f.size)}</td><td class="${f.error ? 'err' : ''}">${esc(f.error || label)}</td></tr>`;
        }).join('');
        const live = jobs.has(job.id) ? ' · updating live' : ' · job finished';
        const total = job.counts[filter];
        $('.count', el).textContent = (total > shown.length ? `Showing the latest ${shown.length} of ${total.toLocaleString()}` : `${total} file(s)`) + live;
      }
    },
  }).then(() => { job.detail = null; });
}

// ── archives ───────────────────────────────────────────────────────────────

/** Names opened as folders (the same list as kind_of in archive.rs). */
const isArchiveName = (name) => /.\.(zip|jar|cbz|tar|tgz|tbz2?|txz|tzst|tar\.(gz|bz2|xz|zst)|gz|bz2|xz|zst|7z|rar|iso)$/i.test(name);

/** The archive a path is inside, among the archives open in the panels. */
function archiveOf(path) {
  for (const p of Object.values(panes)) {
    for (const t of p.tabs) if (t.archive && (path === t.archive || path.startsWith(`${t.archive}/`))) return t.archive;
  }
  return null;
}

/** True (with a message) when the active panel (`both`: either panel) shows a server, where
 *  `what` doesn't work. */
function notOnServer(what, both = false) {
  const paths = [T().path, ...(both ? [T(panes[other(active)]).path] : [])];
  const remote = paths.some(isRemote);
  const where = paths.some(isProton) ? 'Proton Drive' : 'a server';
  if (remote) toast(`${what} isn't available on ${where}. Copy the files to this computer first.`, true);
  return remote;
}

/** True (with a message) when the panel shows an archive, which is read-only. */
function readOnly(pane = P(), what = 'Changing files') {
  if (!T(pane).archive) return false;
  toast(`${what} isn't possible inside an archive: archives are read-only here. Copy files out with F5, or unpack it with Alt+F9.`, true);
  return true;
}

/** The real folder for programs (terminal, command line): an archive's own folder. */
const realDir = (tab = T()) => (tab.archive ? parentOf(tab.archive) : tab.path);

const PACK_FORMATS = [['zip', '.zip'], ['tar-gz', '.tar.gz'], ['tar-xz', '.tar.xz'], ['tar-zst', '.tar.zst'], ['7z', '.7z']];

/** Alt+P (or Alt+F5, which Cinnamon may take): packs the selection into a new archive in the other panel. */
const PACK_INTO = [['other', 'The other panel'], ['same', 'This panel (next to the files)']];

async function packDialog() {
  if (notOnServer('Packing')) return;
  const pane = P();
  const ents = targetEntries(pane);
  const sources = targetPaths(pane); // fixed now: the panel may change while the dialog is open
  if (!ents.length) return;
  if (T(pane).archive) {
    toast('Packing works on ordinary folders: copy the files out of the archive first.', true);
    return;
  }
  const destOf = (into) => T(into === 'same' ? pane : panes[other(active)]);
  const base = ents.length === 1 ? (ents[0].isDir ? ents[0].name : ents[0].base) : baseName(T(pane).path) || 'archive';
  const format = settings.packFormat || 'zip';
  const into = settings.packInto === 'same' ? 'same' : 'other';
  const r = await modal({
    title: `Pack ${describe(ents)}`,
    body: `<div class="grid2">
        <label>Archive name<input name="name" value="${esc(base)}"></label>
        <label>Format<select name="format">${PACK_FORMATS.map(([v, ext]) => `<option value="${v}"${v === format ? ' selected' : ''}>${ext}</option>`).join('')}</select></label>
        <label>Into<select name="into">${PACK_INTO.map(([v, l]) => `<option value="${v}"${v === into ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label>
      </div>
      <div class="hint"><span class="pack-dest"></span> zip opens everywhere; .tar.xz and .7z are smallest; .tar.zst is fastest and keeps Linux permissions.</div>`,
    buttons: [{ label: 'Cancel', value: null }, { label: 'Pack', value: 'ok', cls: 'primary' }],
    onOpen: (el) => {
      const sel = $('[name=into]', el);
      const show = () => { $('.pack-dest', el).textContent = `Into ${destOf(sel.value).path}.`; };
      sel.addEventListener('change', show);
      show();
      const i = $('[name=name]', el);
      i.focus();
      i.select();
    },
  });
  if (!r || !r.data.name.trim()) return;
  const dest = destOf(r.data.into);
  if (isRemote(dest.path)) return toast('Archives can only be written on this computer: choose a panel that isn’t a server or Proton Drive.', true);
  if (dest.archive) return toast('An archive can’t be packed into another archive: choose an ordinary folder.', true);
  settings.packFormat = r.data.format;
  settings.packInto = r.data.into;
  saveState();
  const ext = PACK_FORMATS.find(([v]) => v === r.data.format)[1];
  const name = r.data.name.trim().replace(new RegExp(`${ext.replace(/\./g, '\\.')}$`, 'i'), '') + ext;
  const id = await invoke('pack_files', { sources, dest: join(dest.path, name), format: r.data.format });
  trackJob(id, 'pack');
  T(pane).selected.clear();
}

async function unpackCursor() {
  if (notOnServer('Unpacking', true)) return;
  const tab = T(), e = cursorEntry();
  const archive = tab.archive && (!e || e === UP_ENTRY || !isArchiveName(e.name)) ? tab.archive : e && e !== UP_ENTRY && isArchiveName(e.name) && join(tab.path, e.name);
  if (!archive) { toast('Put the cursor on an archive (zip, tar.gz, 7z, …) to unpack it'); return; }
  const dest = T(panes[other(active)]);
  if (dest.archive) { toast('The other panel shows an archive: open an ordinary folder there to unpack into.', true); return; }
  const id = await invoke('unpack_archive', { archive, dest: dest.path, conflict: settings.conflict || 'older' });
  trackJob(id, 'extract');
}

async function transferDialog(op, entries, sources, dest, fromPane = P()) {
  if (!entries.length) return;
  if (archiveOf(dest)) {
    toast('Archives are read-only here: files can be copied out of them, not into them.', true);
    return;
  }
  if (isRemote(dest) && sources.some((s) => archiveOf(s))) {
    toast('Copy files out of the archive to this computer first, then to the server.', true);
    return;
  }
  if (op === 'move' && sources.some((s) => archiveOf(s))) {
    toast('Files can only be copied out of an archive (F5), not moved: archives are read-only here.', true);
    return;
  }
  const drive = isProton(dest) || sources.some(isProton);
  if (drive && (isServer(dest) || sources.some(isServer))) {
    toast('Files go between Proton Drive and this computer only: copy them to a folder here first, then on.', true);
    return;
  }
  if (sources.some(isProton) && entries.some((e) => e.webOnly) && entries.every((e) => e.webOnly)) {
    toast(PROTON_WEB_ONLY, true);
    return;
  }
  // Uploads add revisions (Drive keeps the old ones); within Drive a replaced file goes to its trash.
  const conflicts = !drive ? CONFLICTS : isProton(dest) && !sources.some(isProton) ? CONFLICTS_UPLOAD : isProton(dest) ? CONFLICTS_WITHIN : CONFLICTS.filter(([v]) => v !== 'resume');
  const verifies = !drive ? VERIFY : isProton(dest) && sources.some(isProton) ? VERIFY.slice(0, 1) : VERIFY_DRIVE;
  const pick = (list, want) => (list.some(([v]) => v === want) ? want : list[0][0]);
  const conflict = pick(conflicts, drive ? settings.driveConflict : settings.conflict);
  const verifyNow = pick(verifies, drive ? settings.driveVerify : settings.verify);
  const verb = op === 'copy' ? 'Copy' : 'Move';
  const options = (list, current) => list.map(([v, l]) => `<option value="${v}"${v === current ? ' selected' : ''}>${l}</option>`).join('');
  const hint = drive
    ? 'Proton Drive jobs run one at a time, through Proton’s proton-drive program. Verification compares each file with the SHA-1 checksum Proton Drive keeps of it.'
    : 'Jobs that use the same disk are queued and run one at a time. Verification re-reads each copy from disk and compares checksums.';
  const r = await modal({
    title: `${verb} ${describe(entries)}`,
    body: `<label>${verb} to folder (or new name):<input name="dest" value="${esc(dest)}"></label>
      <div class="grid2">
        <label>When a file already exists:<select name="conflict">${options(conflicts, conflict)}</select></label>
        <label>Verify after copying:<select name="verify">${options(verifies, verifyNow)}</select></label>
      </div>
      <div class="hint">${hint}</div>`,
    buttons: [{ label: 'Cancel', value: null }, { label: verb, value: 'ok', cls: 'primary' }],
  });
  if (!r) return;
  if (drive) Object.assign(settings, { driveConflict: r.data.conflict, driveVerify: r.data.verify });
  else Object.assign(settings, { conflict: r.data.conflict, verify: r.data.verify });
  saveState();
  T(fromPane).selected.clear();
  // A bare name ("old-notes.txt") is in the sources' folder, as in the rename dialog.
  const target = resolvePath(parentOf(sources[0]), r.data.dest.trim());
  startJob({ op, sources, dest: target, conflict: r.data.conflict, verify: r.data.verify }).catch((e) => toast(e, true));
}

function copyOrMove(op) {
  const ents = targetEntries();
  transferDialog(op, ents, targetPaths(), T(panes[other(active)]).path);
}

async function deleteTargets(permanent) {
  const pane = P();
  if (readOnly(pane, 'Deleting')) return;
  const folder = T(pane).path;
  const ents = targetEntries(pane);
  if (!ents.length) return;
  if (isProton(T(pane).path)) {
    if (permanent) return toast('F8 moves Proton Drive files to Drive’s trash, where they can be restored. To delete them for good, empty the trash on the Proton Drive website.', true);
    if (!(await confirmDlg('Move to Proton Drive’s trash', `Move ${describe(ents)} to Proton Drive’s trash? They can be restored from there on the Proton Drive website.`, 'Move to trash'))) return;
  } else if (isServer(T(pane).path) && !permanent) {
    permanent = true;
    if (!(await confirmDlg('Delete from the server', `Files on a server can't go to the Trash. Permanently delete ${describe(ents)}? This cannot be undone.`, 'Delete', 'danger'))) return;
  } else {
  const ok = permanent
    ? await confirmDlg('Delete permanently', `Permanently delete ${describe(ents)}? This cannot be undone.`, 'Delete', 'danger')
    : await confirmDlg('Move to Trash', `Move ${describe(ents)} to the Trash?`, 'Move to Trash');
  if (!ok) return;
  }
  try {
    // Exactly what the dialog named: the panel may have changed while it was open.
    await invoke('delete_paths', { paths: ents.map((e) => join(folder, e.name)), permanent });
  } catch (e) {
    toast(e, true);
  }
  T(pane).selected.clear();
  refreshAll();
}

async function makeDir() {
  const pane = P();
  if (readOnly(pane, 'Making a folder')) return;
  const name = (await ask('New folder', 'Folder name (a/b/c creates nested folders):'))?.trim();
  if (!name) return;
  try {
    const path = resolvePath(T(pane).path, name);
    await invoke('make_dir', { path });
    // Step into the new folder (the deepest one for a/b/c), ready to fill it, or put the cursor on it.
    if (settings.mkdirEnter) await loadDir(pane, path);
    else await loadDir(pane, T(pane).path, { focus: name.split('/')[0] });
  } catch (e) { toast(e, true); }
}

async function newFile() {
  const pane = P();
  if (readOnly(pane, 'Making a file')) return;
  const name = (await ask('New file', 'File name:'))?.trim();
  if (!name) return;
  const path = resolvePath(T(pane).path, name);
  try {
    await invoke('create_file', { path });
    await loadDir(pane, T(pane).path, { focus: name });
    if (!isProton(path)) editFile(path);
  } catch (e) { toast(e, true); }
}

async function renameCursor() {
  const pane = P();
  if (readOnly(pane, 'Renaming')) return;
  const e = cursorEntry(pane);
  if (!e || e === UP_ENTRY) return;
  const dir = T(pane).path;
  const name = (await ask('Rename', `Rename “${e.name}” to:`, e.name, e.isDir || !e.ext ? undefined : e.base.length, !e.isDir))?.trim();
  if (!name || name === e.name) return;
  try {
    const from = join(dir, e.name), to = resolvePath(dir, name);
    await invoke('rename_path', { from, to });
    const list = T(pane).list;
    if (list) list.paths = list.paths.map((p) => (p === from ? to : p));
    loadDir(pane, dir, { focus: name });
  } catch (err) { toast(err, true); }
}

async function calcSize(pane, e) {
  const tab = T(pane);
  const s = await invoke('dir_size', { path: join(tab.path, e.name) });
  tab.dirSizes.set(e.name, s.bytes);
  tab.version++;
  renderRows(pane);
  renderStatus(pane);
  return s;
}

async function calcAllSizes() {
  const pane = P();
  const dirs = T(pane).entries.filter((e) => e.isDir && e !== UP_ENTRY);
  for (const d of dirs) await calcSize(pane, d);
}

let clip = null;

function clipStore(op) {
  if (op === 'cut' && readOnly(P(), 'Cutting')) return;
  const paths = targetPaths();
  if (!paths.length) return;
  clip = { op, paths };
  copyText(paths.join('\n'));
  toast(`${op === 'cut' ? 'Cut' : 'Copied'} ${paths.length} item(s) — paste with Ctrl+V`);
}

function clipPaste() {
  if (!clip) return toast('Clipboard is empty');
  if (readOnly(P(), 'Pasting')) return;
  const { op, paths } = clip;
  startJob({ op: op === 'cut' ? 'move' : 'copy', sources: paths, dest: T().path, conflict: op === 'cut' ? 'skip' : 'rename', verify: settings.verify }).catch((e) => toast(e, true));
  if (op === 'cut') clip = null;
}

function selectByMask(on) {
  const pane = P();
  ask(on ? 'Select files' : 'Deselect files', 'Files matching (e.g. *.jpg;*.png):', settings.selectMask).then((mask) => {
    if (!mask) return;
    settings.selectMask = mask;
    const re = globToRegex(mask);
    const tab = T(pane);
    for (const e of tab.entries) if (!e.isDir && re.test(e.name)) setSelected(tab, e, on);
    renderRows(pane);
    renderStatus(pane);
    saveState();
  });
}

function compareDirs() {
  const [L, R] = [T(panes.left), T(panes.right)];
  const files = (t) => new Map(t.entries.filter((e) => !e.isDir).map((e) => [e.name, e]));
  const [fl, fr] = [files(L), files(R)];
  // Mark files missing on the other side or newer (2 s tolerance for FAT timestamps).
  const mark = (tab, mine, theirs) => {
    tab.selected.clear();
    for (const [n, e] of mine) {
      const o = theirs.get(n);
      if (!o || e.mtime > o.mtime + 2 || (Math.abs(e.mtime - o.mtime) <= 2 && e.size !== o.size)) tab.selected.add(n);
    }
    return tab.selected.size;
  };
  const a = mark(L, fl, fr);
  const b = mark(R, fr, fl);
  Object.values(panes).forEach((p) => { renderRows(p); renderStatus(p); });
  toast(a + b ? `Selected ${a} file(s) left and ${b} right that are newer or missing on the other side` : 'Directories contain identical files');
}

function swapPanes() {
  const [l, r] = [panes.left, panes.right];
  [l.tabs, r.tabs] = [r.tabs, l.tabs];
  [l.cur, r.cur] = [r.cur, l.cur];
  for (const p of [l, r]) { p.rendered = ''; p.watched = null; refresh(p); }
}

function openInNewTab(pane, path) {
  addTab(pane);
  loadDir(pane, path);
}

function openInPane(targetId) {
  const tab = T();
  const e = cursorEntry();
  let path = tab.path;
  if (e?.isDir) path = e === UP_ENTRY ? parentOf(tab.path) : join(tab.path, e.name);
  loadDir(panes[targetId], path);
}

/** Alt+I: the other panel goes to this panel's folder. */
function syncOther() {
  loadDir(panes[other(active)], T().path);
}

/** Alt+Shift+H: the folders this tab has been to, latest first. Picking one moves along the
 *  tab's history, so Back and Forward still work from there. */
function showFolderHistory() {
  const pane = P(), tab = T(pane);
  const seen = new Set();
  const items = [];
  for (let i = tab.history.length - 1; i >= 0; i--) {
    const path = tab.history[i];
    if (seen.has(path)) continue;
    seen.add(path);
    items.push({ path, i, text: tildePath(path).toLowerCase() });
  }
  pickList({
    title: 'Folder history',
    placeholder: 'Type part of a path',
    hint: 'The folders this tab has been to, latest first. Enter opens, Ctrl+Enter opens in a new tab.'
      + ' Alt+← and Alt+→ step back and forward.',
    items,
    rowClass: (it) => (it.path === tab.path ? ' here' : ''),
    row: (it) => `<span class="plabel"><b>${esc(baseName(it.path) || '/')}</b> <span class="ppath">${esc(tildePath(isRoot(it.path) ? '' : parentOf(it.path)))}</span></span>`
      + (it.path === tab.path ? '<span class="pkeys">here</span>' : ''),
    pick: (it, ctx, e) => {
      ctx.close(null);
      if (e.ctrlKey) return openInNewTab(pane, it.path);
      tab.hpos = it.i;
      loadDir(pane, it.path, { history: false });
    },
  });
}

function goHistory(d) {
  const pane = P();
  const tab = T(pane);
  const i = tab.hpos + d;
  if (i < 0 || i >= tab.history.length) return;
  tab.hpos = i;
  loadDir(pane, tab.history[i], { history: false });
}

function goParent() {
  const tab = T();
  if (tab.list) loadDir(P(), tab.path, { leaveList: true });
  else if (!isRoot(tab.path)) loadDir(P(), parentOf(tab.path));
}

async function openCursor() {
  const pane = P();
  const e = cursorEntry(pane);
  if (!e) return;
  if (e === UP_ENTRY) return goParent();
  const path = join(T(pane).path, e.name);
  // Archives open as folders (an archive inside an archive opens in its own program).
  if (e.isDir || (isArchiveName(e.name) && !T(pane).archive && !isRemote(path))) return loadDir(pane, path);
  // A checksum file (.sha256, SHA256SUMS, .sfv…) is checked rather than opened; F4 still edits it.
  if (sumOfName(e.name) && !T(pane).archive && !isRemote(path)) return verifyChecksumFile(pane, e);
  // A playlist plays in the music player.
  if (isPlaylistName(e.name) && !T(pane).archive && !isRemote(path)) return musicStart([path]);
  editFile(path, true);
}

// ── checksums (Ctrl+K create, Ctrl+Shift+K verify) ─────────────────────────

const SUMS = [['sha256', 'SHA-256', 'sha256'], ['sha512', 'SHA-512', 'sha512'], ['sha1', 'SHA-1', 'sha1'], ['md5', 'MD5', 'md5'],
  ['blake3', 'BLAKE3', 'b3'], ['xxh128', 'XXH128', 'xxh128'], ['crc32', 'CRC32 (SFV)', 'sfv']];
const sumName = (id) => SUMS.find((s) => s[0] === id)?.[1] || id;
const sumExt = (id) => SUMS.find((s) => s[0] === id)?.[2] || id;

/** The algorithm of a checksum file, from its name (as checksum.rs reads it), or null. */
function sumOfName(name) {
  const lower = name.toLowerCase();
  const ext = lower.includes('.') ? lower.slice(lower.lastIndexOf('.') + 1) : '';
  const byExt = { md5: 'md5', sha1: 'sha1', sha256: 'sha256', sha512: 'sha512', b3: 'blake3', blake3: 'blake3', xxh128: 'xxh128', sfv: 'crc32' }[ext];
  return byExt || { md5sums: 'md5', sha1sums: 'sha1', sha256sums: 'sha256', sha512sums: 'sha512', b3sums: 'blake3' }[lower] || null;
}

/** Jobs started by the checksum commands, by id. Done events can come before invoke returns
 *  the id (a small file), so they're kept until asked for. */
const sumJobs = new Map(), sumDone = new Map();
listen('checksum-progress', ({ payload: p }) => sumJobs.get(p.id)?.progress(p));
listen('checksum-done', ({ payload: d }) => {
  const job = sumJobs.get(d.id);
  if (job) job.done(d);
  else sumDone.set(d.id, d);
});

/** Runs a checksum job with a progress dialog (shown after a moment, so quick ones don't flash);
 *  resolves with its checksum-done payload. */
function sumJob(title, start) {
  return new Promise((resolve, reject) => {
    let ctx = null, shownTimer = 0, id = 0, lastP = null;
    const t0 = performance.now();
    const paint = () => {
      if (!ctx || !lastP) return;
      const p = lastP, el = ctx.el;
      const secs = (performance.now() - t0) / 1000;
      $('.bar > div', el).style.width = `${p.total ? (100 * p.done) / p.total : 0}%`;
      $('.sum-file', el).textContent = p.file;
      $('.sum-count', el).textContent = `${p.filesDone.toLocaleString()} of ${p.files.toLocaleString()} files · ${fmtSize(p.done)} of ${fmtSize(p.total)}`
        + (secs > 1 ? ` · ${fmtSize(p.done / secs)}/s` : '');
    };
    const finish = (d) => {
      clearTimeout(shownTimer);
      sumJobs.delete(id);
      ctx?.close(null);
      resolve(d);
    };
    start().then((jobId) => {
      id = jobId;
      if (sumDone.has(id)) { const d = sumDone.get(id); sumDone.delete(id); return finish(d); }
      sumJobs.set(id, { progress: (p) => { lastP = p; paint(); }, done: finish });
      shownTimer = setTimeout(() => modal({
        title,
        body: `<div class="sum-file ellipsis">Starting…</div><div class="bar"><div style="width:0"></div></div><div class="sum-count hint"></div>`,
        buttons: [{ label: 'Stop', action: () => invoke('cancel_job', { id }) }],
        onOpen: (el, c) => { ctx = c; paint(); },
        onKey: (e) => { if (e.key === 'Escape') { invoke('cancel_job', { id }); return true; } return false; },
      }), 300);
    }, reject);
  });
}

async function createChecksums() {
  const pane = P(), tab = T(pane);
  if (notOnServer('Checksums') || readOnly(pane, 'Creating checksum files')) return;
  const ents = targetEntries(pane);
  if (!ents.length) return toast('Select files or folders first, or put the cursor on one.', true);
  const several = ents.length > 1 || ents[0].isDir;
  const base = ents.length === 1 ? ents[0].name : baseName(tab.path) || 'checksums';
  let sum = settings.checksumSum;
  const r = await modal({
    title: 'Create checksum file',
    body: `<div class="hint">For ${esc(describe(ents))}${several ? ', folders with everything in them' : ''}. The files are read in full.</div>
      <div class="grid2">
        <label>Algorithm<select name="sum">${SUMS.map(([id, label]) => `<option value="${id}"${id === sum ? ' selected' : ''}>${esc(label)}</option>`).join('')}</select></label>
        <label>Write<select name="mode"><option value="one">One file listing them all</option><option value="each">One file next to each file</option></select></label>
      </div>
      <label class="sum-out">File name<input name="out" value="${esc(`${base}.${sumExt(sum)}`)}" spellcheck="false"></label>
      <div class="hint">Compatible with ${esc('sha256sum -c')} and the other *sum tools, b3sum, xxhsum and SFV checkers. Enter on a checksum file (or Ctrl+Shift+K) checks it.</div>`,
    buttons: [{ label: 'Cancel', value: null }, { label: 'Create', value: 'ok', cls: 'primary' }],
    onOpen: (el) => {
      const out = $('[name=out]', el), mode = $('[name=mode]', el);
      $('[name=sum]', el).addEventListener('change', (e) => {
        // Keep a typed name, but swap the extension that came from the old algorithm.
        const oldExt = `.${sumExt(sum)}`;
        sum = e.target.value;
        if (out.value.endsWith(oldExt)) out.value = out.value.slice(0, -oldExt.length) + `.${sumExt(sum)}`;
      });
      mode.addEventListener('change', () => { $('.sum-out', el).hidden = mode.value === 'each'; });
      out.focus();
      out.setSelectionRange(0, out.value.length - sumExt(sum).length - 1);
    },
  });
  if (!r) return;
  settings.checksumSum = r.data.sum;
  saveState();
  const each = r.data.mode === 'each';
  const out = r.data.out.trim();
  if (!each && (!out || out.includes('/'))) return toast('Give the checksum file a name, without a folder.', true);
  const args = { dir: tab.path, items: ents.map((e) => e.name), sum: r.data.sum, each, out };
  const start = async (overwrite) => {
    try {
      return await sumJob(`Creating ${sumName(r.data.sum)} checksums`, () => invoke('checksum_create', { ...args, overwrite }));
    } catch (err) {
      const m = String(err).match(/^exists: (.*)$/s);
      if (!m) throw err;
      if (!(await confirmDlg('Replace checksum files?', `Already there: ${m[1]}. Replace ${each ? 'them' : 'it'}?`, 'Replace', 'danger'))) return null;
      return start(true);
    }
  };
  try {
    const d = await start(false);
    if (!d) return;
    if (d.error) return toast(d.error, true);
    if (d.cancelled) return toast('Stopped; no checksum file was written.');
    toast(each ? `Wrote ${d.written.length} checksum files` : `Wrote ${baseName(d.written[0])}`);
    await loadDir(pane, tab.path, each ? {} : { focus: out });
  } catch (err) { toast(err, true); }
}

/** Ctrl+Shift+K: checks a checksum file, or one file against a hash you paste. */
function verifyChecksums() {
  const pane = P(), e = cursorEntry(pane);
  if (!e || e === UP_ENTRY || e.isDir) return toast('Put the cursor on a checksum file, or on a file to check against a hash.', true);
  if (notOnServer('Checksums') || readOnly(pane, 'Checking checksums')) return;
  return sumOfName(e.name) ? verifyChecksumFile(pane, e) : checkOneFile(pane, e);
}

async function verifyChecksumFile(pane, e) {
  const path = join(T(pane).path, e.name);
  let d;
  try {
    d = await sumJob(`Checking ${e.name}`, () => invoke('checksum_verify', { path }));
  } catch (err) { return toast(err, true); }
  if (d.error) return toast(d.error, true);
  const res = d.results;
  const count = (st) => res.filter((x) => x.status === st).length;
  const bad = res.length - count('ok');
  const parts = [['failed', 'failed'], ['missing', 'missing'], ['error', "couldn't be read"]].map(([st, word]) => count(st) && `${count(st)} ${word}`).filter(Boolean);
  const summary = d.cancelled ? `Stopped after ${res.length} files: ${count('ok')} OK${parts.length ? `, ${parts.join(', ')}` : ''}.`
    : !bad ? `All ${res.length.toLocaleString()} files are OK.` : `${parts.join(', ')} of ${res.length.toLocaleString()} files; ${count('ok')} OK.`;
  const label = { ok: '✓ OK', failed: '✗ Failed', missing: '? Missing', error: '! Error' };
  // Problems first, then the rest in the file's order.
  const rows = [...res.filter((x) => x.status !== 'ok'), ...res.filter((x) => x.status === 'ok')];
  const report = () => rows.map((x) => `${x.status.toUpperCase()}\t${x.name}${x.status === 'failed' ? `\texpected ${x.expected}, got ${x.actual}` : x.error ? `\t${x.error}` : ''}`).join('\n');
  modal({
    title: `Checksums: ${e.name}`,
    wide: true,
    body: `<div class="sum-summary ${bad || d.cancelled ? 'bad' : 'good'}">${esc(summary)}</div>
      <div class="results"><table>${rows.map((x) => `<tr class="sum-${x.status}"><td>${label[x.status]}</td><td class="path" title="${esc(x.name)}">${esc(x.name)}</td>
        <td class="hint">${x.status === 'failed' ? `expected ${esc(x.expected.slice(0, 12))}…, got ${esc(x.actual.slice(0, 12))}…` : esc(x.error || '')}</td></tr>`).join('')}</table></div>`,
    buttons: [{ label: 'Copy report', action: () => copyText(report()).then(() => toast('Copied the report')) }, { label: 'Close', value: 'ok', cls: 'primary' }],
  });
}

/** Candidate algorithms for a hash of this many hex digits (two share 32 and 64). */
const SUMS_BY_LEN = { 8: ['crc32'], 32: ['md5', 'xxh128'], 40: ['sha1'], 64: ['sha256', 'blake3'], 128: ['sha512'] };

/** The hash in pasted text: the longest run of hex digits of a known length, so "sha256:…" or a
 *  line copied from a SHA256SUMS file both work. */
function pastedHash(text) {
  const runs = (text.match(/[0-9a-fA-F]+/g) || []).filter((h) => SUMS_BY_LEN[h.length]);
  return runs.sort((a, b) => b.length - a.length)[0] || '';
}

async function checkOneFile(pane, e) {
  const path = join(T(pane).path, e.name);
  const r = await modal({
    title: 'Check a file against a hash',
    body: `<div class="ellipsis"><b>${esc(e.name)}</b> · ${fmtSize(e.size)}</div>
      <label>Expected hash (paste it from the website or the checksum list)<input name="hash" spellcheck="false" placeholder="Leave empty to just calculate the hash"></label>
      <label>Algorithm<select name="sum"><option value="auto">From the length of the hash (SHA-256 if empty)</option>
        ${SUMS.map(([id, label]) => `<option value="${id}">${esc(label)}</option>`).join('')}</select></label>
      <div class="hint sum-guess"></div>`,
    buttons: [{ label: 'Cancel', value: null }, { label: 'Check', value: 'ok', cls: 'primary' }],
    onOpen: (el) => {
      const input = $('[name=hash]', el), guess = $('.sum-guess', el);
      const show = () => {
        const h = pastedHash(input.value);
        guess.textContent = !input.value.trim() ? '' : !h ? 'That doesn\'t look like a hash (8, 32, 40, 64 or 128 hex digits).'
          : `${h.length} hex digits: ${SUMS_BY_LEN[h.length].map(sumName).join(' or ')}.`;
      };
      input.addEventListener('input', show);
      show();
      input.focus();
      input.select();
    },
  });
  if (!r) return;
  const expected = pastedHash(r.data.hash);
  if (r.data.hash.trim() && !expected) return toast("That doesn't look like a hash.", true);
  const sums = r.data.sum !== 'auto' ? [r.data.sum] : expected ? SUMS_BY_LEN[expected.length] : ['sha256'];
  let d;
  try {
    d = await sumJob(`Calculating ${sums.map(sumName).join(' and ')}`, () => invoke('checksum_of', { path, sums }));
  } catch (err) { return toast(err, true); }
  if (d.error) return toast(d.error, true);
  if (d.cancelled) return;
  const match = expected && sums.findIndex((_, i) => d.hashes[i].toLowerCase() === expected.toLowerCase());
  const verdict = !expected ? '' : match >= 0
    ? `<div class="sum-summary good">✓ Matches: the ${esc(sumName(sums[match]))} hash is the same.</div>`
    : `<div class="sum-summary bad">✗ Doesn't match. The file differs from the one the hash was made for, or it's another algorithm.</div>`;
  modal({
    title: `Hash of ${e.name}`,
    body: `${verdict}<div class="results sum-hashes"><table>${sums.map((s, i) => `<tr><td>${esc(sumName(s))}</td><td class="mono${expected && i === match ? ' sum-same' : ''}">${esc(d.hashes[i])}</td>
        <td><button data-copy="${i}">Copy</button></td></tr>`).join('')}
      ${expected ? `<tr><td>Expected</td><td class="mono">${esc(expected.toLowerCase())}</td><td></td></tr>` : ''}</table></div>`,
    buttons: [{ label: 'Close', value: 'ok', cls: 'primary' }],
    onOpen: (el) => el.addEventListener('click', (ev) => {
      const b = ev.target.closest('[data-copy]');
      if (b) copyText(d.hashes[+b.dataset.copy]).then(() => toast('Copied'));
    }),
  });
}

// ── viewer (F3) and quick view (Ctrl+Q) ────────────────────────────────────

// ── documents (drawn by the ArtCraft apps when they are installed) ──────────
// PDF pages by PdfCraft, Word pages by WordCraft, slides by DeckCraft, and a workbook's sheets
// by GridCraft (as a table of what the cells show). Without the app, the file shows as before.

const DOC_KINDS = {
  pdf: { exts: ['pdf'], app: 'PdfCraft', unit: 'Page' },
  word: { exts: ['docx', 'docm', 'dotx', 'dotm', 'doc', 'odt', 'rtf'], app: 'WordCraft', unit: 'Page' },
  deck: { exts: ['pptx', 'potx', 'ppsx', 'deckcraft'], app: 'DeckCraft', unit: 'Slide' },
  sheet: { exts: ['xlsx', 'xlsm', 'xltx', 'xls', 'ods'], app: 'GridCraft', unit: 'Sheet' },
};
const DOC_BY_EXT = new Map(Object.entries(DOC_KINDS).flatMap(([k, d]) => d.exts.map((x) => [x, k])));
/** The kind of document `e` is ('pdf', 'word', 'deck', 'sheet'), or null. */
const docKind = (e) => (e.isDir ? null : DOC_BY_EXT.get(e.ext.toLowerCase()) ?? null);
const docHint = (kind) => {
  const d = DOC_KINDS[kind];
  return `${{ pdf: 'PDF pages', word: 'Pages', deck: 'Slides', sheet: 'Sheets' }[kind]} show here when ${d.app} is installed (getartcraft.com/apps/${d.app.toLowerCase()}).`;
};

/** A sheet's cells as a table, with column letters and row numbers like the app's. */
function sheetHtml(s) {
  if (!s.rows.length) return '<p class="muted">This sheet is empty.</p>';
  const cols = Math.max(...s.rows.map((r) => r.length));
  const colNum = [...s.firstCol].reduce((n, c) => n * 26 + c.charCodeAt(0) - 64, 0);
  const letter = (n) => { let t = ''; for (; n > 0; n = Math.floor((n - 1) / 26)) t = String.fromCharCode(65 + ((n - 1) % 26)) + t; return t; };
  const head = Array.from({ length: cols }, (_, i) => `<th>${letter(colNum + i)}</th>`).join('');
  const body = s.rows.map((r, i) => `<tr><th>${s.firstRow + i}</th>${Array.from({ length: cols }, (_, j) => {
    const v = r[j] ?? '';
    // Numbers (amounts, percentages, dates as figures) to the right, as a spreadsheet shows them.
    // An accounting zero ("$ -") too.
    const num = (/^\s*[-+(]?[$€£¥]?\s*[-+(]?[\d.,\s]+[)%]?\s*$/.test(v) && /\d/.test(v)) || /^\s*[$€£¥]\s*-\s*$/.test(v);
    return `<td${num ? ' class="num"' : ''}>${esc(v)}</td>`;
  }).join('')}</tr>`).join('');
  const more = [s.moreRows && `${s.moreRows.toLocaleString()} more rows`, s.moreCols && `${s.moreCols} more columns`].filter(Boolean).join(' and ');
  return `<table class="doc-sheet"><thead><tr><th></th>${head}</tr></thead><tbody>${body}</tbody></table>${more ? `<p class="muted doc-more">${more} not shown: Open in GridCraft for the whole sheet.</p>` : ''}`;
}

/** The last document shown and its page, so a refresh or a return to the file keeps the page. */
let docLast = { path: '', page: 1 };
/**
 * Shows a document in `host` with a page bar: ‹ › to turn pages (slides, sheets) and Open in
 * its app. Turning a page only swaps the page and the label, so the buttons are never
 * re-rendered. Returns { step(d) } or null when its app isn't installed.
 */
async function showDoc(host, path, kind, isCurrent = () => true) {
  const d = DOC_KINDS[kind];
  if (!(await invoke('doc_available')).includes(kind)) return null;
  // Another file may be showing by now: leave its view alone (and tell the caller it's handled).
  if (!isCurrent()) return { step() {} };
  host.innerHTML = `<div class="doc doc-${kind}"><div class="doc-bar"><button class="doc-prev" title="Previous ${d.unit.toLowerCase()}">‹</button>
    <span class="doc-label">Loading…</span><button class="doc-next" title="Next ${d.unit.toLowerCase()}">›</button>
    <button class="doc-open">Open in ${d.app}</button></div><div class="doc-page"><img alt=""><div class="doc-cells"></div></div></div>`;
  const img = $('img', host), cells = $('.doc-cells', host), label = $('.doc-label', host), box = $('.doc-page', host);
  let page = 1, pages = 1, seq = 0;
  const show = async (n) => {
    const my = ++seq;
    try {
      const p = await invoke('doc_page', { path, kind, page: n, px: Math.round((box.clientWidth - 20) * devicePixelRatio) });
      if (my !== seq || !isCurrent()) return;
      ({ page, pages } = p);
      docLast = { path, page };
      if (p.sheet) {
        img.hidden = true;
        cells.innerHTML = sheetHtml(p.sheet);
        label.textContent = pages > 1 ? `${p.sheet.name} (${page} of ${pages})` : p.sheet.name;
      } else {
        img.hidden = false;
        img.src = p.dataUrl;
        label.textContent = `${d.unit} ${page} of ${pages}`;
      }
      box.scrollTop = 0;
      box.scrollLeft = 0;
    } catch (err) {
      if (my === seq && isCurrent()) label.textContent = String(err);
    }
  };
  const step = (n) => { if (page + n >= 1 && page + n <= pages) show(page + n); };
  $('.doc-prev', host).onclick = () => step(-1);
  $('.doc-next', host).onclick = () => step(1);
  $('.doc-open', host).onclick = () => invoke('open_in_app', { path, kind, page }).catch((e) => toast(e, true));
  await show(docLast.path === path ? docLast.page : 1);
  return { step };
}

function previewHtml(p) {
  if (p.kind === 'image') return `<img src="${p.dataUrl}" alt="">`;
  const note = p.truncated ? `\n\n… truncated — showing the first part of ${fmtSize(p.size)}` : '';
  // Syntax-coloured text comes as HTML, escaped by the backend; its spans never cross a line end.
  const body = p.html || esc(p.text);
  const cls = p.html ? 'code' : '';
  if (p.kind !== 'text' || !settings.lineNumbers) return `<pre class="${cls}">${body}${esc(note)}</pre>`;
  // Each line is a block numbered by a CSS counter: a wrapped line keeps one number, and
  // copied text has no numbers in it.
  const lines = body.split('\n');
  if (lines.length > 1 && lines.at(-1) === '') lines.pop();
  const rows = lines.map((l) => `<span class="ln">${l}\n</span>`).join('');
  return `<pre class="${cls} numbered" style="--ln-w:${String(lines.length).length}ch">${rows}${esc(note.slice(1))}</pre>`;
}

async function viewCursor() {
  const pane = P();
  const e = cursorEntry(pane);
  if (!e || e === UP_ENTRY) return;
  if (e.isDir) {
    const s = await calcSize(pane, e);
    if (isProton(T(pane).path)) return toast(`${e.name}: ${fmtSize(s.bytes)} (${s.bytes.toLocaleString()} bytes) in ${s.files} files and folders`);
    return toast(`${e.name}: ${fmtSize(s.bytes)} (${s.bytes.toLocaleString()} bytes) in ${s.files} files, ${s.dirs} folders`);
  }
  if (isProton(T(pane).path)) return toast(protonFileNote(join(T(pane).path, e.name)), true);
  let hex = false, wrap = false;
  let current = e;
  let viewer, doc = null, loads = 0;
  modal({
    title: e.name,
    wide: true,
    body: '<div class="viewer-body"></div><div class="hint">T text · H hex · W wrap · L line numbers · N/P next/previous file · ←/→ page, slide or sheet · Esc close</div>',
    buttons: [
      { label: 'Text / Hex', action: () => { hex = !hex; load(); } },
      { label: 'Wrap', action: () => { wrap = !wrap; load(); } },
      { label: 'Open externally', action: () => editFile(join(T(pane).path, current.name), true) },
      { label: 'Close', value: 'ok', cls: 'primary' },
    ],
    onOpen: (el, ctx) => { viewer = { el, ctx }; load(); $('button.primary', el).focus(); },
    onKey: (ev) => {
      const k = ev.key.toLowerCase();
      if (ev.key === 'F3' || k === 'q') { viewer.ctx.close(null); return true; }
      if (k === 'h' || k === 't') { hex = k === 'h'; load(); return true; }
      if (k === 'w') { wrap = !wrap; load(); return true; }
      if (k === 'l') { settings.lineNumbers = !settings.lineNumbers; saveState(); load(); updateQuickView(); return true; }
      if (k === 'n' || k === 'p') { step(k === 'n' ? 1 : -1); return true; }
      if (doc && (ev.key === 'ArrowLeft' || ev.key === 'ArrowRight')) { doc.step(ev.key === 'ArrowLeft' ? -1 : 1); return true; }
      return false;
    },
  });
  function step(d) {
    const tab = T(pane);
    for (let i = tab.cursor + d; i >= 0 && i < tab.entries.length; i += d) {
      if (!tab.entries[i].isDir) { setCursor(pane, i); current = tab.entries[i]; load(); return; }
    }
  }
  async function load() {
    const body = $('.viewer-body', viewer.el);
    $('h2', viewer.el).textContent = current.name;
    const my = ++loads;
    doc = null;
    try {
      const path = join(T(pane).path, current.name);
      const kind = docKind(current);
      if (kind && !hex) {
        body.className = 'viewer-body';
        const shown = await showDoc(body, path, kind, () => my === loads);
        if (my !== loads) return;
        if (shown) { doc = shown; return; }
      }
      const p = await invoke('read_preview', { path, hex, highlight: settings.syntaxColors });
      if (my !== loads) return;
      body.className = `viewer-body${p.kind === 'image' ? ' image' : ''}${wrap ? ' wrap' : ''}`;
      body.innerHTML = (kind && !hex ? `<pre class="hint">${esc(docHint(kind))}</pre>` : '') + previewHtml(p);
      body.scrollTop = 0;
    } catch (err) {
      body.innerHTML = `<pre class="err">${esc(err)}</pre>`;
    }
  }
}

function toggleQuickView(on) {
  const target = panes[other(active)];
  const state = on ?? !Object.values(panes).some((p) => p.quickView);
  if (state && recPane() && !closeRecorder()) return;
  if (state) toggleQueueView(false);
  for (const p of Object.values(panes)) {
    p.quickView = state && p === target;
    p.rendered = '';
    render(p);
  }
  if (!state) { releaseAudio(); invoke('dir_size_stop', { epoch: ++qvSeq }).catch(() => {}); }
  updateQuickView();
}

let qvTimer;
let qvSeq = 0;
/** The selected file shown in the full view instead of the stacked rows: { key, path }. */
let audioFocus = null;
/** Playback to carry into the full view: { path, at } (seconds). */
let audioResume = null;
function updateQuickView() {
  const qp = Object.values(panes).find((p) => p.quickView);
  if (!qp) return;
  clearTimeout(qvTimer);
  qvTimer = setTimeout(async () => {
    const src = panes[other(qp.id)];
    const e = cursorEntry(src);
    const seq = ++qvSeq;
    // A folder sized for the view just before goes on no longer.
    if (!e?.isDir || e === UP_ENTRY) invoke('dir_size_stop', { epoch: seq }).catch(() => {});
    if (e && e !== UP_ENTRY && !e.isDir && isProton(T(src).path)) {
      releaseAudio();
      qp.statusEl.textContent = `Quick view: ${join(T(src).path, e.name)}`;
      qp.qviewEl.innerHTML = `<pre class="hint">${esc(protonFileNote(join(T(src).path, e.name)))}</pre>`;
      return;
    }
    const several = selectedAudio(src);
    if (several.length > 1) {
      // A double-clicked file opens in the full view; it then follows the cursor through the
      // selected files until "back" or the selection changes.
      const base = T(src).path;
      const key = `${base}\n${several.map((x) => x.name).join('\n')}`;
      if (audioFocus?.key === key) {
        const f = (e && several.includes(e) ? e : null) || several.find((x) => join(base, x.name) === audioFocus.path);
        if (f) {
          const path = join(base, f.name);
          audioFocus.path = path;
          qp.statusEl.textContent = `Quick view: ${path} (1 of ${several.length} selected)`;
          if (multi.el || path !== player.path || !qp.qviewEl.contains(player.el)) showAudio(qp, path, f, several.length);
          return;
        }
      }
      audioFocus = null;
      return showMultiAudio(qp, src, several, e && join(base, e.name));
    }
    audioFocus = null;
    if (!e || e === UP_ENTRY) { releaseAudio(); qp.qviewEl.innerHTML = ''; return; }
    const path = join(T(src).path, e.name);
    qp.statusEl.textContent = `Quick view: ${path}`;
    if (isAudio(e)) {
      // A refresh of the same file must not restart or cut off playback.
      if (multi.el || path !== player.path || !qp.qviewEl.contains(player.el)) showAudio(qp, path, e);
      return;
    }
    releaseAudio();
    try {
      if (e.isDir) {
        qp.qviewEl.innerHTML = `<pre>${esc(e.name)}/\n\nCalculating…</pre>`;
        const s = await invoke('dir_size', { path, quick: seq });
        if (seq !== qvSeq) return;
        qp.qviewEl.innerHTML = `<pre>${esc(e.name)}/\n\n${fmtSize(s.bytes)} (${s.bytes.toLocaleString()} bytes)\n${s.files} files, ${s.dirs} folders\nModified ${fmtDate(e.mtime)}\n${modeStr(e)}</pre>`;
      } else {
        const kind = docKind(e);
        if (kind && (await showDoc(qp.qviewEl, path, kind, () => seq === qvSeq))) return;
        if (seq !== qvSeq) return;
        const p = await invoke('read_preview', { path, hex: false, highlight: settings.syntaxColors });
        if (seq !== qvSeq) return;
        if (p.syntax) qp.statusEl.textContent = `Quick view: ${path} · ${p.syntax}`;
        qp.qviewEl.innerHTML = (kind ? `<pre class="hint">${esc(docHint(kind))}</pre>` : '') + previewHtml(p);
      }
    } catch (err) {
      if (seq === qvSeq) qp.qviewEl.innerHTML = `<pre class="err">${esc(err)}</pre>`;
    }
  }, 120);
}

// ── audio in quick view ────────────────────────────────────────────────────

const AUDIO_EXT = new Set(['wav', 'mp3', 'flac', 'ogg', 'oga', 'opus', 'aif', 'aiff', 'm4a', 'aac']);
const isAudio = (e) => !e.isDir && AUDIO_EXT.has(e.ext.toLowerCase());

/** One player for the quick view panel. It plays a decoded AudioBuffer, so loops are
 *  seamless and playback can start at any sample. */
const player = { ctx: null, buffer: null, source: null, path: null, el: null, playing: false, startedAt: 0, offset: 0, peaks: null, raf: 0 };

function fmtTime(t) {
  const m = Math.floor(t / 60);
  return `${m}:${(t - m * 60).toFixed(3).padStart(6, '0')}`;
}

function audioPosition() {
  const p = player;
  if (!p.buffer || !p.playing) return p.offset;
  const t = p.ctx.currentTime - p.startedAt;
  if (!p.source?.loop) return Math.min(t, p.buffer.duration);
  // Looping repeats loopStart–loopEnd (the whole file, or the selection).
  const a = p.source.loopStart || 0, b = p.source.loopEnd || p.buffer.duration;
  return t < b ? t : a + ((t - a) % (b - a));
}

/** Where playback stops: the end of the selection, or of the file. */
const playEnd = () => player.region?.end ?? player.buffer.duration;

function stopAudio(keepPosition = true) {
  const p = player;
  if (p.playing && keepPosition) p.offset = audioPosition();
  if (p.source) {
    p.source.onended = null;
    try { p.source.stop(); } catch { /* not started */ }
    p.source.disconnect();
    p.source = null;
  }
  p.playing = false;
  cancelAnimationFrame(p.raf);
  drawWave();
  settleAnalyzer();
}

function playAudio(from = player.offset) {
  const p = player;
  if (!p.buffer) return;
  stopAudio(false);
  // With a selection, play only that part: from its start unless `from` is inside it.
  const r = p.region;
  if (r && (from < r.start || from >= r.end - 0.001)) from = r.start;
  else if (!r && from >= p.buffer.duration - 0.001) from = 0;
  p.ctx.resume();
  const src = p.ctx.createBufferSource();
  src.buffer = p.buffer;
  src.loop = settings.audioLoop;
  if (r) Object.assign(src, { loopStart: r.start, loopEnd: r.end });
  src.connect(analyserOf(p));
  src.onended = () => {
    if (p.source !== src) return;
    p.source = null;
    p.playing = false;
    p.offset = p.region?.start ?? 0;
    drawWave();
    settleAnalyzer();
  };
  musicPauseForPreview();
  src.start(0, from);
  // Not start()'s duration: that would also end a loop switched on later.
  if (r && !src.loop) src.stop(p.ctx.currentTime + (r.end - from));
  Object.assign(p, { source: src, startedAt: p.ctx.currentTime - from, playing: true });
  const tick = () => { drawWave(); drawAnalyzer(); if (p.playing) p.raf = requestAnimationFrame(tick); };
  tick();
}

// ── spectrum analyser during playback ──

/** The player's analyser, created once per AudioContext; playback goes through it to the speakers. */
function analyserOf(p) {
  if (p.analyser?.context !== p.ctx) {
    p.analyser = p.ctx.createAnalyser();
    // 8192 points: about 6 Hz per bin, enough to split the low third-octaves.
    Object.assign(p.analyser, { fftSize: 8192, smoothingTimeConstant: 0.6, minDecibels: -120, maxDecibels: 0 });
    p.analyser.connect(p.ctx.destination);
  }
  return p.analyser;
}

/** Third-octave bands from 31.5 Hz to 20 kHz, as ISO 266 names them. */
const ANALYZER_BANDS = [-15, -14, -13, -12, -11, -10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]
  .map((k) => 1000 * 2 ** (k / 3));
const BAND_NAMES = ['31.5', '40', '50', '63', '80', '100', '125', '160', '200', '250', '315', '400', '500', '630', '800',
  '1k', '1.25k', '1.6k', '2k', '2.5k', '3.15k', '4k', '5k', '6.3k', '8k', '10k', '12.5k', '16k', '20k'];
const ANALYZER_FLOOR = -90;
/** The analyser's Blackman window and 1/N scaling put a full-scale sine's band at −11.2 dB;
 *  this makes the bars read dBFS (a 0 dBFS sine reaches 0). */
const ANALYZER_CAL = 11.2;

/** Draws the third-octave analyser of what's playing; after a stop it falls back to the floor.
 *  Bars in the accent colour, peak-hold ticks in the text colour, levels in dB from −90 to 0. */
function drawAnalyzer() {
  const p = player;
  const canvas = (p.el?.closest('.audio') || multi.el)?.querySelector('.analyzer');
  if (!canvas?.isConnected) return false;
  // Before anything has played there's no analyser yet: draw the empty scale.
  const a = p.analyser, rate = p.ctx?.sampleRate || 48000, size = a?.fftSize || 8192;
  if (p.anBins?.length !== size / 2) p.anBins = new Float32Array(size / 2);
  const bins = p.anBins;
  if (a) a.getFloatFrequencyData(bins);
  else bins.fill(-Infinity);
  const hz = rate / size;
  const bands = bandsBelow(rate);
  const st = (p.an ??= bandState(bands.length));
  const levels = bands.map(({ fc }) => {
    // The power of the bins in the band; a band narrower than a bin takes the nearest bin.
    const lo = Math.ceil((fc * 2 ** (-1 / 6)) / hz), hi = Math.floor((fc * 2 ** (1 / 6)) / hz);
    let sum = 0;
    if (hi < lo) sum = 10 ** (bins[Math.round(fc / hz)] / 10);
    else for (let k = lo; k <= hi; k++) sum += 10 ** (bins[k] / 10);
    return Math.max(ANALYZER_FLOOR, 10 * Math.log10(sum || 1e-12) + ANALYZER_CAL);
  });
  return paintBands(canvas, st, bands, levels);
}

/** The bands below Nyquist at `rate`, with their index into ANALYZER_BANDS. */
const bandsBelow = (rate) => ANALYZER_BANDS.map((fc, i) => ({ fc, i })).filter(({ fc }) => fc * 2 ** (1 / 6) < rate / 2);
const bandState = (n) => ({ peaks: new Float32Array(n).fill(ANALYZER_FLOOR), held: new Float64Array(n), last: performance.now() });

/** Draws third-octave `levels` (dB) as bars with peak-hold ticks; `st` keeps the peaks and the
 *  band pointed at. Returns whether anything is above the floor (still worth redrawing). */
/** Theme colours and the UI font for canvases drawn every frame (meters, analysers): read
 *  once per theme, not by a style lookup per frame. */
let cssCache = { key: '', vals: {} };
const darkQuery = matchMedia('(prefers-color-scheme: dark)');
function themeCss() {
  const root = document.documentElement;
  const key = `${root.dataset.theme}|${themeGen}|${root.className}|${root.style.cssText}|${darkQuery.matches}`;
  if (key !== cssCache.key) {
    const css = getComputedStyle(root);
    cssCache = { key, vals: {}, css, font: getComputedStyle(document.body).fontFamily };
  }
  return { color: (v) => (cssCache.vals[v] ??= cssCache.css.getPropertyValue(v).trim()), font: cssCache.font };
}

function paintBands(canvas, st, bands, levels) {
  const dpr = devicePixelRatio || 1;
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr)), h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) Object.assign(canvas, { width: w, height: h });
  const now = performance.now(), dt = Math.min(0.1, (now - st.last) / 1000);
  st.last = now;
  const { color, font } = themeCss();
  const g = canvas.getContext('2d');
  g.clearRect(0, 0, w, h);
  // A strip on top for the hover readout, the bars, then the band names.
  const topH = 13 * dpr, labelH = 12 * dpr, plotH = h - topH - labelH - 2 * dpr, base = topH + plotH;
  const gap = 2 * dpr, bw = (w - gap * (bands.length - 1)) / bands.length;
  const Y = (db) => base - ((db - ANALYZER_FLOOR) / -ANALYZER_FLOOR) * plotH;
  // Recessive guides every 24 dB.
  g.fillStyle = color('--border');
  for (const db of [-24, -48, -72]) g.fillRect(0, Math.round(Y(db)), w, dpr);
  g.font = `${9 * dpr}px ${font}`;
  g.textBaseline = 'top';
  g.textAlign = 'center';
  let moving = false;
  bands.forEach(({ i }, j) => {
    const x = j * (bw + gap), y = Y(levels[j]);
    if (levels[j] > ANALYZER_FLOOR + 0.5) moving = true;
    // Peak hold: stays 0.8 s, then falls 24 dB a second.
    if (levels[j] >= st.peaks[j]) { st.peaks[j] = levels[j]; st.held[j] = now; }
    else if (now - st.held[j] > 800) st.peaks[j] = Math.max(ANALYZER_FLOOR, st.peaks[j] - 24 * dt);
    if (st.peaks[j] > ANALYZER_FLOOR + 0.5) moving = true;
    g.fillStyle = color('--accent');
    g.fillRect(x, y, bw, base - y);
    g.fillStyle = color('--text');
    if (st.peaks[j] > ANALYZER_FLOOR) g.fillRect(x, Math.round(Y(st.peaks[j])), bw, Math.max(1, dpr));
    if (['63', '250', '1k', '4k', '16k'].includes(BAND_NAMES[i])) {
      g.fillStyle = color('--muted');
      g.fillText(BAND_NAMES[i], x + bw / 2, base + 2 * dpr);
    }
  });
  // Pointing at a band shows its name and its level now and at the peak.
  if (st.hover != null && st.hover < bands.length) {
    const j = st.hover;
    const text = `${BAND_NAMES[bands[j].i]} Hz  ${levels[j] <= ANALYZER_FLOOR ? '—' : `${Math.round(levels[j])} dB`}  peak ${st.peaks[j] <= ANALYZER_FLOOR ? '—' : `${Math.round(st.peaks[j])} dB`}`;
    g.font = `${10 * dpr}px ${getComputedStyle(document.body).fontFamily}`;
    g.textAlign = 'right';
    g.fillStyle = color('--text');
    g.fillText(text, w - 4 * dpr, 2 * dpr);
    g.fillStyle = color('--text');
    g.globalAlpha = 0.15;
    g.fillRect(j * (bw + gap), topH, bw, plotH);
    g.globalAlpha = 1;
  }
  st.bandCount = bands.length;
  return moving;
}

/** After playback stops, lets the bars and peaks fall to the floor. */
function settleAnalyzer() {
  const p = player;
  cancelAnimationFrame(p.anRaf);
  const fall = () => { if (!p.playing && drawAnalyzer()) p.anRaf = requestAnimationFrame(fall); };
  fall();
}

/** Pointing at a band of the analyser in `root` shows its level; `stateOf` gives the analyser's
 *  state, `redraw` draws it when nothing else is redrawing it. */
function wireAnalyzer(root, stateOf = () => player.an, redraw = () => { if (!player.playing) drawAnalyzer(); }) {
  const canvas = $('.analyzer', root);
  if (!canvas) return;
  const hover = (ev) => {
    const st = stateOf();
    if (!st) return;
    const r = canvas.getBoundingClientRect();
    st.hover = ev ? Math.max(0, Math.min((st.bandCount || 1) - 1, Math.floor(((ev.clientX - r.left) / r.width) * (st.bandCount || 1)))) : null;
    redraw();
  };
  canvas.addEventListener('mousemove', hover);
  canvas.addEventListener('mouseleave', () => hover(null));
}

function releaseAudio() {
  stopAudio(false);
  player.resize?.disconnect();
  player.resize = null;
  for (const group of ['single', 'multi']) invoke('audio_cancel', { group, epoch: nextEpoch(group) });
  clearTimeout(player.specTimer);
  cancelAnimationFrame(player.anRaf);
  Object.assign(player, { buffer: null, path: null, el: null, peaks: null, offset: 0, meta: null, analysis: null, view: null, region: null, spec: null, specWant: null, specError: null, flags: [], an: null });
  Object.assign(multi, { key: '', el: null, rows: [], current: null, src: null, kept: 0 });
}

function toggleAudioPlay() {
  // With several files shown, play the one under the cursor, or pause the one playing.
  const row = multi.el && multi.rows.find((r) => r.path === multi.current);
  if (row && row.path !== player.path) return playRow(row);
  if (player.buffer) (player.playing ? stopAudio() : playAudio());
}

function toggleAudioLoop() {
  const p = player;
  settings.audioLoop = !settings.audioLoop;
  saveState();
  // Change the playing source rather than restarting it, which stutters. WebKit ends a
  // source at once if `loop` is cleared after its first pass, so instead keep it looping
  // and stop it sample-accurately at the end of the current pass (later stop() calls win).
  const src = p.source;
  if (src) {
    if (settings.audioLoop) {
      if (!src.loop) {
        p.startedAt = p.ctx.currentTime - audioPosition();
        if (p.region) Object.assign(src, { loopStart: p.region.start, loopEnd: p.region.end });
        src.loop = true;
      }
      src.stop(p.ctx.currentTime + 1e7);
    } else {
      src.stop(p.ctx.currentTime + Math.max(0, playEnd() - audioPosition()));
    }
  }
  if (multi.el) $('[data-a=loop]', multi.el).classList.toggle('on', settings.audioLoop);
  drawWave();
}

/** Min/max and RMS per canvas column for each channel (at most two lanes), for the samples
 *  from `s0` to `s1` (the part of the file in view). */
function wavePeaks(buffer, width, s0, s1) {
  const lanes = Math.min(buffer.numberOfChannels, 2);
  const peaks = [];
  for (let c = 0; c < lanes; c++) {
    const data = buffer.getChannelData(c);
    const step = (s1 - s0) / width;
    const min = new Float32Array(width), max = new Float32Array(width), rms = new Float32Array(width);
    for (let x = 0; x < width; x++) {
      let lo = 1, hi = -1, sum = 0, n = 0;
      for (let i = Math.floor(s0 + x * step), end = Math.max(i + 1, Math.floor(s0 + (x + 1) * step)); i < end && i < data.length; i++, n++) {
        const v = data[i];
        if (v < lo) lo = v;
        if (v > hi) hi = v;
        sum += v * v;
      }
      min[x] = lo > hi ? 0 : lo;
      max[x] = lo > hi ? 0 : hi;
      rms[x] = n ? Math.sqrt(sum / n) : 0;
    }
    peaks.push({ min, max, rms });
  }
  return peaks;
}

function drawWave() {
  const p = player;
  if (!p.el?.isConnected) return;
  const canvas = $('canvas', p.el);
  const dpr = devicePixelRatio || 1;
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr)), h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) Object.assign(canvas, { width: w, height: h });
  const g = canvas.getContext('2d');
  const css = getComputedStyle(document.documentElement);
  const color = (v) => css.getPropertyValue(v).trim();
  g.clearRect(0, 0, w, h);
  const pos = audioPosition();
  // Runs every frame while playing: only touch text that changed, or WebKitGTK drops
  // a click on the play button whose label was replaced between press and release.
  const setText = (el, text) => { if (el.textContent !== text) el.textContent = text; };
  setText($('.audio-time', p.el), p.buffer ? `${fmtTime(pos)} / ${fmtTime(p.buffer.duration)}` : '');
  const play = $('[data-a=play]', p.el);
  setText(play, play.dataset.short ? (p.playing ? '⏸' : '▶') : p.playing ? '⏸ Pause' : '▶ Play');
  p.el.closest('.audio-row')?.classList.toggle('playing', p.playing);
  $('[data-a=loop]', p.el)?.classList.toggle('on', settings.audioLoop);
  $('[data-a=spec]', p.el)?.classList.toggle('on', settings.audioSpectrogram);
  if (!p.buffer) return;
  const dur = p.buffer.duration;
  let view = p.view || { start: 0, end: dur };
  // While playing, turn the page when the playhead runs off the zoomed view.
  if (p.playing && (pos < view.start || pos > view.end) && view.end - view.start < dur) {
    const span = view.end - view.start;
    const start = Math.max(0, Math.min(dur - span, pos));
    view = p.view = { start, end: start + span };
  }
  showZoom();
  const span = view.end - view.start;
  const playX = ((pos - view.start) / span) * w;
  const started = p.playing || p.offset > 0;
  const rate = p.buffer.sampleRate;
  const s0 = view.start * rate, s1 = view.end * rate;
  const laneCount = Math.min(p.buffer.numberOfChannels, 2);
  const laneH = h / laneCount;
  // The spectrogram is for the single-file view; stacked rows keep their waveforms.
  if (settings.audioSpectrogram && !p.el.closest('.audio-row')) {
    drawSpectrogram(g, w, h, dpr, view, color);
  } else if ((s1 - s0) < w / 2) {
    // Zoomed in this far, draw the samples themselves: a line, with dots when there's room.
    for (let c = 0; c < laneCount; c++) {
      const data = p.buffer.getChannelData(c);
      const mid = laneH * c + laneH / 2, amp = laneH / 2 - 2 * dpr;
      g.fillStyle = color('--border');
      g.fillRect(0, Math.round(mid), w, dpr);
      const first = Math.max(0, Math.floor(s0)), last = Math.min(data.length - 1, Math.ceil(s1));
      const X = (i) => ((i - s0) / (s1 - s0)) * w;
      for (const [from, to, stroke] of [[0, started ? playX : 0, '--accent'], [started ? playX : 0, w, '--muted']]) {
        if (to <= from) continue;
        g.save();
        g.beginPath();
        g.rect(from, 0, to - from, h);
        g.clip();
        g.strokeStyle = g.fillStyle = color(stroke);
        g.lineWidth = 1.5 * dpr;
        g.beginPath();
        for (let i = first; i <= last; i++) g[i === first ? 'moveTo' : 'lineTo'](X(i), mid - data[i] * amp);
        g.stroke();
        if (w / (s1 - s0) > 6 * dpr) for (let i = first; i <= last; i++) g.fillRect(X(i) - 1.5 * dpr, mid - data[i] * amp - 1.5 * dpr, 3 * dpr, 3 * dpr);
        g.restore();
      }
    }
  } else {
    const key = `${w}:${s0}:${s1}`;
    if (p.peaks?.key !== key) p.peaks = { key, lanes: wavePeaks(p.buffer, w, s0, s1) };
    drawPeaks(g, p.peaks.lanes, w, laneH, dpr, started ? playX : 0, color);
  }
  if (p.region) {
    const X = (t) => ((t - view.start) / span) * w;
    // Dim what's outside the selection, which reads on the waveform and the spectrogram alike.
    const a = Math.max(0, X(p.region.start)), b = Math.min(w, X(p.region.end));
    g.fillStyle = color('--bg');
    g.globalAlpha = 0.6;
    g.fillRect(0, 0, a, h);
    g.fillRect(b, 0, w - b, h);
    g.globalAlpha = 1;
    g.fillStyle = color('--text');
    if (a > 0) g.fillRect(Math.round(a), 0, dpr, h);
    if (b < w) g.fillRect(Math.round(b) - dpr, 0, dpr, h);
  }
  // Markers (drawn over the dimming, so their flags stay readable) belong to the single-file view, like the spectrogram.
  if (!p.el.closest('.audio-row')) drawMarkers(g, w, h, dpr, view, color);
  else p.flags = [];
  if (span < dur) {
    // Where the view is in the whole file: a thin bar along the bottom.
    g.fillStyle = color('--border');
    g.fillRect(0, h - 3 * dpr, w, 3 * dpr);
    g.fillStyle = color('--accent');
    g.fillRect((view.start / dur) * w, h - 3 * dpr, Math.max(2 * dpr, (span / dur) * w), 3 * dpr);
  }
  if (started && playX >= 0 && playX <= w) {
    g.fillStyle = color('--text');
    g.fillRect(Math.min(w - dpr, Math.round(playX)), 0, Math.max(1, Math.round(dpr)), h);
  }
}

// ── markers, selection and spectrogram ──

/** Loops (smpl), cue points and regions (cue + adtl) and the ACID bars, from audio_info. Each
 *  gets a flag along the top; clicking one plays it (a loop or region is selected first). */
function drawMarkers(g, w, h, dpr, view, color) {
  const p = player;
  p.flags = [];
  const m = p.meta;
  if (!m?.sampleRate) return;
  const rate = m.sampleRate, dur = p.buffer.duration, span = view.end - view.start;
  const X = (t) => ((t - view.start) / span) * w;
  const visible = (a, b) => b >= view.start && a <= view.end;
  const marks = (m.markers || []).map((k) => ({ ...k, t0: k.start / rate, t1: k.end != null ? k.end / rate : null }));
  if (m.acid) {
    const beat = 60 / m.acid.tempo, bar = beat * m.acid.beatsPerBar, len = beat * m.acid.beats;
    // Bar lines as short ticks, top and bottom, when they're at least 6 px apart.
    if ((bar / span) * w >= 6 * dpr) {
      g.fillStyle = color('--muted');
      g.globalAlpha = 0.6;
      for (let t = Math.ceil(view.start / bar) * bar; t <= Math.min(view.end, dur); t += bar) {
        const x = Math.round(X(t));
        g.fillRect(x, 0, dpr, 5 * dpr);
        g.fillRect(x, h - 5 * dpr, dpr, 5 * dpr);
      }
      g.globalAlpha = 1;
    }
    // The loop's length, when the file runs on past it (a tail, or padding).
    if (Math.abs(len - dur) > 0.01 && len < dur) marks.push({ kind: 'acid', t0: 0, t1: len, label: `${m.acid.beats} beats`, at: len });
  }
  const colors = { loop: '--fc-green', cue: '--fc-orange', region: '--fc-blue', acid: '--fc-purple' };
  g.font = `${11 * dpr}px ${getComputedStyle(document.body).fontFamily}`;
  g.textBaseline = 'middle';
  const rowH = 15 * dpr, rowEnds = [-Infinity, -Infinity, -Infinity];
  for (const k of marks) {
    if (!visible(k.t0, k.t1 ?? k.t0) && !(k.at != null && visible(k.at, k.at))) continue;
    const c = color(colors[k.kind]);
    g.fillStyle = c;
    if (k.kind === 'acid') {
      g.fillRect(Math.round(X(k.at)), 0, dpr, h);
    } else if (k.t1 != null) {
      g.globalAlpha = 0.1;
      g.fillRect(X(k.t0), 0, X(k.t1) - X(k.t0), h);
      g.globalAlpha = 0.9;
      g.fillRect(Math.round(X(k.t0)), 0, dpr, h);
      g.fillRect(Math.round(X(k.t1)) - dpr, 0, dpr, h);
      g.globalAlpha = 1;
    } else {
      g.fillRect(Math.round(X(k.t0)), 0, dpr, h);
    }
    // The flag: a colour tab and the name on the panel colour, in up to three rows.
    const label = k.label;
    const fx = Math.max(0, Math.min(w - 20 * dpr, X(k.at ?? k.t0)));
    const tw = g.measureText(label).width + 12 * dpr;
    const row = rowEnds.findIndex((end) => fx > end + 2 * dpr);
    if (row < 0) continue;
    rowEnds[row] = fx + tw;
    const fy = 2 * dpr + row * rowH;
    g.fillStyle = color('--bg-pane');
    g.globalAlpha = 0.85;
    g.fillRect(fx, fy, tw, rowH - 2 * dpr);
    g.globalAlpha = 1;
    g.fillStyle = c;
    g.fillRect(fx, fy, 3 * dpr, rowH - 2 * dpr);
    g.fillStyle = color('--text');
    g.fillText(label, fx + 7 * dpr, fy + (rowH - 2 * dpr) / 2);
    p.flags.push({ x0: fx / dpr, x1: (fx + tw) / dpr, y0: fy / dpr, y1: (fy + rowH) / dpr, mark: k });
  }
}

/** A marker's flag under a point of the canvas (CSS pixels), if any. */
const flagAt = (x, y) => player.flags?.find((f) => x >= f.x0 && x <= f.x1 && y >= f.y0 && y <= f.y1)?.mark;

function playMarker(k) {
  const p = player;
  if (k.t1 != null) {
    p.region = { start: k.t0, end: k.t1 };
    showRegion();
  } else if (p.region && (k.t0 < p.region.start || k.t0 >= p.region.end)) {
    p.region = null;
    showRegion();
  }
  playAudio(k.t0);
}

/** The selection's line in the audio bar: where it is, how long, Export and ×. */
function showRegion() {
  const p = player;
  const el = p.el && $('.wave-sel', p.el);
  if (!el) return;
  el.hidden = !p.region;
  if (!p.region) return;
  const { start, end } = p.region;
  const frames = Math.round((end - start) * p.buffer.sampleRate);
  $('.sel-label', el).textContent = `Selection ${fmtTime(start)} – ${fmtTime(end)} (${fmtTime(end - start)}, ${frames.toLocaleString()} samples)`;
}

/** Sequential scale for the spectrogram: one ramp in lightness from the background colour through
 *  the theme's accent to its text colour, so it follows the theme. 256 entries, [r, g, b]. */
function specRamp() {
  const css = getComputedStyle(document.documentElement);
  const rgb = (v) => {
    const t = css.getPropertyValue(v).trim();
    const n = parseInt(t.slice(1), 16);
    return t.length === 4 ? [17 * ((n >> 8) & 15), 17 * ((n >> 4) & 15), 17 * (n & 15)] : [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  };
  const stops = [rgb('--bg'), rgb('--accent'), rgb('--text')];
  const key = stops.join();
  if (specRamp.cache?.key === key) return specRamp.cache.ramp;
  const ramp = [];
  for (let i = 0; i < 256; i++) {
    // Most of the range goes to the climb to the accent, where hum and noise live.
    const f = i / 255, seg = f < 0.7 ? 0 : 1, u = seg ? (f - 0.7) / 0.3 : f / 0.7;
    ramp.push([0, 1, 2].map((ch) => Math.round(stops[seg][ch] + (stops[seg + 1][ch] - stops[seg][ch]) * u)));
  }
  specRamp.cache = { key, ramp };
  return ramp;
}

const SPEC_MIN_HZ = 20;

function drawSpectrogram(g, w, h, dpr, view, color) {
  const p = player;
  const key = `${w}x${h}:${view.start}:${view.end}:${specRamp().length && specRamp.cache.key}`;
  if (p.spec?.key !== key && p.specWant !== key) {
    p.specWant = key;
    clearTimeout(p.specTimer);
    const path = p.path, { start, end } = view;
    // While zooming, wait for the wheel to settle; the old picture stands in meanwhile.
    p.specTimer = setTimeout(async () => {
      try {
        const bytes = new Uint8Array(await invoke('audio_spectrogram', { path, start, end, columns: w, rows: h }));
        if (p.path !== path || p.specWant !== key) return;
        const img = new ImageData(w, h), ramp = specRamp(), d = img.data;
        for (let i = 0, j = 0; i < bytes.length; i++, j += 4) {
          const c = ramp[bytes[i]];
          d[j] = c[0];
          d[j + 1] = c[1];
          d[j + 2] = c[2];
          d[j + 3] = 255;
        }
        const c = document.createElement('canvas');
        Object.assign(c, { width: w, height: h });
        c.getContext('2d').putImageData(img, 0, 0);
        p.spec = { key, canvas: c };
        p.specError = null;
      } catch (err) {
        if (p.path !== path || p.specWant !== key) return;
        p.specError = String(err?.message || err);
      }
      drawWave();
    }, p.spec ? 80 : 0);
  }
  if (p.spec) g.drawImage(p.spec.canvas, 0, 0, w, h);
  else {
    g.fillStyle = color('--muted');
    g.font = `${12 * dpr}px ${getComputedStyle(document.body).fontFamily}`;
    g.textBaseline = 'middle';
    const msg = p.specError === 'too long' ? 'Too long for a spectrogram (over about 45 minutes at 48 kHz)'
      : p.specError && p.specError !== 'not ready' ? `No spectrogram: ${p.specError}` : 'Spectrogram after the analysis…';
    g.fillText(msg, 12 * dpr, h / 2);
  }
  // Frequency guides on the left: a short tick and the frequency, on the panel colour.
  const nyq = p.buffer.sampleRate / 2;
  const Y = (f) => h - (Math.log(f / SPEC_MIN_HZ) / Math.log(nyq / SPEC_MIN_HZ)) * h;
  g.font = `${10 * dpr}px ${getComputedStyle(document.body).fontFamily}`;
  g.textBaseline = 'middle';
  for (const f of [50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000]) {
    if (f >= nyq * 0.97) continue;
    const y = Math.round(Y(f));
    const text = f >= 1000 ? `${f / 1000}k` : `${f}`;
    const tw = g.measureText(text).width;
    g.fillStyle = color('--bg-pane');
    g.globalAlpha = 0.7;
    g.fillRect(0, y - 6 * dpr, tw + 12 * dpr, 12 * dpr);
    g.globalAlpha = 1;
    g.fillStyle = color('--text');
    g.fillRect(0, y, 4 * dpr, dpr);
    g.fillText(text, 6 * dpr, y);
  }
}

/** The frequency at a height of the canvas in the spectrogram (0 = top). */
function specFreq(fy) {
  const nyq = player.buffer.sampleRate / 2;
  return SPEC_MIN_HZ * (nyq / SPEC_MIN_HZ) ** (1 - fy);
}
const fmtHz = (f) => (f >= 1000 ? `${(f / 1000).toFixed(f >= 10000 ? 1 : 2)} kHz` : `${Math.round(f)} Hz`);

/** Writes the selection as a new WAV file: the decoded samples, at the file's rate, in its bit
 *  depth for 16/24-bit sources and as 32-bit float otherwise (lossy and float sources). */
async function exportRegion() {
  const p = player;
  if (!p.region || !p.buffer) return;
  const b = p.buffer, rate = b.sampleRate;
  const m = p.meta || {};
  const format = !/float/.test(m.codec) && m.lossless && m.bitDepth === 16 ? 'int16'
    : !/float/.test(m.codec) && m.lossless && m.bitDepth === 24 ? 'int24' : 'float32';
  const name = baseName(p.path);
  const stem = name.replace(/\.[^.]+$/, '');
  const dir = parentOf(p.path);
  const local = !isRemote(dir) && !Object.values(panes).some((pn) => T(pn).archive && p.path.startsWith(`${T(pn).path}/`));
  const suggestion = join(local ? dir : homeDir, `${stem} ${fmtTime(p.region.start).replace(/:/g, '.')}-${fmtTime(p.region.end).replace(/:/g, '.')}.wav`);
  const fmtName = { int16: '16-bit', int24: '24-bit', float32: '32-bit float' }[format];
  const dest = (await ask('Export selection', `Save the selection as a ${fmtName} WAV file at ${fmtRate(rate)}:`, suggestion, suggestion.length - 4))?.trim();
  if (!dest) return;
  const s0 = Math.round(p.region.start * rate), s1 = Math.min(b.length, Math.round(p.region.end * rate));
  const n = s1 - s0, count = b.numberOfChannels;
  const samples = new Float32Array(n * count);
  for (let c = 0; c < count; c++) samples.set(b.getChannelData(c).subarray(s0, s1), c * n);
  const path = resolvePath(dir, dest);
  try {
    await invoke('audio_export_wav', new Uint8Array(samples.buffer), {
      headers: { 'x-rate': String(rate), 'x-channels': String(count), 'x-format': format, 'x-dest': encodeURIComponent(path) },
    });
    toast(`Saved ${baseName(path)} (${fmtTime(n / rate)})`);
    refreshAll();
  } catch (err) { toast(err, true); }
}

/** Faint peaks with a solid RMS core, grey until played, accent once played. */
function drawPeaks(g, lanes, w, laneH, dpr, playX, color) {
  lanes.forEach(({ min, max, rms }, c) => {
    const mid = laneH * c + laneH / 2, amp = laneH / 2 - 2 * dpr;
    for (const [from, to, fill] of [[0, playX, '--accent'], [Math.max(0, playX), w, '--muted']]) {
      g.fillStyle = color(fill);
      for (const core of [false, true]) {
        g.globalAlpha = core ? 1 : 0.4;
        for (let x = Math.max(0, Math.floor(from)); x < Math.min(to, w); x++) {
          const top = mid - (core ? Math.min(rms[x], max[x]) : max[x]) * amp;
          const bottom = mid - (core ? Math.max(-rms[x], min[x]) : min[x]) * amp;
          g.fillRect(x, top, 1, Math.max(dpr, bottom - top));
        }
      }
    }
    g.globalAlpha = 1;
  });
}

/** The zoom label and Fit button, shown only while zoomed in. */
function showZoom() {
  const p = player;
  const el = $('.wave-zoom', p.el);
  if (!el) return;
  const dur = p.buffer?.duration || 0;
  const v = p.view;
  const zoomed = !!(v && v.end - v.start < dur);
  el.hidden = !zoomed;
  if (!zoomed) return;
  const z = dur / (v.end - v.start);
  const text = `${z < 10 ? z.toFixed(1) : Math.round(z).toLocaleString()}× · ${fmtTime(v.start)} – ${fmtTime(v.end)}`;
  const label = $('.zoom-label', el);
  if (label.textContent !== text) label.textContent = text;
}

/** Mouse wheel over the waveform: zoom around the pointer; Shift+wheel or a sideways scroll pans. */
function waveWheel(ev) {
  const p = player;
  if (ev.ctrlKey || !p.buffer) return; // Ctrl+wheel zooms the whole app
  ev.preventDefault();
  const dur = p.buffer.duration;
  const r = ev.currentTarget.getBoundingClientRect();
  const fx = Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width));
  const { start, end } = p.view || { start: 0, end: dur };
  const span = end - start;
  const unit = ev.deltaMode === 1 ? 40 : ev.deltaMode === 2 ? 800 : 1;
  let next;
  if (ev.shiftKey || Math.abs(ev.deltaX) > Math.abs(ev.deltaY)) {
    const d = ((ev.deltaX || ev.deltaY) * unit / r.width) * span;
    next = { start: start + d, span };
  } else {
    // Down to 32 samples across the view; one wheel notch zooms by about 1.25×.
    const min = Math.min(dur, 32 / p.buffer.sampleRate);
    const s = Math.max(min, Math.min(dur, span * Math.exp(ev.deltaY * unit * 0.0022)));
    next = { start: start + fx * span - fx * s, span: s };
  }
  const st = Math.max(0, Math.min(dur - next.span, next.start));
  p.view = next.span >= dur ? null : { start: st, end: st + next.span };
  drawWave();
}

/** `back`: the number of selected files to offer going back to (the full view of one of them). */
async function showAudio(qp, path, e, back = 0) {
  const p = player;
  releaseAudio();
  p.path = path;
  qp.qviewEl.innerHTML = `<div class="audio">
      <div class="audio-head">${back ? `<button data-a="back" title="Back to all the selected files">← All ${back} files</button>` : ''}<b>${esc(e.name)}</b><span class="audio-info">Loading…</span></div>
      <canvas class="wave"></canvas>
      <div class="audio-bar">
        <button data-a="play" title="Play / pause (Ctrl+P)">▶ Play</button>
        <button data-a="loop" title="Loop (Ctrl+Shift+P)">⟲ Loop</button>
        <button data-a="spec" title="Show frequency over time instead of the waveform">Spectrogram</button>
        <label class="check" title="Start playing when the cursor moves to an audio file"><input type="checkbox" data-a="auto"${settings.audioAutoplay ? ' checked' : ''}> Auto-play</label>
        <span class="wave-zoom" hidden><span class="zoom-label"></span><button data-a="fit" title="Show the whole file">Fit</button></span>
        <span class="grow"></span><span class="wave-hover"></span><span class="audio-time"></span>
      </div>
      <div class="wave-sel" hidden><span class="sel-label"></span>
        <button data-a="export" title="Save the selection as a new WAV file">Export…</button>
        <button data-a="unsel" title="Clear the selection">Clear</button></div>
      <canvas class="analyzer" title=""></canvas>
      <div class="hint">Click to play from there, drag to select a part (Play and Loop then keep to it), Shift+click moves the nearer edge.
        Click a marker's flag to play it. The mouse wheel zooms, Shift+wheel scrolls. Space or Ctrl+P plays or pauses, Ctrl+Shift+P toggles loop.</div>
      <div class="audio-meta"></div>
    </div>`;
  p.el = $('.audio', qp.qviewEl);
  wireAnalyzer(p.el);
  settleAnalyzer();
  $('[data-a=back]', p.el)?.addEventListener('click', () => {
    audioFocus = null;
    focusPanels();
    updateQuickView();
  });
  p.el.addEventListener('mousedown', (ev) => { if (ev.target.closest('button, canvas')) ev.preventDefault(); });
  $('[data-a=play]', p.el).addEventListener('click', toggleAudioPlay);
  $('[data-a=loop]', p.el).addEventListener('click', toggleAudioLoop);
  $('[data-a=auto]', p.el).addEventListener('change', (ev) => { settings.audioAutoplay = ev.target.checked; saveState(); focusPanels(); });
  const canvas = $('canvas', p.el);
  const timeAt = (clientX) => {
    const r = canvas.getBoundingClientRect();
    const { start, end } = p.view || { start: 0, end: p.buffer.duration };
    return start + Math.max(0, Math.min(1, (clientX - r.left) / r.width)) * (end - start);
  };
  canvas.addEventListener('mousedown', (ev) => {
    if (ev.button !== 0 || !p.buffer) return;
    const rect = canvas.getBoundingClientRect();
    const flag = flagAt(ev.clientX - rect.left, ev.clientY - rect.top);
    if (flag) return playMarker(flag);
    const t0 = timeAt(ev.clientX);
    let dragging = false;
    const move = (e2) => {
      if (!dragging && Math.abs(e2.clientX - ev.clientX) < 4) return;
      dragging = true;
      const t1 = timeAt(e2.clientX);
      p.region = { start: Math.min(t0, t1), end: Math.max(t0, t1) };
      showRegion();
      drawWave();
    };
    const up = () => {
      removeEventListener('mousemove', move);
      removeEventListener('mouseup', up);
      if (dragging) {
        if (p.region.end - p.region.start < 0.001) p.region = null;
        showRegion();
        return p.region ? playAudio(p.region.start) : drawWave();
      }
      const r = p.region;
      if (r && ev.shiftKey) {
        // Shift+click moves the nearer edge of the selection to here.
        if (Math.abs(t0 - r.start) < Math.abs(t0 - r.end)) r.start = Math.min(t0, r.end - 0.001);
        else r.end = Math.max(t0, r.start + 0.001);
        showRegion();
        return playAudio(r.start);
      }
      if (!ev.shiftKey && r && (t0 < r.start || t0 > r.end)) {
        p.region = null;
        showRegion();
      } else if (ev.shiftKey && !r) {
        // Shift+click with no selection selects from the playhead to here.
        const pos = audioPosition();
        p.region = { start: Math.min(pos, t0), end: Math.max(pos, t0) };
        showRegion();
        return playAudio(p.region.start);
      }
      playAudio(t0);
    };
    addEventListener('mousemove', move);
    addEventListener('mouseup', up);
  });
  // Where the pointer is: the time, and in the spectrogram the frequency too.
  canvas.addEventListener('mousemove', (ev) => {
    if (!p.buffer) return;
    const r = canvas.getBoundingClientRect();
    const flag = flagAt(ev.clientX - r.left, ev.clientY - r.top);
    canvas.style.cursor = flag ? 'pointer' : '';
    const t = timeAt(ev.clientX);
    const text = flag ? `${flag.label}: ${fmtTime(flag.t0)}${flag.t1 != null ? ` – ${fmtTime(flag.t1)}` : ''}`
      : settings.audioSpectrogram ? `${fmtTime(t)} · ${fmtHz(specFreq((ev.clientY - r.top) / r.height))}` : fmtTime(t);
    const el = $('.wave-hover', p.el);
    if (el.textContent !== text) el.textContent = text;
  });
  canvas.addEventListener('mouseleave', () => { $('.wave-hover', p.el).textContent = ''; });
  $('[data-a=spec]', p.el).addEventListener('click', () => {
    settings.audioSpectrogram = !settings.audioSpectrogram;
    saveState();
    focusPanels();
    drawWave();
  });
  $('[data-a=export]', p.el).addEventListener('click', exportRegion);
  $('[data-a=unsel]', p.el).addEventListener('click', () => {
    const playing = p.playing, pos = audioPosition();
    p.region = null;
    showRegion();
    focusPanels();
    if (playing) playAudio(pos);
    else drawWave();
  });
  $('canvas', p.el).addEventListener('wheel', waveWheel, { passive: false });
  // The canvas takes the room the info below leaves, which changes when the levels arrive.
  player.resize?.disconnect();
  player.resize = new ResizeObserver(() => drawWave());
  player.resize.observe($('canvas', p.el));
  $('[data-a=fit]', p.el).addEventListener('click', () => { p.view = null; focusPanels(); drawWave(); });
  drawWave();
  const head = $('.audio-info', p.el);
  // Stale once this view is gone (another file, or the same one shown afresh). Not on qvSeq:
  // a refresh that keeps this file bumps it without reloading, and the waveform never drew.
  const view = p.el;
  const stale = () => p.el !== view || p.path !== path;
  let decoded;
  const bufferReady = new Promise((resolve) => { decoded = resolve; });
  analyseAudio(e, path, bufferReady);
  const [meta, bytes] = await Promise.all([
    invoke('audio_info', { path }).catch(() => null),
    fetch(`audio://localhost/${encodeURIComponent(path)}`).then(async (res) => (res.ok ? res.arrayBuffer() : Promise.reject(new Error(await res.text())))).catch((err) => err),
  ]);
  if (stale()) return;
  p.meta = meta;
  head.textContent = meta ? audioSummary(meta, e.size) : '';
  renderAudioMeta(e);
  try {
    if (bytes instanceof Error) throw bytes;
    p.ctx ??= new AudioContext();
    p.buffer = await decodeNative(bytes, meta);
    decoded(p.buffer);
    if (stale()) return;
    if (!meta) head.textContent = audioSummary({ sampleRate: p.buffer.sampleRate, channels: p.buffer.numberOfChannels, durationMs: p.buffer.duration * 1000 }, e.size);
    drawWave();
    // Coming from the stacked view while that file played: carry on from the same spot.
    const resume = audioResume?.path === path ? audioResume : null;
    audioResume = null;
    if (resume) playAudio(resume.at);
    else if (settings.audioAutoplay) playAudio(0);
  } catch (err) {
    decoded(null);
    if (!stale()) head.textContent = `${head.textContent ? `${head.textContent} · ` : ''}can't play this file: ${err?.message || err}`;
  }
}

// Several selected audio files: one waveform each, stacked, and one plays at a time through
// `player`. Each row keeps a small overview of its peaks; decoded audio is kept for playback
// while it fits in MULTI_KEEP samples, otherwise decoded again when the row is played.

const MULTI_MAX = 50;
const MULTI_COLS = 2048;
const MULTI_KEEP = 64 << 20;
const multi = { key: '', el: null, rows: [], current: null, src: null, kept: 0 };

/** The selected audio files in a panel, in list order. */
function selectedAudio(pane) {
  const tab = T(pane);
  return tab.selected.size > 1 ? tab.entries.filter((e) => tab.selected.has(e.name) && isAudio(e)) : [];
}

function showMultiAudio(qp, src, entries, cursorPath) {
  const base = T(src).path;
  const shownEntries = entries.slice(0, MULTI_MAX);
  const key = `${base}\n${shownEntries.map((e) => e.name).join('\n')}`;
  qp.statusEl.textContent = `Quick view: ${entries.length} audio files selected in ${base}`;
  if (multi.key === key && qp.qviewEl.contains(multi.el)) return setMultiCurrent(cursorPath);
  releaseAudio();
  qp.qviewEl.innerHTML = `<div class="audio audio-multi">
      <div class="audio-bar">
        <b>${entries.length} audio files</b>
        <button data-a="loop" title="Loop (Ctrl+Shift+P)">⟲ Loop</button>
        <label class="check" title="Start playing when the cursor moves to one of these files"><input type="checkbox" data-a="auto"${settings.audioAutoplay ? ' checked' : ''}> Auto-play</label>
        <span class="grow"></span>
      </div>
      <canvas class="analyzer"></canvas>
      <div class="audio-rows">${shownEntries.map((e, i) => `<div class="audio-row" data-i="${i}">
          <div class="audio-row-head"><button data-a="play" data-short="1" title="Play / pause">▶</button><b title="${esc(e.name)}">${esc(e.name)}</b>
            <span class="grow"></span><span class="audio-time"></span></div>
          <canvas class="wave" title="Click to play from here"></canvas>
          <div class="audio-facts">Loading…</div>
        </div>`).join('')}</div>
      <div class="hint">${entries.length > MULTI_MAX ? `Showing the first ${MULTI_MAX}. ` : ''}One file plays at a time: click a waveform to play it from there,
        double-click a file for its full view.
        Space or Ctrl+P plays the file under the cursor or pauses, Ctrl+Shift+P toggles loop; Insert selects.</div>
    </div>`;
  const el = $('.audio-multi', qp.qviewEl);
  wireAnalyzer(el);
  Object.assign(multi, { key, el, src, current: null, kept: 0 });
  // A new view starts from silence: whatever the analyser still holds falls away.
  settleAnalyzer();
  multi.rows = shownEntries.map((e, i) => ({ path: join(base, e.name), entry: e, el: $(`.audio-row[data-i="${i}"]`, el), lanes: null, duration: 0, buffer: null, meta: null }));
  $('[data-a=loop]', el).classList.toggle('on', settings.audioLoop);
  el.addEventListener('mousedown', (ev) => { if (ev.target.closest('button, canvas')) ev.preventDefault(); });
  $('[data-a=loop]', el).addEventListener('click', toggleAudioLoop);
  $('[data-a=auto]', el).addEventListener('change', (ev) => { settings.audioAutoplay = ev.target.checked; saveState(); focusPanels(); });
  for (const row of multi.rows) {
    $('[data-a=play]', row.el).addEventListener('click', () => {
      cursorTo(row);
      if (row.path === player.path) toggleAudioPlay(); else playRow(row);
    });
    $('canvas', row.el).addEventListener('click', (ev) => {
      if (!row.duration) return;
      const r = ev.currentTarget.getBoundingClientRect();
      cursorTo(row);
      playRow(row, Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width)) * row.duration);
    });
  }
  // Double-click a file for its full view: markers, selection, spectrogram and all the details.
  el.addEventListener('dblclick', (ev) => {
    const rowEl = ev.target.closest('.audio-row');
    if (!rowEl || ev.target.closest('button')) return;
    openFullView(multi.rows[+rowEl.dataset.i]);
  });
  setMultiCurrent(cursorPath);
  redrawAudio();
  loadRows(key);
}

/** Shows one of the selected files in the full single-file view, keeping the selection. */
function openFullView(row) {
  const src = multi.src, base = T(src).path;
  const several = selectedAudio(src);
  audioFocus = { key: `${base}\n${several.map((x) => x.name).join('\n')}`, path: row.path };
  audioResume = player.playing && player.path === row.path ? { path: row.path, at: audioPosition() } : null;
  cursorTo(row);
  updateQuickView();
}

/** Moves the source panel's cursor to a row's file, so Ctrl+P and the highlight follow clicks. */
function cursorTo(row) {
  const tab = T(multi.src);
  const i = tab.entries.indexOf(row.entry);
  if (i >= 0 && i !== tab.cursor) setCursor(multi.src, i);
}

/** Highlights the row under the panel cursor and, with Auto-play, plays it. */
function setMultiCurrent(path) {
  const row = multi.rows.find((r) => r.path === path);
  if (multi.current === (row?.path ?? null)) return;
  multi.current = row?.path ?? null;
  for (const r of multi.rows) r.el.classList.toggle('cur', r === row);
  if (!row) return;
  row.el.scrollIntoView({ block: 'nearest' });
  if (settings.audioAutoplay && row.path !== player.path) playRow(row, 0);
}

/** Measures the rows two at a time; stops when the view is replaced. Audio is decoded in the
 *  page only to play a row (or when Rust can't decode the format). */
async function loadRows(key) {
  const epoch = nextEpoch('multi');
  let next = 0;
  const worker = async () => {
    while (multi.key === key && next < multi.rows.length) {
      const row = multi.rows[next++];
      const info = $('.audio-facts', row.el);
      try {
        const metaReady = invoke('audio_info', { path: row.path }).catch(() => null);
        let decoded = null;
        const lv = await audioLevels(row.path, {
          full: false, columns: MULTI_COLS, group: 'multi', epoch,
          buffer: async () => (decoded = (await decodeRow(row))[1]),
          bits: async () => bitsOf(await metaReady),
        });
        const meta = await metaReady;
        if (multi.key !== key) return;
        Object.assign(row, { duration: lv.frames / lv.sampleRate, frames: lv.frames, lanes: lv.overview, loudness: lv.loudness });
        row.meta = meta || { sampleRate: lv.sampleRate, channels: lv.channelCount, durationMs: row.duration * 1000 };
        if (decoded) keepBuffer(row, decoded);
        renderFacts(row);
        drawRow(row);
      } catch (err) {
        if (multi.key === key) info.textContent = `can't play this file: ${err?.message || err}`;
      }
    }
  };
  await Promise.all([worker(), worker()]);
}

/** Keeps a row's decoded audio for playing it again, while it fits in MULTI_KEEP samples. */
function keepBuffer(row, buffer) {
  const size = buffer.length * buffer.numberOfChannels;
  if (!row.buffer && multi.kept + size <= MULTI_KEEP) {
    row.buffer = buffer;
    multi.kept += size;
  }
}

function renderFacts(row) {
  $('.audio-facts', row.el).innerHTML = rowFacts(row).map(([label, value, cls]) => `<span${cls ? ` class="${cls}"` : ''}><i>${esc(label)}</i> ${esc(value)}</span>`).join('');
}

/** The basics shown under each waveform: format, rate, depth, channels, length, size, peak,
 *  loudness, and tempo, key and loop type when the file carries them. */
function rowFacts(row) {
  const m = row.meta;
  const L = row.loudness;
  const tag = (group, label) => m.rows?.find(([g, l]) => g === group && l === label)?.[2];
  const peak = db(Math.max(...row.lanes.map(({ min, max }) => Math.max(...max, -Math.min(...min)))));
  const frames = m.frames || row.frames;
  return [
    ['Format', m.codec && m.codec !== m.container ? `${m.container} ${m.codec}` : m.container],
    ['Rate', m.sampleRate && fmtRate(m.sampleRate)],
    ['Depth', fmtBits(m)],
    ['Bitrate', !m.bitDepth && m.bitrate && `${m.bitrate.toLocaleString()} kbps`],
    ['Channels', m.channels && fmtChannels(m.channels)],
    ['Length', `${fmtTime(row.duration)} · ${frames.toLocaleString()} samples`],
    ['Size', fmtSize(row.entry.size)],
    ['Peak', fmtDb(peak, 'dBFS'), peak > -0.1 ? 'warn' : ''],
    ['Loudness', !('loudness' in row) ? 'measuring…' : L === undefined ? '' : !L ? 'too short (under 0.4 s)' : L.integrated == null ? 'below −70 LUFS' : fmtDb(L.integrated, 'LUFS')],
    ['Tempo', tag('ACID', 'Tempo')],
    ['Key', tag('ACID', 'Root note') || tag('Sampler', 'Root note')],
    ['Type', tag('ACID', 'Type')],
  ].filter(([, v]) => v);
}

async function decodeRow(row) {
  const [meta, bytes] = await Promise.all([
    invoke('audio_info', { path: row.path }).catch(() => null),
    fetch(`audio://localhost/${encodeURIComponent(row.path)}`).then(async (res) => (res.ok ? res.arrayBuffer() : Promise.reject(new Error(await res.text())))),
  ]);
  return [meta, await decodeNative(bytes, meta)];
}

/** Makes `row` the player's file (stopping whatever played) and plays it from `from` seconds. */
async function playRow(row, from = 0) {
  if (row.path !== player.path) {
    let buffer = row.buffer;
    if (!buffer) {
      if (!row.duration) return; // still loading, or unplayable
      const key = multi.key;
      buffer = (await decodeRow(row).catch(() => []))[1];
      if (!buffer || multi.key !== key) return;
      keepBuffer(row, buffer);
    }
    const prev = multi.rows.find((r) => r.path === player.path);
    stopAudio(false);
    Object.assign(player, { path: row.path, el: row.el, buffer, peaks: null, view: null, offset: 0, meta: row.meta, analysis: null });
    if (prev) drawRow(prev);
  }
  playAudio(from);
}

/** A row that isn't playing: its overview peaks, stretched or squeezed to the canvas. */
function drawRow(row) {
  if (row.el === player.el) return drawWave();
  if (!row.el.isConnected) return;
  const canvas = $('canvas', row.el);
  const dpr = devicePixelRatio || 1;
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr)), h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) Object.assign(canvas, { width: w, height: h });
  const g = canvas.getContext('2d');
  g.clearRect(0, 0, w, h);
  const play = $('[data-a=play]', row.el);
  if (play.textContent !== '▶') play.textContent = '▶';
  row.el.classList.remove('playing');
  $('.audio-time', row.el).textContent = row.duration ? fmtTime(row.duration) : '';
  if (!row.lanes) return;
  const css = getComputedStyle(document.documentElement);
  const lanes = row.lanes.map(({ min, max, rms }) => {
    const n = min.length;
    const out = { min: new Float32Array(w), max: new Float32Array(w), rms: new Float32Array(w) };
    for (let x = 0; x < w; x++) {
      let lo = 0, hi = 0, r = 0;
      for (let i = Math.floor((x * n) / w), end = Math.max(i + 1, Math.floor(((x + 1) * n) / w)); i < end; i++) {
        lo = Math.min(lo, min[i]);
        hi = Math.max(hi, max[i]);
        r = Math.max(r, rms[i]);
      }
      out.min[x] = lo;
      out.max[x] = hi;
      out.rms[x] = r;
    }
    return out;
  });
  drawPeaks(g, lanes, w, h / lanes.length, dpr, 0, (v) => css.getPropertyValue(v).trim());
}

/** Redraws the quick view's waveforms after a resize, zoom or theme change. */
function redrawAudio() {
  drawWave();
  for (const row of multi.rows) if (row.el !== player.el) drawRow(row);
}

/** Decodes at the file's own sample rate (an AudioContext would resample to the sound card's),
 *  so the analysis and sample counts are exact. Playback resamples on the fly. */
async function decodeNative(bytes, meta) {
  const rate = meta?.sampleRate;
  if (rate >= 3000 && rate <= 768000) {
    try {
      return await new OfflineAudioContext(meta.channels || 2, 1, rate).decodeAudioData(bytes.slice(0));
    } catch { /* fall back to the playback context */ }
  }
  return player.ctx.decodeAudioData(bytes);
}

const db = (x) => (x > 0 ? 20 * Math.log10(x) : -Infinity);
const fmtRate = (hz) => `${(hz / 1000).toLocaleString(undefined, { maximumFractionDigits: 3 })} kHz`;
const fmtChannels = (n) => (n === 1 ? 'mono' : n === 2 ? 'stereo' : `${n} channels`);
const fmtBits = (m) => (m.bitDepth ? (/float/.test(m.codec) ? `${m.bitDepth}-bit float` : `${m.bitDepth}-bit`) : '');
const fmtDb = (v, unit) => {
  if (v == null) return '—';
  if (v === -Infinity) return `−∞ ${unit}`;
  const r = Math.round(v * 10) / 10;
  return `${r > 0 ? '+' : r < 0 ? '−' : ''}${Math.abs(r).toFixed(1)} ${unit}`.trim();
};

function audioSummary(m, size) {
  return [m.container && m.codec && m.codec !== m.container ? `${m.container} ${m.codec}` : m.container, m.sampleRate && fmtRate(m.sampleRate), fmtBits(m),
    m.bitDepth ? '' : m.bitrate && `${m.bitrate} kbps`, m.channels && fmtChannels(m.channels), fmtTime((m.durationMs || 0) / 1000), fmtSize(size)]
    .filter(Boolean).join(' · ');
}

/** Analyses started later supersede earlier ones of the same view ('single' or 'multi'). */
const audioEpoch = { single: 0, multi: 0 };
const nextEpoch = (group) => ++audioEpoch[group];
const bitsOf = (meta) => (/float/.test(meta?.codec) ? 0 : meta?.bitDepth || 0);

/** Decodes and measures a file in Rust. Formats it can't decode (Opus) are measured from the
 *  audio the page decodes instead: `buffer` and `bits` are called only then. */
async function audioLevels(path, { full, columns = 0, group, epoch, buffer, bits }) {
  try {
    return await invoke('audio_levels', { path, full, columns, group, epoch });
  } catch (err) {
    if (epoch !== audioEpoch[group]) throw err;
    const b = await buffer();
    if (!b || epoch !== audioEpoch[group]) throw err;
    const n = b.length, count = b.numberOfChannels;
    const samples = new Float32Array(n * count);
    for (let c = 0; c < count; c++) samples.set(b.getChannelData(c), c * n);
    const headers = {
      'x-rate': b.sampleRate, 'x-channels': count, 'x-bits': await bits(), 'x-full': +full, 'x-columns': columns,
      'x-multi': +(group === 'multi'), 'x-epoch': epoch,
      ...(group === 'single' ? { 'x-path': encodeURIComponent(path) } : {}),
    };
    return invoke('audio_levels_pcm', new Uint8Array(samples.buffer), { headers: Object.fromEntries(Object.entries(headers).map(([k, v]) => [k, String(v)])) });
  }
}

/** The single-file view's level analysis; a newer file cancels an older one. */
async function analyseAudio(e, path, bufferReady) {
  const p = player;
  const epoch = nextEpoch('single');
  const current = () => p.path === path && epoch === audioEpoch.single;
  try {
    const lv = await audioLevels(path, { full: true, group: 'single', epoch, buffer: () => bufferReady, bits: () => bitsOf(p.meta) });
    if (!current()) return;
    p.analysis = { ...lv.analysis, loudness: lv.loudness };
  } catch (err) {
    if (!current()) return;
    p.analysis = { error: String(err?.message || err) };
  }
  renderAudioMeta(e);
  // The spectrogram waits for the analysis, which leaves the samples for it in Rust.
  p.specWant = null;
  if (settings.audioSpectrogram) drawWave();
}

/** The info panel under the waveform: format, levels, then whatever the file carries (tags,
 *  ACID, sampler, Broadcast WAV). Levels show "measuring…" until the analysis is done. */
function renderAudioMeta(e) {
  const p = player;
  const el = p.el && $('.audio-meta', p.el);
  if (!el) return;
  const m = p.meta || {};
  const a = p.analysis;
  const groups = new Map();
  const add = (group, label, value, cls = '') => {
    if (value == null || value === '' || value === false) return;
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push([label, value, cls]);
  };
  add('Format', 'Format', m.codec && m.codec !== m.container ? `${m.container} · ${m.codec}` : m.container);
  add('Format', 'Sample rate', m.sampleRate && fmtRate(m.sampleRate));
  add('Format', 'Bit depth', fmtBits(m) && `${fmtBits(m)}${a?.effectiveBits ? ` (only ${a.effectiveBits}-bit content)` : ''}`, a?.effectiveBits ? 'warn' : '');
  add('Format', 'Channels', m.channels && fmtChannels(m.channels).replace(/^./, (c) => c.toUpperCase()));
  add('Format', 'Length', m.durationMs != null && `${fmtTime(m.durationMs / 1000)}${m.frames ? ` · ${m.frames.toLocaleString()} samples` : ''}`);
  add('Format', 'Bitrate', m.bitrate && `${m.bitrate.toLocaleString()} kbps${m.lossless ? ' · lossless' : ''}`);
  add('Format', 'Size', `${fmtSize(e.size)} (${e.size.toLocaleString()} bytes)`);
  for (const [group, label, value] of m.rows || []) add(group, label, value);

  if (!a) add('Levels', 'Analysis', 'measuring…');
  else if (a.error) add('Levels', 'Analysis', `can't measure this file: ${a.error}`);
  else {
    const ch = a.channels;
    const perCh = (f, unit) => (ch.length === 2 ? `L ${fmtDb(f(ch[0]), unit)} · R ${fmtDb(f(ch[1]), unit)}` : fmtDb(Math.max(...ch.map(f)), unit));
    const peak = Math.max(...ch.map((c) => c.peak));
    const tp = db(a.truePeak);
    add('Levels', 'Sample peak', perCh((c) => db(c.peak), 'dBFS'), db(peak) > -0.1 ? 'warn' : '');
    add('Levels', 'True peak', fmtDb(tp, 'dBTP'), tp > 0 ? 'bad' : tp > -1 ? 'warn' : '');
    add('Levels', 'RMS', perCh((c) => db(c.rms), 'dBFS'));
    const L = a.loudness;
    if (L) {
      add('Levels', 'Loudness', L.integrated == null ? 'below −70 LUFS' : `${fmtDb(L.integrated, 'LUFS')} integrated`);
      const lufs = (v) => (v < -70 ? 'below −70 LUFS' : fmtDb(v, 'LUFS'));
      add('Levels', 'Short-term max', L.shortTermMax != null && lufs(L.shortTermMax));
      add('Levels', 'Momentary max', L.momentaryMax != null && lufs(L.momentaryMax));
      add('Levels', 'Loudness range', L.range != null && `${L.range.toFixed(1)} LU`);
    } else {
      add('Levels', 'Loudness', 'too short to measure (under 0.4 s)');
    }
    const rms = Math.max(...ch.map((c) => c.rms));
    add('Levels', 'Crest factor', rms > 0 && `${(db(peak) - db(rms)).toFixed(1)} dB`);
    const dc = Math.max(...ch.map((c) => Math.abs(c.dc)));
    const pct = (c) => `${(c.dc * 100).toFixed(2)} %`;
    add('Levels', 'DC offset', dc < 0.001 ? 'none' : ch.length === 2 ? `L ${pct(ch[0])} · R ${pct(ch[1])}` : pct(ch[0]), dc >= 0.01 ? 'warn' : '');
    const clips = ch.reduce((s, c) => s + c.clips, 0);
    add('Levels', 'Clipping', clips ? `${clips.toLocaleString()} clipped run${clips > 1 ? 's' : ''} (3+ samples at full scale)` : 'none', clips ? 'bad' : '');
    const overs = ch.reduce((s, c) => s + c.overs, 0);
    if (overs) add('Levels', 'Over 0 dBFS', `${overs.toLocaleString()} samples (float; clips when converted to fixed point)`, 'bad');
    if (a.stereo) {
      const s = a.stereo;
      add('Levels', 'Stereo', s.identical ? 'L and R identical (mono content)'
        : `correlation ${s.correlation >= 0 ? '+' : '−'}${Math.abs(s.correlation).toFixed(2)}${Math.abs(s.balance) >= 0.1 ? `, ${s.balance > 0 ? 'left' : 'right'} ${Math.abs(s.balance).toFixed(1)} dB louder` : ''}`,
      s.identical || s.correlation < 0 ? 'warn' : '');
    }
    const ms = (t) => (t < 1 ? `${Math.round(t * 1000)} ms` : `${t.toFixed(2)} s`);
    if (a.silent) add('Levels', 'Silence', 'the whole file is below −60 dBFS', 'warn');
    else if (a.lead >= 0.001 || a.tail >= 0.001) add('Levels', 'Silence', [a.lead >= 0.001 && `${ms(a.lead)} at the start`, a.tail >= 0.001 && `${ms(a.tail)} at the end`].filter(Boolean).join(', '));
  }
  el.innerHTML = [...groups].map(([group, rows]) => `<section><h4>${esc(group)}</h4><dl>${rows
    .map(([l, v, cls]) => `<dt>${esc(l)}</dt><dd${cls ? ` class="${cls}"` : ''}>${esc(String(v))}</dd>`).join('')}</dl></section>`).join('');
}

// ── find files (Alt+F7) ────────────────────────────────────────────────────

let search = null;

listen('search-result', ({ payload: b }) => search?.onBatch(b));
listen('search-done', ({ payload: d }) => search?.onDone(d));

function searchDialog() {
  if (notOnServer('Find files')) return;
  const root = T().path;
  let hits = [];
  let cur = -1;
  let running = null;
  const pending = [];

  modal({
    title: 'Find files',
    wide: true,
    body: `<div class="grid4">
        <label>Search in<input name="root" value="${esc(root)}"></label>
        <label>File name(s) — *.rs;*.toml<input name="pattern" value="${esc(settings.search)}"></label>
        <label>Containing text<input name="content"></label>
        <div><label class="check"><input type="checkbox" name="caseSensitive"> Case sensitive</label>
             <label class="check"><input type="checkbox" name="hidden"> Include hidden</label></div>
      </div>
      <div class="results"><table><thead><tr><th>Path</th><th>Size</th><th>Modified</th></tr></thead><tbody></tbody></table></div>
      <div class="hint status-line">Enter starts the search · ↑↓ choose · Enter go to file · F3 view · Esc stop/close</div>`,
    buttons: [
      { label: 'Start', action: (ctx) => start(ctx) },
      { label: 'Stop', action: () => running && invoke('cancel_job', { id: running }) },
      { label: 'View', action: () => viewHit() },
      { label: 'Go to file', action: (ctx) => goto(ctx) },
      { label: 'Results to panel', action: (ctx) => { if (!hits.length) return; ctx.close('panel'); openResults(P(), hits.map((h) => h.path)); } },
      { label: 'Close', value: 'close' },
    ],
    onOpen: (el, ctx) => {
      search = { ctx, onBatch, onDone };
      const input = $('[name=pattern]', el);
      input.focus();
      input.select();
      $('tbody', el).addEventListener('click', (e) => { const tr = e.target.closest('tr'); if (tr) choose(+tr.dataset.i); });
      $('tbody', el).addEventListener('dblclick', () => goto(ctx));
    },
    onKey: (e, ctx) => {
      const inInput = e.target.tagName === 'INPUT';
      if (e.key === 'Enter') { if (inInput && e.target.type !== 'checkbox') start(ctx); else goto(ctx); return true; }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { if (inInput) e.target.blur(); choose(cur + (e.key === 'ArrowDown' ? 1 : -1)); return true; }
      if (e.key === 'F3') { viewHit(); return true; }
      if (e.key === 'Escape' && running) { if (running !== 'pending') invoke('cancel_job', { id: running }).catch(() => {}); return true; }
      return false;
    },
  }).then(() => {
    if (running) invoke('cancel_job', { id: running });
    search = null;
  });

  let starts = 0;
  async function start(ctx) {
    // Enter twice: the first search may not have its id yet, and is dropped when it gets one.
    const mine = ++starts;
    if (running && running !== 'pending') invoke('cancel_job', { id: running }).catch(() => {});
    const f = Object.fromEntries([...ctx.el.querySelectorAll('[name]')].map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value]));
    settings.search = f.pattern;
    saveState();
    hits = [];
    cur = -1;
    $('tbody', ctx.el).innerHTML = '';
    status('Searching…');
    running = 'pending';
    try {
      const id = await invoke('start_search', { root: f.root, pattern: f.pattern, content: f.content, caseSensitive: f.caseSensitive, hidden: f.hidden });
      if (mine !== starts) { invoke('cancel_job', { id }).catch(() => {}); return; }
      running = id;
    } catch (e) {
      if (mine !== starts) return;
      running = null;
      return status(String(e));
    }
    for (const b of pending.splice(0)) if (b.id === running) (b.found !== undefined ? onDone(b) : onBatch(b));
  }
  function onBatch(b) {
    if (running === 'pending') return pending.push(b);
    if (b.id !== running) return;
    const tbody = $('tbody', search.ctx.el);
    // Rows on screen stop at FIND_ROWS (a search of / can find millions); all hits are kept
    // for "Results to panel".
    const room = Math.max(0, FIND_ROWS - hits.length);
    const rows = b.hits.slice(0, room).map((h, k) => `<tr data-i="${hits.length + k}"><td class="path" title="${esc(h.path)}"><bdi>${esc(h.path)}${h.isDir ? '/' : ''}</bdi></td>`
      + `<td>${h.isDir ? '' : fmtSize(h.size)}</td><td>${fmtDate(h.mtime)}</td></tr>`).join('');
    hits.push(...b.hits);
    tbody.insertAdjacentHTML('beforeend', rows);
    if (cur < 0 && hits.length) choose(0);
    if (b.current) status(`Found ${hits.length.toLocaleString()}${shownNote()} · scanned ${b.scanned.toLocaleString()} · ${b.current}`);
  }
  function shownNote() { return hits.length > FIND_ROWS ? ` (the first ${FIND_ROWS.toLocaleString()} shown)` : ''; }
  function onDone(d) {
    if (running === 'pending') return pending.push(d);
    if (d.id !== running) return;
    running = null;
    status(`${d.cancelled ? 'Stopped' : 'Done'} — ${d.found.toLocaleString()} found${shownNote()}`);
  }
  function status(t) { if (search) $('.status-line', search.ctx.el).textContent = t; }
  function choose(i) {
    if (!hits.length) return;
    cur = Math.max(0, Math.min(Math.min(hits.length, FIND_ROWS) - 1, i));
    const tbody = $('tbody', search.ctx.el);
    tbody.querySelector('tr.cur')?.classList.remove('cur');
    const tr = tbody.children[cur];
    tr.classList.add('cur');
    tr.scrollIntoView({ block: 'nearest' });
  }
  async function goto(ctx) {
    const h = hits[cur];
    if (!h) return;
    ctx.close('goto');
    await loadDir(P(), parentOf(h.path), { focus: baseName(h.path) });
  }
  async function viewHit() {
    const h = hits[cur];
    if (!h || h.isDir) return;
    try {
      const p = await invoke('read_preview', { path: h.path, hex: false, highlight: settings.syntaxColors });
      modal({ title: h.path, wide: true, body: `<div class="viewer-body${p.kind === 'image' ? ' image' : ''}">${previewHtml(p)}</div>`, buttons: [{ label: 'Close', value: 'ok', cls: 'primary' }] });
    } catch (e) { toast(e, true); }
  }
}

const FIND_ROWS = 10000;

// ── multi-rename tool (Ctrl+M) ─────────────────────────────────────────────

function renamedName(e, i, o, parent) {
  const d = new Date(e.mtime * 1000);
  const counter = pad(o.start + i * o.step, o.digits);
  // [N] whole name, [N3] 3rd char, [N2-5] chars 2..5, [N2-] from char 2 on.
  const part = (s, a, dash, b) => (a === undefined ? s : dash ? s.slice(+a - 1, b === undefined ? undefined : +b) : s.charAt(+a - 1));
  const expand = (mask) => mask.replace(/\[([NEP])(?:(\d+)(-)?(\d+)?)?\]|\[([CYMDhms])\]/g, (_, k, a, dash, b, t) => {
    if (k) return part(k === 'N' ? e.base : k === 'E' ? e.ext : parent, a, dash, b);
    return { C: counter, Y: d.getFullYear(), M: pad(d.getMonth() + 1), D: pad(d.getDate()), h: pad(d.getHours()), m: pad(d.getMinutes()), s: pad(d.getSeconds()) }[t];
  });
  const name = expand(o.nameMask);
  const ext = expand(o.extMask);
  let full = ext ? `${name}.${ext}` : name;
  if (o.search) {
    if (o.regex) {
      try { full = full.replace(new RegExp(o.search, o.caseSensitive ? 'g' : 'gi'), o.replace); } catch { /* invalid while typing */ }
    } else {
      const re = new RegExp(o.search.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), o.caseSensitive ? 'g' : 'gi');
      full = full.replace(re, () => o.replace);
    }
  }
  if (o.case === 'lower') full = full.toLowerCase();
  else if (o.case === 'upper') full = full.toUpperCase();
  else if (o.case === 'title') full = full.toLowerCase().replace(/(^|[\s_\-.])(\p{L})/gu, (_, s, c) => s + c.toUpperCase());
  return full;
}

function multiRename() {
  if (readOnly(P(), 'Renaming')) return;
  if (T().list) { toast('The multi-rename tool works in a folder, not in a results panel. Press Backspace to show the folder.', true); return; }
  const pane = P();
  const tab = T(pane);
  const ents = targetEntries(pane);
  if (!ents.length) return;
  const parent = baseName(tab.path);
  let plan = [];
  let conflicts = 0;

  modal({
    title: `Multi-rename ${describe(ents)}`,
    wide: true,
    body: `<div class="grid4">
        <label>Name mask<input name="nameMask" value="[N]"></label>
        <label>Extension mask<input name="extMask" value="[E]"></label>
        <label>Search for<input name="search"></label>
        <label>Replace with<input name="replace"></label>
        <label>Case<select name="case"><option value="">Unchanged</option><option value="lower">lower case</option><option value="upper">UPPER CASE</option><option value="title">First Letter Upper</option></select></label>
        <div class="grid2"><label>Counter start<input name="start" type="number" value="1"></label><label>Step<input name="step" type="number" value="1"></label></div>
        <label>Counter digits<input name="digits" type="number" value="1" min="1" max="10"></label>
        <div><label class="check"><input type="checkbox" name="regex"> Regular expressions</label>
             <label class="check"><input type="checkbox" name="caseSensitive"> Case sensitive search</label></div>
      </div>
      <div class="hint">[N] name · [N2-5] characters 2–5 · [N3] 3rd character · [E] extension · [P] parent folder · [C] counter · [Y] [M] [D] [h] [m] [s] modification date/time</div>
      <div class="results"><table><thead><tr><th>Old name</th><th>New name</th></tr></thead><tbody></tbody></table></div>`,
    buttons: [{ label: 'Cancel', value: null }, { label: 'Rename', cls: 'primary', action: (ctx) => (conflicts ? toast('Fix the names marked in red first', true) : ctx.close('go')) }],
    onOpen: (el) => {
      el.addEventListener('input', () => preview(el));
      preview(el);
      $('[name=nameMask]', el).focus();
      $('[name=nameMask]', el).select();
    },
  }).then(async (r) => {
    if (!r) return;
    const errors = [];
    const moves = plan.filter(([from, to]) => from !== to);
    // When a new name is another file's old name (renumbering, swapping), go through
    // temporary names first, so no rename has to wait for the file it would replace.
    const olds = new Set(moves.map(([from]) => from));
    const staged = moves.some(([, to]) => olds.has(to))
      ? moves.map(([from, to], i) => [from, `.qommander-rename-${Date.now()}-${i}`, to]) : moves.map(([from, to]) => [from, null, to]);
    const step = async (from, to, label) => {
      try { await invoke('rename_path', { from: join(tab.path, from), to: join(tab.path, to) }); return true; } catch (e) { errors.push(`${label}: ${e}`); return false; }
    };
    const ready = [];
    for (const [from, tmp, to] of staged) if (!tmp || await step(from, tmp, from)) ready.push([from, tmp, to]);
    for (const [from, tmp, to] of ready) {
      // If the final name can't be taken, put the file back under its old name.
      if (tmp && !(await step(tmp, to, from))) await step(tmp, from, from);
      else if (!tmp) await step(from, to, from);
    }
    tab.selected.clear();
    await refresh(pane);
    if (errors.length) showErrors('Some files could not be renamed', errors);
  });

  function preview(el) {
    const f = Object.fromEntries([...el.querySelectorAll('[name]')].map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value]));
    const o = { ...f, start: +f.start || 0, step: +f.step || 0, digits: Math.max(1, +f.digits || 1) };
    plan = ents.map((e, i) => [e.name, renamedName(e, i, o, parent)]);
    const counts = new Map();
    for (const [, to] of plan) counts.set(to, (counts.get(to) || 0) + 1);
    // A target that is an untouched existing file would also collide.
    const renamed = new Set(plan.filter(([from, to]) => from !== to).map(([from]) => from));
    const existing = new Set(tab.raw.map((e) => e.name).filter((n) => !renamed.has(n)));
    conflicts = 0;
    $('tbody', el).innerHTML = plan.map(([from, to]) => {
      const bad = counts.get(to) > 1 || !to || to.includes('/') || (from !== to && existing.has(to));
      if (bad) conflicts++;
      const cls = bad ? 'err' : from !== to ? 'changed' : '';
      return `<tr><td>${esc(from)}</td><td class="${cls}">${esc(to)}</td></tr>`;
    }).join('');
  }
}

// ── preferences (Ctrl+,) ──────────────────────────────────────────────────

const PREF_SECTIONS = [['appearance', 'Appearance'], ['effects', 'Effects'], ['files', 'File list'], ['colors', 'File colours'], ['transfer', 'Copy & move'], ['programs', 'Programs']];
let prefSection = 'appearance';

function setShowHidden(on) {
  settings.showHidden = !!on;
  updateChrome();
  refreshAll();
}

/** A small panel in the theme's colours, for Preferences → Appearance: the dialog covers the
 *  real panels, so this shows what a theme changes. It uses the page's colours, so it follows the
 *  theme as it changes. */
function themePreview() {
  const row = (cls, icon, name, ext, size, date, style = '') =>
    `<div class="tp-row ${cls}"${style}><span class="tp-name">${icon}<span>${name}</span></span><span class="tp-ext">${ext}</span><span class="tp-size">${size}</span><span class="tp-date">${date}</span></div>`;
  const fc = (c) => ` style="--fc: var(--fc-${c})"`;
  return `<div class="theme-preview" aria-hidden="true">
    <div class="tp-tabs"><span class="tp-tab on">Projects</span><span class="tp-tab">Music</span></div>
    <div class="tp-path">~/Projects</div>
    <div class="tp-head"><span>Name ▲</span><span>Ext</span><span>Size</span><span>Modified</span></div>
    ${row('dir', ICON_UP, '..', '', '', '')}
    ${row('dir', ICON_DIR, 'website', '', '&lt;DIR&gt;', '2026-12-01')}
    ${row('dir cursor', ICON_DIR, 'sample-tools', '', '&lt;DIR&gt;', '2026-12-08')}
    ${row('selected', ICON_FILE, 'mix-final', 'wav', '48 MB', '2026-12-06')}
    ${row('selected', ICON_FILE, 'mix-draft', 'wav', '47 MB', '2026-12-05')}
    ${row('colored', ICON_FILE, 'mint-22.3', 'iso', '2.9 GB', '2026-11-20', fc('orange'))}
    ${row('colored', ICON_FILE, 'cover', 'jpg', '1.2 MB', '2026-11-18', fc('purple'))}
    ${row('colored', ICON_FILE, 'backup', 'zip', '310 MB', '2026-11-02', fc('red'))}
    ${row('link', ICON_FILE, 'latest → v0.38.0', '', 'link', '2026-12-08')}
    ${row('', ICON_FILE, 'notes', 'md', '6 KB', '2026-10-30')}
    <div class="tp-status">95 MB in 2 / 9 files selected</div>
    <pre class="code tp-code"><span class="hl-k">def </span><span class="hl-f">loudness</span>(<span class="hl-a">path</span>: <span class="hl-t">str</span>) -&gt; <span class="hl-t">float</span>:
    <span class="hl-c"># integrated, EBU R128</span>
    <span class="hl-k">return </span>measure(path, <span class="hl-s">"lufs"</span>, gate=<span class="hl-n">-70.0</span>)</pre>
    <div class="tp-foot"><span class="tp-btn primary">Copy</span><span class="tp-btn">Cancel</span><span class="tp-ok">✓ Verified</span><span class="tp-err">1 failed</span></div>
  </div>`;
}

/** Changes apply at once; Cancel puts back what was there when the dialog opened. */
function showPreferences(section = prefSection) {
  const original = {
    theme: settings.theme, zoom: settings.zoom, extInName: settings.extInName, cursorPhase: settings.cursorPhase,
    phaseSpeed: settings.phaseSpeed, cursorWidth: settings.cursorWidth,
    showHidden: settings.showHidden, conflict: settings.conflict, verify: settings.verify, packInto: settings.packInto, terminal: settings.terminal, protonCli: settings.protonCli,
    mkdirEnter: settings.mkdirEnter, spacePlays: settings.spacePlays, syntaxColors: settings.syntaxColors, lineNumbers: settings.lineNumbers,
    translucent: settings.translucent, opacity: settings.opacity,
  };
  const options = (list, current) => list.map(([v, l]) => `<option value="${v}"${v === current ? ' selected' : ''}>${esc(l)}</option>`).join('');
  const sections = {
    appearance: `<div class="zoom-row"><span>Zoom</span>
        <button data-z="-1" title="Zoom out (Ctrl+−)">−</button><span class="zoom-level">${Math.round(settings.zoom * 100)}%</span>
        <button data-z="1" title="Zoom in (Ctrl++)">+</button><button data-z="0" title="Actual size (Ctrl+0)">Reset</button></div>
      <div class="theme-pick">
        <div class="theme-list" role="listbox" tabindex="0" aria-label="Themes"></div>
        <div class="theme-side">${themePreview()}<div class="theme-info" aria-live="polite"></div></div>
      </div>
      <div class="theme-actions"><button class="theme-save">Save current theme as…</button><button class="theme-folder">Open themes folder</button></div>
      <div class="hint">↑ ↓ or a click changes the theme at once; F or ☆ makes it a favourite, at the top of the list. Your own themes are TOML files, or kitty terminal themes (.conf),
        in ~/.config/qommander/themes; a saved change shows at once. The user guide (Shift+F1) describes the format.
        Built-in palettes from P12 Librarian; theme credits in THIRD-PARTY-NOTICES.md.</div>`,
    effects: `<label class="check"><input type="checkbox" name="translucent"${settings.translucent ? ' checked' : ''}>
        Transparent window: the desktop shows through the background, text stays solid</label>
      <div class="effect-opts">
        <span>Opacity</span><span>clear</span>
        <input type="range" name="opacity" min="0.4" max="0.95" step="0.05" value="${settings.opacity}">
        <span>solid</span><span class="opacity-val"></span>
      </div>
      <div class="hint">Transparency needs a desktop that composites windows (Cinnamon does). Dialogs and menus stay solid.</div>`,
    files: `<label class="check"><input type="checkbox" name="extInName"${settings.extInName ? ' checked' : ''}>
        Show extensions in file names (omarchy.iso) instead of an Ext column</label>
      <label class="check"><input type="checkbox" name="showHidden"${settings.showHidden ? ' checked' : ''}>
        Show hidden files (Ctrl+H)</label>
      <label class="check"><input type="checkbox" name="mkdirEnter"${settings.mkdirEnter ? ' checked' : ''}>
        Open a new folder after making it (F7)</label>
      <label class="check"><input type="checkbox" name="spacePlays"${settings.spacePlays ? ' checked' : ''}>
        Space plays and pauses audio while quick view shows it (Insert still selects)</label>
      <label class="check"><input type="checkbox" name="syntaxColors"${settings.syntaxColors ? ' checked' : ''}>
        Syntax colours for code in quick view and F3 (Python, Rust, shell, JSON: about 200 languages)</label>
      <label class="check"><input type="checkbox" name="lineNumbers"${settings.lineNumbers ? ' checked' : ''}>
        Line numbers for text in quick view and F3 (L switches them in F3)</label>
      <label class="check"><input type="checkbox" name="cursorPhase"${settings.cursorPhase ? ' checked' : ''}>
        Phasing cursor: the outline fades in and out</label>
      <div class="cursor-opts${settings.cursorPhase ? '' : ' off'}">
        <span class="speed">Speed</span><span class="speed">fast</span>
        <input class="speed" type="range" name="phaseSpeed" min="0.4" max="3" step="0.1" value="${settings.phaseSpeed}">
        <span class="speed">slow</span><span class="speed phase-val"></span>
        <span>Outline</span>
        <select name="cursorWidth">${CURSOR_WIDTHS.map((w) => `<option value="${w}"${w === settings.cursorWidth ? ' selected' : ''}>${w} px</option>`).join('')}</select>
      </div>`,
    colors: `<div class="hint">Colour files by name, such as disk images in orange. Rules use your theme's colours,
        so they stay readable when you change theme.</div>
      <div class="color-summary"></div>
      <div><button class="edit-colors">Edit file colours…</button></div>`,
    transfer: `<div class="hint">Defaults for the copy and move dialog (F5 / F6). The dialog also remembers what you chose last.</div>
      <div class="grid2">
        <label>When a file already exists:<select name="conflict">${options(CONFLICTS, settings.conflict)}</select></label>
        <label>Verify after copying:<select name="verify">${options(VERIFY, settings.verify)}</select></label>
        <label>Pack archives into (Alt+P):<select name="packInto">${options(PACK_INTO, settings.packInto)}</select></label>
      </div>`,
    programs: `<label>Terminal (F9)<input name="terminal" value="${esc(settings.terminal)}" spellcheck="false" placeholder="System default"></label>
      <div class="hint">Leave empty to use the terminal chosen in System Settings → Preferred Applications.
        A command is run through sh in the panel's folder, so it may have options, e.g. <code>kitty --single-instance</code>.</div>
      <label>Proton Drive program<input name="protonCli" value="${esc(settings.protonCli)}" spellcheck="false" placeholder="proton-drive, found by itself"></label>
      <div class="hint proton-found">Looking for Proton’s proton-drive program…</div>
      <div class="hint">Proton Drive opens in a panel through Proton’s own command-line program, which keeps your login (it signs in through the browser).
        Leave empty to find <code>proton-drive</code> on your PATH or in <code>~/.local/bin</code>.</div>`,
  };
  modal({
    title: 'Preferences',
    wide: true,
    body: `<div class="prefs">
        <nav class="pref-nav">${PREF_SECTIONS.map(([id, label]) => `<button data-sec="${id}">${esc(label)}</button>`).join('')}</nav>
        ${PREF_SECTIONS.map(([id]) => `<section class="pref-sec" data-sec="${id}">${sections[id]}</section>`).join('')}
      </div>`,
    buttons: [
      {
        label: 'Cancel',
        action: (ctx) => {
          applyTheme(original.theme);
          applyZoom(original.zoom, true);
          applyExtInName(original.extInName);
          applyCursorPhase(original.cursorPhase, original.phaseSpeed, original.cursorWidth);
          applyEffects(original);
          if (settings.showHidden !== original.showHidden) setShowHidden(original.showHidden);
          Object.assign(settings, { conflict: original.conflict, verify: original.verify, packInto: original.packInto, terminal: original.terminal, mkdirEnter: original.mkdirEnter, spacePlays: original.spacePlays, syntaxColors: original.syntaxColors, lineNumbers: original.lineNumbers, protonCli: original.protonCli });
          protonStatus();
          saveState();
          ctx.close(null);
        },
      },
      { label: 'Close', value: 'ok', cls: 'primary' },
    ],
    onOpen: (el) => {
      const show = (id) => {
        prefSection = id;
        el.querySelectorAll('.pref-nav button').forEach((b) => b.classList.toggle('current', b.dataset.sec === id));
        el.querySelectorAll('.pref-sec').forEach((sec) => { sec.hidden = sec.dataset.sec !== id; });
      };
      const summarize = () => {
        const n = settings.fileColors.length;
        el.querySelector('.color-summary').innerHTML = n
          ? settings.fileColors.map((r) => `<div><i class="swatch-dot" style="background:${r.color === 'none' ? 'transparent' : colorCss(r.color)}"></i>${esc(r.mask)}</div>`).join('')
          : '<div class="hint">No rules yet.</div>';
      };
      el.querySelector('.pref-nav').addEventListener('click', (e) => { if (e.target.dataset.sec) show(e.target.dataset.sec); });
      el.querySelector('.zoom-row').addEventListener('click', (e) => {
        const z = e.target.dataset.z;
        if (z !== undefined) (+z ? stepZoom(+z) : applyZoom(1));
      });
      // Themes: one list of names; moving in it applies the theme. A file that can't be used is
      // listed with the reason, but not applied.
      const list = el.querySelector('.theme-list');
      const info = el.querySelector('.theme-info');
      let at = settings.theme;
      // Favourites (starred) come first, in their own group; the rest keep their places.
      const entries = () => {
        const all = [
          ...THEMES.map(([id, name]) => ({ id, name, group: 'Themes' })),
          ...userThemes.map((t) => ({ id: t.id, name: t.name, user: t, group: t.credit ? 'More themes' : 'Your themes' })),
        ];
        const favs = new Set(settings.themeFavs);
        return [...all.filter((t) => favs.has(t.id)).map((t) => ({ ...t, fav: true, group: 'Favourites' })), ...all.filter((t) => !favs.has(t.id))];
      };
      const toggleFav = (id) => {
        const f = settings.themeFavs;
        settings.themeFavs = f.includes(id) ? f.filter((x) => x !== id) : [...f, id];
        saveState();
        renderThemes();
      };
      const renderThemes = () => {
        const all = entries();
        if (!all.some((t) => t.id === at)) at = settings.theme;
        const hasFavs = all[0]?.fav;
        list.innerHTML = all.map((t, i) => `${
          t.group !== all[i - 1]?.group && (t.group !== 'Themes' || hasFavs) ? `<div class="theme-group" aria-hidden="true">${t.group}</div>` : ''
        }<div role="option" class="theme-item${t.user?.error ? ' bad' : ''}${t.fav ? ' fav' : ''}" data-id="${esc(t.id)}" aria-selected="${t.id === at}"><span class="theme-name">${esc(t.name)}${t.user?.error ? ' <span class="muted">(can’t be used)</span>' : ''}</span><button type="button" class="theme-star" tabindex="-1" title="${t.fav ? 'Remove from favourites (F)' : 'Add to favourites (F)'}" aria-label="Favourite" aria-pressed="${!!t.fav}">${t.fav ? '★' : '☆'}</button></div>`).join('');
        const u = all.find((t) => t.id === at)?.user;
        info.innerHTML = !u ? '' : `<div class="muted">${esc(u.credit || u.file)}</div>${
          u.error ? `<div class="err">${esc(u.error)}</div>` : u.notes.map((n) => `<div class="note">${esc(n)}</div>`).join('')}`;
        const sel = list.querySelector('[aria-selected="true"]');
        // The first item of a group brings its heading into view too.
        (sel?.previousElementSibling?.classList.contains('theme-group') ? sel.previousElementSibling : sel)?.scrollIntoView({ block: 'nearest' });
        if (sel) sel.scrollIntoView({ block: 'nearest' });
      };
      const pick = (id) => {
        at = id;
        const t = entries().find((x) => x.id === id);
        if (t && !t.user?.error) { applyTheme(id); saveState(); summarize(); }
        renderThemes();
      };
      list.addEventListener('click', (e) => {
        const item = e.target.closest('.theme-item');
        if (!item) return;
        list.focus();
        if (e.target.closest('.theme-star')) toggleFav(item.dataset.id);
        else pick(item.dataset.id);
      });
      list.addEventListener('keydown', (e) => {
        const all = entries();
        const i = all.findIndex((t) => t.id === at);
        const page = Math.max(1, Math.floor(list.clientHeight / 26) - 1);
        if ((e.key === 'f' || e.key === 'F' || e.key === '*') && !e.ctrlKey && !e.altKey && i >= 0) {
          e.preventDefault();
          e.stopPropagation();
          toggleFav(at);
          return;
        }
        const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: all.length - 1, PageDown: i + page, PageUp: i - page }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        e.stopPropagation();
        pick(all[Math.max(0, Math.min(all.length - 1, to))].id);
      });
      themesShown = () => { if (list.isConnected) renderThemes(); else themesShown = null; };
      renderThemes();
      el.querySelector('.theme-folder').addEventListener('click', async () => {
        try { await invoke('open_path', { path: await invoke('open_themes_folder') }); } catch (err) { toast(err, true); }
      });
      el.querySelector('.theme-save').addEventListener('click', async () => {
        const name = await ask('Save current theme as', 'Name of the new theme', `${themeName(settings.theme) || 'My theme'} (mine)`);
        if (!name) return;
        const css = getComputedStyle(document.documentElement);
        const vars = {};
        for (const v of ['--bg', '--bg-pane', '--bg-alt', '--bg-elev', '--hover', '--border', '--text', '--muted', '--accent', '--on-accent',
          '--ok', '--danger', '--selected', '--link', '--fc-red', '--fc-orange', '--fc-green', '--fc-cyan', '--fc-blue', '--fc-purple', '--fc-pink']) {
          vars[v] = css.getPropertyValue(v).trim();
        }
        try {
          const id = await invoke('save_theme', { name, dark: css.colorScheme !== 'light', vars });
          await loadUserThemes();
          pick(id);
          list.focus();
          toast(`Saved as ${userThemes.find((t) => t.id === id)?.file ?? name}: edit it, and the colours change as you save.`);
        } catch (err) { toast(err, true); }
      });
      const opacity = el.querySelector('[name=opacity]');
      const showEffects = () => {
        opacity.disabled = !settings.translucent;
        el.querySelector('.opacity-val').textContent = `${Math.round(settings.opacity * 100)} %`;
      };
      el.querySelector('[name=translucent]').addEventListener('change', (e) => { applyEffects({ translucent: e.target.checked }); showEffects(); saveState(); });
      opacity.addEventListener('input', () => { applyEffects({ opacity: opacity.value }); showEffects(); saveState(); });
      showEffects();
      el.querySelector('[name=extInName]').addEventListener('change', (e) => { applyExtInName(e.target.checked); saveState(); });
      const opts = el.querySelector('.cursor-opts');
      const speed = el.querySelector('[name=phaseSpeed]');
      const showSpeed = () => { el.querySelector('.phase-val').textContent = `${(settings.phaseSpeed * 2).toFixed(1)} s / pulse`; };
      el.querySelector('[name=cursorPhase]').addEventListener('change', (e) => {
        applyCursorPhase(e.target.checked);
        opts.classList.toggle('off', !settings.cursorPhase);
        speed.disabled = !settings.cursorPhase;
        saveState();
      });
      speed.disabled = !settings.cursorPhase;
      speed.addEventListener('input', () => { applyCursorPhase(settings.cursorPhase, speed.value); showSpeed(); saveState(); });
      el.querySelector('[name=cursorWidth]').addEventListener('change', (e) => { applyCursorPhase(settings.cursorPhase, settings.phaseSpeed, e.target.value); saveState(); });
      showSpeed();
      el.querySelector('[name=showHidden]').addEventListener('change', (e) => { setShowHidden(e.target.checked); saveState(); });
      el.querySelector('[name=mkdirEnter]').addEventListener('change', (e) => { settings.mkdirEnter = e.target.checked; saveState(); });
      el.querySelector('[name=spacePlays]').addEventListener('change', (e) => { settings.spacePlays = e.target.checked; saveState(); });
      el.querySelector('[name=syntaxColors]').addEventListener('change', (e) => { settings.syntaxColors = e.target.checked; saveState(); updateQuickView(); });
      el.querySelector('[name=lineNumbers]').addEventListener('change', (e) => { settings.lineNumbers = e.target.checked; saveState(); updateQuickView(); });
      for (const name of ['conflict', 'verify', 'packInto']) {
        el.querySelector(`[name=${name}]`).addEventListener('change', (e) => { settings[name] = e.target.value; saveState(); });
      }
      const terminal = el.querySelector('[name=terminal]');
      terminal.addEventListener('input', () => { settings.terminal = terminal.value.trim(); saveState(); });
      invoke('default_terminal').then((t) => { if (t) terminal.placeholder = `System default: ${t}`; }).catch(() => {});
      const cli = el.querySelector('[name=protonCli]'), found = el.querySelector('.proton-found');
      const showFound = async () => {
        const s = await protonStatus(true);
        found.textContent = s.installed ? `Found ${s.path}${s.version ? ` (${s.version})` : ''}` : PROTON_MISSING;
      };
      let cliTimer;
      cli.addEventListener('input', () => {
        settings.protonCli = cli.value.trim();
        saveState();
        clearTimeout(cliTimer);
        cliTimer = setTimeout(showFound, 400);
      });
      showFound();
      el.querySelector('.edit-colors').addEventListener('click', () => showFileColors().then(summarize));
      summarize();
      show(PREF_SECTIONS.some(([id]) => id === section) ? section : 'appearance');
      // On Appearance the arrow keys go straight to the themes.
      (prefSection === 'appearance' ? list : el.querySelector('.pref-nav button.current')).focus();
    },
  });
}

function showFileColors() {
  const colorName = (c) => (c === 'none' ? 'No colour' : FILE_PALETTE.find(([n]) => n === c)?.[1] || `Custom ${c}`);
  const setColor = (row, c) => {
    row.dataset.color = c;
    const b = $('.swatch', row);
    b.classList.toggle('none', c === 'none');
    b.style.background = c === 'none' ? '' : colorCss(c);
    b.title = `${colorName(c)} — click to change`;
  };
  const ruleRow = (r) => `<div class="color-rule" data-color="${esc(r.color)}">
      <button data-r="pick" class="swatch"></button>
      <input type="color" class="custom" value="${r.color.startsWith('#') ? esc(r.color) : '#e8743b'}" tabindex="-1">
      <input class="mask" value="${esc(r.mask)}" placeholder="Mask, e.g. *.iso" spellcheck="false">
      <span class="hits" title="Files in the current folder that match this mask"></span>
      <button data-r="up" title="Earlier (wins over later rules)">↑</button><button data-r="down" title="Later">↓</button><button data-r="del" title="Remove">✕</button>
    </div>`;
  const readRules = (el) => [...el.querySelectorAll('.color-rule')]
    .map((row) => ({ color: row.dataset.color, mask: $('.mask', row).value.trim() }));
  const files = T().entries.filter((e) => !e.isDir);
  const countHits = (row) => {
    const mask = $('.mask', row).value.trim();
    const re = mask && colorMaskRegex(mask);
    const n = re ? files.filter((e) => re.test(e.name)).length : 0;
    $('.hits', row).textContent = mask ? `${n} here` : '';
  };
  const currentTheme = themeName(settings.theme) || 'this theme';
  return modal({
    title: 'File colours',
    body: `<div class="file-colors"><div class="color-rules"></div>
      <div class="empty hint">No rules: every file uses the theme's colours.</div>
      <div class="rule-actions"><button class="add">Add rule</button><button class="presets">Presets…</button></div>
      <div class="hint">Files whose names match a mask are shown in its colour; separate masks with ;, and a plain ending such as .iso means *.iso. The first matching rule wins,
        so a rule with no colour exempts its files from the rules below it. Folders keep their colour, and selected files show the selection colour.</div>
      <div class="hint">The named colours are picked for readability in each theme and change with it; they are shown here for ${esc(currentTheme)}.
        Custom colours stay the same in every theme.</div></div>`,
    buttons: [
      { label: 'Reset', action: (ctx) => { $('.color-rules', ctx.el).replaceChildren(); $('button.primary', ctx.el).focus(); } },
      { label: 'Cancel', value: null },
      {
        label: 'Save',
        cls: 'primary',
        action: (ctx) => {
          const blank = [...ctx.el.querySelectorAll('.color-rule .mask')].find((m) => !m.value.trim());
          if (blank) {
            blank.focus();
            toast('Type a mask such as *.iso for this rule, or remove it with ✕', true);
            return;
          }
          settings.fileColors = readRules(ctx.el);
          compileFileColors();
          saveState();
          for (const p of Object.values(panes)) { p.rendered = ''; renderRows(p); }
          ctx.close('ok');
        },
      },
    ],
    onOpen: (el) => {
      const list = $('.color-rules', el);
      const fill = (rules) => {
        list.innerHTML = rules.map(ruleRow).join('');
        for (const row of list.children) { setColor(row, row.dataset.color); countHits(row); }
      };
      fill(settings.fileColors);
      const below = (b) => { const r = b.getBoundingClientRect(); return [r.left, r.bottom + 2]; };
      $('.add', el).addEventListener('click', () => {
        list.insertAdjacentHTML('beforeend', ruleRow({ mask: '', color: FILE_PALETTE[list.children.length % FILE_PALETTE.length][0] }));
        setColor(list.lastElementChild, list.lastElementChild.dataset.color);
        $('.mask', list.lastElementChild).focus();
      });
      $('.presets', el).addEventListener('click', (e) => {
        showMenu(COLOR_PRESETS.map(([label, rules]) => ({
          label,
          kind: `${rules.length} rules`,
          action: () => fill(rules.map(([mask, color]) => ({ mask, color }))),
        })), ...below(e.currentTarget));
      });
      list.addEventListener('input', (e) => {
        const row = e.target.closest('.color-rule');
        if (e.target.classList.contains('custom')) setColor(row, e.target.value);
        else countHits(row);
      });
      list.addEventListener('click', (e) => {
        const a = e.target.dataset.r;
        const row = e.target.closest('.color-rule');
        if (a === 'pick') {
          showMenu([
            ...FILE_PALETTE.map(([c, label]) => ({ label, swatch: colorCss(c), action: () => setColor(row, c) })),
            '-',
            { label: 'No colour', action: () => setColor(row, 'none') },
            { label: 'Custom colour…', action: () => $('.custom', row).click() },
          ], ...below(e.target));
        } else if (a === 'del') row.remove();
        else if (a === 'up' && row.previousElementSibling) row.after(row.previousElementSibling);
        else if (a === 'down' && row.nextElementSibling) row.before(row.nextElementSibling);
      });
      ($('.mask', el) || $('.add', el)).focus();
    },
  });
}

// ── recorder ───────────────────────────────────────────────────────────────
// Ctrl+Shift+R turns the other panel into a recorder of what the computer plays (an output)
// or of an input. It listens while open: meters, loudness and a spectrum. Record writes a WAV
// into the folder of the active panel; Pause and Continue stay in the same file.

/** Seconds of history in the scrolling waveform; the Rust side sends 100 columns a second. */
const REC_SECONDS = 20, REC_COLS = 100 * REC_SECONDS;
const REC_FLOOR = -60;
const rec = {
  pane: null, el: null, sources: [], session: 0, mode: 'idle', rate: 48000, channels: 0,
  wave: [], marks: new Uint8Array(REC_COLS), head: 0, meter: null, peaks: [], held: [], last: 0, an: null, file: '',
};

const recPane = () => Object.values(panes).find((p) => p.recorder);
/** The panel whose folder recordings go into: the one beside the recorder. */
const recInto = () => rec.pane && panes[other(rec.pane.id)];

function toggleRecorder(on) {
  const open = recPane();
  const want = on ?? !open;
  if (!want) return open && closeRecorder();
  if (open) return;
  const target = panes[other(active)];
  if (target.quickView) toggleQuickView(false);
  if (target.queueView) toggleQueueView(false);
  target.recorder = true;
  target.rendered = '';
  render(target);
  buildRecorder(target);
}

/** Closes the recorder; refused while recording, so a recording never ends by accident. */
function closeRecorder() {
  if (rec.mode !== 'idle') { toast('Stop the recording first (Alt+S)', true); return false; }
  const pane = rec.pane;
  invoke('rec_close').catch(() => {});
  Object.assign(rec, { pane: null, el: null, session: 0, meter: null });
  recFkey();
  if (pane) {
    pane.recorder = false;
    pane.qviewEl.innerHTML = '';
    pane.rendered = '';
    render(pane);
  }
  return true;
}

function recDefaultName() {
  const d = new Date(), z = (n) => String(n).padStart(2, '0');
  return `Recording ${d.getFullYear()}-${z(d.getMonth() + 1)}-${z(d.getDate())} ${z(d.getHours())}.${z(d.getMinutes())}.${z(d.getSeconds())}`;
}

async function buildRecorder(pane) {
  rec.pane = pane;
  pane.qviewEl.innerHTML = `<div class="rec">
      <div class="rec-head"><span class="rec-state">Recorder</span><span class="rec-time">0:00:00.0</span><span class="grow"></span>
        <span class="rec-loud" title="Loudness after EBU R128: momentary (0.4 s), short-term (3 s) and integrated over the recording"></span></div>
      <div class="rec-form">
        <label>Source <select data-r="src"><option>Looking for sound devices…</option></select></label>
        <label>Channels <select data-r="keep"></select></label>
        <label>Rate <select data-r="rate"></select></label>
        <label>Format <select data-r="fmt">
          <option value="int16">WAV 16-bit</option><option value="int24">WAV 24-bit</option><option value="float32">WAV 32-bit float</option></select></label>
      </div>
      <div class="rec-name"><label>Name <input data-r="name" spellcheck="false"></label><span class="rec-into"></span></div>
      <canvas class="rec-wave" title="The last ${REC_SECONDS} seconds; what is recorded is drawn in the accent colour"></canvas>
      <canvas class="rec-meter"></canvas>
      <canvas class="analyzer"></canvas>
      <div class="rec-bar">
        <button data-r="rec" class="rec-go" title="Record, pause and continue (Alt+R)">● Record</button>
        <button data-r="pause" title="Pause; Record continues in the same file (Alt+R)">❚❚ Pause</button>
        <button data-r="stop" title="Stop and close the file (Alt+S)">■ Stop</button>
        <span class="grow"></span><span class="rec-file"></span>
      </div>
      <div class="hint">Records what you hear (an output) or an input into the folder of the other panel, as it plays: nothing is
        written until Record. Alt+R records, pauses and continues in the same file, Alt+S stops. Ctrl+Shift+R closes the recorder.</div>
    </div>`;
  const el = (rec.el = $('.rec', pane.qviewEl));
  recFkey();
  const q = (k) => $(`[data-r=${k}]`, el);
  q('fmt').value = settings.recFormat;
  q('name').value = recDefaultName();
  q('name').addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === 'Escape') { e.preventDefault(); focusPanels(); } });
  el.addEventListener('mousedown', (ev) => { if (ev.target.closest('button, canvas')) ev.preventDefault(); });
  q('rec').addEventListener('click', () => recRecord());
  q('pause').addEventListener('click', () => recRecord(true));
  q('stop').addEventListener('click', () => recStop());
  q('fmt').addEventListener('change', () => { settings.recFormat = q('fmt').value; saveState(); focusPanels(); });
  q('src').addEventListener('change', () => { settings.recSource = q('src').value; saveState(); recFillChannels(); recOpen(); });
  q('keep').addEventListener('change', () => { settings.recKeep = q('keep').value; saveState(); recOpen(); });
  q('rate').addEventListener('change', () => { settings.recRate = +q('rate').value; saveState(); recOpen(); });
  wireAnalyzer(el, () => rec.an, () => {});
  recButtons();
  try {
    rec.sources = await invoke('rec_sources');
  } catch (err) {
    q('src').innerHTML = '<option>No sound devices</option>';
    $('.rec-state', el).textContent = String(err);
    return;
  }
  if (rec.el !== el) return;
  const opt = (s) => `<option value="${esc(s.name)}">${esc(s.description || s.name)}${s.default ? ' (default)' : ''}</option>`;
  const outs = rec.sources.filter((s) => s.output), ins = rec.sources.filter((s) => !s.output);
  q('src').innerHTML = `<optgroup label="What you hear (outputs)">${outs.map(opt).join('')}</optgroup><optgroup label="Inputs">${ins.map(opt).join('')}</optgroup>`;
  const pick = rec.sources.find((s) => s.name === settings.recSource) || outs.find((s) => s.default) || rec.sources[0];
  if (!pick) { $('.rec-state', el).textContent = 'No sound devices found'; return; }
  q('src').value = pick.name;
  recFillChannels();
  recOpen();
}

/** Channel choices for the source: pairs as stereo, and each channel on its own. */
function recFillChannels() {
  const el = rec.el, src = rec.sources.find((s) => s.name === $('[data-r=src]', el).value);
  if (!src) return;
  const n = src.channels, opts = [];
  for (let c = 0; c + 1 < n; c += 2) opts.push([`${c},${c + 1}`, `${c + 1}–${c + 2} (stereo)`]);
  for (let c = 0; c < n; c++) opts.push([String(c), `${c + 1} (mono)`]);
  const keep = $('[data-r=keep]', el);
  keep.innerHTML = opts.map(([v, l]) => `<option value="${v}">${l}</option>`).join('');
  keep.value = opts.some(([v]) => v === settings.recKeep) ? settings.recKeep : opts[0][0];
  const rates = [...new Set([src.rate, 44100, 48000, 88200, 96000].filter(Boolean))];
  $('[data-r=rate]', el).innerHTML = rates.map((r) => `<option value="${r}">${fmtRate(r)}${r === src.rate ? ' (device)' : ''}</option>`).join('');
  $('[data-r=rate]', el).value = rates.includes(settings.recRate) ? settings.recRate : src.rate;
}

/** (Re)opens the chosen source; the meters start moving. */
async function recOpen() {
  const el = rec.el, src = rec.sources.find((s) => s.name === $('[data-r=src]', el).value);
  if (!src) return;
  const keep = $('[data-r=keep]', el).value.split(',').map(Number), rate = +$('[data-r=rate]', el).value;
  Object.assign(rec, { channels: keep.length, rate, wave: keep.map(() => new Float32Array(REC_COLS * 2)), head: 0, peaks: keep.map(() => REC_FLOOR), held: keep.map(() => 0), an: null, meter: null });
  rec.marks.fill(0);
  $('.rec-state', el).textContent = 'Starting…';
  try {
    rec.session = await invoke('rec_open', { source: src.name, output: src.output, channels: src.channels, keep, rate });
    if (rec.el === el) { $('.rec-state', el).textContent = 'Listening'; recStatus(); }
  } catch (err) {
    if (rec.el === el) $('.rec-state', el).textContent = String(err);
  }
  focusPanels();
}

/** Record; while recording, pause (or with `pauseOnly` just pause); while paused, continue. */
async function recRecord(pauseOnly = false) {
  if (!rec.el) return toggleRecorder(true);
  try {
    if (rec.mode === 'recording') await invoke('rec_pause', { pause: true });
    else if (pauseOnly) return;
    else if (rec.mode === 'paused') await invoke('rec_pause', { pause: false });
    else {
      const into = recInto(), tab = T(into);
      if (isRemote(tab.path) || tab.archive || tab.list) return toast('Recordings go into a folder on this computer: open one in the other panel', true);
      const name = $('[data-r=name]', rec.el).value;
      rec.file = await invoke('rec_record', { dir: tab.path, name, format: settings.recFormat });
      rec.marks.fill(0);
      await loadDir(into, tab.path, { focus: baseName(rec.file) });
    }
    rec.mode = rec.mode === 'recording' ? 'paused' : 'recording';
  } catch (err) {
    toast(err, true);
  }
  recButtons();
  focusPanels();
}

async function recStop() {
  if (rec.mode === 'idle') return;
  try {
    const done = await invoke('rec_stop');
    rec.mode = 'idle';
    if (done) {
      const name = baseName(done.path);
      toast(`Saved ${done.parts > 1 ? `${done.parts} files, the last ` : ''}${name}: ${recClock(done.frames / done.rate)}`);
      const into = recInto();
      if (into && parentOf(done.path) === T(into).path) await loadDir(into, T(into).path, { focus: name });
    }
  } catch (err) {
    toast(err, true);
  }
  rec.mode = 'idle';
  if (rec.el) $('[data-r=name]', rec.el).value = recDefaultName();
  recButtons();
}

function recClock(t) {
  const h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), s = t % 60;
  return `${h}:${String(m).padStart(2, '0')}:${s.toFixed(1).padStart(4, '0')}`;
}

/** The recorder panel's status line: what it listens to, and the file being written. */
function recStatus() {
  const src = rec.sources.find((s) => s.name === settings.recSource) || rec.sources.find((s) => s.output && s.default);
  if (rec.pane) rec.pane.statusEl.textContent = rec.mode !== 'idle' && rec.file ? `Recording to ${rec.file}` : `Recorder: ${src ? src.description || src.name : 'no source'}`;
}

/** The recorder button in the function key bar: outlined while the recorder is open, red while recording. */
function recFkey() {
  const b = $('#btn-rec');
  b.classList.toggle('on', !!rec.el);
  b.classList.toggle('recording', rec.mode !== 'idle');
  b.title = rec.mode === 'recording' ? 'Recording: Alt+R pauses, Alt+S stops' : rec.mode === 'paused' ? 'Recording paused: Alt+R continues, Alt+S stops'
    : rec.el ? 'Close the recorder (Ctrl+Shift+R)' : 'Recorder: record what you hear or an input (Ctrl+Shift+R)';
}

function recButtons() {
  recFkey();
  const el = rec.el;
  if (!el) return;
  recStatus();
  const m = rec.mode;
  el.classList.toggle('recording', m === 'recording');
  el.classList.toggle('paused', m === 'paused');
  $('[data-r=rec]', el).textContent = m === 'paused' ? '● Continue' : '● Record';
  $('[data-r=rec]', el).disabled = m === 'recording';
  $('[data-r=pause]', el).disabled = m !== 'recording';
  $('[data-r=stop]', el).disabled = m === 'idle';
  for (const k of ['src', 'keep', 'rate', 'fmt', 'name']) $(`[data-r=${k}]`, el).disabled = m !== 'idle';
  $('.rec-state', el).textContent = m === 'recording' ? '● Recording' : m === 'paused' ? '❚❚ Paused' : 'Listening';
  $('.rec-file', el).textContent = m === 'idle' ? '' : baseName(rec.file);
}

listen('rec-meter', ({ payload: m }) => {
  if (!rec.el?.isConnected || m.session !== rec.session) return;
  rec.meter = m;
  // A recording that stopped by itself (a full disk): say why and offer the panel again.
  if (m.error) { toast(m.error, true); rec.mode = 'idle'; recButtons(); }
  if (m.mode !== rec.mode && m.mode === 'idle' && rec.mode !== 'idle') { rec.mode = 'idle'; recButtons(); }
  if (m.path) rec.file = m.path;
  // Into the waveform ring: WAVE_COLS columns per channel.
  const cols = m.wave[0]?.length / 2 || 0;
  for (let k = 0; k < cols; k++) {
    m.wave.forEach((w, c) => { rec.wave[c][rec.head * 2] = w[k * 2]; rec.wave[c][rec.head * 2 + 1] = w[k * 2 + 1]; });
    rec.marks[rec.head] = m.mode === 'recording' ? 1 : 0;
    rec.head = (rec.head + 1) % REC_COLS;
  }
  drawRec();
});

listen('rec-ended', async ({ payload: { session, done } }) => {
  if (session !== rec.session) return;
  rec.mode = 'idle';
  // A take that was running is finished and kept: say where.
  if (done) {
    const name = baseName(done.path);
    toast(`The sound device stopped. Saved ${done.parts > 1 ? `${done.parts} files, the last ` : ''}${name}: ${recClock(done.frames / done.rate)}`, true);
    const into = recInto();
    if (into && parentOf(done.path) === T(into).path) await loadDir(into, T(into).path, { focus: name });
  }
  if (!rec.el) return;
  recButtons();
  $('.rec-state', rec.el).textContent = 'The sound device stopped: choose a source to listen again';
});

/** Sample-peak level meters, a bar per channel from −60 to 0 dBFS (accent, orange above −12,
 *  red above −1), with a peak hold that falls after 1.5 s. `st` keeps the held peaks between
 *  frames: { peaks: [], held: [], last }. Used by the recorder and the music panel. */
function paintMeters(canvas, st, peak) {
  const dpr = devicePixelRatio || 1;
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr)), h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width !== w || canvas.height !== h) Object.assign(canvas, { width: w, height: h });
  const g = canvas.getContext('2d');
  const { color, font } = themeCss();
  const channels = Math.max(1, peak.length);
  g.clearRect(0, 0, w, h);
  const now = performance.now(), dt = Math.min(0.1, (now - (st.last || now)) / 1000);
  st.last = now;
  const labelW = 22 * dpr, scaleH = 12 * dpr, barH = (h - scaleH) / channels - 2 * dpr, X = (db) => labelW + ((db - REC_FLOOR) / -REC_FLOOR) * (w - labelW);
  g.font = `${9 * dpr}px ${font}`;
  g.textBaseline = 'middle';
  peak.forEach((pk, c) => {
    const db = pk > 0 ? Math.max(REC_FLOOR, 20 * Math.log10(pk)) : REC_FLOOR;
    if (st.peaks[c] == null || db >= st.peaks[c]) { st.peaks[c] = db; st.held[c] = now; }
    else if (now - st.held[c] > 1500) st.peaks[c] = Math.max(REC_FLOOR, st.peaks[c] - 20 * dt);
    const y = c * (barH + 2 * dpr);
    g.fillStyle = color('--bg');
    g.fillRect(labelW, y, w - labelW, barH);
    for (const [from, to, zone] of [[REC_FLOOR, -12, '--accent'], [-12, -1, '--fc-orange'], [-1, 0, '--danger']]) {
      if (db <= from) break;
      g.fillStyle = color(zone);
      g.fillRect(X(from), y, X(Math.min(db, to)) - X(from), barH);
    }
    g.fillStyle = st.peaks[c] > -1 ? color('--danger') : color('--text');
    if (st.peaks[c] > REC_FLOOR) g.fillRect(Math.round(X(st.peaks[c])) - dpr, y, 2 * dpr, barH);
    g.fillStyle = color('--muted');
    g.textAlign = 'left';
    g.fillText(channels === 2 ? 'LR'[c] : String(c + 1), 4 * dpr, y + barH / 2);
  });
  g.textBaseline = 'top';
  g.fillStyle = color('--muted');
  // Fewer marks on a narrow meter, so the numbers never run into each other.
  const marks = w / dpr < 300 ? [-60, -36, -18, -6, 0] : [-60, -48, -36, -24, -18, -12, -6, 0];
  for (const db of marks) {
    g.textAlign = db === 0 ? 'right' : db === REC_FLOOR ? 'left' : 'center';
    g.fillText(db === 0 ? (w / dpr < 300 ? '0' : '0 dBFS') : String(db), X(db), h - scaleH + 2 * dpr);
  }
  return st.peaks.some((p) => p > REC_FLOOR);
}

function drawRec() {
  const el = rec.el, m = rec.meter;
  if (!el || !m) return;
  const { color } = themeCss();
  const dpr = devicePixelRatio || 1;
  const size = (c) => {
    const w = Math.max(1, Math.round(c.clientWidth * dpr)), h = Math.max(1, Math.round(c.clientHeight * dpr));
    if (c.width !== w || c.height !== h) Object.assign(c, { width: w, height: h });
    return [w, h, c.getContext('2d')];
  };
  const setText = (sel, text) => { const e = $(sel, el); if (e.textContent !== text) e.textContent = text; };
  setText('.rec-time', recClock(m.frames / m.rate));
  const lu = (v) => (v == null || v < -70 ? '—' : v.toFixed(1));
  setText('.rec-loud', `M ${lu(m.momentary)} · S ${lu(m.shortTerm)} · I ${lu(m.integrated)} LUFS${m.overs ? ` · ${m.overs.toLocaleString()} overs` : ''}`);
  const into = recInto();
  setText('.rec-into', into ? `→ ${T(into).path}` : '');

  // The waveform: one lane per channel, newest on the right.
  {
    const [w, h, g] = size($('.rec-wave', el));
    g.clearRect(0, 0, w, h);
    const lanes = rec.channels, laneH = h / lanes, per = REC_COLS / w;
    g.fillStyle = color('--border');
    for (let c = 1; c < lanes; c++) g.fillRect(0, Math.round(c * laneH), w, dpr);
    const accent = color('--accent'), dim = color('--muted');
    for (let c = 0; c < lanes; c++) {
      const ring = rec.wave[c], mid = laneH * c + laneH / 2, amp = laneH / 2 - 2 * dpr;
      for (let x = 0; x < w; x++) {
        const from = Math.floor(x * per), to = Math.max(from + 1, Math.floor((x + 1) * per));
        let lo = 0, hi = 0, marked = 0;
        for (let k = from; k < to; k++) {
          const i = (rec.head + k) % REC_COLS;
          lo = Math.min(lo, ring[i * 2]); hi = Math.max(hi, ring[i * 2 + 1]); marked |= rec.marks[i];
        }
        if (hi - lo < 1e-6) continue;
        g.fillStyle = marked ? accent : dim;
        g.fillRect(x, mid - Math.min(1, hi) * amp, 1, Math.max(dpr, (Math.min(1, hi) - Math.max(-1, lo)) * amp));
      }
    }
  }

  paintMeters($('.rec-meter', el), rec, m.peak);

  const bands = bandsBelow(m.rate);
  rec.an ??= bandState(bands.length);
  paintBands($('.analyzer', el), rec.an, bands, bands.map((_, j) => Math.max(ANALYZER_FLOOR, m.bands[j] ?? ANALYZER_FLOOR)));
}

// ── command palette (F1) ───────────────────────────────────────────────────

/** [group, [[command, label, extra keys?]]]. Keys come from KEYMAP; a null command is a
 *  shortcut that can't be run from here (typing, zoom keys), so it is listed but not run. */
const PALETTE = [
  ['Navigation', [
    ['open', 'Open folder / file'], ['parent', 'Parent folder'], ['back', 'History back'], ['forward', 'History forward'],
    ['home', 'Home folder'], ['root', 'Root folder'], ['switchPane', 'Switch panel'], ['swap', 'Swap panels'],
    ['openInLeft', 'Open in left panel'], ['openInRight', 'Open in right panel'], ['openInOther', 'Open folder under the cursor in the other panel'],
    ['syncOther', 'Show this folder in the other panel'], ['folderHistory', 'Folder history of this tab'], ['places', 'Places, favourites & mounts'], ['favourite', 'Add or remove favourite folder'], ['popular', 'Popular folders (most visited, also from zoxide)'],
    ['goToFile', 'Go to file: fuzzy search of every name below this folder, like fzf'], ['goToFolder', 'Go to folder: fuzzy, the ones you visit often first'],
    ['placesLeft', 'Places for left panel'], ['placesRight', 'Places for right panel'], ['focusPath', 'Edit path'],
    ['refresh', 'Refresh'], [null, 'Quick search (↑↓ next match)', ['Typing']],
  ]],
  ['Selection', [
    ['toggleSel', 'Select and move down'], ['toggleSelSize', 'Select (+ folder size); plays audio in quick view'], [null, 'Extend selection', ['Shift+↑↓']],
    ['selectAll', 'Select all'], ['selectPattern', 'Select by mask'], ['deselectPattern', 'Deselect by mask'],
    ['invertSel', 'Invert selection'], ['escape', 'Clear selection'], ['copyPaths', 'Copy full paths'],
  ]],
  ['Files', [
    ['rename', 'Rename'], ['view', 'View (lister)'], ['edit', 'Edit'], ['newFile', 'New file'], ['copy', 'Copy to other panel'],
    ['copySame', 'Copy in same folder'], ['move', 'Move / rename'], ['mkdir', 'New folder'], ['delete', 'Move to Trash'],
    ['deletePerm', 'Delete permanently'], ['clipCopy', 'Copy files'], ['clipCut', 'Cut files'], ['clipPaste', 'Paste files'],
    ['calcAllSizes', 'Calculate all folder sizes'], ['checksumCreate', 'Create checksum file (SHA-256, MD5, BLAKE3, SFV…)'],
    ['checksumVerify', 'Verify a checksum file, or a file against a pasted hash', ['Enter on a checksum file']], ['pack', 'Pack into an archive (zip, tar.gz, tar.xz, tar.zst, 7z)'],
    ['unpack', 'Unpack the archive under the cursor into the other panel'], [null, 'Open an archive as a folder (zip, tar.*, 7z, rar, iso)', ['Enter']],
  ]],
  ['Tools', [
    ['terminal', 'Terminal here'], ['userMenu', 'User menu: your own commands (%f, %s, %d… macros)'], ['userMenuEdit', 'Edit the user menu'], ['search', 'Find files'], ['filter', 'Filter by file type'], ['filterName', 'Filter by name (* and ? wildcards)'], ['multiRename', 'Multi-rename tool'],
    ['compare', 'Compare folders'], ['connect', 'Connect to a server (SFTP)'], ['quickView', 'Quick view (plays audio files)'], ['audioPlay', 'Play or pause audio in quick view', ['Space']],
    ['audioLoop', 'Loop audio in quick view'], ['recorder', 'Recorder: record what you hear or an input'], ['recRecord', 'Recorder: record, pause, continue'], ['recStop', 'Recorder: stop and save'], ['focusCmd', 'Command line'], ['cmdHistory', 'Command line history'], [null, 'Complete a file name in the command line', ['Tab']], ['nameToCmd', 'Name to command line'],
    ['pathToCmd', 'Full path to command line'],
  ]],
  ['Music', [
    ['musicPlay', 'Play the selected music (one file: the folder from there on); folders and .m3u playlists too'], ['musicEnqueue', 'Add the selected music to the queue'],
    ['musicToggle', 'Play or pause the music'], ['musicNext', 'Next track'], ['musicPrev', 'Previous track (or back to the start)'], ['musicQueue', 'Show the queue in the other panel'], ['musicFull', 'Music player: the queue in the whole window (Esc returns)'],
    ['musicSpectrum', 'Music player: show or hide the spectrum'], ['musicLevels', 'Music player: show or hide the level meters and loudness'],
    [null, 'Play a playlist (.m3u, .m3u8)', ['Enter']],
  ]],
  ['Tabs', [
    ['newTab', 'New tab (copy of this one; or double-click a tab)'], ['closeTab', 'Close tab', ['Middle-click']], ['reopenTab', 'Reopen closed tab'],
    ['closeOtherTabs', 'Close other tabs'], ['togglePin', 'Pin or unpin tab (a pinned tab opens other folders in a new tab)'],
    ['nextTab', 'Next tab'], ['prevTab', 'Previous tab'],
    ['moveTabLeft', 'Move tab left', ['Drag the tab']], ['moveTabRight', 'Move tab right'], [null, 'Move a tab to the other panel', ['Drag it onto that panel’s tabs']], ['jumpBack', 'Jump back to the tab’s home base'], ['setJumpPoint', 'Set the jump-back point here'],
  ]],
  ['View', [
    ['toggleHidden', 'Toggle hidden files'], ['sortName', 'Sort by name'], ['sortExt', 'Sort by extension'], ['sortDate', 'Sort by date'],
    ['sortSize', 'Sort by size'], ['zoomIn', 'Zoom in', ['Ctrl+wheel']], ['zoomOut', 'Zoom out'], ['zoomReset', 'Reset zoom'],
    ['preferences', 'Preferences (themes, zoom, file list, file colours, copy defaults)'], ['fileColors', 'File colours'],
    ['help', 'Command palette'], ['userGuide', 'User guide (PDF)'], ['report', 'Report a problem (opens a form on GitHub)'], ['about', 'About Qommander'], ['disclaimer', 'Disclaimer'],
    ['licence', 'Licence'], ['licences', 'Third-party licences'], ['quit', 'Exit'],
  ]],
];

const KEY_LABELS = { ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Delete: 'Del', Escape: 'Esc', PageUp: 'PgUp', PageDown: 'PgDn' };

/** "C-S-F5" → "Ctrl+Shift+F5". */
function keyLabel(name) {
  const mods = { C: 'Ctrl', A: 'Alt', S: 'Shift' };
  const parts = name.split(/-(?=.)/);
  const key = parts.pop();
  return [...parts.map((m) => mods[m]), KEY_LABELS[key] || key].join('+');
}

function keysFor(cmd) {
  const keymaps = [KEYMAP, Object.fromEntries(Object.entries(ZOOM_KEYS).map(([k, d]) => [k, ['zoomReset', 'zoomIn', 'zoomOut'].at(d)]))];
  return keymaps.flatMap((m) => Object.keys(m).filter((k) => m[k] === cmd).map(keyLabel));
}

/** Every command with its keys, filtered as you type; Enter runs one. */
/** A searchable list dialog (the palette, popular folders). Items have `text` (lower case) to
 *  match typed words against; `row(it, prev)` renders one row's inner HTML; `pick(it, ctx, e)`
 *  runs on Enter or a click; `remove(it)` on Delete, after which the row disappears. */
function pickList({ title, placeholder, hint, items, row, pick, remove, rowClass = () => '', buttons = [] }) {
  let shown = items, cur = 0;
  const render = (el) => {
    const list = $('.palette-list', el);
    list.innerHTML = shown.map((it, i) => `<div class="prow${i === cur ? ' cur' : ''}${rowClass(it)}" data-i="${i}">${row(it, shown[i - 1])}</div>`).join('')
      || '<div class="hint">Nothing matches</div>';
    list.querySelector('.cur')?.scrollIntoView({ block: 'nearest' });
  };
  modal({
    title,
    body: `<input class="palette-search" placeholder="${esc(placeholder)}" spellcheck="false">
      <div class="palette-list"></div>
      <div class="hint">${hint}</div>`,
    wide: true,
    buttons: [...buttons, { label: 'Close', value: 'ok' }],
    onOpen: (el, ctx) => {
      const input = $('.palette-search', el);
      input.addEventListener('input', () => {
        const words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
        shown = items.filter((it) => words.every((w) => it.text.includes(w)));
        cur = Math.max(0, shown.findIndex((it) => !rowClass(it).includes('info')));
        render(el);
      });
      $('.palette-list', el).addEventListener('click', (e) => {
        const r = e.target.closest('.prow');
        if (r) pick(shown[+r.dataset.i], ctx, e);
      });
      render(el);
      input.focus();
    },
    onKey: (e, ctx) => {
      const step = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10 }[e.key];
      if (step && shown.length) {
        cur = Math.max(0, Math.min(shown.length - 1, cur + step));
        render(ctx.el);
        return true;
      }
      if (e.key === 'Enter' && e.target.tagName !== 'BUTTON') { if (shown[cur]) pick(shown[cur], ctx, e); return true; }
      if (e.key === 'Delete' && remove && shown[cur] && e.target.selectionStart === e.target.value?.length) {
        const it = shown[cur];
        remove(it);
        items.splice(items.indexOf(it), 1);
        shown.splice(cur, 1);
        cur = Math.min(cur, shown.length - 1);
        render(ctx.el);
        return true;
      }
      return false;
    },
  });
}

/** Every command with its keys, filtered as you type; Enter runs one. */
function showHelp() {
  const items = PALETTE.flatMap(([group, cmds]) => cmds.map(([cmd, label, extra = []]) => {
    const keys = [...(cmd ? keysFor(cmd) : []), ...extra];
    return { group, cmd, label, keys, text: `${group} ${label} ${keys.join(' ')}`.toLowerCase() };
  }));
  pickList({
    title: 'Commands and keyboard shortcuts',
    placeholder: 'Search commands and keys, e.g. “tab” or “ctrl+q”',
    hint: '↑↓ choose, Enter runs, Esc closes. Grey rows are shortcuts that only work in the panels.',
    items,
    rowClass: (it) => (it.cmd ? '' : ' info'),
    row: (it, prev) => `<span class="pgroup">${it.group !== prev?.group ? esc(it.group) : ''}</span>`
      + `<span class="plabel">${esc(it.label)}</span><span class="pkeys">${it.keys.map((k) => `<kbd>${esc(k)}</kbd>`).join('')}</span>`,
    pick: (it, ctx) => {
      if (!it.cmd) return;
      ctx.close(null);
      run(it.cmd);
    },
    buttons: [{ label: 'User guide (PDF)', action: (ctx) => { ctx.close(null); openUserGuide(); } }, { label: 'About Qommander', action: (ctx) => { ctx.close(null); showAbout(); } }],
  });
}

// ── popular folders (Alt+↓) ────────────────────────────────────────────────

/** Weight of a visit by age, like zoxide: recent visits count more. */
function frecency([count, last]) {
  const hours = (Date.now() - last) / 3.6e6;
  return count * (hours < 1 ? 4 : hours < 24 ? 2 : hours < 168 ? 0.5 : 0.25);
}

function recordVisit(path) {
  if (path === '/' || path === homeDir || isRemote(path)) return;
  const v = settings.visits;
  v[path] = [(v[path]?.[0] || 0) + 1, Date.now()];
  const paths = Object.keys(v);
  if (paths.length > 300) {
    paths.sort((a, b) => frecency(v[a]) - frecency(v[b]));
    for (const p of paths.slice(0, paths.length - 300)) delete v[p];
  }
}

/** [path, score] of the folders you go to most (here and, via zoxide, in the shell), best first. */
async function frequentFolders() {
  const [zoxide, existing] = await Promise.all([
    invoke('zoxide_dirs').catch(() => []),
    invoke('existing_dirs', { paths: Object.keys(settings.visits) }).catch(() => Object.keys(settings.visits)),
  ]);
  const scores = new Map(zoxide);
  // Folders that are gone stay remembered, in case they come back (a drive that's plugged in later).
  for (const path of existing) scores.set(path, (scores.get(path) || 0) + frecency(settings.visits[path]));
  const hidden = new Set(settings.popularHidden);
  return [...scores].filter(([path]) => !hidden.has(path) && path !== homeDir && path !== '/').sort((a, b) => b[1] - a[1]);
}

/** Popular folders: the folders you go to most (here and, via zoxide, in the shell). */
async function showPopular() {
  const items = (await frequentFolders()).slice(0, 100)
    .map(([path, score]) => ({ path, score, text: tildePath(path).toLowerCase() }));
  const top = items[0]?.score || 1;
  const pane = P();
  pickList({
    title: 'Popular folders',
    placeholder: 'Type part of a path, e.g. “dev lib”',
    hint: 'Ranked by how often and how recently you go there, in Qommander and (through zoxide) in the shell.'
      + ' Enter opens, Ctrl+Enter opens in a new tab, Delete hides a folder from this list.',
    items,
    row: (it) => `<span class="pbar" style="--w:${Math.max(4, Math.round((it.score / top) * 100))}%"></span>`
      + `<span class="plabel"><b>${esc(baseName(it.path))}</b> <span class="ppath">${esc(tildePath(parentOf(it.path)))}</span></span>`,
    pick: (it, ctx, e) => {
      ctx.close(null);
      if (e.ctrlKey) addTab(pane);
      loadDir(pane, it.path);
    },
    remove: (it) => {
      settings.popularHidden.push(it.path);
      delete settings.visits[it.path];
      saveState();
    },
  });
}

// ── go to file / folder (Ctrl+G, Alt+C) ────────────────────────────────────

/** `text` with the characters at `indices` (code point positions) in bold, the folder part dimmed. */
function fuzzyHtml(text, indices) {
  const chars = Array.from(text);
  const hit = new Set(indices);
  const cut = chars.lastIndexOf('/', chars.length - 2) + 1;
  const part = (from, to) => {
    let out = '';
    for (let i = from; i < to;) {
      let j = i;
      while (j < to && hit.has(j) === hit.has(i)) j++;
      const s = esc(chars.slice(i, j).join(''));
      out += hit.has(i) ? `<b>${s}</b>` : s;
      i = j;
    }
    return out;
  };
  return `<span class="fzdir">${part(0, cut)}</span>${part(cut, chars.length)}`;
}

/** Search tips in Go to file / folder (F1): an example query and what it finds. */
const FUZZY_TIPS = {
  common: [
    ['Fuzzy (letters in order)', null],
    ["'draft", 'contains exactly “draft”'],
    ['^docs', 'path starts with docs'],
    ['!test', 'leaves out names containing “test”'],
    ['Wildcard masks (on the whole name, any case)', null],
  ],
  files: [
    ['qcmdrs', 'letters in order: finds qommander/src/cmd.rs'],
    ['src main', 'several words: each must match'],
    ['.pdf$', 'path ends with .pdf'],
    ['*.wav', 'every name ending in .wav'],
    ['*mix*', '“mix” anywhere in the name'],
    ['IMG_????.jpg', '? is one character: IMG_0042.jpg, not IMG_42.jpg'],
    ['take[0-9].*', '[…] is one of the characters: take1.wav, take7.aif'],
    ['*.wav kick', 'mask + fuzzy word: WAV files, best “kick” first'],
    ['!*.tmp', 'leaves out names that fit the mask'],
    ['src/*.rs', 'with a / the mask fits the whole path'],
  ],
  dirs: [
    ['dev lib', 'letters in order, several words: each must match'],
    ['music$', 'path ends with music'],
    ['*backup*', '“backup” anywhere in the folder name'],
    ['20??-*', 'folders named like 2026-11 trip'],
    ['*photo* !*cache*', 'two masks: with “photo”, without “cache”'],
    ['*/projects/*', 'with a / the mask fits the whole path'],
  ],
};

/** A query's words as Go to file reads them (as split_query in src/fuzzy.rs): masks and fuzzy words. */
function fuzzyTerms(q) {
  const terms = [];
  let cur = '';
  for (let i = 0; i < q.length; i++) {
    if (q[i] === '\\' && i + 1 < q.length) cur += q[i] + q[++i];
    else if (q[i] === ' ') { if (cur) terms.push(cur); cur = ''; }
    else cur += q[i];
  }
  if (cur) terms.push(cur);
  return terms.map((t) => ({ text: t, mask: /[*?]/.test(t.replace(/^!+/, '')) }));
}

/** fzf in a dialog: every name under the panel's folder (or the whole computer, Ctrl+D), ranked as
 *  you type. Go to folder (`dirsOnly`) lists folders, the ones you go to often first. */
async function fuzzyJump(dirsOnly) {
  const what = dirsOnly ? 'Go to folder' : 'Go to file';
  if (notOnServer(what)) return;
  const pane = P();
  const root = realDir(T(pane));
  const boosts = dirsOnly ? await frequentFolders() : [];
  const LIMIT = 200;
  let id = null, seq = 0, hits = [], cur = 0, query = '', shownQuery = null, timer = 0, page = null, closed = false, wholeDisk = false;
  const marked = new Map();
  let dlg = null;
  // Search tips (F1): examples to try, in place of the matches.
  const tips = [...FUZZY_TIPS.common.slice(0, 1), ...FUZZY_TIPS[dirsOnly ? 'dirs' : 'files'].filter((t) => !/[*?]/.test(t[0])),
    ...FUZZY_TIPS.common.slice(1), ...FUZZY_TIPS[dirsOnly ? 'dirs' : 'files'].filter((t) => /[*?]/.test(t[0]))];
  let showTips = false, tipCur = 1;

  modal({
    title: what,
    wide: true,
    body: `<input class="palette-search" placeholder="${dirsOnly ? 'Type part of a folder path, e.g. “dev lib”' : 'Type letters of the name, e.g. “qcmdrs” finds qommander/cmd.rs'}" spellcheck="false">
      <div class="fz-scope hint"></div>
      <div class="fz-parse hint" hidden></div>
      <div class="palette-list fz-list"></div>
      <div class="hint">Enter ${dirsOnly ? 'opens the folder' : 'goes to the file'} · Ctrl+Enter ${dirsOnly ? 'opens it in a new tab' : 'opens it in its program'} · Tab marks · Alt+Enter puts the marked (or all) in a results panel
        · <a href="#" class="fz-tips-link">Search tips</a> (F1): <code>'exact</code> <code>^start</code> <code>!not</code>, masks like <code>*.wav</code></div>`,
    buttons: [{ label: 'Results to panel', action: () => toPanel() }, { label: 'Close', value: 'ok' }],
    onOpen: (el, ctx) => {
      const input = $('.palette-search', el);
      input.addEventListener('input', () => { query = input.value; showTips = false; ask(); });
      $('.fz-list', el).addEventListener('click', (e) => {
        const row = e.target.closest('.prow');
        if (row?.dataset.tip) { tipCur = +row.dataset.tip; useTip(); } else if (row) { cur = +row.dataset.i; go(e); }
      });
      $('.fz-scope', el).addEventListener('click', (e) => { if (e.target.closest('a')) { e.preventDefault(); toggleScope(); } });
      el.addEventListener('click', (e) => { if (e.target.closest('.fz-tips-link')) { e.preventDefault(); toggleTips(); } });
      dlg = ctx;
      input.focus();
      start();
    },
    onKey: (e) => {
      if (e.key === 'F1') { toggleTips(); return true; }
      const step = { ArrowDown: 1, ArrowUp: -1, PageDown: 12, PageUp: -12 }[e.key];
      if (showTips) {
        if (step) {
          let i = Math.max(0, Math.min(tips.length - 1, tipCur + step));
          while (tips[i]?.[1] === null) i += step > 0 ? 1 : -1;
          if (tips[i]) tipCur = i;
          render();
          return true;
        }
        if (e.key === 'Enter' && e.target.tagName !== 'BUTTON') { useTip(); return true; }
        if (e.key === 'Escape') { toggleTips(); return true; }
      }
      if (step) { move(step); return true; }
      if (e.key === 'Tab') {
        const h = hits[cur];
        if (h) marked.has(h.path) ? marked.delete(h.path) : marked.set(h.path, h);
        move(e.shiftKey ? -1 : 1);
        return true;
      }
      if (e.key === 'Enter' && e.target.tagName !== 'BUTTON') { go(e); return true; }
      if (e.ctrlKey && e.key.toLowerCase() === 'd') { toggleScope(); return true; }
      return false;
    },
  }).then(() => {
    closed = true;
    clearTimeout(timer);
    if (id) invoke('fuzzy_close', { id });
  });

  async function start() {
    if (id) invoke('fuzzy_close', { id });
    id = null;
    hits = [];
    render();
    try {
      id = await invoke('fuzzy_open', { root, dirs: dirsOnly, hidden: settings.showHidden, wholeDisk, boosts });
    } catch (e) { toast(e, true); return; }
    if (closed) { invoke('fuzzy_close', { id }); return; }
    ask();
  }
  function toggleScope() {
    wholeDisk = !wholeDisk;
    start();
  }
  /** Asks for the best matches; again every moment while names are still coming in. */
  async function ask() {
    clearTimeout(timer);
    if (!id) return;
    const my = ++seq, q = query;
    let p;
    try { p = await invoke('fuzzy_query', { id, query: q, limit: LIMIT }); } catch { return; }
    if (my !== seq || closed) return;
    const keep = q === shownQuery ? hits[cur]?.path : null;
    page = p;
    hits = p.hits;
    cur = keep ? Math.max(0, hits.findIndex((h) => h.path === keep)) : 0;
    shownQuery = q;
    render();
    if (p.scanning) timer = setTimeout(ask, 150);
  }
  function move(step) {
    if (!hits.length) return;
    cur = Math.max(0, Math.min(hits.length - 1, cur + step));
    render();
  }
  function toggleTips() {
    showTips = !showTips;
    $('.palette-search', dlg.el).focus();
    render();
  }
  /** Puts the chosen example in the search box and searches. */
  function useTip() {
    const t = tips[tipCur];
    if (!t || t[1] === null) return;
    showTips = false;
    setQuery(t[0]);
  }
  function setQuery(q) {
    const input = $('.palette-search', dlg.el);
    input.value = query = q;
    input.focus();
    ask();
    render();
  }
  /** For masks that find nothing: opened up, as a mask must fit the whole name. IMG_???? becomes
   *  IMG_????*, way* becomes *way*; *.tmp is left as it is (clearly meant as an ending). */
  function looser() {
    const terms = fuzzyTerms(query);
    let changed = false;
    const out = terms.map(({ text, mask }) => {
      if (!mask || text.startsWith('!') || text.includes('/')) return text;
      const t = text.startsWith('*') ? text : text.endsWith('*') ? `*${text}` : `${text}*`;
      changed ||= t !== text;
      return t;
    });
    return changed ? out.join(' ') : null;
  }
  /** How the query is read, once it holds a mask. */
  function parseHtml() {
    const terms = fuzzyTerms(query);
    if (!terms.some((t) => t.mask)) return '';
    const groups = [['Mask on the name', (t) => t.mask && !t.text.startsWith('!') && !t.text.includes('/')],
      ['Mask on the path', (t) => t.mask && !t.text.startsWith('!') && t.text.includes('/')],
      ['Leaves out', (t) => t.mask && t.text.startsWith('!')], ['Fuzzy', (t) => !t.mask]];
    return groups.map(([label, f]) => {
      const ts = terms.filter(f);
      return ts.length ? `${label}: ${ts.map((t) => `<code>${esc(t.text)}</code>`).join(' ')}` : '';
    }).filter(Boolean).join(' · ');
  }
  function render() {
    const el = dlg?.el;
    if (!el) return;
    const list = $('.fz-list', el);
    const parse = $('.fz-parse', el);
    parse.innerHTML = showTips ? '' : parseHtml();
    parse.hidden = !parse.innerHTML;
    $('.fz-tips-link', el).textContent = showTips ? 'Hide search tips' : 'Search tips';
    if (showTips) {
      while (tips[tipCur]?.[1] === null) tipCur++;
      list.innerHTML = tips.map(([q, what], i) => (what === null
        ? `<div class="fz-tiphead">${esc(q)}</div>`
        : `<div class="prow fz fz-tip${i === tipCur ? ' cur' : ''}" data-tip="${i}"><code>${esc(q)}</code><span>${esc(what)}</span></div>`)).join('')
        + `<div class="hint fz-tipfoot">Enter or a click tries the example · Capital letters in fuzzy words match only capitals · F1 or Esc goes back</div>`;
      list.querySelector('.cur')?.scrollIntoView({ block: 'nearest' });
    } else {
      const loose = page && !page.scanning && !hits.length ? looser() : null;
      list.innerHTML = hits.map((h, i) => `<div class="prow fz${i === cur ? ' cur' : ''}${marked.has(h.path) ? ' marked' : ''}" data-i="${i}" title="${esc(h.path)}">`
        + `${h.isDir ? ICON_DIR : ICON_FILE}<span class="fzpath">${fuzzyHtml(h.text + (h.isDir ? '/' : ''), h.indices)}</span></div>`).join('')
        || `<div class="hint">${page && !page.scanning ? 'Nothing matches' : 'Reading names…'}${loose
          ? `. A mask must fit the whole name: try <a href="#" class="fz-loose"><code>${esc(loose)}</code></a>` : ''}</div>`;
      $('.fz-loose', list)?.addEventListener('click', (e) => { e.preventDefault(); setQuery(loose); });
      list.querySelector('.cur')?.scrollIntoView({ block: 'nearest' });
    }
    const n = (v) => v.toLocaleString();
    const where = wholeDisk ? 'the whole computer (other drives in /media left out)' : esc(tildePath(root));
    $('.fz-scope', el).innerHTML = `${page ? `${n(page.matched)} of ${n(page.total)} ${dirsOnly ? 'folders' : 'names'}` : 'Starting'} in ${where}`
      + `${page?.scanning ? ' · reading…' : ''}${page?.capped ? ' · stopped at 3 million names' : ''}${marked.size ? ` · ${marked.size} marked` : ''}`
      + ` · <a href="#">${wholeDisk ? 'Only this folder' : 'Whole computer'}</a> (Ctrl+D)`;
  }
  function go(e) {
    if (e.altKey) return toPanel();
    const h = hits[cur];
    if (!h) return;
    dlg.close(null);
    if (e.ctrlKey) {
      if (!h.isDir) return editFile(h.path, true);
      addTab(pane);
    }
    if (h.isDir) loadDir(pane, h.path);
    else loadDir(pane, parentOf(h.path), { focus: baseName(h.path) });
  }
  /** The marked names, or else every match (up to 10 000), as a results panel. */
  async function toPanel() {
    let paths = [...marked.keys()];
    if (!paths.length && id) {
      try { paths = (await invoke('fuzzy_query', { id, query, limit: 10000 })).hits.map((h) => h.path); } catch (e) { toast(e, true); return; }
    }
    if (!paths.length) return;
    dlg.close(null);
    openResults(pane, paths);
  }
}

/** The deepest folder that holds all of `paths`. */
function commonDir(paths) {
  let dir = parentOf(paths[0]);
  for (const p of paths) while (dir !== '/' && !p.startsWith(dir.endsWith('/') ? dir : `${dir}/`)) dir = parentOf(dir);
  return dir;
}

/** A results panel: `paths` from anywhere under one folder, in a new tab, named by their path from
 *  that folder. Files in it work as anywhere else; Backspace (or ..) shows the folder itself. */
async function openResults(pane, paths) {
  const root = commonDir(paths);
  const tab = newTab(root, { ...T(pane).sort });
  tab.list = { paths };
  pane.tabs.splice(pane.cur + 1, 0, tab);
  pane.cur++;
  pane.rendered = '';
  setActive(pane.id);
  await loadDir(pane, root);
  saveState();
}

// The version is dialog text rather than part of the splash, so it never goes stale.
async function showAbout() {
  const [version, tauri] = await Promise.all([window.__TAURI__.app.getVersion(), window.__TAURI__.app.getTauriVersion()]);
  modal({
    title: 'About Qommander',
    body: `<img class="splash" src="about-splash.png" srcset="about-splash.png 1x, about-splash@2x.png 2x" width="560" height="340" alt="Qommander">
      <div class="about-version">Version ${esc(version)} · Tauri ${esc(tauri)}</div>
      <div class="about-legal">© 2026 Daniel Sandberg (QutritLogic). Free software under the GNU GPL v3 or later, used at your own risk. New versions at qutrit.se/qommander.</div>`,
    buttons: [
      { label: 'User guide', action: () => openUserGuide() },
      { label: 'Report a problem…', action: () => reportProblem() },
      { label: 'Licence', action: () => showLegal('license') },
      { label: 'Disclaimer', action: () => showDisclaimer() },
      { label: 'Third-party licences', action: () => showLegal('licences') },
      { label: 'Close', value: 'ok', cls: 'primary' },
    ],
  });
}

// ── user guide, licence and disclaimer ─────────────────────────────────────

/** Opens the bug-report form on GitHub, with the version and the system filled in. */
function reportProblem() {
  invoke('report_problem').then(() => toast('The bug-report form opens in your browser')).catch((e) => toast(e, true));
}

const openUserGuide = () => invoke('open_user_guide').then(() => toast('Opening the user guide (PDF)…')).catch((e) => toast(e, true));

/** DISCLAIMER.md as paragraphs. With `accept` (the first start) it can only be agreed to or quit. */
async function showDisclaimer(accept = false) {
  const text = await invoke('legal_text', { which: 'disclaimer' });
  const blocks = text.split(/\n\s*\n/).map((b) => b.trim()).filter((b) => b && !b.startsWith('# '))
    .map((b) => (b.startsWith('## ') ? `<h3>${esc(b.slice(3))}</h3>` : `<p>${esc(b.replace(/\s*\n\s*/g, ' '))}</p>`)).join('');
  const r = await modal({
    title: text.match(/^# (.+)$/m)?.[1] || 'Disclaimer',
    body: `${accept ? `<p class="disclaimer-intro">Qommander copies, moves, overwrites and deletes files, and an operation can't always be undone.
        Please read and accept the following before using it.</p>` : ''}
      <div class="disclaimer-text">${blocks}</div>
      ${accept ? '<label class="check disclaimer-agree"><input type="checkbox" name="agree"> I have read and agree to this disclaimer, and I use Qommander at my own risk.</label>' : ''}`,
    buttons: accept
      ? [{ label: 'Quit', value: 'quit' }, { label: 'I agree', value: 'agree', cls: 'primary', action: (ctx) => { if ($('[name=agree]', ctx.el).checked) ctx.close('agree'); else toast('Tick the box first', true); } }]
      : [{ label: 'Close', value: 'ok', cls: 'primary' }],
    // On the first start Esc does nothing: the user has to choose.
    onKey: (e) => accept && e.key === 'Escape',
    onOpen: (el) => {
      if (!accept) return $('button.primary', el).focus();
      const agree = $('[name=agree]', el), ok = $('button.primary', el);
      const sync = () => { ok.disabled = !agree.checked; };
      agree.addEventListener('change', sync);
      sync();
      agree.focus();
    },
  });
  if (!accept) return;
  if (r?.value === 'agree') await invoke('accept_disclaimer').catch((e) => toast(e, true));
  else appWindow.close();
}

/** The licence, or the licences of the libraries and themes Qommander includes. */
async function showLegal(which) {
  const text = await invoke('legal_text', { which }).catch((e) => String(e));
  modal({
    title: which === 'license' ? 'GNU General Public License, version 3' : 'Third-party licences',
    wide: which !== 'license',
    body: `<div class="viewer-body legal-text"><pre>${esc(text)}</pre></div>`,
    buttons: [{ label: 'Close', value: 'ok', cls: 'primary' }],
  });
}

// ── commands and keymap ────────────────────────────────────────────────────

const page = () => Math.max(1, Math.floor(P().listEl.clientHeight / ROW_H) - 1);

/** Shift-movement selects the rows passed over. */
function selectMove(to) {
  const pane = P();
  const tab = T(pane);
  const target = Math.max(0, Math.min(tab.entries.length - 1, to));
  const on = !tab.selected.has(tab.entries[tab.cursor]?.name);
  const [a, b] = target > tab.cursor ? [tab.cursor, target - 1] : [target + 1, tab.cursor];
  for (let i = a; i <= b; i++) setSelected(tab, tab.entries[i], on);
  if (target === tab.cursor || target === 0 || target === tab.entries.length - 1) setSelected(tab, tab.entries[target], on);
  setCursor(pane, target);
}

const COMMANDS = {
  up: () => setCursor(P(), T().cursor - 1),
  down: () => setCursor(P(), T().cursor + 1),
  pageUp: () => setCursor(P(), T().cursor - page()),
  pageDown: () => setCursor(P(), T().cursor + page()),
  top: () => setCursor(P(), 0),
  bottom: () => setCursor(P(), T().entries.length - 1),
  selUp: () => selectMove(T().cursor - 1),
  selDown: () => selectMove(T().cursor + 1),
  selPageUp: () => selectMove(T().cursor - page()),
  selPageDown: () => selectMove(T().cursor + page()),
  selTop: () => selectMove(0),
  selBottom: () => selectMove(T().entries.length - 1),
  open: openCursor,
  parent: goParent,
  back: () => goHistory(-1),
  forward: () => goHistory(1),
  home: () => loadDir(P(), '~'),
  root: () => loadDir(P(), '/'),
  switchPane: () => setActive(other(active)),
  toggleSel: () => { toggleSelected(T(), cursorEntry()); setCursor(P(), T().cursor + 1); },
  toggleSelSize: () => {
    // Like in music software, Space plays and pauses while quick view shows audio (Insert still selects).
    if (settings.spacePlays && (player.el?.isConnected || multi.el?.isConnected)) return toggleAudioPlay();
    const pane = P(), tab = T(pane), e = cursorEntry(pane);
    toggleSelected(tab, e);
    if (e?.isDir && e !== UP_ENTRY && tab.selected.has(e.name) && !tab.dirSizes.has(e.name)) calcSize(pane, e);
    setCursor(pane, tab.cursor);
  },
  selectAll: () => { const t = T(); t.entries.forEach((e) => setSelected(t, e, true)); setCursor(P(), t.cursor); },
  deselectAll: () => { T().selected.clear(); setCursor(P(), T().cursor); },
  selectPattern: () => selectByMask(true),
  deselectPattern: () => selectByMask(false),
  invertSel: () => { const t = T(); t.entries.forEach((e) => !e.isDir && toggleSelected(t, e)); setCursor(P(), t.cursor); },
  escape: () => { if (T().selected.size) COMMANDS.deselectAll(); },
  rename: renameCursor,
  view: viewCursor,
  edit: () => { const e = cursorEntry(); if (e && !e.isDir) editFile(join(T().path, e.name)); },
  newFile,
  copy: () => copyOrMove('copy'),
  copySame: () => { const e = cursorEntry(); if (e && e !== UP_ENTRY) transferDialog('copy', [e], [join(T().path, e.name)], join(T().path, `Copy of ${e.name}`)); },
  move: () => copyOrMove('move'),
  mkdir: makeDir,
  delete: () => deleteTargets(false),
  deletePerm: () => deleteTargets(true),
  terminal: () => notOnServer('The terminal') || invoke('open_terminal', { dir: realDir(), command: settings.terminal || null }).catch((e) => toast(e, true)),
  pack: packDialog,
  unpack: unpackCursor,
  quit: async () => { if (rec.mode !== 'idle') await recStop(); appWindow.close(); },
  recorder: () => toggleRecorder(),
  recRecord: () => recRecord(),
  recStop: () => recStop(),
  search: searchDialog,
  compare: compareDirs,
  multiRename,
  quickView: () => toggleQuickView(),
  audioPlay: toggleAudioPlay,
  musicPlay: () => musicPlaySelection(),
  musicEnqueue: () => musicPlaySelection(true),
  musicToggle,
  musicNext,
  musicPrev,
  musicQueue: () => toggleQueueView(),
  musicFull: () => toggleMusicFull(),
  musicSpectrum: () => toggleAnalysis('spec'),
  musicLevels: () => toggleAnalysis('lev'),
  audioLoop: toggleAudioLoop,
  swap: swapPanes,
  refresh: () => refresh(P(), false),
  toggleHidden: () => setShowHidden(!settings.showHidden),
  newTab: () => addTab(P()),
  closeTab: () => closeTab(P()),
  nextTab: () => switchTab(P(), (P().cur + 1) % P().tabs.length),
  prevTab: () => switchTab(P(), (P().cur - 1 + P().tabs.length) % P().tabs.length),
  moveTabLeft: () => moveTabBy(P(), -1),
  moveTabRight: () => moveTabBy(P(), 1),
  reopenTab,
  closeOtherTabs: () => closeOtherTabs(P()),
  togglePin: () => togglePin(),
  jumpBack,
  setJumpPoint,
  openInLeft: () => openInPane('left'),
  openInRight: () => openInPane('right'),
  openInOther: () => openInPane(other(active)),
  checksumCreate: () => createChecksums(),
  checksumVerify: () => verifyChecksums(),
  syncOther,
  folderHistory: showFolderHistory,
  cmdHistory: () => showCmdHistory(),
  connect: () => connectDialog(),
  places: () => { const r = P().pathEl.getBoundingClientRect(); showPlaces(P(), r.left, r.bottom + 2); },
  placesLeft: () => { setActive('left'); COMMANDS.places(); },
  placesRight: () => { setActive('right'); COMMANDS.places(); },
  favourite: toggleFavourite,
  popular: showPopular,
  goToFile: () => fuzzyJump(false),
  goToFolder: () => fuzzyJump(true),
  focusPath: () => { P().pathEl.focus(); P().pathEl.select(); },
  focusCmd: () => $('#cmd-input').focus(),
  nameToCmd: () => appendToCmd(cursorEntry()?.name),
  pathToCmd: () => { const e = cursorEntry(); if (e) appendToCmd(join(T().path, e.name)); },
  copyPaths: () => { const p = targetPaths(); if (p.length) copyText(p.join('\n')).then(() => toast(`Copied ${p.length} path(s)`)); },
  clipCopy: () => clipStore('copy'),
  clipCut: () => clipStore('cut'),
  clipPaste,
  sortName: () => setSort(P(), 'name'),
  sortExt: () => setSort(P(), 'ext'),
  sortDate: () => setSort(P(), 'date'),
  sortSize: () => setSort(P(), 'size'),
  calcAllSizes,
  help: showHelp,
  zoomIn: () => stepZoom(1),
  zoomOut: () => stepZoom(-1),
  zoomReset: () => applyZoom(1),
  about: showAbout,
  userGuide: openUserGuide,
  disclaimer: () => showDisclaimer(),
  licence: () => showLegal('license'),
  report: () => reportProblem(),
  licences: () => showLegal('licences'),
  filter: () => openFilter(),
  filterName: () => openFilter(P(), 'name'),
  preferences: () => showPreferences(),
  fileColors: showFileColors,
  userMenu: showUserMenu,
  userMenuEdit: editUserMenu,
};

const KEYMAP = {
  ArrowUp: 'up', ArrowDown: 'down', PageUp: 'pageUp', PageDown: 'pageDown', Home: 'top', End: 'bottom',
  'S-ArrowUp': 'selUp', 'S-ArrowDown': 'selDown', 'S-PageUp': 'selPageUp', 'S-PageDown': 'selPageDown', 'S-Home': 'selTop', 'S-End': 'selBottom',
  Enter: 'open', Backspace: 'parent', 'C-PageUp': 'parent', Tab: 'switchPane', 'S-Tab': 'switchPane',
  'A-ArrowLeft': 'back', 'A-ArrowRight': 'forward', 'C-`': 'home', 'C-\\': 'root',
  Insert: 'toggleSel', Space: 'toggleSelSize', 'C-A': 'selectAll', '+': 'selectPattern', '-': 'deselectPattern', '*': 'invertSel', Escape: 'escape',
  F1: 'help', 'S-F1': 'userGuide', F2: 'rename', 'S-F6': 'rename', F3: 'view', F4: 'edit', 'S-F4': 'newFile', F5: 'copy', 'S-F5': 'copySame', F6: 'move', F7: 'mkdir',
  F8: 'delete', Delete: 'delete', 'S-F8': 'deletePerm', 'S-Delete': 'deletePerm', F9: 'terminal', F10: 'quit',
  // Cinnamon grabs Alt+F7 / Alt+F1 / Alt+F2 for the window manager, so each has an alternative.
  'A-F7': 'search', 'C-S-F': 'search', 'C-F': 'filter', 'C-I': 'filterName', 'S-F2': 'compare', 'C-M': 'multiRename', 'C-Q': 'quickView', 'C-P': 'audioPlay', 'C-S-P': 'audioLoop', 'C-U': 'swap', 'C-R': 'refresh', 'C-H': 'toggleHidden',
  'C-T': 'newTab', 'C-W': 'closeTab', 'C-S-T': 'reopenTab', 'C-J': 'jumpBack', 'C-S-J': 'setJumpPoint', 'C-Tab': 'nextTab', 'C-S-Tab': 'prevTab', 'C-S-PageUp': 'moveTabLeft', 'C-S-PageDown': 'moveTabRight', 'C-ArrowLeft': 'openInLeft', 'C-ArrowRight': 'openInRight',
  'C-F2': 'userMenu', 'C-G': 'goToFile', 'A-C': 'goToFolder',
  'A-Enter': 'musicPlay', 'A-Q': 'musicEnqueue', 'A-M': 'musicToggle', 'A-N': 'musicNext', 'A-B': 'musicPrev', 'A-S-Q': 'musicQueue', 'A-S-M': 'musicFull',
  'C-K': 'checksumCreate', 'C-S-K': 'checksumVerify', 'C-S-R': 'recorder', 'A-R': 'recRecord', 'A-S': 'recStop',
  'A-O': 'openInOther', 'A-I': 'syncOther', 'A-S-H': 'folderHistory', 'A-H': 'cmdHistory',
  'A-F5': 'pack', 'A-P': 'pack', 'A-F9': 'unpack', 'A-U': 'unpack', 'C-D': 'places', 'C-B': 'favourite', 'A-ArrowDown': 'popular', 'A-F1': 'placesLeft', 'A-F2': 'placesRight', 'A-1': 'placesLeft', 'A-2': 'placesRight', 'C-L': 'focusPath', 'C-E': 'focusCmd', 'C-Enter': 'nameToCmd', 'C-S-Enter': 'pathToCmd',
  'C-S-C': 'copyPaths', 'C-C': 'clipCopy', 'C-X': 'clipCut', 'C-V': 'clipPaste',
  'C-,': 'preferences', 'C-N': 'connect', 'C-F3': 'sortName', 'C-F4': 'sortExt', 'C-F5': 'sortDate', 'C-F6': 'sortSize', 'A-S-Enter': 'calcAllSizes',
};

/** "C-S-F5" style name. Shift is dropped for symbols, where it is part of the character. */
function keyName(e) {
  let k = e.key === ' ' ? 'Space' : e.key;
  if (k.length === 1) k = k.toUpperCase();
  const symbol = e.key.length === 1 && !/\p{L}/u.test(e.key);
  return (e.ctrlKey ? 'C-' : '') + (e.altKey ? 'A-' : '') + (e.shiftKey && !symbol ? 'S-' : '') + k;
}

/** Keys that are a dead key or need AltGr on many layouts (` and \ on a Swedish keyboard):
 *  with Ctrl, the key where a US keyboard has them works too (§ and ' on a Swedish one). */
const KEY_BY_POSITION = { Backquote: '`', Backslash: '\\' };
function keyCommand(e) {
  const cmd = KEYMAP[keyName(e)];
  if (cmd || !e.ctrlKey || e.altKey || !KEY_BY_POSITION[e.code]) return cmd;
  return KEYMAP[`C-${KEY_BY_POSITION[e.code]}`];
}

function run(cmd) {
  closeMenu();
  Promise.resolve(COMMANDS[cmd]?.()).catch((e) => toast(e, true));
}

document.addEventListener('keydown', (e) => {
  // Keys pressed while Qommander starts, before the panels exist, wait for nothing.
  if (!panes.left || !panes.right) return;
  if (zoomKey(e)) return;
  // A menu can be open over a dialog (e.g. the file colour picker), so it gets keys first.
  if (menu) return menuKey(e);
  if (modalStack.length) return modalStack.at(-1).onKey(e);
  if (e.target.tagName === 'INPUT' || e.target.tagName === 'SELECT') return;
  const pane = P();
  if (e.key === 'Escape' && pane.reading && stopReading(pane)) { e.preventDefault(); return; }
  if (pane.queueView && queueKey(e)) { e.preventDefault(); return; }
  if (pane.qs && quickSearchKey(pane, e)) { e.preventDefault(); return; }
  const cmd = keyCommand(e);
  if (cmd) {
    e.preventDefault();
    run(cmd);
  } else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
    e.preventDefault();
    pane.qs = { text: '' };
    quickSearchKey(pane, e);
  }
});

// ── command line ───────────────────────────────────────────────────────────

const cmdInput = $('#cmd-input');
const CMD_HISTORY_MAX = 200;
let cmdPos = 0;

/** Remembers a command line, newest last; running one again moves it to the end. */
function rememberCmd(line) {
  const h = settings.cmdHistory;
  const i = h.indexOf(line);
  if (i >= 0) h.splice(i, 1);
  h.push(line);
  if (h.length > CMD_HISTORY_MAX) h.splice(0, h.length - CMD_HISTORY_MAX);
  cmdPos = h.length;
  saveState();
}

/** Alt+H: earlier command lines, newest first. Enter puts one on the command line to run or change. */
function showCmdHistory() {
  const items = settings.cmdHistory.map((line) => ({ line, text: line.toLowerCase() })).reverse();
  pickList({
    title: 'Command line history',
    placeholder: 'Type part of a command',
    hint: 'Enter puts the command on the command line, ready to run or change. Delete removes it from the list.',
    items,
    row: (it) => `<span class="plabel"><code>${esc(it.line)}</code></span>`,
    pick: (it, ctx) => {
      ctx.close(null);
      cmdInput.value = it.line;
      cmdPos = settings.cmdHistory.lastIndexOf(it.line);
      cmdInput.focus();
    },
    remove: (it) => {
      const h = settings.cmdHistory;
      h.splice(h.lastIndexOf(it.line), 1);
      cmdPos = h.length;
      saveState();
    },
  });
}

const shellEscape = (name) => name.replace(/([\s'"$&|;<>()*?\\`!#~{}[\]])/g, '\\$1');

/** Tab: completes the file or folder name before the caret, like a shell. Several matches
 *  complete as far as they agree, then a menu offers them. */
async function completeCmd() {
  const caret = cmdInput.selectionStart;
  const line = cmdInput.value;
  // The word before the caret: back to a space that isn't escaped with a backslash.
  let start = caret;
  while (start > 0 && !(/\s/.test(line[start - 1]) && line[start - 2] !== '\\')) start--;
  const word = line.slice(start, caret).replace(/\\(.)/g, '$1');
  const slash = word.lastIndexOf('/');
  const dirPart = slash >= 0 ? word.slice(0, slash + 1) : '';
  const prefix = word.slice(slash + 1);
  let dir = dirPart.replace(/^~(?=\/|$)/, homeDir);
  if (!dir.startsWith('/')) {
    if (isRemote(realDir())) return; // commands run on this computer, so only absolute paths complete
    dir = dir ? join(realDir(), dir) : realDir();
  }
  let res;
  try { res = await invoke('list_dir', { path: dir, showHidden: settings.showHidden || prefix.startsWith('.') }); } catch { return; }
  const hits = res.entries.filter((e) => e.name.startsWith(prefix)).sort((a, b) => a.name.localeCompare(b.name));
  if (!hits.length) return;
  const insert = (text) => {
    cmdInput.setRangeText(text, start, caret, 'end');
    cmdInput.focus();
  };
  // A leading ~ stays unescaped, so the shell still expands it.
  const esc2 = (text) => shellEscape(text).replace(/^\\~/, '~');
  const full = (e) => esc2(dirPart + e.name) + (e.isDir ? '/' : ' ');
  if (hits.length === 1) return insert(full(hits[0]));
  let common = hits[0].name;
  for (const e of hits) while (!e.name.startsWith(common)) common = common.slice(0, -1);
  if (common.length > prefix.length) return insert(esc2(dirPart + common));
  const r = cmdInput.getBoundingClientRect();
  showMenu(hits.slice(0, 200).map((e) => ({ label: e.isDir ? `${e.name}/` : e.name, action: () => insert(full(e)) })), r.left, r.top);
  menu.el.style.top = `${Math.max(6, r.top - menu.el.getBoundingClientRect().height - 4)}px`;
}

cmdInput.addEventListener('focus', () => { if (!cmdInput.value) cmdPos = settings.cmdHistory.length; });

function appendToCmd(text) {
  if (!text) return;
  const quoted = /[\s'"$&|;<>()*?\\]/.test(text) ? `'${text.replace(/'/g, "'\\''")}'` : text;
  cmdInput.value += (cmdInput.value && !cmdInput.value.endsWith(' ') ? ' ' : '') + quoted + ' ';
}

cmdInput.addEventListener('keydown', async (e) => {
  if (menu) return; // the completion menu takes the keys (the document's handler)
  if (e.key === 'Enter') {
    e.preventDefault();
    const line = cmdInput.value.trim();
    if (!line) return;
    rememberCmd(line);
    cmdInput.value = '';
    const cd = line.match(/^cd(?:\s+(.+))?$/);
    if (cd) {
      let target = (cd[1] || '~').trim().replace(/^(['"])(.*)\1$/, '$2');
      if (!target.startsWith('/') && !target.startsWith('~')) target = join(T().path, target);
      await loadDir(P(), target);
    } else {
      if (!notOnServer('The command line')) invoke('run_command', { command: line, cwd: realDir() }).catch((err) => toast(err, true));
    }
    focusPanels();
  } else if (e.key === 'Tab' && !e.shiftKey && cmdInput.value.trim()) {
    e.preventDefault();
    completeCmd();
  } else if ((e.altKey && e.key.toLowerCase() === 'h') && !e.shiftKey) {
    e.preventDefault();
    showCmdHistory();
  } else if (e.key === 'Escape' || e.key === 'Tab') {
    e.preventDefault();
    if (e.key === 'Escape') cmdInput.value = '';
    focusPanels();
  } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
    e.preventDefault();
    const h = settings.cmdHistory;
    cmdPos = Math.max(0, Math.min(h.length, cmdPos + (e.key === 'ArrowUp' ? -1 : 1)));
    cmdInput.value = h[cmdPos] ?? '';
  }
});

// ── user menu (Ctrl+F2) ────────────────────────────────────────────────────

/** Parses the menu file (its format is explained at its top, see src/usermenu.rs) into
 *  { entries: [{ title, script, when: [test], terminal }], errors: [text] }. */
function parseUserMenu(text) {
  const entries = [], errors = [];
  let pending = { when: [], terminal: false }, cur = null;
  text.split('\n').forEach((raw, n) => {
    const line = raw.replace(/\r$/, '');
    if (/^\s/.test(line)) {
      if (!line.trim() && !cur) return;
      if (cur) cur.lines.push(line);
      else errors.push(`Line ${n + 1}: a command without a title above it`);
      return;
    }
    if (!line || line.startsWith('#')) return;
    const when = line.match(/^when\s+(.+)$/);
    if (when || line === 'terminal') {
      cur = null;
      if (line === 'terminal') pending.terminal = true;
      else {
        const what = when[1].trim();
        pending.when.push(what === 'dir' ? (e) => e.isDir : what === 'file' ? (e) => !e.isDir : ((re) => (e) => !e.isDir && re.test(e.name))(colorMaskRegex(what)));
      }
      return;
    }
    cur = { title: line.trim(), lines: [], line: n + 1, ...pending };
    pending = { when: [], terminal: false };
    entries.push(cur);
  });
  for (const e of entries) {
    while (e.lines.length && !e.lines.at(-1).trim()) e.lines.pop();
    // The indent of the first command is taken off them all, so here-documents keep their shape.
    const indent = e.lines[0]?.match(/^\s*/)[0] ?? '';
    e.script = e.lines.map((l) => (l.startsWith(indent) ? l.slice(indent.length) : l.trimStart())).join('\n');
    if (!e.script.trim()) errors.push(`Line ${e.line}: “${e.title}” has no commands under it`);
  }
  return { entries: entries.filter((e) => e.script.trim()), errors };
}

const MACRO_RE = /%(\{([^}]*)\}|[fsdbxFSDBX%])/g;
const shellQuote = (s) => (/^[\w@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, "'\\''")}'`);

/** Fills in the macros of `script` for the active panel (lower case) and the other one
 *  (upper case), asking for each %{…}. Null if a question was cancelled. */
async function expandMacros(script, title) {
  const answers = new Map();
  for (const [, , q] of script.matchAll(MACRO_RE)) {
    if (q === undefined || answers.has(q)) continue;
    const a = await ask(title, q || 'Text');
    if (a == null) return null;
    answers.set(q, a);
  }
  const of = (pane) => {
    // The ".." row is no file: %f, %b and %x are then empty ('' to the shell), never ".."
    // (which made `rm -rf %f` into `rm -rf ..`).
    const tab = T(pane), at = cursorEntry(pane), e = at === UP_ENTRY ? null : at;
    const [b, x] = e ? splitExt(e) : ['', ''];
    return {
      f: e ? e.name : '',
      s: targetEntries(pane).map((t) => shellQuote(t.name)).join(' '),
      d: realDir(tab),
      b: e?.isDir ? e.name : b,
      x: e?.isDir ? '' : x,
    };
  };
  const mine = of(P()), theirs = of(panes[other(active)]);
  return script.replace(MACRO_RE, (m, k, q) => {
    if (q !== undefined) return shellQuote(answers.get(q));
    if (k === '%') return '%';
    const v = (k === k.toLowerCase() ? mine : theirs)[k.toLowerCase()];
    return k.toLowerCase() === 's' ? v : shellQuote(v);
  });
}

/** The commands run on this computer in the active panel's folder, so that panel, and the other
 *  one if a macro names it, must not show a server; file macros can't reach into an archive. */
function menuPanesOk(script) {
  const used = new Set([...script.matchAll(MACRO_RE)].map((m) => m[1]));
  for (const [pane, keys] of [[P(), 'fsdbx'], [panes[other(active)], 'FSDBX']]) {
    const tab = T(pane);
    const any = pane === P() || [...keys].some((k) => used.has(k));
    if (any && isRemote(tab.path)) { toast('User menu commands run on this computer, so they can’t use a panel that shows a server.', true); return false; }
    if (tab.archive && [...keys].some((k) => k.toLowerCase() !== 'd' && used.has(k))) {
      toast('User menu commands can’t reach files inside an archive. Copy them out first (F5).', true);
      return false;
    }
  }
  return true;
}

async function runMenuEntry(entry) {
  if (!menuPanesOk(entry.script)) return;
  const script = await expandMacros(entry.script, entry.title);
  if (script == null) return;
  const cwd = realDir();
  if (entry.terminal) return invoke('run_in_terminal', { script, dir: cwd, command: settings.terminal || null });
  toast(`Running “${entry.title}”…`);
  const r = await invoke('run_captured', { script, cwd });
  refreshAll();
  const failed = r.code !== 0;
  if (!r.output.trim() && !failed) return toast(`“${entry.title}” finished`);
  const status = r.code == null ? 'It was stopped by a signal.' : failed ? `It ended with exit status ${r.code}.` : '';
  modal({
    title: entry.title,
    wide: true,
    body: `${status ? `<div class="${failed ? 'err' : 'hint'}">${esc(status)}</div>` : ''}
      <div class="viewer-body run-output"><pre>${esc(r.output) || '<span class="hint">(it printed nothing)</span>'}</pre></div>
      ${r.truncated ? '<div class="hint">Only the first 1 MB of the output is shown.</div>' : ''}`,
    buttons: [
      { label: 'Copy output', action: () => copyText(r.output).then(() => toast('Output copied')) },
      { label: 'Close', value: 'ok', cls: 'primary' },
    ],
  });
}

function editUserMenu() {
  return invoke('user_menu_read').then((m) => editFile(m.path));
}

/** Ctrl+F2: the entries that fit the file under the cursor, filtered by typing. */
async function showUserMenu() {
  if (notOnServer('The user menu')) return;
  const { path, text } = await invoke('user_menu_read');
  const { entries, errors } = parseUserMenu(text);
  if (errors.length) toast(`${path}: ${errors.join('; ')}`, true);
  const e = cursorEntry();
  const fits = entries.filter((en) => en.when.every((test) => e && e !== UP_ENTRY && test(e)));
  const items = [{ header: 'User menu' }];
  for (const en of fits) items.push({ label: en.title, kind: en.terminal ? 'terminal' : '', title: en.script, action: () => runMenuEntry(en).catch((err) => toast(err, true)) });
  if (!fits.length) items.push({ label: entries.length ? 'No entries for this file' : 'No entries yet', cls: 'disabled', action: () => {} });
  items.push('-', { label: 'Edit the user menu…', action: () => editFile(path) });
  const r = P().listEl.getBoundingClientRect();
  showMenu(items, r.left + 40, r.top + 40);
  menuKey({ key: 'ArrowDown', preventDefault() {} });
}

// ── drag and drop between panels ───────────────────────────────────────────

let drag = null;

function wireDragDrop(pane) {
  const clear = () => pane.el.querySelectorAll('.drop').forEach((n) => n.classList.remove('drop'));
  const dropTarget = (e) => {
    const row = e.target.closest('.row');
    const ent = row && T(pane).entries[+row.dataset.i];
    if (ent?.isDir && ent !== UP_ENTRY && !(drag.from === pane.id && drag.names.has(ent.name))) return { row, dir: join(T(pane).path, ent.name) };
    return drag.from === pane.id ? null : { row: null, dir: T(pane).path };
  };
  pane.rowsEl.addEventListener('dragstart', (e) => {
    const row = e.target.closest('.row');
    const tab = T(pane);
    const ent = tab.entries[+row.dataset.i];
    const ents = tab.selected.has(ent.name) ? targetEntries(pane) : [ent];
    drag = { from: pane.id, ents, names: new Set(ents.map((x) => x.name)), paths: ents.map((x) => join(tab.path, x.name)) };
    e.dataTransfer.setData('text/plain', drag.paths.join('\n'));
    e.dataTransfer.effectAllowed = 'copyMove';
  });
  pane.listEl.addEventListener('dragover', (e) => {
    if (!drag) return;
    const t = dropTarget(e);
    clear();
    if (!t) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = e.shiftKey ? 'move' : 'copy';
    (t.row || pane.listEl).classList.add('drop');
  });
  pane.listEl.addEventListener('dragleave', clear);
  pane.listEl.addEventListener('drop', (e) => {
    e.preventDefault();
    clear();
    if (!drag) return;
    const t = dropTarget(e);
    const d = drag;
    drag = null;
    if (t) transferDialog(e.shiftKey ? 'move' : 'copy', d.ents, d.paths, t.dir, panes[d.from]);
  });
  pane.rowsEl.addEventListener('dragend', () => { drag = null; clear(); });
}

// ── startup ────────────────────────────────────────────────────────────────

async function init() {
  const stored = loadStore();
  Object.assign(settings, stored.settings || {});
  delete settings.paneLight; // the panel light of 0.28.0, removed
  delete settings.lightLap;
  if (!Array.isArray(settings.fileColors)) settings.fileColors = [];
  if (!Array.isArray(settings.favourites)) settings.favourites = [];
  if (!Array.isArray(settings.themeFavs)) settings.themeFavs = [];
  if (!Array.isArray(settings.popularHidden)) settings.popularHidden = [];
  if (typeof settings.visits !== 'object' || !settings.visits) settings.visits = {};
  compileFileColors();
  await loadUserThemes();
  applyTheme(settings.theme);
  applyExtInName(settings.extInName);
  applyCursorPhase(settings.cursorPhase);
  applyEffects();
  applyZoom(settings.zoom, true);
  applySplit(settings.split);
  homeDir = (await window.__TAURI__.path.homeDir().catch(() => '')).replace(/\/+$/, '');
  await protonStatus();
  initMusic();
  initSplitter();
  for (const id of ['left', 'right']) {
    const pane = buildPane(id);
    const saved = stored.panes?.[id];
    pane.tabs = saved?.tabs?.length ? saved.tabs.map((t) => newTab(t.path, t.sort, t)) : [newTab('~')];
    pane.cur = Math.min(saved?.cur || 0, pane.tabs.length - 1);
    panes[id] = pane;
  }
  active = stored.active === 'right' ? 'right' : 'left';
  for (const p of Object.values(panes)) p.el.classList.toggle('active', p.id === active);

  document.querySelectorAll('[data-cmd]').forEach((b) => {
    b.addEventListener('mousedown', (e) => e.preventDefault());
    b.addEventListener('click', () => run(b.dataset.cmd));
  });
  window.addEventListener('resize', () => { Object.values(panes).forEach(renderRows); redrawAudio(); });
  // The canvas doesn't follow CSS on its own, so redraw when the system theme flips light/dark.
  matchMedia('(prefers-color-scheme: light)').addEventListener('change', drawWave);

  // Launched again while running (single instance): the folder opens as a new tab.
  window.__TAURI__.event.listen('open-path', ({ payload }) => {
    const pane = P();
    addTab(pane);
    loadDir(pane, payload.dir, { focus: payload.focus ?? undefined });
  });

  // A folder passed on the command line replaces the active panel's current tab.
  const start = await invoke('startup_path').catch(() => null);
  if (start && T(P()).pinned) {
    P().tabs.splice(P().cur + 1, 0, newTab(start.dir));
    P().cur++;
  } else if (start) T(P()).path = start.dir;

  await Promise.all(Object.values(panes).map(async (p) => {
    const focus = start && p === P() ? start.focus : undefined;
    if ((await loadDir(p, T(p).path, { silent: true, focus })) === false) {
      T(p).path = '';
      await loadDir(p, '~');
    }
  }));
  updateChrome();
  if (!(await invoke('disclaimer_accepted').catch(() => false))) showDisclaimer(true);
}

init();
