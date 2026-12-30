#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Keeps the source code of the GPL software in the Space image, for whoever asks for it, and gets it for a release.
#
# The notices in the app promise it for three years after a version was last offered. The source depends only on the
# Alpine files the image is built from, not on the app. So it is gathered once for each set of those files, as a file of
# a release of this repository. A release of the app takes that file and needs nothing from Alpine. The pin,
# scripts/alpine-sources.kept, says where that file is, what its hash is, and for which list of Alpine files it was
# gathered.
#
#   scripts/alpine-sources-kept.sh check          fails if the kept file is for other Alpine files; no network
#   scripts/alpine-sources-kept.sh fetch <out>    checks the same, downloads the kept file and checks its hash
#   scripts/alpine-sources-kept.sh keep           gathers the source, uploads it and writes the pin; needs `gh`
#
# How it works:
# 1. `check` compares the hash in the pin with that of the list as it is now.
# 2. `keep` runs scripts/alpine-sources.py, and makes a release that is named after Alpine's version and that hash.
# 3. `fetch` takes the file from there.
# 4. Without one of these words the script prints the first lines of this file as its help.
#
# Where it fits:
# - scripts/ci.sh runs `check`, and .github/workflows/release.yml runs `fetch`.
# - Run `keep` by hand after scripts/pin-alpine.py has changed the files, and commit the pin.
set -euo pipefail
cd "$(dirname "$0")/.."
# The pin, and the list of Alpine's files.
pin=scripts/alpine-sources.kept
inputs=scripts/alpine-inputs.sha256
# Prints the hash of the list of Alpine's files, which says whether the kept source is still the right one.
#
# Comments are left out, because a reworded comment changes no file. The fonts of scripts/space-fonts.txt are left out
# too: their licence, the OFL-1.1, asks for no source, so none is kept (scripts/alpine-sources.py makes sure of that
# licence).
inputs_now() {
  awk 'NR == FNR { if (!/^#/ && NF) font[$1] = 1; next }
    /^#/ || !NF { next }
    { p = $2; sub(/^alpine-pkgs\//, "", p); sub(/-[0-9][^-]*-r[0-9]+\.apk$/, "", p); if (!(p in font)) print }' \
    scripts/space-fonts.txt "$inputs" | shasum -a 256 | cut -d' ' -f1
}
# `version` prints the version of Alpine in the list, and `field` the word $2 of the line in the pin that begins with
# $1.
version() { sed -n 's/.*alpine-minirootfs-\([0-9.]*\)-aarch64.*/\1/p' "$inputs" | head -1; }
field() { awk -v k="$1" -v n="$2" '$1 == k { print $n }' "$pin"; }

# Fails, and says what to do, if there is no pin or if it is for other files than those listed now.
check() {
  [ -f "$pin" ] || { echo "alpine-sources: nothing is kept yet: run scripts/alpine-sources-kept.sh keep"; exit 1; }
  [ "$(field inputs 2)" = "$(inputs_now)" ] || {
    echo "alpine-sources: the kept source is for other Alpine files than $inputs names now."
    echo "  Its owner gathers and keeps it again (it uploads to a release here): scripts/alpine-sources-kept.sh keep"
    exit 1
  }
}

case "${1:-}" in
  check)
    check
    echo "alpine-sources: $(field archive 3)/$(field archive 4) is kept for these Alpine files"
    ;;
  fetch)
    out=${2:?where to put it}
    # Download the kept file into a temporary folder, and move it to its place only if it is the one in the pin.
    check
    tag=$(field archive 3); name=$(field archive 4); want=$(field archive 2)
    dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
    gh release download "$tag" --pattern "$name" --dir "$dir" ${GITHUB_REPOSITORY:+--repo "$GITHUB_REPOSITORY"}
    got=$(shasum -a 256 "$dir/$name" | cut -d' ' -f1)
    [ "$got" = "$want" ] || { echo "alpine-sources: $tag/$name is not the file that was pinned ($got)"; exit 1; }
    mv "$dir/$name" "$out"
    echo "alpine-sources: $out is $tag/$name, $(( $(stat -f %z "$out" 2>/dev/null || stat -c %s "$out") >> 20 )) MB"
    ;;
  keep)
    v=$(version); [ -n "$v" ] || { echo "alpine-sources: no Alpine version in $inputs"; exit 1; }
    name="sealedoff-alpine-$v-sources.tar"
    # Each set of Alpine files has a release of its own that is never changed, so that a pin always finds its file.
    tag="alpine-sources-$v-$(inputs_now | cut -c1-8)"
    dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
    python3 -I scripts/alpine-sources.py "$dir/$name"
    sum=$(shasum -a 256 "$dir/$name" | cut -d' ' -f1)
    # If that release exists, it has to hold the same file. Otherwise make it.
    if gh release view "$tag" >/dev/null 2>&1; then
      had=$(gh release view "$tag" --json assets --jq ".assets[] | select(.name == \"$name\") | .digest" | sed 's/^sha256://')
      [ "$had" = "$sum" ] || { echo "alpine-sources: $tag already holds another file ($had); it is not replaced"; exit 1; }
    else
      gh release create "$tag" "$dir/$name" --target "$(git rev-parse HEAD)" --latest=false --prerelease \
        --title "Alpine $v sources" \
        --notes "The source of the Alpine Linux $v packages inside SealedOff's Spaces, gathered by scripts/alpine-sources.py for the files in scripts/alpine-inputs.sha256. Kept for three years after the last app release built from them was last offered. Not an app release. SHA-256: $sum"
    fi
    # Write the pin.
    {
      echo "# The source of what the image takes from Alpine, as kept (scripts/alpine-sources-kept.sh)."
      echo "#   archive <sha256> <release of this repository> <its file>"
      echo "#   inputs  <sha256 of scripts/alpine-inputs.sha256 without its comments and the fonts>"
      echo "archive $sum $tag $name"
      echo "inputs $(inputs_now)"
    } > "$pin"
    echo "alpine-sources: kept as $tag/$name; commit $pin"
    ;;
  *)
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
