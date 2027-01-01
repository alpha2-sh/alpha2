// The decoders are stand-ins for alpha2's mediabunny adapter, which Node cannot run.
import assert from "node:assert/strict";
import {
  MediabunnyVideoDecoder,
  MediabunnyVideoInput,
} from "alpha2/mediabunny";
import { decoderCursorKey } from "alpha2/frame-supply";
import { testUnless, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const { SourcePixels } = skip
  ? {}
  : await import("../dist/browser/runtime/sources.js");

const stoppedClock = { now: () => 0, every: () => () => {} };

const sourcePixels = (library, options) =>
  new SourcePixels(library, { clock: stoppedClock, ...options });

function handClock() {
  let now = 0;
  const ticks = new Set();
  return {
    now: () => now,
    every(_ms, tick) {
      ticks.add(tick);
      return () => ticks.delete(tick);
    },
    get running() {
      return ticks.size > 0;
    },
    async pass(ms) {
      for (const end = now + ms; now < end;) {
        now = Math.min(end, now + 250);
        for (const tick of [...ticks]) tick();
      }
      await new Promise(setImmediate);
    },
  };
}

function fakeDecoders(t, answer = () => ({})) {
  const opened = [];
  const open = MediabunnyVideoDecoder.open;
  MediabunnyVideoDecoder.open = async (id, file, _headers, options = {}) => {
    const decoder = {
      id,
      file,
      options,
      closed: false,
      refills: 0,
      flushes: 0,
      cachedFrameBytes: 0,
      reverseCacheHits: 0,
      reverseWindowsBuilt: 0,
      async refill(request, signal, onNearest) {
        decoder.refills += 1;
        const extra = await answer(decoder, request, { signal, onNearest });
        return {
          frame: {
            timestamp: Number(request.mediaTimeTicks) / 0.12,
            duration: 33_333,
            displayWidth: 16,
            displayHeight: 16,
            close() {},
          },
          ...extra,
        };
      },
      async flush() {
        decoder.flushes += 1;
      },
      close() {
        decoder.closed = true;
      },
    };
    opened.push(decoder);
    return decoder;
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
  });
  return opened;
}

async function frame(
  pixels,
  layer,
  seconds,
  { sourceId, consumerId = "clip" },
) {
  await pixels.release(new Set([sourceId]));
  await pixels.retainConsumers(new Set([consumerId]));
  return pixels.pixelsFor(layer, seconds, {
    preferVideoFrame: true,
    consumerId,
    sourceId,
  });
}

test("a source read through its proxy keeps one decoder across frames, and starts over when it reads its original again", async (t) => {
  // Decoders are keyed by engine source ID, not the runtime asset's (`proxy:<hash>`), or every
  // frame would reopen the proxy's decoder.
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null);
  const proxy = { id: "proxy:abc", kind: "video", file: { name: "proxy.mp4" } };
  for (let i = 0; i < 5; i += 1)
    await frame(pixels, proxy, i / 30, { sourceId: "clip-source" });
  assert.equal(opened.length, 1);
  assert.equal(opened[0].closed, false);
  assert.equal(pixels.diagnostics.liveDecoders, 1);
  const original = {
    id: "clip-source",
    kind: "video",
    file: { name: "original.mov" },
  };
  for (let i = 5; i < 8; i += 1)
    await frame(pixels, original, i / 30, { sourceId: "clip-source" });
  assert.equal(opened.length, 2);
  assert.equal(opened[0].closed, true);
  assert.equal(opened[1].file.resource, original.file);
  assert.equal(pixels.diagnostics.liveDecoders, 1);
  await pixels.release(new Set());
  assert.equal(opened[1].closed, true);
  assert.equal(pixels.diagnostics.liveDecoders, 0);
});

test("a decoder read that fails is read again by a decoder opened again, and only frames that keep failing fall back for good", async (t) => {
  let failing = 0;
  const opened = fakeDecoders(t, () => {
    if (failing > 0) {
      failing -= 1;
      throw new Error("the decoder stalled");
    }
    return {};
  });
  const pixels = sourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  const read = (seconds) => frame(pixels, asset, seconds, { sourceId: "s" });
  await read(0);
  failing = 1;
  const retried = await read(1 / 30);
  assert.equal(retried.kind, "video-frame");
  assert.equal(opened.length, 2);
  assert.equal(opened[0].closed, true);
  assert.deepEqual(pixels.decodeFallbacks, []);
  failing = 2;
  await assert.rejects(read(2 / 30), /No worker decoder/);
  assert.equal((await read(3 / 30)).kind, "video-frame");
  assert.deepEqual(pixels.decodeFallbacks, [
    {
      kind: "element-seek",
      sourceId: "s",
      reason: "the decoder stalled",
      frames: 1,
      permanent: false,
    },
  ]);
  failing = 6;
  for (const seconds of [4, 5, 6])
    await assert.rejects(read(seconds / 30), /No worker decoder/);
  const opens = opened.length;
  await assert.rejects(read(7 / 30), /No worker decoder/);
  assert.equal(opened.length, opens, "no decoder opened once it gave up");
  assert.deepEqual(pixels.decodeFallbacks, [
    {
      kind: "element-seek",
      sourceId: "s",
      reason: "the decoder stalled",
      frames: 5,
      permanent: true,
    },
  ]);
  assert.equal(pixels.diagnostics.decodeFallbackFrames, 5);
});

test("a decoder that cannot open falls back for good at once", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  let opens = 0;
  MediabunnyVideoDecoder.open = async () => {
    opens += 1;
    throw Object.assign(new Error("unsupported codec"), {
      code: "DECODE_UNAVAILABLE",
    });
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
  });
  const pixels = sourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mkv" } };
  for (const seconds of [0, 1 / 30])
    await assert.rejects(
      frame(pixels, asset, seconds, { sourceId: "s" }),
      /No worker decoder/,
    );
  assert.equal(opens, 1);
  assert.deepEqual(pixels.decodeFallbacks, [
    {
      kind: "element-seek",
      sourceId: "s",
      reason: "unsupported codec",
      frames: 2,
      permanent: true,
    },
  ]);
});

