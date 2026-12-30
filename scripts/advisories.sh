#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Checks that no dependency has a known security fault, is no longer maintained or was withdrawn.
#
# An exception has to be named with its reason in deny.toml. The list of known faults is fetched again when the one on
# this Mac is older than a day. Without the network the older list is used, and a line says so.
#
#   scripts/advisories.sh    needs cargo-deny (cargo install --locked cargo-deny)
#
# Where it fits: run by scripts/ci.sh in its lane `rest`, if cargo-deny is installed.
set -euo pipefail
cd "$(dirname "$0")/.."
# Fetch the list, unless its folder was changed within the last day.
kept="${CARGO_HOME:-$HOME/.cargo}/advisory-dbs"
if [ -z "$(find "$kept" -maxdepth 0 -mtime -1 2>/dev/null)" ]; then
  if cargo deny --config "$PWD/deny.toml" fetch db >/dev/null 2>&1; then touch "$kept"
  elif [ -d "$kept" ]; then echo "advisories: the list could not be fetched: checked against the one kept here"
  else echo "advisories: the list could not be fetched, and none is kept here" >&2; exit 1; fi
fi
# Checks one workspace. An exception that this workspace does not need is no error, because the other one may need it.
look() {
  cargo deny --offline --locked --config "$PWD/deny.toml" --all-features "$@" \
    check --allow advisory-not-detected advisories
}
look --manifest-path Cargo.toml
