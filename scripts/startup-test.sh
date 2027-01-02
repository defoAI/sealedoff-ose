#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests a Space's start-up script with a real virtual machine: that it is root, that the Space's programs are not, and
# what holds when it fails, hangs or is off.
#
#   scripts/startup-test.sh    all of it; about a minute, and needs no network
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. A Space on the empty template gets a small start-up folder, made here, and a name of its own.
# 2. `startup <space> try` starts the Space, runs the folder's `run` as root and then its `check` as the ordinary user.
#    Each of the two says what it found and ends with an error if something is not as it has to be.
# 3. A clone of the Space is tried too. Then the same is done with a script that fails, with one that hangs and leaves a program behind, and with the script
#    off.
#
# 4. The script comes in a Space file, goes into a saved one, and comes in two files that break the format.
#
# The folder is left for the system to tidy, and the last line names it. The Spaces in it are deleted.
#
# Where it fits:
# - Run by hand, and worth running after a change to crates/guest-agent/src/startup.rs or crates/engine/src/startup.rs.
# - Needs the image of scripts/build-space-image.sh, built after the last change to the agent.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/sou.XXXXXX")
args=(--state "$work/state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub)
# The first command builds and signs the programs, and the others start them as they are.
scripts/sealedoff-dev.sh "${args[@]}" terms agree >/dev/null 2>>"$work/log"
dev() { target/release/sealedoff-dev "${args[@]}" "$@" 2>>"$work/log"; }
said() { printf '  %s\n' "$1"; }
fails() { echo "startup-test: $1 (in $work)"; cat "$work/said" 2>/dev/null; tail -25 "$work/log"; exit 1; }
# Makes the start-up folder $1 with the script on standard input as its `run`.
folder() { rm -rf "$work/$1"; mkdir "$work/$1"; cat > "$work/$1/run"; chmod 755 "$work/$1/run"; }
# Gives the Space the folder $1 and lets it run.
takes() {
  dev startup work set "$work/$1" --names files.startup.test >/dev/null || fails "the folder $1 was not taken"
  dev startup work allow >/dev/null || fails "the script could not be let run"
}

dev create coding Work >/dev/null
dev space-template work empty >/dev/null

folder good <<'IN'
#!/bin/sh
set -eu
[ "$(id -u)" = 0 ] || { echo "the script is not root"; exit 1; }
[ "$(cat /proc/sys/kernel/modules_disabled)" = 1 ] || { echo "the kernel still takes parts"; exit 1; }
[ ! -e /etc/startup-was-here ] || { echo "the system is not new"; exit 1; }
case "$HOME" in /root*|/home/*) echo "the script was given the user's home"; exit 1 ;; esac
echo "127.0.0.1 files.startup.test" >> /etc/hosts
echo ready > /etc/startup-was-here
# Something it leaves running, as a server would be.
(setsid sh -c 'while :; do sleep 1; done' >/dev/null 2>&1 &)
sleep 1
echo "set up as root"
IN
cat > "$work/good/check" <<'IN'
#!/bin/sh
set -eu
[ "$(id -u)" != 0 ] || { echo "the check is root"; exit 1; }
[ -e /etc/startup-was-here ] || { echo "the script did not run before the check"; exit 1; }
grep -q files.startup.test /etc/hosts || { echo "the name is not in hosts"; exit 1; }
if touch /etc/sealedoff/startup/run 2>/dev/null; then echo "a program of the Space can change the script"; exit 1; fi
if echo x 2>/dev/null >> /etc/hosts; then echo "a program of the Space can write hosts"; exit 1; fi
# Asked of the Mac and not of hosts: the name is the Space's own, so the Mac knows none of that name.
if nslookup files.startup.test >/dev/null 2>&1; then echo "the Mac looked the Space's own name up"; exit 1; fi
echo "checked as the user"
IN
chmod 755 "$work/good/check"
takes good
dev startup work try >"$work/said" || fails "the script or its check did not end well"
grep -q "script: ended well" "$work/said" && grep -q "check: ended well" "$work/said" || fails "try does not say that both ended well"
dev startup work log script | grep -q "set up as root" || fails "the log has not what the script printed"
said "as root before the apps, checked as the user, and the log has it"
# A second start: the script's own test for a new system runs again.
dev startup work try --no-check >"$work/said" || fails "the system was not new at the second start"
said "the system is new at every start"
# A clone has the script and runs it, also after the other Space's script is gone.
dev clone work "Copy" --apps-only >/dev/null || fails "the Space was not cloned"
dev startup copy try >"$work/said" || fails "the clone did not run the script it was cloned with"
grep -q "check: ended well" "$work/said" || fails "the clone's check did not end well"
dev delete copy >/dev/null
said "a clone starts set up in the same way"

folder fails <<'IN'
#!/bin/sh
echo "about to fail"
exit 3
IN
dev startup work set "$work/fails" >/dev/null
if dev startup work try >"$work/said"; then fails "a script that was not allowed ran"; fi
said "another folder is off until it is allowed"
takes fails
if dev startup work try >"$work/said"; then fails "a failing script counted as well"; fi
grep -q "ended with 3" "$work/said" || fails "try does not say how the script ended"
if dev startup work log script >"$work/said"; then fails "the log of a failed run ends with 0"; fi
grep -q "about to fail" "$work/said" || fails "the log has not what the failing script printed"
said "a script that fails says so, with what it printed"

folder hangs <<'IN'
#!/bin/sh
echo "hanging"
(setsid sleep 600 &)
sleep 600
IN
takes hangs
began=$SECONDS
if dev startup work try --within 3 --json >"$work/said"; then fails "a script that hangs counted as well"; fi
grep -q '"state":"timedOut"' "$work/said" || fails "a script that hangs is not said to have taken too long"
[ $((SECONDS - began)) -lt 40 ] || fails "a script that hangs held the Space for $((SECONDS - began)) s"
said "a script that hangs is ended with what it started"

dev startup work off >/dev/null
if dev startup work try >"$work/said"; then fails "a script that is off ran"; fi
if dev try work files.startup.test 443 >"$work/said"; then fails "its own name goes to the internet while the script is off"; fi
dev startup work remove >/dev/null
dev try work files.startup.test 443 >"$work/said" || fails "the name is still kept after the script was taken out"
said "off runs nothing and keeps the name; taken out, the name is the internet's again"

dev delete work >/dev/null

# The same script in a Space file, made with the maker's tool as anybody makes one.
cargo build -q --release --locked -p sealedoff-tool
maker=target/release/sealedoff
"$maker" new "$work/site" --id test.sealedoff.site --name Site >/dev/null
sed -i '' -e 's/"browser"/"empty"/' -e 's/internet    = "any" /internet    = "none"/' "$work/site/space.toml"
cp -R "$work/good" "$work/site/startup"
echo files.startup.test > "$work/site/startup/names"
"$maker" pack "$work/site" -o "$work/site.sealedoff" >/dev/null || fails "the maker's tool did not pack the script"
dev file add "$work/site.sealedoff" >"$work/said" || fails "the Space file was not added"
if dev startup site try >"$work/said"; then fails "a script from a Space file ran without a yes"; fi
if dev try site files.startup.test 443 >"$work/said"; then fails "its name goes to the internet"; fi
dev startup site allow >/dev/null
dev startup site try >"$work/said" || fails "the script from the Space file, or its check, did not end well"
grep -q "check: ended well" "$work/said" || fails "the check from the Space file did not end well"
said "a Space file brings it: off until a yes, unpacked in its Space, run and checked"
# Saved and added again it is the same script, and off again.
dev file save site "$work/again.sealedoff" >/dev/null || fails "the Space was not saved"
dev delete site >/dev/null
dev file add "$work/again.sealedoff" >/dev/null || fails "the saved file was not added"
if dev startup site try >"$work/said"; then fails "a saved Space file brought its yes along"; fi
dev startup site allow >/dev/null
dev startup site try --no-check >"$work/said" || fails "the script of a saved Space did not run"
dev delete site >/dev/null
said "a saved Space takes it along, and its yes stays behind"
# A part that no tool would write: a link in place of the script. Nothing runs, and the log says why.
dev file break "$work/broken" >/dev/null
for bad in startup-packed-link startup-packed-climbs-out; do
  dev file add "$work/broken/$bad.sealedoff" >/dev/null || fails "$bad: only its Space can know that it is bad"
  dev startup fixture allow >/dev/null
  if dev startup fixture try >"$work/said"; then fails "$bad ran"; fi
  grep -q "could not be started" "$work/said" || fails "$bad is not said to have not started"
  if dev startup fixture log script >"$work/said"; then fails "the log of $bad ends with 0"; fi
  grep -q "SF-40" "$work/said" || fails "$bad: the log has no code"
  dev delete fixture >/dev/null
done
said "a script part that breaks the format runs nothing, and the log says which rule"
echo "startup-test: all well ($work)"
