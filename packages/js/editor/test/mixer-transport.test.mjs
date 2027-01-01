import { register } from "node:module";
import assert from "node:assert/strict";
import { testUnless, wasmSkip } from "./support/wasm.mjs";

register("./support/worklet-hook.mjs", import.meta.url);
globalThis.crossOriginIsolated = true;
globalThis.AudioContext = class extends EventTarget {
  constructor({ sampleRate }) {
    super();
    this.sampleRate = sampleRate;
    this.state = "running";
    this.destination = {};
    this.currentTime = 0;
    this.outputLatency = 0;
    this.baseLatency = 0;
  }
  async resume() {}
  async close() {}
  createGain() {
    const events = [];
    return {
      context: this,
      events,
      gain: {
        value: 1,
        setValueAtTime: (...args) => events.push(["set", ...args]),
        setTargetAtTime: (...args) => events.push(["approach", ...args]),
      },
      connect(target) {
        this.target = target;
      },
      disconnect() {
        this.target = null;
      },
    };
  }
};

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const { EngineAudioMixer } = skip
  ? {}
  : await import("../dist/browser/runtime/audio.js");
const { AudioRingBuffer } = skip ? {} : await import("alpha2/audio-timeline");

test("a stop while the first block is still decoding ends Play's start without an error", async () => {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  let supplying = null;
  // The first block waits on a decode the transport's signal aborts, like the real supplier's.
  const supplier = {
    prepare: async () => {},
    supply: (start, frames, { signal }) =>
      new Promise((_, reject) => {
        supplying = signal;
        signal.addEventListener("abort", () => reject(signal.reason), {
          once: true,
        });
      }),
  };
  const continuity = [];
  const engine = {
    resetAudio() {},
    setAudioContinuity(policy) {
      continuity.push(policy);
    },
  };
  const errors = [];
  await mixer.attach(
    engine,
    { settings: { sample_rate: 48_000 } },
    supplier,
    null,
    (error) => errors.push(error),
  );
  assert.deepEqual(continuity, ["continue-small-gaps"]);
  const starting = mixer.start(0);
  for (let i = 0; i < 100 && !supplying; i += 1)
    await new Promise((resolve) => setTimeout(resolve, 1));
  assert.ok(supplying, "the first block is being supplied");
  mixer.stop();
  await starting;
  assert.equal(mixer.tick, null, "nothing plays");
  assert.deepEqual(errors, []);
  await mixer.close();
});

test("an output suspended under playback stops the mixer and is reported once", async () => {
  const interrupted = [];
  const mixer = new EngineAudioMixer(
    {},
    { enabled: true, onInterrupted: (state) => interrupted.push(state) },
  );
  const engine = {
    resetAudio() {},
    setAudioContinuity() {},
    renderAudio: (start, frames) => new Float32Array(2 * frames),
    audioChannels: () => 2,
    audioMissingSources: () => "[]",
  };
  const supplier = { supply: async () => {}, prepare: async () => {} };
  await mixer.attach(engine, { settings: { sample_rate: 48_000 } }, supplier);
  mixer.setLatencyOffset(30);
  await mixer.start(0);
  assert.notEqual(mixer.tick, null, "playing");
  assert.equal(mixer.latencySource, "base-only");
  const context = mixer.context;
  context.state = "suspended";
  context.dispatchEvent(new Event("statechange"));
  context.dispatchEvent(new Event("statechange"));
  assert.deepEqual(interrupted, ["suspended"]);
  assert.equal(mixer.tick, null, "stopped");
  assert.equal(mixer.latencySource, null);
  await mixer.close();
});

