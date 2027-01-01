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

async function fedTo(target, change = (data) => data) {
  const input = new Input({
    source: new BufferSource(
      await readFile(
        new URL("../../../../tests/corpus/h264-open-gop.mp4", import.meta.url),
      ),
    ),
    formats: ALL_FORMATS,
  });
  const { packets } = EncodedPacketSink.prototype;
  EncodedPacketSink.prototype.packets = async function* (...range) {
    for await (const packet of packets.apply(this, range))
      yield packet.clone({ data: change(packet.data.slice()) });
  };
  fed.length = 0;
  try {
    const sink = new PictureSink(await input.getPrimaryVideoTrack());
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
  const input = new Input({
    source: new BufferSource(
      await readFile(
        new URL(
          "../../../../tests/corpus/h264-long-b-runs.mp4",
          import.meta.url,
        ),
      ),
    ),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    for (const [first, then] of [
      [20, 17],
      [47, 38],
      [47, 44],
    ]) {
      const sink = new PictureSink(track);
      sink.skipTo((first - 0.5) / FPS);
      const given = [];
      const waiting = first - (first % 9);
      for await (const packet of sink._createPacketSink().packets()) {
        const picture = Math.round(packet.timestamp * FPS);
        given.push(picture);
        if (picture === waiting) sink.skipTo((then - 0.5) / FPS);
      }
      assert.deepEqual(
        given.filter((picture) => picture >= then).sort((a, b) => a - b),
        Array.from({ length: 60 - then }, (_, index) => then + index),
        `${first}, then ${then}`,
      );
      assert.ok(given.length < 60);
    }
  } finally {
    input.dispose();
  }
});

test("a packet whose H.264 units do not fit in it is still decoded", async () => {
  const pastItsEnd = (data) => {
    data.set([0x7f, 0xff, 0xff, 0xff]);
    return data;
  };
  assert.deepEqual(await fedTo(50, pastItsEnd), await fedTo(0));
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
