#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests which app comes to the front and which has the keyboard, with real windows.
#
# Each app of a Space has its windows in a process of its own. Whether macOS really brings the right one to the front
# can only be seen with windows on the screen. The test opens small windows and takes the front for about 15 seconds; do
# not use the keyboard meanwhile.
#
#   scripts/apps-test.sh
#
#   APPS_TEST_FRONT_ONLY=1    stops after the checks of the front (about 5 seconds)
#
# How it works: the test program is put into a small app of its own, because macOS gives the front only to an app, and
# that app is opened as a user would open it.
#
# Where it fits:
# - Run by hand. `cargo test` runs the same program without windows on the screen, and skips what needs one.
# - The program is crates/platform-macos/tests/apps.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
# Build the test program and find its path in cargo's messages.
exe=$(cargo test -p sealedoff-platform-macos --test apps --no-run --message-format=json 2>/dev/null \
  | python3 -I -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("executable") and m["target"]["name"] == "apps": print(m["executable"])')
# Make an app of it, and the bundle for the windows it opens.
work=$(mktemp -d /tmp/soa.XXXXXX)
trap 'rm -rf "$work"' EXIT
app="$work/Apps test.app/Contents"
mkdir -p "$app/MacOS"
cp "$exe" "$app/MacOS/apps"
cat > "$app/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>apps</string><key>CFBundleIdentifier</key><string>com.defoai.sealedoff.apps-test</string><key>CFBundleName</key><string>Apps test</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>
P
codesign --force --sign - "$work/Apps test.app" 2>/dev/null
target=$(dirname "$(dirname "$exe")")
scripts/window-app.sh "$target/sealedoff-window" "$work" - >/dev/null
# Open the app, wait until it ends, and look for its last word.
open -n -W --stdout "$work/out" --stderr "$work/out" \
  ${APPS_TEST_FRONT_ONLY:+--env APPS_TEST_FRONT_ONLY=1} --env APPS_TEST_FRONT=1 --env "SEALEDOFF_WINDOW_APP=$work/SealedOff Window.app/Contents/MacOS/sealedoff-window" "$work/Apps test.app"
cat "$work/out"
grep -q '^PASSED$' "$work/out"
