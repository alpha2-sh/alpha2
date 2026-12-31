import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { ALL_FORMATS, BufferSource, Input } from "mediabunny";

import {
  readVideoOrientation,
  UPRIGHT,
  videoSettingsChange,
} from "../dist/media.js";

const corpus = join(import.meta.dirname, "../../../../tests/corpus");

async function orientationOf(name, asBlob) {
  const bytes = readFileSync(join(corpus, name));
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    const container = asBlob ? new Blob([bytes]) : bytes;
    return await readVideoOrientation(container, track);
  } finally {
    input.dispose();
  }
}

const cases = [
  ["h264-bt709-copy.mp4", UPRIGHT],
  ["rotation.mp4", { rotationDegrees: 270, mirror: false }],
  ["h264-bt709-hflip.mp4", { rotationDegrees: 0, mirror: true }],
  ["h264-bt709-vflip.mp4", { rotationDegrees: 180, mirror: true }],
  ["h264-bt709-transverse.mp4", { rotationDegrees: 90, mirror: true }],
  ["h264-bt709-copy.mkv", UPRIGHT],
  ["h264-bt709-transverse.mkv", { rotationDegrees: 90, mirror: true }],
];

for (const [name, expected] of cases) {
  test(`${name} is shown ${JSON.stringify(expected)}, as native decoding shows it`, async () => {
    for (const asBlob of [false, true])
      assert.deepEqual(await orientationOf(name, asBlob), expected);
  });
}

const shownBy = (...matrix) => ({
  number: 1,
  getTransformationMatrix: () => Promise.resolve(matrix),
});
const plain = shownBy(1, 0, 0, 0, 1, 0, 0, 0, 1);

test("a matrix that turns a picture by no quarter shows it upright, as FFmpeg does", async () => {
  const mp4 = readFileSync(join(corpus, "h264-bt709-hflip.mp4"));
  const turned = (degrees) => {
    const [cos, sin] = [Math.cos, Math.sin].map((of) =>
      of((degrees * Math.PI) / 180),
    );
    return readVideoOrientation(
      mp4,
      shownBy(cos, sin, 0, -sin, cos, 0, 0, 0, 1),
    );
  };
  assert.deepEqual(await turned(45), UPRIGHT);
  assert.deepEqual(await turned(89.7), { rotationDegrees: 90, mirror: false });
  assert.deepEqual(await turned(89.4), UPRIGHT);
});

// Serves a large file from a few placed byte ranges and records the longest read asked for.
class SparseBlob extends Blob {
  constructor(size, ranges) {
    super([]);
    this.fakeSize = size;
    this.ranges = ranges;
    this.longestRead = 0;
  }
  get size() {
    return this.fakeSize;
  }
  slice(start = 0, end = this.fakeSize) {
    this.longestRead = Math.max(this.longestRead, end - start);
    const length = Math.min(end - start, 1 << 20);
    const bytes = new Uint8Array(Math.max(0, length));
    for (const { at, data } of this.ranges)
      for (let index = 0; index < data.length; index += 1) {
        const offset = at + index - start;
        if (offset >= 0 && offset < bytes.length) bytes[offset] = data[index];
      }
    return new Blob([bytes]);
  }
}

test("a Matroska track number of an impossible size is not read", async () => {
  const header = Uint8Array.from([
    0x1a, 0x45, 0xdf, 0xa3, 0x80, 0x18, 0x53, 0x80, 0x67, 0xff, 0x16, 0x54,
    0xae, 0x6b, 0xff, 0xae, 0xff,
    // TrackNumber with a declared size of 2^31 bytes.
    0xd7, 0x01, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00,
  ]);
  const file = new SparseBlob(2 ** 32, [{ at: 0, data: header }]);
  assert.deepEqual(await readVideoOrientation(file, plain), UPRIGHT);
  assert.ok(file.longestRead <= 64, `read ${file.longestRead} bytes at once`);
});

