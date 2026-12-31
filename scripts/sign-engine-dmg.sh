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
# 1. The engine is copied out of the disk image, without the empty parts of its files. scripts/sign-engine.sh signs the
#    copy. In the disk image itself that took 11 minutes, because everything is read and written there in full.
# 2. Apple checks it, and its ticket is attached to the engine. That adds a file to the bundle.
# 3. So only now the files are listed. Nothing in the engine may change from here on.
# 4. A new disk image is made of it, signed, and notarised as well.
#
# Where it fits:
# - Called by .github/workflows/release.yml, on a Mac that has built nothing. It runs nothing that was built.
# - The app takes the engine from this disk image. scripts/verify-app.sh compares an installed one with the list.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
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
app="$work/SealedOff Engine.app"
# Writes a disk image with the engine as it is now to $1, signs it, and has Apple check it if there is a key for that.
write_it() {
  make_dmg "$app" "$1" "SealedOff Engine" "$work/dmg"
  [ "$ID" = - ] || codesign --force --sign "$ID" --timestamp "$1"
  [ -z "${SEALEDOFF_NOTARY_KEY:-}" ] || xcrun notarytool submit "$1" --wait --key "$SEALEDOFF_NOTARY_KEY" \
    --key-id "$SEALEDOFF_NOTARY_KEY_ID" --issuer "$SEALEDOFF_NOTARY_ISSUER"
}

# The engine is signed in a copy, where the empty parts of the image's disks take no time.
volume=$(hdiutil attach -nobrowse -readonly "$IN" | awk -F'\t' '/\/Volumes\//{print $NF}')
[ -n "$volume" ] || stop "$IN did not open"
python3 -I scripts/sparse-copy.py "$volume/SealedOff Engine.app" "$app"
let_go "$volume"; volume=
scripts/sign-engine.sh "$app"
if [ -n "${SEALEDOFF_NOTARY_KEY:-}" ]; then
  write_it "$work/first.dmg"
  rm "$work/first.dmg"
  xcrun stapler staple "$app"
  codesign --verify --deep --strict "$app"
fi
mkdir -p "$OUT"
scripts/engine-files.sh "$app" >"$work/engine-files.txt"
write_it "$work/signed.dmg"
[ -z "${SEALEDOFF_NOTARY_KEY:-}" ] || xcrun stapler staple "$work/signed.dmg"
mv "$work/signed.dmg" "$OUT/$(basename "$IN")"
mv "$work/engine-files.txt" "$OUT/engine-files.txt"
ls -la "$OUT"
