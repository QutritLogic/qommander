# Qommander

**A keyboard-driven, dual-pane file manager for Linux.** Verified copies, archives as folders, SSH servers and
Proton Drive in a panel, an audio quick view that shows, plays and measures your samples, and a music player.
Written in Rust with egui. Free software under the GNU GPL v3 or later.

**[Download](https://qutrit.se/qommander/#download)** · [User guide (PDF)](resources/user-guide.pdf) ·
[Website, with a short video](https://qutrit.se/qommander/)

[![Qommander with a folder of samples on the left and quick view on the right, showing a drum loop's waveform, with its Fill section selected and looping, the spectrum and the format](docs/img/main-audio.jpg)](https://qutrit.se/qommander/)

## Highlights

<table>
<tr>
<td width="50%"><img src="docs/img/multi-audio.jpg" alt="Seven audio files selected, with their waveforms stacked in quick view"><br>
<b>See and hear your samples.</b> Quick view draws the waveform and measures peak, true peak and loudness;
select several files to compare them.</td>
<td width="50%"><img src="docs/img/music-mode.jpg" alt="Music mode: the queue, the album cover, tags, a spectrum analyser and level meters"><br>
<b>A music player.</b> Alt+Enter plays an album without gaps, with its cover, a spectrum and loudness;
the desktop's media keys work too.</td>
</tr>
<tr>
<td><img src="docs/img/slides.jpg" alt="A presentation's slide with a chart, shown in quick view"><br>
<b>Documents in quick view.</b> PDF pages, slides, Word documents and spreadsheets, page by page, right in
the panel.</td>
<td><img src="docs/img/archive.jpg" alt="A zip archive open as a folder in the left panel"><br>
<b>Archives as folders.</b> Open zip, 7z, tar and more like folders; copy files in and out, pack and unpack.</td>
</tr>
<tr>
<td colspan="2"><img src="docs/img/copy-job.jpg" alt="The Transfers window during a verified copy: a speed graph and every file with its destination, size and result, with another job queued and one finished"><br>
<b>Transfers in one window.</b> Every file is listed with where it goes and how it went; jobs can wait, start at once
or take over, and the computer can suspend, shut down or eject the drive when they are done.</td>
</tr>
<tr>
<td><img src="docs/img/copy-dialog.jpg" alt="The copy dialog, with verification after copying set to SHA-256"><br>
<b>Verified copies.</b> Each copy can be read back from the disk and checked with SHA-256, BLAKE3 or XXH3;
jobs queue per disk.</td>
<td><img src="docs/img/goto-file.jpg" alt="Go to file: the mask *.wav lists every WAV file below the home folder"><br>
<b>Go to any file.</b> Ctrl+G searches every name below a folder by a few letters or a mask such as
<code>*.wav</code>.</td>
</tr>
<tr>
<td><img src="docs/img/palette.jpg" alt="The command palette listing commands and their keyboard shortcuts"><br>
<b>Made for the keyboard.</b> Every command has a shortcut, and F1 finds any of them by name.</td>
<td><img src="docs/img/preferences.jpg" alt="Preferences with a choice of colour themes"><br>
<b>Make it yours.</b> Colour themes, zoom, and a user menu for your own commands.</td>
</tr>
</table>

## Install

Download the `.deb` (Ubuntu, Mint, Debian), the Arch package (Arch, Omarchy) or the AppImage (other
distributions) from
**[qutrit.se/qommander](https://qutrit.se/qommander/#download)**, or build it from source as described under
[Development](#development).

## All features

<details>
<summary>The full list: panels, the copy engine, archives, servers, audio, search and more</summary>

- Two panels with tabs, per-tab history, sortable columns (name, ext, size, date) and attributes
- Virtualised file list, so folders with 100k entries stay fast
- Panels refresh automatically when their folder changes (inotify)
- Copy/move engine:
  - **Verify after copy** with xxHash3, SHA-256 or BLAKE3. Each copy is flushed, evicted from the page
    cache and re-read from disk. The source is hashed on the way through, so it is read only once.
  - **Retry, then skip and continue.** Transient I/O errors and checksum mismatches are retried 3×. Lasting
    failures are listed at the end with their reasons, and you can retry the ones you select.
  - **Pause/resume** closes every file and directory handle, so the drive can be used or unmounted meanwhile.
  - The **Resume** conflict policy skips files that are already complete and continues partial ones left by a
    crash or an unplugged drive (after checking that the partial data matches the source).
  - **Per-disk queue.** Jobs that share a disk run one at a time and can be reordered, or started at once beside the
    others; other disks run in parallel.
  - One small card for all transfers, opening a Transfers window with a speed graph, time remaining, and every file
    with its destination and how it went, filterable by outcome. The file on its way can be skipped.
  - A finished job shows how fast it copied and how long verifying took; after a verified copy, its checksums can
    be saved as a file. A desktop notification tells of a long or failed job while you are elsewhere.
  - **When done:** suspend, shut down, or eject the removable drive copied to, after the last transfer, unless
    one failed or was cancelled. Quitting with unfinished transfers asks first.
  - Conflict policies: ask (file by file or for all), overwrite older, replace if size or date differs, skip,
    overwrite, keep both (renaming the new file or the one there), resume. Moves fall back to copy+delete across
    filesystems, and the source is only removed when everything arrived.
- SSH servers (SFTP) in a panel: Ctrl+N or the places menu connects (agent, keys, password or key passphrase;
  host keys checked against `~/.ssh/known_hosts`), saved servers in Places, copy/move both ways through the same
  engine (queue, retry, resume, verify), F3/quick view and audio from the server, and F4 edits a server's file
  locally, uploading it on every save and asking first if it changed on the server meanwhile
- Proton Drive in a panel, through Proton's `proton-drive` program (the feature is there only when it is
  installed): browse, copy/move both ways as queued jobs with progress and cancel, verified against Drive's own
  SHA-1, modification times kept, uploads add revisions, F8 to Drive's trash. Downloads go through a scratch
  folder, so a stopped one leaves nothing half-written
- A music player: Alt+Enter plays (a file: the folder from it on; folders and .m3u playlists too), a queue
  to step through, select, drag and save as .m3u8, the playing track's cover, format and tags with a live
  analyser, meters and loudness, and a whole-window music mode. A closed player comes back with Alt+M where it
  stopped. Decoded with symphonia and played through
  PipeWire (`pw-cat`): it streams, plays albums gaplessly, and fades every change in level so nothing clicks
- Delete goes to the Trash (freedesktop spec, shared with Nemo); Shift+Del deletes permanently
- Permissions: read, write and execute for owner, group and others from the right-click menu, also for everything
  inside a folder; a read-only folder of yours in the way of a copy, move or delete is asked about, and keeps its
  permissions
- Lister (F3): text, hex and images, with N/P to step through files
- Quick view (Ctrl+Q): the other panel previews the file under the cursor
- Documents in quick view and F3, drawn by the ArtCraft apps when installed (their `-cli` programs on PATH): PDF pages by
  [PdfCraft](https://getartcraft.com/apps/pdfcraft), Word pages by [WordCraft](https://getartcraft.com/apps/wordcraft),
  slides by [DeckCraft](https://getartcraft.com/apps/deckcraft), and spreadsheets by
  [GridCraft](https://getartcraft.com/apps/gridcraft) as a table of each sheet (up to 500 × 60 cells). ‹ › or ←/→ turn
  pages, slides or sheets, and Open in … opens the file in its app (`src/docview.rs`). Without the app the file shows as before
- Archives as folders: Enter opens zip, tar (.gz/.bz2/.xz/.zst), single .gz/.xz files, and through the `7z` program 7z,
  RAR and ISO. Inside, F3, quick view (audio plays straight from the archive) and Enter (opens a temporary copy) work,
  and F5 or dragging copies files out with the usual conflict choices. Archives are read-only here.
  Pack the selection into the other panel with Alt+F5 or Alt+P (zip, tar.gz, tar.xz, tar.zst, 7z); unpack the selected
  archives with Alt+F9, Alt+U or the right-click menu (into the other panel or next to them; each into a folder of its own when it holds several items)
- Audio in quick view (wav, mp3, flac, ogg, opus, aiff, m4a): the waveform per channel, zoomed with the mouse wheel down to
  single samples (Shift+wheel scrolls, Fit shows it all, the view follows playback); click anywhere to play from there,
  loop seamlessly (Ctrl+P play/pause, Ctrl+Shift+P loop), and Auto-play to audition samples while moving the cursor.
  Below it, what an engineer needs: format and codec, the file's real sample rate and bit depth, bitrate (VBR/CBR,
  encoder and gapless delay for MP3), exact length in samples; levels (sample and true peak, RMS, integrated
  loudness, loudness range, crest factor, DC offset, clipping, stereo correlation, silence at the ends, 16-bit content
  padded to 24); and tags plus the chunks samplers and recorders write: ACID tempo and root note, sampler root note
  and loop points, Broadcast WAV originator, date and timecode
- In the single-file view: loop points, cue points and regions drawn on the waveform with named flags (ACID bars as
  ticks); click a flag to play it. Drag to select a part, which plays and loops on its own (Shift+click moves an edge);
  Export… saves it as a WAV at the file's rate and bit depth (sample-exact for 16/24-bit, 32-bit float otherwise).
  Spectrogram shows frequency over time on a log axis, 20 Hz up, computed in Rust (`src/spectrum.rs`) from the samples
  the level analysis decoded, with the time and frequency under the pointer
- A third-octave spectrum analyser (31.5 Hz–20 kHz, calibrated to dBFS, peak hold, hover readout) runs under the
  player while audio plays, in both quick view layouts. Space plays and pauses while quick view shows audio, as in
  music software (Insert still selects; Preferences → File list switches it off)
- Several audio files at once: select two or more and quick view stacks a waveform for each (up to 50). One plays at a
  time: click a waveform to play that file from there, or press Ctrl+P to play the one under the cursor (it pauses the
  one playing). With Auto-play on, moving the cursor through them auditions each in turn. Double-click one for the full single-file view
  (the selection stays; ← All N files goes back). Under each waveform: format,
  sample rate, bit depth, channels, length in time and samples, size, sample peak, integrated loudness (LUFS), and
  tempo, key and loop type when the file carries them
- Recorder (Ctrl+Shift+R): the other panel records what you hear (an output, captured from the sink itself with
  `pw-record`, since a pro-audio sink's `.monitor` can be silent) or an input, into a WAV (16/24-bit or 32-bit float) in
  the active panel's folder. While open it listens: a 20 s scrolling waveform per channel (recorded parts in the
  accent colour), peak meters with hold, momentary/short-term/integrated LUFS, overs and the third-octave analyser.
  Alt+R records, pauses and continues in the same file; Alt+S stops. The header is rewritten every second, so the
  file plays even after a crash, and past 4 GB it continues in "… (part 2).wav"
- Filter (Ctrl+F): show only some file types, typed (`iso deb`) or picked from chips of the types in the folder;
  folders stay visible, and Esc clears it. Ctrl+I filters by name instead (part of the name, `*` and `?` wildcards,
  folders included); click the bar's label to switch
- Popular folders (Alt+↓): the folders you go to most and most recently, in Qommander and (through zoxide, if
  installed) in the shell; type to narrow, Enter opens, Ctrl+Enter opens in a new tab
- Folder history (Alt+Shift+H): the folders the tab has been to, latest first; Back and Forward carry on from the pick.
  Alt+O opens the folder under the cursor in the other panel, Alt+I shows this folder in the other panel
- Find files (Ctrl+Shift+F): name masks such as `*.rs;*.toml`, content search, streamed results, jump to a hit,
  or put the results in a panel
- Go to file (Ctrl+G) and Go to folder (Alt+C): fuzzy search as in fzf over every name below the panel's folder, or
  the whole computer (Ctrl+D): `qcmdrs` finds `qommander/src/cmd.rs`, ranked as you type, with fzf's `'exact`
  `^start` `end$` `!not`, and wildcard masks on the name (`*way*.wav kick`). Go to folder puts the folders you visit
  often (here and through zoxide) first. Tab marks names, Alt+Enter puts them (or all matches) in a results panel,
  where files work as anywhere else (`src/fuzzy.rs`)
- Checksum files: Ctrl+K writes SHA-256, SHA-512, SHA-1, MD5, BLAKE3, XXH128 or CRC32/SFV checksums for the
  selection (folders recursively), one file for all or one per file, in the formats of sha256sum, b3sum, xxhsum and
  SFV tools. Enter on a checksum file (also SHA256SUMS, MD5SUMS, BSD-style lines) verifies it and lists failed,
  missing and unreadable files. Ctrl+Shift+K on another file compares it with a pasted hash (algorithm from its
  length) or just calculates it (`src/checksum.rs`)
- User menu (Ctrl+F2): your own commands in `~/.config/qommander/menu`, a plain text file (created with examples
  on first use). Macros `%f` `%s` `%d` `%b` `%x` for the panel, upper case for the other one, `%{Question}` asks for
  text; names are quoted for the shell. `when *.iso` / `when dir` lines show an entry only for some files, `terminal`
  runs it in a terminal; otherwise the output is shown when it finishes (`src/usermenu.rs`)
- Multi-rename tool (Ctrl+M): `[N] [N2-5] [E] [C] [P] [Y][M][D][h][m][s]` masks, search/replace (plain or regex),
  case conversion, live preview, and a block on conflicting names
- Compare folders (Shift+F2) selects files that are newer or missing on the other side
- Select or deselect by mask (`+` / `-`), invert (`*`), and folder sizes on Space
- Quick search by typing, a command line (`cd` navigates, anything else runs via `sh`; Tab completes file names,
  ↑/↓ and Alt+H recall the last 200 commands, kept between sessions), and a terminal here (F9):
  the one chosen in System Settings → Preferred Applications (e.g. kitty), or a command set in Preferences → Programs
- Places menu (Ctrl+D) listing your favourite folders, home, XDG folders, Trash, Nemo/GTK bookmarks and drives.
  Type to narrow the menu (this works in every popup menu). Ctrl+B adds the current folder to the favourites (or removes it);
  Delete removes the highlighted favourite in the menu.
  Drives that aren't mounted are listed too: choosing one mounts it (asking for the passphrase if it's encrypted) and
  opens it, and mounted drives have Eject / Unmount (which also locks encrypted ones and powers off USB sticks)
- Tabs: middle-click a folder or right-click it → Open in new tab; double-click a tab to duplicate it, middle-click closes, Ctrl+Shift+T reopens a closed tab, and right-click
  pins one (a pinned tab stays put; going elsewhere from it opens a new tab). Ctrl+J jumps back to where the tab
  started, and Ctrl+Shift+J makes the current folder that point
- Drag the bar between the panels to resize them; double-click it to make them equal
- Drag and drop between panels (Shift = move), a context menu, and copy/cut/paste between folders
- 43 colour themes (Preferences: Ctrl+, or **Preferences** in the toolbar). First among them: System (follows Mint light/dark, or Omarchy's
  theme as it switches; on Omarchy, monospace text uses the desktop's font), Dracula, Catppuccin Mocha and Latte, Tokyo Night, Gruvbox Dark, One Dark Pro, Rosé Pine,
  Kanagawa, Everforest Dark and Solarized Dark, palettes shared with P12 Librarian; 32 more are under More themes, and your
  own go in `~/.config/qommander/themes` (a small TOML file or a kitty terminal theme). Credits are in `THIRD-PARTY-NOTICES.md`
- File colours by name mask (e.g. `*.iso;*.img` in orange), edited under Preferences → File colours; none by default.
  Each theme has seven colours picked for readability with it, which rules use by name, so they follow the theme;
  custom colours stay fixed. Presets fill in rules for common file types, downloads or media. The first matching rule
  wins, a rule with no colour exempts its files from later ones, and Reset removes them all
- Zoom: Ctrl++ / Ctrl+− / Ctrl+0 or Ctrl+mouse wheel (67–250%), also in Preferences; remembered
- Optionally show extensions in file names (`omarchy.iso`) instead of a separate Ext column (Preferences → File list).
  Compressed tarballs (`.tar.gz`, `.tar.zst` …) count as one extension. In the rename box (F2) the name is selected
  without its extension, and F2 again selects the extension, then everything
- Phasing cursor: the cursor outline fades in and out, solid again after each move.
  Preferences → File list sets its speed and the outline thickness (1–3 px), or turns it off
- Layout, tabs and settings are restored on restart

Press **F1** for the command palette: every command with its keys, searchable by name or key (e.g. `tab` or `ctrl+q`),
and Enter runs the highlighted one. Its **About Qommander** button shows the version. Cinnamon reserves Alt+F7, Alt+F1 and Alt+F2
for the window manager, so those actions also have Ctrl+Shift+F, Alt+1 and Alt+2.

</details>

## Development

### Build and run

Requires Rust, a C compiler and SQLite's development files:

```bash
sudo apt install build-essential pkg-config libsqlite3-dev   # Arch: sudo pacman -S base-devel sqlite
cargo run                 # debug build
cargo build --release     # ./target/release/qommander
cargo test                # backend tests (copy engine, queue, hashing)
```

<details>
<summary><b>How the tests work</b>: scenario tests, injected faults, big trees, SFTP and Proton Drive</summary>

`src/scenarios.rs` holds the scenario tests for copy and move: every job is stopped at each point where it checks
for Cancel (one run per point, about 1 500 runs), then run again, and after every step the result is checked
against the original tree: nothing lost, nothing half-written at the destination, the source of a copy unchanged,
and the second run finishes the job. A move after a stopped copy stands in for a crash. The trees are made in
`/dev/shm` and `$XDG_RUNTIME_DIR` (two RAM filesystems, for moves between drives); the whole set takes a few seconds.
`src/archive_scenarios.rs` does the same for packing and unpacking in every format: a pack stopped at any progress
report leaves nothing (and must return within 20 s), an unpack job stopped anywhere leaves only complete files and
no scratch folder and finishes when run again, our archives unpack to the original with our code and with the
system's tar, unzip and 7z (and theirs with ours), and hostile archives (`../`, absolute names, writing through a
link) write nothing outside. `src/testtree.rs` has the shared test tree.
Errors are injected with `vfs::fault` (tests only): the n-th file operation of some kinds, on the source or the
destination, fails once or from then on. Swept over every n: a drive unplugged (EIO), a full disk (ENOSPC), a single
glitch and a single EINTR (both must be absorbed). A job must finish or report a failure, never end looking done.
Real permission problems (unreadable files and folders, read-only folders on either side) are tested too.
`src/bigtree.rs` guards big trees and slow drives: `vfs::fault::watch` counts every thread's file operations under
a folder and can pause in each, so a small tree in RAM acts like a big one on a USB drive. Each source folder may be
listed only as often as needed (once to count, once to copy, once more to remove a move's originals), a job may never
go more than 300 ms without a progress report, the count must grow on screen, and Cancel must take effect soon.
`vfs::WriteBehind` keeps written data moving on to the drive (at most 16 MB under way); `write_behind_bench`
(ignored by default) compares it with plain writes on a real drive:
`QOMMANDER_BENCH_DIR=/var/tmp cargo test --release write_behind_bench -- --ignored --nocapture`.

The SFTP tests run against a server named in the environment and are skipped otherwise. Any OpenSSH server
works; `sshd` unpacked from Ubuntu's `openssh-server` package runs unprivileged on a high port:

```bash
QOMMANDER_TEST_SFTP=sftp://$USER@127.0.0.1:2222/tmp/sftp-test \
QOMMANDER_TEST_SFTP_KEY=/path/to/test_key \
QOMMANDER_KNOWN_HOSTS=/tmp/test_known_hosts cargo test
```

The key needs a copy with passphrase `secret` next to it, named `test_key_pp`.

The Proton Drive jobs are tested against a fake `proton-drive` (`src/testdata/fake-proton-drive`, Python),
which behaves as Proton's program does where Qommander relies on it and can inject failures, damaged
downloads, slow transfers and an expired session. One test runs against the real Drive when a folder there
is named; it works in a new folder below it and moves that to Drive's trash at the end:

```bash
QOMMANDER_TEST_PROTON=/my-files/Temp/qommander-test cargo test proton_jobs::tests::live
```

</details>

### Install for your user only (no sudo)

```bash
packaging/install-local.sh   # release build → ~/.local/bin, icons and menu entry under ~/.local/share
```

It also adds Nemo right-click actions: **Open in Qommander** on a folder, and **Open this folder in Qommander**
on the background of a folder. If Qommander is already running, the folder opens as a new tab in it.
This takes precedence over a `.deb` install, because `~/.local/bin` and `~/.local/share/applications` come first.

### Install as a .deb

```bash
packaging/build-deb.sh       # → target/release/bundle/deb/qommander_<version>_amd64.deb
sudo apt install ./target/release/bundle/deb/qommander_<version>_amd64.deb
```

This installs Qommander under System → File Manager in the menu, and registers it for folders so
Nemo offers **Open With → Qommander** plus the two right-click actions above. It doesn't become the default file manager unless you choose that
(`xdg-mime default qommander.desktop inode/directory`). An AppImage can be built with
`packaging/build-appimage.sh` (needs [linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) and its appimage plugin).

### Install as an Arch package

```bash
cd packaging/arch && makepkg -f   # → packaging/arch/qommander-<version>-1-x86_64.pkg.tar.zst
sudo pacman -U qommander-<version>-1-x86_64.pkg.tar.zst
```

The PKGBUILD builds this source tree and installs the same files as the `.deb`. Build it on an up-to-date
Arch system, since the package links against that system's libraries. `makepkg` writes the version from
`Cargo.toml` into `pkgver` in the PKGBUILD.

`packaging/aur/` is the same package for the AUR: it builds a release's source from GitHub instead. For a
release, set `pkgver` and `pkgrel=1`, run `updpkgsums` and `makepkg --printsrcinfo > .SRCINFO` there, build it
with `makepkg -f` to check, then commit `PKGBUILD`, `.SRCINFO` and `qommander.install` to the AUR repository
(`ssh://aur@aur.archlinux.org/qommander.git`).

`qommander <folder>` (or a `file://` URI, or a file path, which opens its folder with the cursor on it) opens that
location in the active panel.

Set `QOMMANDER_EDITOR` to choose the F4 editor. Otherwise it tries `xed`, `gnome-text-editor`, `gedit`, `kate`,
`mousepad` and `pluma`, then `$VISUAL` or `$EDITOR` (in a terminal when it is one like nvim), then `xdg-open`.

<details>
<summary><b>Source layout</b></summary>

```
src/
  main.rs     window setup, command line
  instance.rs one Qommander at a time
  bus.rs      shared state and events between the backend and the window
  ui/         the window (egui): panels, dialogs, viewer, quick views, music player, recorder, themes
  fsops.rs    listing, mkdir, rename, trash/delete, folder size
  jobs.rs     job registry: per-disk queue, pause/cancel control, transfer commands
  transfer.rs copy/move engine: retry, resume, verify, progress events (unit-tested)
  when_done.rs    eject, suspend or shut down after the last transfer
  notice.rs       desktop notification when a job ends while you are elsewhere
  archive.rs      archives as folders, packing and unpacking
  udisks.rs       mounting, unlocking and ejecting drives through UDisks2
  vfs.rs      what the copy engine reads and writes through: this computer or a server
  sftp.rs     SSH connections, logins and host keys, SFTP file operations (tokio + russh)
  known_hosts.rs  SSH servers' host keys, from the known_hosts files
  remote_edit.rs  editing a server's file locally, uploaded on every save
  music.rs        the music player's tracks (tags, covers) and .m3u8 playlists
  player.rs       the music player's sound: symphonia → pw-cat, gapless, fades, levels for the analyser
  clip.rs         the audio quick view's playback from memory
  pwcat.rs        what pw-cat and pw-record take, across PipeWire versions
  mpris.rs        the music player in the desktop's media controls (MPRIS)
  proton.rs       Proton Drive through Proton's proton-drive program: addresses, listings, quick operations
  proton_jobs.rs  copy/move jobs to, from and within Proton Drive (scratch-folder downloads, pty uploads)
  space.rs    free space and FAT's 4 GB limit, checked before a copy
  audioinfo.rs    an audio file's format and tags, read from its headers
  audiolevels.rs  audio decoding (symphonia) and level/loudness analysis
  spectrum.rs     spectrogram from the analysis's mono mix (realfft), WAV export lives in audiolevels.rs
  recorder.rs     the recorder: pw-record capture, live meters/loudness/bands, the WAV writer thread
  hash.rs     xxHash3 / SHA-256 / BLAKE3 for verified copies (SHA-1 for Proton Drive)
  checksum.rs checksum files: create, verify, one file's hash (MD5, SHA-1/256/512, BLAKE3, XXH128, CRC32)
  search.rs   recursive name/content search, streamed to the UI
  fuzzy.rs        Go to file and Go to folder
  viewer.rs   text / hex / image previews
  highlight.rs    syntax colours for text previews
  docview.rs      PDF, Word, slides and spreadsheets, drawn by the ArtCraft apps
  themes.rs       your own colour themes
  report.rs       "Report a problem…"
  system.rs   places, mounts, bookmarks, launching apps/terminal/commands
  usermenu.rs the user menu file, and running its commands with the output captured
  watch.rs    per-panel inotify watchers
  legal.rs    built-in user guide, licence and disclaimer; first-start acceptance
resources/
  splash/      the About splash's text as masks, tinted with the theme, and the QutritLogic mark
  user-guide.pdf  built from docs/
  syntaxes/       the Abaqus input file syntax
  themes/         the themes under More themes
icons/
  qommander.svg, qommander-small.svg    master icon, and a simplified one for 16–32 px
  16x16.png … 256x256.png, icon.png       PNG renders; icon.png (512 px) is the window icon
packaging/
  qommander.desktop   menu entry template used by the packages
  build-deb.sh, build-appimage.sh   the .deb and the AppImage
  arch/PKGBUILD       the Arch package, built from this source tree
  aur/                the same for the AUR, built from a release's source (PKGBUILD, .SRCINFO, qommander.install)
  omarchy/icons/      the icon drawn for Omarchy's icon sets (Papercraft, Arcade) in the desktop's theme
  fonts/              the Ubuntu fonts, installed for systems without them
docs/
  user-guide.typ, img/ the user guide (Typst) and its screenshots; build.sh writes resources/user-guide.pdf
licenses/
  generate.sh          writes licenses/rust.md (Rust library licences) with cargo-about
LICENSE, DISCLAIMER.md the GNU GPL v3 and the disclaimer shown on first start (its section 7 terms)
CONTRIBUTING.md        how to send changes (Developer Certificate of Origin)
TRADEMARKS.md          the name and logo, which the licence doesn't cover
```

</details>

### User guide, licence and disclaimer

The PDF user guide is written in [Typst](https://typst.app) in `docs/user-guide.typ`. After changing it (or the
app, in ways the guide describes), rebuild the PDF, which is built into the binary and opens with Shift+F1:

```bash
docs/build.sh            # needs typst: cargo install --locked typst-cli
```

The app shows `DISCLAIMER.md` on first start and asks the user to accept it. When the text changes, raise
`DISCLAIMER_VERSION` in `src/legal.rs` so everyone is asked again. After adding or updating dependencies, run
`licenses/generate.sh` (needs `cargo install --locked cargo-about --features cli`); it fails if a dependency's
licence isn't on the accepted list in `licenses/about.toml`.

### Releasing

`packaging/build-deb.sh` makes the `.deb`, `packaging/build-appimage.sh` the AppImage and `packaging/arch/PKGBUILD` the Arch package (on Arch). They are uploaded to the version's GitHub release, which the website links to.

## Licence

Copyright (C) 2026 Daniel Sandberg

This program is free software: you can redistribute it and/or modify it under the terms of the GNU General
Public License as published by the Free Software Foundation, either version 3 of the License, or (at your
option) any later version.

This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the
implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License
(`LICENSE`) and the disclaimer (`DISCLAIMER.md`, additional terms under section 7 of the licence) for more
details.

The name Qommander and the QutritLogic name and logo are not covered by the licence; see `TRADEMARKS.md`.
Libraries and colour themes by others keep their own licences (`THIRD-PARTY-NOTICES.md`, `licenses/rust.md`).