for (const [what, failure] of [
  [
    "a server that does not answer",
    () =>
      Object.assign(new Error("Cannot read s.mp4"), {
        code: "unreadable_media",
      }),
  ],
  [
    "a local file that is gone",
    () => new DOMException("The file could not be read", "NotReadableError"),
  ],
  [
    "a decoder's report of a failed read",
    () =>
      Object.assign(
        new Error("decode failed", {
          cause: new DOMException("gone", "NotFoundError"),
        }),
        { code: "DECODE_FAILED" },
      ),
  ],
])
  test(`${what} rejects the frame and keeps the decoder path`, async (t) => {
    const opened = fakeDecoders(t);
    const open = MediabunnyVideoDecoder.open;
    let unreadable = true;
    let opens = 0;
    MediabunnyVideoDecoder.open = async (...args) => {
      opens += 1;
      if (unreadable) throw failure();
      return open(...args);
    };
    const pixels = sourcePixels(null);
    const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
    for (let failed = 0; failed < 5; failed += 1)
      await assert.rejects(
        frame(pixels, asset, failed / 30, { sourceId: "s" }),
        { code: "unreadable_media" },
      );
    assert.equal(opens, 5);
    assert.deepEqual(pixels.decodeFallbacks, []);
    unreadable = false;
    await frame(pixels, asset, 1, { sourceId: "s" });
    assert.equal(opened.length, 1);
  });

test("a file whose first read failed is opened again by a later frame", async (t) => {
  const opened = fakeDecoders(t);
  const open = MediabunnyVideoDecoder.open;
  let opens = 0;
  MediabunnyVideoDecoder.open = async (...args) => {
    opens += 1;
    if (opens === 1) throw new Error("https://media.test/s.mp4 answered 503");
    return open(...args);
  };
  const pixels = sourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  const answers = [];
  for (const seconds of [0, 1 / 30, 2 / 30])
    answers.push(
      await frame(pixels, asset, seconds, { sourceId: "s" }).then(
        ({ kind }) => kind,
        (error) => error.code,
      ),
    );
  assert.equal(answers.at(-1), "video-frame", JSON.stringify(answers));
  assert.equal(opens, 2);
  assert.equal(opened.length, 1);
  assert.ok(
    pixels.decodeFallbacks.every(({ permanent }) => !permanent),
    JSON.stringify(pixels.decodeFallbacks),
  );
});

test("a file that cannot be opened for three frames in a row falls back for good", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  let opens = 0;
  MediabunnyVideoDecoder.open = async () => {
    opens += 1;
    throw new Error("the container is damaged");
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
  });
  const pixels = sourcePixels(null);
  const asset = video("s");
  for (let index = 0; index < 4; index += 1)
    await assert.rejects(
      frame(pixels, asset, index / 30, { sourceId: "s" }),
      /No worker decoder/,
    );
  assert.equal(opens, 6, "each of three frames opens the file twice");
  assert.equal(pixels.decodeFallbacks[0].permanent, true);
});

test("a file that is no longer the imported one fails its read, without an element seek", async (t) => {
  let failure = Object.assign(new Error("changed"), { code: "media_changed" });
  const opened = fakeDecoders(t, () => {
    if (failure) throw failure;
    return {};
  });
  const pixels = sourcePixels(null);
  const asset = video("s");
  await assert.rejects(frame(pixels, asset, 0, { sourceId: "s" }), {
    code: "media_changed",
  });
  assert.equal(opened.length, 1, "a changed file is not read again");
  assert.deepEqual(pixels.decodeFallbacks, []);
  failure = null;
  assert.equal(
    (await frame(pixels, asset, 0, { sourceId: "s" })).kind,
    "video-frame",
  );
});

test("a frame asked for with the one after it carries that frame, or none where the source ends", async (t) => {
  const asked = [];
  fakeDecoders(t, (_decoder, request) => {
    asked.push(Object.hasOwn(request, "following"));
    if (!request.following) return {};
    return {
      following:
        request.mediaTimeTicks >= 8_000n
          ? null
          : {
              decodedTimeTicks: 8_000n,
              frame: {
                timestamp: 66_667,
                duration: 33_333,
                displayWidth: 16,
                displayHeight: 16,
                close() {},
              },
            },
    };
  });
  const pixels = sourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  await pixels.retainConsumers(new Set(["clip"]));
  const ask = (seconds, options) =>
    pixels.pixelsFor(asset, seconds, {
      preferVideoFrame: true,
      consumerId: "clip",
      sourceId: "s",
      ...options,
    });

  const plain = await ask(0);
  assert.equal("following" in plain, false);
  const mixed = await ask(1 / 30, { following: true });
  assert.equal(mixed.following.kind, "video-frame");
  assert.equal(mixed.following.physicalTimeMicroseconds, 66_667);
  assert.equal((await ask(0.1, { following: true })).following, null);
  const software = await ask(1 / 30, { following: true, decode: "software" });
  assert.equal(software.following.physicalTimeMicroseconds, 66_667);
  assert.deepEqual(asked, [false, true, true, true]);
});

test("a frame asked for in software decodes on a cursor of its own, opened for software, beside the consumer's", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  for (let i = 0; i < 3; i += 1)
    await frame(pixels, asset, i / 30, { sourceId: "s" });
  const software = (seconds) =>
    pixels.pixelsFor(asset, seconds, {
      preferVideoFrame: true,
      consumerId: "clip",
      sourceId: "s",
      decode: "software",
    });
  const decoded = await software(1 / 30);
  assert.equal(decoded.kind, "video-frame");
  assert.equal(decoded.physicalTimeMicroseconds, decoded.frame.timestamp);
  assert.equal(opened.length, 2);
  assert.deepEqual(opened[0].options, {});
  assert.deepEqual(opened[1].options, {
    hardwareAcceleration: "prefer-software",
  });
  assert.equal(opened[0].refills, 3, "the consumer's cursor did not move");
  await software(2 / 30);
  assert.equal(opened.length, 2, "the software cursor stays open");
  assert.equal(opened[1].refills, 2);
  await frame(pixels, asset, 3 / 30, { sourceId: "s" });
  assert.equal(opened[0].refills, 4);
  await pixels.retainConsumers(new Set());
  assert.deepEqual([opened[0].closed, opened[1].closed], [false, true]);
  assert.equal(pixels.diagnostics.idleDecoders, 1);
  assert.equal(pixels.diagnostics.liveDecoders, 0);
});

