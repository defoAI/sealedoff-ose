# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# shellcheck shell=bash

# Downloads the files that the Space image takes from Alpine Linux, and checks each by its hash.
#
# The table scripts/alpine-inputs.sha256 pins every file: its SHA-256, its path in the cache and its address. A file
# that does not match is refused, whether it was just downloaded or was there already.
#
# Where it fits:
# - Loaded with `.` by the scripts that build an image or test it, from the top folder of the repository.
# - scripts/pin-alpine.py writes the table, and scripts/alpine-inputs-keep.sh fills the place for our own copies.

# Our own copies of the pinned files, each named by its SHA-256. They are needed because Alpine removes a package from
# its servers when a newer one comes. The hash is checked wherever a file came from, so nothing depends on this address
# being trustworthy.
ALPINE_KEPT=${ALPINE_KEPT:-https://github.com/defoAI/sealedoff-ose/releases/download/alpine-inputs}

# Downloads the address $1 to the file $2, over https only. It reads nothing from standard input, which in
# `alpine_inputs` is the table.
alpine_get() {
  curl --proto '=https' --proto-redir '=https' -fsSL -o "$2" "$1" </dev/null
}

# Makes sure that every file of the table $1 is in the cache $2 and is the pinned one. Fails at the first that is not.
#
# A file that is missing is downloaded from Alpine, or else from our own copies.
alpine_inputs() {
  local table=$1 cache=$2 sha path url got
  while read -r sha path url; do
    case "$sha" in ''|'#'*) continue ;; esac
    if [ ! -f "$cache/$path" ]; then
      mkdir -p "$(dirname "$cache/$path")"
      alpine_get "$url" "$cache/$path.part" || alpine_get "$ALPINE_KEPT/$sha" "$cache/$path.part" || {
        rm -f "$cache/$path.part"
        echo "alpine-inputs: cannot fetch $url, nor the copy at $ALPINE_KEPT/$sha." >&2
        echo "  If the network is fine, Alpine has replaced this package with a newer one. Write the table again" >&2
        echo "  (scripts/pin-alpine.py says how), read what changed in it, and build again." >&2
        return 1
      }
      got=$(shasum -a 256 "$cache/$path.part") || return 1
      [ "${got%% *}" = "$sha" ] ||
        { rm -f "$cache/$path.part"; echo "alpine-inputs: $url is not the file pinned in $table (${got%% *})" >&2; return 1; }
      mv "$cache/$path.part" "$cache/$path"
    else
      got=$(shasum -a 256 "$cache/$path") || return 1
      [ "${got%% *}" = "$sha" ] ||
        { echo "alpine-inputs: $cache/$path is not the file pinned in $table (${got%% *}); delete it to fetch it again" >&2; return 1; }
    fi
  done < "$table"
}

# Prints the one path in the table $1 that matches the shell pattern $2. Fails if there is none or more than one.
alpine_path() {
  local sha path url found=
  while read -r sha path url; do
    # shellcheck disable=SC2254
    case "$path" in $2) [ -z "$found" ] || { echo "alpine-inputs: $2 is there twice" >&2; return 1; }; found=$path ;; esac
  done < <(grep -v '^#' "$1")
  [ -n "$found" ] || { echo "alpine-inputs: no $2 in $1" >&2; return 1; }
  echo "$found"
}
