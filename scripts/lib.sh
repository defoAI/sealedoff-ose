# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# shellcheck shell=bash

# Holds the functions that several scripts share.
#
# A script loads this file with `. scripts/lib.sh`, after it has changed to the top folder of the repository.
#
# Where it fits: scripts/check-lib-used.sh makes sure that every script which uses one of these functions loads the
# file.

# Prints the version of SealedOff. It is written only in the workspace's Cargo.toml.
app_version() {
  local v
  v=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
  [ -n "$v" ] || { echo "no version in Cargo.toml" >&2; return 1; }
  echo "$v"
}

# `bundle_id` prints the identifier with which the identifiers of the helper apps begin, and `release_bundle_id` that of
# the app itself.
#
# The Mac stores settings and permissions by the identifier. So only scripts/engine-app.sh uses the real one, and every
# other build has one of its own.
bundle_id() { echo "${SEALEDOFF_BUNDLE_ID:-com.defoai.sealedoff.dev}"; }
release_bundle_id() { echo com.defoai.sealedoff; }
# The identifier of the engine itself. crates/api has the same.
engine_bundle_id() { echo com.defoai.sealedoff.engine; }

# Runs a command and prints its output only if it fails.
quietly() {
  local said
  said=$("$@" 2>&1) || { printf '%s\n' "$said" >&2; return 1; }
}

# Starts the cache for Alpine's packages (scripts/dev-mirror.py) and exports its port as SEALEDOFF_MIRROR.
#
# If the variable is already set, it is kept. `off` means that packages come from Alpine itself, and is also used when
# the cache does not start.
ensure_mirror() {
  [ -n "${SEALEDOFF_MIRROR:-}" ] || SEALEDOFF_MIRROR=$(scripts/dev-mirror.py --ensure) || SEALEDOFF_MIRROR=off
  export SEALEDOFF_MIRROR
}

# Keeps the Mac and its display awake until this script ends.
#
# A run takes many minutes without anybody at the Mac. SealedOff treats a sleeping display like a locked Mac, and would
# close what the journeys are watching.
stay_awake() { (caffeinate -d -i -s -w $$ &); }

# Checks that the folder $1 has a Space image that was built with --checks and from the sources as they are now.
need_image() {
  [ -f "$1/manifest.json" ] || { echo "$(basename "$0"): build the Space image first (scripts/build-space-image.sh --checks)" >&2; return 1; }
  if ! grep -q ' checks$' "$1/sources" 2>/dev/null; then
    echo "$(basename "$0"): the Space image in $1 is one to ship, without the check app: run scripts/build-space-image.sh --checks" >&2
    return 1
  fi
  scripts/image-sources.sh "$1"
}

# Closes the volume $1. Right after something was written to it macOS can still be reading there, and then says that it is
# busy, so this tries for a minute.
let_go() {
  local _
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12; do
    if hdiutil detach -quiet "$1"; then return 0; fi
    sleep 5
  done
  echo "$1 is still busy" >&2; return 1
}

# Puts the bundle $1 into a compressed disk image at $2, as a volume named $3, with the working files in the new folder
# $4. With a fifth word, `applications`, the volume also has a link to Applications.
#
# The two disks of the Space image are sparse files of 8 GB with about 200 MB in them. Tools that make an image as large
# as the space they use now run out of room, so the volume is made large enough and then compressed.
make_dmg() {
  local volume
  rm -rf "$4" && mkdir -p "$4" "$(dirname "$2")" && rm -f "$2"
  hdiutil create -quiet -size 24g -fs APFS -volname "$3" -type SPARSE -o "$4/rw" || return 1
  # macOS chooses the mount point; it refuses one that is chosen here.
  volume=$(hdiutil attach -nobrowse "$4/rw.sparseimage" | awk -F'\t' '/\/Volumes\//{print $NF}')
  [ -n "$volume" ] || return 1
  if ! python3 -I scripts/sparse-copy.py "$1" "$volume/$(basename "$1")" || { [ "${5:-}" = applications ] && ! ln -s /Applications "$volume/Applications"; }; then
    hdiutil detach -quiet -force "$volume"; return 1
  fi
  let_go "$volume" && hdiutil convert -quiet "$4/rw.sparseimage" -format ULFO -o "$2" && rm -rf "$4"
}
