#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Makes the list of endings that no website's name may consist of: crates/spacefile/src/endings.txt.

A Space file may ask to reach a site "and everything under it". That is fine for acme.example, but not for co.uk, where
everybody can register a name. The Public Suffix List names such endings.

  python3 -I scripts/public-endings.py <public_suffix_list.dat>

The list is at https://publicsuffix.org/list/public_suffix_list.dat (Mozilla Public License 2.0). Run this again before
a release, and commit the file it writes.

Only the rules in plain ASCII are kept, one a line. Names in other scripts are refused before the list is looked at.

Where it fits: run by hand. crates/spacefile/src/words.rs has the list built in and looks names up in it.
"""
import sys
from pathlib import Path

# The list this script writes.
OUT = Path(__file__).resolve().parent.parent / "crates/spacefile/src/endings.txt"


def main() -> None:
    """Reads the list that was given, and writes its rules sorted, below the licence and the list's version."""
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    lines = Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
    # The list names its own version, which is kept in the file that is written.
    version = next((l[3:].strip() for l in lines if l.startswith("// VERSION:")), "VERSION: unknown")
    rules = set()
    # Keep the first word of each line, unless it is a comment or is not in plain ASCII.
    for line in lines:
        rule = line.split()[0] if line.split() else ""
        if not rule or rule.startswith("//"):
            continue
        if not all(c.isascii() and (c.isalnum() or c in "-.*!") for c in rule):
            continue
        rules.add(rule.lower())
    head = [
        "// The Public Suffix List's rules in plain ASCII (scripts/public-endings.py).",
        "// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.",
        "// If a copy of the MPL was not distributed with this file, You can obtain one at",
        "// https://mozilla.org/MPL/2.0/. The list itself: https://publicsuffix.org/list/",
        f"// {version}",
    ]
    OUT.write_text("\n".join(head + sorted(rules)) + "\n", encoding="ascii")
    print(f"{OUT}: {len(rules)} rules, {version}")


if __name__ == "__main__":
    main()
