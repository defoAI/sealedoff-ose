#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests that no file goes into the Space image unless it is the one that was pinned.
#
# Two things are tested: scripts/alpine-inputs.sh, which checks each file from Alpine by its hash, and
# scripts/image-owners.py, which refuses file names that debugfs could read as commands. The files are made up, and no
# network is used.
#
#   scripts/alpine-inputs-test.sh
#
# How it works:
# 1. A table with one made-up file is written, and the file is changed, removed and "downloaded" in different ways.
# 2. The image scripts are searched for downloads that would go round the table, and the real table for malformed lines.
# 3. Small tar files with one odd name each are given to image-owners.py.
#
# Where it fits: run by scripts/ci.sh in its lane `rest`.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/alpine-inputs.sh
# An address on this Mac where nothing listens, so that a download always fails.
ALPINE_KEPT=http://127.0.0.1:9
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
# Prints what went wrong, and ends the test.
fail() { echo "alpine-inputs-test: $*" >&2; exit 1; }
# The cache with one file in it, and the table that pins that file.
mkdir -p "$t/cache/a"; printf 'the kernel' > "$t/cache/a/kernel"
sha=$(shasum -a 256 "$t/cache/a/kernel"); sha=${sha%% *}
printf '# a comment\n%s  a/kernel  https://alpine.invalid/kernel\n' "$sha" > "$t/table"

# A file that matches is accepted. One with a single changed byte is refused.
alpine_inputs "$t/table" "$t/cache" || fail "the pinned file was refused"
[ "$(alpine_path "$t/table" 'a/ker*')" = a/kernel ] || fail "the path was not found"
printf 'the kernfl' > "$t/cache/a/kernel"
! alpine_inputs "$t/table" "$t/cache" 2>/dev/null || fail "a cached file with one byte changed was taken"
# A download that is not over https is refused, leaves nothing behind, and the message says how to renew the table.
rm "$t/cache/a/kernel"
printf '%s  a/kernel  http://127.0.0.1:9/kernel\n' "$sha" > "$t/table"
err=$(alpine_inputs "$t/table" "$t/cache" 2>&1) && fail "a file came over http"
grep -qi 'protocol' <<<"$err" || fail "http was tried: $err"
[ ! -e "$t/cache/a/kernel" ] && [ ! -e "$t/cache/a/kernel.part" ] || fail "a refused download was left behind"
grep -q 'pin-alpine' <<<"$err" || fail "nothing says what to do when a file is gone: $err"
# Alpine no longer has the file, but our own copy does. This function stands in for curl, and answers only at the
# address of the copy.
curl() {
  local to='' url=''
  while [ $# -gt 0 ]; do case "$1" in -o) to=$2; shift ;; http*) url=$1 ;; esac; shift; done
  [ "$url" = "$ALPINE_KEPT/$sha" ] && printf 'the kernel' > "$to"
}
alpine_inputs "$t/table" "$t/cache" || fail "the kept copy was not asked for"
rm "$t/cache/a/kernel"
# A download that is not the pinned file. Here curl always delivers another file.
curl() { while [ $# -gt 0 ]; do [ "$1" != -o ] || printf 'another kernel' > "$2"; shift; done; }
! alpine_inputs "$t/table" "$t/cache" 2>/dev/null || fail "a download that does not match was taken"
[ ! -e "$t/cache/a/kernel" ] && [ ! -e "$t/cache/a/kernel.part" ] || fail "a bad download was left behind"

# The image scripts download nothing themselves; every file goes through the table.
! grep -nE '(curl|wget) ' scripts/build-guest-kernel.sh scripts/build-space-image.sh scripts/build-agent-image.sh ||
  fail "an image script downloads something itself"
grep -v '^#' scripts/alpine-inputs.sha256 | grep -vE '^[0-9a-f]{64}  [a-z][A-Za-z0-9./_-]+  https://dl-cdn\.alpinelinux\.org/[^ ]+$' && fail "a line of the table is not a hash, a path and an https address"
# A file name with a quote, a line break or a backslash could end one command of debugfs and begin another. It has to
# stop the build before any command is printed.
python3 -I - "$t" <<'PY'
import io, sys, tarfile
names = {"good": "etc/motd", "newline": 'etc/x" uid 0\ndump /bin/sh scripts/ci.sh\nsif "/y', "quote": 'etc/a"b', "slash": "etc/a\\b"}
for kind, name in names.items():
    with tarfile.open(f"{sys.argv[1]}/{kind}.tar", "w") as t:
        for n in ("etc/passwd", name):
            m = tarfile.TarInfo(n)
            m.size = 1
            t.addfile(m, io.BytesIO(b"x"))
PY
for k in good newline quote slash; do
  mkdir "$t/$k"; tar -xf "$t/$k.tar" -C "$t/$k" 2>/dev/null || true
  if out=$(python3 -I scripts/image-owners.py "$t/$k.tar" "$t/$k" 2>/dev/null); then
    [ "$k" = good ] || fail "a $k in a file name went to debugfs"
    grep -qx 'sif "/etc/motd" uid 0' <<<"$out" || fail "an ordinary file was left out"
  else
    [ "$k" != good ] || fail "an ordinary name was refused"
    [ -z "$out" ] || fail "commands were written before a $k in a file name was refused"
  fi
done
echo "Alpine's files: ok"
