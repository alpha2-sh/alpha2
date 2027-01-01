import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import {
  ALL_FORMATS,
  BufferSource,
  CustomVideoDecoder,
  EncodedPacketSink,
  Input,
  VideoSample,
  registerDecoder,
} from "mediabunny";

import { PictureSink } from "../dist/mediabunny/picture-sink.js";
import { readPictureClock } from "../dist/mediabunny/shared.js";
import { withEdits } from "./support/edit-list.mjs";
import { noHeaders } from "./support/no-headers.mjs";

const FPS = 30;
const fed = [];

class RecordingDecoder extends CustomVideoDecoder {
  #reached = [];
  static supports(codec) {
    return codec === "avc";
  }
  init() {}
  decode(packet) {
    fed.push(Math.round(packet.timestamp * FPS));
    this.#reached.push(packet.timestamp);
  }
  flush() {
    for (const timestamp of this.#reached
      .splice(0)
      .sort((left, right) => left - right))
      this.onSample(
        new VideoSample(new Uint8Array(4), {
          format: "RGBA",
          codedWidth: 1,
          codedHeight: 1,
          timestamp,
        }),
      );
  }
  close() {}
}
registerDecoder(RecordingDecoder);

async function decodedFrom(frame) {
  const input = new Input({
    source: new BufferSource(
      await readFile(
        new URL("../../../../tests/corpus/h264-open-gop.mp4", import.meta.url),
      ),
    ),
    formats: ALL_FORMATS,
  });
  fed.length = 0;
  const shown = [];
  try {
    const sink = new PictureSink(await input.getPrimaryVideoTrack());
    for await (const sample of sink.samples(frame / FPS)) {
      shown.push(Math.round(sample.timestamp * FPS));
      sample.close();
    }
  } finally {
    input.dispose();
  }
  return { fed: [...fed], shown };
}

async function fedTo(
  target,
  {
    file = "h264-open-gop.mp4",
    edits,
    change = (data) => data,
    read = () => {},
  } = {},
) {
  const whole = await readFile(
    new URL(`../../../../tests/corpus/${file}`, import.meta.url),
  );
  const bytes = edits === undefined ? whole : withEdits(whole, 0, edits);
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  fed.length = 0;
  const track = await input.getPrimaryVideoTrack();
  const sink = new PictureSink(
    track,
    await readPictureClock(bytes, track, noHeaders),
  );
  const { packets } = EncodedPacketSink.prototype;
  EncodedPacketSink.prototype.packets = async function* (...range) {
    for await (const packet of packets.apply(this, range)) {
      yield packet.clone({ data: change(packet.data.slice()) });
      read(sink, Math.round(packet.timestamp * FPS));
    }
  };
  try {
    sink.skipTo(target / FPS);
    for await (const sample of sink.samples(0)) sample.close();
  } finally {
    EncodedPacketSink.prototype.packets = packets;
    input.dispose();
  }
  return [...fed];
}

test("a decode to a later picture is fed none before it that no other picture needs", async () => {
  const whole = await fedTo(0);
  const skipping = await fedTo(50);
  assert.ok(skipping.length < whole.length);
  assert.deepEqual(
    skipping.filter((picture) => picture >= 50),
    whole.filter((picture) => picture >= 50),
  );
});

test("an earlier picture asked while packets are read is fed with all after it", async () => {
  for (const [first, then] of [
    [20, 17],
    [47, 38],
    [47, 44],
  ]) {
    const waiting = first - (first % 9);
    const given = await fedTo(first - 0.5, {
      file: "h264-long-b-runs.mp4",
      read: (sink, picture) => {
        if (picture === waiting) sink.skipTo((then - 0.5) / FPS);
      },
    });
    assert.deepEqual(
      given.filter((picture) => picture >= then).sort((a, b) => a - b),
      Array.from({ length: 60 - then }, (_, index) => then + index),
      `${first}, then ${then}`,
    );
    assert.ok(given.length < 60);
  }
});

test("an earlier picture asked near the end of an edit is fed with all the edit plays after it", async () => {
  const [begins, ends] = [10, 55];
  const edit = {
    mediaTime: 512 * (begins + 1),
    duration: ((ends - begins) * 1_000) / FPS,
  };
  for (const [first, then] of [
    [47, 38],
    [53, 47],
    [58, 50],
  ]) {
    const waiting = first - (first % 9);
    const given = await fedTo(first - begins - 0.5, {
      file: "h264-long-b-runs.mp4",
      edits: [edit],
      read: (sink, picture) => {
        if (picture + begins === waiting)
          sink.skipTo((then - begins - 0.5) / FPS);
      },
    });
    assert.deepEqual(
      given
        .map((picture) => picture + begins)
        .filter((picture) => picture >= then && picture < ends)
        .sort((a, b) => a - b),
      Array.from({ length: ends - then }, (_, index) => then + index),
      `${first}, then ${then}`,
    );
  }
});

test("a packet whose H.264 units do not fit in it is still decoded", async () => {
  const pastItsEnd = (data) => {
    data.set([0x7f, 0xff, 0xff, 0xff]);
    return data;
  };
  assert.deepEqual(await fedTo(50, { change: pastItsEnd }), await fedTo(0));
});

const upTo60 = (first) =>
  Array.from({ length: 60 - first }, (_, index) => first + index);

for (const keyframe of [15, 30, 45])
  test(`a decode from the open-GOP keyframe at picture ${keyframe} is fed no picture shown before it`, async () => {
    const decoded = await decodedFrom(keyframe);
    assert.equal(decoded.fed[0], keyframe);
    assert.deepEqual(
      decoded.fed.toSorted((left, right) => left - right),
      upTo60(keyframe),
    );
    assert.deepEqual(decoded.shown, upTo60(keyframe));
  });

test("a picture shown before a later open-GOP keyframe decodes from the keyframe before both", async () => {
  const decoded = await decodedFrom(29);
  assert.equal(decoded.fed[0], 15);
  assert.deepEqual(decoded.shown, upTo60(29));
  assert.deepEqual(
    decoded.fed.toSorted((left, right) => left - right),
    upTo60(15),
  );
});
