#!/usr/bin/env bash
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Tests tools, PostgreSQL and Docker in a Space with real virtual machines, from the kit to the data after a restart.
#
#   scripts/services-test.sh             all of it; a few minutes, and needs the network
#   scripts/services-test.sh postgres    only PostgreSQL and the tools
#   scripts/services-test.sh docker      only Docker, and what a container can't do
#   scripts/services-test.sh list        only Docker in a Space held to a list of websites
#
#   SEALEDOFF_JOURNEY_DIR    the folder for temporary files (/tmp)
#
# How it works:
# 1. A Space gets the kit, which is built into its template with Alpine's packages.
# 2. A script is brought into the Space as a project and run there as an app would run it.
# 3. The Space is closed, opened again, cut off, cloned and saved out, and looked at each time.
#
# The parts work on folders of their own, so they can run at the same time. A folder is left for the system to
# tidy, and the last line names it. The Spaces in it are deleted.
#
# Where it fits:
# - Run by hand: it takes images from Docker Hub, and those can't be kept in this repository.
# - Needs the image of scripts/build-space-image.sh --checks. The services themselves are in
#   crates/guest-agent/src/services.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/lib.sh
img=.cache/guest/space
need_image "$img"
work=$(mktemp -d "${SEALEDOFF_JOURNEY_DIR:-/tmp}/sov.XXXXXX")
args=(--state "$work/state" --backend apple-vmm --kernel "$img/Image" --initramfs "$img/initramfs.cpio" --base "$img/base.img" --image-key .cache/keys/image.pub)
# Alpine's packages come through the cache on this Mac.
ensure_mirror
# The first command builds and signs the programs, and the others start them as they are.
scripts/sealedoff-dev.sh "${args[@]}" terms agree >/dev/null 2>>"$work/log"
dev() { target/release/sealedoff-dev "${args[@]}" "$@" 2>>"$work/log"; }
said() { printf '  %s\n' "$1"; }
fails() { echo "services-test: $1 (in $work)"; tail -15 "$work/log"; cat "$work/said" 2>/dev/null; exit 1; }
# Brings the script on standard input into the Space $1, and runs it there. The words after it are for `services`.
runs() {
  local space=$1; shift
  rm -rf "$work/check"; mkdir "$work/check"
  { echo "set -ex; trap 'rm -rf /home/user/projects/check*' EXIT"; cat; } > "$work/check/run.sh"
  dev project "$space" "$work/check" >"$work/said" || fails "the script did not arrive"
  # A second project of that name would get another one, so the script removes its own folder at the end.
  dev services "$space" --run "$@" >"$work/said" || fails "the services did not run in $space"
  grep -q "^installed" "$work/said" || fails "the script failed in $space"
}