test("the decoder budget counts consumers: a software cursor beside its consumer's is not counted again, one alone is", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null, { decoderLimit: 1 });
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  const software = (consumerId) =>
    pixels.pixelsFor(asset, 0, {
      preferVideoFrame: true,
      consumerId,
      sourceId: "s",
      decode: "software",
    });
  await frame(pixels, asset, 0, { sourceId: "s" });
  await software("clip");
  await frame(pixels, asset, 1 / 30, { sourceId: "s" });
  assert.equal(opened.length, 2);
  await assert.rejects(
    software("other"),
    (error) => error.code === "resource_budget",
  );
  assert.equal(opened.length, 2);
});

test("a software decode that fails rejects, without an element seek, and opens again next time", async (t) => {
  let failing = 1;
  const opened = fakeDecoders(t, (decoder) => {
    if (decoder.options.hardwareAcceleration === "prefer-software" && failing) {
      failing -= 1;
      throw new Error("software decoding failed");
    }
    return {};
  });
  const pixels = sourcePixels(null);
  const asset = {
    id: "s",
    kind: "video",
    file: { name: "s.mp4" },
    video: {
      cloneNode() {
        throw new Error("no element seek for a software decode");
      },
    },
  };
  const software = () =>
    pixels.pixelsFor(asset, 0, {
      preferVideoFrame: true,
      consumerId: "clip",
      sourceId: "s",
      decode: "software",
    });
  await assert.rejects(software(), /software decoding failed/);
  assert.equal(opened[0].closed, true);
  assert.equal((await software()).kind, "video-frame");
  assert.equal(opened.length, 2);
  assert.deepEqual(pixels.decodeFallbacks, []);
});

test("videoDecode software opens every source for software, and one the browser cannot decode so opens as auto, reported once", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  const opens = [];
  MediabunnyVideoDecoder.open = async (id, file, _headers, options = {}) => {
    opens.push({ id, options });
    if (id === "hevc" && options.hardwareAcceleration === "prefer-software")
      throw Object.assign(
        new Error("this browser has no software decoder for hvc1"),
        { code: "software_decode_unavailable" },
      );
    return {
      async refill(request) {
        return {
          frame: {
            timestamp: Number(request.mediaTimeTicks) / 0.12,
            duration: 33_333,
            displayWidth: 16,
            displayHeight: 16,
            close() {},
          },
        };
      },
      close() {},
    };
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
  });
  assert.throws(
    () => sourcePixels(null, { videoDecode: "hardware" }),
    RangeError,
  );
  const pixels = sourcePixels(null, { videoDecode: "software" });
  const avc = { id: "avc", kind: "video", file: { name: "a.mp4" } };
  const hevc = { id: "hevc", kind: "video", file: { name: "h.mp4" } };
  await frame(pixels, avc, 0, { sourceId: "avc", consumerId: "a" });
  for (const consumerId of ["h1", "h2"])
    await pixels.pixelsFor(hevc, 0, {
      preferVideoFrame: true,
      consumerId,
      sourceId: "hevc",
    });
  assert.deepEqual(
    opens.map(({ id, options }) => [id, options.hardwareAcceleration]),
    [
      ["avc", "prefer-software"],
      ["hevc", "prefer-software"],
      ["hevc", undefined],
      ["hevc", "prefer-software"],
      ["hevc", undefined],
    ],
  );
  assert.deepEqual(pixels.decodeFallbacks, [
    {
      kind: "software-unavailable",
      sourceId: "hevc",
      reason: "this browser has no software decoder for hvc1",
      frames: 0,
      permanent: false,
    },
  ]);
  assert.equal(pixels.diagnostics.decodeFallbackFrames, 0);
});

test("a fallback element that fails to load is dropped, so the next frame makes a new one", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  MediabunnyVideoDecoder.open = async () => {
    throw Object.assign(new Error("no decoder for this codec"), {
      code: "unsupported_codec",
    });
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
  });
  const clones = [];
  const asset = {
    id: "s",
    kind: "video",
    file: { name: "s.mp4" },
    duration: 1,
    video: {
      cloneNode() {
        const clone = new EventTarget();
        Object.assign(clone, {
          error: { code: 4, message: "refused" },
          unloaded: false,
          load() {
            if (clone.unloaded) return;
            setTimeout(() => clone.dispatchEvent(new Event("error")), 0);
          },
          removeAttribute() {
            clone.unloaded = true;
          },
        });
        clones.push(clone);
        return clone;
      },
    },
  };
  const pixels = sourcePixels(null);
  for (const expected of [1, 2]) {
    await assert.rejects(frame(pixels, asset, 0, { sourceId: "s" }), {
      code: "FRAME_SUPPLY_FAILED",
      message: /element of s did not load .*refused/,
    });
    assert.equal(clones.length, expected);
    assert.equal(clones.at(-1).unloaded, true);
    assert.equal(pixels.diagnostics.fallbackVideos, 0);
  }
  await pixels.dispose();
});

