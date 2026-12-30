#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests that scripts/verify-app.sh accepts an untouched engine and refuses a changed one, on a tiny app made here.
#
# Each change is signed again, as somebody who changed the engine would do: the list has to find it, not the signature.
#
# Where it fits: run by scripts/ci.sh. Needs no network, and runs nothing it makes.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
app="$work/SealedOff.app" engine="$work/SealedOff.app/Contents/Resources/SealedOff Engine.app"
in="$engine/Contents/Resources"
# Makes the bundle $1 with the program $2.
bundle() {
  mkdir -p "$1/Contents/MacOS" "$1/Contents/Resources"
  cp /usr/bin/true "$1/Contents/MacOS/$2"
  plutil -create xml1 "$1/Contents/Info.plist"
  local k
  for k in "CFBundleExecutable $2" "CFBundleIdentifier test.$2" "CFBundlePackageType APPL" "CFBundleShortVersionString 1.2.3"; do
    plutil -insert "${k%% *}" -string "${k#* }" "$1/Contents/Info.plist"
  done
}
sign() { codesign --force --sign - "$engine" 2>/dev/null; codesign --force --sign - "$app" 2>/dev/null; }
# Fails unless the check ends as $1 says (`accepts` or `refuses`) and prints $3. $2 names the case.
expect() {
  local got=accepts
  scripts/verify-app.sh --list "$work/list" "$app" >"$work/said" 2>&1 || got=refuses
  [ "$got" = "$1" ] && grep -qF -- "$3" "$work/said" || { echo "verify-app-test: $2: it $got, saying:"; cat "$work/said"; exit 1; }
}
bundle "$app" outer; bundle "$engine" sealedoff-engine
echo one >"$in/a file"; echo two >"$in/another"
sign; scripts/engine-files.sh "$engine" >"$work/list"
expect accepts "untouched" "all "
codesign --force --sign - --identifier other "$app" 2>/dev/null
expect accepts "only the app around it signed again" "all "
echo changed >"$in/a file"; expect refuses "changed, and not signed again" "signature is broken"
sign; expect refuses "a changed file" "a file"
echo one >"$in/a file"; echo more >"$in/added"; sign; expect refuses "an added file" "added"
rm "$in/added" "$in/another"; sign; expect refuses "a missing file" "another"
echo two >"$in/another"; ln -s /etc/hosts "$in/link"; sign; expect refuses "a link out of the bundle" "signature is broken"
rm "$in/link"; ln -s "a file" "$in/link"; sign; expect refuses "a link inside the bundle" "neither a file nor a folder"
rm "$in/link"; sign; expect accepts "as it was" "all "
if scripts/verify-app.sh "$app" >"$work/said" 2>&1 || ! grep -q "not signed by DefoAI" "$work/said"; then
  echo "verify-app-test: an app that is not DefoAI's was not refused:"; cat "$work/said"; exit 1
fi
echo "verify-app: accepts an untouched engine, refuses every changed one"
