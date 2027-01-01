#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Signs SealedOff Engine.app, and everything in it.
#
# Building runs the code of many dependencies; signing needs keys that no such code may see. So this script builds
# nothing and runs nothing that was built. It uses only this repository's scripts, the tools that come with the Mac, and
# Node.
#
#   scripts/sign-engine.sh --local <SealedOff Engine.app>    for this Mac alone; the Space image keeps its signature
#   scripts/sign-engine.sh <SealedOff Engine.app>            with these:
#
#   SEALEDOFF_SIGN_ID    the identity in the keychain. "Developer ID Application: ..." makes a release.
#   SEALEDOFF_KEYS       a folder with image.key and image.pub. The Space image is signed with that key, and the engine
#                        will trust it. A release needs the release key.
#   SEALEDOFF_PROFILE    a provisioning profile for two rights: to take a USB device, and to keep in the Mac's keychain how
#                        new the records are. macOS ends a program that has such a right but no profile for it. A release
#                        needs the profile: without it nobody would notice that older records were put back.
#
# How it works:
# 1. The programs in the bundle are compared with the list of those that belong there.
# 2. The Space image is signed, then each program, and the engine last.
# 3. The signatures are read back: each right belongs to the one program that needs it.
#
# Where it fits:
# - Called by scripts/engine-app.sh with --local, and by .github/workflows/release.yml on a Mac that has built nothing.
# - What is signed here is what everybody gets. The app around the engine changes nothing in it.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
# Prints why the signing cannot go on, and ends it.
stop() { echo "sign-engine: $*" >&2; exit 1; }
local=0; [ "${1:-}" != --local ] || { local=1; shift; }
[ $# = 1 ] && [ -d "$1/Contents/MacOS" ] || stop "usage: scripts/sign-engine.sh [--local] <SealedOff Engine.app>"
APP=${1%/}
R="$APP/Contents/Resources"
if [ "$local" = 1 ]; then ID=- KEYS='' PROFILE=''; else
  ID=${SEALEDOFF_SIGN_ID:?the signing identity} KEYS=${SEALEDOFF_KEYS:?the folder with the image key} PROFILE=${SEALEDOFF_PROFILE:-}
fi
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT

# The programs in the bundle, as paths from Contents and in the order of `sort`.
PROGRAMS="MacOS/sealedoff-engine
Resources/SealedOff Microphone.app/Contents/MacOS/sealedoff-listen
Resources/SealedOff Window.app/Contents/MacOS/sealedoff-window
Resources/sealedoff-ask
Resources/sealedoff-net
Resources/sealedoff-play
Resources/sealedoff-vmm"
found=$(cd "$APP/Contents" && find . -type f | while IFS= read -r f; do
  if file -b "$f" | grep -q '^Mach-O'; then echo "${f#./}"; fi
done | LC_ALL=C sort)
[ "$found" = "$PROGRAMS" ] || { diff <(echo "$PROGRAMS") <(echo "$found") >&2 || true; stop "the bundle holds other programs than those it should"; }

# A release has the release key, and a legal text that somebody approved.
case "$ID" in "Developer ID Application:"*)
  cmp -s "$KEYS/image.pub" release/image.pub ||
    stop "a release needs the release image key (SEALEDOFF_KEYS), whose public half is release/image.pub"
  [ -n "$PROFILE" ] || stop "a release needs the provisioning profile (SEALEDOFF_PROFILE)" ;;
esac
if [ -n "$KEYS" ]; then
  swift scripts/sign-image.swift "$KEYS" "$R/space"
  cp "$KEYS/image.pub" "$R/image.pub"
fi

