import test from "node:test";
import assert from "node:assert/strict";

import {
  BufferTarget,
  CustomVideoDecoder,
  EncodedPacket,
  EncodedVideoPacketSource,
  Mp4OutputFormat,
  Output,
  VideoSample,
  WebMOutputFormat,
  registerDecoder,
} from "mediabunny";

import { MediabunnyVideoDecoder } from "../dist/mediabunny.js";
import { PRESENTATION_SLACK_TICKS } from "../dist/media.js";
import { noHeaders } from "./support/no-headers.mjs";

// 25 fps keeps every frame time on a whole millisecond, as Matroska stores it.
const FPS = 25;
const FRAMES = 90;
const GOP = 30;
const TICKS_PER_FRAME = 120_000n / BigInt(FPS);
const WIDTH = 16;
const HEIGHT = 8;
const FRAME_BYTES = WIDTH * HEIGHT * 4;

const decoder = { surfacesHeld: 0, decoded: 0, live: new Set() };
// Chrome intermittently refuses `copyTo` of a hardware frame with `InvalidStateError`.
const copies = { failures: 0, attempts: 0, drawn: 0 };

/** A frame built from another shares its surface; one built from bytes owns it. */
class TestVideoFrame {
  #closed = false;

  constructor(source, init = {}) {
    if (source instanceof TestVideoFrame) {
      this.surface = source.surface;
      this.format = source.format;
      this.codedWidth = source.codedWidth;
      this.codedHeight = source.codedHeight;
    } else {
      const bytes = new Uint8Array(
        source instanceof ArrayBuffer ? source : source.buffer,
      ).slice();
      this.surface = { fromDecoder: false, refs: 0, bytes };
      this.format = init.format;
      this.codedWidth = init.codedWidth;
      this.codedHeight = init.codedHeight;
    }
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.displayWidth = this.codedWidth;
    this.displayHeight = this.codedHeight;
    this.visibleRect = {
      x: 0,
      y: 0,
      width: this.codedWidth,
      height: this.codedHeight,
    };
    this.colorSpace = {
      primaries: "bt709",
      transfer: "iec61966-2-1",
      matrix: "rgb",
      fullRange: true,
      toJSON() {
        return { ...this };
      },
    };
    this.surface.refs += 1;
    if (this.surface.fromDecoder && this.surface.refs === 1)
      decoder.surfacesHeld += 1;
  }

  get index() {
    return this.surface.bytes[0] | (this.surface.bytes[1] << 8);
  }

  clone() {
    return new TestVideoFrame(this);
  }

  allocationSize() {
    return this.surface.bytes.byteLength;
  }

  async copyTo(destination) {
    copies.attempts += 1;
    if (copies.failures > 0) {
      copies.failures -= 1;
      throw new DOMException("Cannot read the frame.", "InvalidStateError");
    }
    new Uint8Array(destination).set(this.surface.bytes);
    return [{ offset: 0, stride: this.codedWidth * 4 }];
  }

