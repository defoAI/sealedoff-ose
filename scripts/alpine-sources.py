#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Gathers the source code of the software that the Space image takes from Alpine Linux.

SealedOff ships GPL software inside its Space image, so whoever has the app may ask for the source of that software, and
we have to be able to give it. For each Alpine package in the image that is its build recipe, with patches and settings,
at the commit the package was built from, and every source file the recipe names.

  python3 -I scripts/alpine-sources.py <out.tar>     gathers and checks the source, and writes the archive
  python3 -I scripts/alpine-sources.py --licences    writes scripts/licences/alpine.json instead: the licence texts
                                                     for scripts/third-party-notices.py

Needs the files of scripts/build-guest-kernel.sh in .cache. Downloads are kept in .cache/alpine-sources. Nothing that is
downloaded is run.

How it works:
1. The image's own package data says which recipe and which commit each package was built from. For the kernel, the
   commit is looked up in the history of its recipe.
2. Each recipe is fetched at that commit from Alpine's GitLab.
3. Each source file is fetched from Alpine's server and checked by the SHA-512 in the recipe.
4. Everything goes into one tar file with a README.

Where it fits:
- Run by scripts/alpine-sources-kept.sh, which keeps the archive for the releases of the app.
- With --licences, run by hand after scripts/pin-alpine.py.
"""
import hashlib
import io
import json
import os
import re
import sys
import tarfile
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Where downloads are kept, so that a second run does not repeat them. The folder .cache/alpine has the image's files.
CACHE = os.path.join(ROOT, ".cache")
KEPT = os.path.join(CACHE, "alpine-sources")
# The file that --licences writes, and the address of Alpine's build recipes.
LICENCES = os.path.join(ROOT, "scripts", "licences", "alpine.json")
APORTS = "https://gitlab.alpinelinux.org/alpine/aports"
# The pinned files of the image, as paths under .cache, and the names of the font packages.
with open(os.path.join(ROOT, "scripts", "alpine-inputs.sha256")) as _f:
    INPUTS = [line.split()[1] for line in _f if line.strip() and not line.startswith("#")]
with open(os.path.join(ROOT, "scripts", "space-fonts.txt")) as _f:
    FONTS = {line.split()[0] for line in _f if line.strip() and not line.startswith("#")}
# Alpine's version from the name of the minirootfs, such as 3.24.3, and the series it belongs to, such as 3.24.
VERSION = next(p for p in INPUTS if "minirootfs" in p).split("-")[2]
SERIES = VERSION.rsplit(".", 1)[0]


def fetch(url, name):
    """Downloads `url` to `name` in KEPT, unless it is there already, and returns its path."""
    path = os.path.join(KEPT, name)
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        req = urllib.request.Request(url, headers={"User-Agent": "alpine-sources/1"})
        with urllib.request.urlopen(req, timeout=120) as r, open(path + ".part", "wb") as h:
            while block := r.read(1 << 20):
                h.write(block)
        os.rename(path + ".part", path)
    return path


def kernel():
    """Returns the version of the image's kernel package, and the commit of Alpine's recipe that has this version."""
    # The modules' folder is named after the kernel, such as 6.18.58-0-virt. That is the package version 6.18.58-r0.
    (kver,) = os.listdir(os.path.join(CACHE, "alpine", "mods", "modules"))
    version, rel = kver.rsplit("-virt", 1)[0].rsplit("-", 1)
    # Go through the commits that changed the kernel's recipe, newest first, until one has this version.
    url = (f"{APORTS.replace('/alpine/aports', '')}/api/v4/projects/alpine%2Faports/repository/"
           f"commits?ref_name={SERIES}-stable&path=main/linux-lts/APKBUILD&per_page=100")
    with open(fetch(url, f"linux-lts-commits-{version}-r{rel}.json"), encoding="utf-8") as h:
        commits = json.load(h)
    for c in commits:
        text = recipe("linux-lts", c["id"])["APKBUILD"].decode()
        if f"\npkgver={version}\n" in text and f"\npkgrel={rel}\n" in text:
            return f"{version}-r{rel}", c["id"]
    sys.exit(f"alpine-sources: no recipe for linux-lts {version}-r{rel} on {SERIES}-stable")


def packages():
    """Returns {recipe: (version, commit, names of the shipped packages built from it)}.

    One recipe can make several packages. Stops the script if two of them come from different commits.
    """
    out = {}

    def add(name, version, origin, commit):
        """Notes that the package `name` was built from the recipe `origin` at `commit`."""
        have = out.setdefault(origin, (version, commit, set()))
        if have[:2] != (version, commit):
            sys.exit(f"alpine-sources: {origin} was built from two commits")
        have[2].add(name)

    # The minirootfs: its package database names each package (P), its version (V), its recipe (o) and the commit (c).
    mini = os.path.join(CACHE, "alpine", f"alpine-minirootfs-{VERSION}-aarch64.tar.gz")
    with tarfile.open(mini) as t:
        db = t.extractfile("./lib/apk/db/installed").read().decode()
    for block in db.split("\n\n"):
        f = {line[0]: line[2:] for line in block.splitlines() if line[1:2] == ":" and line[0] in "PVoc"}
        if "P" in f:
            add(f["P"], f["V"], f["o"], f["c"])
    # The packages that are added to the minirootfs name the same in their .PKGINFO.
    for apk in (p for p in INPUTS if p.endswith(".apk")):
        info = os.path.join(CACHE, "alpine-pkgs", os.path.basename(apk)[: -len(".apk")], ".PKGINFO")
        with open(info, encoding="utf-8") as h:
            f = dict(line.rstrip("\n").split(" = ", 1) for line in h if " = " in line)
        if f["pkgname"] in FONTS:
            # The fonts' licence asks for its text and the copyright lines, but not for the source, so none is gathered.
            # That holds only for this licence.
            if f["license"] != "OFL-1.1":
                sys.exit(f"alpine-sources: {f['pkgname']} is under {f['license']}, not OFL-1.1: its source may be owed")
            continue
        add(f["pkgname"], f["pkgver"], f["origin"], f["commit"])
    # The kernel is not installed as a package, so nothing in the image names its commit.
    version, commit = kernel()
    add("linux-virt", version, "linux-lts", commit)
    return out


def recipe(origin, commit):
    """Returns the folder of Alpine's recipe `origin` at `commit`, as {file name: bytes}."""
    path = fetch(f"{APORTS}/-/archive/{commit}/aports-{commit}.tar.gz?path=main/{origin}",
                 f"recipes/{origin}-{commit}.tar.gz")
    files = {}
    with tarfile.open(path) as t:
        for m in t:
            if m.isfile() and f"/main/{origin}/" in m.name:
                files[m.name.split(f"/main/{origin}/", 1)[1]] = t.extractfile(m).read()
    if "APKBUILD" not in files:
        sys.exit(f"alpine-sources: no recipe for {origin} at {commit}")
    return files


