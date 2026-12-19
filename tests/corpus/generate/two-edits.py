#!/usr/bin/env python3
"""Writes an MP4 whose video track shows two separate media ranges through its edit list.

Usage: two-edits.py <in.mp4> <out.mp4> <media_time>:<duration>...

The input is a video-only MP4 with `moov` after `mdat`. Each argument is one edit: where it starts
in the track's media timescale and how long it lasts in the movie timescale. The track and movie
durations become the sum of the edits, as an editor that cuts without re-encoding writes them.
"""

import struct
import sys


def boxes(data, start, end):
    at = start
    while at < end:
        size, kind = struct.unpack_from(">I4s", data, at)
        yield at, size, kind
        at += size


def child(data, start, end, kind):
    for at, size, found in boxes(data, start, end):
        if found == kind:
            return at, size
    raise SystemExit(f"missing {kind}")


def main():
    source, target, *specs = sys.argv[1:]
    edits = [tuple(int(part) for part in spec.split(":")) for spec in specs]
    data = bytearray(open(source, "rb").read())
    moov, moov_size = child(data, 0, len(data), b"moov")
    if moov + moov_size != len(data):
        raise SystemExit("moov must come last")
    trak, trak_size = child(data, moov + 8, moov + moov_size, b"trak")
    if sum(1 for _, _, kind in boxes(data, moov + 8, moov + moov_size) if kind == b"trak") != 1:
        raise SystemExit("the input must hold one track")
    edts, edts_size = child(data, trak + 8, trak + trak_size, b"edts")
    total = sum(duration for _, duration in edits)
    entries = b"".join(struct.pack(">Iil", duration, media_time, 1 << 16) for media_time, duration in edits)
    elst = struct.pack(">I4sII", 16 + len(entries), b"elst", 0, len(edits)) + entries
    replacement = struct.pack(">I4s", 8 + len(elst), b"edts") + elst
    delta = len(replacement) - edts_size
    data[edts : edts + edts_size] = replacement
    struct.pack_into(">I", data, trak, trak_size + delta)
    struct.pack_into(">I", data, moov, moov_size + delta)
    mvhd, _ = child(data, moov + 8, moov + moov_size + delta, b"mvhd")
    tkhd, _ = child(data, trak + 8, trak + trak_size + delta, b"tkhd")
    if data[mvhd + 8] != 0 or data[tkhd + 8] != 0:
        raise SystemExit("version 0 mvhd and tkhd only")
    struct.pack_into(">I", data, mvhd + 24, total)
    struct.pack_into(">I", data, tkhd + 28, total)
    open(target, "wb").write(data)


main()
