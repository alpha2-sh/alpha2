#!/usr/bin/env python3
"""Leaves the parameter sets, shape and color of an H.264 or HEVC MP4 to its packets.

Usage: strip-sets.py <in.mp4> <out.mp4>

The input's packets repeat the parameter sets. The record keeps its fixed fields and lists none, the
sample entry becomes `avc3` or `hev1`, the `pasp` and `colr` boxes become `free`, and the track header
has the size of the samples.
"""

import struct
import sys

data = bytearray(open(sys.argv[1], "rb").read())
entries = data.index(b"stsd")
hevc = data.find(b"avcC") < 0
kind = b"hvcC" if hevc else b"avcC"
at = data.index(kind) - 4
size = struct.unpack_from(">I", data, at)[0]
fields = data[at + 8 : at + size]
fields = fields[:22] + b"\0" if hevc else fields[:5] + b"\xe0\0"
record = struct.pack(">I4s", 8 + len(fields), kind) + fields
free = size - len(record)
data[at : at + size] = record + struct.pack(">I4s", free, b"free") + bytes(free - 8)
entry = next(data.index(name, entries) for name in (b"avc1", b"hvc1", b"hev1") if name in data[entries:at])
data[entry : entry + 4] = b"hev1" if hevc else b"avc3"
header = data.index(b"tkhd") - 4
end = header + struct.unpack_from(">I", data, header)[0]
width, height = struct.unpack_from(">2H", data, entry + 28)
data[end - 8 : end] = struct.pack(">2I", width << 16, height << 16)
for box in (b"pasp", b"colr"):
    found = data.find(box, entries)
    if found > 0:
        data[found : found + 4] = b"free"
open(sys.argv[2], "wb").write(data)
