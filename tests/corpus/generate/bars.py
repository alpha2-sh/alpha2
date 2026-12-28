#!/usr/bin/env python3
"""Writes raw test pictures to standard output.

Usage: bars.py bands|hlg-bands|count|count-square

bands: 6 RGBA frames of 256x144, eight 32-column bands, gray over color.
hlg-bands: the same layout as BT.2020 HLG signals in 10-bit limited 4:2:0.
count: 30 RGBA frames of 160x96, five 32-column blocks that show the frame number in binary,
lowest bit first.
count-square: the same in rows 0-47; below, a 16x16 white square moves 4 columns a frame over
nothing.
"""

import array
import sys

GRAY = [0, 36, 73, 109, 146, 182, 219, 255]
COLORS = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (0, 255, 255), (255, 0, 255), (255, 255, 0), (200, 120, 40), (40, 120, 200)]
HLG_GRAY = [0.05, 0.1, 0.2, 0.3, 0.4, 0.5, 0.75, 0.9]
HLG_COLORS = [(0.5, 0.2, 0.2), (0.2, 0.5, 0.2), (0.2, 0.2, 0.5), (0.5, 0.5, 0.2), (0.2, 0.5, 0.5), (0.5, 0.2, 0.5), (0.6, 0.4, 0.3), (0.3, 0.4, 0.6)]
WHITE = (255, 255, 255, 255)
BLACK = (0, 0, 0, 255)
NOTHING = (0, 0, 0, 0)


def bands():
    upper = b"".join(bytes((v, v, v, 255)) * 32 for v in GRAY)
    lower = b"".join(bytes((*color, 255)) * 32 for color in COLORS)
    return (upper * 72 + lower * 72) * 6


def hlg_bands():
    planes = [array.array("H") for _ in range(3)]
    for signals in ([(v, v, v) for v in HLG_GRAY], HLG_COLORS):
        rows = [array.array("H") for _ in range(3)]
        for r, g, b in signals:
            luma = 0.2627 * r + 0.6780 * g + 0.0593 * b
            rows[0].extend([round(64 + 876 * luma)] * 32)
            rows[1].extend([round(512 + 896 * (b - luma) / 1.8814)] * 16)
            rows[2].extend([round(512 + 896 * (r - luma) / 1.4746)] * 16)
        for plane, row, count in zip(planes, rows, (72, 36, 36)):
            plane.extend(row * count)
    if sys.byteorder == "big":
        for plane in planes:
            plane.byteswap()
    return b"".join(plane.tobytes() for plane in planes) * 6


def count(square):
    frames = []
    for number in range(30):
        digits = b"".join(bytes(WHITE if number >> bit & 1 else BLACK) * 32 for bit in range(5))
        if not square:
            frames.append(digits * 96)
            continue
        left = 8 + 4 * number
        empty = bytes(NOTHING) * 160
        crossed = bytes(NOTHING) * left + bytes(WHITE) * 16 + bytes(NOTHING) * (144 - left)
        frames.append(digits * 48 + empty * 16 + crossed * 16 + empty * 16)
    return b"".join(frames)


PICTURES = {
    "bands": bands,
    "hlg-bands": hlg_bands,
    "count": lambda: count(False),
    "count-square": lambda: count(True),
}

if len(sys.argv) != 2 or sys.argv[1] not in PICTURES:
    raise SystemExit(__doc__)
sys.stdout.buffer.write(PICTURES[sys.argv[1]]())
