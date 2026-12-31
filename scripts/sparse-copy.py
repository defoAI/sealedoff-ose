#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Copies a bundle and leaves out what is only zeros in its files.

The two disks of the Space image are files of 8 GB with about 200 MB in them. A disk image hands them out in full, and
whatever then reads or signs them there goes through 16 GB. In a copy made by this script the empty parts take no room
and no time, and every file reads the same.

    python3 -I scripts/sparse-copy.py <bundle> <new bundle>

Where it fits: scripts/sign-engine-dmg.sh and make_dmg in scripts/lib.sh.
"""
import os
import pathlib
import stat
import sys

PIECE = 1 << 20
EMPTY = bytes(PIECE)


def copy(source, target):
    """Copies a file, a link or a folder with everything in it."""
    kind = source.lstat()
    if stat.S_ISLNK(kind.st_mode):
        target.symlink_to(os.readlink(source))
        return
    if stat.S_ISDIR(kind.st_mode):
        target.mkdir()
        for inside in sorted(source.iterdir()):
            copy(inside, target / inside.name)
    elif stat.S_ISREG(kind.st_mode):
        with open(source, "rb", buffering=0) as read, open(target, "xb", buffering=0) as write:
            length = 0
            while piece := read.read(PIECE):
                if piece != EMPTY[: len(piece)]:
                    write.seek(length)
                    # A raw file may take less than it is given.
                    rest = memoryview(piece)
                    while rest:
                        rest = rest[write.write(rest):]
                length += len(piece)
            write.truncate(length)
    else:
        sys.exit(f"sparse-copy: {source} is no file, link or folder")
    target.chmod(stat.S_IMODE(kind.st_mode))


if __name__ == "__main__":
    if len(sys.argv) != 3 or not pathlib.Path(sys.argv[1]).is_dir() or pathlib.Path(sys.argv[2]).exists():
        sys.exit("usage: scripts/sparse-copy.py <bundle> <new bundle>")
    copy(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]))
