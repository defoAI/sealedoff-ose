#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests cloning a Space with real virtual machines: that a clone opens and holds the same files.
#
#   scripts/clone-test.sh         about a minute, without the network
#   scripts/clone-test.sh 1024    also clones a Space with so many MB in it, and prints how long that takes
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. A Space gets a project and is cloned three times: with its files, as it last stopped, and with its apps only.
# 2. The first Space is deleted. The clones are opened, their files are saved out again and compared.
# 3. With a size, a Space gets that much data that can't be made smaller, and the clone is timed.
#
# Its folder is left for the system to tidy, and the last line names it. The Spaces in it are deleted.
#
# Where it fits:
# - Run by scripts/ci.sh in a full run. Needs the image of scripts/build-space-image.sh --checks.
# - What a clone gets is decided in crates/engine/src/templates/data/clone.rs, which has the tests of everything that
#   needs no virtual machine.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/soc.XXXXXX")
cargo build -q --release --locked -p sealedoff-tool
tool=$PWD/target/release/sealedoff
args=(--state "$work/state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub)
# The first command builds and signs the programs, and the others start them as they are.
scripts/sealedoff-dev.sh "${args[@]}" terms agree >/dev/null 2>>"$work/log"
scripts/sealedoff-dev.sh "${args[@]}" create other Work >/dev/null 2>>"$work/log"
dev() { target/release/sealedoff-dev "${args[@]}" "$@" 2>>"$work/log"; }
said() { printf '  %s\n' "$1"; }
fails() { echo "clone-test: $1 (in $work)"; tail -5 "$work/log"; exit 1; }
# Saves the files of the Space $1 out, into the folder $work/$1.
out() {
  dev file save "$1" "$work/$1.sealedoff" --with-files >/dev/null || fails "$1 does not open"
  "$tool" unpack "$work/$1.sealedoff" "$work/$1" >/dev/null
}

mkdir -p "$work/shop/a/b" "$work/later"
head -c 3000000 /dev/urandom > "$work/shop/a/b/data.bin"
echo hidden > "$work/shop/.env"
echo later > "$work/later/file"
dev project work "$work/shop" >/dev/null || fails "the project did not arrive"
dev clone work Then --last-stop >/dev/null || fails "it was not cloned as it last stopped"
dev clone work Bare --apps-only >/dev/null || fails "its apps were not cloned"
dev clone work Twin >/dev/null || fails "it was not cloned"
if dev clone work twin >/dev/null; then fails "a name was given twice"; fi
# What the first Space gets afterwards is not in the clones, and they don't need it.
dev project work "$work/later" >/dev/null || fails "the first Space takes nothing any more"
dev delete work >/dev/null
for s in then twin; do
  out "$s"
  diff -r "$work/shop" "$work/$s/files/projects/shop" >/dev/null || fails "the files of $s are not the same"
  [ ! -e "$work/$s/files/projects/later" ] || fails "$s has a file from after it was made"
  dev delete "$s" >/dev/null
done
# An empty home can't be saved out, so it gets one file first.
dev project bare "$work/later" >/dev/null || fails "the clone without files takes none"
out bare
[ "$(ls -A "$work/bare/files/projects")" = later ] || fails "the clone without files has files"
dev delete bare >/dev/null
said "three clones opened after their Space was deleted: two with the same files, one with none"

if [ -n "${1:-}" ]; then
  mkdir "$work/big"
  for i in $(seq 1 $(($1 / 256))); do head -c $((256 << 20)) /dev/urandom > "$work/big/$i"; done
  dev create other Big >/dev/null
  dev project big "$work/big" >/dev/null || fails "the large project did not arrive"
  { time -p target/release/sealedoff-dev "${args[@]}" clone big "Big 2" >"$work/said" 2>>"$work/log"; } 2>"$work/time" || fails "the large Space was not cloned"
  said "$(du -m "$work/state/volumes/big-2.top" | cut -f1) MB cloned in $(sed -n 's/^real //p' "$work/time") s, the start of the program included"
  dev delete big >/dev/null
  dev delete big-2 >/dev/null
fi
echo "clone-test: passed; its folder is $work"
