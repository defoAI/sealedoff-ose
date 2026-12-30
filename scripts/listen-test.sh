#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests the app that opens the microphone, with a tone in place of a microphone.
#
# The listener must only work for the app whose bundle it is in. So the test builds such an app around it and starts it
# once from there and once from another program, which has to be refused. No microphone is opened, and macOS asks
# nothing.
#
#   scripts/listen-test.sh
#
# How it works:
# 1. The listener is built with the feature `tone`, and so is the test program (crates/listen-macos/tests/listen.rs).
# 2. A bundle with the test program as its app and the listener inside is made and signed.
# 3. The test program runs from the bundle, and then from outside it.
#
# Where it fits: run by scripts/ci.sh in its lane `workspace`.
set -euo pipefail
cd "$(dirname "$0")/.."
dir=$(mktemp -d /tmp/so-listen.XXXXXX)
# macOS stores the listener's settings, such as its language, by the identifier of its bundle. The test uses an
# identifier of its own, so that nothing of an installed SealedOff is changed, and removes those settings at the end.
export SEALEDOFF_BUNDLE_ID=com.defoai.sealedoff.listen-test
listener=$SEALEDOFF_BUNDLE_ID.microphone
trap 'rm -rf "$dir"; defaults delete "$listener" 2>/dev/null || true' EXIT
cargo build -q --locked -p sealedoff-listen-macos --features tone --bin sealedoff-listen
test=$(cargo test --locked -p sealedoff-listen-macos --features tone --test listen --no-run --message-format=json 2>/dev/null |
  sed -n 's/.*"executable":"\([^"]*\/listen-[^"]*\)".*/\1/p' | tail -1)
[ -x "$test" ] || { echo "listen-test: no test was built" >&2; exit 1; }
# The bundle of the owner, with the listener among its resources.
owner="$dir/Owner.app/Contents"
mkdir -p "$owner/MacOS" "$owner/Resources"
cp "$test" "$owner/MacOS/owner"
cat > "$owner/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>owner</string>
<key>CFBundleIdentifier</key><string>$SEALEDOFF_BUNDLE_ID</string>
<key>CFBundlePackageType</key><string>APPL</string></dict></plist>
P
app=$(scripts/listen-app.sh target/debug/sealedoff-listen "$owner/Resources" - 2>/dev/null)
codesign --force --sign - "$dir/Owner.app" 2>/dev/null
echo "started by the app it is inside of"
SEALEDOFF_LISTEN_APP="$app" "$owner/MacOS/owner" --nocapture
echo "started by another program"
# The program is copied, because macOS asks the user before a program may read from another disk, and the build may be
# on one.
cp "$test" "$dir/other"
SEALEDOFF_LISTEN_REFUSES=1 SEALEDOFF_LISTEN_APP="$app" "$dir/other" --nocapture
