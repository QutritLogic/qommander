# Third-Party Notices

Qommander includes colour themes made by others, under their own licences.
The Rust libraries it is built from keep their own licences; their full texts
are listed in `licenses/rust.md` (in the app: F1 → Third-party licences).

## Fonts

The About splash draws its text from images (`resources/splash/`) with text set in
[JetBrains Mono](https://www.jetbrains.com/lp/mono/) and [Space Grotesk](https://github.com/floriankarsten/space-grotesk),
both under the SIL Open Font License 1.1.

The packages include the [Ubuntu font family](https://design.ubuntu.com/font/) (Ubuntu and
Ubuntu Mono, © 2010–2022 Canonical Ltd), unchanged, in `packaging/fonts/` with its licence
(`UFL.txt`, the Ubuntu Font Licence 1.0). Qommander uses them only where the system has no
Ubuntu font of its own; the program itself contains no font files.

## Syntax definitions

The syntax colours in quick view and F3 use the syntax definitions collected by the
[bat](https://github.com/sharkdp/bat) project, as bundled by the
[two-face](https://codeberg.org/CosmicHarper/two-face) library. Their licences are
listed in `licenses/syntaxes.md` (in the app: F1 → Third-party licences).

## Colour themes

The colours of these themes are taken from the theme files in
[kitty-themes](https://github.com/kovidgoyal/kitty-themes) and their upstream projects,
by way of P12 Librarian, and adapted to Qommander (see `ui/style.css`). Every theme
listed here is licensed under the MIT License, reproduced below.

| Theme | Author | Upstream |
|---|---|---|
| Dracula | Dracula Theme; kitty port by Keegan Carruthers-Smith | <https://github.com/dracula/kitty> |
| Catppuccin Mocha, Catppuccin Latte | Catppuccin; kitty port by Pocco81 | <https://github.com/catppuccin/kitty> |
| Tokyo Night | Folke Lemaitre | <https://github.com/folke/tokyonight.nvim> |
| Gruvbox Dark | Pavel Pertsev; kitty port by gruvbox-community | <https://github.com/gruvbox-community/gruvbox-contrib> |
| One Dark Pro | VictorPL, after Binaryify's One Dark Pro | <https://github.com/VictorPLopes/OneDark-Pro-Kitty-Terminal> |
| Rosé Pine | mvllow | <https://github.com/rose-pine/kitty> |
| Kanagawa | Tommaso Laurenzi | <https://github.com/rebelot/kanagawa.nvim> |
| Everforest Dark | Sainnhe Park | <https://github.com/ewal/kitty-everforest> |
| Solarized Dark | Ethan Schoonover | <https://ethanschoonover.com/solarized/> |

### Themes included as files

These kitty theme files from [kitty-themes](https://github.com/kovidgoyal/kitty-themes) are included
unchanged in `resources/themes/`, with their headers naming the author, licence and upstream; Qommander
derives its colours from them when you choose them. Those under the MIT License (MIT/X11 included) come
under the licence text below; the Modus themes are under the GNU GPL version 3, as Qommander is.

| File (theme) | Author | Licence | Upstream |
|---|---|---|---|
| `Alabaster.conf` (Alabaster) | Nikita Prokopov | MIT | <https://raw.githubusercontent.com/anmolmathias/kitty-alabaster/master/alabaster.conf> |
| `Carbonfox.conf` (Carbonfox) | EdenEast | MIT | <https://github.com/EdenEast/nightfox.nvim/blob/main/extra/carbonfox/kitty.conf> |
| `Catppuccin-Frappe.conf` (Catppuccin-Frappe) | Pocco81 (https://github.com/Pocco81) | MIT | <https://github.com/catppuccin/kitty/blob/main/themes/frappe.conf> |
| `Catppuccin-Macchiato.conf` (Catppuccin-Macchiato) | Pocco81 (https://github.com/Pocco81) | MIT | <https://github.com/catppuccin/kitty/blob/main/themes/macchiato.conf> |
| `Cobalt2.conf` (Cobalt2) | Lalit Kumar(@laltimee) | MIT | <https://github.com/lalitmee/kitty-cobalt2/blob/master/cobalt2.conf> |
| `Dawnfox.conf` (Dawnfox) | EdenEast | MIT | <https://github.com/EdenEast/nightfox.nvim/blob/main/extra/dawnfox/kitty.conf> |
| `Dayfox.conf` (Dayfox) | EdenEast | MIT | <https://github.com/EdenEast/nightfox.nvim/blob/main/extra/dayfox/kitty.conf> |
| `Doom_One.conf` (Doom One) | Henrik Lissner <https://github.com/hlissner> | MIT |  |
| `GitHub_Dark.conf` (GitHub Dark) | GitHub | MIT |  |
| `GitHub_Dark_Dimmed.conf` (GitHub Dark Dimmed) | GitHub | MIT |  |
| `GitHub_Light.conf` (GitHub Light) | GitHub | MIT |  |
| `GruvboxMaterialDarkMedium.conf` (Gruvbox Material Dark Medium) | Sainnhe Park | MIT | <https://raw.githubusercontent.com/rsaihe/gruvbox-material-kitty/main/colors/gruvbox-material-dark-medium.conf> |
| `GruvboxMaterialLightMedium.conf` (Gruvbox Material Light Medium) | Sainnhe Park | MIT | <https://raw.githubusercontent.com/rsaihe/gruvbox-material-kitty/main/colors/gruvbox-material-light-medium.conf> |
| `Modus_Operandi.conf` (Modus Operandi) | Protesilaos Stavrou | GPLv3 |  |
| `Modus_Vivendi.conf` (Modus Vivendi) | Protesilaos Stavrou | GPLv3 |  |
| `Nightfox.conf` (Nightfox) | EdenEast | MIT | <https://github.com/EdenEast/nightfox.nvim/blob/main/extra/nightfox/nightfox_kitty.conf> |
| `OneHalfLight.conf` (One Half Light) | Son A. Pham | MIT | <https://raw.githubusercontent.com/sonph/onehalf/master/kitty/onehalf-light.conf> |
| `PaperColor_light.conf` (PaperColor Light) | Nikyle Nguyen | MIT |  |
| `Solarized_Light.conf` (Solarized Light) | Ethan Schoonover | MIT |  |
| `VSCode_Dark.conf` (VSCode_Dark) | ported from Microsoft VSCode by huabeiyou | MIT |  |
| `adwaita_light.conf` (Adwaita light) | Emil Löfquist (https://github.com/ewal) | MIT | <https://github.com/ewal/kitty-adwaita/blob/main/adwaita_light.conf> |
| `everforest_light_medium.conf` (Everforest Light Medium) | Sainnhe Park | MIT | <https://github.com/ewal/kitty-everforest/blob/master/themes/everforest_light_medium.conf> |
| `flexoki_dark.conf` (Flexoki (Dark)) | Kepano | MIT | <https://raw.githubusercontent.com/kepano/flexoki/main/kitty/flexoki_dark.conf> |
| `flexoki_light.conf` (Flexoki (Light)) | Kepano | MIT | <https://raw.githubusercontent.com/kepano/flexoki/main/kitty/flexoki_light.conf> |
| `gruvbox-dark-hard.conf` (Gruvbox Dark Hard) | Pavel Pertsev | MIT/X11 | <https://raw.githubusercontent.com/gruvbox-community/gruvbox-contrib/master/kitty/gruvbox-dark-hard.conf> |
| `gruvbox-light.conf` (Gruvbox Light) | Pavel Pertsev | MIT/X11 | <https://raw.githubusercontent.com/gruvbox-community/gruvbox-contrib/master/kitty/gruvbox-light.conf> |
| `kanagawa_dragon.conf` (Kanagawa_dragon) | Tommaso Laurenzi | MIT | <https://github.com/rebelot/kanagawa.nvim/> |
| `kanagawa_light.conf` (Kanagawa_light) | Tommaso Laurenzi | MIT | <https://github.com/rebelot/kanagawa.nvim/> |
| `night_owl.conf` (Night Owl) | Luke Glazebrook <lukeglazebrook@hey.com> | MIT | <https://github.com/Glazy/night-owl-kitty-theme/blob/main/night-owl.conf> |
| `tokyo_night_day.conf` (Tokyo Night Day) | Folke Lemaitre | MIT | <https://github.com/folke/tokyonight.nvim/raw/main/extras/kitty/tokyonight_day.conf> |
| `tokyo_night_moon.conf` (Tokyo Night Moon) | Folke Lemaitre | MIT | <https://github.com/folke/tokyonight.nvim/raw/main/extras/kitty/tokyonight_moon.conf> |
| `tokyo_night_storm.conf` (Tokyo Night Storm) | Folke Lemaitre | MIT | <https://github.com/folke/tokyonight.nvim/raw/main/extras/kitty/tokyonight_storm.conf> |

### MIT License

Copyright (c) the theme authors named above

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
