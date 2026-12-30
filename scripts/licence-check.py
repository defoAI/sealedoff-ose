#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Checks that the licence of every crate allows it to be part of a GPL-3.0 program, and that ours name their own.

A crate that is offered under a choice of licences passes if one of them is on the list; a crate that is under several
at once passes if all of them are.

  python3 -I scripts/licence-check.py

Asks `cargo metadata` about the workspace and the app, without the network, so the crates must have been downloaded.

Where it fits:
- Run by scripts/ci.sh in its lane `rest`, which has downloaded the crates before.
- scripts/third-party-notices.py puts the crates' licence texts in the app; NOTICE.md says what ours are under.
"""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# The licences a crate may have. Each is compatible with GPL-3.0 according to the Free Software Foundation. Read a new
# one before you add it.
COMPATIBLE = {
    "0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "CC0-1.0", "ISC", "LGPL-2.1-or-later",
    "MIT", "MIT-0", "MPL-2.0", "Unicode-3.0", "Unlicense", "Zlib",
}
# Our own crates that are under Apache-2.0. All others of ours are under GPL-3.0-only.
APACHE = {"sealedoff-spacefile", "sealedoff-tool", "sealedoff-api", "sealedoff-peer-macos"}


def allowed(expression):
    """Returns whether the licences in COMPATIBLE meet an SPDX expression, or the older form "MIT/Apache-2.0"."""
    # The words of the expression and its brackets; `at` is the place that is read next. AND binds more tightly than OR.
    tokens = re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))
    at = 0

    def either():
        """Reads terms that are joined by OR: one of them has to be allowed."""
        nonlocal at
        ok = both()
        while at < len(tokens) and tokens[at] == "OR":
            at += 1
            ok = both() or ok
        return ok

    def both():
        """Reads terms that are joined by AND: all of them have to be allowed."""
        nonlocal at
        ok = one()
        while at < len(tokens) and tokens[at] == "AND":
            at += 1
            ok = one() and ok
        return ok

    def one():
        """Reads one licence, with its exception if it has one, or an expression in brackets."""
        nonlocal at
        word = tokens[at]
        at += 1
        if word == "(":
            ok = either()
            at += 1
            return ok
        if tokens[at:at + 1] == ["WITH"]:  # an exception only ever allows more, so its name does not matter
            at += 2
        return word in COMPATIBLE

    return either()


def main():
    """Checks every crate of the workspace, and lists all that are wrong."""
    bad = []
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--manifest-path", ROOT / "Cargo.toml"],
        check=True, capture_output=True, text=True).stdout
    for p in json.loads(out)["packages"]:
        licence = p["license"] or "none stated"
        # A crate without a source is one of ours. Its licence has to be stated, and be the right one.
        if p["source"] is None:
            ours = "Apache-2.0" if p["name"] in APACHE else "GPL-3.0-only"
            if licence != ours:
                bad.append(f"{p['name']} says {licence}; it is {ours} (NOTICE.md)")
        elif not allowed(licence):
            bad.append(f"{p['name']} {p['version']}: {licence} is not on the list of licences GPL-3.0 allows")
    if bad:
        sys.exit("licences:\n  " + "\n  ".join(sorted(set(bad))))
    print("licences: every crate may go into a GPL-3.0 program")


if __name__ == "__main__":
    main()
