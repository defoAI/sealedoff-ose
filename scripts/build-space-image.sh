#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Builds the Space image: the Linux system that every Space and every template starts from.
#
# It is an Alpine Linux system on a disk that all Spaces share and none can change; the engine puts each Space's own
# encrypted layer on top. The same sources give the same image, and it is signed, so that the engine can refuse any
# other.
#
#   scripts/build-space-image.sh             the image as it is shipped
#   scripts/build-space-image.sh --checks    for development: also with the programs that the self-tests need
#
#   SPACE_IMAGE_OUT    the folder to write to (.cache/guest/space)
#   SEALEDOFF_KEYS     a folder with image.key and image.pub (.cache/keys, where a key is made if there is none)
#
# It writes these files:
# - Image: the kernel.
# - initramfs.cpio: the first filesystem, with the agent as /init and the modules it loads before it opens the disks.
# - base.img: the system: Alpine's minirootfs, the agent, the compositor, Files, the keymaps and the fonts.
# - private.img: the empty filesystem that every Space's own disk, its home, starts from.
# - manifest.json: the hash of each of these files, signed.
# - sources: what the image was built from, for scripts/image-sources.sh.
#
# With --checks the image also has the check app (crates/guest-check), a window that shows what reached it, and the
# agent has its feature `checks`: programs that use up memory and tasks, a VPN server for tests, and packages through
# the cache on this Mac. No user needs any of that, so scripts/engine-app.sh refuses such an image.
#
# How it works:
# 1. Alpine's files are fetched and checked, and our programs for the Space are built.
# 2. The first filesystem is packed.
# 3. The system is put together in a folder and made into a filesystem without root rights. The owner and the mode of
#    each file are then set inside the image.
# 4. The empty home is made in the same way, and everything is signed.
#
# Where it fits:
# - Run by hand after a change to what runs inside a Space, and by .github/workflows/release.yml.
# - Uses scripts/build-guest-kernel.sh for the files from Alpine, and scripts/image-owners.py for the owners.
# - scripts/build-agent-image.sh builds the smaller image that has no disk.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
# Prints why the build cannot go on, and ends it.
stop() { echo "build-space-image: $*" >&2; exit 1; }
checks=
case "${1:-}" in
  "") ;;
  --checks) checks=yes ;;
  *) stop "unknown: $1 (there is only --checks)" ;;
esac

# Times and ids that would otherwise be new in every build are fixed, so that the same sources give the same image: 1
# January 2026, as mke2fs and as `touch` take it, and the ids of the two filesystems.
export E2FSPROGS_FAKE_TIME=1767225600
TOUCHED=202601010000
BASE_UUID=69386c65-0000-4000-8000-000000000001 BASE_SEED=69386c65-0000-4000-8000-000000000002
HOME_UUID=69386c65-0000-4000-8000-000000000003 HOME_SEED=69386c65-0000-4000-8000-000000000004
# How large the disks look to a Space. The files are sparse and only take the room of what is in them.
DISK_SIZE=8G
# The empty home, the same since 0.6.3.
HOME_SHA256=54fac5046aebfc2cb034731906e54d95f6c30ab4732a734dfedd85894b140faf

# The kernel modules in the first filesystem, which the agent loads: the connection to the Mac, disks, network, sound,
# and WireGuard with its cryptography.
MODULES="
  net/vmw_vsock/vsock.ko net/vmw_vsock/vmw_vsock_virtio_transport_common.ko
  net/vmw_vsock/vmw_vsock_virtio_transport.ko
  drivers/block/virtio_blk.ko lib/crc/crc16.ko fs/mbcache.ko fs/jbd2/jbd2.ko fs/ext4/ext4.ko
  net/packet/af_packet.ko net/core/failover.ko drivers/net/net_failover.ko drivers/net/virtio_net.ko
  sound/core/snd.ko sound/core/snd-timer.ko sound/core/snd-pcm.ko sound/virtio/virtio_snd.ko
  lib/crypto/libchacha.ko lib/crypto/libpoly1305.ko lib/crypto/libchacha20poly1305.ko
  lib/crypto/libcurve25519.ko net/ipv4/udp_tunnel.ko net/ipv6/ip6_udp_tunnel.ko
  drivers/net/wireguard/wireguard.ko drivers/net/tun.ko"
