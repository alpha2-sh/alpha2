#!/usr/bin/env python3
"""Declares a clean aperture (`clap`) in the video of an MP4 whose `moov` follows its `mdat`.

Usage: container-crop.py <in.mp4> <out.mp4> <top> <bottom> <left> <right>

The numbers are the rows and columns the aperture hides of the pictures.
"""

import struct
import sys

PARENTS = [(b"moov", 8), (b"trak", 8), (b"mdia", 8), (b"minf", 8), (b"stbl", 8), (b"stsd", 16)]

data = bytearray(open(sys.argv[1], "rb").read())
top, bottom, left, right = map(int, sys.argv[3:7])
assert data.index(b"mdat") < data.index(b"moov")
start, outer = 0, []
for name, skip in PARENTS:
    while True:
        length, found = struct.unpack_from(">I4s", data, start)
        if found == name:
            break
        start += length
    outer.append(start)
    start += skip
outer.append(start)
size = struct.unpack_from(">I", data, start)[0]
width, height = struct.unpack_from(">HH", data, start + 32)
aperture = [width - left - right, 1, height - top - bottom, 1, left - right, 2, top - bottom, 2]
clap = struct.pack(">I4s8i", 40, b"clap", *aperture)
data[start + size : start + size] = clap
for at in outer:
    struct.pack_into(">I", data, at, struct.unpack_from(">I", data, at)[0] + len(clap))
open(sys.argv[2], "wb").write(data)