for (const state of ["suspended", "interrupted"])
  test(`a start over an output that is ${state} asks it to run and waits for it`, async () => {
    const mixer = new EngineAudioMixer({}, { enabled: true });
    const engine = {
      resetAudio() {},
      setAudioContinuity() {},
      renderAudio: (start, frames) => new Float32Array(2 * frames),
      audioChannels: () => 2,
      audioMissingSources: () => "[]",
    };
    await mixer.attach(
      engine,
      { settings: { sample_rate: 48_000 } },
      { supply: async () => {}, prepare: async () => {} },
    );
    await mixer.start(0);
    assert.notEqual(mixer.tick, null, "playing");
    mixer.stop();
    const context = mixer.context;
    let resumes = 0;
    context.resume = () => {
      resumes += 1;
      return new Promise(() => {});
    };
    context.state = state;
    const started = await Promise.race([
      mixer.start(0).then(() => "started"),
      new Promise((resolve) => setTimeout(() => resolve("waits"), 100)),
    ]);
    const { tick } = mixer;
    mixer.stop();
    assert.deepEqual(
      { resumes, started, tick },
      {
        resumes: 1,
        started: "waits",
        tick: null,
      },
    );
  });

test("a source that never arrives plays silent after a few mixes, reported once, and the rest plays", async () => {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  const supplied = [];
  const supplier = {
    prepare: async () => {},
    supply: async (start, frames, { silentSources = new Set() } = {}) => {
      supplied.push([...silentSources]);
      if (silentSources.has("gone")) silent = true;
    },
  };
  let silent = false,
    mixes = 0;
  const engine = {
    resetAudio() {},
    setAudioContinuity() {},
    renderAudio: (start, frames) => {
      mixes += 1;
      return new Float32Array(2 * frames).fill(0.25);
    },
    audioChannels: () => 2,
    audioMissingSources: () => (silent ? "[]" : '["gone"]'),
  };
  const errors = [];
  await mixer.attach(
    engine,
    { settings: { sample_rate: 48_000 } },
    supplier,
    null,
    (error) => errors.push(error),
  );
  await mixer.start(0);
  for (let i = 0; i < 100 && !silent; i += 1)
    await new Promise((resolve) => setTimeout(resolve, 10));
  assert.ok(silent, "the missing source was given silence");
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.deepEqual(
    errors.map((e) => [e.code, e.entityId]),
    [["audio_unavailable", "gone"]],
  );
  const afterSilence = supplied.findIndex((ids) => ids.includes("gone"));
  assert.ok(afterSilence >= 6, `silenced after ${afterSilence} supplies`);
  assert.ok(supplied.slice(afterSilence).every((ids) => ids.includes("gone")));
  assert.ok(mixes > afterSilence / 2, "mixing goes on");
  await mixer.close();
});

test("a start whose first block fails stops the mixer before it rethrows", async () => {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  let transport = null;
  const supplier = {
    prepare: async () => {},
    supply: async (start, frames, { signal }) => {
      transport = signal;
      throw new Error("the decoder failed");
    },
  };
  const engine = { resetAudio() {}, setAudioContinuity() {} };
  await mixer.attach(engine, { settings: { sample_rate: 48_000 } }, supplier);
  await assert.rejects(mixer.start(0), /the decoder failed/);
  assert.equal(mixer.tick, null);
  assert.equal(transport?.aborted, true, "the start's transport is stopped");
  await mixer.close();
});

function meteredEngine() {
  const engine = {
    levelsOn: [],
    mixed: [],
    resetAudio() {},
    setAudioContinuity() {},
    setAudioLevels(enabled) {
      engine.levelsOn.push(enabled);
    },
    renderAudio(start, frames) {
      engine.mixed.push([Number(start), frames]);
      return new Float32Array(2 * frames);
    },
    audioChannels: () => 2,
    audioMissingSources: () => "[]",
    audioLevels() {
      const [start, frames] = engine.mixed.at(-1);
      const level = (node, startSample) => ({
        node,
        startSample,
        frames,
        peak: [0.5, 0.25],
        rms: [0.125, 0.0625],
      });
      return JSON.stringify([
        level({ track: "dialog" }, start),
        level({ bus: "room" }, start + 480),
        level(null, start),
      ]);
    },
  };
  return engine;
}

