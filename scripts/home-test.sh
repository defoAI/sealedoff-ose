#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests that the home of a Space grows, with real virtual machines: a new one, one from an older version, and one that
# is cut off while it grows.
#
#   scripts/home-test.sh    about five minutes, without the network
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. A Space is made and used with a home of 8 GB, as an older version made it (--old-home). It then starts as Spaces
#    start now. Its home must be larger, hold the same files, and take hardly more room on the Mac than before.
# 2. The same is done with copies of that Space whose engine is killed at different moments of that start. Each must
#    open afterwards with the same files.
# 3. How long a start takes is printed, before, during and after the growth.
# 4. The Mac is said to be full while a Space writes. It must wait without an error, and go on.
#
# Where it fits:
# - Run by scripts/ci.sh in a full run. Needs the image of scripts/build-space-image.sh --checks, and 20 GB free on the
#   Mac, of which it uses little.
# - The size is decided in crates/engine/src/disk.rs, the disk grows in crates/storage/src/layered.rs, and the file
#   system in crates/guest-agent/src/disk.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/soh.XXXXXX")
trap 'rm -rf "$work"' EXIT
cargo build -q --release --locked -p sealedoff-tool
tool=$PWD/target/release/sealedoff
state=$work/state
dev() { scripts/sealedoff-dev.sh --state "$state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub "$@" 2>>"$work/log"; }
said() { printf '  %s\n' "$1"; }
fails() { echo "home-test: $1"; tail -5 "$work/log"; exit 1; }
of() { sed -n "s/^$2 \([0-9]*\).*/\1/p" "$1"; }

# A Space as an older version left it.
mkdir -p "$work/shop/a/b"; head -c 3000000 /dev/urandom > "$work/shop/a/b/data.bin"; echo hidden > "$work/shop/.env"
dev terms agree >/dev/null
dev --old-home create other Work >/dev/null
dev --old-home project work "$work/shop" >/dev/null || fails "the project did not arrive"
dev --old-home room work > "$work/before"
[ "$(of "$work/before" room)" -lt $((8 << 30)) ] || fails "the old home is not of the old size"
cp -Rc "$state" "$work/old"

# Checks that the Space in $state holds the project unchanged.
same() {
  rm -rf "$work/back" "$work/Back.sealedoff"
  dev file save work "$work/Back.sealedoff" --with-files >/dev/null
  "$tool" unpack "$work/Back.sealedoff" "$work/back" >/dev/null
  diff -r "$work/shop" "$work/back/files/projects/shop" >/dev/null
}

# It starts as Spaces start now.
dev room work > "$work/first"
[ "$(of "$work/first" room)" -gt $((14 << 30)) ] || fails "the home did not grow: $(cat "$work/first")"
more=$(( $(of "$work/first" "on the Mac") - $(of "$work/before" "on the Mac") ))
[ "$more" -lt $((64 << 20)) ] || fails "growing took $((more >> 20)) MB on the Mac"
dev room work > "$work/second"
same || fails "the files are not the same"
said "an old home grew from $(( $(of "$work/before" room) >> 30 )) to $(( $(of "$work/first" room) >> 30 )) GB, took $((more >> 20)) MB, and holds the same files"
said "up after: $(of "$work/before" "up after") ms before, $(of "$work/first" "up after") ms while it grew, $(of "$work/second" "up after") ms after"

# Killed on the way. The engine is started without the script around it, which builds first, so that the moments are
# those of a start. How far the home had got each time is read from its file: its length and the format in its header.
took=$(of "$work/first" "up after")
format() { od -An -tu4 -j8 -N4 "$1" | tr -d ' '; }
untouched=0 half=0 grown=0
for part in 1 2 3 4 5 7 9 12 16 22 30 45 60 80; do
  rm -rf "$work/cut"; cp -Rc "$work/old" "$work/cut"; state=$work/cut
  home=$(ls "$work"/cut/volumes/work.top)
  target/release/sealedoff-dev --state "$state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub room work >/dev/null 2>&1 & run=$!
  sleep "$(python3 -I -c "print($took * $part / 100000)")"
  { kill -9 $run; wait $run; } 2>/dev/null || true
  if [ "$(format "$home")" = 2 ]; then grown=$((grown + 1))
  elif [ "$(stat -f %z "$home")" -gt $((9 << 30)) ]; then half=$((half + 1))
  else untouched=$((untouched + 1)); fi
  # The VM's process ends by itself when the engine is gone.
  sleep 0.5
  dev room work > "$work/after" || fails "killed at $part %, the Space does not open"
  [ "$(of "$work/after" room)" -gt $((14 << 30)) ] || fails "killed at $part %, the home did not grow later"
  same || fails "killed at $part %, the files are not the same"
done
[ "$untouched" -gt 0 ] && [ "$grown" -gt 0 ] || fails "no kill hit the growing: $untouched before, $half in it, $grown after"
said "killed $untouched times before its disk had grown, $half times in the middle, $grown times after that while it started: each opened again with the same files"

# Every step of the disk's growth, with a real file system on it.
E2FS=$(brew --prefix e2fsprogs)/sbin cargo test -q --release --locked -p sealedoff-storage --test grown -- --ignored > "$work/steps" 2>&1 || { cat "$work/steps"; fails "a stop while the disk grew did damage"; }
said "stopped at every step of the disk's growth, a file system has no fault and the same files"

# A new Space.
state=$work/state
dev create other New >/dev/null
dev room new > "$work/new"
[ "$(of "$work/new" room)" -gt $((14 << 30)) ] || fails "a new home is small"
[ "$(of "$work/new" "on the Mac")" -lt $((200 << 20)) ] || fails "a new home takes $(of "$work/new" "on the Mac") bytes"
said "a new home has room for $(( $(of "$work/new" room) >> 30 )) GB and takes $(( $(of "$work/new" "on the Mac") >> 20 )) MB"
# A Mac that is full, which is only pretended: the engine reads from a file how much is free.
free=$work/free; echo $((50 << 30)) > "$free"
mkdir "$work/large"; head -c 700000000 /dev/zero | openssl enc -aes-128-ctr -K 0 -iv 0 > "$work/large/data" 2>/dev/null
dev --free-from "$free" project new "$work/large" > "$work/waits" & run=$!
home=$work/state/volumes/new.top
size() { echo $(( $(stat -f %b "$home") / 2048 )); }
for _ in $(seq 1 600); do [ "$(size)" -gt 60 ] && break; sleep 0.05; done
echo $((1 << 30)) > "$free"; sleep 2; one=$(size); sleep 4; two=$(size)
[ "$one" = "$two" ] || fails "it went on writing on a full Mac: $one, then $two MB"
[ "$two" -lt 650 ] || fails "it was done before the Mac was full, so this tested nothing"
kill -0 $run 2>/dev/null || fails "the copy gave up"
echo $((50 << 30)) > "$free"
wait $run || fails "the copy did not go on: $(cat "$work/waits")"
grep -q '^landed: large' "$work/waits" || fails "the project is not there"
said "on a full Mac the Space waited at $two MB, and went on once there was room"
echo $((1 << 30)) > "$free"
if dev --free-from "$free" room new > /dev/null; then fails "a Space started on a full Mac"; fi
grep -q "the Mac's disk is full" "$work/log" || fails "nobody said why it did not start"
echo $((50 << 30)) > "$free"
dev --free-from "$free" file save new "$work/New.sealedoff" --with-files >/dev/null
"$tool" unpack "$work/New.sealedoff" "$work/newback" >/dev/null
cmp "$work/large/data" "$work/newback/files/projects/large/data" || fails "what was written while the Mac was full is not right"
said "it does not start on a full Mac, says so, and what it wrote before is right"
echo "home-test: passed"
