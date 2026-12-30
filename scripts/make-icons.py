#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Draws the engine's icons from the geometry of the mark (brand/mark.svg), without an image library.

The mark is a dark tile with two rooms cut into it; the walls that are left form an S. The menu bar's icons are template
images: black on clear, which macOS colours to suit the menu bar. The mark itself is not licensed (NOTICE.md).

    python3 -I scripts/make-icons.py

Writes to crates/host/icons:
- engine.icns: the engine's icon, in colour, which the Mac shows beside its questions.
- tray.png: the walls of the mark, for the menu bar.
- tray-dot.png: the same with a dot at its corner, while something copied in a Space could go to the Mac.
- tray-filled.png: the rooms instead of the walls, while a Space's text is on the Mac's clipboard.
- tray-mic.png, tray-mic-on.png: a microphone in outline when a Space wants to use it, filled while one does.

How it works: each pixel is looked at in 16 points, a function tells the colour of the mark at each, and the pixel gets
their average.

Where it fits:
- Run by hand when the mark changes; the icons are committed.
- scripts/engine-app.sh puts engine.icns into the bundle, and crates/host/src/alwayson.rs uses the others.
"""
import os, struct, zlib

# The colours of the tile and of its two rooms.
INK, BLUE, RED = (0x10, 0x11, 0x14), (0x60, 0xA5, 0xFA), (0xF8, 0x71, 0x71)
# The thickness of the walls, the height of a room, and the radius of a room's corners and of the tile's, as parts of
# the tile's side.
WALL, ROOM, CORNER, TILE_CORNER = 80 / 512, 136 / 512, 48 / 512, 116 / 512
SAMPLES = 4  # points that are looked at in each pixel, in each direction, so that edges are smooth

def inside_round(x, y, x0, y0, x1, y1, r):
    """Returns whether the point (x, y) is in the box from (x0, y0) to (x1, y1) with corners of radius `r`."""
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return x0 <= x <= x1 and y0 <= y <= y1 and (x - cx) ** 2 + (y - cy) ** 2 <= r * r

def colour_at(u, v, template, dot=False, filled=False):
    """Returns the colour of the mark at a point of its tile (0 to 1 in each direction), or None where it is clear.

    `template` draws it in black for the menu bar. `dot` adds the dot, and `filled` draws the rooms instead of the
    walls.
    """
    if dot:
        # A dot at the top right, inside a clear ring that sets it off from the mark.
        away = ((u - .82) ** 2 + (v - .18) ** 2) ** .5
        if away <= .26:
            return (0, 0, 0) if away <= .17 else None
    if not inside_round(u, v, 0, 0, 1, 1, TILE_CORNER):
        return None
    # Each room runs off one side of the tile, so that its corners on that side are outside and the opening is straight.
    if inside_round(u, v, WALL, WALL, 2, WALL + ROOM, CORNER):
        return ((0, 0, 0) if filled else None) if template else BLUE
    if inside_round(u, v, -1, 2 * WALL + ROOM, 1 - WALL, 1 - WALL, CORNER):
        return ((0, 0, 0) if filled else None) if template else RED
    return (None if filled else (0, 0, 0)) if template else INK

def mic_at(u, v, on):
    """Returns black where the microphone is, and None elsewhere. `on` fills its capsule."""
    ink = (0, 0, 0)
    # The capsule: all of it when the microphone is on, only its outline otherwise.
    if inside_round(u, v, .34, .02, .66, .62, .16):
        return ink if on or not inside_round(u, v, .42, .10, .58, .54, .08) else None
    # The bow under the capsule: the lower half of a ring.
    away = ((u - .5) ** 2 + (v - .46) ** 2) ** .5
    if v >= .44 and .27 <= away <= .35:
        return ink
    # The stem and the foot.
    if (.46 <= u <= .54 and .79 <= v <= .96) or inside_round(u, v, .30, .90, .70, .98, .04):
        return ink
    return None

def draw(n, template=False, dot=False, filled=False, mic=None):
    """Returns a PNG file of `n` by `n` pixels with the mark, or with a microphone if `mic` is True or False."""
    # Leave a small margin, and place the mark in the square between.
    margin = n * (0.04 if not template else 0.06)
    side = n - 2 * margin
    at = (lambda u, v: colour_at(u, v, template, dot, filled)) if mic is None else (lambda u, v: mic_at(u, v, mic))
    # A PNG row begins with a 0, for "no filter"; then each pixel has red, green, blue and how opaque it is.
    raw = bytearray()
    for y in range(n):
        raw.append(0)
        for x in range(n):
            # The pixel gets the average colour of its points that are on the mark, and is as opaque as the share of
            # those points.
            hits = [c for j in range(SAMPLES) for i in range(SAMPLES)
                    if (c := at((x + (i + .5) / SAMPLES - margin) / side, (y + (j + .5) / SAMPLES - margin) / side))]
            if hits:
                raw += bytes(round(sum(c[k] for c in hits) / len(hits)) for k in range(3))
                raw.append(round(255 * len(hits) / SAMPLES ** 2))
            else:
                raw += b"\0\0\0\0"
    # A part of a PNG file: length, name, content and checksum.
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0)) + \
        chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")

out = os.path.join(os.path.dirname(__file__), "..", "crates", "host", "icons")
os.makedirs(out, exist_ok=True)
# The engine's own icon: an .icns file is a list of PNG files, each after its name and its length with these eight bytes.
sizes = [(b"icp4", 16), (b"icp5", 32), (b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256), (b"ic09", 512)]
parts = b"".join(t + struct.pack(">I", 8 + len(p)) + p for t, n in sizes for p in [draw(n)])
with open(os.path.join(out, "engine.icns"), "wb") as f:
    f.write(b"icns" + struct.pack(">I", 8 + len(parts)) + parts)
# The menu bar's icons at 36 pixels, which is 18 points on a Retina screen.
for name, how in [("tray.png", {}), ("tray-dot.png", {"dot": True}), ("tray-filled.png", {"filled": True}),
                  ("tray-mic.png", {"mic": False}), ("tray-mic-on.png", {"mic": True})]:
    with open(os.path.join(out, name), "wb") as f:
        f.write(draw(36, template=True, **how))