test("the sample entries of an MP4 whose moov follows a large mdat are read", async () => {
  const bytes = readFileSync(join(corpus, "h264-joined-profiles.mp4"));
  const ftyp = bytes.subarray(0, bytes.readUInt32BE(0));
  const moov = bytes.subarray(bytes.lastIndexOf("moov") - 4);
  assert.equal(moov.readUInt32BE(0), moov.length);
  const mdatSize = 100 * 1024 * 1024 + 8;
  const mdat = Buffer.from("....mdat");
  mdat.writeUInt32BE(mdatSize);
  const at = ftyp.length + mdatSize;
  const file = new SparseBlob(at + moov.length, [
    { at: 0, data: ftyp },
    { at: ftyp.length, data: mdat },
    { at, data: moov },
  ]);
  assert.equal(await videoSettingsChange(file, 1), true);
});

test("a Matroska header walk stops after a bounded number of elements", async () => {
  const voids = 200_000;
  const prefix = [
    0x1a, 0x45, 0xdf, 0xa3, 0x80, 0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff,
  ];
  const tracks = [0x16, 0x54, 0xae, 0x6b, 0x85, 0xae, 0x83, 0xd7, 0x81, 0x01];
  const bytes = new Uint8Array(prefix.length + voids * 2 + tracks.length);
  bytes.set(prefix);
  for (let index = 0; index < voids; index += 1)
    bytes.set([0xec, 0x80], prefix.length + index * 2);
  bytes.set(tracks, prefix.length + voids * 2);
  let reads = 0;
  const reader = {
    size: bytes.length,
    read: async (start, end) => {
      reads += 1;
      return bytes.slice(start, end);
    },
  };
  await readVideoOrientation(reader, plain);
  assert.ok(reads < 10_000, `${reads} reads`);
});

function element(id, payload) {
  assert.ok(payload.length < 0x7f);
  return [...id, 0x80 | payload.length, ...payload];
}

function posedWebm(before, { roll = 0, pitch = 0 }) {
  const float = (value) => {
    const bytes = new Uint8Array(4);
    new DataView(bytes.buffer).setFloat32(0, value);
    return [...bytes];
  };
  const projection = element(
    [0x76, 0x70],
    [
      ...element([0x76, 0x71], [0]),
      ...element([0x76, 0x74], float(pitch)),
      ...element([0x76, 0x75], float(roll)),
    ],
  );
  const entry = element(
    [0xae],
    [
      ...element([0xd7], [1]),
      ...element([0x83], [1]),
      ...element([0x86], [...Buffer.from("V_VP9")]),
      ...element(
        [0xe0],
        [...element([0xb0], [64]), ...element([0xba], [48]), ...projection],
      ),
    ],
  );
  const tracks = element([0x16, 0x54, 0xae, 0x6b], entry);
  return new Uint8Array([
    0x1a,
    0x45,
    0xdf,
    0xa3,
    0x80,
    0x18,
    0x53,
    0x80,
    0x67,
    0x01,
    0xff,
    0xff,
    0xff,
    0xff,
    0xff,
    0xff,
    0xff,
    ...before,
    ...tracks,
  ]);
}

test("a WebM with many Void elements before its tracks still reads its roll", async () => {
  const voids = Array.from({ length: 100 }, () => [0xec, 0x80]).flat();
  const file = posedWebm(voids, { roll: -90 });
  assert.deepEqual(await readVideoOrientation(file, plain), {
    rotationDegrees: 90,
    mirror: false,
  });
});

test("a WebM pose is read as FFmpeg reads it", async () => {
  const shown = (pose) => readVideoOrientation(posedWebm([], pose), plain);
  assert.deepEqual(await shown({ pitch: 180 }), UPRIGHT);
  assert.deepEqual(await shown({ roll: 90.25 }), {
    rotationDegrees: 270,
    mirror: false,
  });
  assert.deepEqual(await shown({ roll: 45 }), UPRIGHT);
});

test("nested Matroska elements share one bound across the levels of a walk", async () => {
  const entries = 200;
  const fields = 100;
  const entry = [0xae, 0x40 | ((fields * 2) >> 8), (fields * 2) & 0xff];
  for (let index = 0; index < fields; index += 1) entry.push(0xec, 0x80);
  const body = Array.from({ length: entries }, () => entry).flat();
  const bytes = new Uint8Array([
    0x1a,
    0x45,
    0xdf,
    0xa3,
    0x80,
    0x18,
    0x53,
    0x80,
    0x67,
    0x01,
    0xff,
    0xff,
    0xff,
    0xff,
    0xff,
    0xff,
    0xff,
    0x16,
    0x54,
    0xae,
    0x6b,
    0x01,
    ...[0, 0, 0, 0, 0, 0, 0].map(
      (_, index) => Math.floor(body.length / 256 ** (6 - index)) % 256,
    ),
    ...body,
  ]);
  let reads = 0;
  const reader = {
    size: bytes.length,
    read: async (start, end) => {
      reads += 1;
      return bytes.slice(start, end);
    },
  };
  assert.deepEqual(await readVideoOrientation(reader, plain), UPRIGHT);
  assert.ok(reads < 4096 + 16, `${reads} reads`);
  assert.ok(entries * (fields + 1) > 4096 + 16);
});

