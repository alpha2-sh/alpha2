import assert from "node:assert/strict";
import test from "node:test";

import { DECODE_REFUSAL_SKIP, IMPORT_LOSS_SKIP, LUMA_AT } from "./page.mjs";

const lumaAt = new Function(`${LUMA_AT}; return lumaAt;`)();

function frame(format, bytes, stride) {
  return {
    format,
    allocationSize: () => bytes.length,
    copyTo: async (target) => {
      target.set(bytes);
      return [{ offset: 0, stride }];
    },
  };
}

test("the luma helper reads BT.709 limited-range luma from RGB and YUV layouts", async () => {
  const rgba = Uint8Array.of(0, 0, 0, 255, 230, 120, 40, 255);
  const bgra = Uint8Array.of(0, 0, 0, 255, 40, 120, 230, 255);
  // 16 + (65.481 * 230 + 128.553 * 120 + 24.966 * 40) / 255 = 139.47
  const orange = 139;
  for (const format of ["RGBA", "RGBX"])
    assert.equal(await lumaAt(frame(format, rgba, 8), 1, 0), orange, format);
  for (const format of ["BGRA", "BGRX"])
    assert.equal(await lumaAt(frame(format, bgra, 8), 1, 0), orange, format);
  assert.equal(await lumaAt(frame("RGBA", rgba, 8), 0, 0), 16);
  assert.equal(
    await lumaAt(frame("RGBX", Uint8Array.of(255, 255, 255, 255), 4), 0, 0),
    235,
  );
  const plane = Uint8Array.of(10, 20, 30, 0, 40, 50, 60, 0);
  for (const format of ["I420", "I420A", "NV12", "I444"])
    assert.equal(await lumaAt(frame(format, plane, 4), 2, 1), 60, format);
  await assert.rejects(
    lumaAt(frame("RGBAF16", plane, 4), 0, 0),
    /no luma for a RGBAF16 frame/,
  );
});

test("the engine's DECODE_UNAVAILABLE skips only when WebCodecs refuses the codec too", async () => {
  const asked = [];
  const decoders = (supported) => {
    const decoder = {
      isConfigSupported: async (config) => {
        asked.push(config);
        return { supported: supported(config.codec), config };
      },
    };
    return { VideoDecoder: decoder, AudioDecoder: decoder };
  };
  const skipWith = (globals) =>
    new Function(
      "globalThis",
      `${DECODE_REFUSAL_SKIP}; return decodeRefusalSkip;`,
    )(globals);
  const refusal = (kind, codec, channels) =>
    Object.assign(new Error(`cannot decode ${codec}`), {
      code: "DECODE_UNAVAILABLE",
      facts: { kind, codec, ...(channels ? { channels } : {}) },
    });
  const only = skipWith(decoders((codec) => codec === "avc1.64001f"));
  assert.equal(await only(refusal("video", "avc1.64001f")), null);
  const trialFailed = Object.assign(refusal("audio", "avc1.64001f"), {
    cause: new Error("EncodingError"),
  });
  assert.equal(await only(trialFailed), null, "no source was tried");
  const trying = (decodes) =>
    skipWith({
      ...decoders((codec) => codec === "avc1.64001f"),
      trialDecodes: async () => decodes,
    });
  assert.equal(
    (await trying(false)(trialFailed)).capability,
    "webcodecs-audio",
    "the source fails a plain decode too",
  );
  assert.equal(await trying(true)(trialFailed), null, "the source decodes");
  assert.equal(await trying(undefined)(trialFailed), null, "no source matched");
  assert.deepEqual(await only(refusal("video", "hvc1.1.6.L93.B0")), {
    skipped:
      "this browser does not decode the case's source (WebCodecs refuses hvc1.1.6.L93.B0): cannot decode hvc1.1.6.L93.B0",
    capability: "webcodecs-video",
  });
  assert.equal(
    (await only(refusal("audio", "ac-3", 6))).capability,
    "webcodecs-audio",
  );
  assert.deepEqual(asked.at(-1), {
    codec: "ac-3",
    sampleRate: 48000,
    numberOfChannels: 6,
  });
  const imported = (codec) =>
    Object.assign(new Error("Cannot read clip.mp4 as video"), {
      code: "unsupported_media",
      cause: refusal("video", codec),
    });
  assert.equal(
    (await only(imported("hvc1.1.6.L93.B0"))).capability,
    "webcodecs-video",
  );
  assert.equal(await only(imported("avc1.64001f")), null);
  // No codec to ask about, another error, or no WebCodecs at all.
  assert.equal(await only(refusal("video", null)), null);
  assert.equal(await only(new Error("device lost")), null);
  assert.equal(
    (await skipWith({})(refusal("audio", "opus"))).capability,
    "webcodecs-audio",
  );
  const throwing = skipWith({
    VideoDecoder: {
      isConfigSupported: async () => Promise.reject(new TypeError("bad")),
    },
  });
  assert.equal(
    (await throwing(refusal("video", "vp8"))).capability,
    "webcodecs-video",
  );
});

