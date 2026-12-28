#!/usr/bin/env python3
"""Writes an HEVC MP4 or MOV whose base layer's SPS says BT.709.

Usage: hevc-tag-bt709.py <in.mov> <out.mov>

The input must have one `hvcC` whose base layer SPS describes its color as unspecified (H.265
E.2.1: `colour_primaries`, `transfer_characteristics` and `matrix_coeffs` 2) in limited range.
"""

import sys

SPS = 33
UNSPECIFIED = "00000010" * 3
BT709 = "00000001" * 3


def tagged(nal):
    bits = "".join(f"{byte:08b}" for byte in nal)
    signal = [
        at
        for at in range(len(bits) - 30)
        if bits[at] == "1" and bits[at + 4 : at + 6] == "01" and bits[at + 6 : at + 30] == UNSPECIFIED
    ]
    assert len(signal) == 1, signal
    at = signal[0] + 6
    bits = bits[:at] + BT709 + bits[at + 24 :]
    return bytes(int(bits[at : at + 8], 2) for at in range(0, len(bits), 8))


data = bytearray(open(sys.argv[1], "rb").read())
assert data.count(b"hvcC") == 1
record = data.index(b"hvcC") + 4
at = record + 23
found = 0
for _ in range(data[record + 22]):
    kind = data[at] & 63
    count = int.from_bytes(data[at + 1 : at + 3], "big")
    at += 3
    for _ in range(count):
        start = at + 2
        at = start + int.from_bytes(data[at:start], "big")
        layer = int.from_bytes(data[start : start + 2], "big") >> 3 & 63
        if kind == SPS and layer == 0:
            data[start:at] = tagged(data[start:at])
            found += 1
assert found == 1
open(sys.argv[2], "wb").write(data)
