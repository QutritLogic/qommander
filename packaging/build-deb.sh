#!/bin/sh
# Copyright (C) 2026 Daniel Sandberg
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the .deb of the native (egui) Qommander with dpkg-deb, into target/release/bundle/deb.
# Usage: packaging/build-deb.sh [version]   (default: the version in Cargo.toml)
set -eu
cd "$(dirname "$0")/.."

version=${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
cargo build --release

out=target/release/bundle/deb
root=target/deb-root
rm -rf "$root"
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/applications" "$out"

install -m 755 target/release/qommander "$root/usr/bin/qommander"

icons="$root/usr/share/icons/hicolor"
for png in icons/[0-9]*x[0-9]*.png; do
  size=$(basename "$png" .png)
  install -D -m 644 "$png" "$icons/$size/apps/qommander.png"
done
install -D -m 644 icons/icon.png "$icons/512x512/apps/qommander.png"
install -D -m 644 icons/qommander.svg "$icons/scalable/apps/qommander.svg"

comment="Keyboard-driven dual-pane file manager"
sed -e "s|{{comment}}|$comment|" -e "s|{{exec}}|qommander|" -e 's/{{icon}}/qommander/' \
  packaging/qommander.desktop > "$root/usr/share/applications/qommander.desktop"

for action in packaging/*.nemo_action; do
  install -D -m 644 "$action" "$root/usr/share/nemo/actions/$(basename "$action")"
done

doc="$root/usr/share/doc/qommander"
for f in LICENSE DISCLAIMER.md THIRD-PARTY-NOTICES.md; do install -D -m 644 "$f" "$doc/$f"; done
install -D -m 644 licenses/rust.md "$doc/licenses/rust.md"
install -D -m 644 licenses/syntaxes.md "$doc/licenses/syntaxes.md"
install -D -m 644 resources/user-guide.pdf "$doc/user-guide.pdf"

# The Ubuntu fonts, used only where the system has none of its own (see THIRD-PARTY-NOTICES.md).
for f in packaging/fonts/*; do install -D -m 644 "$f" "$root/usr/share/qommander/fonts/$(basename "$f")"; done

size=$(du -sk "$root/usr" | cut -f1)
cat > "$root/DEBIAN/control" <<EOF
Package: qommander
Version: $version
Section: utils
Priority: optional
Architecture: amd64
Installed-Size: $size
Depends: libc6, libgcc-s1, libgl1, libx11-6, libxcursor1, libxi6, libxrandr2, libxkbcommon0, libxkbcommon-x11-0, libsqlite3-0
Recommends: libwayland-client0, pipewire-bin
Suggests: poppler-utils
Conflicts: xcommander
Replaces: xcommander
Maintainer: Daniel Sandberg
Homepage: https://qutrit.se/qommander/
Description: $comment
 Keyboard-driven dual-pane file manager with verified copies (pause, resume,
 retry and a per-disk queue), archives as folders, and an audio quick view
 with waveform, playback and loudness measurement.
EOF

deb="$out/qommander_${version}_amd64.deb"
dpkg-deb --root-owner-group --build "$root" "$deb" >/dev/null
echo "$deb"
