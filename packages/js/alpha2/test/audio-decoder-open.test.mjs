import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { AudioSample, CustomAudioDecoder, registerDecoder } from "mediabunny";

import { MediabunnyAudioDecoder } from "../dist/mediabunny.js";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const binding = existsSync(join(wasmDirectory, "alpha2_wasm.js"))
  ? await (async () => {
      const wasm = await import(
        pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
      );
      await wasm.default({
        module_or_path: await readFile(
          join(wasmDirectory, "alpha2_wasm_bg.wasm"),
        ),
      });
      return wasm;
    })()
  : null;
const needsWasm = binding === null && "the wasm package is not built";

let mode = "fail";

/** `silent-lfe` adds a silent LFE plane to the 5.0 source, as Edge's E-AC-3 decoder does. */
class StandInEac3Decoder extends CustomAudioDecoder {
  static supports(codec) {
    return codec === "eac3";
  }
  init() {}
  decode(packet) {
    if (mode === "fail") {
      // WebCodecs reports one error through the callback, then nothing.
      if (!this.failed)
        this.onError(new DOMException("Decoding error.", "EncodingError"));
      this.failed = true;
      return;
    }
    const channels = mode === "seven" ? 7 : 6;
    const frames = 1_536;
    const data = new Float32Array(channels * frames);
    for (let plane = 0; plane < channels; plane += 1)
      data.fill(
        mode === "silent-lfe" && plane === 3 ? 0 : 0.1 * (plane + 1),
        plane * frames,
        (plane + 1) * frames,
      );
    this.onSample(
      new AudioSample({
        data,
        format: "f32-planar",
        numberOfChannels: channels,
        sampleRate: 48_000,
        timestamp: packet.timestamp,
      }),
    );
  }
  flush() {}
  close() {}
}
registerDecoder(StandInEac3Decoder);

const parametricStereo = { on: false, codec: "aac", planes: 2 };

class StandInParametricStereoDecoder extends CustomAudioDecoder {
  static supports(codec) {
    return codec === parametricStereo.codec && parametricStereo.on;
  }
  init() {}
  decode(packet) {
    const frames = 1_024;
    const planes = parametricStereo.planes;
    const data = new Float32Array(planes * frames);
    data.fill(0.1, 0, frames);
    if (this.decoded) data.fill(0.2, frames);
    this.decoded = true;
    this.onSample(
      new AudioSample({
        data,
        format: "f32-planar",
        numberOfChannels: planes,
        sampleRate: 48_000,
        timestamp: packet.timestamp,
      }),
    );
  }
  flush() {}
  close() {}
}
registerDecoder(StandInParametricStereoDecoder);

const corpus = (name) =>
  readFile(new URL(`../../../../tests/corpus/${name}`, import.meta.url)).then(
    (bytes) => new Uint8Array(bytes),
  );

const refusedWith = (facts) => (error) => {
  assert.equal(error.name, "DecodeUnavailableError");
  assert.equal(error.code, "DECODE_UNAVAILABLE");
  assert.deepEqual(error.failure, {
    code: "INVALID_INPUT",
    phase: "decode",
    stage: "decode-unavailable",
  });
  for (const [key, value] of Object.entries(facts))
    assert.deepEqual(error.facts[key], value, key);
  assert.match(error.message, /^audio: this browser cannot decode/);
  return true;
};

test(
  "a track that cannot decode is refused at open with facts",
  { skip: needsWasm },
  async () => {
    mode = "fail";
    await assert.rejects(
      MediabunnyAudioDecoder.open(
        "audio",
        await corpus("audio-eac3-5.0.mp4"),
        binding,
      ),
      refusedWith({
        kind: "audio",
        channels: 5,
        layout: ["FL", "FR", "FC", "SL", "SR"],
      }),
    );
    await assert.rejects(
      MediabunnyAudioDecoder.open(
        "audio",
        await corpus("audio-aac-3.0.mp4"),
        binding,
      ),
      refusedWith({ kind: "audio", channels: 3, layout: ["FL", "FR", "FC"] }),
    );
  },
);

test("a stream the file does not have is refused with its code", async () => {
  await assert.rejects(
    MediabunnyAudioDecoder.open(
      "audio",
      await corpus("audio-stereo-pcm.wav"),
      binding,
      { stream: 3 },
    ),
    { code: "AUDIO_STREAM_MISSING", message: /no audio stream 3/ },
  );
});

