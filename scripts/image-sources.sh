#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Prints one hash of everything that goes into the Space image, or checks whether an image is up to date.
#
# An image that was built from older sources makes tests fail for reasons that are hard to find. So the hash is kept
# beside each image, in its file `sources`, and compared before a test.
#
#   scripts/image-sources.sh                       prints the hash of the sources as they are now
#   scripts/image-sources.sh .cache/guest/space    exit 1 and a sentence if that image was built from others
#
# How it works: these go into the hash:
# - the guest crates and the crates of ours they use, as they are on disk, committed or not;
# - the versions of all other crates they use;
# - the scripts that build the image, the list of Alpine's files, and the fonts;
# - the texts that Files shows inside a Space (crates/guest-files/keys.txt), and no other text of the app.
#
# Where it fits:
# - Called by scripts/build-space-image.sh, which writes the hash, followed by "checks" for an image with the
#   self-tests' programs.
# - Called by `need_image` in scripts/lib.sh before a test that uses the image.
set -euo pipefail
cd "$(dirname "$0")/.."
guest="-p sealedoff-guest-agent -p sealedoff-guest-compositor -p sealedoff-guest-check -p sealedoff-guest-files"
# List all crates that go into the image. The paths of this checkout are left out, so that every checkout has the same
# hash.
tree=$(cargo tree --locked --offline $guest --target aarch64-unknown-linux-musl -e normal,build --prefix none --no-dedupe | LC_ALL=C sort -u)
dirs=$(sed -n "s|.*($PWD/\(crates/[^)]*\)).*|\1|p" <<<"$tree" | LC_ALL=C sort -u)
[ -n "$dirs" ] || { echo "image-sources: found no guest crates" >&2; exit 2; }
now=$({
  sed "s| ($PWD/[^)]*)||" <<<"$tree"
  git ls-files -co --exclude-standard -- $dirs scripts/build-space-image.sh scripts/build-guest-kernel.sh \
    scripts/alpine-inputs.sh scripts/alpine-inputs.sha256 scripts/image-owners.py \
    scripts/space-fonts.txt scripts/space-fonts.conf scripts/licences/noto-fonts.txt release/languages.json | LC_ALL=C sort -u |
    while read -r f; do [ ! -f "$f" ] || shasum -a 256 "$f"; done
  # The texts of Files: from every language, only the lines whose keys begin as keys.txt says.
  python3 -I - <<'PY'
import json, pathlib, re
starts = tuple(l for l in pathlib.Path("crates/guest-files/keys.txt").read_text().splitlines() if l and l[0] != "#")
def show(tag, lines):
    print(tag, json.dumps({k: v for k, v in lines.items() if k.startswith(starts)}, sort_keys=True))
source = pathlib.Path("words/en.js").read_text(encoding="utf-8")
show("source", dict(re.findall(r"""^\s*'([^']+)':\s*(.+?),?\s*$""", source, re.M)))
for f in sorted(pathlib.Path("words/lang").glob("*.json")):
    show(f.stem, json.loads(f.read_text(encoding="utf-8")))
PY
} | shasum -a 256 | cut -d' ' -f1)
[ $# -gt 0 ] || { echo "$now"; exit 0; }
if [ ! -f "$1/sources" ]; then
  echo "note: $1 doesn't say what it was built from; if a journey fails oddly, run scripts/build-space-image.sh"
elif read -r was kind < "$1/sources" && [ "$was" != "$now" ]; then
  echo "the Space image in $1 was built from other sources than these: run scripts/build-space-image.sh${kind:+ --$kind}"
  exit 1
fi
