#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Prints the commands that give every file in the Space image to root.

The image is built by a normal user on a Mac, so its files would belong to that user. debugfs, a tool for ext4
filesystems, changes the owner and the mode inside the finished image, and needs no root rights for it. It reads one
command a line and has no way to escape a quote. A file name with a quote or a line break could therefore add a command
of its own, such as `dump`, which writes any file on this Mac. A name like that stops the build.

  python3 -I scripts/image-owners.py <minirootfs.tar.gz> <root folder>    prints the commands for debugfs

How it works:
1. The modes come from Alpine's tarball, because unpacking it as a normal user loses some, such as setuid.
2. For everything in the root folder, commands set the owner and the group to root, and the mode.

Where it fits:
- Called by scripts/build-space-image.sh for base.img.
- Tested by scripts/alpine-inputs-test.sh with file names that must be refused.
"""
import os
import sys
import tarfile


def quoted(name):
    """Returns `name` in quotes for debugfs. Stops the script if debugfs could read the name as something else."""
    if any(c in '"\\' or not c.isprintable() for c in name):
        sys.exit(f"image-owners: a file name debugfs could read as a command: {name!a}")
    return f'"{name}"'


def main():
    """Prints the commands only after every name was checked."""
    tar, root = sys.argv[1], sys.argv[2]
    # The modes from the tarball. A tar entry has only the permissions, so the kind of file is added: folder, link or
    # file.
    modes = {}
    with tarfile.open(tar) as t:
        for m in t.getmembers():
            name = "/" + m.name.lstrip("./")
            kind = 0o040000 if m.isdir() else 0o120000 if m.issym() else 0o100000
            modes[name] = kind | m.mode
    # What the build added to the folder is not in the tarball. It keeps the mode it has on this Mac.
    for dirpath, dirs, files in os.walk(root):
        for n in dirs + files:
            full = os.path.join(dirpath, n)
            name = "/" + os.path.relpath(full, root)
            if name not in modes and not os.path.islink(full):
                st = os.lstat(full)
                modes[name] = st.st_mode
    # The commands: the owner and the group of everything, and the mode of everything but links.
    out = ["sif / uid 0", "sif / gid 0"]
    for name, mode in sorted(modes.items()):
        q = quoted(name)
        if os.path.lexists(os.path.join(root, name.lstrip("/"))):
            out += [f"sif {q} uid 0", f"sif {q} gid 0"]
            if (mode & 0o170000) != 0o120000:
                out.append(f"sif {q} mode 0{mode:o}")
    print("\n".join(out))


if __name__ == "__main__":
    main()
