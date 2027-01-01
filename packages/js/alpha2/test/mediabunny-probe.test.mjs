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

import {
  DecodeUnavailableError,
  PlanarDecodeUnavailableError,
  shownAs,
  squarePixelSize,
} from "../dist/hdr-frames.js";
import {
  accelerationFor,
  probeAudioStreams,
  probePlanarDecode,
  streamCrop,
  streamSampleAspect,
} from "../dist/mediabunny.js";
import { wasm, wasmTestOf } from "./support/wasm.mjs";

const wasmTest = wasmTestOf(import.meta.url);

/** `format` null means an opaque hardware frame. */
const browser = {
  decodes: true,
  format: "I420P10",
  software: false,
  softwareFormat: "I420P10",
  decoded: [],
  closed: 0,
};

class TestVideoFrame {
  #closed = false;
  constructor(source, init = {}) {
    this.format =
      source instanceof TestVideoFrame ? source.format : init.format;
    this.codedWidth = 64;
    this.codedHeight = 48;
    this.timestamp = init.timestamp ?? source.timestamp ?? 0;
    this.duration = init.duration ?? source.duration ?? 0;
    this.displayWidth = 64;
    this.displayHeight = 48;
    this.colorSpace = { transfer: "hlg", toJSON: () => ({}) };
  }
  allocationSize() {
    if (this.format === null)
      throw new DOMException("opaque", "NotSupportedError");
    return 64 * 48 * 3;
  }
  clone() {
    return new TestVideoFrame(this);
  }
  close() {
    if (this.#closed) return;
    this.#closed = true;
    browser.closed += 1;
  }
}

class StandInDecoder extends CustomVideoDecoder {
  static supports() {
    return browser.decodes;
  }
  init() {}
  decode(packet) {
    const software = this.config.hardwareAcceleration === "prefer-software";
    browser.decoded.push(software ? "software" : "default");
    this.onSample(
      new VideoSample(
        new TestVideoFrame(
          {},
          {
            format: software ? browser.softwareFormat : browser.format,
            timestamp: Math.round(packet.timestamp * 1e6),
            duration: Math.round(packet.duration * 1e6),
          },
        ),
      ),
    );
  }
  flush() {}
  close() {}
}

globalThis.VideoFrame = TestVideoFrame;
globalThis.VideoDecoder = {
  async isConfigSupported(config) {
    return {
      supported:
        config.hardwareAcceleration === "prefer-software"
          ? browser.software
          : browser.decodes,
      config,
    };
  },
};
registerDecoder(StandInDecoder);

const corpus = (name) =>
  readFile(new URL(`../../../../tests/corpus/${name}`, import.meta.url));

async function aspectOf(name) {
  const input = new Input({
    source: new BufferSource(await corpus(name)),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    return await streamSampleAspect(
      track,
      new EncodedPacketSink(track),
      wasm,
      await streamCrop(new Blob([await corpus(name)]), track, wasm),
    );
  } finally {
    input.dispose();
  }
}

function reset(changes = {}) {
  Object.assign(browser, {
    decodes: true,
    format: "I420P10",
    software: false,
    softwareFormat: "I420P10",
    decoded: [],
    closed: 0,
    ...changes,
  });
}

async function probe(name, declared = null) {
  const bytes = await corpus(name);
  return probePlanarDecode(new File([bytes], name, { type: "video/mp4" }), {
    declared,
    timeoutMs: 2_000,
  });
}

test("an SDR source without declared color needs no planes and is not decoded", async () => {
  reset();
  assert.deepEqual(await probe("h264-padded.mp4"), { planes: "not-required" });
  assert.deepEqual(browser.decoded, []);
});

test("an HLG source whose decoder gives planes is the decoder's", async () => {
  reset();
  assert.deepEqual(await probe("hdr-hlg.mp4"), { planes: "decoder" });
  assert.deepEqual(browser.decoded, ["default"]);
  assert.ok(browser.closed >= 1, "the frame was closed");
});

test("a declared color needs planes even on an SDR stream", async () => {
  reset({ format: null, software: true });
  const declared = {
    dynamic_range: "sdr",
    matrix: "bt601",
    primaries: "bt601",
    range: "full",
    transfer: "bt709",
  };
  assert.deepEqual(await probe("h264-padded.mp4", declared), {
    planes: "software",
  });
});

test("an opaque decoder frame with a planar software decoder is the software decoder's", async () => {
  reset({ format: null, software: true });
  assert.deepEqual(await probe("hdr-hlg.mp4"), { planes: "software" });
  assert.deepEqual(browser.decoded, ["default", "software"]);
});

test("an opaque frame with no software decoder is refused with the track's facts", async () => {
  reset({ format: null, software: false });
  await assert.rejects(probe("hdr-hlg.mp4"), (error) => {
    assert.ok(error instanceof PlanarDecodeUnavailableError, error.stack);
    assert.equal(error.code, "PLANAR_DECODE_UNAVAILABLE");
    assert.equal(error.facts.kind, "video");
    assert.equal(error.facts.transfer, "hlg");
    assert.equal(error.facts.bitDepth, 10);
    assert.equal(error.facts.frameFormat, null);
    assert.equal(error.facts.softwareDecoder, "none");
    assert.equal(error.failure.code, "INVALID_INPUT");
    assert.match(
      error.message,
      /^hdr-hlg\.mp4 is HDR video \(H\.264, 10-bit, HLG\)/,
    );
    assert.match(error.message, /no software decoder/);
    return true;
  });
  reset({ format: null, software: true, softwareFormat: null });
  await assert.rejects(
    probe("hdr-hlg.mp4"),
    (error) =>
      error instanceof PlanarDecodeUnavailableError &&
      error.facts.softwareDecoder === "opaque",
  );
});

test("an HLG track the browser cannot decode is refused before decoding", async () => {
  reset({ decodes: false, software: false });
  await assert.rejects(probe("hdr-hlg.mp4"), (error) => {
    assert.ok(error instanceof PlanarDecodeUnavailableError);
    assert.equal(error.facts.transfer, "hlg");
    assert.equal(error.facts.frameFormat, undefined);
    assert.match(error.message, /this browser cannot decode it/);
    return true;
  });
  assert.deepEqual(browser.decoded, []);
});

test("a file without a video track is refused as undecodable", async () => {
  reset();
  await assert.rejects(
    probe("recovery-aac.m4a"),
    (error) =>
      error instanceof DecodeUnavailableError &&
      error.code === "DECODE_UNAVAILABLE",
  );
});

wasmTest(
  "the sample aspect of a track is the container's, else the stream's",
  async () => {
    for (const [name, width] of [
      ["h264-bt709-pasp.mp4", 171],
      ["h264-bt709-vui-sar.mp4", 171],
      ["h264-bt709-vui-sar.ts", 171],
      ["h264-bt709-copy.mp4", 128],
      ["h264-pixel-crop.mkv", 128],
    ])
      assert.deepEqual(
        squarePixelSize(128, 96, await aspectOf(name)),
        { width, height: 96 },
        name,
      );
  },
);

test("a frame is shown at the size its track's samples give it", () => {
  for (const [visible, aspect, shown] of [
    [[720, 576], { num: 64, den: 45 }, [1024, 576]],
    [[720, 480], { num: 8, den: 9 }, [720, 540]],
    [[128, 96], { num: 1, den: 1 }, [128, 96]],
  ])
    assert.deepEqual(squarePixelSize(...visible, aspect), {
      width: shown[0],
      height: shown[1],
    });
});

test("a frame shows what its container's crop leaves", () => {
  const whole = globalThis.VideoFrame;
  class PartFrame {
    constructor(source, init) {
      Object.assign(this, source, init);
    }
    close() {
      this.closed = true;
    }
  }
  const decoded = (format, x = 0) =>
    new PartFrame(
      {},
      {
        format,
        timestamp: 40_000,
        duration: null,
        visibleRect: { x, y: 0, width: 128 - x, height: 96 },
        displayWidth: 128 - x,
        displayHeight: 96,
      },
    );
  const crop = { top: 8, bottom: 16, left: 10, right: 20 };
  const odd = { top: 7, bottom: 17, left: 9, right: 21 };
  const rect = (x, y) => ({ x, y, width: 98, height: 72 });
  globalThis.VideoFrame = PartFrame;
  try {
    for (const [frame, aspect, cut, visibleRect, shown] of [
      [decoded("I420"), undefined, crop, rect(10, 8), [98, 72]],
      [decoded("I420"), { num: 4, den: 3 }, crop, rect(10, 8), [131, 72]],
      [decoded("NV12"), undefined, odd, rect(8, 6), [98, 72]],
      [decoded(null), undefined, odd, rect(8, 6), [98, 72]],
      [decoded("I422"), undefined, odd, rect(8, 7), [98, 72]],
      [decoded("BGRX"), undefined, odd, rect(9, 7), [98, 72]],
      [
        decoded("I420", 8),
        undefined,
        crop,
        { x: 18, y: 8, width: 90, height: 72 },
        [90, 72],
      ],
    ]) {
      const part = shownAs(frame, aspect, cut);
      assert.deepEqual(part.visibleRect, visibleRect);
      assert.deepEqual([part.displayWidth, part.displayHeight], shown);
      assert.equal(part.timestamp, 40_000);
      assert.equal(frame.closed, true);
    }
    const stated = { left: 8, width: 120, height: 96 };
    for (const [x, aspect, cut, visibleRect, shown] of [
      [0, undefined, undefined, { x: 8, y: 0, width: 120, height: 96 }, 120],
      [
        0,
        { num: 4, den: 3 },
        crop,
        { x: 18, y: 8, width: 90, height: 72 },
        120,
      ],
      [8, undefined, crop, { x: 18, y: 8, width: 90, height: 72 }, 90],
    ]) {
      const part = shownAs(decoded("I420", x), aspect, cut, stated);
      assert.deepEqual(part.visibleRect, visibleRect);
      assert.equal(part.displayWidth, shown);
    }
    for (const other of [stated, { ...stated, left: 0 }]) {
      const frame = decoded("I420", other.left);
      assert.equal(shownAs(frame, undefined, undefined, other), frame);
    }
    const kept = decoded("I420");
    assert.equal(shownAs(kept, undefined, { ...crop, left: 108 }), kept);
    assert.equal(shownAs(kept, undefined), kept);
    assert.equal(kept.closed, undefined);
  } finally {
    globalThis.VideoFrame = whole;
  }
});

test("a stream that hides columns at its left is decoded in software where there is a decoder", async () => {
  const native = globalThis.VideoDecoder;
  const track = { getDecoderConfig: () => Promise.resolve({ codec: "avc1" }) };
  const cropped = { left: 8, width: 120, height: 96 };
  try {
    for (const [software, visible, expected] of [
      [true, cropped, "prefer-software"],
      [false, cropped, "prefer-hardware"],
      [true, { ...cropped, left: 0 }, "prefer-hardware"],
      [true, undefined, "prefer-hardware"],
    ]) {
      globalThis.VideoDecoder = {
        isConfigSupported: ({ codec, hardwareAcceleration }) => {
          assert.equal(codec, "avc1");
          assert.equal(hardwareAcceleration, "prefer-software");
          return Promise.resolve({ supported: software });
        },
      };
      assert.equal(
        await accelerationFor(track, visible, "prefer-hardware"),
        expected,
      );
    }
  } finally {
    globalThis.VideoDecoder = native;
  }
});

wasmTest("a sound's channels are those its packets state", async () => {
  const channels = async (name) => {
    const file = new URL(`../../../../tests/corpus/${name}`, import.meta.url);
    const streams = await probeAudioStreams(
      new Blob([await readFile(file)]),
      wasm,
    );
    return streams.map((stream) => stream.channels);
  };
  for (const [name, expected] of [
    ["audio-mp3-mono-stereo-entry.mp4", 1],
    ["audio-eac3-mono-stereo-entry.mp4", 1],
    ["audio-ac3-5.1-stereo-entry.mp4", 6],
    ["audio-ac3-5.1.mp4", 6],
    ["h264-bt709-copy.mp4", 2],
  ])
    assert.deepEqual(await channels(name), [expected], name);
});
