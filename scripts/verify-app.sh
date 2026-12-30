#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Checks that the engine inside an installed SealedOff is the one built from this repository's source, on GitHub.
#
# It says nothing about the app around the engine, whose source is not public, beyond who signed it.
#
#   scripts/verify-app.sh [app]                   /Applications/SealedOff.app. Needs GitHub's `gh`, signed in
#   scripts/verify-app.sh --list <file> [app]     compares with a list you have, and does not ask GitHub who made it
#
# How it works:
# 1. The signatures of the app and of the engine are checked, and that both are DefoAI's.
# 2. The list of the engine's files is fetched from the release of the engine's version. GitHub's proof has to say that
#    this repository's release workflow made the list, from the tag of that version.
# 3. The files in the app are listed again. A file that is changed, missing or added is named, and the check fails.
# 4. If an engine is running, it has to be the one that was just checked.
#
# It changes nothing, and runs nothing from the app.
#
# Where it fits: for whoever has SealedOff installed. scripts/engine-files.sh makes the lists; docs/release.md explains it.
set -euo pipefail
REPO=defoAI/sealedoff-ose
TEAM=94T9KTR22C
here=$(cd "$(dirname "$0")" && pwd)
# Says what is wrong, and ends the check.
fail() { echo "NOT VERIFIED: $*" >&2; exit 1; }
list=
if [ "${1:-}" = --list ]; then list=${2:?the list}; shift 2; fi
app=${1:-/Applications/SealedOff.app}
engine="$app/Contents/Resources/SealedOff Engine.app"
[ -d "$engine" ] || fail "there is no engine in $app"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

codesign --verify --deep --strict "$app" 2>"$work/said" || fail "the app's signature is broken: $(cat "$work/said")"
version=$(plutil -extract CFBundleShortVersionString raw "$engine/Contents/Info.plist")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "the engine names no version"
if [ -z "$list" ]; then
  for part in "$app" "$engine"; do
    codesign --verify --strict -R="anchor apple generic and certificate leaf[subject.OU] = \"$TEAM\"" "$part" 2>/dev/null ||
      fail "$part is not signed by DefoAI"
  done
  echo "ok  the app and its engine are signed by DefoAI"
  command -v gh >/dev/null || fail "this needs GitHub's command line tool: https://cli.github.com"
  list="$work/engine-files.txt"
  gh release download "v$version" --repo "$REPO" --pattern engine-files.txt --output "$list" ||
    fail "the list for version $version could not be fetched"
  # The commit that people find under the tag has to be the one that was built, in case the tag was moved since.
  commit=$(gh api "repos/$REPO/commits/v$version" --jq .sha) || fail "GitHub knows no version $version"
  [[ $commit =~ ^[0-9a-f]{40}$ ]] || fail "GitHub names no commit for version $version"
  gh attestation verify "$list" --repo "$REPO" --signer-workflow "$REPO/.github/workflows/release.yml" \
    --source-ref "refs/tags/v$version" --source-digest "$commit" --deny-self-hosted-runners >"$work/said" 2>&1 ||
    fail "GitHub has no proof that its build made this list: $(cat "$work/said")"
  echo "ok  GitHub built the engine from https://github.com/$REPO/tree/$commit"
  proved=1
  # An old engine that is genuine passes, and may have faults that are known by now.
  newest=$(gh release view --repo "$REPO" --json tagName --jq .tagName 2>/dev/null || true)
  if [ -z "$newest" ]; then echo "note: whether there is a newer version could not be checked"
  elif [ "$newest" != "v$version" ]; then echo "note: this is not the newest release, which is $newest"; fi
fi

"$here/engine-files.sh" "$engine" >"$work/found"
if ! diff "$list" "$work/found" >"$work/differs"; then
  sed -n 's/^[<>] [0-9a-f]*  /  /p' "$work/differs" | sort -u >&2
  fail "the files above are not those of the published engine"
fi
echo "ok  all $(wc -l <"$work/found" | tr -d ' ') files of the engine are the published ones"

# The path of a running program, as the Mac knows it. Only a program of this name is found: an app could start the same or
# another program under any other.
runs=
real=$(cd "$engine/Contents/MacOS" && pwd -P)/sealedoff-engine
while read -r pid path; do
  if [ "$path" != "$real" ]; then
    [ -z "${proved:-}" ] || fail "another engine is running: $path"
    # With a list of one's own this is a developer's check of one app, beside whatever else runs.
    echo "note: another engine is running: $path"; continue
  fi
  codesign --verify "+$pid" 2>/dev/null || fail "the running engine was changed"
  echo "ok  the running engine is this one"; runs=1
done < <(ps -axo pid=,comm= | grep '/sealedoff-engine$' || true)
[ -n "$runs" ] || echo "note: no engine is running, so only the files were checked"
if [ -n "${proved:-}" ]; then echo "The engine of SealedOff $version is the public one."
else echo "The engine of SealedOff $version matches the list. Who made the list was not checked."; fi
