#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Checks that no document links to a missing file, and that no document or comment names one.

  python3 -I scripts/check-doc-links.py    exit 1 and a list if one does

Two things are looked for: relative links in Markdown, and paths such as docs/README.md that begin with a folder of this
repository, in documents and in source files. A link to a website is not followed.

Where it fits: run by scripts/ci.sh in its lane `rest`.
"""
import os
import re
import subprocess
import sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
# The kinds of file that are read.
READ = (".md", ".rs", ".js", ".mjs", ".py", ".sh", ".toml", ".yml", ".m", ".h", ".swift")
# Paths in tests that only exist inside a made-up Space file.
MADE_UP = {"docs/a.txt", "docs/note.txt"}
# A path that begins with one of the repository's folders and ends in a file name of a kind we have.
PATH = re.compile(r"(?<![\w./-])((?:app|crates|scripts|docs|release)/[\w./-]+\."
                  r"(?:rs|js|mjs|sh|py|md|m|h|swift|toml|json|css|html|txt|yml))\b")


def broken():
    """Yields "file: path" for each link or path that leads to no file."""
    listed = subprocess.run(["git", "ls-files"], cwd=ROOT, check=True, capture_output=True, text=True)
    # A file that is listed by git but was deleted on this Mac is left out.
    for name in listed.stdout.splitlines():
        if not name.endswith(READ) or not os.path.exists(os.path.join(ROOT, name)):
            continue
        with open(os.path.join(ROOT, name), encoding="utf-8") as f:
            text = f.read()
        # The links of a Markdown document, without those to a website or a mail address.
        if name.endswith(".md"):
            for link in re.findall(r"\]\(([^)\s#]+)(?:#[^)]*)?\)", text):
                if "://" in link or link.startswith("mailto:"):
                    continue
                if not os.path.exists(os.path.normpath(os.path.join(ROOT, os.path.dirname(name), link))):
                    yield f"{name}: {link}"
        # The paths that are named in the text, in a comment as well as in a document.
        for path in sorted(set(PATH.findall(text)) - MADE_UP):
            if not os.path.exists(os.path.join(ROOT, path)):
                yield f"{name}: {path}"


def main():
    """Fails with a list of what is broken."""
    bad = list(broken())
    if bad:
        sys.exit("these lead to nothing:\n  " + "\n  ".join(bad))


if __name__ == "__main__":
    main()
