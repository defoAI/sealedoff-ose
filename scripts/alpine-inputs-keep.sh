#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Keeps a copy of every file that the Space image takes from Alpine, in a release of this repository.
#
# Alpine removes a package from its servers when a newer one comes, and then the image could not be built again. The
# copies are files of the release `alpine-inputs`, each named by its SHA-256.
#
#   scripts/alpine-inputs-keep.sh    needs `gh`, signed in with the right to upload to this repository
#
# A file that is already there is left as it is.
#
# Where it fits:
# - Run by a maintainer after scripts/pin-alpine.py.
# - scripts/alpine-inputs.sh downloads from there what Alpine no longer has.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/alpine-inputs.sh
table=scripts/alpine-inputs.sha256
# Make sure that every file is here and is the pinned one, and that the release exists.
alpine_inputs "$table" .cache
gh release view alpine-inputs >/dev/null 2>&1 ||
  gh release create alpine-inputs --latest=false --prerelease --title "Alpine files" \
    --notes "The Alpine Linux files SealedOff's Space image is built from, each named by its SHA-256 (scripts/alpine-inputs.sha256). Not an app release."
kept=$(gh release view alpine-inputs --json assets --jq '.assets[].name')
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
# Upload each file that is not there yet. `cp -c` makes a clone, which takes no room, where the disk can do that.
while read -r sha path _; do
  case "$sha" in '' | '#'*) continue ;; esac
  if grep -qx "$sha" <<<"$kept"; then continue; fi
  cp -c ".cache/$path" "$work/$sha" 2>/dev/null || cp ".cache/$path" "$work/$sha"
  gh release upload alpine-inputs "$work/$sha" </dev/null
  echo "kept $path"
done < "$table"
