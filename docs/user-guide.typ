// Qommander — User Guide
// Build: docs/build.sh (needs the `typst` CLI). Output goes to resources/user-guide.pdf,
// which is built into the app and opens with Shift+F1.

#let version = "0.43.0"
// Nord (nordtheme.com), as the icon and the QutritLogic mark use it on light backgrounds: Polar Night
// for text, Snow Storm for fills and rules, Frost #5E81AC for accents (the mark's lit top run), and
// Aurora for the callouts' stripes. Frost's lighter blues and Aurora green are too pale for text on
// paper, so they only ever colour bars and stripes.
#let nord0 = rgb("#2E3440")   // Polar Night: text
#let nord3 = rgb("#4C566A")   // Polar Night: muted text
#let nord4 = rgb("#D8DEE9")   // Snow Storm: rules and frames
#let nord5 = rgb("#E5E9F0")   // Snow Storm: key caps
#let nord6 = rgb("#ECEFF4")   // Snow Storm: fills
#let nord8 = rgb("#88C0D0")   // Frost: link underlines
#let nord10 = rgb("#5E81AC")  // Frost: accent
#let nord11 = rgb("#BF616A")  // Aurora red
#let nord14 = rgb("#A3BE8C")  // Aurora green
#let accent = nord10
#let muted = nord3
#let soft = nord6

#set document(title: "Qommander — User Guide", author: "Daniel Sandberg and Claude")
#set page(
  paper: "a4",
  margin: (x: 2.2cm, top: 2.2cm, bottom: 2.4cm),
  numbering: "1",
  footer: context {
    if here().page() > 2 [
      #set text(8.5pt, fill: muted)
      Qommander — User Guide #h(1fr) #counter(page).display()
    ]
  },
)
#set text(font: ("Ubuntu", "DejaVu Sans"), size: 10.5pt, lang: "en", fill: nord0)
#set par(justify: false, leading: 0.65em, spacing: 1em)
#show raw: set text(font: ("FiraCode Nerd Font Mono", "Fira Code", "DejaVu Sans Mono"), size: 9.5pt, ligatures: false, discretionary-ligatures: false, features: (calt: 0))
#set raw(theme: "nord-light.tmTheme")
#show raw.where(block: true): block.with(fill: soft, stroke: (left: 2pt + nord4), inset: 8pt, radius: (right: 4pt), width: 100%)
#set heading(numbering: "1.1")
// A chapter opens as the mark does: a short Frost run above the title, the number in Frost, the
// title in Polar Night.
#show heading.where(level: 1): it => {
  set text(16pt, fill: nord0, weight: "bold")
  block(above: 2.2em, below: 1em, sticky: true, {
    box(width: 1.6cm, height: 3pt, fill: accent, radius: 1.5pt)
    v(0.45em)
    if it.numbering != none {
      text(fill: accent, counter(heading).display(it.numbering))
      h(0.6em)
    }
    it.body
  })
}
#show heading.where(level: 2): it => {
  set text(12.5pt, fill: nord0, weight: "bold")
  block(above: 1.6em, below: 0.8em, sticky: true, {
    if it.numbering != none {
      text(fill: accent, counter(heading).display(it.numbering))
      h(0.5em)
    }
    it.body
  })
}
#show heading.where(level: 3): set text(11pt, fill: nord0)
#show link: it => underline(stroke: 0.8pt + nord8, offset: 2pt, text(fill: accent, it))
#show strong: set text(fill: nord0)
#set table(stroke: 0.5pt + nord4)
#show table.cell.where(y: 0): set text(fill: nord0)
#set list(marker: text(fill: accent, sym.bullet))
#set enum(numbering: n => text(fill: accent, str(n) + "."))
#show outline.entry.where(level: 1): it => {
  set text(fill: nord0, weight: "bold")
  v(0.4em)
  it
}

// A key or key combination: a Snow Storm cap with a Polar Night label.
#let key(..keys) = {
  let cap(k) = box(
    fill: nord5,
    stroke: 0.6pt + nord4,
    inset: (x: 3pt, y: 1.5pt),
    outset: (y: 1.5pt),
    radius: 2pt,
    text(8.5pt, fill: nord0, font: ("FiraCode Nerd Font Mono", "DejaVu Sans Mono"), k),
  )
  keys.pos().map(cap).join(text(fill: muted)[+])
}

// A button, menu item or field in the app.
#let ui(label) = text(weight: "bold", fill: nord0, label)

// Highlighted boxes: Snow Storm, with the colour in a stripe on the left. The titles stay in
// Polar Night (Aurora green is too pale to read as text), except Important's red.
#let callout(title, color, title-color, body) = block(
  fill: soft,
  stroke: (left: 3pt + color),
  inset: (x: 10pt, y: 8pt),
  width: 100%,
  radius: (right: 4pt),
)[#text(weight: "bold", fill: title-color, title) \ #body]
#let tip(body) = callout("Tip", nord14, nord0, body)
#let note(body) = callout("Note", accent, nord0, body)
#let warning(body) = callout("Important", nord11, nord11.darken(15%), body)

// A screenshot with a thin Snow Storm frame.
#let shot(file, caption, width: 100%) = figure(
  box(width: width, stroke: 0.6pt + nord4, radius: 3pt, clip: true, image("img/" + file, width: 100%)),
  caption: caption,
  supplement: none,
  numbering: none,
)
#show figure: set block(width: 100%)
#show figure.caption: set text(9pt, fill: muted)

// Two-column key tables.
#let keys(..rows) = table(
  columns: (auto, 1fr),
  stroke: none,
  column-gutter: 1.5em,
  inset: (x: 0pt, y: 3pt),
  ..rows.pos().flatten(),
)

// ───────────────────────────── Title page ─────────────────────────────

#page(numbering: none)[
  #v(4cm)
  #align(center)[
    #image("../icons/qommander.svg", width: 3cm)
    #v(0.8cm)
    #text(26pt, weight: "bold")[Qommander]
    #v(0.2cm)
    #text(15pt, fill: muted)[User Guide]
    #v(1.2cm)
    #text(11pt)[A keyboard-driven, dual-pane file manager for Linux \ with verified copies and an audio quick view]
    #v(1fr)
    #image("img/lockup-on-light.svg", width: 4.2cm)
    #v(0.5cm)
    #text(9.5pt, fill: muted)[
      Version #version · December 2026
    ]
  ]
]

#page(numbering: none)[
  #outline(title: [Contents], indent: auto, depth: 2)
]
#counter(page).update(1)

// ───────────────────────────── Content ─────────────────────────────

= Introduction

Qommander is a file manager with two panels side by side: the folder you work in, and the folder you copy or
move to. It is built on the ideas of the classic keyboard-driven, two-panel file managers that have been
around for decades. Rather than copying any one of them, it brings together the features I use and like
most from several, hand-picked, and adds a few of its own where I wanted more. Everything can be done from the
keyboard, and the mouse works too.

What it adds to the classic recipe:

- *Verified copies.* A copy can be read back from the disk and compared with the source by checksum. Failing
  files are retried, then listed, and an interrupted copy can be resumed (@copy).
- *Audio in quick view.* Move the cursor over a WAV, FLAC, MP3 or other audio file and the other panel shows
  its waveform, plays it from wherever you click, and measures it the way an audio engineer would: peak and
  true peak, loudness in LUFS, clipping, DC offset, stereo correlation, and the tempo, key and loop points that
  samplers and recorders write into the file. Select several files to compare them stacked (@audio).
- *Archives as folders.* Open a zip, tar, 7z, RAR or ISO file with #key("Enter") and browse it like any
  folder (@archives).
- *Small things that save time:* tabs that can be pinned, a list of the folders you visit most, filters by
  file type, colours by file name, a multi-rename tool, and a command palette that lists every command
  with its keys (#key("F1")).

#warning[
  A file manager changes and deletes files, and some operations can't be undone. *Use Qommander at your own
  risk and keep your own backups.* It asks you to accept the disclaimer the first time it starts
  (@disclaimer).
]

#shot("main-audio.jpg", [The main window: the active panel on the left, quick view of an audio file on the right.])

= Getting started

== Installing

Download Qommander from #link("https://qutrit.se/qommander/")[qutrit.se/qommander]. Installing a newer
version over an older one keeps your settings. Qommander was called xcommander up to version 0.15; installing
Qommander replaces xcommander and keeps its settings.

/ Ubuntu, Linux Mint, Debian: Ubuntu 24.04, Linux Mint 22, Debian 13 or newer, 64-bit. Install the `.deb`
  package from a terminal in the folder you downloaded it to, then start Qommander from the applications menu
  (under System):
  ```sh
  sudo apt install ./qommander_<version>_amd64.deb
  ```