function countedElement(t, { rate = 30, frames = 30, calls = true } = {}) {
  const open = MediabunnyVideoDecoder.open;
  const { VideoFrame } = globalThis;
  MediabunnyVideoDecoder.open = async () => {
    throw new Error("no decoder");
  };
  globalThis.VideoFrame = class {
    timestamp = 0;
    constructor(element) {
      this.shown = element.shown;
    }
    close() {}
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
    globalThis.VideoFrame = VideoFrame;
  });
  const controls = {
    seeks: 0,
    loads: 0,
    refuses: false,
    silent: false,
    quietRepeats: false,
    callsBackBeforeSeeked: false,
    losesEarlySeeks: false,
    stuck: /** @type {"unanswered" | "unended" | "unshown" | null} */ (null),
    staysStuck: false,
  };
  const made = () => {
    /** @type {any} */
    const element = Object.assign(new EventTarget(), {
      preload: "auto",
      readyState: 0,
      duration: frames / rate,
      seeking: false,
      shown: 0,
      presented: false,
      callbacks: new Map(),
      hasSource: true,
      cloneNode: made,
      removeAttribute() {
        element.hasSource = false;
      },
      load() {
        if (!element.hasSource) return;
        element.readyState = 4;
        controls.loads += 1;
        if (!controls.staysStuck) controls.stuck = null;
        setTimeout(() => {
          element.dispatchEvent(new Event("loadeddata"));
          setTimeout(() => {
            element.presented = true;
            callBack();
          }, 10);
        });
      },
      cancelVideoFrameCallback: (handle) => element.callbacks.delete(handle),
    });
    const callBack = () => {
      if (controls.silent) return;
      const waiting = [...element.callbacks.values()];
      element.callbacks.clear();
      for (const callback of waiting)
        callback(0, { mediaTime: element.shown / rate });
    };
    if (calls)
      element.requestVideoFrameCallback = (callback) => {
        const handle = Symbol("callback");
        element.callbacks.set(handle, callback);
        return handle;
      };
    let at = 0;
    const show = () => {
      const before = element.shown;
      element.shown = Math.floor(at * rate);
      if (controls.quietRepeats && element.shown === before) return;
      callBack();
    };
    return Object.defineProperty(element, "currentTime", {
      get: () => at,
      set(seconds) {
        at = seconds;
        controls.seeks += 1;
        element.seeking = true;
        if (controls.stuck === "unanswered") return;
        if (controls.stuck === "unended") {
          setTimeout(callBack);
          return;
        }
        const lost =
          controls.stuck === "unshown" ||
          (controls.losesEarlySeeks && !element.presented);
        setTimeout(() => {
          if (controls.callsBackBeforeSeeked) show();
          element.seeking = false;
          if (controls.refuses) {
            element.error = { code: 3, message: "damaged" };
            element.dispatchEvent(new Event("error"));
            return;
          }
          element.dispatchEvent(new Event("seeked"));
          if (!lost && !controls.callsBackBeforeSeeked) setTimeout(show);
        });
      },
    });
  };
  const asset = {
    id: "s",
    kind: "video",
    file: { name: "s.mp4" },
    duration: frames / rate,
    video: made(),
  };
  const pixels = sourcePixels(null);
  t.after(() => pixels.dispose());
  const shownAt = async (seconds) => {
    const { frame: picture, physicalTimeMicroseconds } = await frame(
      pixels,
      asset,
      seconds,
      { sourceId: "s" },
    );
    return { shown: picture.shown, physicalTimeMicroseconds };
  };
  return { controls, shownAt };
}

test("an element seek shows the frame that starts at the asked time", async (t) => {
  for (const [num, den] of [
    [30, 1],
    [24_000, 1_001],
  ]) {
    const { shownAt } = countedElement(t, { rate: num / den });
    for (const index of [21, 3, 0, 29, 14]) {
      const ticks = Math.floor((index * 120_000 * den) / num);
      const { shown } = await shownAt(ticks / 120_000);
      assert.equal(shown, index);
    }
  }
});

test("a time late in a frame stays in that frame", async (t) => {
  const { shownAt } = countedElement(t);
  for (const index of [4, 20, 28])
    assert.equal((await shownAt((index + 59 / 60) / 30)).shown, index);
});

test("an element seek from just before a frame start is not skipped", async (t) => {
  const { controls, shownAt } = countedElement(t);
  assert.equal((await shownAt(0.2 - 0.0009)).shown, 5);
  assert.equal((await shownAt(0.2)).shown, 6);
  const { seeks } = controls;
  assert.equal((await shownAt(0.2)).shown, 6);
  assert.equal(controls.seeks, seeks);
});

test("an element without a picture fails with the source's name", async (t) => {
  const { controls, shownAt } = countedElement(t);
  controls.refuses = true;
  await assert.rejects(shownAt(0.5), (error) => {
    assert.ok(error instanceof Error);
    assert.equal(error.code, "FRAME_SUPPLY_FAILED");
    assert.match(error.message, /element of s failed at 0\.500 s: damaged/);
    return true;
  });
});

test("callbacks that never come are waited for twice", async (t) => {
  const { controls, shownAt } = countedElement(t);
  const { setInterval } = globalThis;
  let clocks = 0;
  t.mock.method(globalThis, "setInterval", (...timer) => {
    clocks += 1;
    return setInterval(...timer);
  });
  const clocksFor = async (seconds) => {
    clocks = 0;
    await shownAt(seconds);
    return clocks;
  };
  controls.silent = true;
  await shownAt(0.1);
  const unwaited = await clocksFor(0.2);
  assert.equal(await clocksFor(0.3), unwaited);
  controls.silent = false;
  await shownAt(0.4);
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(await clocksFor(0.6), unwaited + 1);
});

test("the first seek waits for the element's first frame", async (t) => {
  const { controls, shownAt } = countedElement(t);
  controls.losesEarlySeeks = true;
  assert.equal((await shownAt(0.5)).shown, 15);
  assert.equal(controls.seeks, 1);
});

test("a time in the first frame of a new element needs no seek", async (t) => {
  const { controls, shownAt } = countedElement(t);
  assert.equal((await shownAt(0)).shown, 0);
  assert.equal(controls.seeks, 0);
});

test("seeks that show no new frame do not end the wait for later ones", async (t) => {
  const { controls, shownAt } = countedElement(t);
  controls.quietRepeats = true;
  for (const seconds of [0.01, 0.02])
    assert.equal((await shownAt(seconds)).shown, 0);
  assert.equal((await shownAt(0.5)).shown, 15);
});

test("a callback before the seek ends is the one waited for", async (t) => {
  const { controls, shownAt } = countedElement(t);
  controls.callsBackBeforeSeeked = true;
  const started = performance.now();
  for (const index of [3, 21, 7, 14])
    assert.equal((await shownAt(index / 30)).shown, index);
  assert.equal(controls.loads, 1);
  assert.ok(performance.now() - started < 1_000);
});

test("callbacks that stop for the whole page cost a few waits, not one a seek", async (t) => {
  const now = performance.now.bind(performance);
  t.mock.method(performance, "now", () => now() * 4);
  const { controls, shownAt } = countedElement(t);
  for (const seeksBefore of [0, 1]) {
    controls.silent = false;
    await shownAt(0);
    if (seeksBefore > 0) await shownAt(0.9);
    const loads = controls.loads;
    controls.silent = true;
    const started = performance.now();
    for (let index = 1; index < 25; index += 1) await shownAt(index / 30);
    assert.equal(controls.loads, loads + 1);
    assert.ok(performance.now() - started < 9_000);
  }
  controls.silent = false;
  await shownAt(0.95);
});

