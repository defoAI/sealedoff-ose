#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Feeds rubbish to everything that reads what a stranger can send, and learns from what the code did with it.
#
# What comes from inside a Space, from a website, from a stranger's file or from the app around the engine is read by the
# engine, which holds the keys. Each target in fuzz/fuzz_targets/ is one such reader. A reader that panics, reads past its
# input, takes too much memory or hangs is a finding.
#
#   scripts/fuzz.sh [seconds] [target ...]    all targets, 60 seconds each, some at a time
#
# How it works:
# 1. The targets are built with the address sanitizer. That needs the nightly compiler and `cargo install cargo-fuzz`.
# 2. Each runs for the given time. What it found interesting stays in fuzz/corpus/ (not in git), so that the next run
#    goes on from there.
# 3. An input that broke a reader is kept in fuzz/artifacts/ and named. The script then fails.
#
# Where it fits: run by hand, before a release and after a change to one of these readers. No target reaches the network
# or writes a file outside fuzz/.
set -euo pipefail
cd "$(dirname "$0")/.."
seconds=${1:-60}; shift || true
[[ $seconds =~ ^[0-9]+$ ]] || { echo "usage: scripts/fuzz.sh [seconds] [target ...]" >&2; exit 2; }
targets=("$@")
[ $# -gt 0 ] || for f in fuzz/fuzz_targets/*.rs; do f=${f##*/}; targets+=("${f%.rs}"); done
cargo +nightly fuzz build >/dev/null 2>&1 || { cargo +nightly fuzz build; exit 1; }
# Leave half of the processors for whoever uses the Mac.
at_once=$(( $(getconf _NPROCESSORS_ONLN) / 2 ))
logs=$(mktemp -d); trap 'rm -rf "$logs"' EXIT
# Runs one target. Its exit code goes into a file, because xargs would end all others at the first failure.
one() {
  local t=$1 code=0
  cargo +nightly fuzz run "$t" -- -max_total_time="$2" -timeout=10 -rss_limit_mb=2048 -max_len=65536 \
    -print_final_stats=1 >"$3/$t" 2>&1 || code=$?
  echo "$code" >"$3/$t.code"
}
export -f one
printf '%s\n' "${targets[@]}" | xargs -P "$(( at_once > 0 ? at_once : 1 ))" -I{} bash -c 'one "$@"' _ {} "$seconds" "$logs"
bad=0
for t in "${targets[@]}"; do
  runs=$(sed -n 's/^stat::number_of_executed_units: *//p' "$logs/$t")
  if [ "$(cat "$logs/$t.code")" = 0 ]; then echo "ok    $t: ${runs:-?} inputs"
  else bad=1; echo "FOUND $t:"; grep -E "panicked at|ERROR: |SUMMARY|Test unit written|^error" -A1 "$logs/$t" | head -12; fi
done
exit "$bad"
