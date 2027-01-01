#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Runs the whole gate: every check that has to pass before a commit.
#
# It runs on a developer's Mac, because most of it needs macOS and the full run needs real virtual machines. It shows
# nothing on the screen, so the Mac can be used meanwhile.
#
#   scripts/ci.sh            everything; takes many minutes
#   scripts/ci.sh --quick    without anything that needs a real virtual machine
#   scripts/ci.sh --part lint|tests|rest    one part of --quick alone, so that three Macs can share it
#
# How it works:
# 1. The crates are downloaded.
# 2. Two lanes run at the same time: `workspace` (the Rust crates) and `rest` (the words, the licences and the
#    documents).
# 3. A lane that passed prints the names of its steps and how many tests ran. One that failed prints everything.
# 4. In a full run the tests inside a virtual machine and the Space files follow, one after another.
# 5. The last line says that all passed, and names what was not run.
#
# Where it fits:
# - Run by hand before a commit, and with --quick by .github/workflows/check.yml for a pull request.
# - docs/development.md says what the parts need and how to run one alone.
set -euo pipefail
cd "$(dirname "$0")/.."
# Prints the name of the step that begins.
step() { printf '\n== %s\n' "$*"; }
# The folder for the output and the exit code of each lane.
lanes=$(mktemp -d); trap 'rm -rf "$lanes"' EXIT
# Runs the function $2 in the background as the lane $1.
lane() { local name=$1; shift; { ( set -euo pipefail; "$@" ) >"$lanes/$name.log" 2>&1; echo $? >"$lanes/$name.rc"; } & }
# Waits for all lanes, prints the output of those named, and ends the run if one of them failed.
ends() {
  wait; local bad=0 name
  for name in "$@"; do
    if [ "$(cat "$lanes/$name.rc" 2>/dev/null)" = 0 ]; then grep -a '^== \|^test result: \|^ℹ \(pass\|fail\)' "$lanes/$name.log" || true
    else bad=1; cat "$lanes/$name.log"; echo "== FAILED in: $name"; fi
  done
  [ "$bad" = 0 ] || exit 1
}

# What the compiler says of our Rust crates, on the Mac and as they are built for Linux.
lint() {
  step "Format"
  cargo fmt --all --check

  step "Lint"
  cargo clippy --workspace --all-targets --locked -- -D warnings

  step "The development log, on"
  cargo clippy --workspace --all-targets --locked --features sealedoff-cli/dev-log -- -D warnings

  step "Guest binaries build and lint for the Linux guest"
  cargo clippy -p sealedoff-guest-compositor -p sealedoff-guest-agent -p sealedoff-guest-check -p sealedoff-guest-files --all-targets --target aarch64-unknown-linux-musl --locked -- -D warnings
  # The image for the journeys has the agent with this feature, so it is checked with it too.
  cargo clippy -p sealedoff-guest-agent --features sealedoff-guest-agent/checks --target aarch64-unknown-linux-musl --locked -- -D warnings

  step "Portable crates build for Linux"
  for t in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
    cargo clippy -p sealedoff-protocol -p sealedoff-storage -p sealedoff-policy -p sealedoff-git-gate -p sealedoff-hypervisor -p sealedoff-engine -p sealedoff-keyring -p sealedoff-firewall -p sealedoff-netbroker -p sealedoff-net-keeper -p sealedoff-image -p sealedoff-window-core -p sealedoff-devlog -p sealedoff-sound -p sealedoff-words -p sealedoff-spacefile -p sealedoff-tool -p sealedoff-control \
      --all-targets --target "$t" --locked -- -D warnings
  done

  step "Portable crates use no platform API"
  # Only the crates that build on every platform are looked at. The platform crates (hv-*, platform-*) and the CLI are
  # where platform APIs belong.
  shared="crates/protocol crates/storage crates/policy crates/git-gate crates/hypervisor crates/engine crates/keyring crates/firewall crates/netbroker crates/net-keeper crates/image crates/window-core crates/devlog crates/sound crates/words crates/spacefile crates/tool crates/control"
  if grep -nE '^(objc2|block2|dispatch2|core-foundation|windows|windows-sys|cocoa)[-a-z]* *=' $(printf '%s/Cargo.toml ' $shared); then
    echo "a shared crate depends on a platform API; put it behind a trait in a platform crate"; exit 1
  fi
}

