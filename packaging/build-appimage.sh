#!/bin/sh
# Copyright (C) 2026 Daniel Sandberg
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the AppImage of Qommander with linuxdeploy and its appimage plugin, into
# target/release/bundle/appimage. Like the .deb it needs glibc as new as the build machine's.
# Usage: packaging/build-appimage.sh [version]   (default: the version in Cargo.toml)
# LINUXDEPLOY names linuxdeploy (default: linuxdeploy on PATH); the appimage plugin
# (linuxdeploy-plugin-appimage) must be next to it or on PATH.
set -eu
cd "$(dirname "$0")/.."

version=${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
linuxdeploy=${LINUXDEPLOY:-linuxdeploy}
cargo build --release

out=target/release/bundle/appimage
app=target/appimage-root
rm -rf "$app"
mkdir -p "$app/usr/bin" "$app/usr/share/applications" "$out"
install -m 755 target/release/qommander "$app/usr/bin/qommander"
for png in icons/[0-9]*x[0-9]*.png; do
  size=$(basename "$png" .png)
  install -D -m 644 "$png" "$app/usr/share/icons/hicolor/$size/apps/qommander.png"
done
install -D -m 644 icons/qommander.svg "$app/usr/share/icons/hicolor/scalable/apps/qommander.svg"
sed -e "s|{{comment}}|Keyboard-driven dual-pane file manager|" -e "s|{{exec}}|qommander|" -e 's/{{icon}}/qommander/' \
  packaging/qommander.desktop > "$app/usr/share/applications/qommander.desktop"
# The binary looks for these next to itself (../share/qommander/fonts).
for f in packaging/fonts/*; do install -D -m 644 "$f" "$app/usr/share/qommander/fonts/$(basename "$f")"; done
doc="$app/usr/share/doc/qommander"
for f in LICENSE DISCLAIMER.md THIRD-PARTY-NOTICES.md; do install -D -m 644 "$f" "$doc/$f"; done
install -D -m 644 licenses/rust.md "$doc/licenses/rust.md"
install -D -m 644 licenses/syntaxes.md "$doc/licenses/syntaxes.md"

# OpenGL, Wayland, X11 and xkbcommon come from the system (loaded at run time, and linuxdeploy
# leaves graphics drivers out on purpose); linuxdeploy copies in the rest, such as SQLite.
export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1 VERSION="$version" ARCH=x86_64
export LDAI_OUTPUT="$out/qommander_${version}_amd64.AppImage"
"$linuxdeploy" --appdir "$app" --desktop-file "$app/usr/share/applications/qommander.desktop" \
  --output appimage
echo "Wrote $LDAI_OUTPUT"