postgres() {
  dev create coding Work >/dev/null
  dev space-template work empty >/dev/null
  dev template refresh >/dev/null || fails "no list of packages"
  dev tools work psql >"$work/said"
  grep -q '^postgresql18-client ' "$work/said" || fails "psql finds nothing"
  dev tools work libpq-dev >"$work/said"
  sed -n 1p "$work/said" | grep -q '^libpq-dev ' || fails "libpq-dev is not found by its name"
  dev kit work postgres >/dev/null || fails "PostgreSQL was not added"
  runs work <<'IN'
psql -h 127.0.0.1 -U postgres -d user -c 'create table kept (n int)' -c 'insert into kept values (42)'
psql -d user -tAc 'select n from kept' | grep -qx 42
# It is not root, and a program with setuid gives nothing.
test "$(id -u)" = 1000 && grep -q '^NoNewPrivs:.1' /proc/self/status
test "$(stat -c %U /proc/$(pgrep -o postgres))" = user
! grep -qE '^(overlay|nf_tables|veth|bridge) ' /proc/modules
test "$(cat /proc/sys/kernel/modules_disabled)" = 1
test -z "$(cat /proc/sys/kernel/modprobe)"
unshare -Ur true && ! unshare -Urm sh -c 'mkdir /tmp/a /tmp/b /tmp/c && mount -t overlay o -o lowerdir=/tmp/a,upperdir=/tmp/b,workdir=/tmp/c /tmp/a'
! grep -qE '^(overlay|nf_tables) ' /proc/modules
IN
  grep -q "by itself: true" "$work/said" || fails "it was not closed properly"
  said "PostgreSQL runs as the user, and $(tail -1 "$work/said")"
  # The power goes right after a row was confirmed.
  runs work --cut <<'IN'
psql -d user -tAc 'select n from kept' | grep -qx 42
psql -d user -c 'insert into kept values (43)'
IN
  dev clone work Twin >/dev/null || fails "it was not cloned"
  dev clone work Bare --apps-only >/dev/null || fails "its apps were not cloned"
  for s in work twin; do
    runs "$s" <<'IN'
test "$(psql -d user -tAc 'select sum(n) from kept')" = 85
IN
  done
  said "both rows are there after a restart, a power cut and in a clone"
  runs bare --empty postgres <<'IN'
! psql -d user -c 'select n from kept'
IN
  grep -q "emptied: true" "$work/said" || fails "it was not emptied"
  said "a clone of the apps has PostgreSQL and none of the data, and it can be emptied"
  # Data of another version is left alone.
  runs bare <<'IN'
cd /home/user/.local/share/sealedoff-postgres && kill -INT $(pgrep -o postgres) && sleep 2 && mv 18 17 && echo 17 > 17/PG_VERSION
IN
  dev services bare >"$work/said" || fails "it did not say how it is"
  grep -q OtherVersion "$work/said" || fails "it started on another version's data"
  said "data of another version is not touched"
  for s in work twin bare; do dev delete "$s" >/dev/null; done
}

