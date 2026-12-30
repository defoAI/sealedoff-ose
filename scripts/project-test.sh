#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests bringing a project from the Mac into a Space, with a real virtual machine and a real Git repository.
#
#   scripts/project-test.sh    about a minute, without the network
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. A repository is made, with a submodule, a second working folder, links, a program, hidden files, and names that are
#    hard to copy.
# 2. It is copied into a Space twice, the Space's files are saved out again, and Git looks at both copies.
# 3. A copy is stopped in the middle, and a folder that is no project is offered. Neither may leave anything.
# 4. A Space whose home is small runs full in the middle of a copy. It must keep nothing of it, start again, and take a
#    smaller project.
#
# Where it fits:
# - Run by scripts/ci.sh in a full run. Needs the image of scripts/build-space-image.sh --checks.
# - The Mac's side is crates/engine/src/project/mod.rs, the Space's side crates/guest-agent/src/project.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/sop.XXXXXX")
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT
cargo build -q --release --locked -p sealedoff-tool
tool=$PWD/target/release/sealedoff
# Runs the developer's CLI on this test's own state, with real virtual machines. Its messages go to a log.
dev() { scripts/sealedoff-dev.sh --state "$work/state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub "$@" 2>>"$work/log"; }
said() { printf '  %s\n' "$1"; }
fails() { echo "project-test: $1"; tail -5 "$work/log"; exit 1; }
# Git without the settings of whoever runs this.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=T GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=T GIT_COMMITTER_EMAIL=t@example.com

# The repository.
mkdir -p "$work/lib" "$work/shop/bin" "$work/shop/.github/workflows"
git -C "$work/lib" init -q; echo lib > "$work/lib/lib.txt"
git -C "$work/lib" add .; git -C "$work/lib" commit -qm lib
s=$work/shop
git -C "$s" init -q
printf '#!/bin/sh\necho hello\n' > "$s/run.sh"; chmod 755 "$s/run.sh"
ln -s ../run.sh "$s/bin/run"
echo x > "$s/-rf"; echo x > "$s/Ünïcödé — 日本語.txt"; echo on: push > "$s/.github/workflows/ci.yml"
printf 'node_modules/\n.env\ndist/\nbuild/\n' > "$s/.gitignore"; echo KEY=made-up > "$s/.env"
head -c 5000000 /dev/urandom > "$s/photo.bin"
git -C "$s" -c protocol.file.allow=always submodule add -q "$work/lib" vendor/lib
mkdir "$s/dist"; echo built > "$s/dist/app.js"
git -C "$s" add .; git -C "$s" add -f dist/app.js; git -C "$s" commit -qm all
git -C "$s" worktree add -q "$work/second"
mkdir -p "$s/node_modules/a"; echo 1 > "$s/node_modules/a/index.js"
mkdir "$s/build"; echo 1 > "$s/build/out.js"
ln -s /etc/passwd "$work/passwd"; ln -s ../passwd "$s/out"; echo out >> "$s/.git/info/exclude"

dev terms agree >/dev/null
dev create other Work >/dev/null
dev project work "$s" > "$work/one" || fails "the project did not arrive"
grep -q '^landed: shop in' "$work/one" || fails "it has another name"
grep -q 'made again: node_modules (1 files)' "$work/one" || fails "node_modules was not named"
! grep -q 'made again: dist' "$work/one" || fails "a folder with a tracked file was left out"
grep -qx 'left out: out' "$work/one" || fails "the link that leads out was not named"
dev project work "$s" all > "$work/two" || fails "it did not arrive a second time"
grep -q '^landed: shop 2 in' "$work/two" || fails "a taken name got no number"
said "a repository came in twice, and nothing was overwritten"

# What must leave nothing.
if dev project work "$s" all stop-after 1000000 >"$work/three"; then fails "a stopped copy arrived"; fi
if dev project work "$work/second" >/dev/null; then fails "a second working folder was taken for a project"; fi
if dev project work "$HOME" >/dev/null; then fails "the home folder was taken for a project"; fi
said "stopped in the middle, a second working folder, the home folder: refused"

# Out of the Space again, and compared.
dev file save work "$work/Back.sealedoff" --with-files >/dev/null
"$tool" unpack "$work/Back.sealedoff" "$work/back" >/dev/null
p=$work/back/files/projects
[ "$(ls -A "$p" | sort | tr '\n' /)" = "shop/shop 2/" ] || { ls -A "$p"; fails "something was left in projects"; }
# The bytes first: Git writes into a repository even when it only looks.
diff -r --exclude=out --exclude=node_modules --exclude=build "$s" "$p/shop" > "$work/differs" || { head -5 "$work/differs"; fails "the files differ"; }
for c in "$p/shop" "$p/shop 2"; do
  [ -z "$(git -C "$c" status --porcelain)" ] || { git -C "$c" status --short; fails "Git sees a change in $(basename "$c")"; }
  git -C "$c" fsck --strict >/dev/null 2>&1 || fails "Git's own check failed in $(basename "$c")"
  [ -x "$c/run.sh" ] && [ "$(readlink "$c/bin/run")" = ../run.sh ] && [ "$(cat "$c/.env")" = KEY=made-up ] || fails "a right, a link or a hidden file is missing"
done
[ ! -e "$p/shop/build" ] && [ -e "$p/shop 2/build/out.js" ] || fails "build came when it was not wanted, or did not when it was"
[ ! -e "$p/shop/node_modules" ] && [ ! -e "$p/shop 2/node_modules" ] || fails "node_modules holds programs for the Mac, and came"
said "Git finds both copies clean and whole, and nothing else is in the Space"
# A small home that runs full, and that doesn't grow as homes do. It has room for the bytes, but for 4,000 files only,
# which shows only while they are written.
small=$work/small; mkdir "$small"
for f in Image initramfs.cpio base.img; do cp -c "$img/$f" "$small/$f"; done
e2fs="$(brew --prefix e2fsprogs)/sbin"
mkdir "$work/empty"
"$e2fs/mke2fs" -q -t ext4 -L sealedoff-home -N 4000 -E root_owner=0:0 -d "$work/empty" "$small/private.img" 96M
cargo build -q --locked -p sealedoff-image
target/debug/sealedoff-image sign .cache/keys/image.key sealedoff-space small "$small/manifest.json" "$small/Image" "$small/initramfs.cpio" "$small/base.img" "$small/private.img" >/dev/null
tight() { scripts/sealedoff-dev.sh --state "$work/tight" --old-home --backend apple-vmm --kernel "$small/Image" --initramfs "$small/initramfs.cpio" --base "$small/base.img" --image-key .cache/keys/image.pub "$@" 2>>"$work/log"; }
mkdir "$work/many" "$work/few" "$work/fat"
(cd "$work/many" && for i in $(seq 1 100); do mkdir "d$i"; (cd "d$i"; seq 1 120 | xargs touch); done)
echo 1 > "$work/few/a"; head -c 90000000 /dev/zero > "$work/fat/a"
tight terms agree >/dev/null
tight create other Work >/dev/null
if tight project work "$work/fat" > /dev/null 2>"$work/fat.err"; then fails "a project larger than the room arrived"; fi
if tight project work "$work/many" > "$work/full"; then fails "more files arrived than the disk can hold"; fi
tight project work "$work/few" > "$work/after" || fails "after a full disk the Space takes nothing any more"
grep -q '^landed: few in' "$work/after" || fails "it landed under another name"
tight file save work "$work/Tight.sealedoff" --with-files >/dev/null
"$tool" unpack "$work/Tight.sealedoff" "$work/tightback" >/dev/null
[ "$(ls -A "$work/tightback/files/projects")" = few ] || { ls -A "$work/tightback/files/projects"; fails "the full disk left something behind"; }
said "a home that ran full kept nothing of the project, and the Space still works"
echo "project-test: passed"
