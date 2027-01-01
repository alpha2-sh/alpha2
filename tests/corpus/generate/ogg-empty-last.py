#!/usr/bin/env python3
"""Ends the last page of an Ogg file with an empty packet, as older FFmpeg versions end FLAC in Ogg.

Usage: ogg-empty-last.py <input.ogg> <output.ogg>
"""

import struct
import sys


def crc32(data):
    crc = 0
    for byte in data:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x04C11DB7) if crc & 0x80000000 else crc << 1
            crc &= 0xFFFFFFFF
    return crc


data = open(sys.argv[1], "rb").read()
at = 0
while True:
    count = data[at + 26]
    following = at + 27 + count + sum(data[at + 27 : at + 27 + count])
    if following == len(data):
        break
    at = following
header = data[at : at + 22] + bytes(4) + bytes([count + 1])
last = header + data[at + 27 : at + 27 + count] + bytes(1) + data[at + 27 + count :]
last = last[:22] + struct.pack("<I", crc32(last)) + last[26:]
open(sys.argv[2], "wb").write(data[:at] + last)
