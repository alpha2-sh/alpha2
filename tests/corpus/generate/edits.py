#!/usr/bin/env python3
"""Gives every track of an MP4 an edit list, as an editor that cuts without re-encoding does.

Usage: edits.py <in.mp4> <out.mp4> <track edits>...

The input has `moov` after `mdat` and version 0 headers. There is one argument per track, in file
order: its edits, separated by commas, each `<media_time>:<duration>`, where the edit starts in
the track's media timescale (-1 shows nothing) and how long it lasts in the movie timescale. The
track durations become the sum of their edits, and the movie's the longest of them.
"""

import struct
import sys


def boxes(data):
    at = 0
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        yield kind, data[at + 8 : at + size]
        at += size


def box(kind, body):
    return struct.pack(">I4s", 8 + len(body), kind) + body


def with_duration(body, at, duration):
    if body[0] != 0:
        raise SystemExit("version 0 headers only")
    return body[:at] + struct.pack(">I", duration) + body[at + 4 :]


def edited(trak, edits):
    total = sum(duration for _, duration in edits)
    entries = b"".join(struct.pack(">Iii", duration, media_time, 1 << 16) for media_time, duration in edits)
    edts = box(b"edts", box(b"elst", struct.pack(">II", 0, len(edits)) + entries))
    out = b""
    for kind, body in boxes(trak):
        if kind == b"tkhd":
            out += box(kind, with_duration(body, 20, total)) + edts
        elif kind != b"edts":
            out += box(kind, body)
    return out, total


def main():
    source, target, *specs = sys.argv[1:]
    tracks = [[tuple(int(part) for part in edit.split(":")) for edit in spec.split(",")] for spec in specs]
    data = open(source, "rb").read()
    moov = data.rindex(b"moov") - 4
    children = list(boxes(data[moov + 8 :]))
    traks = [edited(body, edits) for (_, body), edits in zip((c for c in children if c[0] == b"trak"), tracks, strict=True)]
    longest = max(total for _, total in traks)
    rebuilt = b""
    for kind, body in children:
        if kind == b"trak":
            body = traks.pop(0)[0]
        elif kind == b"mvhd":
            body = with_duration(body, 16, longest)
        rebuilt += box(kind, body)
    open(target, "wb").write(data[:moov] + box(b"moov", rebuilt))


main()
