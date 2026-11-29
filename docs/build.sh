#!/bin/sh
# Copyright (C) 2026 Daniel Sandberg
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the user guide PDF that is built into the app (Shift+F1). Needs the typst CLI
# (cargo install --locked typst-cli).
set -e
cd "$(dirname "$0")"
typst compile --root .. user-guide.typ ../resources/user-guide.pdf
echo "Wrote resources/user-guide.pdf"
