#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Checks that every way into or out of the app is known, and is listed with its reason.

Outside its own window, SealedOff should be reached in one way only: by the connection for assistants, which the user
turns on (docs/security-model.md). Code that opens a socket, listens for events, starts a program or reads the
environment could be a second door. So each such line in the shipped code has an entry in scripts/one-door.kept that
says why it is none. This makes a new way a decision instead of an accident. It is a search for known names in the code,
and proves nothing.

  python3 -I scripts/one-door.py    exit 1 and a list if a way is not in one-door.kept, or an entry matches nothing

How it works:
1. Every Rust and Objective-C file is searched for the calls in WAYS, without its tests and comments.
2. Each find has to match an entry of one-door.kept, and each entry has to match a find.

Where it fits: run by scripts/ci.sh in its lane `rest`.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
KEPT = ROOT / "scripts/one-door.kept"
# Code that is not in the Mac app: tools that are run from a checkout, what runs inside a Space, and the journeys, which
# only a test build has.
OUT = ("crates/cli/", "crates/guest-", "crates/devlog/", "crates/helper-apple/", "crates/image/", "crates/tool/", "crates/host/src/journeys/")
# What counts as a way in or out, by its kind: "listens" takes connections, "hears" gets events and messages from other
# programs, "starts" runs another program or opens an address, "reads" uses the environment or the arguments.
WAYS = {
    "listens": r"(?:Unix|Tcp)Listener::bind|UdpSocket::bind|libc::listen\(|(?<![\w:.])listen\(\w+, \w+\)|NSXPCListener|xpc_connection_create|bootstrap_check_in|CFMessagePortCreateLocal|NSConnection\b|nw_listener",
    "hears": r"NSDistributedNotificationCenter|CFNotificationCenterGetD|NSAppleEventManager|setServicesProvider|servicesProvider\s*=|RunEvent::Opened",
    "starts": r"Command::new\(|\bNSTask\b|posix_spawn|NSAppleScript|openURL",
    "reads": r"env::(?:var|var_os|vars|vars_os|args|args_os)\b|\bgetenv\(|processInfo\.(?:environment|arguments)",
}

def tests_from(text):
    """Returns the place in a file's text where its tests begin. In this repository they are at the end."""
    m = re.search(r"^#\[cfg\(test\)\]\nmod \w+ \{", text, re.M)
    return m.start() if m else len(text)


def found():
    """Yields every way in or out as (kind, file, line of code)."""
    for p in sorted((ROOT / "crates").rglob("*")):
        rel = p.relative_to(ROOT).as_posix()
        if p.suffix not in (".rs", ".m") or rel.startswith(OUT) or "/target/" in rel or "/tests/" in rel:
            continue
        if p.name in ("build.rs",) or p.name.endswith("_tests.rs") or p.name.startswith("fake-"):
            continue
        # Look at every line of code before the file's tests, without comments.
        text = p.read_text()
        for line in text[: tests_from(text)].splitlines():
            if line.lstrip().startswith(("//", "///")):
                continue
            for way, looks in WAYS.items():
                if re.search(looks, line):
                    yield way, rel, line.strip()


def main():
    """Compares what was found with the entries of one-door.kept."""
    # Read the list. Each entry also keeps its line number and whether anything matched it.
    kept = []
    for n, line in enumerate(KEPT.read_text().splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = [x.strip() for x in line.split(" | ")]
        if len(parts) != 4 or not parts[3]:
            sys.exit(f"one-door.kept:{n}: a line is: way | file | words in the line | why")
        kept.append([*parts, n, False])
    # Compare: a way that is not on the list is wrong, and so is an entry that nothing matches any more.
    bad = []
    for way, rel, line in found():
        hit = next((k for k in kept if k[0] == way and k[1] == rel and k[2] in line), None)
        if hit:
            hit[5] = True
        else:
            bad.append(f"{rel}: {way}: {line}")
    bad += [f"scripts/one-door.kept:{k[4]}: matches nothing now: {k[1]} {k[2]}" for k in kept if not k[5]]
    if bad:
        print("\n".join(bad))
        sys.exit("one-door: a way in or out of the app that is not on scripts/one-door.kept")
    print(f"one-door: {len(kept)} kept ways, and the assistant's door")


if __name__ == "__main__":
    main()