def sources(origin, files):
    """Returns [(name, path)] of the source files that the recipe fetches.

    Every file the recipe names is checked by its SHA-512, also those in its own folder. `files` is that folder.
    """
    text = files["APKBUILD"].decode()
    sums = re.search(r'^sha512sums="\n?(.*?)"', text, re.S | re.M)
    out = []
    # Each line is a SHA-512 and a file name. A file that is not in the recipe's folder, Alpine keeps on its own server.
    for line in (sums.group(1).splitlines() if sums else []):
        if not line.strip():
            continue
        want, name = line.split()
        if name in files:
            got = hashlib.sha512(files[name]).hexdigest()
        else:
            path = fetch(f"https://distfiles.alpinelinux.org/distfiles/v{SERIES}/{name}", f"files/{name}")
            with open(path, "rb") as h:
                got = hashlib.file_digest(h, "sha512").hexdigest()
            out.append((name, path))
        if got != want:
            sys.exit(f"alpine-sources: {origin}: {name} is not the file its recipe names")
    return out


# The names of the files that hold a licence or a copyright notice.
LICENCE_FILE = re.compile(r"(?i)^(licen[cs]e|copying|copyright|notice)([._-].*)?$")


def licence_texts(files, fetched):
    """Returns {file name: text} of the licence files at the top of a package's sources and in its recipe."""
    out = {n: b.decode("utf-8", "replace") for n, b in files.items() if LICENCE_FILE.match(n)}
    for _, path in fetched:
        if not tarfile.is_tarfile(path):
            continue
        with tarfile.open(path) as t:
            for m in t:
                parts = m.name.removeprefix("./").split("/")
                # The top folder of the archive counts as one part of the path. Only the kernel has its licences deeper,
                # in LICENSES/preferred.
                top = len(parts) == 2 or (len(parts) == 4 and parts[1:3] == ["LICENSES", "preferred"])
                if m.isfile() and top and (LICENCE_FILE.match(parts[-1]) or len(parts) == 4):
                    out["/".join(parts[1:])] = t.extractfile(m).read().decode("utf-8", "replace")
    return out


