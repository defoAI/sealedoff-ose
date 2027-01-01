#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Builds SealedOff Engine.app as a release: the engine, the programs it starts, and the Space image.
#
# A release build of the engine trusts only files inside its own bundle. So everything it needs goes into it, and many
# checks follow, because a program of a development or test build must not get in.
#
#   scripts/engine-app.sh [output folder]    writes "<output folder>/SealedOff Engine.app" (.cache/engine)
#
#   SPACE_IMAGE_OUT    the folder with the Space image (.cache/guest/space), as for scripts/build-space-image.sh
#   SEALEDOFF_KEYS     the folder with the image key the engine is to trust (.cache/keys), as for the same script
#
# How it works:
# 1. Each program is built by a command of its own, so that none gets the features of another.
# 2. They are put into the bundle with the image, its public key, the notices and the release notes.
# 3. Everything is signed for this Mac alone. scripts/sign-engine.sh signs a release.
# 4. The finished bundle is checked: its rights, its languages, and that nothing in it is built for tests.
#
# Where it fits:
# - Run by hand, and by .github/workflows/release.yml in the job that has no secret.
# - The app around the engine takes this bundle as it is and changes nothing in it (docs/release.md).
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
# Prints why the build cannot go on, and ends it.
stop() { echo "engine-app: $*" >&2; exit 1; }
OUT="${1:-.cache/engine}"
I="${SPACE_IMAGE_OUT:-.cache/guest/space}"
K="${SEALEDOFF_KEYS:-.cache/keys}"
APP="$OUT/SealedOff Engine.app"
R="$APP/Contents/Resources"
for f in "$I/manifest.json" "$K/image.pub"; do
  [ -f "$f" ] || stop "missing $f: run scripts/build-space-image.sh"
done
# An image for development has programs for the self-tests in it, which must not be shipped.
if grep -q ' checks$' "$I/sources" 2>/dev/null; then
  stop "the Space image in $I holds what the self-tests need: run scripts/build-space-image.sh, or SPACE_IMAGE_OUT=<folder> for both"
fi

# Build each program by itself: built together with the developer's CLI, cargo would give them all its features.
cargo build -q --release --locked -p sealedoff-host --bin sealedoff-engine
cargo build -q --release --locked -p sealedoff-hv-apple --bin sealedoff-vmm
cargo build -q --release --locked -p sealedoff-platform-macos --bin sealedoff-window
cargo build -q --release --locked -p sealedoff-sound-macos --bin sealedoff-play
cargo build -q --release --locked -p sealedoff-net-macos --bin sealedoff-net
cargo build -q --release --locked -p sealedoff-listen-macos --bin sealedoff-listen
cargo build -q --release --locked -p sealedoff-ask

# Put the bundle together. `cp -c` makes clones, so that the image's sparse disks of 8 GB take no more room.
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$R/space"
cp -c target/release/sealedoff-engine "$APP/Contents/MacOS/sealedoff-engine"
for p in vmm net play ask; do cp -c "target/release/sealedoff-$p" "$R/sealedoff-$p"; done
cp -c "$K/image.pub" "$R/image.pub"
for f in Image initramfs.cpio manifest.json base.img private.img; do cp -c "$I/$f" "$R/space/$f"; done
cp LICENSE NOTICE.md crates/host/legal/third-party.txt "$R/"
node scripts/release-languages.mjs --notes "$R/notes"
SEALEDOFF_BUNDLE_ID=$(release_bundle_id)
export SEALEDOFF_BUNDLE_ID
scripts/window-app.sh target/release/sealedoff-window "$R" - >/dev/null
scripts/listen-app.sh target/release/sealedoff-listen "$R" - >/dev/null
cp crates/host/icons/engine.icns "$R/engine.icns"
v=$(app_version)
# LSUIElement keeps the engine out of the Dock: the app around it is what the user sees there.
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>sealedoff-engine</string>
	<key>CFBundleIdentifier</key><string>$(engine_bundle_id)</string>
	<key>CFBundleName</key><string>SealedOff</string>
	<key>CFBundleDisplayName</key><string>SealedOff</string>
	<key>CFBundleIconFile</key><string>engine</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$v</string>
	<key>CFBundleVersion</key><string>$v</string>
	<key>LSMinimumSystemVersion</key><string>27.0</string>
	<key>LSUIElement</key><true/>
	<key>NSHighResolutionCapable</key><true/>
$(node scripts/bundle-words.mjs --plist)
</dict>
</plist>
P

# Sign from the inside out, for this Mac alone.
scripts/sign-engine.sh --local "$APP"

# Each bundle names all languages that SealedOff speaks, and the microphone's has the Mac's question in each of them.
for b in "$APP" "$R/SealedOff Window.app" "$R/SealedOff Microphone.app"; do
  words=(); case "$b" in *Microphone.app) words=(NSMicrophoneUsageDescription=mic.mac.question) ;; esac
  node scripts/bundle-words.mjs --check "$b/Contents" ${words[@]+"${words[@]}"}
done

# No program is built for tests or has the development log, and none takes a development build's places. The self-tests'
# hooks can press buttons and answer questions without a user. The test keys of the bad Space files have secret halves
# that anyone can read. A development build of the listener accepts any program as its owner.
while IFS= read -r -d '' bin; do
  file -b "$bin" | grep -q Mach-O || continue
  if grep -aqE "built with the self-tests' hooks|quiet: no %@ in|SealedOff TEST maker key|test:tone|any owner will do" "$bin"; then
    stop "$bin is built for tests"
  fi
  if grep -aqE 'SEALEDOFF_(LOG|NET_TRACE|ASK_SOCK|APP_SOCK|APP|UI_TEST|STATE|KEYS)\b' "$bin"; then
    stop "$bin is a development build"
  fi
done < <(find "$APP" -type f -perm +111 -print0)
# It runs. `explain` connects to nothing, so an installed SealedOff is left alone. A copy is started, because the Mac
# reads a whole bundle when something in it first starts, and the image's disks make that take minutes.
once=$(mktemp -d); cp "$R/sealedoff-ask" "$once/"
"$once/sealedoff-ask" explain AS-501 >/dev/null || { rm -rf "$once"; stop "sealedoff-ask does not run"; }
rm -rf "$once"
echo "$APP"
