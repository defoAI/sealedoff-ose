#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Lists every file of an engine bundle with its SHA-256, in the form that `shasum -a 256 -c` reads.
#
# A release publishes this list with a proof from GitHub of the build that made it. Whoever has the engine, alone or
# inside the app, makes the list again and compares the two.
#
#   scripts/engine-files.sh "<folder>/SealedOff Engine.app"
#
# Where it fits:
# - .github/workflows/release.yml publishes what it prints, after the engine is signed: nothing may change from then on.
# - scripts/verify-app.sh compares an installed app with it.
set -euo pipefail
[ $# = 1 ] && [ -d "$1/Contents" ] || { echo "usage: scripts/engine-files.sh <SealedOff Engine.app>" >&2; exit 1; }
cd "$1"
# A link could lead out of the bundle, and the list would not say so.
odd=$(find . ! -type f ! -type d)
[ -z "$odd" ] || { echo "engine-files: neither a file nor a folder: $odd" >&2; exit 1; }
# Both write the same lines. The first is the Mac's own and was six times as fast; the disks of the Space image are 16 GB.
hash=(/sbin/sha256sum); [ -x "${hash[0]}" ] || hash=(shasum -a 256)
find . -type f -print0 | LC_ALL=C sort -z | xargs -0 "${hash[@]}"