async function until(condition) {
  for (let i = 0; i < 200 && !condition(); i += 1)
    await new Promise((resolve) => setTimeout(resolve, 5));
}

test("each block's levels arrive once it is heard, by where each node was measured", async () => {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  const engine = meteredEngine();
  const heard = [];
  mixer.setLevelsListener((levels) => heard.push(levels));
  await mixer.attach(
    engine,
    { settings: { sample_rate: 48_000 } },
    { supply: async () => {}, prepare: async () => {} },
  );
  assert.deepEqual(engine.levelsOn, [true]);
  mixer.setLatencyOffset(2000);
  await mixer.start(0);
  await until(() => heard.length > 0);
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(heard, [
    {
      timelineSample: 0,
      frames: 1024,
      nodes: [
        { node: { track: "dialog" }, peak: [0.5, 0.25], rms: [0.125, 0.0625] },
        { node: "master", peak: [0.5, 0.25], rms: [0.125, 0.0625] },
      ],
    },
  ]);

  mixer.setLatencyOffset(-2000);
  const mixed = engine.mixed.length;
  await until(() => heard.length >= 2 * mixed);
  const starts = heard.map((levels) => levels.timelineSample);
  assert.deepEqual(
    starts,
    [...starts].sort((a, b) => a - b),
    "in the order they are heard",
  );
  assert.deepEqual(
    heard.find((levels) => levels.timelineSample === 480)?.nodes,
    [{ node: { bus: "room" }, peak: [0.5, 0.25], rms: [0.125, 0.0625] }],
  );
  await mixer.close();
});

test("levels stop with the listener and with the transport", async () => {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  const engine = meteredEngine();
  await mixer.attach(
    engine,
    { settings: { sample_rate: 48_000 } },
    { supply: async () => {}, prepare: async () => {} },
  );
  assert.deepEqual(engine.levelsOn, [], "not measured without a listener");
  let heard = 0;
  mixer.setLevelsListener(() => (heard += 1));
  mixer.setLatencyOffset(2000);
  await mixer.start(0);
  await until(() => heard > 0);
  mixer.setLatencyOffset(-2000);
  mixer.stop();
  const stopped = heard;
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(heard, stopped, "a stop drops levels not yet heard");

  await mixer.start(0);
  await until(() => heard > stopped);
  mixer.setLevelsListener(null);
  const unsubscribed = heard;
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(heard, unsubscribed);
  assert.deepEqual(engine.levelsOn, [true, false]);
  await mixer.close();
});

async function recordedMixer() {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  const calls = [];
  let missing = [];
  const engine = {
    resetAudio: () => calls.push("reset"),
    setAudioContinuity: () => calls.push("continuity"),
    renderAudio(start, frames) {
      calls.push("mix");
      return new Float32Array(2 * frames);
    },
    audioChannels: () => 2,
    audioMissingSources: () => JSON.stringify(missing),
  };
  const supplier = {
    replaced: [],
    duringSupply: null,
    silent: [],
    prepare: async () => {},
    async supply(start, frames, { silentSources }) {
      calls.push("supply");
      supplier.silent = [...silentSources];
      missing = missing.filter((id) => !silentSources.has(id));
      const during = supplier.duringSupply;
      supplier.duringSupply = null;
      during?.();
    },
    update(engine, project) {
      calls.push("update");
      supplier.project = project;
      return supplier.replaced;
    },
  };
  const project = { settings: { sample_rate: 48_000 }, sources: [] };
  const errors = [];
  await mixer.attach(engine, project, supplier, null, (error) =>
    errors.push(error),
  );
  return {
    mixer,
    engine,
    supplier,
    project,
    calls,
    errors,
    lose: (...ids) => (missing = ids),
    async hear(frames) {
      const ring = AudioRingBuffer.attach(globalThis.stubWorklet.ring);
      const before = ring.available;
      const planes = [new Float32Array(frames), new Float32Array(frames)];
      assert.equal(ring.read(planes, frames), frames);
      await until(() => ring.available >= before);
    },
  };
}