test("one read loads one new element, then fails", async (t) => {
  const now = performance.now.bind(performance);
  t.mock.method(performance, "now", () => now() * 4);
  const { controls, shownAt } = countedElement(t);
  await shownAt(0.1);
  controls.staysStuck = true;
  controls.stuck = "unended";
  await assert.rejects(shownAt(0.5), { code: "FRAME_SUPPLY_FAILED" });
  assert.equal(controls.loads, 2);
});

test("an element that stops showing frames is loaded anew", async (t) => {
  const now = performance.now.bind(performance);
  t.mock.method(performance, "now", () => now() * 4);
  const { controls, shownAt } = countedElement(t);
  assert.equal((await shownAt(0.1)).shown, 3);
  assert.equal(controls.loads, 1);
  controls.stuck = "unshown";
  assert.equal((await shownAt(0.5)).shown, 15);
  assert.equal(controls.loads, 2);
  controls.stuck = "unanswered";
  assert.equal((await shownAt(0.7)).shown, 21);
  assert.equal(controls.loads, 3);
});

test("an element seek loads a media element its import never fetched", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  MediabunnyVideoDecoder.open = async () => {
    throw new Error("the decoder no longer opens");
  };
  const { VideoFrame } = globalThis;
  globalThis.VideoFrame = class {
    timestamp = 0;
    close() {}
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
    globalThis.VideoFrame = VideoFrame;
  });
  const loaded = [];
  const element = () => {
    const made = Object.assign(new EventTarget(), {
      preload: "none",
      readyState: 0,
      duration: 1,
      cloneNode: element,
      removeAttribute() {},
      load() {
        loaded.push(this.preload);
        this.readyState = 4;
        setTimeout(() => this.dispatchEvent(new Event("loadeddata")), 0);
      },
    });
    return Object.defineProperty(made, "currentTime", {
      set() {
        setTimeout(() => made.dispatchEvent(new Event("seeked")));
      },
    });
  };
  const asset = {
    id: "s",
    kind: "video",
    file: { name: "s.mp4" },
    duration: 1,
    video: element(),
  };
  const pixels = sourcePixels(null);
  const shown = await frame(pixels, asset, 0, { sourceId: "s" });
  assert.equal(shown.kind, "video-frame");
  assert.deepEqual(loaded, ["auto"]);
  assert.equal(asset.video.preload, "none");
  assert.equal(pixels.diagnostics.fallbackVideos, 1);
  await pixels.dispose();
});

const video = (id) => ({ id, kind: "video", file: { name: `${id}.mp4` } });

test("clips of one source share its container, and the next takes over the decoder the last left", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null);
  const asset = video("s");
  const show = async (seconds, consumers) => {
    await pixels.release(new Set(["s"]));
    await pixels.retainConsumers(new Set(consumers));
    for (const consumerId of consumers)
      await pixels.pixelsFor(asset, seconds, {
        preferVideoFrame: true,
        consumerId,
        sourceId: "s",
      });
  };
  await show(0, ["a", "b"]);
  assert.equal(opened.length, 2);
  assert.equal(opened[0].file, opened[1].file);
  await show(1, ["c"]);
  assert.equal(opened.length, 2);
  assert.equal(pixels.diagnostics.liveDecoders, 1);
  assert.equal(pixels.diagnostics.idleDecoders, 1);
  await pixels.dispose();
  assert.ok(opened.every(({ closed }) => closed));
  assert.equal(pixels.diagnostics.idleDecoders, 0);
  await assert.rejects(opened[0].file.open(), /disposed/);
});

test("idle decoders stay within their limits, the ones idle longest closed first", async (t) => {
  const opened = fakeDecoders(t);
  const limits = [
    { options: { maxIdleCursors: 0 }, idle: 0 },
    { options: { maxIdleCursors: 2 }, idle: 2 },
    { options: { decoderLimit: 3 }, idle: 3 },
  ];
  for (const { options, idle } of limits) {
    opened.length = 0;
    const pixels = sourcePixels(null, options);
    const live = new Set();
    for (const id of ["a", "b", "c"]) {
      live.add(id);
      await pixels.pixelsFor(video(id), 0, {
        preferVideoFrame: true,
        consumerId: id,
        sourceId: id,
      });
    }
    await pixels.retainConsumers(new Set());
    assert.equal(pixels.diagnostics.idleDecoders, idle);
    assert.deepEqual(
      opened.map(({ closed }) => closed),
      [idle < 3, idle < 2, idle < 1],
    );
    await pixels.release(new Set(["c"]));
    assert.equal(pixels.diagnostics.idleDecoders, Math.min(idle, 1));
    await pixels.pixelsFor(video("d"), 0, {
      preferVideoFrame: true,
      consumerId: "d",
      sourceId: "d",
    });
    const { liveDecoders, idleDecoders } = pixels.diagnostics;
    assert.ok(liveDecoders + idleDecoders <= pixels.decoderLimit);
    await pixels.dispose();
    assert.ok(opened.every(({ closed }) => closed));
  }
});

test("a parked decoder is flushed after two seconds and closed after ten", async (t) => {
  const opened = fakeDecoders(t);
  const clock = handClock();
  const pixels = sourcePixels(null, { clock });
  const assets = { a: video("a"), b: video("b"), c: video("c") };
  const read = (id, seconds) =>
    pixels.pixelsFor(assets[id], seconds, {
      preferVideoFrame: true,
      consumerId: id,
      sourceId: id,
    });
  await read("a", 1);
  await read("b", 1);
  await pixels.retainConsumers(new Set(["b"]));
  await pixels.prepare(assets.c, 1, { consumerId: "c", sourceId: "c" });
  const state = () =>
    opened.map(({ id, flushes, closed }) => [id, flushes, closed]);
  await clock.pass(1_750);
  assert.deepEqual(state(), [
    ["a", 0, false],
    ["b", 0, false],
    ["c", 0, false],
  ]);
  await clock.pass(500);
  assert.deepEqual(state(), [
    ["a", 1, false],
    ["b", 0, false],
    ["c", 1, false],
  ]);
  await clock.pass(7_500);
  assert.equal(opened[1].flushes, 0, "the clip on screen keeps its frames");
  await clock.pass(500);
  assert.deepEqual(state(), [
    ["a", 1, true],
    ["b", 1, false],
    ["c", 1, true],
  ]);
  const { liveDecoders, idleDecoders, preparedDecoders } = pixels.diagnostics;
  assert.deepEqual([liveDecoders, idleDecoders, preparedDecoders], [1, 0, 0]);
  assert.equal(clock.running, false, "nothing is left to give back");
  await read("b", 2);
  assert.equal(opened.length, 3, "the clip on screen reads on");
  assert.equal(clock.running, true);
  await pixels.dispose();
  assert.equal(clock.running, false);
});