def main():
    """Gathers the source of every package, then writes the archive, or with --licences the licence texts."""
    args = sys.argv[1:]
    if len(args) != 1:
        sys.exit(__doc__)
    # For each recipe, gather its folder and the files it names. This stops at the first file that fails its check.
    found, texts = [], {}
    for origin, (version, commit, names) in sorted(packages().items()):
        files = recipe(origin, commit)
        fetched = sources(origin, files)
        found.append((origin, version, commit, names, files, fetched))
        print(f"{origin} {version}: recipe {commit[:12]}, {len(fetched)} source files", flush=True)
        if args[0] == "--licences":
            texts[origin] = licence_texts(files, fetched)
    # With --licences, write the texts and stop here.
    if args[0] == "--licences":
        os.makedirs(os.path.dirname(LICENCES), exist_ok=True)
        with open(LICENCES, "w", encoding="utf-8") as h:
            json.dump(texts, h, indent=1, ensure_ascii=False, sort_keys=True)
            h.write("\n")
        for o, t in texts.items():
            print(o, {n: len(x) for n, x in t.items()})
        return
    # The archive has a README, and a folder for each recipe with its source files in distfiles/.
    top = f"sealedoff-alpine-{VERSION}-sources"
    readme = [f"The source of the Alpine Linux {VERSION} packages inside SealedOff's Spaces.", "",
              "Each folder holds Alpine's build recipe, patches and settings at the commit the",
              "package was built from, and in distfiles/ the source files the recipe names.",
              "Build one with Alpine's abuild (https://wiki.alpinelinux.org/wiki/Abuild_and_Helpers).", ""]
    readme += [f"{o} {v}: {', '.join(sorted(n))} (aports {c})" for o, v, c, n, _, _ in found]
    # It is written under another name and renamed at the end, so that a half-written archive is never taken for a whole
    # one.
    with tarfile.open(args[0] + ".part", "w") as t:
        def put(name, data):
            """Adds a file with these bytes to the archive."""
            i = tarfile.TarInfo(f"{top}/{name}")
            i.size = len(data)
            i.mode = 0o644
            t.addfile(i, io.BytesIO(data))
        put("README", ("\n".join(readme) + "\n").encode())
        for origin, _, _, _, files, fetched in found:
            for name, data in sorted(files.items()):
                put(f"{origin}/{name}", data)
            for name, path in fetched:
                i = tarfile.TarInfo(f"{top}/{origin}/distfiles/{name}")
                i.size = os.path.getsize(path)
                i.mode = 0o644
                with open(path, "rb") as h:
                    t.addfile(i, h)
    os.rename(args[0] + ".part", args[0])
    print(f"wrote {args[0]}, {os.path.getsize(args[0]) >> 20} MB")


if __name__ == "__main__":
    main()
