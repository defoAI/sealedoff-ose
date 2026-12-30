#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests Space files with real virtual machines: packing, adding, saving, locking and refusing.
#
# A Space file is a Space as one file, which a maker can hand on (docs/space-file-format.md). What goes into a Space has
# to come out of it unchanged, a locked file must not open without its password, and a bad one must be refused.
#
#   scripts/space-files-test.sh    about a minute, without the network
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. The maker's tool packs a folder with all kinds of files.
# 2. The file is added to a real Space and saved out of it again, and the files are compared byte for byte.
# 3. The same is done with a password. The file must show nothing of its content, and be refused without the password
#    and with a wrong one.
# 4. Every file of the kept set of bad Space files is refused with its own code. Those that are packed wrongly are only
#    found out inside a Space.
#
# Where it fits:
# - Run by scripts/ci.sh in a full run. Needs the image of scripts/build-space-image.sh --checks.
# - The bad files are made by crates/spacefile/src/breaks.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/sof.XXXXXX")
trap 'rm -rf "$work"' EXIT
# The maker's tool, which is separate from the developer's CLI.
cargo build -q --release --locked -p sealedoff-tool
tool=$PWD/target/release/sealedoff
# Runs the developer's CLI on this test's own state, with real virtual machines. Its messages go to a log.
dev() { scripts/sealedoff-dev.sh --state "$work/state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub "$@" 2>>"$work/log"; }
# Prints a step that passed.
said() { printf '  %s\n' "$1"; }

# The folder that is packed: nested folders, a hidden file, a program, a link, a name that is not ASCII, and a megabyte
# that does not compress.
"$tool" new "$work/notes" --id test.sealedoff.notes --name "Field notes" >/dev/null
# The Space is to have the empty template and no internet, so that nothing has to be downloaded.
python3 -I - "$work/notes/space.toml" <<'PY'
import sys
p = sys.argv[1]; s = open(p).read()
s = s.replace('template = "browser"', 'template = "empty"').replace('internet    = "any" ', 'internet    = "none"')
open(p, 'w').write(s)
PY
f="$work/notes/files"
mkdir -p "$f/Documents/Trip/day one" "$f/.config/notes"
printf 'Day one: the harbour.\n' > "$f/Documents/Trip/day one/notes.txt"
printf 'theme = "dark"\n' > "$f/.config/notes/settings.toml"
printf '#!/bin/sh\necho hello\n' > "$f/hello.sh"; chmod 755 "$f/hello.sh"
head -c 1000000 /dev/urandom > "$f/Documents/Trip/photo.bin"
ln -s "Documents/Trip/day one/notes.txt" "$f/latest"
printf 'unicode\n' > "$f/Documents/Trip/Ünïcödé — 日本語.txt"
"$tool" check "$work/notes" >/dev/null
"$tool" pack "$work/notes" -o "$work/Notes.sealedoff" >/dev/null
said "packed by the maker's tool"

# Checks that the Space file $1, opened with the password $2 if it has one, holds the folder that was packed.
same() {
  rm -rf "$work/back"
  if [ -n "${2:-}" ]; then printf '%s\n' "$2" | "$tool" unpack "$1" "$work/back" --password-stdin >/dev/null
  else "$tool" unpack "$1" "$work/back" >/dev/null; fi
  diff -r "$f" "$work/back/files" >/dev/null && [ -x "$work/back/files/hello.sh" ] && [ -L "$work/back/files/latest" ]
}

# Through a Space and back.
dev terms agree >/dev/null
dev file add "$work/Notes.sealedoff" >/dev/null
dev file save field-notes "$work/Back.sealedoff" --with-files >/dev/null
same "$work/Back.sealedoff" || { echo "space-files-test: what came out of the Space is not what went in"; exit 1; }
said "added to a real Space and saved back out: the same files"

# The same with a password.
pw='correct horse battery staple'
printf '%s\n' "$pw" | dev file save field-notes "$work/Locked.sealedoff" --with-files --password-stdin >/dev/null
if grep -aq 'harbour\|notes.txt\|Field notes' "$work/Locked.sealedoff"; then echo "space-files-test: a locked Space file can be read without its password"; exit 1; fi
if dev file plan "$work/Locked.sealedoff" >/dev/null; then echo "space-files-test: a locked Space file opened without its password"; exit 1; fi
if printf 'not the password\n' | dev file add "$work/Locked.sealedoff" --password-stdin >/dev/null; then echo "space-files-test: a locked Space file opened with a wrong password"; exit 1; fi
printf '%s\n' "$pw" | dev file add "$work/Locked.sealedoff" --password-stdin --name "Notes again" >/dev/null
dev file save notes-again "$work/Again.sealedoff" --with-files >/dev/null
same "$work/Again.sealedoff" || { echo "space-files-test: the locked round trip changed the files"; exit 1; }
said "locked with a password, refused without it, added with it: the same files"

# The kept set of bad files.
dev file proof --in-a-space > "$work/proof" || { sed 's/^/  /' "$work/proof"; grep '^SealedOff: ' "$work/log" | tail -1; echo "space-files-test: the proof failed"; exit 1; }
tail -2 "$work/proof" | sed 's/^/  /'
echo "space-files-test: passed"
