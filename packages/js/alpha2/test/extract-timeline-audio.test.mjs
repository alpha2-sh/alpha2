import assert from "node:assert/strict";
import test from "node:test";

import { engineTimelineAudio, runExtractor } from "../dist/extract.js";

const DESCRIPTOR = {
  id: "alpha2.test.scripted",
  version: 1,
  input: { media: "audio", from: ["timeline"], format: "f32" },
  params_schema: { type: "object" },
  outputs: [{ name: "level", kind: "scalars", channels: ["a"] }],
};
const REQUEST = {
  extractor: DESCRIPTOR.id,
  version: 1,
  input: { from: "timeline", range: { start: 0, end: 8_000 } },
  outputs: {},
};
const TAP = { node: { bus: "music" }, tap: "pre_fader" };

function sessionAskingOnceForTimelineAudio(wanted, tap = null) {
  const log = [];
  const steps = [
    { step: "need", need: { need: "timeline_audio", tap } },
    {
      step: "audio",
      start: 0,
      startSample: 0,
      frames: 2,
      rate: 8,
      channels: 1,
    },
  ];
  const pending = [...wanted];
  class ExtractSession {
    context() {
      return "{}";
    }
    next() {
      return JSON.stringify(steps.shift() ?? { step: "done" });
    }
    timelineMixWanted() {
      return JSON.stringify(pending[0] ?? null);
    }
    supplyTimelineMix(left, right) {
      log.push(["mix", pending.shift(), [...left], [...right]]);
    }
    supplyTimelineAudio() {
      log.push(["answered", pending.length]);
    }
    audioSamples() {
      return new Float32Array(2);
    }
    emit() {}
    progress() {
      return "{}";
    }
    finish() {
      return "[]";
    }
    free() {}
  }
  return { binding: { ExtractSession }, log };
}

const extractor = { describe: () => DESCRIPTOR };

test("a timeline audio need is answered with each block of the mix the session wants", async () => {
  const wanted = [
    { startSample: 96, frames: 2 },
    { startSample: 98, frames: 1 },
  ];
  const { binding, log } = sessionAskingOnceForTimelineAudio(wanted, TAP);
  const asked = [];
  await runExtractor(
    {
      binding,
      project: {},
      request: REQUEST,
      timelineAudio: (startSample, frames, tap) => {
        asked.push([startSample, frames, tap]);
        return {
          left: new Float32Array(frames).fill(0.25),
          right: new Float32Array(frames).fill(-0.5),
        };
      },
    },
    extractor,
  );
  assert.deepEqual(asked, [
    [96n, 2, TAP],
    [98n, 1, TAP],
  ]);
  assert.deepEqual(log, [
    ["mix", wanted[0], [0.25, 0.25], [-0.5, -0.5]],
    ["mix", wanted[1], [0.25], [-0.5]],
    ["answered", 0],
  ]);
});

test("the master output is asked for without a tap", async () => {
  const { binding } = sessionAskingOnceForTimelineAudio([
    { startSample: 0, frames: 1 },
  ]);
  const taps = [];
  await runExtractor(
    {
      binding,
      project: {},
      request: REQUEST,
      timelineAudio: (_start, frames, tap) => {
        taps.push(tap);
        return {
          left: new Float32Array(frames),
          right: new Float32Array(frames),
        };
      },
    },
    extractor,
  );
  assert.deepEqual(taps, [undefined]);
});

test("a timeline audio need without request.timelineAudio is refused", async () => {
  const { binding } = sessionAskingOnceForTimelineAudio([
    { startSample: 0, frames: 1 },
  ]);
  await assert.rejects(
    runExtractor({ binding, project: {}, request: REQUEST }, extractor),
    (error) =>
      error.code === "INVALID_INPUT" && /timelineAudio/.test(error.message),
  );
});

test("an abort between blocks of the mix ends the run", async () => {
  const { binding, log } = sessionAskingOnceForTimelineAudio([
    { startSample: 0, frames: 1 },
    { startSample: 1, frames: 1 },
  ]);
  const controller = new AbortController();
  await assert.rejects(
    runExtractor(
      {
        binding,
        project: {},
        request: REQUEST,
        signal: controller.signal,
        timelineAudio: (_start, frames) => {
          controller.abort();
          return {
            left: new Float32Array(frames),
            right: new Float32Array(frames),
          };
        },
      },
      extractor,
    ),
    (error) => error.code === "ABORTED",
  );
  assert.equal(log.length, 1);
});

function engineMixingSampleIndexLeftAndNegatedRight(missingFor = () => []) {
  const calls = [];
  let renders = 0;
  return {
    calls,
    setAudioContinuity: (policy) => calls.push(["continuity", policy]),
    setNormalizationGainDb: (gain) => calls.push(["normalization", gain]),
    setAudioTaps: (taps) => calls.push(["taps", taps]),
    renderAudio(startSample, frames, playing) {
      renders += 1;
      calls.push(["render", startSample, frames, playing]);
      const flat = new Float32Array(2 * frames);
      for (let index = 0; index < frames; index += 1) {
        flat[index] = Number(startSample) + index;
        flat[frames + index] = -(Number(startSample) + index);
      }
      return flat;
    },
    audioMissingSources: () => JSON.stringify(missingFor(renders)),
    audioTapChannel: (index, channel) =>
      Float32Array.of(100 * index + channel + 0.5),
  };
}

test("an engine is set up once and mixes each block after its audio is supplied", async () => {
  const engine = engineMixingSampleIndexLeftAndNegatedRight();
  const supplied = [];
  const mix = engineTimelineAudio(engine, (startSample, frames, again) => {
    supplied.push([startSample, frames, again, engine.calls.length]);
  });
  const first = await mix(4n, 2, undefined);
  const second = await mix(6n, 1, undefined);
  assert.deepEqual([...first.left], [4, 5]);
  assert.deepEqual([...first.right], [-4, -5]);
  assert.deepEqual([...second.left], [6]);
  assert.deepEqual(engine.calls, [
    ["continuity", "exact"],
    ["normalization", 0],
    ["taps", "[]"],
    ["render", 4n, 2, false],
    ["render", 6n, 1, false],
  ]);
  assert.deepEqual(supplied, [
    [4n, 2, [], 3],
    [6n, 1, [], 4],
  ]);
});

test("a tapped run reads the tap's planes in place of the mix", async () => {
  const engine = engineMixingSampleIndexLeftAndNegatedRight();
  const mix = engineTimelineAudio(engine, () => {});
  const block = await mix(0n, 1, TAP);
  assert.deepEqual(engine.calls[2], ["taps", JSON.stringify([TAP])]);
  assert.deepEqual([...block.left], [0.5]);
  assert.deepEqual([...block.right], [1.5]);
});

test("a block that misses a source is supplied once more, then fails", async () => {
  const recovered = engineMixingSampleIndexLeftAndNegatedRight((renders) =>
    renders === 1 ? ["a"] : [],
  );
  const again = [];
  const mix = engineTimelineAudio(recovered, (_start, _frames, missing) => {
    again.push(missing);
  });
  assert.deepEqual([...(await mix(2n, 1, undefined)).left], [2]);
  assert.deepEqual(again, [[], ["a"]]);

  const lost = engineTimelineAudio(
    engineMixingSampleIndexLeftAndNegatedRight(() => ["a", "b"]),
    () => {},
  );
  await assert.rejects(
    lost(0n, 1, undefined),
    (error) => error.code === "MISSING_INPUT" && /a, b/.test(error.message),
  );
});
