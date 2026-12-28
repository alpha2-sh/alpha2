import assert from "node:assert/strict";
import test from "node:test";

import {
  canEncodeVideo,
  CustomVideoEncoder,
  EncodedPacket,
  registerEncoder,
} from "mediabunny";

let accepts = () => true;
const asked = [];

globalThis.VideoEncoder = class VideoEncoder {
  static async isConfigSupported(config) {
    asked.push(config.codec);
    return { supported: accepts(config.codec), config };
  }
};

const {
  canEncodeVideoTrack,
  MediabunnySink,
  videoEncoderProfiles,
  videoEncoderQuality,
} = await import("../dist/mediabunny.js");

const rate = (bitrate) => ({ bitrate, bitrateMode: "variable" });
const frameRate = { num: 30, den: 1 };

/** Each case uses its own size because mediabunny caches answers by configuration. */
async function probe(codec, width, height, bitrate, accepted) {
  accepts = accepted;
  asked.length = 0;
  return canEncodeVideoTrack(codec, {
    width,
    height,
    frameRate,
    rate: rate(bitrate),
  });
}

test("at 30 fps the High profile string is the one mediabunny builds for the same size and bitrate", async () => {
  accepts = () => true;
  for (const [width, height, bitrate] of [
    [64, 36, 50_000],
    [320, 240, 500_000],
    [1280, 720, 5_000_000],
    [1920, 1080, 12_000_000],
    [1920, 1080, 60_000_000],
    [3840, 2160, 40_000_000],
    [7680, 4320, 100_000_000],
    [8192, 8192, 900_000_000],
  ]) {
    asked.length = 0;
    await canEncodeVideo("avc", {
      width,
      height,
      quality: videoEncoderQuality(rate(bitrate)),
    });
    const profiles = videoEncoderProfiles("avc", {
      width,
      height,
      frameRate,
      rate: rate(bitrate),
    });
    assert.equal(asked.length, 1);
    assert.equal(profiles[0].codecString, asked[0], `${width}x${height}`);
    const level = asked[0].slice(-2);
    assert.deepEqual(
      profiles.map((p) => [p.profile, p.codecString]),
      [
        ["High", `avc1.6400${level}`],
        ["Main", `avc1.4d00${level}`],
        ["Constrained Baseline", `avc1.42e0${level}`],
      ],
    );
  }
});

test("the level holds the frame rate's macroblocks per second", () => {
  const level = (width, height, num, den, bitrate) =>
    videoEncoderProfiles("avc", {
      width,
      height,
      frameRate: { num, den },
      rate: rate(bitrate),
    })[0].codecString.slice(-2);
  assert.equal(level(1920, 1080, 30, 1, 12_000_000), "28");
  assert.equal(level(1920, 1080, 60, 1, 12_000_000), "2a");
  assert.equal(level(3840, 2160, 30, 1, 40_000_000), "33");
  assert.equal(level(3840, 2160, 60, 1, 40_000_000), "34");
  assert.equal(level(1280, 720, 30_000, 1_001, 8_000_000), "1f");
});

test("a wide or tall frame asks for a level whose side limit holds it", () => {
  const codec = (width, height) =>
    videoEncoderProfiles("avc", {
      width,
      height,
      frameRate: { num: 24, den: 1 },
      rate: rate(4_000_000),
    })[0].codecString;
  assert.equal(codec(1920, 128), "avc1.64001f");
  assert.equal(codec(128, 1920), "avc1.64001f");
});

test("a browser that encodes High opens High and reports no fallback", async () => {
  assert.deepEqual(await probe("avc", 1280, 704, 5_000_000, () => true), {
    codecString: "avc1.64001f",
    profile: "High",
    fallbacks: [],
  });
  assert.deepEqual(asked, ["avc1.64001f"]);
});

test("a browser that refuses High opens Main and reports High as a fallback", async () => {
  const encoding = await probe("avc", 1920, 1080, 8_000_000, (codec) =>
    codec.startsWith("avc1.4d"),
  );
  assert.deepEqual(encoding, {
    codecString: "avc1.4d0028",
    profile: "Main",
    fallbacks: [
      {
        encoder: "avc1.640028",
        profile: "High",
        reason: "unsupported",
        detail: "this browser does not encode H.264 High profile at 1920x1080",
      },
    ],
  });
  assert.deepEqual(asked, ["avc1.640028", "avc1.4d0028"]);
});

