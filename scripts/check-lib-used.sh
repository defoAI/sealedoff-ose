#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Checks that every script which uses a function of scripts/lib.sh loads that file.
#
# bash only notices a missing function when it gets to that line, which in a long build can be at the very end.
#
#   scripts/check-lib-used.sh    exit 1, and the name of each script that does not
#
# Where it fits: run by scripts/ci.sh in its lane `rest`.
set -euo pipefail
cd "$(dirname "$0")/.."
# The names of all functions in lib.sh, joined with | for the search below.
names=$(sed -nE 's/^([a-z_]+)\(\).*/\1/p' scripts/lib.sh | paste -sd '|' -)
[ -n "$names" ] || { echo "check-lib-used: found nothing in scripts/lib.sh" >&2; exit 2; }
bad=0
for f in $(git ls-files 'scripts/*.sh'); do
  [ "$f" != scripts/lib.sh ] || continue
  # The first of these names that is used outside a comment.
  used=$(grep -vE '^ *#' "$f" | grep -oE "(^|[ (;&|])($names)( |\)|;|$)" | head -1 | tr -d ' (;&|)') || true
  [ -n "$used" ] || continue
  grep -qE '^ *\. scripts/lib\.sh$' "$f" || { echo "$f uses $used and does not load scripts/lib.sh" >&2; bad=1; }
done
exit "$bad"