test("an update plays on from what is buffered, and is refused where it cannot", async () => {
  const { mixer, engine, supplier, project, calls, hear } =
    await recordedMixer();
  assert.equal(mixer.update(engine, project, supplier), false, "not started");
  await mixer.start(0);
  await hear(4096);
  const before = mixer.tick;
  assert.ok(before > 0);
  calls.length = 0;
  const edited = { ...project, name: "edited" };
  assert.equal(mixer.update(engine, edited, supplier), true);
  assert.equal(supplier.project, edited);
  assert.equal(mixer.tick, before);
  await hear(1024);
  assert.ok(mixer.tick > before);
  assert.deepEqual(calls, ["update", "supply", "mix"]);

  calls.length = 0;
  const other = { settings: { sample_rate: 44_100 }, sources: [] };
  assert.equal(mixer.update(engine, other, supplier), false);
  assert.equal(mixer.update({ ...engine }, project, supplier), false);
  mixer.stop();
  assert.equal(mixer.update(engine, project, supplier), false, "stopped");
  assert.deepEqual(calls, []);
  await mixer.close();
});

test("a block an update overtakes is supplied again before it is mixed", async () => {
  const { mixer, engine, supplier, project, calls, hear } =
    await recordedMixer();
  await mixer.start(0);
  calls.length = 0;
  supplier.duringSupply = () => mixer.update(engine, project, supplier);
  await hear(1024);
  await hear(1024);
  assert.deepEqual(calls, [
    "supply",
    "update",
    "supply",
    "mix",
    "supply",
    "mix",
  ]);
  await mixer.close();
});

test("a silenced source is heard again once an update gives it another file", async () => {
  const { mixer, engine, supplier, project, errors, lose, hear } =
    await recordedMixer();
  await mixer.start(0);
  lose("gone");
  await hear(1024);
  assert.deepEqual(supplier.silent, ["gone"]);
  assert.equal(errors.length, 1);
  assert.equal(mixer.update(engine, project, supplier), true);
  await hear(1024);
  assert.deepEqual(supplier.silent, ["gone"], "an edit elsewhere");
  supplier.replaced = ["gone"];
  assert.equal(mixer.update(engine, project, supplier), true);
  await hear(1024);
  assert.deepEqual(supplier.silent, []);
  assert.equal(errors.length, 1);
  await mixer.close();
});

test("the monitor volume is a gain between the worklet and the output, and buffered sound keeps its level", async () => {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  const engine = {
    ...meteredEngine(),
    renderAudio: (start, frames) => new Float32Array(2 * frames).fill(0.5),
  };
  await mixer.attach(
    engine,
    { settings: { sample_rate: 48_000 } },
    { supply: async () => {}, prepare: async () => {} },
  );
  mixer.setMasterVolume(0.5);
  await mixer.start(0);
  const volume = globalThis.stubWorklet.target;
  assert.equal(volume.target, mixer.context.destination);
  assert.equal(volume.gain.value, 0.5, "set before the first Play");
  const ring = AudioRingBuffer.attach(globalThis.stubWorklet.ring);
  const heard = [new Float32Array(1024), new Float32Array(1024)];
  assert.equal(ring.read(heard, 1024), 1024);
  assert.ok(heard.every((plane) => plane.every((sample) => sample === 0.5)));
  mixer.context.currentTime = 2;
  mixer.setMasterVolume(0);
  mixer.stop();
  mixer.setMasterVolume(1);
  assert.deepEqual(volume.events, [
    ["approach", 0, 2, 0.01],
    ["set", 1, 2],
  ]);
  await mixer.close();
  assert.equal(volume.target, null);
});

