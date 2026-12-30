#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Builds the minimal image: the agent, the compositor and the keymaps, without a disk for the system.
#
# It is enough to check the protocol between the Mac and a Space, without the system that apps need. Building it twice
# gives the same bytes: the paths of this Mac are taken out of the programs, and sealedoff-image packs the files sorted,
# with fixed owners and times.
#
#   scripts/build-agent-image.sh    writes .cache/guest/agent/{Image,initramfs.cpio,manifest.json}
#
# The image is signed with the development key in .cache/keys, which is made at the first run and is never committed.
#
# Where it fits:
# - Run by hand, before scripts/g1-escape-test.sh or a check named in docs/development.md.
# - Uses scripts/build-guest-kernel.sh for the kernel. The image of real Spaces is made by scripts/build-space-image.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
G=.cache/guest
A=.cache/alpine/mods/modules
scripts/build-guest-kernel.sh >/dev/null
kver=$(ls "$A")
cargo build -q --locked -p sealedoff-image
tool=target/debug/sealedoff-image
# Build the programs in a target folder of their own, with the paths of this Mac replaced.
RUSTFLAGS="--remap-path-prefix=$PWD=/sealedoff --remap-path-prefix=$HOME/.cargo=/cargo -C target-feature=+crt-static" \
  CARGO_TARGET_DIR=target/image cargo build -q --profile guest --locked --target aarch64-unknown-linux-musl \
  -p sealedoff-guest-agent -p sealedoff-guest-compositor
# Put the first filesystem together: the agent as /init, the compositor, the keymaps, and the modules for the connection
# to the Mac and for disks.
out="$G/agent"; mkdir -p "$out"
root=$(mktemp -d); trap 'rm -rf "$root"' EXIT
mkdir -p "$root/modules" "$root/dev" "$root/proc" "$root/sys"
cp target/image/aarch64-unknown-linux-musl/guest/sealedoff-guest-agent "$root/init"
cp target/image/aarch64-unknown-linux-musl/guest/sealedoff-guest-compositor "$root/compositor"
chmod 755 "$root/init" "$root/compositor"
mkdir -p "$root/usr/share/X11" "$root/run"
cp -R .cache/alpine-pkgs/xkeyboard-config/usr/share/X11/xkb "$root/usr/share/X11/xkb"
cp "$A/$kver/kernel/net/vmw_vsock/"{vsock,vmw_vsock_virtio_transport_common,vmw_vsock_virtio_transport}.ko \
   "$A/$kver/kernel/drivers/block/virtio_blk.ko" "$root/modules/"
"$tool" pack "$root" "$out/initramfs.cpio"
# Sign the kernel and the filesystem, and check the signature.
cp "$G/Image" "$out/Image"
keys=.cache/keys; mkdir -p "$keys"
[ -f "$keys/image.key" ] || "$tool" keygen "$keys/image.key" "$keys/image.pub"
"$tool" sign "$keys/image.key" sealedoff-space-agent "$(git rev-parse --short HEAD 2>/dev/null || echo dev)" \
  "$out/manifest.json" "$out/Image" "$out/initramfs.cpio"
"$tool" verify "$keys/image.pub" "$out/manifest.json"
shasum -a 256 "$out/initramfs.cpio"
