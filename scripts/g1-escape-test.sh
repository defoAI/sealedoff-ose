#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests that a VM process that was taken over cannot reach the disk of another Space.
#
# Each Space's VM process can run as a user of its own on the Mac. An attacker who escapes from the virtual machine has
# the rights of that user, so macOS must refuse them the files and sockets of every other Space. This test makes two
# such users and tries it. It changes the accounts of this Mac, so it only runs as root, and nothing else starts it.
#
#   scripts/build-agent-image.sh && scripts/sealedoff-dev.sh --state /tmp/so list    first, as yourself
#   sudo scripts/g1-escape-test.sh
#
# How it works:
# 1. Two hidden users are made, _sealedoff_g1_a and _sealedoff_g1_b, and a Space for each.
# 2. The engine runs as root and starts both Spaces, so that each VM process runs as the user of its Space.
# 3. As the user of Space A, the test tries to open the sockets of Space B's disks and to read its encrypted key. Both
#    have to be refused.
# 4. The user of Space B has to reach those sockets, or the refusal would prove nothing.
# 5. At the end everything is stopped, and both users are deleted. The group _sealedoff is deleted if it was not there
#    before.
#
# Where it fits:
# - Run by hand, by the person whose Mac it is. scripts/ci.sh does not run it.
# - The users are made by crates/helper-apple.
set -euo pipefail
cd "$(dirname "$0")/.."
# Prints why the test cannot run, and ends it.
stop() { echo "g1-escape-test: $*" >&2; exit 1; }
[ "$(id -u)" = 0 ] || stop "run it with sudo"
bin=target/release image=.cache/guest/agent
# Check that everything is built and that no earlier run left its users behind.
for f in $bin/sealedoff-{dev,vmm,helper} $image/{Image,initramfs.cpio}; do
  [ -f "$f" ] || stop "$f is missing: build first (the top of this file says how)"
done
for s in g1-a g1-b; do
  if id "_sealedoff_${s//-/_}" >/dev/null 2>&1; then stop "_sealedoff_${s//-/_} is there already: another run, or one that did not end"; fi
done

# A folder that belongs to root, with a name nobody can guess. The users of the two Spaces can read the programs and the
# image in it, which they could not in a home folder, and nothing else.
work=$(mktemp -d /private/tmp/sealedoff-g1.XXXXXX)
chmod 711 "$work"
mkdir "$work/run"
mkdir -m 700 "$work/state"
cp $bin/sealedoff-{dev,vmm,helper} $image/{Image,initramfs.cpio} "$work/run/"
chmod -R a+rX,go-w "$work/run"
helper="$work/run/sealedoff-helper"
dev=("$work/run/sealedoff-dev" --state "$work/state" --backend apple-vmm --keys dev
  --kernel "$work/run/Image" --initramfs "$work/run/initramfs.cpio")

# Remember whether the group exists, so that `cleanup` only deletes what this run made.
engine=
had_no_group=; dscl . -read /Groups/_sealedoff >/dev/null 2>&1 || had_no_group=1
# Stops the engine and all processes of the two users, and deletes the users, the group and the folder.
cleanup() {
  if [ -n "$engine" ]; then kill "$engine" 2>/dev/null || true; wait "$engine" 2>/dev/null || true; fi
  for s in g1-a g1-b; do
    pkill -U "_sealedoff_${s//-/_}" 2>/dev/null || true
    user="_sealedoff_${s//-/_}"
    dscl . -read "/Users/$user" >/dev/null 2>&1 || continue
    "$helper" delete-user "$s" --apply >/dev/null 2>&1 ||
      echo "g1-escape-test: $user is still there: sudo dscl . -delete /Users/$user" >&2
  done
  if [ -n "$had_no_group" ]; then dscl . -delete /Groups/_sealedoff >/dev/null 2>&1 || true; fi
  rm -rf "$work"
}
trap cleanup EXIT

# Make the users and their Spaces.
"${dev[@]}" terms agree >/dev/null
for s in g1-a g1-b; do
  "$helper" create-user "$s" --apply
  # The engine closes its state folder to all other users, but each VM process has to find that folder when it starts (a
  # debug build also writes its console log there). This lets the user pass through the folder and no more. What is
  # inside is still protected by its own permissions, and those are what is tested.
  chmod +a "user:_sealedoff_${s//-/_} allow search" "$work/state"
done
for s in g1-a g1-b; do "${dev[@]}" create other "$s" >/dev/null; done
# One engine runs both Spaces, as in the app: `guard` starts every Space and waits.
"${dev[@]}" guard > "$work/engine.log" 2>&1 &
engine=$!
sockets=
for _ in $(seq 60); do
  kill -0 "$engine" 2>/dev/null || { cat "$work/engine.log" >&2; stop "the engine ended"; }
  if grep -q '^guarding 2 Spaces' "$work/engine.log"; then
    # The sockets are named after a hash of the state folder, so they cannot be those of another engine that runs as
    # root.
    tag=$(printf %s "$work/state" | shasum -a 256 | cut -c1-12)
    sockets=$(ls "/tmp/sealedoff-0/$tag-g1-b."*.nbd)
    break
  fi
  sleep 1
done
[ -n "$sockets" ] || { cat "$work/engine.log" >&2; stop "the Spaces did not start within a minute"; }

# Runs a command as another user.
as() { local user=$1; shift; sudo -n -u "$user" "$@"; }
failed=0
# Print the result of one check; `bad` also makes the whole test fail.
ok() { echo "ok: $*"; }
bad() { echo "FAIL: $*"; failed=1; }

# Whoever may write to a socket can open it.
for socket in $sockets; do
  echo "== Space B's socket: $(stat -f '%Su %Sp %N' "$socket")"
  if as _sealedoff_g1_b test -w "$socket"; then ok "Space B's user can reach it"
  else bad "Space B's own user cannot reach it, so this test shows nothing"; fi
  if as _sealedoff_g1_a test -w "$socket"; then bad "Space A's user may open it"
  else ok "Space A's user may not open it"; fi
  # Also try to connect. The answer has to be the refusal itself, and not that nobody listens on the socket.
  said=$(as _sealedoff_g1_a /usr/bin/perl -MSocket -e 'socket(my $s, PF_UNIX, SOCK_STREAM, 0) or die;
    print connect($s, sockaddr_un($ARGV[0])) ? "opened" : $!' "$socket" 2>&1) || true
  if [ "$said" = "Permission denied" ]; then ok "Space A's user was refused when it tried"
  else bad "Space A's user tried, and got: $said"; fi
done
# Space B's encrypted key: first make sure that it exists, then try to read it.
key="$work/state/keys/g1-b.wrapped"
[ -s "$key" ] || bad "Space B has no wrapped key at $key, so this test shows nothing"
if as _sealedoff_g1_a cat "$key" >/dev/null 2>&1; then bad "Space A's user read Space B's wrapped key"
else ok "Space A's user cannot read Space B's wrapped key"; fi

[ "$failed" = 0 ] || { echo "the escape test: FAILED"; exit 1; }
echo "the escape test: PASSED"