# The tests of our Rust crates.
tests() {
  step "Test"
  cargo test --workspace --locked

  step "The microphone's own app"
  scripts/listen-test.sh

  step "Space files: the kept set of bad files, and each refused by a real engine"
  cargo test -p sealedoff-spacefile --features breaks --locked
  proof=$(mktemp -d /tmp/sof-proof.XXXXXX)
  cargo run -q --locked -p sealedoff-cli -- --state "$proof" terms agree >/dev/null
  cargo run -q --locked -p sealedoff-cli -- --state "$proof" file proof | tail -1
  rm -rf "$proof"

  step "The development log's own tests"
  cargo test -p sealedoff-devlog --features on --locked
}

# The lane for our Rust crates. The two parts wait for the same build folder, so on one Mac they follow one another.
workspace() { lint; tests; }

# The lane for everything that is quick and needs no Rust build of its own.
rest() {
  step "Every word has its line, in every language"
  node --test scripts/words/*.test.mjs
  node scripts/words-check.mjs
  node scripts/plurals-expected.mjs --check
  node scripts/release-languages.mjs

  step "Alpine's files are the pinned ones, or no image is built"
  scripts/alpine-inputs-test.sh

  step "The source kept for a release is for these Alpine files"
  scripts/alpine-sources-kept.sh check

  step "Third-party notices match what SealedOff is built from"
  python3 -I scripts/third-party-notices.py --check

  step "Every dependency's licence allows a GPL-3.0 program"
  python3 -I scripts/licence-check.py

  step "No dependency has a known fault without a reason in deny.toml"
  if command -v cargo-deny >/dev/null; then scripts/advisories.sh; else echo "not checked: no cargo-deny"; fi

  step "No comment gives an issue number for its reason"
  if git grep -nIP '^(?!.*(style=|&#|\|#39)).*(?<![&\w"#])#\d{1,4}(?!\w)' -- crates scripts .github ':!scripts/licences' ':!scripts/ci.sh'; then
    echo "say the reason itself in the lines above"; exit 1
  fi

  step "One door: every other way into or out of the app is kept with its reason"
  python3 -I scripts/one-door.py

  step "No link or path, in a document or a comment, to a file that does not exist"
  python3 -I scripts/check-doc-links.py

  step "Every source file says whose it is and what it is for, and cites nothing internal"
  python3 -I scripts/source-headers.py
  if git grep -nIP '(?i)\bdecisions? 0\d{3}\b|\(00[0-7]\d(, 00[0-7]\d)*\)|docs/(decisions|stories)' -- . ':!*.lock' ':!scripts/ci.sh'; then
    echo "give the reason itself in the lines above; the record is not in this repository"; exit 1
  fi

  step "The check of an installed app accepts the published engine, and no other"
  scripts/verify-app-test.sh

  step "A script that uses scripts/lib.sh loads it"
  scripts/check-lib-used.sh
}

# Download the crates before the lanes begin: the check of the licences reads them without the network.
step "Every crate is here"
cargo fetch --locked --quiet

if [ "${1:-}" = "--part" ]; then
  case "${2:-}" in lint | tests | rest) "$2"; printf '\ngreen: the part %s, and nothing else\n' "$2"; exit 0 ;; esac
  echo "ci: the parts are lint, tests and rest" >&2; exit 1
fi
lane workspace workspace
lane rest rest
ends workspace rest

# What needs a virtual machine. The Space files need a Space image and are left out without one.
if [ "${1:-}" != "--quick" ]; then
  step "The guest's own tests, as root in a VM (no window)"
  scripts/guest-tests.sh

  step "Space files, on real VMs (no window)"
  if [ -f .cache/guest/space/manifest.json ]; then
    scripts/space-files-test.sh
    step "A home that grows, on real VMs (no window)"
    scripts/home-test.sh
    step "A project from the Mac, on a real VM (no window)"
    scripts/project-test.sh
    step "A clone of a Space, on real VMs (no window)"
    scripts/clone-test.sh
  else
    skipped="the Space files, the home, the project and the clone did not run: no Space image (scripts/build-space-image.sh --checks)"
  fi
fi

# Say what was not checked, so that a green run does not claim too much.
if [ "${1:-}" = "--quick" ]; then skipped="--quick runs nothing on real VMs"; fi
command -v cargo-deny >/dev/null || skipped="${skipped:+$skipped; }no dependency was checked for known faults (cargo install --locked cargo-deny)"
if [ -n "${skipped:-}" ]; then printf '\ngreen, but %s\n' "$skipped"; else printf '\nall green\n'; fi
