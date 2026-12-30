#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Signs the engine in a disk image, has Apple notarise it, and lists the files of the finished engine.
#
#   scripts/sign-engine-dmg.sh <built.dmg> <output folder>
#       writes <output folder>/<name of built.dmg> and <output folder>/engine-files.txt
#
#   SEALEDOFF_SIGN_ID, SEALEDOFF_KEYS, SEALEDOFF_PROFILE    as for scripts/sign-engine.sh
#   SEALEDOFF_NOTARY_KEY, SEALEDOFF_NOTARY_KEY_ID, SEALEDOFF_NOTARY_ISSUER
#                        an App Store Connect API key (.p8). Without it nothing is notarised.
#
# How it works:
# 1. The disk image is opened, and changes to it go into a separate file. scripts/sign-engine.sh signs the engine there.
# 2. Apple checks it, and its ticket is attached to the engine. That adds a file to the bundle.
# 3. So only now the files are listed. Nothing in the engine may change from here on.
# 4. The disk image is written, signed, and notarised as well.
#
# Where it fits:
# - Called by .github/workflows/release.yml, on a Mac that has built nothing. It runs nothing that was built.
# - The app takes the engine from this disk image. scripts/verify-app.sh compares an installed one with the list.
set -euo pipefail
cd "$(dirname "$0")/.."
# Prints why the signing cannot go on, and ends it.
stop() { echo "sign-engine-dmg: $*" >&2; exit 1; }
[ $# = 2 ] && [ -f "$1" ] || stop "usage: scripts/sign-engine-dmg.sh <built.dmg> <output folder>"
IN=$1 OUT=$2 ID=${SEALEDOFF_SIGN_ID:?the signing identity}

# A folder for temporary files, and the volume of the disk image while it is open. `tidy` removes both at the end.
work=$(mktemp -d)
volume=
tidy() {
  [ -z "$volume" ] || hdiutil detach -quiet -force "$volume" || true
  rm -rf "$work"
}
trap tidy EXIT
# Opens the disk image with the changes made so far, and closes it. macOS also keeps there what is only read, and signing
# reads the two disks of 8 GB, so this needs about 17 GB of room.
open_it() {
  volume=$(hdiutil attach -nobrowse -shadow "$work/changes" "$IN" | awk -F'\t' '/\/Volumes\//{print $NF}')
  [ -n "$volume" ] || stop "$IN did not open"
}
close_it() { hdiutil detach -quiet "$volume"; volume=; }
# Writes the disk image with the changes to $1, signs it, and has Apple check it if there is a key for that.
write_it() {
  hdiutil convert -quiet "$IN" -shadow "$work/changes" -format ULFO -o "$1"
  [ "$ID" = - ] || codesign --force --sign "$ID" --timestamp "$1"
  [ -z "${SEALEDOFF_NOTARY_KEY:-}" ] || xcrun notarytool submit "$1" --wait --key "$SEALEDOFF_NOTARY_KEY" \
    --key-id "$SEALEDOFF_NOTARY_KEY_ID" --issuer "$SEALEDOFF_NOTARY_ISSUER"
}

open_it
scripts/sign-engine.sh "$volume/SealedOff Engine.app"
if [ -n "${SEALEDOFF_NOTARY_KEY:-}" ]; then
  close_it
  write_it "$work/first.dmg"
  rm "$work/first.dmg"
  open_it
  xcrun stapler staple "$volume/SealedOff Engine.app"
  codesign --verify --deep --strict "$volume/SealedOff Engine.app"
fi
mkdir -p "$OUT"
scripts/engine-files.sh "$volume/SealedOff Engine.app" >"$work/engine-files.txt"
close_it
write_it "$work/signed.dmg"
[ -z "${SEALEDOFF_NOTARY_KEY:-}" ] || xcrun stapler staple "$work/signed.dmg"
mv "$work/signed.dmg" "$OUT/$(basename "$IN")"
mv "$work/engine-files.txt" "$OUT/engine-files.txt"
ls -la "$OUT"
