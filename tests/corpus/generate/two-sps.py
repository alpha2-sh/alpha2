#!/usr/bin/env python3
"""Lists the parameter sets of another video ahead of the ones an H.264 or HEVC MP4 uses.

Usage: two-sps.py <unused.mp4> <in.mp4> <out.mp4>

The SPS and PPS of the first file get id 1 and stand first in the record of the second, whose `moov`
follows its `mdat`, as in files joined without encoding.
"""

import struct
import sys

PARENTS = [(b"moov", 8), (b"trak", 8), (b"mdia", 8), (b"minf", 8), (b"stbl", 8), (b"stsd", 16)]


def record_of(data):
    at = next(data.index(kind) for kind in (b"avcC", b"hvcC") if kind in data) - 4
    size = struct.unpack_from(">I", data, at)[0]
    return at, size, data[at + 8 : at + size]


def units(body, at, count):
    found = []
    for _ in range(count):
        size = struct.unpack_from(">H", body, at)[0]
        found.append(body[at + 2 : at + 2 + size])
        at += 2 + size
    return found, at


def renumbered(unit, header, ids_at, ids):
    payload = unit[header:].replace(b"\0\0\3", b"\0\0")
    bits = "".join(f"{byte:08b}" for byte in payload).rstrip("0")[:-1]
    assert bits[ids_at : ids_at + ids] == "1" * ids
    bits = bits[:ids_at] + "010" * ids + bits[ids_at + ids :] + "1"
    bits += "0" * (-len(bits) % 8)
    payload = bytes(int(bits[at : at + 8], 2) for at in range(0, len(bits), 8))
    escaped = bytearray()
    for byte in payload:
        if byte < 4 and escaped[-2:] == b"\0\0":
            escaped.append(3)
        escaped.append(byte)
    return unit[:header] + bytes(escaped)


def listed(sets):
    return b"".join(struct.pack(">H", len(unit)) + unit for unit in sets)


def joined(unused, used):
    if kind == b"avcC":
        sets = []
        for body in (unused, used):
            sps, at = units(body, 6, body[5] & 31)
            pps, at = units(body, at + 1, body[at])
            sets.append((sps, pps, body[at:]))
        (sps, pps, _), (own_sps, own_pps, rest) = sets
        sps = [renumbered(sps[0], 1, 24, 1)] + own_sps
        pps = [renumbered(pps[0], 1, 0, 2)] + own_pps
        return used[:5] + bytes([0xE0 | len(sps)]) + listed(sps) + bytes([len(pps)]) + listed(pps) + rest
    arrays = []
    for body in (unused, used):
        at, found = 23, {}
        for _ in range(body[22]):
            head, count = body[at], struct.unpack_from(">H", body, at + 1)[0]
            sets, at = units(body, at + 3, count)
            found[head & 63] = (head, sets)
        arrays.append(found)
    out = used[:23]
    for name, (head, sets) in arrays[1].items():
        if name == 33:
            sets = [renumbered(arrays[0][33][1][0], 2, 104, 1)] + sets
        elif name == 34:
            sets = [renumbered(arrays[0][34][1][0], 2, 0, 2)] + sets
        out += bytes([head]) + struct.pack(">H", len(sets)) + listed(sets)
    return out


unused, data = (bytearray(open(path, "rb").read()) for path in sys.argv[1:3])
assert data.index(b"mdat") < data.index(b"moov")
at, size, body = record_of(data)
kind = bytes(data[at + 4 : at + 8])
record = joined(bytes(record_of(unused)[2]), bytes(body))
grown = 8 + len(record) - size
data[at : at + size] = struct.pack(">I4s", 8 + len(record), kind) + record
start, end = 0, len(data) - grown
for name, skip in PARENTS + [(None, 0)]:
    while True:
        length, found = struct.unpack_from(">I4s", data, start)
        if name in (None, found):
            break
        start += length
    struct.pack_into(">I", data, start, length + grown)
    start += skip
open(sys.argv[3], "wb").write(data)
