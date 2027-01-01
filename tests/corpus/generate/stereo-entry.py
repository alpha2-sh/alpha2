#!/usr/bin/env python3
"""Writes an MP4 of one sound track whose sample entry states two channels.

Usage: stereo-entry.py <in.mp4> <out.mp4>

ETSI TS 102 366 F.3 and F.5 have readers ignore that number for AC-3 and E-AC-3.
"""

import sys

data = bytearray(open(sys.argv[1], "rb").read())
assert data.count(b"stsd") == 1
entry = data.index(b"stsd") + 12
assert data[entry + 4 : entry + 8] in (b"ac-3", b"ec-3", b"mp4a")
data[entry + 24 : entry + 26] = (2).to_bytes(2, "big")
open(sys.argv[2], "wb").write(data)
