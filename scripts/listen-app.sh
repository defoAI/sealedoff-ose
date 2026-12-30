#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Makes the bundle "SealedOff Microphone.app", the only part of SealedOff that may open the microphone.
#
# macOS gives the right to the microphone to an app, and shows that app's own text when it asks the user. So the
# listener is an app of its own, the only one that is signed with this right and has that text.
#
#   scripts/listen-app.sh <sealedoff-listen> <output folder> <identity> [arguments for codesign]
#       The identity "-" signs for this Mac alone. Prints the path of the bundle.
#
#   SEALEDOFF_BUNDLE_ID    the identifier it begins with (com.defoai.sealedoff.dev); ".microphone" is added
#
# Where it fits:
# - Called by scripts/engine-app.sh, scripts/sealedoff-dev.sh and scripts/listen-test.sh.
# - The right is in scripts/microphone.entitlements, and the program is crates/listen-macos.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
bin=$1 out=$2 id=$3; shift 3
version=$(app_version)
app="$out/SealedOff Microphone.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/sealedoff-listen"
# The text of the Mac's question, in English. LSUIElement keeps the app out of the Dock.
asks=$(node -p 'require("./words/en.js").tables.en["mic.mac.question"]')
cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>sealedoff-listen</string>
	<key>CFBundleIdentifier</key><string>$(bundle_id).microphone</string>
	<key>CFBundleName</key><string>SealedOff Microphone</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$version</string>
	<key>CFBundleVersion</key><string>$version</string>
	<key>LSMinimumSystemVersion</key><string>27.0</string>
	<key>LSUIElement</key><true/>
	<key>NSMicrophoneUsageDescription</key><string>$asks</string>
$(node scripts/bundle-words.mjs --plist)
</dict>
</plist>
P
# The same text in every language SealedOff speaks.
node scripts/bundle-words.mjs "$app/Contents/Resources" NSMicrophoneUsageDescription=mic.mac.question
codesign --force --sign "$id" "$@" --options runtime --entitlements scripts/microphone.entitlements "$app"
echo "$app"
