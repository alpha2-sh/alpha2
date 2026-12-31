import test from "node:test";
import assert from "node:assert/strict";

import { FrameSupply } from "../dist/frame-supply.js";
import { WebCodecsVideoDecoder } from "../dist/media.js";
import { noHeaders } from "./support/no-headers.mjs";

const FPS = 30;
const micros = (index) => Math.round((index * 1_000_000) / FPS);
const ticks = (index) => BigInt(index) * 4_000n;

class Picture {
  duration = null;
  displayWidth = 2;
  displayHeight = 2;
  constructor(timestamp) {
    this.timestamp = timestamp;
  }
  clone() {
    return new Picture(this.timestamp);
  }
  close() {}
}

function heldDecoderClass(held, count) {
  return class extends EventTarget {
    decodeQueueSize = 0;
    #output;
    #inside = [];
    constructor({ output }) {
      super();
      this.#output = output;
      count.decoders += 1;
    }
    configure() {}
    decode(chunk) {
      count.decoded += 1;
      this.decodeQueueSize += 1;
      queueMicrotask(() => {
        this.decodeQueueSize -= 1;
        this.#inside.push(chunk.timestamp);
        while (this.#inside.length > held) this.#give();
        this.dispatchEvent(new Event("dequeue"));
      });
    }
    #give() {
      this.#output(new Picture(this.#inside.shift()));
    }
    async flush() {
      await null;
      while (this.#inside.length > 0) this.#give();
    }
    close() {}
  };
}

function taskDecoderClass(count) {
  return class extends EventTarget {
    decodeQueueSize = 0;
    #output;
    #queue = [];
    #closed = false;
    #idle = [];
    constructor({ output }) {
      super();
      this.#output = output;
      count.decoders += 1;
    }
    configure() {}
    decode(chunk) {
      count.decoded += 1;
      this.decodeQueueSize += 1;
      this.#queue.push(chunk.timestamp);
      if (this.#queue.length === 1) setImmediate(() => this.#work());
    }
    #work() {
      if (this.#closed) return;
      this.decodeQueueSize -= 1;
      this.#output(new Picture(this.#queue.shift()));
      this.dispatchEvent(new Event("dequeue"));
      if (this.#queue.length > 0) setImmediate(() => this.#work());
      else for (const idle of this.#idle.splice(0)) idle();
    }
    flush() {
      if (this.#queue.length === 0) return Promise.resolve();
      return new Promise((resolve) => this.#idle.push(resolve));
    }
    close() {
      this.#closed = true;
    }
  };
}

function file(frames, gop) {
  return {
    config: { codec: "fake" },
    chunksFrom: (target) => {
      const index = Math.min(frames - 1, Number((target * 30n) / 120_000n));
      return (async function* chunks() {
        for (let at = index - (index % gop); at < frames; at += 1)
          yield {
            timestamp: micros(at),
            type: at % gop === 0 ? "key" : "delta",
          };
      })();
    },
  };
}

async function playing(Decoder, source, work) {
  const original = globalThis.VideoDecoder;
  globalThis.VideoDecoder = Decoder;
  const decoder = new WebCodecsVideoDecoder("source", source, noHeaders);
  try {
    return await work(async (index) => {
      const answer = await decoder.refill({
        sourceId: "source",
        mediaTimeTicks: ticks(index),
        reason: "prefetch",
        generation: 1,
      });
      assert.equal(answer.decodedTimeTicks, ticks(index));
      return answer.frame;
    });
  } finally {
    decoder.close();
    globalThis.VideoDecoder = original;
  }
}

async function mixing(Decoder, source, frames) {
  const original = globalThis.VideoDecoder;
  globalThis.VideoDecoder = Decoder;
  const decoder = new WebCodecsVideoDecoder("source", source, noHeaders);
  try {
    for (let index = 0; index < frames; index += 1) {
      const answer = await decoder.refill({
        sourceId: "source",
        mediaTimeTicks: ticks(index),
        reason: "prefetch",
        generation: 1,
        following: true,
      });
      answer.frame.close();
      assert.equal(
        answer.following?.decodedTimeTicks,
        index + 1 < frames ? ticks(index + 1) : undefined,
      );
      answer.following?.frame.close();
    }
  } finally {
    decoder.close();
    globalThis.VideoDecoder = original;
  }
}

async function readThrough(Decoder, frames, gop) {
  return playing(Decoder, file(frames, gop), async (frame) => {
    for (let index = 0; index < frames; index += 1)
      (await frame(index)).close();
  });
}

const decoders = {
  ...Object.fromEntries(
    [3, 5, 8].map((held) => [
      `a decoder that holds ${held} frames back`,
      (count) => heldDecoderClass(held, count),
    ]),
  ),
  "a decoder that answers in tasks": taskDecoderClass,
};

for (const [name, make] of Object.entries(decoders))
  for (const [frames, gop] of [
    [90, 90],
    [90, 30],
    [500, 250],
  ])
    test(`${frames} frames read in order are decoded once each: ${name}, a keyframe every ${gop}`, async () => {
      const count = { decoded: 0, decoders: 0 };
      await readThrough(make(count), frames, gop);
      assert.equal(count.decoded, frames);
    });

test("90 frames are decoded once each by a decoder that holds nothing back", async () => {
  const count = { decoded: 0, decoders: 0 };
  await readThrough(heldDecoderClass(0, count), 90, 90);
  assert.equal(count.decoded, 90);
});

test("frames before the last ten of a file are decoded once each", async () => {
  const count = { decoded: 0, decoders: 0 };
  await playing(taskDecoderClass(count), file(90, 90), async (frame) => {
    for (let index = 0; index < 80; index += 1) (await frame(index)).close();
  });
  assert.equal(count.decoders, 1);
  assert.ok(count.decoded <= 90);
});

test("a clip shown to the end of its file through FrameSupply decodes each frame once", async () => {
  const count = { decoded: 0, decoders: 0 };
  let generation = 0n;
  const engine = {
    deviceLost: false,
    supportsExternalVideoFrame: true,
    holdFrame: (at) => engine.frameNeeds(at),
    frameNeeds: (at) =>
      JSON.stringify([
        { clipId: "clip", sourceId: "source", mediaTimeTicks: String(at) },
      ]),
    uploadPresentedVideoFrame(_sourceId, _at, frame) {
      frame.close();
      generation += 1n;
      return { generation, retainedBytes: 16 };
    },
    aliasVideoFrame: () => true,
    releaseFrameGeneration() {},
    releaseSourceFrames() {},
    renderAt: (at) =>
      JSON.stringify({
        requestedTimeTicks: Number(at),
        presentedTimeTicks: Number(at),
        missingSources: [],
        repeated: false,
        unchanged: false,
      }),
  };
  await playing(taskDecoderClass(count), file(500, 250), async (frame) => {
    const supply = new FrameSupply(engine);
    for (let index = 0; index < 500; index += 1)
      await supply.render(ticks(index), {
        width: 2,
        height: 2,
        contentOf: () => "file",
        liveSourceIds: new Set(["source"]),
        getLayer: () => ({ id: "source", kind: "video" }),
        pixelsFor: async (_layer, seconds) => ({
          kind: "video-frame",
          frame: await frame(Math.round(seconds * FPS)),
        }),
        isCurrent: () => true,
      });
  });
  assert.equal(count.decoded, 500);
});

test("a clip that mixes frames to the end of its file decodes each frame once", async () => {
  const count = { decoded: 0, decoders: 0 };
  await mixing(taskDecoderClass(count), file(500, 250), 500);
  assert.equal(count.decoded, 500);
});