/ Arch Linux: Arch, Omarchy, EndeavourOS, Manjaro, 64-bit. Install the `.pkg.tar.zst` package from a terminal
  in the folder you downloaded it to, then start Qommander from the applications menu:
  ```sh
  sudo pacman -U qommander-<version>-1-x86_64.pkg.tar.zst
  ```

/ Other Linux: Fedora 40, openSUSE Tumbleweed and other 64-bit distributions from 2024 on. Download the
  AppImage, make it executable and start it; nothing is installed. If it doesn't start, install FUSE 2
  (`libfuse2`, on Ubuntu 24.04 `libfuse2t64`).
  ```sh
  chmod +x qommander_<version>_x86_64.AppImage
  ./qommander_<version>_x86_64.AppImage
  ```

The `.deb` and Arch packages also add *Open in Qommander* to the right-click menu of folders in Nemo, the file manager
of Linux Mint. If Qommander is already running, a folder you open this way, or with `qommander <folder>`
in a terminal, opens as a new tab in the running window.

Some features use programs that are usually installed already, and are skipped if they aren't: `7z` (7-Zip)
for 7z, RAR and ISO archives, `udisksctl` for mounting drives, `zoxide` for popular folders from the shell,
and `xdg-open` to open files in their programs.

== The first start

The first time Qommander starts, it shows #ui[Before you start]: the gist in three lines, then the full
disclaimer. Read it, tick the box and click #ui[I agree]; or
click #ui[Quit] to close it without using it. You are asked again only if the disclaimer changes. You can read
it again any time from the command palette (#key("F1"), then #ui[Disclaimer]) or from #ui[About Qommander].

#shot("disclaimer.jpg", [The disclaimer, shown once before first use.], width: 85%)

== The window

#shot("main.jpg", [Two panels, the left one with two tabs. Two files are selected on the right (amber).])

- *Toolbar* at the top: refresh, #ui[Hidden] (show hidden files), back and forward, up, home, the most used
  tools and #ui[● Recorder]. #ui[Preferences] and #ui[?] (the command palette) are on the right.
  #ui[Hidden], #ui[Quick view] and #ui[● Recorder] are outlined in the accent colour while they're on.
- *Two panels*, each with its tabs, the folder's path (click it to type a path) and the free space on that drive.
  The active panel has a coloured frame and a filled cursor; the other panel's cursor is a faint outline.
  #key("Tab") switches panels.
- *Columns:* name, extension, size, date and attributes. Click a heading to sort by it, again for the other
  way round. Folders always come first.
- *Status line* under each panel: how many folders and files there are and their size, or, once you select
  some, how many of them are selected and their size.
- *Command line* at the bottom: type a command and press #key("Enter") to run it in the panel's folder.
  `cd folder` changes the panel's folder instead.
- *Function key bar:* the F-key commands from #key("F2") Rename to #key("F10") Exit, also clickable.
  #key("F8") #ui[Trash] moves to the Trash; #key("Shift", "F8") deletes permanently.
- *Messages* appear for a few seconds at the bottom of the window. Errors stay longer, and leave a red
  #ui[⚠] with their number in the toolbar until you look at them. Click it, or choose #ui[Messages] in the
  command palette, to see the notes and errors of the session; #key("Enter") copies one.

Drag the gap between the panels to resize them; double-click it to make them equal. The layout, tabs and
settings are restored the next time you start Qommander.

== Moving around

#keys(
  ([#key("↑") #key("↓") #key("PgUp") #key("PgDn") #key("Home") #key("End")], [Move the cursor.]),
  ([#key("Enter")], [Open a folder or archive; open a file in its program.]),
  ([#key("Backspace")], [Go to the parent folder.]),
  ([#key("Alt", "←") #key("Alt", "→")], [Back and forward in the tab's history.]),
  ([#key("Alt", "Shift", "H")], [Folder history: the folders this tab has been to, latest first; type to narrow it.]),
  ([#key("Tab")], [Switch to the other panel.]),
  ([#key("Ctrl", "L")], [Type a path.]),
  ([#key("Ctrl", "`") #key("Ctrl", "\\")], [Home folder; root folder. Also by key position where these need a dead key
    or AltGr: on a Swedish keyboard #key("Ctrl", "§") and #key("Ctrl", "'").]),
  ([Typing letters], [Quick search: jumps to the first name that starts with (or contains) what you type;
    #key("↑") #key("↓") go to the next match, #key("Esc") ends it.]),
  ([#key("Ctrl", "←") #key("Ctrl", "→")], [Open the folder under the cursor (or this one) in the left or right panel.]),
  ([#key("Alt", "O")], [Open the folder under the cursor (or this one) in the other panel.]),
  ([#key("Alt", "I")], [Show this folder in the other panel too.]),
  ([#key("Ctrl", "U")], [Swap the two panels.]),
  ([#key("Ctrl", "R")], [Refresh. Panels also refresh by themselves when a folder changes.]),
)

A folder that takes a while to read (on Proton Drive, a server, a network drive, or one with a great many
files) shows it: a line sweeps along the top of the list, and after a moment a card says which folder is
being read, for how long, and, for folders on this computer or a network drive, how many entries so far.
#key("Esc") stops waiting and keeps the folder you were in.

== Selecting

Most commands work on the *selected* files, or on the file under the cursor when nothing is selected. Selected
names are shown in amber.

#keys(
  ([#key("Insert")], [Select or deselect the file under the cursor, and move down.]),
  ([#key("Space")], [The same, and for a folder also calculate its size. While quick view shows audio,
    #key("Space") plays and pauses instead (see #link(<audio>)[Audio files]).]),
  ([#key("Shift", "↑") #key("Shift", "↓")], [Extend the selection while moving; also with #key("PgUp"), #key("PgDn"), #key("Home"), #key("End").]),
  ([#key("Ctrl", "A")], [Select all.]),
  ([#key("+") #key("-")], [Select or deselect by mask, e.g. `*.jpg;*.png`.]),
  ([#key("*")], [Invert the selection.]),
  ([#key("Esc")], [Clear the selection.]),
  ([Click, #key("Ctrl")+click, #key("Shift")+click], [Select with the mouse.]),
)

= Working with files

== Copying and moving <copy>

Select files and press #key("F5") to copy them to the other panel's folder, or #key("F6") to move them. The
dialog shows where they go; you can type another folder or, for a single file, a new name. A name without a
folder, such as `notes-old.txt`, stays in the file's own folder.
#key("Shift", "F5") copies a file within the same folder, and #key("F2") renames. In the rename box the name
is selected without its extension; #key("F2") again selects the extension, then all of it. `.tar.gz` and the
other compressed tarballs count as one extension, there and in the Ext column.

#shot("copy-dialog.jpg", [The copy dialog: where to, what to do with existing files, and verification.], width: 80%)

/ When a file already exists: #ui[Ask if files exist] looks once the files are counted: if any are there
  already, the Transfers window lists them with the size and date of both, and you choose a rule for all of
  them and, where you like, another for single files. Other jobs go on meanwhile. #ui[Overwrite older]
  replaces a file only if the source is newer; #ui[Replace if size or date differs] leaves those that match
  in both; #ui[Skip existing] and #ui[Overwrite all] do what they say. #ui[Keep both] gives a numbered name to
  the new copy, or to the file that was there. #ui[Resume] skips files that are already complete and continues
  partial ones, for example after a crash or an unplugged drive; it first checks that the partial data matches
  the source as it is now (files up to 1 MB just start over). It leaves anything of another kind that is in
  the way, such as a file where a folder should go, and lists it. No choice replaces a link to a folder with a
  real folder, except that #ui[Keep both] gives the link another name. Unpacking and Proton Drive can't ask:
  they skip what is there.
/ Verify after copying: #ui[Off], #ui[xxHash3] (fast), #ui[SHA-256] or #ui[BLAKE3]. Each copy is flushed to
  the disk, dropped from the memory cache and read back, and its checksum is compared with the source's. The
  source is hashed while it's copied, so it's read only once. That waiting and reading back takes time: to a
  USB hard disk, a verified copy can take several times as long as one without, most of all for many small
  files. The checksum itself (xxHash3 especially) costs next to nothing.

#shot("copy-job.jpg", [The Transfers window during a verified copy, with one job queued and one finished.])

Copies run in the background, so you can keep working meanwhile.

- The pause button *pauses* a job. Pausing closes all its files, so the drive can be used or even unmounted; resume
  continues where it stopped.
- A small card at the lower right shows all transfers together: how far they are, the speed and the time left,
  with a button that pauses or resumes them all and #ui[✕] to cancel (with several jobs it asks, and a second
  click cancels them all). Click the card to open the *Transfers* window, which you can move and resize. Close
  it, or press #key("Esc"), to get the card back.
- The window has the running, queued and finished jobs on the left; click one to see it on the right. A copy or
  move lists all its files as soon as they are counted, each waiting, on its way (with how far it is), done,
  skipped, failed or verified. #ui[Follow] keeps the file being copied in view; scrolling turns it off.
  #ui[Failed], #ui[Skipped] and #ui[Verified] show only those.
- Under a job's title a line says where it takes from and where to, as #ui[folder → folder].
- #ui[Destination] is the folder each file goes to. Drag the line before it to give one of #ui[File] and
  #ui[Destination] more room; a long name or path is cut short, and pointing at the row shows both in full.
- While transfers are unfinished, #ui[When done] in the window says what to do after the last of them:
  #ui[Nothing], #ui[Suspend] or #ui[Shut down]. When the files go to a USB stick, card or other removable
  drive, #ui[Eject] with its name is offered too. It's for these transfers only. Nothing is done if any of them failed or was
  cancelled. Before suspending or shutting down, a minute is counted down with #ui[Cancel]; it doesn't
  shut down or suspend while the recorder is recording.
- A finished job shows how long it ran, how fast it copied, how long verifying took, and the graph of
  the copying speed. Reading back to verify is measured by itself: it isn't in the graph or the average.
  After a verified copy or move
  to a drive of this computer, #ui[Save checksums] writes a checksum file of the verified files in the folder
  they are in, from the hashes the copy made (#link(<checksums>)[Checksums] tells how to check it later). A
  copy verified with xxHash3 gives an XXH128 file.
- When a job ends while you are in another window, a desktop notification says so, if it ran for ten seconds
  or more or something failed.
- #ui[Skip file] beside the name of the file being copied leaves that one out and goes on with the next: what
  was written of it is removed, a file already under its name stays, and a move keeps the original. It acts
  between blocks, also while a failing file is being retried; a drive that doesn't answer at all has to
  give up first.
- Closing Qommander while jobs, a delete or a multi-rename are unfinished asks first. #ui[Keep running], also #key("Enter") and
  #key("Esc"), goes back; #ui[Quit anyway] stops them. What is finished stays, the file on its way is left
  as a hidden part file, and nothing starts again by itself: run the copy again, with #ui[Resume] to
  continue a large file.
- Finished jobs stay under #ui[History] until you close Qommander. To open the window when nothing runs, choose
  #ui[Transfers] in the command palette.
- A job first counts what it will copy, showing the files and size found so far (#ui[Counting files…]); on a
  USB drive with a few hundred thousand files that takes a few seconds. Then it checks the free space and starts.
- A move to another drive ends with #ui[Removing the moved originals], which on a slow drive takes a moment.
- A copy goes at the speed of the disk it writes to: what it wrote is sent on to the disk as it goes, rather
  than piling up in memory (Linux would hold several GB, then make the copy wait for minutes). So the speed
  and time left are the disk's own, a job is done when its data is on the disk, and ejecting afterwards is
  quick. Some large portable disks (those with SMR recording) slow down a lot after the first few GB of a long
  write, sometimes to almost nothing for a while; that is the disk, not a hang.
- Jobs that use the *same disk* run one at a time, in a queue you can reorder; jobs on different disks run in
  parallel.
- #key("↑") on the first queued job takes over: the running job goes on hold, with its files closed, and the
  moved one starts. The held job continues where it stopped when its turn comes, or at once if you move it up
  again.
- #ui[Start now] on a queued job runs it beside the others instead, for a small job that shouldn't wait for a
  large one. On hard drives and many USB sticks, two jobs at once can take longer than one after the other. A job
  that works on the same files as a running one stays in the queue. Unpacking whole archives counts as writing
  to the whole destination folder. Proton Drive jobs always wait their turn.
- Read errors and checksum mismatches are retried three times. Files that still fail are listed at the end
  with the reason, and you can retry the ones you choose.
- A *read-only folder* (no write permission, such as `dr-xr-xr-x`) can't be written into, and its files can't
  be moved out of it. A move stops there before copying anything. If the folder is yours, the list of failed
  files offers #ui[Allow writing and retry]: it gives you write permission while it finishes, then puts the
  folder's permissions back.
  This is for folders on this computer: a move out of a read-only folder on a server still copies the files
  and then reports that the originals couldn't be removed.
- Each file is written under a hidden name (`.name.qommander-part`) and gets its real name only when it is
  complete (and verified, if chosen). A file being replaced stays until then. So a copy cut short by a crash, a
  power cut or an unplugged drive never leaves a half-written file that looks finished; a leftover part file is
  replaced by the next copy, and #ui[Resume] continues it.
- A move to another drive copies each file first and deletes its source only once it has arrived. Files that
  were skipped or failed stay where they were. If you stop a move, what arrived is moved and the rest is
  untouched; moving the same files again finishes the job, as files already there with the same content
  count as arrived.
- USB sticks with FAT or exFAT don't tell upper and lower case apart, so `Readme` and `README` would be one
  file there. The second is then not copied, and is listed with the reason, instead of replacing the first.
- Before a job starts, it checks that the drive has *room* for what it will write, counting files that are
  skipped or replaced. If not, nothing is copied and the job ends with the reason; free some space and retry.
- FAT sticks can't store files over *4 GB*. Such files fail at once, without writing anything, and the rest
  is copied. exFAT and NTFS have no such limit.
- Named pipes, sockets and device files are skipped: they aren't files with contents to copy.
- What a copy keeps: the contents, the dates (also of the folders it creates), the permissions except setuid
  and setgid, and between drives on this computer the extended attributes and ACLs. Ownership (that needs
  administrator rights) and hard links (each becomes a file of its own) aren't kept.
- A move within one drive renames, also into a folder that exists already: only what is there by the same
  name is copied. Copies without verification within a network share (SMB, NFS) or on Btrfs and XFS are done
  by the server or the file system itself, which is much faster.

Copy, cut and paste also work between folders and tabs: #key("Ctrl", "C"), #key("Ctrl", "X"),
#key("Ctrl", "V"). You can also drag files to the other panel; hold #key("Shift") to move instead of copy.

== Deleting

#key("F8") or #key("Delete") moves the selected files to the *Trash*, the same Trash as the desktop's file
manager uses, so you can restore them from there. #key("Shift", "F8") or #key("Shift", "Delete") deletes
them *permanently* after asking.

If a read-only folder of yours is in the way, Qommander asks whether to allow writing before it deletes
anything. The folders still there afterwards get their permissions back; a folder moved to the Trash stays
writable, so that the Trash can be emptied.

#warning[
  Permanent deletion can't be undone. Files deleted on some network drives and removable drives may also
  bypass the Trash. Check the selection before you confirm.
]

== Permissions <permissions>

Right-click a file, folder or selection and choose #ui[Permissions…] (also in the command palette) to say who
may *read*, *write* (change) and *execute* (run) it: the owner, the group, and others. The same can be typed as
a number, such as `644` or `755`. A folder needs execute to be opened, and write for files to be added to it or
removed from it.

- With several items, a box with a dash means they differ: each keeps its own unless you click the box.
- #ui[Apply to everything inside] also goes through the selected folders. Only the boxes you clicked, or the
  number you typed, are applied, and execute isn't added to files that have none, so documents don't turn into
  programs. Links are left alone, and what they lead to.
- What couldn't be changed is listed with the reason: for one thing, only an item's owner can change it.
  Changing the owner or group isn't possible here.

It works on this computer's drives and on servers reached with SFTP, not on Proton Drive or in archives.
FAT and exFAT drives don't store permissions.

== New folders and files

#key("F7") makes a new folder and opens it in the same panel (for `a/b/c`, the deepest one), so you
can fill it straight away; #key("Backspace") takes you back. To stay where you are with the cursor on the
new folder instead, turn off _Open a new folder after making it_ under #ui[Preferences → File list]. #key("Shift", "F4") makes a new empty file. #key("F4") opens the file under the
cursor in a text editor: the one in the `QOMMANDER_EDITOR` environment variable if set (it may include
options, such as `code --wait`), otherwise `xed`, `gnome-text-editor` or `gedit`, whichever is installed.

== Folder sizes

Folders show a dash (#ui[—]) in the size column until you ask for their size: #key("Space") on a folder, or #key("Alt", "Shift", "Enter")
for every folder in the panel. The status line then adds them up.

== Checksums <checksums>

A checksum file records a hash of each file, so you can tell later, or on another computer, whether the files
are still exactly the same.

/ Create: select files or folders (folders are taken with everything in them) and press #key("Ctrl", "K").
  Choose the algorithm (SHA-256, SHA-512, SHA-1, MD5, BLAKE3, XXH128, or CRC32 as an SFV file) and whether
  to write one file listing them all, or one next to each file (`photo.jpg.sha256`). The files are the same
  as `sha256sum`, `md5sum`, `b3sum`, `xxhsum` and SFV tools write, and those tools can check them.
/ Verify: #key("Enter") on a checksum file checks every file it lists (#key("F4") still opens it for
  editing). Besides the files Qommander writes, it reads `SHA256SUMS`, `MD5SUMS` and similar lists, and BSD
  style lines such as `SHA256 (file) = …`. The result lists failed, missing and unreadable files first;
  #ui[Copy report] copies it as text.
/ One file: #key("Ctrl", "Shift", "K") on any other file asks for the hash to compare with, for example the
  SHA-256 a download page gives. Paste it as it is (`sha256:…` or a line from a checksum list works too);
  the algorithm is worked out from its length. Leave it empty to just calculate the hash and copy it.

Long runs show their progress and can be stopped; nothing is written when you stop. Checksums work on
this computer's files, not on servers or inside archives.

== Right-click menu

Right-click a file or the selection for the most common commands, each with its key if it has one, and
for #link(<permissions>)[Permissions…]. Middle-click a folder to open it in a new tab.

= Viewing files

== Lister (F3)

#key("F3") shows the file under the cursor: text, a hex dump of binary files, or a picture. #key("T") and
#key("H") switch between text and hex, #key("W") wraps long lines, #key("L") shows or hides line numbers, #key("N") and #key("P") step to the next and
previous file, the arrow keys, #key("PgUp"), #key("PgDn"), #key("Home") and #key("End") scroll, and
#key("Esc") closes it. Of a text file over 2 MB only the first 2 MB are shown, and of a hex dump the first
256 KB; a line above says so, here and in quick view.

== Quick view (Ctrl+Q)

#key("Ctrl", "Q") turns the *other* panel into a preview of the file under the cursor, and follows the cursor as
you move. It shows text, pictures, a folder's size and contents count, and audio files (@audio). Press
#key("Ctrl", "Q") again to get the panel back.

=== Syntax colours

Quick view and #key("F3") colour program code and configuration files: Python, Rust, C and C++, JavaScript and
TypeScript, shell scripts, JSON, YAML, TOML, Markdown, HTML, CSS, SQL: about 200 languages in all. The language
comes from the file's name or extension, or from its first line (`#!/usr/bin/env python3`), and quick view
names it on its status line. The colours come from the theme, so they change with it. Very large files are
coloured as far as the first megabyte; the rest shows plain. To see plain text everywhere, turn off
_Syntax colours_ under #ui[Preferences → File list].

Abaqus input files (`.inp`, `.incl`, and `.inc` when it starts like an Abaqus deck) are coloured too:
keywords, parameters and their values, comments, and set and surface names in data lines; the numbers of
meshes stay plain. To colour another format, put its Sublime Text syntax file (`.sublime-syntax`) in
`~/.config/qommander/syntaxes`; it is read when Qommander starts.

Text has line numbers in a column on the left; a wrapped line keeps one number, and copied text leaves the
numbers out. Turn them off with _Line numbers_ under #ui[Preferences → File list], or press #key("L") in
#key("F3").

=== Documents

Quick view and #key("F3") show documents with the apps that make them, when they are installed (their
command-line programs on the PATH):

- *PDF* pages with PdfCraft (`pdfcraft-cli`). PdfCraft won't draw a document that forbids copying, as many
  manuals do; with poppler installed (`pdftoppm`), Qommander draws those pages with it instead.
- *Word documents* (`.docx`, `.doc`, `.odt`, `.rtf` and templates) with WordCraft (`wordcraft-cli`).
- *Presentations* (`.pptx`, `.ppsx`, `.potx`, `.deckcraft`) with DeckCraft (`deckcraft-cli`), a slide at a time.
- *Spreadsheets* (`.xlsx`, `.xlsm`, `.xls`, `.ods`) with GridCraft (`gridcraft-cli`): a sheet's cells as a table,
  with column letters and row numbers, showing what the cells show (amounts, dates and percentages as
  formatted). Up to 500 rows and 60 columns; a line under the table says how much more there is.

Click #ui[‹] and #ui[›] to turn pages, slides or sheets (in #key("F3") also #key("←") and #key("→")); quick view
remembers the page when you come back to the file. The button on the right opens the file in its app (a PDF
at the page shown). Files on servers and inside archives work too. Without the app, the file shows as text
or hex as before, with a note.

= Audio files <audio>

Quick view plays and measures WAV, AIFF, FLAC, MP3, Ogg Vorbis, Opus and M4A/AAC files. Audio inside an
archive plays straight from the archive.

== One file

#shot("audio-detail.jpg", [Quick view of a drum loop: markers on the waveform, the Fill region selected and looping, the spectrum analyser, format, ACID tempo and sampler loop.], width: 75%)

/ Waveform: one lane per channel. Faint peaks with a solid RMS core, grey until played and coloured once
  played. The mouse wheel zooms around the pointer, down to single samples; #key("Shift")+wheel scrolls; #ui[Fit]
  shows the whole file again. While playing, the view follows the playhead. #ui[?] beside the buttons under
  the waveform lists these mouse actions.
/ Playing: click anywhere in the waveform to play from there. #key("Space") or #key("Ctrl", "P") plays or pauses,
  #key("Ctrl", "Shift", "P") loops seamlessly. With #ui[Auto-play] on, each audio file starts playing as soon as
  the cursor reaches it, which is handy for auditioning samples. While audio is shown, #key("Space") doesn't
  select files (#key("Insert") and #key("Shift")+arrows still do); #ui[Preferences → File list] can give
  #key("Space") back to selecting.
/ Spectrum analyser: under the player, third-octave bars from 31.5 Hz to 20 kHz show what's playing, in dBFS
  (a full-scale sine reaches the top), with a tick that holds each band's peak. Point at a band for its name,
  level and peak. When playback stops, the bars fall back.
/ Markers: loop points from a sampler (green), cue points (orange) and regions (blue, a cue with a length)
  are drawn on the waveform with their names in a flag along the top. For an ACID loop, short ticks mark
  the bars, and a purple line shows where the loop ends if the file runs on past it. Click a flag to play
  from there; a loop or region is selected first, so it plays (or loops) on its own. Pointing at a flag
  shows its times next to the playing time.
/ Selection: drag across the waveform to select a part. It plays at once, and #ui[Play] and #ui[Loop] keep to
  it until you click outside it or press #ui[Clear]. #key("Shift")+click moves the nearer edge, or with
  nothing selected selects from the playhead to the click. The line under the player shows where the
  selection is and how long, in time and samples.
/ Export: #ui[Export…] saves the selection as a new WAV file next to the original (or in your home folder,
  for files on a server or in an archive), at the file's own sample rate. 16- and 24-bit files keep their
  bit depth, sample for sample; float, MP3 and other compressed files are saved as 32-bit float. It asks
  before replacing a file.
/ Spectrogram: #ui[Spectrogram] shows frequency over time instead of the waveform, from 20 Hz at the bottom
  to the highest frequency at the top, on a logarithmic scale; the brighter, the louder (down to −120 dB).
  It shows hum (a line at 50 or 60 Hz and its multiples), rumble, resonances, clicks and where a lossy
  encoder cut the highs. It zooms like the waveform, and pointing at it shows the time and frequency. It
  appears once the levels are measured, and works for files up to about 45 minutes at 48 kHz.

#shot("audio-spectrogram.jpg", [The same drum loop as a spectrogram: kick drums at the bottom, hi-hats at the top.], width: 75%)

/ Format: container and codec, the file's real sample rate and bit depth (not the sound card's), channels,
  exact length in samples, bitrate, and for MP3 files whether it's VBR or CBR, the encoder and the gapless
  delay.
/ Levels: sample peak and true peak, RMS, integrated loudness (LUFS, as EBU R128 / ITU-R BS.1770), short-term
  and momentary maximum, loudness range, crest factor, DC offset, clipping (three or more samples in a row
  at full scale), stereo correlation and balance, silence at the start and end, and 16-bit content padded to
  24 bits. Values that need attention are shown in orange or red.
/ Tags and chunks: title, artist and other tags, and what samplers and recorders write: ACID tempo, beats and
  root note, sampler root note and loop points, and Broadcast WAV description, originator, date and timecode.

== Several files at once

Select two or more audio files (for example with #key("Ctrl", "A") or #key("Insert")) while quick view is on, and it
stacks a waveform for each, up to 50. Under each waveform: format, sample rate, bit depth, channels, length in
time and samples, size, sample peak and integrated loudness, plus tempo, key and loop type when the file
carries them.

#shot("multi-detail.jpg", [Several samples compared: one plays at a time, with the spectrum analyser above.], width: 75%)

Only one file plays at a time. Click a waveform to play that file from there, or its #ui[▶] button.
Double-click a file for its full view, with markers, selection, the spectrogram and every detail; the files stay
selected, moving the cursor shows the next selected file, and #ui[← All … files] goes back to the stacked view.
If the file was playing, it carries on. #key("Space") plays and pauses here too, and the spectrum analyser sits
above the files. Markers, selections and
the spectrogram are in the single-file view only.
#key("Ctrl", "P") plays the file under the cursor, or pauses the one playing. With #ui[Auto-play] on, moving
the cursor through the files plays each in turn. Deselect the files to go back to the single-file view.

== Recording (Ctrl+Shift+R) <recorder>

#key("Ctrl", "Shift", "R"), or #ui[● Recorder] in the toolbar, turns the *other* panel into a recorder
(and closes it again; the button reads #ui[● Recording] in red while it records). It records what you hear, that is whatever
the computer plays to an output, or an input such as a microphone or an audio interface's inputs. Recordings
go into the folder of the active panel, shown after the name; move around in that panel to choose another
folder.

Pick the *source* (outputs, then inputs; the default one is marked), the *channels* (a pair as stereo, or one
channel as mono, which matters for interfaces with many channels), the *rate* (the device's own, or another
that PipeWire converts to) and the *format*: WAV 16-bit, 24-bit or 32-bit float. The name starts as the date
and time; change it before recording if you like. A name already in the folder gets "(2)" added.

While the recorder is open it listens, so you can set levels before recording:

- The *waveform* of the last 20 seconds, one lane per channel; what is being recorded is drawn in the accent
  colour, so pauses show as gaps.
- *Level meters*: the sample peak of each channel from −60 to 0 dBFS, orange above −12 and red above −1, with
  a peak hold.
- *Loudness* after EBU R128: momentary (M, 0.4 s), short-term (S, 3 s) and integrated (I) over the recording so
  far, in LUFS, and the number of samples at or over full scale (*overs*).
- The third-octave *spectrum analyser*, as under the audio player.

#key("Alt", "R") (or #ui[● Record]) starts recording, and the button pulses red while it records. The file appears in the folder straight away and grows
while you record. #key("Alt", "R") again pauses: the meters keep moving but nothing is written, and
#key("Alt", "R") or #ui[● Continue] carries on *in the same file*. #key("Alt", "S") (#ui[■ Stop]) closes the file
and puts the cursor on it, ready for quick view, and the recorder is ready for the next recording.

The file's header is kept up to date every second, so even if Qommander or the computer stops mid-recording,
the file plays up to that point. A recording that would pass the 4 GB limit of WAV files carries on in a new
file named "… (part 2)". While recording, the recorder can't be closed and its panel can't be made active;
quitting Qommander stops the recording and closes the file first.

Recording needs PipeWire, the sound system of current Linux Mint and Ubuntu, with its `pw-record` program
(package `pipewire-bin`). Outputs are recorded from the device itself rather than from its "monitor", which
on some professional audio interfaces delivers only silence.

= Music player <music>

Quick view is for samples; the music player is for listening. It keeps playing while you browse, works
through a queue, and plays albums without gaps between tracks. It plays MP3, FLAC, Ogg Vorbis, M4A (AAC and
ALAC), WAV and AIFF files on this computer, network drives included; not Opus.

- *Playing.* #key("Alt", "Enter") on a music file plays it and then the rest of the folder's music after it.
  On selected files, or on a folder, it plays those: a folder gives all the music below it, each folder's
  tracks by disc and track number. #key("Alt", "Q") adds them to the queue instead. Both are also in the
  right-click menu (#ui[Play], #ui[Add to queue]).
- *The bar* above the command line shows the cover, title, artist and album, the time, and has previous,
  play / pause and next, a slider to move in the track, the volume, and #ui[☰] for the queue.
  #key("Alt", "M") plays or pauses, #key("Alt", "N") and #key("Alt", "B") go to the next and previous
  track (in its first seconds #key("Alt", "B") goes back a track, later to the start of this one).
  #ui[✕] stops and closes the player. #key("Alt", "M"), or #ui[Resume last played music] in the command
  palette, brings it back with the queue, the track and the place in it, also after a restart.
- *Playing a sample in quick view* pauses the music.
- The queue, the track and the place in it are there again after Qommander restarts (paused).

== The queue (Alt+Shift+Q) <queue>

#key("Alt", "Shift", "Q") or #ui[☰] shows the queue in the other panel. It works like a file list:

#keys(
  ([#key("Tab")], [Into the queue (a cursor on the playing track), and back to the files]),
  ([#key("↑") #key("↓") #key("PgUp") #key("PgDn")], [Move the cursor]),
  ([#key("Enter"), double-click], [Play the track]),
  ([#key("Space")], [Play / pause]),
  ([#key("Insert") #key("Shift", "↑↓") #key("Ctrl", "A")], [Select tracks; Ctrl+click and Shift+click too]),
  ([#key("Del")], [Remove the selected tracks (or the one under the cursor) from the queue]),
  ([#key("Alt", "↑") #key("Alt", "↓"), drag], [Move tracks: drag the selected ones together, or one]),
  ([#key("Esc")], [Clear the selection; again: back to the files]),
)

Removing tracks only takes them out of the queue; the files stay. #ui[Save as playlist…] writes the queue as
an `.m3u8` playlist into the folder beside it, which other players read too; #key("Enter") on a playlist
(`.m3u`, `.m3u8`) plays it.

Below the queue (drag the handle between them to share the space) are the playing track's *details*: the
cover, the format (codec, bit depth, sample rate, channels, bitrate) and every tag. Under them the third-octave
*spectrum analyser*, *level meters* and *loudness* (EBU R128; integrated over the track so far) move with the
music. #ui[Spectrum] and #ui[Levels] above them switch each off (and back on); what is off isn't worked out
at all, which saves a little work. #ui[⌄] folds the details away and gives the queue the height.

*Music mode.* The button beside #ui[✕] in the queue's header, or #key("Alt", "Shift", "M"), gives the queue the
whole window: the file panel, the command line and the function keys step aside, the cover and the analyser
grow. #key("Esc") or the same button brings the files back.

*On the desktop.* Qommander tells the desktop what it plays (MPRIS): Cinnamon's sound applet in the panel
shows the track, its cover and the play, pause, previous and next buttons, and the keyboard's media keys
work even when Qommander isn't the active window. The cover is the one in the file's tags, or else a
`cover.jpg`, `folder.jpg` or `front.jpg` (or `.png`) beside it.

The music plays through PipeWire with its `pw-cat` program (package `pipewire-bin`), as the recorder records.
Every change in level, at a pause, a stop, moving in the track, changing the volume or quitting Qommander,
is spread over a few milliseconds, so it never clicks in speakers or headphones.

= Archives <archives>

Qommander opens archives as if they were folders. Press #key("Enter") on a `.zip`, `.tar`, `.tar.gz`,
`.tar.bz2`, `.tar.xz`, `.tar.zst`, or on a single `.gz` or `.xz` file. With the `7z` program installed, 7z, RAR
and ISO files open the same way. The path shows the archive's name, and #ui[archive · read-only] where the free
space usually is.

#shot("archive.jpg", [Inside a zip file: browse, view, play and copy out.])

Inside an archive, #key("F3"), quick view and #key("Enter") work as usual (#key("Enter") opens a temporary copy of
the file in its program). #key("F5") or dragging copies files out, with the usual choices for existing files.
Archives are *read-only*: to change one, unpack it, change the files and pack it again.

/ Pack: select files and press #key("Alt", "P") (or #key("Alt", "F5"), which the desktop may take) to pack them into an archive in the
  other panel or, chosen in the dialog, next to the files: zip, tar.gz, tar.xz, tar.zst or, with `7z`
  installed, 7z. #ui[Preferences → Copy & move] sets which is offered first.
/ Unpack: #key("Alt", "F9") (or #key("Alt", "U")) unpacks the selected archives (or the one under the
  cursor), after asking where: into the other panel, or this one, next to the archives (#key("↑") #key("↓") switch,
  and the last choice is remembered). Several archives are one job, with the progress of them all; each gets a
  folder of its own when it holds several items. The right-click menu offers it too.

= Finding and organising

== Find files (Ctrl+Shift+F)

#key("Ctrl", "Shift", "F") (or #key("Alt", "F7"), if your desktop doesn't use it) searches the current folder
and its subfolders. Give name masks such as `*.rs;*.toml` (a plain word means "contains"), and optionally text
the files must contain. Results appear while it searches; #key("Enter") goes to the file, #key("F3") views it.
#ui[Results to panel] puts them all in a results panel (see below).

== Go to file (Ctrl+G) and Go to folder (Alt+C) <fuzzy>

When you roughly know a name, #key("Ctrl", "G") is quicker than Find files. It lists every name below the panel's
folder and narrows the list as you type, the way the `fzf` tool does: the letters only have to come in order, so
`qcmdrs` finds `qommander/src/cmd.rs`. The best matches come first and the matched letters are underlined.

#key("Alt", "C") does the same for folders only. Before you type, it lists the folders you go to most (the ones
from Popular folders, from anywhere), and they stay a little ahead of other folders that match as well.

/ Enter: goes to the file, with the cursor on it (a folder opens).
/ Ctrl+Enter: opens the file in its program (a folder: in a new tab).
/ Tab: marks a name (Shift+Tab marks and moves up); Alt+Enter puts the marked names, or all the matches, in a
  results panel.
/ Ctrl+D: searches the whole computer instead of the panel's folder. Other drives (under `/media` and `/mnt`) are
  left out: go to the drive first to search it.

A few signs work as in fzf: `'word` must appear exactly, `^src` at the start, `.md$` at the end, and `!test`
leaves out names containing "test". Separate several words with spaces. Capital letters match only capitals;
lower case matches both. Hidden files are listed when the panel shows them (#key("Ctrl", "H")).

A word with `*` or `?` in it is a wildcard mask on the whole name instead, as in Find files, in any case: `*way*.wav`
lists the WAV files with "way" in the name, `IMG_????.jpg` the photos with four characters after `IMG_`, and
`[abc]` stands for one of a, b or c. Masks and fuzzy words mix: `*.wav kick` ranks the WAV files by how well they
match "kick". `!*.tmp` leaves those names out, and a mask with a / in it (`src/*.rs`) applies to the whole path.

#key("F1") in the dialog (or #ui[Search tips]) lists examples like these; Enter or a click tries one. While the
query holds a mask, a line under it shows how it is read (mask, left out, fuzzy), and when a mask finds nothing,
the dialog offers it opened up, for example `IMG_????*` for `IMG_????`.

=== Results panels

A results panel is a tab that holds names from several folders, shown with their path from the folder they share.
Copy, move, delete, rename, view and play them as in any folder. The tab is called #ui[Results]; #key("Backspace")
(or `..`) turns it back into that shared folder.

== Filters

/ By type: #key("Ctrl", "F") shows only some file types, typed (`iso deb`) or picked from the chips of the types
  in the folder. Folders stay visible.
/ By name: #key("Ctrl", "I") filters by part of the name, with `*` and `?` wildcards; folders are filtered too.

Click the filter bar's label to switch between the two; #key("Esc") clears the filter. Files hidden by a filter
are left out of operations, and the status line says so.

== Compare folders (Shift+F2)

#key("Shift", "F2") compares the two panels and selects, on each side, the files that are newer than on the
other side or missing there. Copy them over with #key("F5") to bring the two folders in line.

== Multi-rename (Ctrl+M)

#key("Ctrl", "M"), or #ui[Multi-rename…] in the toolbar, renames all selected files by a pattern, with a live
preview. Names that would collide are marked in red, and #ui[Rename] stays blocked until they're fixed. The
codes below are also buttons under the masks: a click puts one into the name mask where the caret is.

#shot("multi-rename.jpg", [Renaming holiday photos by date with a two-digit counter.], width: 85%)

#table(
  columns: (auto, 1fr),
  inset: 5pt,
  stroke: 0.5pt + nord4,
  table.header([*Mask*], [*Becomes*]),
  [`[N]`], [The old name, without extension.],
  [`[N2-5]` `[N3]` `[N2-]`], [Characters 2 to 5; the 3rd character; from the 2nd on.],
  [`[E]`], [The extension.],
  [`[P]`], [The parent folder's name.],
  [`[C]`], [A counter, with its start, step and number of digits set below.],
  [`[Y]` `[M]` `[D]` `[h]` `[m]` `[s]`], [The file's modification date and time.],
)

#ui[Search for] and #ui[Replace with] change text in the names, plain or as regular expressions, and #ui[Case]
converts to lower case, upper case or First Letter Upper.

= Tabs and places

== Tabs

#keys(
  ([#key("Ctrl", "T")], [New tab, a copy of the current one (or double-click a tab).]),
  ([#key("Ctrl", "W")], [Close the tab (or middle-click it).]),
  ([#key("Ctrl", "Shift", "T")], [Reopen the last closed tab.]),
  ([#key("Ctrl", "Tab") #key("Ctrl", "Shift", "Tab")], [Next and previous tab.]),
  ([#key("Ctrl", "Shift", "PgUp") #key("Ctrl", "Shift", "PgDn")], [Move the tab left or right. Or drag it along
    the bar, or onto the other panel's tabs to move it there.]),
  ([Right-click a tab], [Pin it, or close the others.]),
  ([#key("Ctrl", "J")], [Jump back to where the tab started, its home base.]),
  ([#key("Ctrl", "Shift", "J")], [Make the current folder the tab's home base.]),
)

A *pinned* tab stays where it is: going to another folder from it opens a new tab instead.

== Places (Ctrl+D)

#key("Ctrl", "D") opens the places menu: your favourite folders, home, Documents, Downloads and the other
standard folders, the Trash, the bookmarks of the desktop's file manager, and drives. #key("Alt", "1") and
#key("Alt", "2") open it for the left or right panel. Type part of a name to narrow the menu, for example
`usb` or `doc`; #key("Backspace") takes letters back.

- #key("Ctrl", "B") adds the current folder to the favourites, or removes it. #key("Delete") removes the
  highlighted favourite in the menu.
- Drives that aren't mounted are listed too: choosing one mounts it and opens it, asking for the passphrase if
  it's encrypted.
- Mounted drives have #ui[Eject] or #ui[Unmount]. Ejecting also locks an encrypted drive and powers off a USB
  stick, so it can be unplugged safely. Wait until running copies to the drive have finished.

== Popular folders (Alt+↓)

#key("Alt", "↓") lists the folders you go to most and most recently, in Qommander and, if `zoxide` is
installed, in the shell. Type to narrow the list, #key("Enter") opens, #key("Ctrl", "Enter") opens in a new tab.

= Servers (SSH) <servers>

Qommander opens folders on SSH servers (over SFTP) in a panel, like any folder here: browse, copy and move
both ways, rename, delete, make folders, view and play files, and edit them.

#key("Ctrl", "N") (or #ui[Connect to server…] in the places menu) asks for the server, the user name and
port, the folder to start in and, if needed, a private key. With a name under #ui[Name in Places], the server
is saved and listed under #ui[Servers] in the places menu (#key("Ctrl", "D")), where one click opens it again.
You can also type an address in the path bar: `sftp://johndoe@example.com/var/www`, or with a port,
`sftp://johndoe@example.com:2222/`. `~` is the folder you log in to.

- *Logging in.* Qommander uses your SSH agent first (the desktop unlocks your keys there when you log in), then
  the keys in `~/.ssh`, then asks for a password if the server allows one, or for a key's passphrase.
  Passwords are kept only until Qommander closes, so a dropped connection comes back by itself.
- *The first time* you connect to a server, Qommander shows its key fingerprint. Compare it with the one the
  server's owner gave you, then trust it; it is added to `~/.ssh/known_hosts`, as `ssh` does. If a server's key
  ever changes, Qommander refuses to connect and says which line of `known_hosts` to remove once you know why.
- *Copying* to and from a server is a normal job: queued, with pause, retry, #ui[Resume] for interrupted copies
  and #ui[Verify after copying], which reads the copy back from the server. A move within the same server is
  a rename.
- *Editing.* #key("F4") downloads the file, opens it in your editor and uploads it each time you save.
  #key("Enter") does the same with the file's own program. If someone changed the file on the server after you
  opened it, Qommander asks before replacing their version.
- *Deleting* on a server is always permanent: servers have no Trash. Qommander says so and asks first.
- Disconnect a server with #ui[Disconnect] under it in the places menu.

Finding files, packing and unpacking archives, the terminal and the command line work on this computer only:
copy the files here first.

= Proton Drive <proton>

Qommander opens your Proton Drive in a panel: browse it, copy and move files both ways, make folders,
rename, and move things to Drive's trash. It works through Proton's own command-line program,
`proton-drive`, which keeps your login. Qommander never sees your password or your keys.

- *Setting up.* Download `proton-drive` from Proton and put it in `~/.local/bin` (or anywhere on your PATH,
  or choose it in #ui[Preferences → Programs]). Sign in once with `proton-drive auth login` in a terminal; it
  opens the browser. Without the program, #ui[Proton Drive] in the places menu is greyed out.
- *Opening.* #ui[My files] and #ui[Shared with me] under #ui[Proton Drive] in the places menu (#key("Ctrl", "D")).
  You can also type `proton:/my-files/Folder` in the path bar; `proton:/` lists Drive's sections. If the session
  has expired, Qommander offers to sign in again (in the browser).
- *Copying* to and from Drive is a normal job (#key("F5"), #key("F6")), queued with the others, with pause and
  cancel. Drive jobs run one at a time. A download goes to a hidden folder next to the destination first and
  is moved into place when complete, so a cancelled download leaves nothing half-written behind. Files keep
  their modification time both ways.
- *Verify after copying* compares each file with the SHA-1 checksum Proton Drive keeps of it. No second
  download is needed.
- *When a file already exists on Drive*, an upload adds a new revision (Drive keeps the old one, under
  #ui[Version history] on the website), skips it, or keeps both under a new name (the new one is renamed). A
  file with the same content is never uploaded again. Downloads offer the usual choices, except asking.
- *Moving* from Drive puts the originals in Drive's trash once they have arrived here. Moving to Drive removes
  the originals here only once Drive has them.
- *Deleting* (#key("F8")) moves files to Drive's trash, where they can be restored on the Proton Drive website.
  Qommander doesn't delete from Drive for good: empty the trash on the website for that.
- *Proton Docs and Sheets* are shown dimmed in italics. They open on the website only and can't be copied.

Each call to Proton's program takes about a second, so Drive is slower to browse than a disk. A panel showing
Drive doesn't refresh by itself when something changes elsewhere: #key("Ctrl", "R") reloads it. Viewing and
editing files on Drive (#key("F3"), quick view, #key("F4")) isn't possible yet: copy them here first.

= Terminal and commands

- #key("F9") opens a terminal in the panel's folder: the one chosen in the system's preferred applications,
  or a command set in #ui[Preferences → Programs].
- The *command line* at the bottom (#key("Ctrl", "E")) runs a command with `sh` in the panel's folder.
  #key("Ctrl", "Enter") puts the name under the cursor on the command line, #key("Ctrl", "Shift", "Enter") its
  full path. #key("Tab") completes a file or folder name, as in a terminal; when several fit, a list offers
  them. #key("↑") #key("↓") step through earlier commands, and #key("Alt", "H") lists them to pick one. The
  last 200 are kept between sessions.
- #key("Ctrl", "Shift", "C") copies the full paths of the selected files to the clipboard.

#warning[
  Commands you type run with your user's rights, exactly as in a terminal. A wrong command can delete or
  change files; Qommander doesn't check what a command does.
]

== User menu (Ctrl+F2) <usermenu>

The user menu holds your own commands, for the things you do often: shrink pictures, write an image to a USB
stick, run a build. #key("Ctrl", "F2") shows the entries that fit the file under the cursor; type to filter
them, #key("Enter") runs one. The last entry, #ui[Edit the user menu…], opens the menu file,
`~/.config/qommander/menu`. The first time, Qommander writes it with a few examples and an explanation at the
top.

An entry is a title on a line of its own, followed by its commands, indented:

```
when *.jpg;*.png
Shrink to 1920 px into the other panel
    for f in %s; do convert "$f" -resize '1920x1920>' %D/"$f"; done

when dir
terminal
Git status of the folder
    cd -- %f && git status
```

- The commands run with `sh` in the panel's folder. When they finish, Qommander shows what they printed and
  whether they failed; if they printed nothing it just says so. Input is empty, so a command can't stop to ask
  something.
- A `terminal` line above the title runs the entry in a terminal instead (the one from #key("F9")), which stays
  open until you press #key("Enter"). Use it for commands that ask questions or take a long time.
- `when` lines above the title show the entry only for some files: `when *.iso;*.img` (masks as for file
  colours), `when dir` for folders, `when file` for files. With several, all must fit.
- Lines starting with `#` are comments.

#table(
  columns: (auto, 1fr),
  stroke: none,
  inset: (x: 6pt, y: 3pt),
  [`%f`], [the name under the cursor],
  [`%s`], [the selected names, or the one under the cursor],
  [`%d`], [the panel's folder],
  [`%b` `%x`], [the name without its extension, and the extension],
  [`%F` `%S` `%D` `%B` `%X`], [the same for the other panel],
  [`%{Question}`], [asks you for text when the entry runs],
  [`%%`], [a percent sign],
)

Qommander quotes names and answers for the shell, so don't put quotes around macros. Because `%` starts a
macro, `printf` and `date` formats need `%%`: `date +%%Y-%%m-%%d`. The commands run on this computer, so the
user menu doesn't work in a panel that shows a server, and file macros can't reach into an archive.

= Settings

#key("Ctrl", ",") or #ui[Preferences] in the toolbar. Changes apply at once; #ui[Done] keeps them and
#ui[Cancel] puts back what was there when the dialog opened.

#shot("preferences.jpg", [Preferences: the colour themes, with a preview of the one chosen, and zoom.], width: 85%)

/ Appearance: eleven colour themes, among them #ui[System], which follows the desktop's light or dark mode, and on
  Omarchy the desktop's theme (@omarchy-theme);
  32 more under #ui[More themes] (15 of them light), made by others for the kitty terminal, with each one's
  author and licence shown when you pick it; and your own (@own-themes). #key("↑") and #key("↓") or a click in the list change the theme at once. #key("F"), or a click on a theme's ☆, makes it a favourite: favourites are listed first. Zoom goes
  from 67 to 250 %. Zoom also works with #key("Ctrl", "+"), #key("Ctrl", "−"), #key("Ctrl", "0") and
  #key("Ctrl")+mouse wheel.
/ File list: show extensions in the names instead of an Ext column, show hidden files (#key("Ctrl", "H")),
  whether #key("F7") opens the folder it makes, and the phasing cursor: its outline fades in and out, solid again after each move, at the speed and thickness
  you choose.
/ File colours: colour files by name mask, e.g. `*.iso;*.img` in orange. Rules pick from seven colours of the
  current theme, so they stay readable when you change theme; #ui[Presets…] fills in rules for common file
  types, downloads or media. The first matching rule wins.
/ Copy & move: the default choices for existing files and for verification.
/ Programs: the terminal command for #key("F9").

== Your own themes <own-themes>

A theme is a small text file in `~/.config/qommander/themes`; #ui[Open themes folder] under
#ui[Preferences → Appearance] opens it. Qommander reads two kinds:

- *Qommander themes* (`.toml`). The quickest start is #ui[Save current theme as…]: it writes the theme you see
  as a file with every colour, each with a note on what it colours. Only `text`, `accent` and `panel` (or
  `background`) are needed; colours you leave out are mixed from those.
- *kitty terminal themes* (`.conf`), as they are: the background, foreground and the 16 terminal colours
  become the panel, text, accent and the palette, the way the built-in themes were made.

```toml
name = "Nord"
dark = true              # optional: worked out from the panel
background = "#2e3440"   # behind the panels and bars
panel      = "#3b4252"   # the file lists
text       = "#eceff4"
accent     = "#88c0d0"   # cursor, buttons, focus
selected   = "#ebcb8b"   # selected files

[palette]                # file colours and syntax colours
red = "#bf616a"
green = "#a3be8c"
```

The other colours are `alt_row`, `raised`, `hover`, `border`, `muted`, `on_accent`, `ok`, `danger` and `link`, and
the palette has `red`, `orange`, `green`, `cyan`, `blue`, `purple` and `pink`. Colours are written `#rrggbb` or
`#rgb`. Save the file and Qommander shows the change at once. Colours it mixes are made readable; colours you
set are kept as they are, and the list notes the ones that are hard to read (text needs a contrast of about
4.5:1). A file with a mistake is listed with what is wrong, and isn't used.

=== Omarchy's theme <omarchy-theme>

On #link("https://omarchy.org")[Omarchy], #ui[System] uses the desktop's theme and is listed with its name, such
as #ui[System (Omarchy: Nord)]. When you switch the desktop's theme, Qommander changes with it at once. It
reads the theme's `colors.toml` in `~/.local/state/omarchy/current/theme`: the background, foreground and accent,
light or dark, and the terminal colours for selected files, links and the palette. The other colours are mixed
from those and made readable, as for kitty themes. A theme without `colors.toml` is read from its `kitty.conf`.
To keep one theme whatever the desktop uses, pick any theme other than #ui[System].

Text Qommander shows in a monospace font (paths, the command line, the viewer, attributes) uses the desktop's
monospace font on Omarchy, whatever the theme, and changes with it when you pick another one
(#ui[Appearance → Font] in the Omarchy menu). Bitmap fonts such as Terminus can't be drawn, so with one of those it
stays Ubuntu Mono.

Omarchy draws the icons of the apps it knows in the theme's colours. The Arch package brings Qommander's icon
drawn for Omarchy's Papercraft and Arcade icon sets; copy it to your icons folder once, and it changes with the
theme from then on:
```sh
cp -r /usr/share/qommander/omarchy/icons/. ~/.config/omarchy/icons/
omarchy-theme-set-icons
```
If the icon doesn't change, a copy of the old one from an earlier install may be in the way: delete
`~/.local/share/icons/hicolor/scalable/apps/qommander.svg` and run the second command again.

#pagebreak(weak: true)
= Keyboard shortcuts

#key("F1") opens the *command palette*: every command with its keys. Type part of a name or a key (`tab`,
`ctrl+q`) to find one, and #key("Enter") runs it.


#columns(2, gutter: 1.2em)[
  #set text(9.5pt)
  *Files*
  #keys(
    ([#key("F2")], [Rename]),
    ([#key("F3")], [View]),
    ([#key("F4")], [Edit]),
    ([#key("Shift", "F4")], [New file]),
    ([#key("F5")], [Copy to other panel]),
    ([#key("Shift", "F5")], [Copy in same folder]),
    ([#key("F6")], [Move]),
    ([#key("F7")], [New folder]),
    ([#key("F8") #key("Del")], [Move to Trash]),
    ([#key("Shift", "Del")], [Delete permanently]),
    ([#key("Alt", "P")], [Pack]),
    ([#key("Alt", "F9")], [Unpack]),
    ([#key("F9")], [Terminal here]),
    ([#key("F10")], [Exit]),
  )
  *Tools*
  #keys(
    ([#key("F1")], [Command palette]),
    ([#key("Shift", "F1")], [This user guide]),
    ([#key("Ctrl", "Q")], [Quick view]),
    ([#key("Ctrl", "P")], [Play / pause audio]),
    ([#key("Ctrl", "Shift", "R")], [Recorder]),
    ([#key("Alt", "R")], [Record / pause / continue]),
    ([#key("Alt", "S")], [Stop recording]),
    ([#key("Ctrl", "Shift", "P")], [Loop audio]),
    ([#key("Ctrl", "Shift", "F")], [Find files]),
    ([#key("Ctrl", "G")], [Go to file (fuzzy)]),
    ([#key("Ctrl", "F")], [Filter by type]),
    ([#key("Ctrl", "I")], [Filter by name]),
    ([#key("Shift", "F2")], [Compare folders]),
    ([#key("Ctrl", "M")], [Multi-rename]),
    ([#key("Ctrl", "K")], [Create checksum file]),
    ([#key("Ctrl", "Shift", "K")], [Verify checksums]),
  )
  #colbreak()
  *Music*
  #keys(
    ([#key("Alt", "Enter")], [Play (a file: the folder from it on)]),
    ([#key("Alt", "Q")], [Add to the queue]),
    ([#key("Alt", "M")], [Play / pause]),
    ([#key("Alt", "N") #key("Alt", "B")], [Next / previous track]),
    ([#key("Alt", "Shift", "Q")], [Queue]),
    ([#key("Alt", "Shift", "M")], [Music mode (whole window)]),
  )
  *View*
  #keys(
    ([#key("Ctrl", "H")], [Hidden files]),
    ([#key("Ctrl", "F3")], [Sort by name]),
    ([#key("Ctrl", "F4")], [Sort by extension]),
    ([#key("Ctrl", "F5")], [Sort by date]),
    ([#key("Ctrl", "F6")], [Sort by size]),
    ([#key("Ctrl", ",")], [Preferences]),
    ([#key("Ctrl", "+") #key("Ctrl", "−")], [Zoom]),
  )
  *Places*
  #keys(
    ([#key("Ctrl", "D")], [Places menu]),
    ([#key("Alt", "1") #key("Alt", "2")], [Places for left / right]),
    ([#key("Ctrl", "B")], [Add / remove favourite]),
    ([#key("Alt", "↓")], [Popular folders]),
    ([#key("Alt", "C")], [Go to folder (fuzzy)]),
    ([#key("Alt", "Shift", "H")], [Folder history]),
    ([#key("Alt", "O") #key("Alt", "I")], [Open in / sync other panel]),
    ([#key("Ctrl", "N")], [Connect to server]),
  )
  *Clipboard and command line*
  #keys(
    ([#key("Ctrl", "C") #key("Ctrl", "X") #key("Ctrl", "V")], [Copy, cut, paste files]),
    ([#key("Ctrl", "Shift", "C")], [Copy full paths]),
    ([#key("Ctrl", "E")], [Command line]),
    ([#key("Alt", "H")], [Command line history]),
    ([#key("Ctrl", "Enter")], [Name to command line]),
    ([#key("Ctrl", "F2")], [User menu]),
  )
]

#shot("palette.jpg", [The command palette lists every command with its keys.], width: 85%)

The desktop may reserve some keys for itself; on Cinnamon these are #key("Alt", "F1"), #key("Alt", "F2") and
#key("Alt", "F7"). Those commands also have the alternatives listed above.

= Safety <safety>

Qommander tries to make mistakes less likely and less costly, but it can't prevent them:

- #key("F8") moves files to the Trash; only #key("Shift", "Del") deletes permanently, after asking.
- Copies can be verified by checksum, read back from the disk rather than the memory cache.
- A move between drives removes each source file only after it has been copied (and verified, if chosen).
- The default for existing files, #ui[Overwrite older], never replaces a newer file with an older one.
- Archives are opened read-only.
- Pausing a copy closes its files, so a drive isn't left in use.

#warning[
  None of this replaces a backup. Keep your own copies of files you care about, made in a way that doesn't
  depend on Qommander, and check what an operation will do before you start it.
]

= Troubleshooting

/ An archive type doesn't open: 7z, RAR and ISO files need the `7z` program (`sudo apt install 7zip`, or
  `p7zip-full` on older systems).
/ An audio file says it can't be played: the format or codec isn't supported by the system's audio libraries.
  The information that could be read is still shown.
/ A drive doesn't mount from Places: mounting uses `udisksctl`; check that the drive mounts in the desktop's
  file manager.
/ F9 opens the wrong terminal: set a terminal command under #ui[Preferences → Programs].
/ The recorder finds no sound devices or stays silent: it needs PipeWire's `pw-record` (`sudo apt install
  pipewire-bin`). Check that the chosen source is the device the sound actually goes to; the default output is
  marked "(default)".
/ Keys like Alt+F7 do nothing: the desktop uses them. Use the alternative listed in the command palette.
/ The panels look too small or too large: zoom with #key("Ctrl", "+") and #key("Ctrl", "−"), or
  #key("Ctrl", "0") to reset.

Settings and open tabs are stored in `~/.config/qommander/state.json` (one that can't be read is kept as
`state.json.bad`, and the defaults are used), and temporary copies of files opened from archives in
`~/.cache/qommander`.

= About

#image("img/lockup-on-light.svg", width: 5cm)

Qommander is made by *Daniel Sandberg* (QutritLogic) and *Claude* (Opus 5.5), an AI model made by Anthropic. It's written in Rust
with egui. Contact: #link("mailto:qutritlogic@proton.me")[qutritlogic\@proton.me]. Website, with new
versions: #link("https://qutrit.se/qommander/")[qutrit.se/qommander].

*Found a problem?* #ui[Report a problem…] in #ui[About Qommander] (or in the command palette, #key("F1"))
opens a form on GitHub in your browser, with Qommander's version, how it was installed and your system already
filled in; describe what happened and submit it there. Without a GitHub account, write to the address above.

Qommander is an independent project, not affiliated with the makers of any other file manager. Names of
other products are trademarks of their owners.

Qommander is *free software*, under the GNU General Public License, version 3 or (at your option) any later
version: use it for any purpose, study and change it, and share it, changed or not, as long as what you share
is under the same licence and comes with its source code. The source code is at
#link("https://github.com/QutritLogic/qommander")[github.com/QutritLogic/qommander]. The name Qommander and the
QutritLogic logo are not covered by the licence: a changed version shared with others needs a name of its own.
The full licence, and the licences of the libraries and colour themes it includes, are in
the command palette under #ui[Licence] and #ui[Third-party licences], and in #ui[About Qommander].

// The text comes from DISCLAIMER.md, the same file the app shows.
= Disclaimer <disclaimer>

#{
  set text(size: 9pt)
  for block in read("../DISCLAIMER.md").split("\n\n").map(b => b.trim()) {
    if block == "" or block.starts-with("# ") {
      continue
    } else if block.starts-with("## ") {
      heading(level: 2, outlined: false, numbering: none, block.slice(3))
    } else {
      par(block.replace("\n", " "))
    }
  }
}
