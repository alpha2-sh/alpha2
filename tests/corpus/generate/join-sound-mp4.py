#!/usr/bin/env python3
"""Joins two sound-only MP4 files without encoding, as editors that join recordings do.

Usage: join-sound-mp4.py <first.m4a> <second.m4a> <out.m4a>

Both inputs come from FFmpeg's muxer with one AAC track, the first with its sample rate as the
movie time scale. The output's track has both sample entries, `stsc` names each for its half, and
the time scale of the first, to which the times of the second are rounded. The edit skips the
priming of the first file; that of the second plays at the join.
"""

import itertools
import struct
import sys

STBL = [b"moov", b"trak", b"mdia", b"minf", b"stbl"]


def boxes(data):
    at = 0
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        yield kind, data[at + 8 : at + size]
        at += size


def find(data, path):
    for kind in path:
        data = next(payload for found, payload in boxes(data) if found == kind)
    return data


def words(table, at, count):
    return list(struct.unpack_from(f">{count}I", table, at))


class File:
    def __init__(self, path):
        self.data = open(path, "rb").read()
        self.entry = find(self.data, [*STBL, b"stsd"])[8:]
        self.scale = words(find(self.data, [*STBL[:3], b"mdhd"]), 12, 1)[0]
        sizes = find(self.data, [*STBL, b"stsz"])
        constant, count = words(sizes, 4, 2)
        assert constant == 0
        self.sizes = words(sizes, 12, count)
        stts = find(self.data, [*STBL, b"stts"])
        runs = [words(stts, 8 + 8 * run, 2) for run in range(words(stts, 4, 1)[0])]
        self.deltas = [delta for count, delta in runs for _ in range(count)]
        chunks, offset = words(find(self.data, [*STBL, b"stco"]), 4, 2)
        assert chunks == 1
        self.samples = self.data[offset : offset + sum(self.sizes)]
        self.priming = words(find(self.data, [b"moov", b"trak", b"edts", b"elst"]), 12, 1)[0]


def box(kind, *payload):
    payload = b"".join(payload)
    return struct.pack(">I4s", 8 + len(payload), kind) + payload


def table(kind, count, *values):
    return box(kind, struct.pack(f">II{len(values)}I", 0, count, *values))


def with_word(payload, at, value):
    return payload[:at] + struct.pack(">I", value) + payload[at + 4 :]


def main(first, second, out):
    a, b = File(first), File(second)
    scale = a.scale
    times = [
        (time * scale + b.scale // 2) // b.scale
        for time in itertools.accumulate(b.deltas, initial=0)
    ]
    deltas = a.deltas + [end - time for time, end in itertools.pairwise(times)]
    runs = [(len(list(same)), delta) for delta, same in itertools.groupby(deltas)]
    media = sum(deltas)
    shown = media - a.priming
    ftyp = box(b"ftyp", find(a.data, [b"ftyp"]))
    data = len(ftyp) + 8
    stbl = box(
        b"stbl",
        box(b"stsd", struct.pack(">II", 0, 2), a.entry, b.entry),
        table(b"stts", len(runs), *(value for run in runs for value in run)),
        table(b"stsc", 2, 1, len(a.sizes), 1, 2, len(b.sizes), 2),
        table(b"stsz", 0, len(a.sizes) + len(b.sizes), *a.sizes, *b.sizes),
        table(b"stco", 2, data, data + sum(a.sizes)),
    )

    def rebuilt(payload):
        inner = b""
        for kind, held in boxes(payload):
            if kind == b"mvhd":
                assert words(held, 12, 1)[0] == scale
                held = with_word(held, 16, shown)
            elif kind == b"tkhd":
                held = with_word(held, 20, shown)
            elif kind == b"mdhd":
                held = with_word(held, 16, media)
            elif kind == b"elst":
                held = struct.pack(">IIIII", 0, 1, shown, a.priming, 1 << 16)
            elif kind in (b"trak", b"edts", b"mdia", b"minf"):
                held = rebuilt(held)
            if kind == b"stbl":
                inner += stbl
            elif kind != b"udta":
                inner += box(kind, held)
        return inner

    moov = box(b"moov", rebuilt(find(a.data, [b"moov"])))
    open(out, "wb").write(ftyp + box(b"mdat", a.samples, b.samples) + moov)


main(*sys.argv[1:4])
