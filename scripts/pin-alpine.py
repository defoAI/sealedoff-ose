#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Writes scripts/alpine-inputs.sha256: the hash of every file the Space image takes from Alpine Linux.

The image scripts refuse a file that is not in that table, so the table decides what goes into every Space. A hash is
written only for a file that Alpine signed.

  python3 -I scripts/pin-alpine.py 3.24.3     the whole table, for this version of Alpine
  python3 -I scripts/pin-alpine.py --fonts    only the fonts, after a change to scripts/space-fonts.txt

Needs gpg, openssl and curl. Downloads about 100 MB into a temporary folder, and about 200 MB of fonts, which are kept
in .cache/alpine-pkgs.

How it works:
1. The minirootfs, and the ISO that holds the kernel and its modules, are checked by the GPG signature of Alpine's
   release key.
2. The index of Alpine's packages is checked by its signature, with a key from that minirootfs.
3. Each package is checked by the index: the index has the checksum of the package's control part, and the control part
   has the hash of the rest.
4. The hash, the path under .cache and the address of each file are written to the table.

Where it fits:
- Run by hand for a new version of Alpine. Then read the difference, build the image, and run scripts/alpine-sources.py
  --licences, scripts/third-party-notices.py and scripts/alpine-sources-kept.sh keep.