# What the engine may do: start virtual machines, and with a profile take USB devices.
cp crates/host/engine.entitlements "$work/engine.entitlements"
team=
if [ -n "$PROFILE" ]; then
  security cms -D -i "$PROFILE" -o "$work/profile.plist" 2>/dev/null || stop "$PROFILE is not a provisioning profile"
  usb=com.apple.developer.accessory-access.usb
  # Prints the value at a place in the profile.
  granted() { /usr/libexec/PlistBuddy -c "Print $1" "$work/profile.plist" 2>/dev/null; }
  [ "$(granted ":Entitlements:$usb")" = true ] || stop "$PROFILE does not grant Claim USB Accessory"
  team=$(granted :TeamIdentifier:0) || stop "$PROFILE names no team"
  [ "$(granted :Entitlements:com.apple.application-identifier)" = "$team.$(engine_bundle_id)" ] || stop "$PROFILE is not for $(engine_bundle_id)"
  # Without this right the engine could not notice older records that were put back.
  case " $(granted :Entitlements:keychain-access-groups | tr -s ' \n' ' ') " in
    *" $team.* "* | *" $team.$(engine_bundle_id) "*) ;;
    *) stop "$PROFILE does not grant the engine's keychain group" ;;
  esac
  /usr/libexec/PlistBuddy \
    -c "Add :$usb bool true" \
    -c "Add :com.apple.application-identifier string $team.$(engine_bundle_id)" \
    -c "Add :com.apple.developer.team-identifier string $team" \
    -c "Add :keychain-access-groups array" \
    -c "Add :keychain-access-groups:0 string $team.$(engine_bundle_id)" "$work/engine.entitlements"
  cp "$PROFILE" "$APP/Contents/embedded.provisionprofile"
fi

# Signs with the hardened runtime, and with a secure timestamp unless the signature is for this Mac alone.
stamp=(); [ "$ID" = - ] || stamp=(--timestamp)
sign() { quietly codesign --force --sign "$ID" ${stamp[@]+"${stamp[@]}"} --options runtime "$@"; }
sign --entitlements crates/cli/sealedoff.entitlements "$R/sealedoff-vmm"
sign "$R/sealedoff-play"
sign "$R/sealedoff-net"
sign --identifier sealedoff-ask "$R/sealedoff-ask"
sign "$R/SealedOff Window.app"
sign --entitlements scripts/microphone.entitlements "$R/SealedOff Microphone.app"
sign --entitlements "$work/engine.entitlements" "$APP"

# Whether the program $1 was signed with a right whose name contains $2.
has_right() { codesign -d --entitlements - --xml "$1" 2>/dev/null | grep -q "$2"; }
codesign --verify --deep --strict "$APP"
while read -r p; do
  said=$(codesign -d --verbose=2 "$APP/Contents/$p" 2>&1)
  grep -q 'flags=.*runtime' <<<"$said" || stop "$p has no hardened runtime"
  [ -z "$team" ] || grep -qx "TeamIdentifier=$team" <<<"$said" || stop "$p is not signed by the profile's team $team"
  # Only the listener may open the microphone.
  case "$p" in
    *sealedoff-listen) has_right "$APP/Contents/$p" device.audio-input || stop "the listener lost its right to the microphone" ;;
    *) ! has_right "$APP/Contents/$p" device.audio-input || stop "$p may open the microphone" ;;
  esac
  # Only the engine and the VM process may start a virtual machine.
  case "$p" in
    MacOS/sealedoff-engine | *sealedoff-vmm) has_right "$APP/Contents/$p" security.virtualization || stop "$p may not start a VM" ;;
    *) ! has_right "$APP/Contents/$p" security.virtualization || stop "$p may start a VM" ;;
  esac
  # The engine lets in only this program for an assistant, by its name and its signer.
  case "$p" in
    *sealedoff-ask)
      grep -qx 'Identifier=sealedoff-ask' <<<"$said" || stop "sealedoff-ask is not signed as the engine expects it"
      ! has_right "$APP/Contents/$p" '<key>' || stop "sealedoff-ask has an entitlement" ;;
  esac
done <<<"$PROGRAMS"
