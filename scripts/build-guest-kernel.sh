#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Fetches and unpacks what the Space image takes from Alpine Linux: the kernel, its modules, keymaps and fonts.
#
# Every file is checked against scripts/alpine-inputs.sha256 before it is read, also when it is already here. It is then
# unpacked anew each time, so that what is unpacked always comes from a file that was just checked.
#
#   scripts/build-guest-kernel.sh    needs curl, and unsquashfs (brew install squashfs)
#
# It writes to .cache, which git ignores:
# - guest/Image: the kernel, as the Mac's virtual machines boot it.
# - alpine/mods/modules/...: the kernel modules for the connection to the Mac, disks and the network.
# - alpine-pkgs/...: libxkbcommon for the compositor, the keymaps and the fonts.
# - alpine/alpine-minirootfs-...: the small Alpine system that the Space image is built on; it stays packed.
#
# Where it fits:
# - Run by scripts/build-space-image.sh, scripts/build-agent-image.sh and scripts/guest-tests.sh each time.
# - Uses scripts/alpine-inputs.sh to download and check.
set -euo pipefail
cd "$(dirname "$0")/.."

. scripts/alpine-inputs.sh
TABLE=scripts/alpine-inputs.sha256
CACHE=.cache
ALPINE="$CACHE/alpine"
OUT="$CACHE/guest"
mkdir -p "$ALPINE" "$OUT"

alpine_inputs "$TABLE" "$CACHE"

# Apple's Virtualization framework boots a plain arm64 kernel, but Alpine's is packed as an EFI program. Its header says
# where the packed kernel begins (at byte 8) and how long it is (at byte 12).
python3 -I - "$ALPINE/vmlinuz-virt" "$OUT/Image" <<'PY'
import gzip, struct, sys
d = open(sys.argv[1], 'rb').read()
assert d[4:8] == b'zimg' and d[24:28] == b'gzip', 'not a gzip EFI zboot image'
off, size = struct.unpack('<II', d[8:16])
open(sys.argv[2], 'wb').write(gzip.decompress(d[off:off + size]))
PY

# Unpack the modules that both images load. scripts/build-space-image.sh unpacks more.
kver=$(unsquashfs -l "$ALPINE/modloop-virt" | sed -n 's|^squashfs-root/modules/\([^/]*\)/modules.dep$|\1|p')
rm -rf "$ALPINE/mods"
unsquashfs -q -d "$ALPINE/mods" "$ALPINE/modloop-virt" "modules/$kver/kernel/net/vmw_vsock" \
  "modules/$kver/kernel/net/core/failover.ko" "modules/$kver/kernel/drivers/net/net_failover.ko" \
  "modules/$kver/kernel/drivers/net/virtio_net.ko" \
  "modules/$kver/kernel/net/packet/af_packet.ko" \
  "modules/$kver/kernel/drivers/block/virtio_blk.ko" >/dev/null

# Unpack the packages, each into a folder with its version in the name, and make a link without the version to it.
# libxkbcommon is linked into the compositor, the keymaps are in every image, and DejaVu Sans is the font of Files and
# the apps.
PKGS="$CACHE/alpine-pkgs"
# The fonts for all other scripts are the packages in scripts/space-fonts.txt.
for p in libxkbcommon-static xkeyboard-config font-dejavu $(awk '!/^#/ { print $1 }' scripts/space-fonts.txt); do
  apk=$(alpine_path "$TABLE" "alpine-pkgs/$p-[0-9]*.apk")
  dir="${apk%.apk}"
  rm -rf "$CACHE/$dir"; mkdir -p "$CACHE/$dir"
  tar -xzf "$CACHE/$apk" -C "$CACHE/$dir"
  ln -sfn "$(basename "$dir")" "$PKGS/$p"
done
ls -la "$OUT"