test("a browser that encodes only Constrained Baseline opens it after High and Main", async () => {
  const encoding = await probe("avc", 640, 360, 1_000_000, (codec) =>
    codec.startsWith("avc1.42e0"),
  );
  assert.equal(encoding.codecString, "avc1.42e01e");
  assert.equal(encoding.profile, "Constrained Baseline");
  assert.deepEqual(
    encoding.fallbacks.map((f) => [f.profile, f.encoder]),
    [
      ["High", "avc1.64001e"],
      ["Main", "avc1.4d001e"],
    ],
  );
});

test("a quantizer with a bitrate fallback is asked for in each profile before the next", async () => {
  accepts = (codec) => codec.startsWith("avc1.4d");
  asked.length = 0;
  const encoding = await canEncodeVideoTrack("avc", {
    width: 1280,
    height: 544,
    frameRate,
    rate: { bitrate: 4_000_000, bitrateMode: "variable", quantizer: 23 },
  });
  assert.equal(encoding.profile, "Main");
  assert.deepEqual(asked, ["avc1.64001f", "avc1.64001f", "avc1.4d001f"]);
});

test("a browser that encodes no H.264 profile is refused after asking for all three", async () => {
  assert.equal(await probe("avc", 854, 480, 2_000_000, () => false), null);
  assert.deepEqual(asked, ["avc1.64001f", "avc1.4d001f", "avc1.42e01f"]);
});

test("odd frame sizes are refused in every profile without asking the browser", async () => {
  assert.equal(await probe("avc", 641, 361, 1_000_000, () => true), null);
  assert.deepEqual(asked, []);
});

test("other codecs open with mediabunny's own codec string and have no profile ladder", async () => {
  assert.deepEqual(
    videoEncoderProfiles("vp9", {
      width: 1280,
      height: 720,
      frameRate,
      rate: rate(5_000_000),
    }),
    [],
  );
  assert.deepEqual(
    await probe("vp9", 1280, 722, 5_000_000, (codec) =>
      codec.startsWith("vp09"),
    ),
    { fallbacks: [] },
  );
  assert.equal(asked.length, 1);
  assert.equal(
    await probe("hevc", 1280, 722, 5_000_000, (codec) =>
      codec.startsWith("vp09"),
    ),
    null,
  );
});

const configured = [];
let recording = false;
class RecordingEncoder extends CustomVideoEncoder {
  static supports(codec) {
    return recording && codec === "avc";
  }
  init() {
    configured.push(this.config.codec);
    this.sent = false;
  }
  encode(sample) {
    const description = new Uint8Array([
      1, 0x42, 0xe0, 0x1e, 0xff, 0xe1, 0, 4, 0x67, 0x42, 0xe0, 0x1e, 1, 0, 2,
      0x68, 0xce,
    ]);
    this.onPacket(
      new EncodedPacket(
        new Uint8Array([1, 2, 3]),
        "key",
        sample.timestamp,
        sample.duration,
      ),
      this.sent
        ? undefined
        : {
            decoderConfig: {
              codec: this.config.codec,
              codedWidth: 2,
              codedHeight: 2,
              description,
            },
          },
    );
    this.sent = true;
  }
  flush() {}
  close() {}
}
registerEncoder(RecordingEncoder);

class TestVideoFrame {
  format = "RGBX";
  codedWidth = 2;
  codedHeight = 2;
  displayWidth = 2;
  displayHeight = 2;
  timestamp = 0;
  duration = null;
  colorSpace = {};
  visibleRect = { x: 0, y: 0, width: 2, height: 2 };
  allocationSize() {
    return 16;
  }
  async copyTo() {
    return [{ offset: 0, stride: 8 }];
  }
  clone() {
    return new TestVideoFrame();
  }
  close() {}
}
globalThis.VideoFrame = TestVideoFrame;

test("the sink opens its encoder with the chosen codec string and reports it", async (t) => {
  recording = true;
  t.after(() => {
    recording = false;
  });
  const sink = new MediabunnySink({
    container: "mp4",
    durationSeconds: 10,
    videoCodec: "avc",
    videoRateControl: rate(1_000_000),
    videoCodecString: "avc1.42e00a",
    videoLatencyMode: "quality",
    frameRate: { num: 30, den: 1 },
    destination: { kind: "memory", maxBytes: 1 << 20 },
  });
  assert.equal(sink.videoCodecString, undefined);
  for (let index = 0; index < 3; index += 1)
    await sink.writeVideo({
      index: BigInt(index),
      timeTicks: BigInt(index * 4_000),
      frame: new TestVideoFrame(),
    });
  await sink.finish();
  assert.deepEqual(configured, ["avc1.42e00a"]);
  assert.equal(sink.videoCodecString, "avc1.42e00a");
  assert.ok(sink.output.buffer.byteLength > 0);
});