docker() {
  dev create coding Work >/dev/null
  dev space-template work empty >/dev/null
  dev kit work docker >/dev/null || fails "Docker was not added"
  runs work <<'IN'
mkdir -p /home/user/projects/shop/site && cd /home/user/projects/shop
echo one > site/index.html
cat > compose.yaml <<'Y'
services:
  web:
    build: .
    ports: ["80:80"]
    volumes: ["./site:/www", "./out:/out"]
    depends_on: { db: { condition: service_healthy } }
  db:
    image: postgres:17-alpine
    environment: { POSTGRES_PASSWORD: made-up }
    volumes: ["pg:/var/lib/postgresql/data"]
    healthcheck: { test: ["CMD", "pg_isready", "-U", "postgres"], interval: 1s, retries: 60 }
    restart: always
volumes: { pg: {} }
Y
printf 'FROM alpine:3.22\nRUN apk add --no-cache busybox-extras\nCMD ["httpd","-f","-p","80","-h","/www"]\n' > Dockerfile
docker compose up -d --build --quiet-pull >/dev/null 2>&1
sleep 1; test "$(wget -qO- http://127.0.0.1/)" = one
echo two > site/index.html; test "$(wget -qO- http://127.0.0.1/)" = two
docker compose exec -T db psql -U postgres -c 'create table kept (n int)' -c 'insert into kept values (42)' >/dev/null
docker compose exec -T web sh -c 'mkdir -p /out/deep && echo x > /out/deep/f'
echo y > out/deep/f && rm -r out/deep
test "$(stat -c %U /proc/$(pgrep -o dockerd | head -1))" = user
docker run --rm -v /var/run/docker.sock:/var/run/docker.sock docker:29-cli version >/dev/null
echo up
IN
  grep -q "by itself: true" "$work/said" || fails "an ordinary project was not closed properly"
  said "a project was built and started, and the user may delete what its containers wrote; $(tail -1 "$work/said")"
  runs work <<'IN'
for i in $(seq 40); do docker exec shop-db-1 pg_isready -q && break; sleep 0.5; done
docker exec shop-db-1 psql -U postgres -tAc 'select n from kept' | grep -qx 42
no() { if docker run --rm "$@" >/dev/null 2>&1; then echo "it could: $*"; exit 1; fi; }
# What the administrator of a container, with every right Docker can give, can't do to the Space.
no --privileged -v /dev:/d alpine:3.22 sh -c 'head -c 1 /d/vdb'
no --privileged -v /dev:/d alpine:3.22 sh -c 'echo x > /d/vda'
no -v /usr/bin:/u alpine:3.22 touch /u/x
no -v /etc/shadow:/s alpine:3.22 cat /s
no --privileged alpine:3.22 sh -c 'echo 0 > /proc/sys/kernel/modules_disabled'
no -v /run/sealedoff:/r alpine:3.22 touch /r/x
echo held
IN
  said "after a restart the container that restarts is back with its data, and a container's administrator is no more than the user"
  dev file save work "$work/work.sealedoff" --with-files >/dev/null || fails "it was not saved"
  [ "$(stat -f %z "$work/work.sealedoff")" -lt 50000000 ] || fails "the Space file has Docker's images in it"
  dev services work --empty docker >"$work/said" || fails "Docker did not come back"
  grep -q "emptied: true" "$work/said" || fails "it was not emptied"
  runs work <<'IN'
test -z "$(docker ps -aq)$(docker images -q)$(docker volume ls -q)"
test -f /home/user/projects/shop/compose.yaml
docker run -d --restart always alpine:3.22 sh -c 'trap "" TERM; while :; do sleep 1; done'
# Docker itself hangs now, so that nothing can end in order.
kill -STOP $(pgrep -o dockerd)
IN
  grep -q "by itself: false" "$work/said" || fails "Docker was cut off, and that counts as closed properly"
  dev services work >"$work/said" || fails "Docker did not start after it was cut off"
  grep -q "Running, in_use: 1" "$work/said" || dev services work | grep -q "in_use: 1" || fails "its container is not back"
  said "if Docker hangs it is cut off, the engine knows, and its container is back at the next start"
  said "a Space file has the project without the images, and Docker can be emptied"
  dev delete work >/dev/null
}

list() {
  # A Space that reaches only a list of websites. Docker Hub is on it, and nothing else.
  dev create money Shut >/dev/null
  dev space-template shut empty >/dev/null
  dev sites shut docker.io,docker.com >/dev/null
  dev kit shut docker >/dev/null || fails "Docker was not added"
  runs shut <<'IN'
docker pull -q alpine:3.22
no() { if docker run --rm "$@" >/dev/null 2>&1; then echo "it could: $*"; exit 1; fi; }
get="wget -q -T 5 -O /dev/null"
no alpine:3.22 $get https://example.com/
no --privileged --network host alpine:3.22 $get https://example.com/
# By its address, by a name server of its own, and to the Mac and its network.
no --privileged --network host alpine:3.22 $get http://1.1.1.1/
no --privileged --network host alpine:3.22 nslookup -timeout=3 example.com 8.8.8.8
for to in 127.0.0.1:8391 10.88.0.1:8391 192.168.0.1:80 192.168.1.1:80 169.254.169.254:80; do
  no --privileged --network host alpine:3.22 $get "http://$to/"
done
# An address that is nobody's: an answer to a ping comes from inside the Space.
docker run --rm alpine:3.22 ping -c 1 -W 2 192.0.2.77 | tail -2
echo shut
IN
  grep -q '^shut$' "$work/said" || fails "a container got out"
  said "with a list of websites, no container reaches anything else, whatever rights it is given"
  dev delete shut >/dev/null
}

case "${1:-}" in
  postgres | docker | list) "$1" ;;
  "") postgres; docker; list ;;
  *) echo "services-test: postgres, docker or list, not $1" >&2; exit 1 ;;
esac
echo "services-test: passed; its folder is $work"
