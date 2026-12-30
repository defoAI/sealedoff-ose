#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Runs the tests of the programs inside a Space where they belong: as root, on a Space's own kernel, in a virtual
# machine.
#
# `cargo test` on the Mac leaves out everything that only works on Linux, such as the agent handling the user's
# processes (user_tests.rs, which tries what an app could try against an agent that is root), and the compositor with an
# app that types into it. The machine here has no window and no network, and nothing of any Space is in it.
#
#   scripts/guest-tests.sh [part of a test's name]    all tests, or only those whose name contains this
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# Takes about 20 seconds once everything is built. Needs what scripts/build-space-image.sh needs, but not the image.
#
# How it works:
# 1. The test programs of the guest crates are built for Linux.
# 2. They are packed with Alpine's minirootfs, some kernel modules and two small scripts into the first filesystem.
# 3. scripts/guest-tests-vm.py starts a machine with it and an empty home, and reads the results from its console.
# 4. The run fails if a test failed, if fewer tests ran than a program has, if a program is missing, or if the machine
#    ends early, prints nothing for a minute or takes longer than four minutes. Its console is printed then.
#
# Where it fits: run by scripts/ci.sh in a full run.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
. scripts/alpine-inputs.sh
# Prints why the tests cannot run, and ends the script.
stop() { echo "guest-tests: $*" >&2; exit 1; }
E2FS="$(brew --prefix e2fsprogs 2>/dev/null)/sbin"
[ -x "$E2FS/mke2fs" ] || stop "needs e2fsprogs (brew install e2fsprogs)"
# The crates whose tests run here.
CRATES="sealedoff-guest-agent sealedoff-guest-compositor sealedoff-guest-files sealedoff-guest-check"
# The modules the kernel needs for the disks, in the order in which they are loaded.
MODULES="drivers/block/virtio_blk.ko lib/crc/crc16.ko fs/mbcache.ko fs/jbd2/jbd2.ko fs/ext4/ext4.ko"

# Alpine's files, the tool that packs a filesystem, and the VM process.
scripts/build-guest-kernel.sh >/dev/null
minirootfs=".cache/$(alpine_path scripts/alpine-inputs.sha256 'alpine/alpine-minirootfs-*')"
kver=$(ls .cache/alpine/mods/modules)
cargo build -q --locked -p sealedoff-image
# This is a debug build, because a release build writes no console log.
cargo build -q --locked -p sealedoff-hv-apple --bin sealedoff-vmm

# The folder that becomes the machine's first filesystem.
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/so-guest.XXXXXX"); trap 'rm -rf "$work"' EXIT
root=$work/root
mkdir -p "$root/tests" "$root/modules"
tar -xzf "$minirootfs" -C "$root"

# Build the test programs. Cargo prints a line of JSON for each, from which their paths are taken.
packages=(); for c in $CRATES; do packages+=(-p "$c"); done
cargo test --no-run --locked --target aarch64-unknown-linux-musl "${packages[@]}" --message-format=json-render-diagnostics > "$work/built.json"
python3 -I - "$work/built.json" "$root/tests" <<'PY'
import json, os, shutil, sys
built, to = sys.argv[1:]
for line in open(built):
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["profile"]["test"]:
        name = m["target"]["name"]
        if os.path.exists(f"{to}/{name}"):
            sys.exit(f"guest-tests: two test programs are called {name}")
        shutil.copy(m["executable"], f"{to}/{name}")
PY

# The modules, the keymaps for the compositor, and the name of the tests that were asked for.
for m in $MODULES; do echo "modules/$kver/kernel/$m"; done |
  xargs unsquashfs -q -f -d "$work/mods" .cache/alpine/modloop-virt >/dev/null
for m in $MODULES; do cp "$work/mods/modules/$kver/kernel/$m" "$root/modules/"; done
mkdir -p "$root/usr/share/X11"
cp -R .cache/alpine-pkgs/xkeyboard-config/usr/share/X11/xkb "$root/usr/share/X11/xkb"
# The tests of Files read their fonts from the path at which they were built.
mkdir -p "$root$PWD/crates/guest-files"
cp -R crates/guest-files/tests "$root$PWD/crates/guest-files/tests"
printf '%s' "${1:-}" > "$root/tests.only"

cat > "$root/init" <<'INIT'
#!/bin/sh
# What the agent's own start does before the home is opened (crates/guest-agent/src/init.rs): the system
# is put over this first filesystem and entered, though here it is the same one. The home is opened by
# the tests, with the agent's own code.
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
exec </dev/null >/dev/hvc0 2>&1
for m in virtio_blk crc16 mbcache jbd2 ext4; do insmod /modules/$m.ko; done
mkdir /newroot
mount --bind / /newroot
for d in dev proc sys; do mount --move /$d /newroot/$d; done
cd /newroot
mount --move . /
exec chroot . /tests.sh
INIT
cat > "$root/tests.sh" <<'TESTS'
#!/bin/sh
cd /
for d in /run /tmp /dev/shm; do mkdir -p $d; mount -t tmpfs -o mode=1777 tmpfs $d; done
mount -t cgroup2 cgroup2 /sys/fs/cgroup
# Packing on the Mac did not keep the owner and the mode of this file, which a test needs.
chown root:shadow /etc/shadow
chmod 640 /etc/shadow
ip link set lo up
echo "guest-tests: kernel $(uname -r), uid $(id -u)"
only=$(cat /tests.only)
# The tests that change the system only run with this variable.
export SEALEDOFF_GUEST_TESTS=1
# Run each program, and print how many tests it has and how many passed, were ignored, and with which exit code.
# scripts/guest-tests-vm.py reads that line.
for t in /tests/*; do
  name=${t##*/}
  listed=$($t --list $only | grep -c ': test$')
  { $t $only; echo $? > /run/code; } 2>&1 | tee /run/said
  passed=$(sed -n 's/^.*test result: .* \([0-9]*\) passed; .*/\1/p' /run/said)
  ignored=$(sed -n 's/^.*test result: .* \([0-9]*\) ignored; .*/\1/p' /run/said)
  echo "guest-tests: ran $name listed=$listed passed=${passed:-0} ignored=${ignored:-0} code=$(cat /run/code)"
done
echo "guest-tests: end"
poweroff -f
TESTS
chmod 755 "$root/init" "$root/tests.sh"
target/debug/sealedoff-image pack "$root" "$work/initramfs.cpio"

# Make the empty home, sign the VM process, and run the machine.
# Its disk is twice as large, so that it has to grow, as the home of a Space from an older version.
"$E2FS/mke2fs" -q -t ext4 -E root_owner=0:0 "$work/home.img" 2G
truncate -s 4G "$work/home.img"
cp target/debug/sealedoff-vmm "$work/sealedoff-vmm"
quietly codesign --force --sign - --options runtime --entitlements crates/cli/sealedoff.entitlements "$work/sealedoff-vmm"
python3 -I scripts/guest-tests-vm.py "$work" "$PWD/.cache/guest/Image" "$(ls "$root/tests" | wc -l)"
