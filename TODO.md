# TODO

Planned work that isn't started yet. Each item says what it's for and what is known so far.

## Follow Omarchy's theme

On [Omarchy](https://omarchy.org), use the desktop's current theme, and change with it when the
theme is switched (`omarchy-theme-set`, or the theme menu), as Omarchy's own apps do.

What is known (seen on Omarchy in December 2026):

- The current theme is in `~/.local/state/omarchy/current/theme/`. `colors.toml` has `mode`
  (`dark` or `light`), `accent`, `selection`, `muted`, `background` and three shades of it,
  `foreground` and its shades, and the terminal colours (`red`, `bright_red` and so on).
  `../theme.name` holds the theme's name.
- The same folder has `kitty.conf`, a kitty theme. Qommander already reads kitty themes from its
  themes folder (Preferences → Appearance), so reading this file is a first step that needs no new
  colour code.
- A switch replaces the files and changes `../theme.generation`. Watching that file (inotify)
  lets Qommander follow without any setup (it already watches folders with inotify); a script
  in `~/.config/omarchy/hooks/theme-set.d/` is the other way, but it would have to be installed.
- `~/.config/omarchy/hooks/font-set.d/` runs when the desktop's monospace font changes; the
  font of the panels could follow it too.

To decide:

- Whether the System theme uses Omarchy's colours when that folder exists (today it follows only
  the desktop's light or dark mode), or a separate "Omarchy (follows the desktop)" entry in the list.
- Which of Omarchy's colours map to which colours in Qommander (panels, text, accent, selection,
  the file-type colour rules). Colours it doesn't set are mixed and made readable, as for other
  themes.

Reads local files only, so it keeps the promise of no network connections. Update the user guide
(Appearance, Your own themes) when it's done.