- scripts/alpine-inputs.sh reads the table and checks every file against it.
"""
import base64
import hashlib
import io
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import zlib

# The fingerprint of the key that signs Alpine's releases, from https://alpinelinux.org/downloads/.
FINGERPRINT = "0482D84022F52DF1C4E7CD43293ACD0907D9495A"
# The packages the image takes from Alpine's `main` repository. The fonts in FONTS are from `community`.
PACKAGES = ["font-dejavu", "libxkbcommon-static", "xkeyboard-config"]
CDN = "https://dl-cdn.alpinelinux.org/alpine"
HERE = os.path.dirname(os.path.abspath(__file__))
# The table this script writes, and the folder where the fonts' packages are kept.
TABLE = os.path.join(HERE, "alpine-inputs.sha256")
KEPT = os.path.join(os.path.dirname(HERE), ".cache", "alpine-pkgs")
# The names of the font packages: the first word of each line.
with open(os.path.join(HERE, "space-fonts.txt")) as _f:
    FONTS = [line.split()[0] for line in _f if line.strip() and not line.startswith("#")]


def fetch(url, to):
    """Downloads `url` to the path `to`, over https only, and returns the path."""
    subprocess.run(["curl", "--proto", "=https", "--proto-redir", "=https", "-fsSL", "-o", to, url], check=True)
    return to


def read(path):
    """Returns the bytes of a file."""
    with open(path, "rb") as f:
        return f.read()


def sha256(path):
    """Returns the SHA-256 of a file in hexadecimal."""
    return hashlib.sha256(read(path)).hexdigest()


def gpg_signed(tmp, file, url):
    """Stops the script unless `file` has a good signature by Alpine's release key.

    The signature is at `url` with `.asc` added. `tmp` is the folder for the keyring.
    """
    # Alpine's key goes into a keyring of its own, so that no key the user has can vouch for the file.
    env = {**os.environ, "GNUPGHOME": os.path.join(tmp, "gnupg")}
    if not os.path.isdir(env["GNUPGHOME"]):
        os.mkdir(env["GNUPGHOME"], 0o700)
        key = fetch("https://alpinelinux.org/keys/ncopa.asc", os.path.join(tmp, "key.asc"))
        subprocess.run(["gpg", "-q", "--batch", "--import", key], env=env, check=True, stderr=subprocess.DEVNULL)
    # gpg accepts any key in its keyring, so the fingerprint is compared too: of the key that signed, or of its main
    # key.
    sig = fetch(url + ".asc", file + ".asc")
    r = subprocess.run(["gpg", "--batch", "--status-fd", "1", "--verify", sig, file], env=env, capture_output=True, text=True)
    valid = [l.split() for l in r.stdout.splitlines() if l.startswith("[GNUPG:] VALIDSIG ")]
    if r.returncode != 0 or not any(FINGERPRINT in (v[2], v[-1]) for v in valid):
        sys.exit(f"pin-alpine: {url} is not signed by {FINGERPRINT}")


def streams(data):
    """Returns the gzip streams that a package or an index is made of, each still packed."""
    out = []
    while data:
        # 31 tells zlib to expect one gzip stream; what follows that stream is left in `unused_data`.
        d = zlib.decompressobj(31)
        d.decompress(data)
        out.append(data[: len(data) - len(d.unused_data)])
        data = d.unused_data
    return out


def files(stream):
    """Returns the files in one of those streams, as {name: bytes}."""
    # Each stream is a tar file without the zeros that mark its end, so they are added.
    with tarfile.open(fileobj=io.BytesIO(zlib.decompress(stream, 31) + bytes(1024))) as t:
        return {m.name: t.extractfile(m).read() for m in t if m.isfile()}


def index(tmp, url, keys):
    """Returns the packages of one repository, as {name: (version, checksum)}.

    `keys` are Alpine's public keys by file name. Stops the script if none of them signed the index at `url`.
    """
    signature, body = streams(read(fetch(url, os.path.join(tmp, "APKINDEX"))))
    # The first stream holds only the signature, in a file that is named after the key.
    [(name, sig)] = files(signature).items()
    m = re.fullmatch(r"\.SIGN\.(RSA|RSA256)\.([A-Za-z0-9@._-]+)", name)
    if not m or m[2] not in keys:
        sys.exit(f"pin-alpine: the index is signed by {name}, not a key of the minirootfs")
    # Check the signature with openssl. The name of the file also says which hash was signed.
    paths = [os.path.join(tmp, n) for n in ("index.pub", "index.sig", "index.body")]
    for p, data in zip(paths, (keys[m[2]], sig, body)):
        with open(p, "wb") as f:
            f.write(data)
    digest = {"RSA": "-sha1", "RSA256": "-sha256"}[m[1]]
    r = subprocess.run(["openssl", "dgst", digest, "-verify", paths[0], "-signature", paths[1], paths[2]], capture_output=True)
    if r.returncode != 0:
        sys.exit("pin-alpine: the index's signature is bad")
    # Each package is a block of lines such as `P:name`, `V:version` and `C:checksum`.
    out = {}
    for entry in files(body)["APKINDEX"].decode().split("\n\n"):
        f = dict(line.split(":", 1) for line in entry.splitlines() if ":" in line)
        if "P" in f:
            out[f["P"]] = (f["V"], f["C"])
    return out


def package_is(path, checksum):
    """Returns whether the package at `path` is the one that has this checksum in the signed index.

    The checksum is "Q1" and the SHA-1 of the control part in base64. The control part names the SHA-256 of the files.
    """
    # A package is three gzip streams: its signature, its control part (.PKGINFO) and its files.
    _, control, data = streams(read(path))
    info = files(control)[".PKGINFO"].decode()
    datahash = re.search(r"^datahash = ([0-9a-f]{64})$", info, re.M)
    return (checksum == "Q1" + base64.b64encode(hashlib.sha1(control).digest()).decode()
            and datahash is not None and datahash[1] == hashlib.sha256(data).hexdigest())


def minirootfs_keys(mini):
    """Returns the public keys for Alpine's packages in the minirootfs `mini`, as {file name: bytes}."""
    with tarfile.open(mini) as t:
        return {os.path.basename(m.name): t.extractfile(m).read() for m in t if m.isfile() and "/etc/apk/keys/" in "/" + m.name.lstrip("./")}


def fonts(tmp, branch, keys):
    """Returns the table's rows for the fonts, each (hash, path, address), from the signed index of `community`.

    A package that is already in KEPT is not fetched again, but it is checked by the index all the same.
    """
    have = index(tmp, f"{branch}/community/aarch64/APKINDEX.tar.gz", keys)
    os.makedirs(KEPT, exist_ok=True)
    rows = []
    for name in FONTS:
        v, checksum = have[name]
        url = f"{branch}/community/aarch64/{name}-{v}.apk"
        apk = os.path.join(KEPT, f"{name}-{v}.apk")
        if not os.path.exists(apk):
            os.rename(fetch(url, apk + ".part"), apk)
        if not package_is(apk, checksum):
            sys.exit(f"pin-alpine: {apk} is not the package the signed index names; delete it to fetch it again")
        rows.append((sha256(apk), f"alpine-pkgs/{name}-{v}.apk", url))
    return rows


