#!/usr/bin/env python3
"""Joins Ogg files end to end, each under a serial number of its own (RFC 3533, 4).

Usage: chain-ogg.py <output.oga> <input.ogg>...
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


def with_serial(data, serial):
    out = []
    at = 0
    while at < len(data):
        count = data[at + 26]
        end = at + 27 + count + sum(data[at + 27 : at + 27 + count])
        page = data[at : at + 14] + struct.pack("<I", serial) + data[at + 18 : at + 22] + bytes(4) + data[at + 26 : end]
        out.append(page[:22] + struct.pack("<I", crc32(page)) + page[26:])
        at = end
    return b"".join(out)


with open(sys.argv[1], "wb") as out:
    for serial, path in enumerate(sys.argv[2:], 1):
        with open(path, "rb") as link:
            out.write(with_serial(link.read(), serial))
