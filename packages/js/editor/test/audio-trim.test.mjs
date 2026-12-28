import assert from "node:assert/strict";

import { testUnless, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const { AudioWindowSupplier } = skip
  ? {}
  : await import("../dist/browser/runtime/audio.js");

const { MediabunnyAudioDecoder } = skip
  ? {}
  : await import("alpha2/mediabunny");

const RATE = 48_000;
const BLOCK = 4_096;
const TICKS_PER_SECOND = 120_000n;
const KEEP_BEHIND = 2 * RATE;
const TRIM_STEP = 2 * RATE;

const ticks = (sample) => (BigInt(sample) * TICKS_PER_SECOND) / BigInt(RATE);
const sampleAt = (tick) => Number((tick * BigInt(RATE)) / TICKS_PER_SECOND);

/** Mimics the wasm audio store: uploads replace overlapped windows; trims drop earlier ones. */
function storeEngine(needsAt) {
  const windows = new Map();
  const trims = [];
  const audioNeeds = (start, frames) =>
    JSON.stringify(
      needsAt(Number(start), frames).map(({ sourceId, start, end }) => ({
        sourceId,
        startTicks: String(ticks(start)),
        endTicks: String(ticks(end)),
      })),
    );
  return {
    windows,
    trims,
    audioNeeds,
    audioNeedsAhead: audioNeeds,
    audioRetainedWindows: (sourceId) =>
      JSON.stringify(
        (windows.get(sourceId) ?? []).map(({ start, end }) => ({
          startSample: start,
          endSample: end,
        })),
      ),
    uploadAudioBlock(sourceId, start, rate, layout, samples) {
      assert.equal(rate, RATE);
      const from = Number(start);
      const to = from + samples.length / layout;
      const kept = (windows.get(sourceId) ?? []).filter(
        (window) => window.end <= from || to <= window.start,
      );
      windows.set(sourceId, [{ start: from, end: to }, ...kept]);
    },
    releaseAudioSource: (sourceId) => windows.delete(sourceId),
    trimAudioBefore(sourceId, tick) {
      trims.push({ sourceId, tick });
      const cut = sampleAt(tick);
      windows.set(
        sourceId,
        (windows.get(sourceId) ?? [])
          .filter((window) => window.end > cut)
          .map((window) => ({ ...window, start: Math.max(window.start, cut) })),
      );
    },
  };
}

function library(...ids) {
  const buffer = {
    sampleRate: RATE,
    numberOfChannels: 1,
    length: RATE * 3_600,
    getChannelData: () => ({
      subarray: (from, to) => new Float32Array(to - from),
    }),
  };
  const assets = new Map(
    ids.map((id) => [id, { id, kind: "audio", audioBuffer: buffer }]),
  );
  return {
    get: (id) => assets.get(id),
    project: {
      settings: { sample_rate: RATE },
      sources: ids.map((id) => ({ id, kind: "audio" })),
    },
  };
}

const held = (engine, sourceId) =>
  (engine.windows.get(sourceId) ?? []).reduce(
    (sum, { start, end }) => sum + end - start,
    0,
  );

test("playing on after seeks forward keeps seconds of a source, not every window", async () => {
  const assets = library("s");
  const engine = storeEngine((start, frames) => [
    { sourceId: "s", start, end: start + frames },
  ]);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project);
  const plays = [
    ...Array.from({ length: 20 }, (_, index) => [index * 40 * RATE, 10 * RATE]),
    [800 * RATE, 700 * RATE],
  ];
  for (const [from, length] of plays) {
    for (let start = from; start < from + length; start += BLOCK) {
      await supplier.supply(start, BLOCK);
      for (const { tick } of engine.trims)
        assert.ok(
          sampleAt(tick) <= start - KEEP_BEHIND,
          `a trim at ${tick} cut what the block at ${start} reads`,
        );
      assert.ok(
        (engine.windows.get("s") ?? []).some(
          (window) => window.start <= start && start + BLOCK <= window.end,
        ),
        `the block at ${start} is held`,
      );
      assert.ok(
        held(engine, "s") <= KEEP_BEHIND + TRIM_STEP + BLOCK + 3 * RATE,
        `${held(engine, "s") / RATE} s held at ${start / RATE} s`,
      );
    }
  }
  await supplier.close();
});