def pin_fonts():
    """Writes the fonts' lines of the table again, for the version of Alpine the table already has."""
    # The version of Alpine stays the one in the table. Its minirootfs, checked by its pinned hash, has the keys.
    with open(TABLE) as f:
        lines = f.readlines()
    [(want, _, url)] = [line.split() for line in lines if "/alpine-minirootfs-" in line]
    branch = url.split("/releases/")[0]
    with tempfile.TemporaryDirectory() as tmp:
        mini = fetch(url, os.path.join(tmp, "minirootfs.tar.gz"))
        if sha256(mini) != want:
            sys.exit(f"pin-alpine: {url} is not the file {TABLE} names")
        rows = fonts(tmp, branch, minirootfs_keys(mini))
    # Replace the lines of the fonts and keep every other line as it is.
    others = [line for line in lines if "/community/aarch64/font-" not in line]
    with open(TABLE, "w") as f:
        f.writelines(others)
        f.writelines("  ".join(r) + "\n" for r in rows)
    print(f"{TABLE}: {len(rows)} font packages")


def main():
    """Writes the whole table for the version given, or only the fonts with --fonts."""
    if sys.argv[1:] == ["--fonts"]:
        return pin_fonts()
    if len(sys.argv) != 2 or not re.fullmatch(r"\d+\.\d+\.\d+", sys.argv[1]):
        sys.exit(__doc__)
    version = sys.argv[1]
    branch = f"{CDN}/v{version.rsplit('.', 1)[0]}"
    releases = f"{branch}/releases/aarch64"
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        # The kernel and its modules are on the ISO, which is signed. The image takes them from the netboot folder,
        # which is not, so each is compared with the file on the ISO.
        iso_url = f"{releases}/alpine-virt-{version}-aarch64.iso"
        iso = fetch(iso_url, os.path.join(tmp, "virt.iso"))
        gpg_signed(tmp, iso, iso_url)
        for name in ("vmlinuz-virt", "modloop-virt"):
            url = f"{releases}/netboot-{version}/{name}"
            # The Mac's tar is bsdtar, which can read an ISO.
            inside = subprocess.run(["tar", "-xOf", iso, f"boot/{name}"], check=True, capture_output=True).stdout
            got = sha256(fetch(url, os.path.join(tmp, name)))
            if got != hashlib.sha256(inside).hexdigest():
                sys.exit(f"pin-alpine: {url} is not the file on the signed ISO")
            rows.append((got, f"alpine/{name}", url))

        # The minirootfs is signed itself, and holds the keys that sign the package index.
        mini_name = f"alpine-minirootfs-{version}-aarch64.tar.gz"
        mini = fetch(f"{releases}/{mini_name}", os.path.join(tmp, mini_name))
        gpg_signed(tmp, mini, f"{releases}/{mini_name}")
        rows.append((sha256(mini), f"alpine/{mini_name}", f"{releases}/{mini_name}"))
        keys = minirootfs_keys(mini)
        # The packages, checked by that index.
        have = index(tmp, f"{branch}/main/aarch64/APKINDEX.tar.gz", keys)
        for name in PACKAGES:
            v, checksum = have[name]
            url = f"{branch}/main/aarch64/{name}-{v}.apk"
            apk = fetch(url, os.path.join(tmp, f"{name}.apk"))
            if not package_is(apk, checksum):
                sys.exit(f"pin-alpine: {url} is not the package the signed index names")
            rows.append((sha256(apk), f"alpine-pkgs/{name}-{v}.apk", url))
        rows += fonts(tmp, branch, keys)

    # Write the table again below its own comments.
    with open(TABLE) as f:
        head = [line for line in f if line.startswith("#")]
    with open(TABLE, "w") as f:
        f.writelines(head)
        f.writelines("  ".join(r) + "\n" for r in rows)
    print(f"{TABLE}: Alpine {version}, {len(rows)} files")


if __name__ == "__main__":
    main()