function importScope() {
  return new Function(
    `${IMPORT_LOSS_SKIP}; return { duringVideoImport, importLossSkip };`,
  )();
}

function settledEngine() {
  return { submittedWorkDone: () => Promise.resolve(), deviceLost: false };
}

async function thrownBy(work) {
  try {
    await work();
  } catch (error) {
    return error;
  }
  assert.fail("nothing was thrown");
}

test("video-import skip applies only to errors tagged during an upload call", async () => {
  const { duringVideoImport, importLossSkip } = importScope();
  const laterHang = Object.assign(new Error("GPU device hung: draw"), {
    code: "GPU_DEVICE_HUNG",
  });
  assert.equal(importLossSkip(true, laterHang), null);

  const tagged = await thrownBy(() =>
    duringVideoImport(settledEngine(), () => {
      throw Object.assign(new Error("GPU device hung: upload"), {
        code: "GPU_DEVICE_HUNG",
      });
    }),
  );
  assert.equal(importLossSkip(true, tagged)?.capability, "webgpu-video-import");
  assert.equal(importLossSkip(false, tagged), null);

  const preLost = await thrownBy(() =>
    duringVideoImport(settledEngine(), () => {
      throw Object.assign(new Error("device was lost"), {
        beforeImport: true,
      });
    }),
  );
  assert.equal(importLossSkip(true, preLost), null);
});

test("a hang in the draw after an upload fails the case instead of skipping it", async () => {
  const { duringVideoImport, importLossSkip } = importScope();
  const steps = [];
  const drawHang = await thrownBy(async () => {
    await duringVideoImport(settledEngine(), async () => {
      steps.push("upload");
      await Promise.resolve();
    });
    steps.push("draw");
    throw Object.assign(new Error("GPU device hung: draw"), {
      code: "GPU_DEVICE_HUNG",
    });
  });
  assert.deepEqual(steps, ["upload", "draw"]);
  assert.equal(importLossSkip(true, drawHang), null);
});

test("an import the queue never finishes is skipped after the deadline", async () => {
  const { duringVideoImport, importLossSkip } = importScope();
  const hung = {
    submittedWorkDone: () => new Promise(() => {}),
    deviceLost: false,
  };
  const started = performance.now();
  const error = await thrownBy(() => duringVideoImport(hung, () => {}, 20));
  assert.ok(performance.now() - started < 5000);
  assert.match(error.message, /GPU device hung/);
  assert.equal(importLossSkip(true, error)?.capability, "webgpu-video-import");
});

test("a device lost by the import is skipped", async () => {
  const { duringVideoImport, importLossSkip } = importScope();
  const losing = {
    submittedWorkDone: () => Promise.resolve(),
    deviceLost: false,
  };
  const error = await thrownBy(() =>
    duringVideoImport(losing, () => {
      losing.deviceLost = true;
    }),
  );
  assert.equal(importLossSkip(true, error)?.capability, "webgpu-video-import");
});

test("a refused copy in the upload is skipped", async () => {
  const { duringVideoImport, importLossSkip } = importScope();
  const error = await thrownBy(() =>
    duringVideoImport(settledEngine(), () => {
      throw new Error("Failed to copy content from video element");
    }),
  );
  assert.equal(importLossSkip(true, error)?.capability, "webgpu-video-import");
});

test("an import returns what its upload returned", async () => {
  const { duringVideoImport } = importScope();
  assert.equal(
    await duringVideoImport(settledEngine(), async () => "uploaded"),
    "uploaded",
  );
});
