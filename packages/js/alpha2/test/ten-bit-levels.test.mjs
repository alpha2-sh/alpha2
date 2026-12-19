import assert from "node:assert/strict";
import test from "node:test";

const supported = [];
const configured = [];

class StubVideoEncoder {
  static async isConfigSupported(config) {
    supported.push(config);
    return { supported: true, config };
  }
  state = "unconfigured";
  #output;
  constructor({ output }) {
    this.#output = output;
  }
  configure(config) {
    configured.push(config);
    this.state = "configured";
  }
  encode() {
    this.#output({}, undefined);
  }
  async flush() {}
  close() {
    this.state = "closed";
  }
}

class StubVideoFrame {
  close() {}
}

globalThis.VideoEncoder = StubVideoEncoder;
globalThis.VideoFrame = StubVideoFrame;

const { canEncodePixels, tenBitCodecString } =
  await import("../dist/mediabunny.js");

const at = (width, height, mbps, fps) => ({
  width,
  height,
  bitrate: mbps * 1_000_000,
  ...(fps === undefined ? {} : { frameRate: { num: fps, den: 1 } }),
});

test("a 10-bit codec string names the lowest level that holds the picture", () => {
  const strings = (picture) =>
    ["vp9", "av1", "hevc"].map((codec) => tenBitCodecString(codec, picture));
  assert.deepEqual(strings(at(64, 64, 0.1, 30)), [
    "vp09.02.10.10",
    "av01.0.00M.10",
    "hvc1.2.4.L30.B0",
  ]);
  assert.deepEqual(strings(at(1920, 1080, 10, 30)), [
    "vp09.02.40.10",
    "av01.0.08M.10",
    "hvc1.2.4.L120.B0",
  ]);
  assert.deepEqual(strings(at(1920, 1080, 10, 60)), [
    "vp09.02.41.10",
    "av01.0.09M.10",
    "hvc1.2.4.L123.B0",
  ]);
  assert.deepEqual(strings(at(3840, 2160, 20, 30)), [
    "vp09.02.50.10",
    "av01.0.12M.10",
    "hvc1.2.4.L150.B0",
  ]);
  assert.deepEqual(strings(at(3840, 2160, 20, 60)), [
    "vp09.02.51.10",
    "av01.0.13M.10",
    "hvc1.2.4.L153.B0",
  ]);
});

test("without a frame rate the sample rate does not raise the level", () => {
  assert.deepEqual(
    ["vp9", "av1", "hevc"].map((codec) =>
      tenBitCodecString(codec, at(1920, 1080, 10)),
    ),
    ["vp09.02.40.10", "av01.0.08M.10", "hvc1.2.4.L120.B0"],
  );
});

test("a bitrate past a level's Main tier limit takes the next level", () => {
  assert.deepEqual(
    ["vp9", "av1", "hevc"].map((codec) =>
      tenBitCodecString(codec, at(1920, 1080, 25, 30)),
    ),
    ["vp09.02.41.10", "av01.0.12M.10", "hvc1.2.4.L150.B0"],
  );
});

test("a picture past the highest level takes the highest", () => {
  assert.deepEqual(
    ["vp9", "av1", "hevc"].map((codec) =>
      tenBitCodecString(codec, at(16_384, 16_384, 1_000, 120)),
    ),
    ["vp09.02.62.10", "av01.0.19M.10", "hvc1.2.4.L186.B0"],
  );
  assert.equal(tenBitCodecString("avc", at(64, 64, 1, 30)), undefined);
});

test("a 10-bit codec string refuses a picture that is not positive and finite", () => {
  for (const picture of [
    at(0, 64, 1, 30),
    at(64.5, 64, 1, 30),
    at(64, 64, 0, 30),
    at(64, 64, Number.POSITIVE_INFINITY, 30),
    { ...at(64, 64, 1), frameRate: { num: 30, den: 0 } },
  ])
    assert.throws(
      () => tenBitCodecString("vp9", picture),
      RangeError,
      JSON.stringify(picture),
    );
});

test("the 10-bit pixel probe asks for the picture's level, size, bitrate and rate, then encodes a small frame", async () => {
  supported.length = 0;
  configured.length = 0;
  const picture = {
    width: 3840,
    height: 2160,
    bitrate: 40_000_000,
    frameRate: { num: 60_000, den: 1_001 },
  };
  assert.equal(
    await canEncodePixels("hevc", { bitDepth: 10, alpha: false }, picture),
    true,
  );
  assert.deepEqual(supported, [
    {
      codec: "hvc1.2.4.L153.B0",
      width: 3840,
      height: 2160,
      bitrate: 40_000_000,
      framerate: 60_000 / 1_001,
    },
  ]);
  assert.deepEqual(configured, [
    {
      codec: "hvc1.2.4.L153.B0",
      width: 64,
      height: 64,
      bitrate: 500_000,
      framerate: 30,
    },
  ]);
  await assert.rejects(
    canEncodePixels("vp9", { bitDepth: 10, alpha: false }),
    RangeError,
  );
});