# Compressed memory.
MODULES="$MODULES lib/lz4/lz4_compress.ko drivers/block/zram/zram.ko"
# The USB drivers for a device that the user hands to a Space: a security key, a hardware wallet or a drive. No other
# USB driver is in the image, so a network card, a camera or a sound device cannot work. The agent loads these only in a
# virtual machine that has a USB controller.
MODULES="$MODULES
  drivers/usb/common/usb-common.ko drivers/usb/core/usbcore.ko drivers/usb/host/xhci-hcd.ko
  drivers/usb/host/xhci-pci.ko drivers/hid/hid.ko drivers/hid/hid-generic.ko drivers/hid/usbhid/usbhid.ko
  drivers/scsi/scsi_common.ko drivers/scsi/scsi_mod.ko drivers/scsi/sd_mod.ko drivers/usb/storage/usb-storage.ko
  fs/nls/nls_cp437.ko fs/nls/nls_iso8859-1.ko fs/nls/nls_utf8.ko fs/fat/fat.ko fs/fat/vfat.ko fs/exfat/exfat.ko"

# What rootless Docker needs: layered files, and a network of its own for the containers. The agent loads these only in a
# Space that has Docker. They are in a folder of their own, and not in /lib/modules of the shared disk: from there any
# app in any Space could have the kernel load them.
SERVICE_MODULES="
  fs/overlayfs/overlay.ko drivers/net/veth.ko net/llc/llc.ko net/802/stp.ko net/bridge/bridge.ko
  net/ipv6/netfilter/nf_defrag_ipv6.ko net/ipv4/netfilter/nf_defrag_ipv4.ko net/netfilter/nf_conntrack.ko
  net/netfilter/nf_nat.ko net/netfilter/nfnetlink.ko net/netfilter/nf_tables.ko net/netfilter/x_tables.ko
  net/netfilter/nft_compat.ko net/netfilter/nft_chain_nat.ko net/netfilter/nft_masq.ko net/netfilter/nft_nat.ko
  net/netfilter/nft_ct.ko net/netfilter/xt_MASQUERADE.ko net/netfilter/xt_addrtype.ko net/netfilter/xt_conntrack.ko
  net/netfilter/xt_nat.ko net/netfilter/xt_tcpudp.ko net/netfilter/xt_mark.ko net/netfilter/xt_comment.ko
  net/netfilter/xt_multiport.ko net/ipv4/netfilter/nf_reject_ipv4.ko net/ipv4/netfilter/ipt_REJECT.ko
  net/ipv4/netfilter/ip_tables.ko"

# mke2fs and debugfs can build a filesystem in a file without root rights.
E2FS="$(brew --prefix e2fsprogs 2>/dev/null)/sbin"
[ -x "$E2FS/mke2fs" ] || stop "needs e2fsprogs (brew install e2fsprogs)"
G=.cache/guest; A=.cache/alpine; M=$A/mods/modules
# Fetch Alpine's files, check them against their pinned hashes and unpack them. Then unpack the modules named above.
scripts/build-guest-kernel.sh >/dev/null
. scripts/alpine-inputs.sh
minirootfs=".cache/$(alpine_path scripts/alpine-inputs.sha256 'alpine/alpine-minirootfs-*')"
kver=$(ls "$M")
for m in $MODULES $SERVICE_MODULES; do echo "modules/$kver/kernel/$m"; done |
  xargs unsquashfs -q -f -d "$A/mods" "$A/modloop-virt" >/dev/null
