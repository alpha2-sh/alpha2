import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import {
  ALL_FORMATS,
  BufferSource,
  CustomVideoDecoder,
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
