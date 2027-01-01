#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests the firewall with real virtual machines: that what a rule says is what happens to a connection.
#
#   scripts/firewall-test.sh         about a minute; it needs the internet, for example.com and example.org
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. After each change of a rule, while a Space runs, it asks for two websites, and what happens is compared with what `try`
#    says and with what the capture shows. Once with the process that carries its network, which is also killed and has to
#    come back, and once with a virtual machine in front of it. Rules that change while the Space is paused hold once it
#    is back.
# 2. A capture is saved to a file, whole and with headers only, and read back with tcpdump.
# 3. Without the network program, and after somebody changed the record of the rules, a Space stays offline.
#
# Its folder is left for the system to tidy, and the last line names it. The Spaces in it are deleted.
#
# Where it fits:
# - Run by hand, because it needs the internet. Needs the image of scripts/build-space-image.sh --checks.
# - What needs no virtual machine is tested in crates/firewall, crates/netbroker/tests/broker.rs and
#   crates/net-keeper and crates/engine/src/firewall.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/sof.XXXXXX")
args=(--backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub)
fails() { echo "firewall-test: $1 (in $work)"; tail -5 "$work"/*.log; exit 1; }
said() { printf '  %s\n' "$1"; }
# Builds and signs the programs, and agrees to the terms in each state folder.
scripts/sealedoff-dev.sh --state "$work/rules" "${args[@]}" terms agree >/dev/null 2>>"$work/rules.log"
for s in wall capture gone; do target/release/sealedoff-dev --state "$work/$s" "${args[@]}" terms agree >/dev/null 2>>"$work/$s.log"; done
# Runs a command in the state folder $1.
dev() { local s=$1; shift; target/release/sealedoff-dev --state "$work/$s" "${args[@]}" "$@" 2>>"$work/$s.log"; }

# 1. The rules, in the process and in a virtual machine.
verify() {
  dev "$1" create other Work >/dev/null
  dev "$1" firewall-verify work ${2:+"$2"} >"$work/$1.said" || return 1
  dev "$1" delete work >/dev/null
}
# 2. The capture and its file.
capture() {
  dev capture create other Work >/dev/null
  dev capture firewall block work example.org >/dev/null
  dev capture capture work 12 "$work/all.pcapng" fetch=example.com,example.org >"$work/capture.said" || return 1
  dev capture capture work 12 headers "$work/heads.pcapng" fetch=example.com >>"$work/capture.said" || return 1
  grep -q "tcp    example.com .*:80 let out" "$work/capture.said" || return 1
  grep -q "lookup example.org stopped by example.org" "$work/capture.said" || return 1
  /usr/sbin/tcpdump -nr "$work/all.pcapng" -A 'tcp port 80' 2>/dev/null | grep -q "Host: example.com" || return 1
  if /usr/sbin/tcpdump -nr "$work/heads.pcapng" -A 'tcp port 80' 2>/dev/null | grep -q "Host: example.com"; then return 1; fi
  /usr/sbin/tcpdump -nr "$work/heads.pcapng" 'tcp port 80' 2>/dev/null | grep -q "\[S\]" || return 1
  [ "$(stat -f %Lp "$work/all.pcapng")" = 600 ] || return 1
  dev capture delete work >/dev/null
}
# 3. What must be there and isn't.
gone() {
  dev gone create other Work >/dev/null
  dev gone firewall block --every ads.example.net >/dev/null
  dev gone try work example.com >/dev/null || return 1
  printf 'x' | dd of="$work/gone/firewall.json" bs=1 seek=20 conv=notrunc 2>/dev/null
  if dev gone try work example.com >"$work/gone.said"; then return 1; fi
  dev gone firewall >>"$work/gone.said"
  grep -q "could not be read" "$work/gone.said" || return 1
  dev gone firewall block --every ads.example.net >>"$work/gone.said"
  grep -q "opens: work" "$work/gone.said" || return 1
  dev gone try work example.com >/dev/null || return 1
  dev gone delete work >/dev/null
}
verify rules & a=$!
verify wall wall & d=$!
capture & b=$!
gone & c=$!
bad=
wait $a || bad="$bad rules"; wait $b || bad="$bad capture"; wait $c || bad="$bad gone"; wait $d || bad="$bad wall"
for s in rules wall capture gone; do case " $bad " in *" $s "*) cat "$work/$s.said" ;; esac; done
[ -z "$bad" ] || fails "not as they should be:$bad"
for s in rules wall; do echo "  $s:"; grep -E "^(ok|on after|captured|    )" "$work/$s.said" | sed 's/^/    /'; done
said "a capture was saved whole and with headers only, and tcpdump reads both"
said "a Space stayed offline after its rules were changed from outside"
echo "firewall-test: passed; its folder is $work"