# Build the tool that packs and signs, and our programs for the Space. The paths of this Mac are taken out of the
# programs, so that every checkout gives the same bytes.
cargo build -q --release --locked -p sealedoff-image
font=.cache/alpine-pkgs/font-dejavu
tool=target/release/sealedoff-image
RUSTFLAGS="--remap-path-prefix=$PWD=/sealedoff --remap-path-prefix=$HOME/.cargo=/cargo -C target-feature=+crt-static" \
  CARGO_TARGET_DIR=target/image cargo build -q --profile guest --locked --target aarch64-unknown-linux-musl \
  -p sealedoff-guest-agent -p sealedoff-guest-compositor -p sealedoff-guest-files \
  ${checks:+-p sealedoff-guest-check --features sealedoff-guest-agent/checks}
bin=target/image/aarch64-unknown-linux-musl/guest
out="${SPACE_IMAGE_OUT:-$G/space}"; mkdir -p "$out"
# Take the hash of the sources before the build and write it down only at the end, so that an unfinished image has none.
rm -f "$out/sources"; sources=$(scripts/image-sources.sh)
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT

# The first filesystem.
mkdir -p "$work/init/modules" "$work/init/dev" "$work/init/proc" "$work/init/sys" "$work/init/newroot"
cp "$bin/sealedoff-guest-agent" "$work/init/init"; chmod 755 "$work/init/init"
for m in $MODULES; do cp "$M/$kver/kernel/$m" "$work/init/modules/"; done
mkdir -p "$work/init/modules/services"
for m in $SERVICE_MODULES; do cp "$M/$kver/kernel/$m" "$work/init/modules/services/"; done
"$tool" pack "$work/init" "$out/initramfs.cpio"
cp "$G/Image" "$out/Image"

# The system on the shared disk.
mkdir -p "$work/root"
tar -xzf "$minirootfs" -C "$work/root"
install -m 755 "$bin/sealedoff-guest-agent" "$work/root/sbin/sealedoff-agent"
mkdir -p "$work/root/usr/libexec/sealedoff" "$work/root/usr/share/X11"
install -m 755 "$bin/sealedoff-guest-compositor" "$work/root/usr/libexec/sealedoff/compositor"
# Files is in every Space. The agent does not list it among the apps that can be switched on.
install -m 755 "$bin/sealedoff-guest-files" "$work/root/usr/libexec/sealedoff/files"
mkdir -p "$work/root/usr/share/fonts/dejavu"
for f in DejaVuSans.ttf DejaVuSans-Bold.ttf DejaVuSansMono.ttf; do
  install -m 644 "$font/usr/share/fonts/dejavu/$f" "$work/root/usr/share/fonts/dejavu/$f"
done
# The fonts for every script, and which of them each language gets. They are in a folder that no package owns: an app
# that brings Alpine's own fonts does not replace them, and they stay when the app is removed.
fonts="$work/root/usr/share/fonts/sealedoff"
mkdir -p "$fonts" "$work/root/etc/fonts/conf.d"
grep -v '^#' scripts/space-fonts.txt | while read -r p files; do
  for f in $files; do install -m 644 ".cache/alpine-pkgs/$p/usr/share/fonts/noto/$f" "$fonts/$f"; done
done
install -m 644 scripts/licences/noto-fonts.txt "$fonts/OFL.txt"
install -m 644 scripts/space-fonts.conf "$work/root/etc/fonts/conf.d/56-sealedoff.conf"
mkdir -p "$work/root/usr/share/applications"
if [ -n "$checks" ]; then
  # The check app counts as an installed app, so that it is switched on for each Space like any other. Its id and its
  # path are in the records of Spaces that were made for tests, so they must not change.
  install -m 755 "$bin/sealedoff-guest-check" "$work/root/usr/libexec/sealedoff/probe-client"
  cat > "$work/root/usr/share/applications/dev.sealedoff.probe-client.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Check app
