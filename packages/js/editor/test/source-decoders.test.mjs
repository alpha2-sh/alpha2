// The decoders are stand-ins for alpha2's mediabunny adapter, which Node cannot run.
import test from "node:test";
import assert from "node:assert/strict";
import {
  MediabunnyVideoDecoder,
  MediabunnyVideoInput,
} from "alpha2/mediabunny";
import {
  IDLE_CURSORS_PER_SOURCE,
  SourcePixels,
  WARM_FILES,
} from "../dist/browser/runtime/sources.js";
import { RangeFile } from "../dist/browser/runtime/range-file.js";

function fakeDecoders(t, answer = () => ({})) {
  const opened = [];
  const open = MediabunnyVideoDecoder.open;
  MediabunnyVideoDecoder.open = async (id, file, options = {}) => {
    const decoder = {
      id,
      file,
      options,
      closed: false,
      refills: 0,
      cachedFrameBytes: 0,
      reverseCacheHits: 0,
      reverseWindowsBuilt: 0,
      async refill(request) {
        decoder.refills += 1;
        const extra = await answer(decoder, request);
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
  const pixels = new SourcePixels(null);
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

test("a source whose file was opened as it was imported reads through that container, and few such wait", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = new SourcePixels(null);
  // Nothing answers this address: the container opened ahead fails quietly, as a slow one is still pending.
  const fields = { url: "http://127.0.0.1:9/v.mp4", name: "v.mp4", size: 4096 };
  pixels.warmFile("v.mp4", new RangeFile(fields));
  pixels.warmFile("v.mp4", new RangeFile(fields));
  assert.equal(pixels.diagnostics.warmedFiles, 1);
  // The document's asset is the same file revived again, as the worker receives it: its source takes the container.
  await frame(
    pixels,
    { id: "s", kind: "video", file: new RangeFile(fields) },
    0,
    { sourceId: "s" },
  );
  assert.equal(pixels.diagnostics.warmedFiles, 0);
  assert.equal(typeof opened[0].file.resource.play, "function");
  // The same address over other bytes of it is another file.
  pixels.warmFile(
    "v.mp4",
    new RangeFile({ ...fields, offset: 1024, size: 1024 }),
  );
  await frame(
    pixels,
    { id: "s2", kind: "video", file: new RangeFile(fields) },
    0,
    { sourceId: "s2" },
  );
  assert.equal(pixels.diagnostics.warmedFiles, 1);
  // Only a few wait; the oldest beyond them closes.
  for (let i = 0; i < WARM_FILES + 2; i += 1)
    pixels.warmFile(
      `w${i}.mp4`,
      new RangeFile({ ...fields, url: `http://127.0.0.1:9/w${i}.mp4` }),
    );
  assert.equal(pixels.diagnostics.warmedFiles, WARM_FILES);
  await pixels.dispose();
  assert.equal(pixels.diagnostics.warmedFiles, 0);
});

test("a clip after a cut reads on with the decoder its source's last clip left, and a source keeps few such decoders", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = new SourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  const other = { id: "o", kind: "video", file: { name: "o.mp4" } };
  await frame(pixels, asset, 0, { sourceId: "s", consumerId: "a" });
  await frame(pixels, asset, 2, { sourceId: "s", consumerId: "b" });
  assert.equal(opened.length, 1);
  assert.equal(opened[0].refills, 2);
  assert.ok(opened[0].file instanceof MediabunnyVideoInput);
  assert.equal(opened[0].file.resource, asset.file);
  // Clips on screen together each read on a decoder of their own, over the source's one container.
  const together = ["b", "c", "d"];
  await pixels.release(new Set(["s", "o"]));
  await pixels.retainConsumers(new Set([...together, "e"]));
  for (const consumerId of together)
    await pixels.pixelsFor(asset, 3, {
      preferVideoFrame: true,
      consumerId,
      sourceId: "s",
    });
  await pixels.pixelsFor(other, 0, {
    preferVideoFrame: true,
    consumerId: "e",
    sourceId: "o",
  });
  assert.equal(opened.length, 4);
  assert.equal(opened[1].file, opened[0].file);
  assert.equal(opened[2].file, opened[0].file);
  assert.notEqual(opened[3].file, opened[0].file);
  // When they leave, the decoder that left first closes past the bound.
  await pixels.retainConsumers(new Set());
  assert.equal(pixels.diagnostics.liveDecoders, 0);
  assert.equal(pixels.diagnostics.idleDecoders, IDLE_CURSORS_PER_SOURCE + 1);
  assert.deepEqual(
    opened.slice(0, 3).map((decoder) => decoder.closed),
    [true, false, false],
  );
  await pixels.release(new Set(["o"]));
  assert.ok(opened.slice(0, 3).every((decoder) => decoder.closed));
  assert.equal(opened[0].file.disposed, true);
  assert.equal(opened[3].closed, false);
  assert.equal(opened[3].file.disposed, false);
});

test("a clip prepared before it starts begins on the decoder prepared for it, decoded at the time asked", async (t) => {
  const asked = [];
  const opened = fakeDecoders(t, (decoder, request) => {
    asked.push([opened.indexOf(decoder), request.mediaTimeTicks]);
  });
  const pixels = new SourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  await frame(pixels, asset, 0, { sourceId: "s", consumerId: "a" });
  pixels.prepare(asset, 10, { consumerId: "b", sourceId: "s" });
  // Asked again, or for a clip that reads already, nothing more opens.
  pixels.prepare(asset, 10, { consumerId: "b", sourceId: "s" });
  pixels.prepare(asset, 10, { consumerId: "a", sourceId: "s" });
  pixels.prepare({ id: "i", kind: "image", file: { name: "i.png" } }, 0, {
    consumerId: "c",
  });
  assert.equal(pixels.diagnostics.preparedDecoders, 1);
  await frame(pixels, asset, 10.5, { sourceId: "s", consumerId: "b" });
  assert.equal(opened.length, 2);
  assert.deepEqual(asked, [
    [0, 0n],
    [1, 1_200_000n],
    [1, 1_260_000n],
  ]);
  assert.equal(pixels.diagnostics.preparedDecoders, 0);
  assert.equal(pixels.diagnostics.idleDecoders, 1);
});

test("a prepared decode that fails leaves its clip to open a decoder of its own", async (t) => {
  const opened = fakeDecoders(t, (decoder) => {
    if (opened.indexOf(decoder) === 0) throw new Error("the decoder stalled");
  });
  const pixels = new SourcePixels(null);
  const asset = { id: "s", kind: "video", file: { name: "s.mp4" } };
  pixels.prepare(asset, 1, { consumerId: "b", sourceId: "s" });
  const decoded = await frame(pixels, asset, 1, {
    sourceId: "s",
    consumerId: "b",
  });
  assert.equal(decoded.kind, "video-frame");
  assert.equal(opened.length, 2);
  assert.equal(opened[0].closed, true);
  assert.deepEqual(pixels.decodeFallbacks, []);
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
  const pixels = new SourcePixels(null);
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
    throw new Error("unsupported codec");
  };
  t.after(() => {
    MediabunnyVideoDecoder.open = open;
  });
  const pixels = new SourcePixels(null);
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
  const pixels = new SourcePixels(null);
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
  const pixels = new SourcePixels(null);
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
  // The software cursor closes with its consumer; the consumer's waits for the source's next clip.
  await pixels.retainConsumers(new Set());
  assert.ok(!opened[0].closed && opened[1].closed);
  assert.equal(pixels.diagnostics.liveDecoders, 0);
  assert.equal(pixels.diagnostics.idleDecoders, 1);
  await pixels.release(new Set());
  assert.ok(opened[0].closed);
});

test("the decoder budget counts consumers: a software cursor beside its consumer's is not counted again, one alone is", async (t) => {
  const opened = fakeDecoders(t);
  const pixels = new SourcePixels(null, { decoderLimit: 1 });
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
  const pixels = new SourcePixels(null);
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
  MediabunnyVideoDecoder.open = async (id, file, options = {}) => {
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
    () => new SourcePixels(null, { videoDecode: "hardware" }),
    RangeError,
  );
  const pixels = new SourcePixels(null, { videoDecode: "software" });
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
  const pixels = new SourcePixels(null);
  for (const expected of [1, 2]) {
    await assert.rejects(
      frame(pixels, asset, 0, { sourceId: "s" }),
      (error) => error.code === 4,
    );
    assert.equal(clones.length, expected);
    assert.equal(clones.at(-1).unloaded, true);
    assert.equal(pixels.diagnostics.fallbackVideos, 0);
  }
  await pixels.dispose();
});
