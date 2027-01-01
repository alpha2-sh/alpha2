"""Hides the color a container declares: untag.py <input> <output>. `colr` becomes `free`, Matroska's Colour a Void."""

import sys

COLOUR, VOID = b"\x55\xb0", 0xEC

source, target = sys.argv[1:]
data = bytearray(open(source, "rb").read())
if target.endswith(".webm"):
    assert data.count(COLOUR) == 1, "one Colour element"
    at = data.index(COLOUR)
    assert data[at + 2] & 0x80, "a one-byte size"
    data[at : at + 3] = bytes([VOID, 0x40, data[at + 2] & 0x7F])
else:
    assert data.count(b"colr") == 1, "one colr box"
    at = data.index(b"colr")
    data[at : at + 4] = b"free"
open(target, "wb").write(data)
