#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Makes the bundle "SealedOff Window.app", which the windows of the apps in Spaces belong to.
#
# Each app of a Space has a process of its own on the Mac for its windows, so that it can appear in the Dock like any
# other app. The bundle is signed with the hardened runtime and has no entitlement at all.
#
#   scripts/window-app.sh <sealedoff-window> <output folder> <identity> [arguments for codesign]
#       The identity "-" signs for this Mac alone. Prints the path of the bundle.
#
#   SEALEDOFF_BUNDLE_ID    the identifier it begins with (com.defoai.sealedoff.dev); ".window" is added
#
# Where it fits:
# - Called by scripts/engine-app.sh, scripts/sealedoff-dev.sh and scripts/apps-test.sh.
# - The program is in crates/platform-macos.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
bin=$1 out=$2 id=$3; shift 3
version=$(app_version)
app="$out/SealedOff Window.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/sealedoff-window"
# LSUIElement keeps the process out of the Dock until its app has a window to show.
cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>sealedoff-window</string>
	<key>CFBundleIdentifier</key><string>$(bundle_id).window</string>
	<key>CFBundleName</key><string>SealedOff Window</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$version</string>
	<key>CFBundleVersion</key><string>$version</string>
	<key>LSMinimumSystemVersion</key><string>27.0</string>
	<key>LSUIElement</key><true/>
	<key>NSHighResolutionCapable</key><true/>
$(node scripts/bundle-words.mjs --plist)
</dict>
</plist>
P
codesign --force --sign "$id" "$@" --options runtime "$app"
echo "$app"
