#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Checks that every source file begins as docs/code-comments.md says: copyright, licence, what it does, where it fits.

    python3 -I scripts/source-headers.py            fail on a file without them (the gate)
    python3 -I scripts/source-headers.py --write    put the two lines on top where they are missing

The description is written by hand, right after the two lines (`//!` in Rust, a docstring in Python). It has to say
something, and to have the line `Where it fits:`. The Space file format, its tool and what
an app around the engine shares with it are Apache-2.0, everything else is GPL-3.0.

Where it fits: run by scripts/ci.sh in its lane `rest`."""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# The copyright line, and the folders that are under Apache-2.0.
OWNER = "Copyright (c) 2026 DefoAI UG (haftungsbeschränkt)."
APACHE = ("crates/spacefile/", "crates/tool/", "crates/api/", "crates/peer-macos/")
# The file endings by how their language writes a comment: with //, with #, or in blocks.
SLASHES, HASHES = ("rs", "swift", "m", "h", "js", "mjs"), ("py", "sh")
BLOCKS = {"css": ("/* ", " */"), "html": ("<!-- ", " -->")}
# What has to stay the first line of a file: `#!` in a script, the doctype in a page.
FIRST = re.compile(r"(?:#!/[^\n]*|<!doctype html>)\n", re.I)
# How a comment begins in any of these languages, and its first words. In Objective-C `#import` is no comment.
COMMENT = re.compile(r"\s*(?://[/!]?|/\*+|<!--|#(?!import|include|!)|r?\"\"\")\s*(.*)")
# A first line that is shorter than this does not count as a description.
SAYS = 20


def header(name):
    """Returns the two header lines as the language of the file `name` writes them, or None if it is no source file."""
    kind = name.rsplit(".", 1)[-1]
    licence = "SPDX-License-Identifier: " + ("Apache-2.0" if name.startswith(APACHE) else "GPL-3.0-only")
    if kind in BLOCKS:
        before, after = BLOCKS[kind]
        return f"{before}{OWNER}\n   {licence}{after}\n"
    mark = "//" if kind in SLASHES else "#" if kind in HASHES else None
    return mark and f"{mark} {OWNER}\n{mark} {licence}\n"


def main():
    """Checks every file that git lists, and with --write adds the header lines where they are missing."""
    write, wrong = "--write" in sys.argv[1:], []
    names = subprocess.run(["git", "ls-files"], cwd=ROOT, capture_output=True, text=True, check=True).stdout.split("\n")
    for name in names:
        # A file whose language has no header, or that was deleted on this Mac, is left out.
        path, top = ROOT / name, header(name) if "." in name else None
        if not top or not path.is_file():
            continue
        text = path.read_text(encoding="utf-8")
        # The two header lines, which --write puts on top.
        first = FIRST.match(text)
        start = first.end() if first else 0
        if not text.startswith(top, start):
            if not write:
                wrong.append(f"{name}: the copyright and licence lines are not on top")
                continue
            text = text[:start] + top + "\n" + text[start:].lstrip("\n")
            path.write_text(text, encoding="utf-8")
        # The description below them.
        said = COMMENT.match(text, start + len(top))
        if not said or len(said.group(1)) < SAYS:
            wrong.append(f"{name}: nothing says what this file is for")
        elif "Where it fits:" not in text[:6000]:
            wrong.append(f"{name}: the top does not say where this file fits (docs/code-comments.md)")
    if wrong:
        sys.exit("source headers:\n  " + "\n  ".join(wrong))


if __name__ == "__main__":
    main()
