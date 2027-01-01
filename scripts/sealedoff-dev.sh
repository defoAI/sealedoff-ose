#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Builds and signs the developer's command line tool, and runs it with the arguments given.
#
# The tool, `sealedoff-dev`, does with Spaces what the app does. The programs that the app starts beside itself are
# built and signed here too. With I=.cache/guest/space, which
# scripts/build-space-image.sh --checks makes, a command on a real virtual machine is:
#
#   scripts/sealedoff-dev.sh --state /tmp/so --backend apple-vmm --kernel $I/Image \
#     --initramfs $I/initramfs.cpio --base $I/base.img --image-key .cache/keys/image.pub start work
#
#   SEALEDOFF_MIRROR=off    packages come from Alpine itself, not through the cache on this Mac
#
# Where it fits:
# - Run by hand, and by scripts/space-files-test.sh.
# - The tool is crates/cli. Its commands are in docs/development.md, under "The dev CLI".
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
# This is a release build, because a debug build is far too slow at hashing and encrypting disks of several gigabytes.
# It has the development log, which goes to .cache/logs/cli.log.
cargo build -q --release --locked --features sealedoff-cli/dev-log -p sealedoff-cli -p sealedoff-hv-apple -p sealedoff-helper-apple -p sealedoff-platform-macos -p sealedoff-sound-macos -p sealedoff-net-macos
for bin in sealedoff-dev sealedoff-vmm; do
  # Sign with the hardened runtime, which allows no injected libraries and no unsigned code, and with the right to start
  # virtual machines.
  quietly codesign --force --sign - --options runtime --entitlements crates/cli/sealedoff.entitlements "target/release/$bin"
done
# The program that plays the sound of a Space has no entitlement.
quietly codesign --force --sign - --options runtime target/release/sealedoff-play
# The program that carries a Space's network has none either.
quietly codesign --force --sign - --options runtime target/release/sealedoff-net
# The program for the windows of an app, in a bundle of its own.
quietly scripts/window-app.sh target/release/sealedoff-window target/release -
# The app that opens the microphone. In development it accepts any program as its owner.
cargo build -q --release --locked -p sealedoff-listen-macos --features any-owner
quietly scripts/listen-app.sh target/release/sealedoff-listen target/release -
ensure_mirror
exec target/release/sealedoff-dev "$@"