test("a source two clips read at different times is trimmed below both", async () => {
  const assets = library("s");
  const engine = storeEngine((start, frames) => [
    { sourceId: "s", start, end: start + frames },
    {
      sourceId: "s",
      start: start + 30 * RATE,
      end: start + 30 * RATE + frames,
    },
  ]);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project);
  for (let start = 0; start < 60 * RATE; start += BLOCK) {
    await supplier.supply(start, BLOCK);
    const windows = engine.windows.get("s");
    for (const at of [start, start + 30 * RATE])
      assert.ok(
        windows.some(
          (window) => window.start <= at && at + BLOCK <= window.end,
        ),
        `${at} is held`,
      );
  }
  assert.ok(engine.trims.length > 0, "the source was trimmed");
  await supplier.close();
});

test("a seek back trims nothing, and playing on from there trims again", async () => {
  const assets = library("s");
  const engine = storeEngine((start, frames) => [
    { sourceId: "s", start, end: start + frames },
  ]);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project);
  await supplier.supply(100 * RATE, BLOCK);
  const trimmed = engine.trims.length;
  assert.ok(trimmed > 0);
  for (let start = 10 * RATE; start < 20 * RATE; start += BLOCK) {
    await supplier.supply(start, BLOCK);
    for (const { tick } of engine.trims.slice(trimmed))
      assert.ok(sampleAt(tick) <= start - KEEP_BEHIND);
  }
  assert.ok(engine.trims.length > trimmed, "playing on from the seek trims");
  await supplier.close();
});

test("a mix still supplying keeps what it reads from another mix's trim", async () => {
  const assets = library("s");
  const engine = storeEngine((start, frames) => [
    { sourceId: "s", start, end: start + frames },
  ]);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project);
  const early = supplier.supply(10 * RATE, BLOCK);
  const late = supplier.supply(100 * RATE, BLOCK);
  await Promise.all([early, late]);
  for (const { tick } of engine.trims)
    assert.ok(sampleAt(tick) <= 10 * RATE - KEEP_BEHIND, `trimmed at ${tick}`);
  assert.ok(
    engine.windows
      .get("s")
      .some(
        (window) =>
          window.start <= 10 * RATE && 10 * RATE + BLOCK <= window.end,
      ),
    "the earlier mix's window is held",
  );
  await supplier.close();
});

test("each audio stream a clip names is supplied and uploaded apart", async () => {
  const assets = library("s");
  const uploads = [];
  const asked = [];
  const engine = {
    audioNeeds: () =>
      JSON.stringify([
        { sourceId: "s", startTicks: "0", endTicks: String(ticks(BLOCK)) },
        {
          sourceId: "s",
          stream: 1,
          startTicks: "0",
          endTicks: String(ticks(BLOCK)),
        },
      ]),
    audioRetainedWindows: (sourceId, stream) => {
      asked.push([sourceId, stream]);
      return "[]";
    },
    uploadAudioBlock: (sourceId, start, rate, layout, samples, ends, stream) =>
      uploads.push({ sourceId, stream, layout, ends }),
    trimAudioBefore() {},
  };
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project);
  await supplier.supply(0, BLOCK);
  assert.deepEqual(
    asked.sort((a, b) => (a[1] ?? -1) - (b[1] ?? -1)),
    [
      ["s", undefined],
      ["s", 1],
    ],
  );
  assert.deepEqual(
    uploads.sort((a, b) => (a.stream ?? -1) - (b.stream ?? -1)),
    [
      { sourceId: "s", stream: undefined, layout: 1, ends: false },
      { sourceId: "s", stream: 1, layout: 24, ends: false },
    ],
  );
  await supplier.close();
});

function recordedDecoders(t, ...ids) {
  const files = new Map(ids.map((id) => [id, new File([id], id)]));
  const opened = [];
  const open = MediabunnyAudioDecoder.open;
  t.after(() => {
    MediabunnyAudioDecoder.open = open;
  });
  MediabunnyAudioDecoder.open = async (sourceId, file) => {
    const decoder = {
      name: file.name,
      closed: false,
      refills: 0,
      gate: null,
      async refill({ startMediaTimeTicks, endMediaTimeTicks }, rate) {
        decoder.refills += 1;
        await decoder.gate;
        if (decoder.closed) throw new Error("the decoder is closed");
        const start = sampleAt(startMediaTimeTicks);
        const frames = sampleAt(endMediaTimeTicks) + 4 - start;
        return {
          sourceId,
          startSample: BigInt(Math.max(0, start - 2)),
          sampleRate: rate,
          channels: [new Float32Array(frames)],
        };
      },
      close() {
        decoder.closed = true;
      },
    };
    opened.push(decoder);
    return decoder;
  };
  return {
    files,
    opened,
    get: (id) => {
      const file = files.get(id);
      return file && { id, kind: "audio", hasAudio: true, file };
    },
    project: () => ({
      settings: { sample_rate: RATE },
      sources: [...files.keys()].map((id) => ({ id, kind: "audio" })),
    }),
  };
}