const u32 = (value) => [24, 16, 8, 0].map((shift) => (value >>> shift) & 255);
const box = (type, ...payload) => {
  const bytes = payload.flat();
  return [...u32(bytes.length + 8), ...Buffer.from(type), ...bytes];
};
const visualEntry = (type, ...boxes) => box(type, Array(78).fill(0), ...boxes);
const avcC = (profile, level, tail = 0) =>
  box(
    "avcC",
    [1, profile, 0, level, 255, 225],
    [0, 5, 103, profile, 0, level, tail],
    [1, 0, 2, 104, 1],
  );
const track = (id, entries) =>
  box(
    "trak",
    box("tkhd", Array(12).fill(0), u32(id), Array(68).fill(0)),
    box(
      "mdia",
      box("mdhd", Array(24).fill(0)),
      box(
        "hdlr",
        Array(8).fill(0),
        [...Buffer.from("vide")],
        Array(13).fill(0),
      ),
      box(
        "minf",
        box("stbl", box("stsd", u32(0), u32(entries.length), ...entries)),
      ),
    ),
  );
const movie = (...tracks) =>
  Uint8Array.from([
    ...box("ftyp", Array(8).fill(0)),
    ...box("moov", ...tracks),
  ]);

for (const [name, entries, changes] of [
  ["one entry", [visualEntry("avc1", avcC(100, 40))], false],
  [
    "two equal entries",
    [visualEntry("avc1", avcC(100, 40)), visualEntry("avc1", avcC(100, 40))],
    false,
  ],
  [
    "entries that differ in level",
    [visualEntry("avc1", avcC(100, 40)), visualEntry("avc1", avcC(100, 41))],
    false,
  ],
  [
    "entries that differ in bit rate",
    [
      visualEntry("avc1", avcC(100, 40), box("btrt", u32(1))),
      visualEntry("avc1", avcC(100, 40), box("btrt", u32(2))),
    ],
    false,
  ],
  [
    "entries that differ in profile",
    [visualEntry("avc1", avcC(100, 40)), visualEntry("avc1", avcC(66, 40))],
    true,
  ],
  [
    "entries that differ in a parameter set",
    [visualEntry("avc1", avcC(100, 40)), visualEntry("avc1", avcC(100, 40, 1))],
    true,
  ],
  [
    "HEVC entries that differ",
    [
      visualEntry("hvc1", box("hvcC", [1])),
      visualEntry("hvc1", box("hvcC", [2])),
    ],
    true,
  ],
  [
    "AV1 entries that differ",
    [
      visualEntry("av01", box("av1C", [1])),
      visualEntry("av01", box("av1C", [2])),
    ],
    false,
  ],
  [
    "entries of two codecs",
    [visualEntry("avc1", avcC(100, 40)), visualEntry("av01")],
    true,
  ],
])
  test(`${name} ${changes ? "change" : "do not change"} the decoder's settings`, async () => {
    const other = track(1, [
      visualEntry("avc1", avcC(100, 40)),
      visualEntry("avc1", avcC(66, 40)),
    ]);
    const file = movie(other, track(2, entries));
    assert.equal(await videoSettingsChange(file, 2), changes);
    assert.equal(await videoSettingsChange(file, 1), true);
    assert.equal(await videoSettingsChange(file, 3), false);
  });

test("a video joined from two profiles changes its settings, one joined from two levels does not", async () => {
  for (const [name, changes] of [
    ["h264-joined-profiles.mp4", true],
    ["h264-bt709-two-stsd.mp4", false],
    ["h264-bt709-copy.mp4", false],
    ["h264-bt709-copy.mkv", false],
  ])
    assert.equal(
      await videoSettingsChange(readFileSync(join(corpus, name)), 1),
      changes,
      name,
    );
});