Exec=/usr/libexec/sealedoff/probe-client
MimeType=text/plain;
DESKTOP
fi
cat > "$work/root/usr/share/applications/sealedoff.files.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Files
Exec=/usr/libexec/sealedoff/files
DESKTOP
cp -R .cache/alpine-pkgs/xkeyboard-config/usr/share/X11/xkb "$work/root/usr/share/X11/xkb"
# The compositor has its own copy of the keymaps in a folder that no package owns. An app that brings Alpine's keymaps
# removes the ones above when it is removed, and without keymaps no window could open.
cp -R .cache/alpine-pkgs/xkeyboard-config/usr/share/X11/xkb "$work/root/usr/libexec/sealedoff/xkb"
# Folders the system needs while it runs. The settings for sound are written by the agent at each start.
mkdir -p "$work/root/root" "$work/root/run" "$work/root/tmp" "$work/root/dev/shm" "$work/root/dev/pts"
# Give every file the same time, and make a filesystem from the folder. Then make root the owner of everything inside it
# and set Alpine's own modes, such as setuid, which unpacking as a normal user lost.
find "$work/root" -exec touch -h -t $TOUCHED {} +
rm -f "$out/base.img"
"$E2FS/mke2fs" -q -t ext4 -L sealedoff-base \
  -U $BASE_UUID -E hash_seed=$BASE_SEED \
  -d "$work/root" "$out/base.img" $DISK_SIZE
python3 -I scripts/image-owners.py "$minirootfs" "$work/root" > "$work/fix.debugfs"
"$E2FS/debugfs" -w -f "$work/fix.debugfs" "$out/base.img" >/dev/null 2>"$work/debugfs.err" ||
  { cat "$work/debugfs.err" >&2; stop "could not make base.img root's"; }
"$E2FS/e2fsck" -fn "$out/base.img" >/dev/null 2>&1 || stop "e2fsck found problems in base.img"

# The empty home of a Space. Its top folder, which becomes /home/user, belongs to root and is closed to everybody else.
mkdir -p "$work/private"
touch -h -t $TOUCHED "$work/private"
rm -f "$out/private.img"
"$E2FS/mke2fs" -q -t ext4 -L sealedoff-home \
  -U $HOME_UUID -E hash_seed=$HOME_SEED,root_owner=0:0 \
  -d "$work/private" "$out/private.img" $DISK_SIZE
printf 'sif / mode 040700\n' > "$work/private.debugfs"
quietly "$E2FS/debugfs" -w -f "$work/private.debugfs" "$out/private.img"
"$E2FS/e2fsck" -fn "$out/private.img" >/dev/null 2>&1 || stop "e2fsck found problems in private.img"
# A home holds only what differs from this image. Over another one, the files of every home that exists would be damaged.
[ "$(shasum -a 256 "$out/private.img" | cut -d' ' -f1)" = "$HOME_SHA256" ] ||
  stop "private.img is not the one that the homes of existing Spaces are laid over. It must never change"

# Sign the image. Only the development folder gets a new key when it has none; a folder that SEALEDOFF_KEYS names must
# have its key already.
keys="${SEALEDOFF_KEYS:-.cache/keys}"; mkdir -p "$keys"
if [ ! -f "$keys/image.key" ]; then
  [ -z "${SEALEDOFF_KEYS:-}" ] || stop "no image.key in $keys"
  "$tool" keygen "$keys/image.key" "$keys/image.pub"
fi
"$tool" sign "$keys/image.key" sealedoff-space "$(git rev-parse --short HEAD 2>/dev/null || echo dev)" \
  "$out/manifest.json" "$out/Image" "$out/initramfs.cpio" "$out/base.img" "$out/private.img"
"$tool" verify "$keys/image.pub" "$out/manifest.json"
echo "$sources${checks:+ checks}" > "$out/sources"
ls -la "$out"
