import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  ALL_FORMATS,
  BufferSource,
  CustomVideoDecoder,
  EncodedPacketSink,
  Input,
  registerDecoder,
  VideoSample,
} from "mediabunny";

import { editList } from "../dist/media.js";
import { MediabunnyVideoDecoder } from "../dist/mediabunny.js";
import { PictureSink } from "../dist/mediabunny/picture-sink.js";
import { readPictureClock } from "../dist/mediabunny/shared.js";
import { withEdits } from "./support/edit-list.mjs";
import { noHeaders } from "./support/no-headers.mjs";

const corpus = (name) =>
  readFileSync(new URL(`../../../../tests/corpus/${name}`, import.meta.url));
const whole = corpus("h264-bt709-copy.mp4");

const TIMESCALE = 15_360;
const FIRST_PICTURE = 1_024;
const PICTURE = 512;
const PICTURES = 60;

const nameOf = (data) =>
  data.reduce((hash, byte) => (hash * 31 + byte) % 1_000_003, 7);

async function withTrack(bytes, use) {
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    return await use(await input.getPrimaryVideoTrack());
  } finally {
    input.dispose();
  }
}

const pictureNamed = new Map(
  await withTrack(whole, async (track) => {
    const packets = [];
    for await (const packet of new EncodedPacketSink(track).packets())
      packets.push([nameOf(packet.data), Math.round(packet.timestamp * 30)]);
    return packets;
  }),
);

class TestVideoFrame {
  constructor(source, init = {}) {
    this.picture = source.picture;
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.format = "RGBA";
    this.codedWidth = this.codedHeight = 1;
    this.displayWidth = this.displayHeight = 1;
    this.visibleRect = { x: 0, y: 0, width: 1, height: 1 };
    this.colorSpace = { toJSON: () => ({}) };
  }
  clone() {
    return new TestVideoFrame(this);
  }
  allocationSize() {
    return 4;
  }
  async copyTo(target) {
    new Uint8Array(target).fill(this.picture);
    return [{ offset: 0, stride: 4 }];
  }
  close() {}
}
class OwnedVideoFrame extends TestVideoFrame {
  constructor(source, init) {
    super(
      source instanceof ArrayBuffer
        ? { picture: new Uint8Array(source)[0] }
        : source,
      init,
    );
  }
}
globalThis.VideoFrame = OwnedVideoFrame;