test(
  "a declared 5.0 decoded as 5.1 with a silent LFE is adopted",
  { skip: needsWasm },
  async () => {
    mode = "silent-lfe";
    const decoder = await MediabunnyAudioDecoder.open(
      "audio",
      await corpus("audio-eac3-5.0.mp4"),
      binding,
    );
    try {
      assert.deepEqual(decoder.speakers, ["FL", "FR", "FC", "LFE", "SL", "SR"]);
      const block = await decoder.refill(
        {
          sourceId: "audio",
          startMediaTimeTicks: 12_000n,
          endMediaTimeTicks: 24_000n,
          generation: 1,
        },
        48_000,
      );
      assert.deepEqual(block.speakers, decoder.speakers);
      assert.equal(block.channels.length, 6);
      const levels = block.channels.map((plane) =>
        Number(plane[plane.length >> 1].toFixed(4)),
      );
      assert.deepEqual(levels, [0.1, 0.2, 0.3, 0, 0.5, 0.6]);
    } finally {
      decoder.close();
    }
  },
);

test(
  "another channel count change is refused at open",
  { skip: needsWasm },
  async () => {
    for (const changed of ["loud-lfe", "seven"]) {
      mode = changed;
      await assert.rejects(
        MediabunnyAudioDecoder.open(
          "audio",
          await corpus("audio-eac3-5.0.mp4"),
          binding,
        ),
        (error) =>
          refusedWith({ channels: 5 })(error) &&
          /delivers (6|7) channels for a source that declares 5/.test(
            error.facts.browserError,
          ),
        changed,
      );
    }
  },
);

function decodeToPlanes(t, codec, planes) {
  Object.assign(parametricStereo, { on: true, codec, planes });
  t.after(() => {
    Object.assign(parametricStereo, { on: false, codec: "aac", planes: 2 });
  });
}

const openedSpeakers = async (bytes) => {
  const decoder = await MediabunnyAudioDecoder.open("audio", bytes, binding);
  try {
    return decoder.speakers;
  } finally {
    decoder.close();
  }
};

function withBytesReplaced(bytes, from, to) {
  const at = Buffer.from(bytes).indexOf(Buffer.from(from));
  assert.ok(
    at >= 0 && Buffer.from(bytes).indexOf(Buffer.from(from), at + 1) < 0,
  );
  const copy = new Uint8Array(bytes);
  copy.set(to, at);
  return copy;
}

test(
  "a mono AAC track that decodes to two planes, the second quiet at first, is not given an LFE",
  { skip: needsWasm },
  async (t) => {
    decodeToPlanes(t, "aac", 2);
    assert.deepEqual(
      await openedSpeakers(await corpus("audio-adts.aac")),
      ["FL", "FR"],
      "audio-adts.aac",
    );
    await assert.rejects(
      MediabunnyAudioDecoder.open(
        "audio",
        await corpus("audio-seek-aac.mp4"),
        binding,
      ),
      refusedWith({ channels: 1 }),
      "audio-seek-aac.mp4",
    );
  },
);

test(
  "a mono AAC config that leaves parametric stereo open or signals it opens as a pair",
  { skip: needsWasm },
  async (t) => {
    decodeToPlanes(t, "aac", 2);
    const original = await corpus("audio-seek-aac.mp4");
    const seekConfig = [0x11, 0x88, 0x56, 0xe5, 0x00];
    for (const config of [
      [0x11, 0x88, 0x00, 0x00, 0x00],
      [0xeb, 0x09, 0x88, 0x00, 0x00],
    ])
      assert.deepEqual(
        await openedSpeakers(withBytesReplaced(original, seekConfig, config)),
        ["FL", "FR"],
        config.join(" "),
      );
  },
);

test(
  "a silent second plane of another codec is neither a pair nor an LFE",
  { skip: needsWasm },
  async (t) => {
    decodeToPlanes(t, "opus", 2);
    await assert.rejects(
      MediabunnyAudioDecoder.open(
        "audio",
        await corpus("audio-opus.ogg"),
        binding,
      ),
      refusedWith({ channels: 1 }),
    );
  },
);

test(
  "an AAC track that rules parametric stereo out is refused another plane count",
  { skip: needsWasm },
  async (t) => {
    decodeToPlanes(t, "aac", 3);
    await assert.rejects(
      MediabunnyAudioDecoder.open(
        "audio",
        await corpus("h264-bt709-copy.mp4"),
        binding,
      ),
      refusedWith({ channels: 2 }),
    );
  },
);