test("a decoder being read is neither flushed nor closed", async (t) => {
  let answer;
  const opened = fakeDecoders(t, (_decoder, { mediaTimeTicks }) =>
    mediaTimeTicks === 0n ? {} : new Promise((resolve) => (answer = resolve)),
  );
  const clock = handClock();
  const pixels = sourcePixels(null, { clock });
  const asset = video("a");
  const read = (seconds) =>
    pixels.pixelsFor(asset, seconds, {
      preferVideoFrame: true,
      consumerId: "a",
      sourceId: "a",
    });
  await read(0);
  const slow = read(1);
  await new Promise(setImmediate);
  await clock.pass(12_000);
  await pixels.retainConsumers(new Set());
  await clock.pass(12_000);
  assert.deepEqual([opened[0].flushes, opened[0].closed], [0, false]);
  answer({});
  assert.equal((await slow).kind, "video-frame");
  await clock.pass(1_750);
  assert.equal(opened[0].flushes, 0, "two seconds count from the read's end");
  await clock.pass(500);
  assert.equal(opened[0].flushes, 1);
  await pixels.dispose();
});

test("a flushed decoder is taken over with one seek, after one that still stands before the clip", async (t) => {
  const opened = fakeDecoders(t);
  const clock = handClock();
  const pixels = sourcePixels(null, { clock });
  const asset = video("a");
  const read = (consumerId, seconds) =>
    pixels.pixelsFor(asset, seconds, {
      preferVideoFrame: true,
      consumerId,
      sourceId: "a",
    });
  await read("first", 5);
  await read("second", 1);
  await pixels.retainConsumers(new Set(["second"]));
  await clock.pass(3_000);
  await pixels.retainConsumers(new Set());
  assert.deepEqual(
    opened.map(({ flushes }) => flushes),
    [1, 0],
  );
  await read("third", 6);
  assert.deepEqual(
    opened.map(({ refills }) => refills),
    [1, 2],
  );
  await read("fourth", 6);
  assert.deepEqual(
    opened.map(({ refills }) => refills),
    [2, 2],
  );
  assert.equal(opened.length, 2);
  await pixels.dispose();
});

test("a prepared clip's first frame comes from the decoder that already sought to it", async (t) => {
  const asked = [];
  const opened = fakeDecoders(t, (_decoder, request) => {
    asked.push(request.mediaTimeTicks);
  });
  const pixels = sourcePixels(null);
  const [a, b] = [video("a"), video("b")];
  const live = new Set(["a", "b"]);
  await pixels.release(live);
  await pixels.pixelsFor(a, 0, {
    consumerId: "a",
    sourceId: "a",
    preferVideoFrame: true,
  });
  await pixels.prepare(b, 2, { consumerId: "b", sourceId: "b" });
  await pixels.prepare(b, 2, { consumerId: "b", sourceId: "b" });
  assert.equal(opened.length, 2);
  assert.equal(pixels.diagnostics.preparedDecoders, 1);
  await pixels.release(live);
  await pixels.retainConsumers(new Set(["b"]));
  assert.equal(opened[1].closed, false);
  await pixels.pixelsFor(b, 2, {
    consumerId: "b",
    sourceId: "b",
    preferVideoFrame: true,
  });
  assert.equal(opened.length, 2);
  assert.equal(pixels.diagnostics.preparedDecoders, 0);
  assert.deepEqual(asked, [0n, 240_000n, 240_000n]);
  await pixels.prepare({ ...a, kind: "image" }, 0, {
    consumerId: "x",
    sourceId: "a",
  });
  assert.equal(pixels.diagnostics.preparedDecoders, 0);
  await pixels.dispose();
});

test("a clip that goes on where the last one stopped takes over its decoder, prepared or not", async (t) => {
  for (const ahead of [false, true]) {
    const asked = [];
    const opened = fakeDecoders(t, (decoder, request) => {
      asked.push([opened.indexOf(decoder), Number(request.mediaTimeTicks)]);
    });
    const pixels = sourcePixels(null);
    const asset = video("s");
    const live = new Set(["s"]);
    const show = async (consumerId, index) => {
      await pixels.release(live);
      await pixels.retainConsumers(new Set([consumerId]));
      await pixels.pixelsFor(asset, index / 30, {
        consumerId,
        sourceId: "s",
        preferVideoFrame: true,
      });
    };
    for (let index = 0; index < 30; index += 1) {
      await show("first", index);
      if (ahead && index === 15)
        await pixels.prepare(asset, 1, {
          consumerId: "second",
          sourceId: "s",
          continues: decoderCursorKey("s", "first"),
        });
    }
    await show("second", 30);
    assert.equal(opened.length, 1, `decoders opened, prepared: ${ahead}`);
    assert.deepEqual(asked.at(-1), [0, 120_000]);
    await pixels.dispose();
  }
});

test("a clip that goes on from a decoder which is not open gets one of its own", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null);
  await pixels.prepare(video("s"), 1, {
    consumerId: "second",
    sourceId: "s",
    continues: decoderCursorKey("s", "first"),
  });
  assert.equal(opened.length, 1);
  assert.equal(pixels.diagnostics.preparedDecoders, 1);
  await pixels.dispose();
});

test("a decoder prepared for a clip that never comes is closed", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null);
  const live = new Set(["s"]);
  await pixels.release(live);
  await pixels.prepare(video("s"), 0, { consumerId: "clip", sourceId: "s" });
  for (let frames = 0; frames < 240; frames += 1) await pixels.release(live);
  assert.equal(opened[0].closed, false);
  await pixels.release(live);
  assert.equal(opened[0].closed, true);
  assert.equal(pixels.diagnostics.preparedDecoders, 0);
  await pixels.dispose();
});