const REORDERED = 3;
class ReorderingDecoder extends CustomVideoDecoder {
  #waiting = [];
  static supports(codec) {
    return codec === "avc";
  }
  init() {}
  decode(packet) {
    this.#waiting.push(packet);
    this.#waiting.sort((left, right) => left.timestamp - right.timestamp);
    if (this.#waiting.length > REORDERED) this.#give(this.#waiting.shift());
  }
  flush() {
    for (const packet of this.#waiting.splice(0)) this.#give(packet);
  }
  #give({ data, timestamp, duration }) {
    this.onSample(
      new VideoSample(
        new OwnedVideoFrame(
          { picture: pictureNamed.get(nameOf(data)) },
          {
            timestamp: Math.round(timestamp * 1e6),
            duration: Math.round(duration * 1e6),
          },
        ),
      ),
    );
  }
  close() {}
}
registerDecoder(ReorderingDecoder);

const ticksOf = (units) => Math.round((units * 120_000) / TIMESCALE);

/** ISO/IEC 14496-12, 8.6.6: the pictures that edits in track units play, and when, in ticks. */
function played(edits) {
  return edits.flatMap(([mediaTime, start, end]) =>
    Array.from({ length: PICTURES }, (_, picture) => {
      const at = FIRST_PICTURE + picture * PICTURE - mediaTime + start;
      const [from, until] = [Math.max(at, start), Math.min(at + PICTURE, end)];
      return from < until ? [ticksOf(from), picture] : null;
    }).filter((shown) => shown !== null),
  );
}

const MOVIE_MS = TIMESCALE / 1_000;
const FILES = {
  "an edit that begins between two pictures": {
    bytes: withEdits(whole, 0, [{ mediaTime: 9_165, duration: 1_000 }]),
    edits: [[9_165, 0, 1_000 * MOVIE_MS]],
  },
  "an edit that begins and ends within a GOP": {
    bytes: withEdits(whole, 0, [{ mediaTime: 20_000, duration: 210 }]),
    edits: [[20_000, 0, Math.round(210 * MOVIE_MS)]],
  },
  "an edit that begins before the first picture": {
    bytes: withEdits(whole, 0, [{ mediaTime: 0, duration: 2_067 }]),
    edits: [[0, 0, Infinity]],
  },
  "two edits that begin between two pictures": {
    bytes: withEdits(whole, 0, [
      { mediaTime: 9_165, duration: 410 },
      { mediaTime: 20_000, duration: 605 },
    ]),
    edits: [
      [9_165, 0, 6_298],
      [20_000, 6_298, 15_590],
    ],
  },
  "two edits with a gap before each": {
    bytes: withEdits(whole, 0, [
      { mediaTime: -1, duration: 200 },
      { mediaTime: 1_024, duration: 700 },
      { mediaTime: -1, duration: 300 },
      { mediaTime: 16_384, duration: 900 },
    ]),
    edits: [
      [1_024, 200 * MOVIE_MS, 900 * MOVIE_MS],
      [16_384, 1_200 * MOVIE_MS, 2_100 * MOVIE_MS],
    ],
  },
  "edits that go back, one shorter than a picture and one behind the media": {
    bytes: withEdits(whole, 0, [
      { mediaTime: 20_000, duration: 400 },
      { mediaTime: 5_120, duration: 10 },
      { mediaTime: 90_000, duration: 90 },
      { mediaTime: 3_000, duration: 500 },
    ]),
    edits: [
      [20_000, 0, 400 * MOVIE_MS],
      [5_120, 400 * MOVIE_MS, 410 * MOVIE_MS],
      [3_000, 500 * MOVIE_MS, 1_000 * MOVIE_MS],
    ],
  },
  "an edit of the whole track": {
    bytes: whole,
    edits: [[FIRST_PICTURE, 0, Infinity]],
  },
};

const near = (found, expected) =>
  found.length === expected.length &&
  found.every(
    ([time, picture], index) =>
      picture === expected[index][1] &&
      Math.abs(time - expected[index][0]) <= 1,
  );

function assertShown(found, expected, label) {
  assert.ok(
    near(found, expected),
    `${label}: ${JSON.stringify(found)}, not ${JSON.stringify(expected)}`,
  );
}

for (const [label, { bytes, edits }] of Object.entries(FILES)) {
  const expected = played(edits);

  test(`${label}: a run gives each picture it plays at its time`, async () => {
    const found = await withTrack(bytes, async (track) => {
      const clock = await readPictureClock(bytes, track, noHeaders);
      const pictures = [];
      for await (const sample of new PictureSink(track, clock).samples(0)) {
        const frame = sample.toVideoFrame();
        pictures.push([Math.round(sample.timestamp * 120_000), frame.picture]);
        sample.close();
      }
      return pictures;
    });
    assertShown(found, expected, label);
  });

  const reads = {
    forward: { times: expected, reason: "prefetch" },
    sought: { times: expected.toSorted((a, b) => b[1] - a[1]), reason: "seek" },
    backward: { times: expected.toReversed(), reason: "prefetch" },
  };
  for (const [direction, { times, reason }] of Object.entries(reads))
    test(`${label}: pictures read ${direction} are the ones it plays`, async () => {
      const decoder = await MediabunnyVideoDecoder.open("v", bytes, noHeaders);
      const nearest = [];
      try {
        const found = [];
        for (const [time] of times) {
          const answer = await decoder.refill(
            {
              sourceId: "v",
              mediaTimeTicks: BigInt(time),
              reason,
              generation: 0,
            },
            undefined,
            ({ decodedTimeTicks, frame }) =>
              nearest.push([Number(decodedTimeTicks), frame.picture]),
          );
          found.push([Number(answer.decodedTimeTicks), answer.frame.picture]);
        }
        assertShown(found, times, direction);
        for (const given of nearest)
          assert.ok(
            expected.some((shown) => near([given], [shown])),
            `a picture the file cuts away was given: ${given}`,
          );
      } finally {
        decoder.close();
      }
    });

  test(`${label}: any time shows the last picture that began by then`, async () => {
    const decoder = await MediabunnyVideoDecoder.open("v", bytes, noHeaders);
    const end = expected.at(-1)[0] + 9_000;
    try {
      for (let step = 0; step < 60; step += 1) {
        const time = (step * 37_189) % end;
        const shown = expected.findLast(([begins]) => begins <= time);
        const { decodedTimeTicks, frame } = await decoder.refill({
          sourceId: "v",
          mediaTimeTicks: BigInt(time),
          reason: step % 3 === 0 ? "seek" : "prefetch",
          generation: 0,
        });
        assertShown(
          [[Number(decodedTimeTicks), frame.picture]],
          [shown ?? expected[0]],
          `${time}`,
        );
      }
    } finally {
      decoder.close();
    }
  });

  test(`${label}: the picture after each one is the next it plays`, async () => {
    const decoder = await MediabunnyVideoDecoder.open("v", bytes, noHeaders);
    try {
      for (const [index, [time]] of expected.entries()) {
        const { following } = await decoder.refill({
          sourceId: "v",
          mediaTimeTicks: BigInt(time),
          reason: "prefetch",
          generation: 0,
          following: true,
        });
        const next = expected[index + 1];
        assert.equal(following?.frame.picture, next?.[1], `${time}`);
      }
    } finally {
      decoder.close();
    }
  });
}

test("an edit list is read with its gaps, in the units of the track", async () => {
  assert.deepEqual(await editList(corpus("h264-two-edits.mp4"), "vide", 1), {
    timescale: TIMESCALE,
    edits: [
      { start: 0, end: 7_680, mediaTime: 2_048 },
      { start: 7_680, end: 15_360, mediaTime: 17_920 },
    ],
  });
  assert.equal(
    await editList(corpus("frame-rounding-30-gop32.mkv"), "vide", 1),
    undefined,
  );
});
