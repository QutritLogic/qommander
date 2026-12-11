#!/bin/sh
# Copyright (C) 2026 Daniel Sandberg
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds a release and installs it for the current user under ~/.local, so no sudo is needed.
# The menu entry overrides a .deb-installed one, since ~/.local/share/applications comes first.
set -eu
cd "$(dirname "$0")/.."

cargo build --release

bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
icons="$share/icons/hicolor"
apps="$share/applications"
mkdir -p "$bin" "$apps" "$icons/scalable/apps" "$icons/512x512/apps"

# Replace via a temporary file, so a running Qommander keeps its old binary.
install -m 755 target/release/qommander "$bin/.qommander.new"
mv -f "$bin/.qommander.new" "$bin/qommander"

for png in icons/[0-9]*x[0-9]*.png; do
  size=$(basename "$png" .png)
  mkdir -p "$icons/$size/apps"
  install -m 644 "$png" "$icons/$size/apps/qommander.png"
done
install -m 644 icons/icon.png "$icons/512x512/apps/qommander.png"
install -m 644 icons/qommander.svg "$icons/scalable/apps/qommander.svg"

comment="Keyboard-driven dual-pane file manager"
sed -e "s|{{comment}}|$comment|" -e "s|{{exec}}|$bin/qommander|" -e 's/{{icon}}/qommander/' \
  packaging/qommander.desktop > "$apps/qommander.desktop"

# Nemo's right-click "Open in Qommander" (on a folder, and on the background of a folder).
# Unlike menu entries, Nemo shows an action once per folder it finds it in, so when the .deb
# has installed it system-wide, a copy here would be a second entry: remove ours instead.
# The Ubuntu fonts, used only where the system has none (found next to ~/.local/bin).
mkdir -p "$HOME/.local/share/qommander/fonts"
install -m 644 packaging/fonts/* "$HOME/.local/share/qommander/fonts/"

actions="$share/nemo/actions"
mkdir -p "$actions"
for action in packaging/*.nemo_action; do
  name=$(basename "$action")
  if [ -e "/usr/share/nemo/actions/$name" ]; then
    rm -f "$actions/$name"
  else
    sed "s|^Exec=qommander |Exec=$bin/qommander |" "$action" > "$actions/$name"
  fi
done

# Qommander was called xcommander up to 0.15; remove that install so the menu has one entry.
rm -f "$bin/xcommander" "$apps/xcommander.desktop" "$icons"/*/apps/xcommander.png "$icons/scalable/apps/xcommander.svg" \
  "$actions/xcommander-folder.nemo_action" "$actions/xcommander-here.nemo_action"

gtk-update-icon-cache -q -t "$icons" 2>/dev/null || true
update-desktop-database -q "$apps" 2>/dev/null || true

echo "Installed Qommander $(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml) to $bin"