  close() {
    if (this.#closed) return;
    this.#closed = true;
    this.surface.refs -= 1;
    if (this.surface.fromDecoder && this.surface.refs === 0) {
      decoder.surfacesHeld -= 1;
      decoder.live.delete(this.surface);
      this.surface.owner?.release();
    }
  }
}

/** Like Chromium's Windows hardware pool, a decoder with no free surface waits silently. */
const pool = { size: undefined };

/** Chromium's VA-API decoders can fail their first packet on Linux. */
const hardware = {
  fails: false,
  software: false,
  configs: [],
  damaged: undefined,
};

class CountingDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp8";
  }
  #held = 0;
  #waiting = [];
  #drained = [];
  init() {}
  decode(packet) {
    hardware.configs.push(this.config.hardwareAcceleration);
    if (
      hardware.fails &&
      (hardware.software ||
        this.config.hardwareAcceleration !== "prefer-software")
    ) {
      this.onError(new DOMException("Decoding error.", "EncodingError"));
      return;
    }
    if ((packet.data[1] | (packet.data[2] << 8)) === hardware.damaged) {
      this.onError(new DOMException("Decoding error.", "EncodingError"));
      return;
    }
    this.#waiting.push(packet);
    this.#output();
  }
  release() {
    this.#held -= 1;
    queueMicrotask(() => this.#output());
  }
  #output() {
    while (
      this.#waiting.length > 0 &&
      (pool.size === undefined || this.#held < pool.size)
    )
      this.#emit(this.#waiting.shift());
    if (this.#waiting.length === 0)
      for (const resolve of this.#drained.splice(0)) resolve();
  }
  #emit(packet) {
    decoder.decoded += 1;
    const bytes = new Uint8Array(FRAME_BYTES);
    bytes.set(packet.data.subarray(1, 3));
    const frame = new TestVideoFrame(
      { buffer: bytes.buffer, timestamp: 0 },
      {
        format: "RGBA",
        codedWidth: WIDTH,
        codedHeight: HEIGHT,
        timestamp: Math.round(packet.timestamp * 1e6),
        duration: Math.round(packet.duration * 1e6),
      },
    );
    frame.surface.fromDecoder = true;
    frame.surface.owner = this;
    this.#held += 1;
    decoder.surfacesHeld += 1;
    decoder.live.add(frame.surface);
    this.onSample(new VideoSample(frame));
  }
  flush() {
    if (this.#waiting.length === 0) return;
    return new Promise((resolve) => this.#drained.push(resolve));
  }
  close() {
    this.#waiting = [];
    for (const resolve of this.#drained.splice(0)) resolve();
  }
}

globalThis.VideoFrame = TestVideoFrame;
// The browser's drawn conversion, which a reverse window must not use for a planar frame.
globalThis.createImageBitmap = async (frame) => {
  copies.drawn += 1;
  return { buffer: new ArrayBuffer(frame.allocationSize()), close() {} };
};
registerDecoder(CountingDecoder);

async function stream(start = 0, fps = FPS) {
  const output = new Output({
    format: new WebMOutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(source, { frameRate: fps });
  await output.start();
  for (let index = start; index < FRAMES; index += 1) {
    const key = (index - start) % GOP === 0;
    // A VP8 frame header's low bit is zero for a keyframe.
    const data = new Uint8Array([key ? 0 : 1, index & 0xff, index >> 8, 0]);
    await source.add(
      new EncodedPacket(data, key ? "key" : "delta", index / fps, 1 / fps),
      index === start
        ? {
            decoderConfig: {
              codec: "vp8",
              codedWidth: WIDTH,
              codedHeight: HEIGHT,
            },
          }
        : undefined,
    );
  }
  await output.finalize();
  return new Blob([output.target.buffer], { type: "video/webm" });
}

const blob = await stream();

async function open(options, resource = blob) {
  decoder.decoded = 0;
  return MediabunnyVideoDecoder.open("clip", resource, noHeaders, options);
}

async function presented(video, frame) {
  const decoded = await video.refill({
    sourceId: "clip",
    mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
    reason: "prefetch",
    generation: 0,
  });
  const index = decoded.frame.index;
  assert.equal(decoded.decodedTimeTicks, BigInt(index) * TICKS_PER_FRAME);
  decoded.frame.close();
  return index;
}

async function mirroredMp4() {
  const output = new Output({
    format: new Mp4OutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(source, { frameRate: FPS });
  await output.start();
  for (let index = 0; index < 3; index += 1)
    await source.add(
      new EncodedPacket(
        new Uint8Array([index === 0 ? 0 : 1, index, 0, 0]),
        index === 0 ? "key" : "delta",
        index / FPS,
        1 / FPS,
      ),
      index === 0
        ? {
            decoderConfig: {
              codec: "vp8",
              codedWidth: WIDTH,
              codedHeight: HEIGHT,
            },
          }
        : undefined,
    );
  await output.finalize();
  const bytes = new Uint8Array(output.target.buffer);
  const tkhd = Buffer.from(bytes).indexOf("tkhd");
  assert.ok(tkhd > 0);
  // Version 0: the matrix follows 40 bytes of the box's fields.
  const view = new DataView(bytes.buffer);
  assert.equal(view.getInt32(tkhd + 4 + 40), 0x10000);
  view.setInt32(tkhd + 4 + 40, -0x10000);
  return new Blob([bytes], { type: "video/mp4" });
}

test("a track whose matrix mirrors is answered mirrored, not turned upside down", async () => {
  const video = await open({}, await mirroredMp4());
  try {
    const decoded = await video.refill({
      sourceId: "clip",
      mediaTimeTicks: 0n,
      reason: "prefetch",
      generation: 0,
    });
    decoded.frame.close();
    assert.equal(decoded.rotationDegrees, 0);
    assert.equal(decoded.mirror, true);
  } finally {
    video.close();
  }
});

test("a reverse run plays from windows of copies, decoding each interval a few times", async () => {
  const video = await open({ maxReverseFrameBytes: 10 * FRAME_BYTES });
  try {
    for (let frame = FRAMES - 1; frame >= 0; frame -= 1) {
      assert.equal(await presented(video, frame), frame);
      assert.ok(
        decoder.surfacesHeld <= 16,
        `${decoder.surfacesHeld} at ${frame}`,
      );
    }
    assert.ok(decoder.decoded < 300, `${decoder.decoded} packets decoded`);
    assert.equal(
      video.reverseCacheHits + video.reverseWindowsBuilt,
      FRAMES - 1,
      `${video.reverseCacheHits} hits, ${video.reverseWindowsBuilt} windows`,
    );
    assert.ok(video.reverseWindowsBuilt <= 10, `${video.reverseWindowsBuilt}`);
    assert.ok(
      decoder.surfacesHeld <= 9,
      `${decoder.surfacesHeld} decoder surfaces held: ${[...decoder.live].map((surface) => surface.bytes[0])}`,
    );
  } finally {
    video.close();
  }
  assert.equal(decoder.surfacesHeld, 0, "closing releases every surface");
});

async function presentedFormat(video, frame) {
  const decoded = await video.refill({
    sourceId: "clip",
    mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
    reason: "prefetch",
    generation: 0,
  });
  const answer = { index: decoded.frame.index, format: decoded.frame.format };
  decoded.frame.close();
  return answer;
}

test("a frame a reverse window cannot read at first is read again, not drawn", async () => {
  const clean = await open();
  try {
    for (let frame = 40; frame >= 30; frame -= 1)
      await presentedFormat(clean, frame);
  } finally {
    clean.close();
  }
  const video = await open();
  Object.assign(copies, { failures: 1, attempts: 0, drawn: 0 });
  try {
    for (let frame = 40; frame >= 30; frame -= 1)
      assert.deepEqual(await presentedFormat(video, frame), {
        index: frame,
        format: "RGBA",
      });
    assert.equal(video.reverseWindowsBuilt, clean.reverseWindowsBuilt);
    assert.equal(video.reverseCacheHits, clean.reverseCacheHits);
    assert.equal(copies.drawn, 0);
  } finally {
    copies.failures = 0;
    video.close();
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a frame a reverse window can never read leaves the request to the forward path", async () => {
  const video = await open();
  Object.assign(copies, { failures: Infinity, attempts: 0, drawn: 0 });
  try {
    for (let frame = 40; frame >= 30; frame -= 1)
      assert.deepEqual(await presentedFormat(video, frame), {
        index: frame,
        format: "RGBA",
      });
    assert.equal(copies.drawn, 0);
    assert.ok(copies.attempts > 0);
    assert.equal(video.reverseWindowsBuilt, 0, "no window was kept");
  } finally {
    copies.failures = 0;
    video.close();
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a loop's wrap is a seek, and forward play continues from it", async () => {
  const video = await open();
  try {
    for (let frame = 50; frame < 60; frame += 1)
      assert.equal(await presented(video, frame), frame);
    for (const frame of [0, 1, 2, 3])
      assert.equal(await presented(video, frame), frame);
    assert.equal(video.reverseWindowsBuilt, 0);
  } finally {
    video.close();
  }
});

test("a ping-pong turn plays back from the window it has", async () => {
  const video = await open();
  try {
    for (let frame = 40; frame >= 20; frame -= 1)
      assert.equal(await presented(video, frame), frame);
    const built = video.reverseWindowsBuilt;
    const hits = video.reverseCacheHits;
    for (let frame = 21; frame <= 25; frame += 1)
      assert.equal(await presented(video, frame), frame);
    assert.equal(video.reverseWindowsBuilt, built);
    assert.equal(video.reverseCacheHits, hits + 5);
    assert.equal(await presented(video, 45), 45);
  } finally {
    video.close();
  }
});

test("scrubbing back in long jumps seeks instead of filling reverse windows", async () => {
  const video = await open();
  try {
    for (const frame of [89, 30, 29, 28])
      assert.equal(await presented(video, frame), frame);
    assert.equal(
      video.reverseWindowsBuilt,
      0,
      "one step in, and then the frame before it from the forward window",
    );
    for (const frame of [80, 20])
      assert.equal(await presented(video, frame), frame);
    assert.equal(video.reverseWindowsBuilt, 0);
  } finally {
    video.close();
  }
});

test("past the stream's end the last frame answers, forward and backward", async () => {
  const video = await open();
  try {
    assert.equal(await presented(video, 120), FRAMES - 1);
    for (let frame = 95; frame >= 80; frame -= 1)
      assert.equal(await presented(video, frame), Math.min(frame, FRAMES - 1));
  } finally {
    video.close();
  }
});

test("a picture held past the stream's end decodes nothing more once the end was reached", async () => {
  const video = await open();
  try {
    for (let frame = 0; frame < FRAMES; frame += 1)
      assert.equal(await presented(video, frame), frame);
    const decodes = [];
    for (let frame = FRAMES; frame < FRAMES + 10; frame += 1) {
      const before = decoder.decoded;
      assert.equal(await presented(video, frame), FRAMES - 1);
      decodes.push(decoder.decoded - before);
    }
    assert.deepEqual(decodes, new Array(10).fill(0));
  } finally {
    video.close();
  }
});

test("a decoder with a fixed pool of surfaces plays forward and seeks without running dry", async () => {
  // Chromium's Windows decoder leaves about five spare surfaces.
  pool.size = 5;
  const video = await open({ stallTimeoutMs: 1_000 });
  try {
    for (let frame = 0; frame < FRAMES; frame += 1)
      assert.equal(await presented(video, frame), frame);
    for (const frame of [10, 70, 45, 44])
      assert.equal(await presented(video, frame), frame);
  } finally {
    video.close();
    pool.size = undefined;
  }
  assert.equal(decoder.surfacesHeld, 0);
});

async function pairAt(video, ticks, reason = "prefetch") {
  const decoded = await video.refill({
    sourceId: "clip",
    mediaTimeTicks: ticks,
    reason,
    generation: 0,
    following: true,
  });
  const after = decoded.following;
  const pair = [decoded.frame.index, after === null ? null : after.frame.index];
  if (after !== null)
    assert.equal(
      after.decodedTimeTicks,
      BigInt(after.frame.index) * TICKS_PER_FRAME,
    );
  decoded.frame.close();
  after?.frame.close();
  return pair;
}

const pairOf = (frame) => [frame, frame === FRAMES - 1 ? null : frame + 1];

test("a request that follows is answered with the frame after the one it shows, decoded once", async () => {
  pool.size = 5;
  const video = await open({ stallTimeoutMs: 1_000 });
  try {
    for (let step = 0; step < FRAMES * 2; step += 1) {
      const frame = Math.floor(step / 2);
      assert.deepEqual(
        await pairAt(video, (BigInt(step) * TICKS_PER_FRAME) / 2n),
        pairOf(frame),
        `step ${step}`,
      );
    }
    assert.equal(decoder.decoded, FRAMES);
    assert.deepEqual(
      await pairAt(video, 200n * TICKS_PER_FRAME),
      pairOf(FRAMES - 1),
    );
    assert.equal(decoder.decoded, FRAMES);
  } finally {
    video.close();
    pool.size = undefined;
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a reverse run that follows keeps the frame after the top of each window", async () => {
  const video = await open({ maxReverseFrameBytes: 10 * FRAME_BYTES });
  try {
    for (let frame = FRAMES - 1; frame >= 0; frame -= 1)
      assert.deepEqual(
        await pairAt(video, BigInt(frame) * TICKS_PER_FRAME),
        pairOf(frame),
        `frame ${frame}`,
      );
    assert.ok(decoder.decoded < 330, `${decoder.decoded} packets decoded`);
    assert.ok(video.reverseWindowsBuilt <= 12, `${video.reverseWindowsBuilt}`);
  } finally {
    video.close();
  }
  assert.equal(decoder.surfacesHeld, 0, "closing releases every surface");
});

test("the top of a reverse window built for a request that did not follow is decoded on for one that does", async () => {
  const video = await open({ maxReverseFrameBytes: 10 * FRAME_BYTES });
  try {
    for (const frame of [50, 49, 48]) await presented(video, frame);
    assert.ok(video.reverseWindowsBuilt >= 1);
    assert.deepEqual(await pairAt(video, 48n * TICKS_PER_FRAME), pairOf(48));
    assert.deepEqual(await pairAt(video, 47n * TICKS_PER_FRAME), pairOf(47));
  } finally {
    video.close();
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a decoder that runs out of surfaces fails the request, and a seek after it decodes", async () => {
  pool.size = 3;
  const video = await open({ stallTimeoutMs: 50 });
  const held = [];
  try {
    const refill = (frame) =>
      video.refill({
        sourceId: "clip",
        mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
        reason: "prefetch",
        generation: 0,
      });
    await assert.rejects(async () => {
      for (let frame = 0; frame < FRAMES; frame += 1)
        held.push((await refill(frame)).frame);
    }, /stalled/);
    for (const frame of held.splice(0)) frame.close();
    assert.equal(await presented(video, 40), 40);
    assert.equal(await presented(video, 41), 41);
  } finally {
    for (const frame of held) frame.close();
    video.close();
    pool.size = undefined;
  }
  assert.equal(decoder.surfacesHeld, 0, "a stalled read releases what it held");
});

test("a decoder that fails in hardware is replaced once by a software decoder", async () => {
  hardware.fails = true;
  hardware.configs = [];
  const video = await open();
  try {
    assert.equal(await presented(video, 40), 40);
    assert.equal(await presented(video, 41), 41);
    assert.equal(video.softwareFallback, "EncodingError: Decoding error.");
    assert.equal(hardware.configs[0], "no-preference");
    assert.ok(hardware.configs.slice(1).every((c) => c === "prefer-software"));
  } finally {
    video.close();
    hardware.fails = false;
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a decoder that fails in software too rejects the request", async () => {
  hardware.fails = true;
  hardware.software = true;
  hardware.configs = [];
  const video = await open();
  try {
    await assert.rejects(
      video.refill({
        sourceId: "clip",
        mediaTimeTicks: 0n,
        reason: "prefetch",
        generation: 0,
      }),
      (error) => {
        assert.equal(error.code, "DECODE_UNAVAILABLE");
        assert.equal(error.cause.name, "EncodingError");
        assert.equal(error.facts.kind, "video");
        return true;
      },
    );
    assert.deepEqual(
      [...new Set(hardware.configs)],
      ["no-preference", "prefer-software"],
    );
  } finally {
    video.close();
    hardware.fails = false;
    hardware.software = false;
  }
});

for (const [name, first] of [
  ["the first frame asked for", undefined],
  ["a later one", 0],
])
  test(`a damaged packet that ${name} needs is the file's failure, not the browser's`, async () => {
    hardware.damaged = 10;
    decoder.decoded = 0;
    const video = await open();
    try {
      if (first !== undefined)
        assert.equal(await presented(video, first), first);
      await assert.rejects(presented(video, 20), (error) => {
        assert.ok(decoder.decoded > 0, "frames before the damage decoded");
        assert.equal(`${error.name} ${error.code}`, "EncodingError 0");
        return true;
      });
    } finally {
      video.close();
      hardware.damaged = undefined;
    }
  });

test("a decoder that failed in software too starts from the browser's choice again", async () => {
  hardware.fails = true;
  hardware.software = true;
  hardware.configs = [];
  const video = await open();
  try {
    await assert.rejects(presented(video, 40), { code: "DECODE_UNAVAILABLE" });
    hardware.fails = false;
    hardware.software = false;
    hardware.configs = [];
    assert.equal(await presented(video, 40), 40);
    assert.equal(hardware.configs[0], "no-preference");
    assert.equal(video.softwareFallback, undefined);
  } finally {
    video.close();
    hardware.fails = false;
    hardware.software = false;
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a decoder that fell back to software returns to hardware on a device recovery", async () => {
  hardware.fails = true;
  hardware.configs = [];
  const video = await open();
  try {
    assert.equal(await presented(video, 40), 40);
    hardware.fails = false;
    hardware.configs = [];
    assert.equal(await presented(video, 41), 41);
    assert.ok(hardware.configs.every((c) => c === "prefer-software"));
    hardware.configs = [];
    const recovered = await video.refill({
      sourceId: "clip",
      mediaTimeTicks: 42n * TICKS_PER_FRAME,
      reason: "device-recovery",
      generation: 0,
    });
    assert.equal(recovered.frame.index, 42);
    recovered.frame.close();
    // The software decoder may still take the packet it had read ahead.
    assert.equal(hardware.configs.at(-1), "no-preference");
    assert.equal(video.softwareFallback, undefined);
  } finally {
    video.close();
    hardware.fails = false;
  }
  assert.equal(decoder.surfacesHeld, 0);
});

async function presentedAtTicks(video, ticks) {
  const decoded = await video.refill({
    sourceId: "clip",
    mediaTimeTicks: ticks,
    reason: "prefetch",
    generation: 0,
  });
  const index = decoded.frame.index;
  assert.equal(decoded.decodedTimeTicks, BigInt(index) * TICKS_PER_FRAME);
  decoded.frame.close();
  return index;
}

test("requests before a late stream's first frame all answer with it, and then play on in place", async () => {
  const late = await stream(3);
  const video = await open({}, late);
  try {
    const answered = [];
    for (let frame = 0; frame < 12; frame += 1)
      answered.push(await presented(video, frame));
    assert.deepEqual(answered, [3, 3, 3, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
  } finally {
    video.close();
  }
  const doubled = await open({}, late);
  try {
    const answered = [];
    for (let step = 0; step < 16; step += 1)
      answered.push(
        await presentedAtTicks(doubled, (BigInt(step) * TICKS_PER_FRAME) / 2n),
      );
    assert.deepEqual(
      answered,
      [3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7],
    );
  } finally {
    doubled.close();
  }
});

test("forward play after a jump back into a reverse window continues from there, not from where play stopped", async () => {
  const video = await open();
  try {
    for (const frame of [60, 59, 58, 57])
      assert.equal(await presented(video, frame), frame);
    for (let frame = 58; frame <= 80; frame += 1)
      assert.equal(await presented(video, frame), frame);
    for (let frame = 50; frame <= 57; frame += 1)
      assert.equal(await presented(video, frame), frame);
    for (let frame = 58; frame <= 61; frame += 1)
      assert.equal(await presented(video, frame), frame);
  } finally {
    video.close();
  }
});

test("a frame up to the presentation slack after a request is the one it shows, forward and in a reverse window", async () => {
  // WebM's millisecond time base takes the most slack.
  const video = await open();
  try {
    for (let frame = 20; frame < 26; frame += 1) {
      const at = BigInt(frame) * TICKS_PER_FRAME;
      assert.equal(
        await presentedAtTicks(video, at - PRESENTATION_SLACK_TICKS),
        frame,
      );
    }
    for (let frame = 30; frame > 24; frame -= 1) {
      const at = BigInt(frame) * TICKS_PER_FRAME;
      assert.equal(
        await presentedAtTicks(video, at - PRESENTATION_SLACK_TICKS),
        frame,
      );
      assert.equal(
        await presentedAtTicks(video, at - PRESENTATION_SLACK_TICKS - 1n),
        frame - 1,
      );
    }
  } finally {
    video.close();
  }
});

test("a reverse window keeps a frame stored up to the presentation slack after its request, so a backward run decodes each interval once per window", async () => {
  // Matroska's milliseconds put two of every three 30 fps frames a tick late.
  for (const fps of [30, 25, 24, 60]) {
    const ticksPerFrame = 120_000 / fps;
    const video = await open(
      { maxReverseFrameBytes: 6 * FRAME_BYTES },
      await stream(0, fps),
    );
    try {
      const at = async (frame) => {
        const decoded = await video.refill({
          sourceId: "clip",
          mediaTimeTicks: BigInt(Math.round(frame * ticksPerFrame)),
          reason: "prefetch",
          generation: 0,
        });
        const index = decoded.frame.index;
        decoded.frame.close();
        return index;
      };
      assert.equal(await at(FRAMES - 1), FRAMES - 1);
      decoder.decoded = 0;
      const wrong = [];
      for (let frame = FRAMES - 2; frame >= 0; frame -= 1) {
        const index = await at(frame);
        if (index !== frame) wrong.push(`${frame}->${index}`);
      }
      assert.deepEqual(wrong, [], `${fps} fps`);
      assert.equal(decoder.decoded, 275, `${fps} fps packets decoded`);
    } finally {
      video.close();
    }
  }
});

test("frames too large for two in the byte limit still answer between frames with the frame at or before", async () => {
  const video = await open({ maxCachedFrameBytes: (FRAME_BYTES * 3) / 2 });
  try {
    const half = TICKS_PER_FRAME / 2n;
    for (let frame = 10; frame < 16; frame += 1)
      assert.equal(
        await presentedAtTicks(video, BigInt(frame) * TICKS_PER_FRAME + half),
        frame,
      );
    for (let step = 0; step < 8; step += 1)
      assert.equal(
        await presentedAtTicks(
          video,
          16n * TICKS_PER_FRAME + (BigInt(step) * TICKS_PER_FRAME) / 4n,
        ),
        16 + Math.floor(step / 4),
      );
  } finally {
    video.close();
  }
});

test("a stall timeout longer than a timer can hold is refused before the input is read", async () => {
  await assert.rejects(
    MediabunnyVideoDecoder.open("video", new ArrayBuffer(0), noHeaders, {
      stallTimeoutMs: Number.MAX_SAFE_INTEGER,
    }),
    (error) =>
      error instanceof RangeError &&
      /stallTimeoutMs .*2147483647/.test(error.message),
  );
});

test("a software decoder asked for is checked when the track opens", async (t) => {
  const asked = [];
  let supported = false;
  const original = globalThis.VideoDecoder;
  globalThis.VideoDecoder = {
    async isConfigSupported(config) {
      asked.push(config);
      return { supported, config };
    },
  };
  t.after(() => {
    globalThis.VideoDecoder = original;
  });
  await assert.rejects(open({ hardwareAcceleration: "prefer-software" }), {
    code: "software_decode_unavailable",
    message: /no software decoder for vp8/,
  });
  assert.equal(asked.length, 1);
  assert.equal(asked[0].codec, "vp8");
  assert.equal(asked[0].hardwareAcceleration, "prefer-software");
  supported = true;
  (await open({ hardwareAcceleration: "prefer-software" })).close();
  (await open()).close();
  assert.equal(asked.length, 2);
});

function sought(video, frame, onNearest, signal) {
  return video.refill(
    {
      sourceId: "clip",
      mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
      reason: "prefetch",
      generation: 0,
    },
    signal,
    onNearest,
  );
}

test("a seek far past a keyframe gives that keyframe before its answer, and each keyframe once in a row", async () => {
  const video = await open();
  const given = [];
  const seek = async (frame) => {
    const answer = await sought(video, frame, (nearest) => {
      assert.equal(
        nearest.decodedTimeTicks,
        BigInt(nearest.frame.index) * TICKS_PER_FRAME,
      );
      given.push(nearest.frame.index);
      nearest.frame.close();
    });
    assert.equal(answer.frame.index, frame);
    answer.frame.close();
    return given.splice(0);
  };
  try {
    assert.deepEqual(await seek(29), [0]);
    assert.deepEqual(await seek(10), [], "the same keyframe");
    assert.deepEqual(await seek(12), [], "decoded on from the last frame");
    assert.deepEqual(await seek(88), [60]);
    assert.deepEqual(await seek(20), [0]);
    assert.deepEqual(await seek(89), [60]);
    assert.deepEqual(await seek(34), [], "four frames from its keyframe");
    assert.deepEqual(await seek(89), [60]);
  } finally {
    video.close();
  }
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(decoder.surfacesHeld, 0);
});

test("a seek gives its keyframe only when that is nearer than the frame last given", async () => {
  const video = await open();
  const given = [];
  const seek = async (frame) => {
    const answer = await sought(video, frame, (nearest) => {
      given.push(nearest.frame.index);
      nearest.frame.close();
    });
    assert.equal(answer.frame.index, frame);
    answer.frame.close();
    return given.splice(0);
  };
  try {
    for (let frame = 60; frame < 86; frame += 1) await presented(video, frame);
    assert.deepEqual(await seek(75), []);
    assert.deepEqual(await seek(85), []);
    assert.deepEqual(await seek(66), [60]);
    assert.deepEqual(await seek(85), []);
    assert.deepEqual(await seek(55), [30]);
  } finally {
    video.close();
  }
});

test("requests in any order are answered with their own frame and the one after it", async () => {
  const askFor = async (video, frame, following, reason = "prefetch") => {
    const answer = await video.refill({
      sourceId: "clip",
      mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
      reason,
      generation: 0,
      ...(following ? { following } : {}),
    });
    const indexes = [answer.frame.index];
    if (following) indexes.push(answer.following?.frame.index ?? null);
    answer.frame.close();
    answer.following?.frame.close();
    return indexes;
  };
  const expected = (frame, following) => [
    Math.min(frame, FRAMES - 1),
    ...(following ? [frame < FRAMES - 1 ? frame + 1 : null] : []),
  ];
  const video = await open();
  for (const [frame, following] of [
    [73],
    [60, true],
    [59],
    [6],
    [59, true],
    [11],
  ])
    assert.deepEqual(
      await askFor(video, frame, following),
      expected(frame, following),
      `frame ${frame}`,
    );
  video.close();

  let state = 20_261;
  const random = (below) => {
    state = (Math.imul(state, 1_103_515_245) + 12_345) & 0x7fffffff;
    return (state >>> 8) % below;
  };
  for (let run = 0; run < 120; run += 1) {
    const options = [
      {},
      { maxCachedFrames: 2 },
      { maxCachedFrames: 3, maxReverseFrameBytes: 4 * FRAME_BYTES },
    ][run % 3];
    const video = await open(options);
    const asked = [];
    let frame = random(FRAMES);
    for (let step = 0; step < 40; step += 1) {
      const near = random(3) > 0;
      frame = near
        ? Math.max(0, Math.min(FRAMES + 1, frame + random(7) - 4))
        : random(FRAMES + 2);
      const following = random(2) === 0;
      const reason = random(8) === 0 ? "seek" : "prefetch";
      asked.push(
        `${frame}${following ? "+" : ""}${reason === "seek" ? "s" : ""}`,
      );
      assert.deepEqual(
        await askFor(video, frame, following, reason),
        expected(frame, following),
        `run ${run}: ${asked.join(", ")}`,
      );
    }
    video.close();
  }
  assert.equal(decoder.surfacesHeld, 0);
});

test("a seek given up at its keyframe decodes no further, and the next one answers", async () => {
  const video = await open();
  const stop = new AbortController();
  const reason = new Error("superseded");
  pool.size = 4;
  try {
    let decodedThen;
    await assert.rejects(
      sought(
        video,
        29,
        ({ frame }) => {
          frame.close();
          decodedThen = decoder.decoded;
          stop.abort(reason);
        },
        stop.signal,
      ),
      reason,
    );
    await new Promise((resolve) => setTimeout(resolve, 5));
    assert.ok(decodedThen < 15, `${decodedThen} frames by the keyframe`);
    assert.ok(decoder.decoded < 20, `${decoder.decoded} frames decoded`);
    assert.equal(await presented(video, 70), 70);
  } finally {
    pool.size = undefined;
    video.close();
  }
});

test("the mediabunny decoder refuses a limit on queued frames", async () => {
  for (const [name, value] of [
    ["maxReadyFrameBytes", -1],
    ["maxReadyFrameBytes", 0.5],
    ["maxReadyFrameBytes", 16 * 1024 * 1024],
    ["maxCachedFrameBytes", -1],
  ])
    await assert.rejects(
      open({ [name]: value }),
      (error) => error instanceof RangeError && error.message.includes(name),
      `${name} ${value}`,
    );
});