function rangedMixer() {
  const mixer = new EngineAudioMixer({}, { enabled: true });
  const engine = meteredEngine();
  engine.audioLevels = () => {
    const [startSample, frames] = engine.mixed.at(-1);
    return JSON.stringify([
      { node: null, startSample, frames, peak: [0, 0], rms: [0, 0] },
    ]);
  };
  const prepared = [];
  const supplied = [];
  const supplier = {
    supply: async (start, frames) => void supplied.push([start, frames]),
    prepare: async (at) => void prepared.push(at),
  };
  const attached = mixer.attach(
    engine,
    { settings: { sample_rate: 48_000 } },
    supplier,
  );
  return { mixer, engine, supplied, prepared, attached };
}

const LOOP = { start: 12_000, end: 48_000, loop: true };
const inLoop = ([start, frames]) => start >= 4800 && start + frames <= 19_200;

test("a looped range is supplied, mixed and measured inside it, and the tick counts on", async () => {
  const { mixer, engine, supplied, prepared, attached } = rangedMixer();
  await attached;
  const heard = [];
  mixer.setLevelsListener((levels) => heard.push(levels.timelineSample));
  await mixer.start(36_000, 1, LOOP);
  assert.equal(mixer.tick, 36_000);
  assert.ok(engine.mixed.length > 10 && engine.mixed.every(inLoop));
  assert.ok(supplied.every(inLoop));
  assert.ok(prepared.length > 0);
  assert.ok(prepared.every((at) => at >= 4800 && at < 19_200));
  assert.ok(prepared.includes(4800), "the start of the loop is prepared");
  const starts = engine.mixed.map(([start]) => start);
  const wrap = starts.indexOf(4800);
  assert.ok(wrap > 0, "it wraps");
  assert.deepEqual(engine.mixed[wrap - 1], [18_496, 704]);
  mixer.setLatencyOffset(-250);
  assert.equal(mixer.tick, 36_000 + 30_000, "18,000 ticks into the next pass");
  await until(() => heard.length > wrap);
  assert.deepEqual(heard.slice(0, wrap + 1), starts.slice(0, wrap + 1));
  await mixer.close();
});

test("nothing is supplied or mixed past the end of a range that does not loop", async () => {
  const { mixer, engine, supplied, prepared, attached } = rangedMixer();
  await attached;
  await mixer.start(36_000, 1, { ...LOOP, loop: false });
  const inside = ([start, frames]) => start + frames <= 19_200;
  assert.ok(engine.mixed.length > 0 && engine.mixed.every(inside));
  assert.ok(supplied.every(inside));
  assert.ok(prepared.every((at) => at < 19_200));
  const ring = AudioRingBuffer.attach(globalThis.stubWorklet.ring);
  assert.ok(ring.available > 4800, "silence follows");
  await mixer.close();
});

test("a range moves under playing sound only where nothing mixed changes", async () => {
  const { mixer, engine, attached } = rangedMixer();
  await attached;
  const long = { start: 0, end: 600_000, loop: true };
  assert.equal(mixer.setRange(long), false, "nothing plays");
  await mixer.start(0, 1, long);
  const mixed = Math.max(...engine.mixed.map(([start, n]) => start + n));
  const tick = (sample) => Math.floor((sample * 5) / 2);
  assert.equal(mixer.setRange({ ...long, end: tick(mixed + 1024) }), true);
  assert.equal(mixer.setRange({ ...long, end: tick(mixed + 1023) }), false);
  assert.equal(mixer.setRange(long), true);
  assert.equal(mixer.setRange({ ...long, start: 4000 }), false);
  assert.equal(mixer.setRange({ ...long, loop: false }), false);

  await mixer.start(36_000, 1, { ...LOOP, loop: false });
  assert.equal(mixer.setRange({ ...long, loop: false }), false, "ended");
  await mixer.start(0, 1, { ...long, loop: false });
  assert.equal(
    mixer.setRange({ start: 4000, end: 700_000, loop: false }),
    true,
    "the start of a range that does not loop is not heard",
  );
  await mixer.close();
});
