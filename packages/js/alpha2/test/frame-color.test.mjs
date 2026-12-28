import test from "node:test";
import assert from "node:assert/strict";

import { resolveFrameColor } from "../dist/hdr-frames.js";

const label = (matrix, primaries, transfer, fullRange) => ({
  matrix,
  primaries,
  transfer,
  fullRange,
});
const color = (matrix, primaries, transfer, range) => ({
  dynamic_range: transfer === "pq" || transfer === "hlg" ? "hdr" : "sdr",
  matrix,
  primaries,
  range,
  transfer,
});

const BT601 = label("smpte170m", "smpte170m", "smpte170m", false);
const BT709 = label("bt709", "bt709", "bt709", false);
const FULL_BT709 = label("bt709", "bt709", "bt709", true);
const HLG = label("bt2020-ncl", "bt2020", "hlg", false);
const NOTHING = label(null, null, null, null);

const SHOWN_BT601 = color("bt601", "bt601", "bt709", "limited");
const SHOWN_BT709 = color("bt709", "bt709", "bt709", "limited");

const rows = [
  {
    name: "a decoder that converted the range keeps the track's matrix",
    frame: ["NV12", FULL_BT709],
    stream: BT601,
    expected: { ...SHOWN_BT601, range: "full" },
  },
  {
    name: "a declaration does not undo a range the decoder converted",
    frame: ["NV12", FULL_BT709],
    stream: BT601,
    declared: SHOWN_BT709,
    expected: { ...SHOWN_BT709, range: "full" },
  },
  {
    name: "a full-range track converted to limited is read as limited",
    frame: ["I420", BT709],
    stream: { ...BT601, fullRange: true },
    declared: { ...SHOWN_BT709, range: "full" },
    expected: SHOWN_BT709,
  },
  {
    name: "a transfer the frame lost comes from the track",
    frame: ["I420P10", { ...HLG, transfer: null }],
    stream: HLG,
    expected: color("bt2020_ncl", "bt2020", "hlg", "limited"),
  },
  {
    name: "a converted frame's label says nothing where the track is silent",
    frame: ["NV12", label("bt2020-ncl", "bt2020", "hlg", true)],
    stream: { ...NOTHING, fullRange: false },
    expected: { ...SHOWN_BT709, range: "full" },
  },
  {
    name: "a frame merged from color and alpha planes takes all from the track",
    frame: ["I420A", BT709],
    stream: { ...BT601, fullRange: true },
    expected: { ...SHOWN_BT601, range: "full" },
  },
  {
    name: "a merged frame without a track color is limited BT.709",
    frame: ["I444AP10", FULL_BT709],
    expected: SHOWN_BT709,
  },
  {
    name: "without a track color the frame's label is all there is",
    frame: ["I420", { ...BT601, fullRange: true }],
    expected: { ...SHOWN_BT601, range: "full" },
  },
  {
    name: "fields the track leaves out come from the frame",
    frame: ["I420", BT601],
    stream: NOTHING,
    expected: SHOWN_BT601,
  },
  {
    name: "a declaration corrects wrong tags when frame and track agree",
    frame: ["I420", BT709],
    stream: BT709,
    declared: { ...SHOWN_BT601, range: "full" },
    expected: { ...SHOWN_BT601, range: "full" },
  },
  {
    name: "an opaque frame is read like any other",
    frame: [null, HLG],
    stream: HLG,
    expected: color("bt2020_ncl", "bt2020", "hlg", "limited"),
  },
];

for (const { name, frame, stream, declared, expected } of rows)
  test(name, () => {
    const [format, colorSpace] = frame;
    assert.deepEqual(
      resolveFrameColor({ format, colorSpace }, stream, declared ?? null),
      expected,
    );
  });