const readingAll = (assets) =>
  storeEngine((start, frames) =>
    assets
      .project()
      .sources.map(({ id }) => ({ sourceId: id, start, end: start + frames })),
  );

test("an update keeps the decoders and trims of unchanged files and reopens the others", async (t) => {
  const assets = recordedDecoders(t, "kept", "relinked", "removed");
  const engine = readingAll(assets);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project());
  for (let start = 0; start < 5 * RATE; start += BLOCK)
    await supplier.supply(start, BLOCK);
  const trimmed = engine.trims.filter(({ sourceId }) => sourceId === "kept");
  assert.ok(trimmed.length > 0);

  assets.files.set("relinked", new File(["other"], "other"));
  assets.files.delete("removed");
  assert.deepEqual(supplier.update(engine, assets.project()), ["relinked"]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(
    assets.opened.map(({ name, closed }) => [name, closed]),
    [
      ["kept", false],
      ["relinked", true],
      ["removed", true],
    ],
  );
  engine.windows.delete("relinked");
  await supplier.supply(5 * RATE, BLOCK);
  assert.deepEqual(
    engine.trims.filter(({ sourceId }) => sourceId === "kept"),
    trimmed,
    "the trimming goes on from where it was",
  );
  await supplier.supply(8 * RATE, BLOCK);
  assert.deepEqual(
    assets.opened.map(({ name }) => name),
    ["kept", "relinked", "removed", "other"],
  );
  await supplier.close();
});

test("a decode an update overtakes ends without an error and uploads nothing of the old file", async (t) => {
  const assets = recordedDecoders(t, "s");
  const engine = readingAll(assets);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project());
  await supplier.supply(0, BLOCK);
  const [decoder] = assets.opened;
  for (const settle of ["after the update", "before the update"]) {
    let release;
    const current = assets.opened.at(-1);
    current.gate = new Promise((resolve) => (release = resolve));
    const refills = current.refills;
    const running = supplier.supply(10 * RATE, BLOCK);
    while (current.refills === refills)
      await new Promise((resolve) => setTimeout(resolve, 1));
    assets.files.set("s", new File([settle], settle));
    engine.windows.clear();
    if (settle === "before the update") {
      release();
      await running;
    }
    supplier.update(engine, assets.project());
    release();
    await running;
    assert.equal(engine.windows.size, 0, settle);
    await supplier.supply(10 * RATE, BLOCK);
    assert.equal(assets.opened.at(-1).name, settle);
    assert.equal(engine.windows.size, 1);
    engine.windows.clear();
  }
  assert.equal(decoder.closed, true);
  await supplier.close();
});

test("a source the document has dropped is read until the engine loads the document", async (t) => {
  const assets = recordedDecoders(t, "s");
  const engine = storeEngine((start, frames) => [
    { sourceId: "s", start, end: start + frames },
  ]);
  const supplier = new AudioWindowSupplier(assets);
  supplier.configure(engine, assets.project());
  assets.files.delete("s");
  await supplier.supply(0, BLOCK);
  assert.equal(engine.windows.size, 1);
  supplier.update(engine, assets.project());
  await assert.rejects(supplier.supply(10 * RATE, BLOCK), /unavailable/);
  await supplier.close();
});

function manualClock() {
  const ticks = new Set();
  let now = 0;
  return {
    now: () => now,
    every(ms, tick) {
      ticks.add(tick);
      return () => ticks.delete(tick);
    },
    get running() {
      return ticks.size > 0;
    },
    async pass(ms) {
      for (const end = now + ms; now < end;) {
        now += 1_000;
        for (const tick of [...ticks]) tick();
      }
      await new Promise((resolve) => setImmediate(resolve));
    },
  };
}

const oneAfterTheOther = (seconds) =>
  storeEngine((start, frames) => [
    {
      sourceId: `s${Math.floor(start / (seconds * RATE))}`,
      start: start % (seconds * RATE),
      end: (start % (seconds * RATE)) + frames,
    },
  ]);
const stillOpen = ({ opened }) =>
  opened.filter(({ closed }) => !closed).map(({ name }) => name);

