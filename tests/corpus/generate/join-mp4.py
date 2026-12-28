#!/usr/bin/env python3
"""Joins two video-only MP4 files without encoding, as editors that join recordings do.

Usage: join-mp4.py <first.mp4> <second.mp4> <out.mp4>

Both inputs come from FFmpeg's muxer with one track, the same time scale and picture size, and no
reordered frames. The output's track has both sample entries, and `stsc` names each for its half.
"""

import struct
import sys

STBL = [b"moov", b"trak", b"mdia", b"minf", b"stbl"]
DURATION_AT = {b"mvhd": 24, b"tkhd": 28, b"mdhd": 24}


def boxes(data, start, end):
    at = start
    while at < end:
        size, kind = struct.unpack_from(">I4s", data, at)
        yield at, size, kind
        at += size


def find(data, start, end, path):
    for at, size, kind in boxes(data, start, end):
        if kind == path[0]:
            if len(path) == 1:
                return data[at + 8 : at + size]
            return find(data, at + 8, at + size, path[1:])
    raise SystemExit(f"missing {path}")


def words(table, at, count):
    return list(struct.unpack_from(f">{count}I", table, at))


class File:
    def __init__(self, path):
        self.data = open(path, "rb").read()

        def table(kind):
            return find(self.data, 0, len(self.data), [*STBL, kind])

        self.entry = table(b"stsd")[8:]
        constant, self.count = words(table(b"stsz"), 4, 2)
        assert constant == 0
        self.sizes = words(table(b"stsz"), 12, self.count)
        self.stts = table(b"stts")[8:]
        self.ticks = sum(count * delta for count, delta in struct.iter_unpack(">II", self.stts))
        self.sync = words(table(b"stss"), 8, words(table(b"stss"), 4, 1)[0])
        chunks, offset = words(table(b"stco"), 4, 2)
        assert chunks == 1
        self.samples = self.data[offset : offset + sum(self.sizes)]


def box(kind, payload):
    return struct.pack(">I4s", 8 + len(payload), kind) + payload


def table(kind, count, *values):
    return box(kind, struct.pack(f">II{len(values)}I", 0, count, *values))


def main(first, second, out):
    a, b = File(first), File(second)
    ftyp = box(b"ftyp", find(a.data, 0, len(a.data), [b"ftyp"]))
    start = len(ftyp) + 8
    sync = a.sync + [a.count + number for number in b.sync]
    runs = a.stts + b.stts
    tables = {
        b"stsd": box(b"stsd", struct.pack(">II", 0, 2) + a.entry + b.entry),
        b"stts": box(b"stts", struct.pack(">II", 0, len(runs) // 8) + runs),
        b"stss": table(b"stss", len(sync), *sync),
        b"stsc": table(b"stsc", 2, 1, a.count, 1, 2, b.count, 2),
        b"stsz": table(b"stsz", 0, a.count + b.count, *a.sizes, *b.sizes),
        b"stco": table(b"stco", 2, start, start + sum(a.sizes)),
    }

    def rebuild(data, path):
        inner = b""
        for at, size, kind in boxes(data, 0, len(data)):
            payload = data[at + 8 : at + size]
            if [*path, kind] == STBL[: len(path) + 1]:
                inner += rebuild(payload, [*path, kind])
            elif path == STBL:
                inner += tables.get(kind, b"")
            elif kind in DURATION_AT:
                place = DURATION_AT[kind] - 8
                duration = words(payload, place, 1)[0] * (a.ticks + b.ticks) // a.ticks
                inner += box(kind, payload[:place] + struct.pack(">I", duration) + payload[place + 4 :])
            elif kind != b"edts":
                inner += data[at : at + size]
        return box(path[-1], inner)

    moov = rebuild(find(a.data, 0, len(a.data), [b"moov"]), [b"moov"])
    open(out, "wb").write(ftyp + box(b"mdat", a.samples + b.samples) + moov)


main(*sys.argv[1:4])