test("a decoder prepared past the budget is not opened, and active ones take the room of spare ones", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null, { decoderLimit: 2 });
  const read = (id) =>
    pixels.pixelsFor(video(id), 0, {
      consumerId: id,
      sourceId: id,
      preferVideoFrame: true,
    });
  await read("a");
  await pixels.prepare(video("b"), 0, { consumerId: "b", sourceId: "b" });
  assert.equal(opened.length, 2);
  await read("c");
  assert.equal(opened[1].closed, true);
  assert.equal(pixels.diagnostics.preparedDecoders, 0);
  await pixels.prepare(video("d"), 0, { consumerId: "d", sourceId: "d" });
  assert.equal(opened.length, 3);
  await pixels.dispose();
});

test("a decoder closed while it is prepared or opened is closed once it has opened", async (t) => {
  const opened = fakeDecoders(t);
  const open = MediabunnyVideoDecoder.open;
  let arrive;
  const arrived = new Promise((resolve) => (arrive = resolve));
  let proceed;
  const gate = new Promise((resolve) => (proceed = resolve));
  MediabunnyVideoDecoder.open = async (...args) => {
    arrive();
    await gate;
    return open(...args);
  };
  const pixels = sourcePixels(null);
  const preparing = pixels.prepare(video("s"), 0, {
    consumerId: "clip",
    sourceId: "s",
  });
  await arrived;
  const reading = pixels.pixelsFor(video("r"), 0, {
    preferVideoFrame: true,
    consumerId: "reader",
    sourceId: "r",
  });
  await pixels.dispose();
  proceed();
  await preparing;
  await assert.rejects(reading, /was closed/);
  assert.deepEqual(
    opened.map(({ closed, refills }) => [closed, refills]),
    [
      [true, 0],
      [true, 0],
    ],
  );
  assert.deepEqual(pixels.decodeFallbacks, []);
  assert.equal(pixels.diagnostics.preparedDecoders, 0);
});

test("a clip that arrives while its decoder is prepared waits for that decoder", async (t) => {
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  let busy = 0;
  const opened = fakeDecoders(t, async () => {
    busy += 1;
    assert.equal(busy, 1);
    if (opened[0].refills === 1) await gate;
    busy -= 1;
  });
  const pixels = sourcePixels(null);
  const asset = video("s");
  const preparing = pixels.prepare(asset, 1, {
    consumerId: "clip",
    sourceId: "s",
  });
  await new Promise((resolve) => setTimeout(resolve));
  const reading = frame(pixels, asset, 1, { sourceId: "s" });
  await new Promise((resolve) => setTimeout(resolve));
  release();
  await preparing;
  assert.equal((await reading).kind, "video-frame");
  assert.equal(opened.length, 1);
  await pixels.dispose();
});

test("a preparation that fails is left for the read, which opens the container again", async (t) => {
  let failing = true;
  const opened = fakeDecoders(t, () => {
    if (failing) throw new Error("stalled");
  });
  const pixels = sourcePixels(null);
  const asset = video("s");
  await pixels.prepare(asset, 1, { consumerId: "clip", sourceId: "s" });
  assert.equal(opened[0].closed, true);
  assert.deepEqual(pixels.decodeFallbacks, []);
  failing = false;
  assert.equal(
    (await frame(pixels, asset, 1, { sourceId: "s" })).kind,
    "video-frame",
  );
  assert.notEqual(opened[0].file, opened[1].file);
  await pixels.dispose();
});

const settle = () => new Promise((resolve) => setTimeout(resolve));

test("a prepared decoder closed as it reads leaves the container to the clip that shows it", async (t) => {
  let fail;
  const opened = fakeDecoders(t, (decoder) =>
    decoder === opened[1] && !fail
      ? new Promise((_resolve, reject) => (fail = reject))
      : {},
  );
  const disposals = t.mock.method(MediabunnyVideoInput.prototype, "dispose");
  const pixels = sourcePixels(null);
  const asset = video("s");
  const options = { sourceId: "s" };
  await frame(pixels, asset, 0, options);
  const preparing = pixels.prepare(asset, 2, {
    consumerId: "next",
    sourceId: "s",
  });
  while (!fail) await settle();
  for (let i = 0; !opened[1].closed && i < 1_000; i += 1)
    await frame(pixels, asset, i / 30, options);
  assert.equal(opened[1].closed, true);
  fail(new Error("closed"));
  await preparing;
  assert.equal(disposals.mock.callCount(), 0);
  await pixels.prepare(asset, 2, { consumerId: "later", sourceId: "s" });
  assert.equal(opened[2].file, opened[0].file);
  await pixels.dispose();
});

test("a decoder that fails leaves the read-ahead of the clips beside it", async (t) => {
  const opened = fakeDecoders(t, (decoder) => {
    if (decoder === opened[1]) throw new Error("stalled");
  });
  const pixels = sourcePixels(null);
  const asset = {
    id: "s",
    kind: "video",
    file: rangeFile("https://media.test/s.mp4"),
  };
  await frame(pixels, asset, 0, { sourceId: "s" });
  const reader = opened[0].file.resource;
  const stop = t.mock.method(reader, "stop");
  await pixels.prepare(asset, 2, { consumerId: "next", sourceId: "s" });
  assert.equal(opened[1].closed, true);
  assert.equal(stop.mock.callCount(), 0);
  await pixels.dispose();
  assert.ok(stop.mock.callCount() > 0);
});

test("containers no decoder reads are kept within the idle limit, and not at all without one", async (t) => {
  const opened = fakeDecoders(t);
  for (const maxIdleCursors of [0, 2]) {
    opened.length = 0;
    const pixels = sourcePixels(null, { maxIdleCursors, decoderLimit: 8 });
    const ids = ["a", "b", "c", "d", "e"];
    for (const id of ids) {
      await pixels.release(new Set(ids));
      await pixels.retainConsumers(new Set([id]));
      await pixels.pixelsFor(video(id), 0, {
        preferVideoFrame: true,
        consumerId: id,
        sourceId: id,
      });
    }
    await pixels.retainConsumers(new Set());
    const open = [];
    for (const { id, file } of opened)
      await file.open().catch((error) => {
        if (!/disposed/.test(error.message)) open.push(id);
      });
    const idle = opened.filter(({ closed }) => !closed).length;
    assert.equal(idle, maxIdleCursors);
    assert.equal(open.length, maxIdleCursors * 2);
    await pixels.dispose();
  }
});