test("a source that is no longer heard gives its sound back", async (t) => {
  const ids = Array.from({ length: 10 }, (_, index) => `s${index}`);
  const assets = recordedDecoders(t, ...ids);
  const engine = oneAfterTheOther(1);
  const clock = manualClock();
  const supplier = new AudioWindowSupplier(assets, { clock });
  supplier.configure(engine, assets.project());
  for (let index = 0; index < 10; index += 1)
    await supplier.supply(index * RATE, BLOCK);
  await clock.pass(0);
  assert.deepEqual(stillOpen(assets), ["s5", "s6", "s7", "s8", "s9"]);
  assert.deepEqual([...engine.windows.keys()].sort(), stillOpen(assets));
  await supplier.supply(0, BLOCK);
  await clock.pass(0);
  assert.deepEqual(stillOpen(assets), ["s6", "s7", "s8", "s9", "s0"]);
  await supplier.close();
  assert.deepEqual(stillOpen(assets), []);
  assert.equal(clock.running, false);
});

test("an idle decoder closes after ten seconds", async (t) => {
  const assets = recordedDecoders(t, "s0", "s1");
  const engine = oneAfterTheOther(1);
  const clock = manualClock();
  const supplier = new AudioWindowSupplier(assets, { clock });
  supplier.configure(engine, assets.project());
  await supplier.supply(0, BLOCK);
  await supplier.supply(RATE, BLOCK);
  await clock.pass(9_000);
  assert.deepEqual(stillOpen(assets), ["s0", "s1"]);
  await clock.pass(1_000);
  assert.deepEqual(stillOpen(assets), ["s1"]);
  assert.deepEqual([...engine.windows.keys()], ["s1"]);
  assert.equal(clock.running, false);
  await clock.pass(60_000);
  assert.deepEqual(stillOpen(assets), ["s1"], "what plays next is kept");
  await supplier.close();
});

test("a decoder that is being read is not closed", async (t) => {
  const assets = recordedDecoders(t, "s0", "s1");
  const engine = oneAfterTheOther(10);
  const clock = manualClock();
  const supplier = new AudioWindowSupplier(assets, { clock });
  supplier.configure(engine, assets.project());
  await supplier.supply(0, BLOCK);
  const [decoder] = assets.opened;
  let release;
  decoder.gate = new Promise((resolve) => (release = resolve));
  const reading = supplier.supply(5 * RATE, BLOCK);
  while (decoder.refills < 2)
    await new Promise((resolve) => setImmediate(resolve));
  await supplier.supply(10 * RATE, BLOCK);
  await clock.pass(20_000);
  assert.equal(decoder.closed, false);
  release();
  await reading;
  assert.ok(held(engine, "s0") > 0);
  await supplier.close();
});

test("a stream prepared before it is heard is open and read once it is", async (t) => {
  const assets = recordedDecoders(t, "s0", "s1", "s2");
  const engine = oneAfterTheOther(5);
  const clock = manualClock();
  const supplier = new AudioWindowSupplier(assets, { clock });
  const { signal } = new AbortController();
  supplier.configure(engine, assets.project());
  await supplier.supply(0, BLOCK);
  await supplier.prepare(5 * RATE + 9_600, signal);
  const names = () => assets.opened.map(({ name }) => name);
  assert.deepEqual(names(), ["s0", "s1"]);
  await supplier.prepare(5 * RATE + 19_200, signal);
  const [, next] = assets.opened;
  assert.equal(next.refills, 1, "a prepared stream is left alone");
  await supplier.supply(5 * RATE, BLOCK);
  assert.equal(next.refills, 1, "the first block is at hand");
  await supplier.prepare(10 * RATE, signal);
  await clock.pass(10_000);
  assert.deepEqual(stillOpen(assets), ["s1"], "one never heard closes too");
  await supplier.close();
});

test("a stop gives up what is read ahead", async (t) => {
  const assets = recordedDecoders(t, "s0", "s1");
  const engine = oneAfterTheOther(5);
  const supplier = new AudioWindowSupplier(assets, { clock: manualClock() });
  supplier.configure(engine, assets.project());
  await supplier.supply(0, BLOCK);
  const stopped = new AbortController();
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const { open } = MediabunnyAudioDecoder;
  MediabunnyAudioDecoder.open = async (...values) => {
    const decoder = await open(...values);
    decoder.gate = gate;
    return decoder;
  };
  const preparing = supplier.prepare(5 * RATE, stopped.signal);
  while (assets.opened[1]?.refills !== 1)
    await new Promise((resolve) => setImmediate(resolve));
  stopped.abort();
  release();
  await assert.rejects(preparing, { name: "AbortError" });
  assert.equal(engine.windows.has("s1"), false);
  await supplier.close();
});