test("media a source no longer reads closes with its idle and prepared decoders", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = sourcePixels(null);
  const [before, after] = [video("s"), video("s")];
  await frame(pixels, before, 0, { sourceId: "s" });
  const next = { consumerId: "next", sourceId: "s" };
  await pixels.prepare(before, 1, next);
  await pixels.retainConsumers(new Set());
  assert.equal(pixels.diagnostics.idleDecoders, 1);
  assert.equal(pixels.diagnostics.preparedDecoders, 1);
  await pixels.prepare(after, 1, next);
  assert.deepEqual(
    opened.map(({ closed, file }) => [closed, file.resource]),
    [
      [true, before.file],
      [true, before.file],
      [false, after.file],
    ],
  );
  await pixels.dispose();
});

test("a decoder closed as its opening ends is closed", async (t) => {
  const opened = fakeDecoders(t);
  const open = MediabunnyVideoDecoder.open;
  const pixels = sourcePixels(null);
  let closing;
  MediabunnyVideoDecoder.open = (...args) => {
    const opening = open(...args);
    void opening
      .then(() => {})
      .then(() => (closing = pixels.release(new Set())));
    return opening;
  };
  await assert.rejects(
    frame(pixels, video("s"), 0, { sourceId: "s" }),
    /was closed/,
  );
  await closing;
  assert.equal(opened[0].closed, true);
  assert.equal(opened[0].refills, 0);
  await assert.rejects(opened[0].file.open(), /disposed/);
});

test("a decoder closed as its software decoder is refused opens nothing else", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  t.after(() => (MediabunnyVideoDecoder.open = open));
  const pixels = sourcePixels(null, { videoDecode: "software" });
  const inputs = [];
  MediabunnyVideoDecoder.open = async (_id, input) => {
    inputs.push(input);
    await pixels.dispose();
    throw Object.assign(new Error("no software decoder"), {
      code: "software_decode_unavailable",
    });
  };
  await assert.rejects(frame(pixels, video("s"), 0, { sourceId: "s" }));
  for (const input of inputs) await assert.rejects(input.open(), /disposed/);
  assert.equal(inputs.length, 1);
});

test("media whose element was never fetched and does not load is refused once and for all", async (t) => {
  const open = MediabunnyVideoDecoder.open;
  MediabunnyVideoDecoder.open = async () => {
    throw new Error("no decoder");
  };
  t.after(() => (MediabunnyVideoDecoder.open = open));
  let loads = 0;
  const asset = {
    ...video("s"),
    video: {
      preload: "none",
      cloneNode: () =>
        Object.assign(new EventTarget(), {
          error: { code: 4, message: "refused" },
          removeAttribute() {},
          load() {
            loads += 1;
            if (loads === 1)
              setTimeout(() => this.dispatchEvent(new Event("error")));
          },
        }),
    },
  };
  const pixels = sourcePixels(null);
  for (const consumerId of ["a", "a", "b"])
    await assert.rejects(
      frame(pixels, asset, 0, { sourceId: "s", consumerId }),
      { code: "unsupported_codec" },
    );
  assert.ok(loads <= 2, "one element, unloaded");
  await pixels.dispose();
});

const rangeFile = (url, size = 1_000) => ({
  format: "alpha2.range-file",
  url,
  name: "clip.mp4",
  size,
  offset: 0,
});

test("a source opens the container its file was warmed with, and only a few files stay warm", async (t) => {
  const opened = fakeDecoders(t);
  const containers = t.mock.method(
    MediabunnyVideoInput.prototype,
    "open",
    async () => {},
  );
  const disposals = t.mock.method(MediabunnyVideoInput.prototype, "dispose");
  const pixels = sourcePixels(null);
  pixels.warmFile({ name: "local.mp4" });
  assert.equal(containers.mock.callCount(), 0);
  for (const name of ["1", "2", "3", "4", "5", "5"])
    pixels.warmFile(rangeFile(`https://media.test/${name}.mp4`));
  assert.equal(containers.mock.callCount(), 5);
  assert.equal(pixels.diagnostics.warmedFiles, 4);
  const [oldest, second] = containers.mock.calls.map((call) => call.this);
  assert.deepEqual(
    disposals.mock.calls.map((call) => call.this),
    [oldest],
  );
  const asset = {
    id: "s",
    kind: "video",
    file: rangeFile("https://media.test/2.mp4"),
  };
  await frame(pixels, asset, 0, { sourceId: "s" });
  assert.equal(opened[0].file, second);
  assert.equal(pixels.diagnostics.warmedFiles, 3);
  await frame(
    pixels,
    {
      id: "r",
      kind: "video",
      file: rangeFile("https://media.test/3.mp4", 2_000),
    },
    0,
    { sourceId: "r" },
  );
  assert.equal(opened[1].file.resource.size, 2_000);
  await pixels.dispose();
  assert.equal(pixels.diagnostics.warmedFiles, 0);
});

test("a read passes on the keyframe its decoder starts from, and one given up keeps its decoder", async (t) => {
  const opened = fakeDecoders(t, (_decoder, { mediaTimeTicks }, seek) => {
    seek.onNearest?.({ frame: { timestamp: 0, close() {} }, mirror: true });
    if (seek.signal?.aborted) throw seek.signal.reason;
    return { decodedTimeTicks: mediaTimeTicks };
  });
  const pixels = sourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  for (const decode of [undefined, "software"]) {
    const stop = new AbortController();
    const nearest = [];
    const read = (onNearest) =>
      pixels.pixelsFor(asset, 1, {
        preferVideoFrame: true,
        consumerId: "clip",
        sourceId: "s",
        signal: stop.signal,
        onNearest,
        ...(decode ? { decode } : {}),
      });
    await read((frame) => nearest.push(frame));
    assert.deepEqual(
      nearest.map(({ kind, mirror, rotation, physicalTimeMicroseconds }) => [
        kind,
        mirror,
        rotation,
        physicalTimeMicroseconds,
      ]),
      [["video-frame", true, 0, 0]],
    );
    const opens = opened.length;
    await assert.rejects(
      read(() => stop.abort(new Error("superseded"))),
      /superseded/,
    );
    assert.equal(opened.length, opens);
    assert.equal(opened.at(-1).closed, false);
  }
  assert.deepEqual(pixels.decodeFallbacks, []);
});
