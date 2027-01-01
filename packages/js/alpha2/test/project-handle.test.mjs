import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";
import { readValidationCorpus } from "../../../../scripts/lib/validation-corpus.mjs";
import { applyEdit } from "../dist/apply-edit.js";
import { evaluateLayers } from "../dist/layers.js";
import { ProjectHandle } from "../dist/project-handle.js";
import { lintProject } from "../dist/project.js";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const skip =
  !existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")) &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

const cases = resolve(import.meta.dirname, "../../../../tests/cases");
const readCase = (name) => JSON.parse(readFileSync(join(cases, name), "utf8"));
const surface = readCase("surface-conformance.json");

const fixtures = [
  ...readdirSync(cases)
    .filter((name) => name.endsWith("-project.json"))
    .map((name) => [name, readCase(name)]),
  ...Object.entries(surface.projects),
  ...readCase("lint-corpus.json").map(({ name, project }) => [name, project]),
  ...(await readValidationCorpus())
    .filter(({ project }) => project !== undefined)
    .map(({ name, project }) => [name, project]),
];

async function engine() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

function recording(wasm) {
  const calls = [];
  class WebProjectHandle {
    #inner = new wasm.WebProjectHandle();
    static {
      for (const name of [
        "loadProject",
        "syncProject",
        "layersAt",
        "lint",
        "bakedValues",
        "free",
      ])
        this.prototype[name] = function (...given) {
          calls.push([name, ...given]);
          return this.#inner[name](...given);
        };
    }
  }
  return { binding: { WebProjectHandle }, calls };
}

function freeze(value) {
  if (typeof value === "object" && value !== null) {
    Object.values(value).forEach(freeze);
    Object.freeze(value);
  }
  return value;
}

function answerOf(ask) {
  try {
    return { answer: ask() };
  } catch (error) {
    const { name, code, fatal, message, details } = error;
    return { name, code, fatal, message, details };
  }
}

test(
  "a handle answers layers and lint as the functions over whole projects",
  { skip },
  async () => {
    const wasm = await engine();
    const handle = new ProjectHandle(wasm);
    let [loaded, refused, layers] = [0, 0, 0];
    for (const [name, project] of fixtures) {
      freeze(project);
      const whole = answerOf(() => lintProject(wasm, project));
      const held = answerOf(() => {
        handle.sync(project);
        return handle.lint();
      });
      assert.deepEqual(held, whole, name);
      if (whole.code !== undefined) {
        assert.equal(whole.code, "INVALID_INPUT", name);
        refused += 1;
        continue;
      }
      loaded += 1;
      for (const tick of [0, 12_000, 36_000, 60_000, -1, 0.5, Number.NaN]) {
        const answer = answerOf(() => handle.layersAt(tick));
        assert.deepEqual(
          answer,
          answerOf(() => evaluateLayers(wasm, project, tick)),
          `${name} at ${tick}`,
        );
        layers += answer.answer?.layers.length ?? 0;
      }
    }
    handle.dispose();
    assert.ok(loaded > 50 && refused > 50 && layers > 100);
  },
);

test("a clip under an opaque fill draws and is covered", { skip }, async () => {
  const wasm = await engine();
  const handle = new ProjectHandle(wasm);
  const project = structuredClone(
    fixtures.find(([name]) => name.includes("covered-layers"))[1],
  );
  const parts = (tick) =>
    handle
      .layersAt(tick)
      .layers.filter(({ clip }) => /^(under|above)$/.test(clip))
      .map(({ clip, draws, covered }) => ({ clip, draws, covered }));
  handle.sync(project);
  const above = { clip: "above", draws: true, covered: false };
  assert.deepEqual(parts(12_000), [
    { clip: "under", draws: true, covered: false },
    above,
  ]);
  assert.deepEqual(parts(72_000), [
    { clip: "under", draws: true, covered: true },
    above,
  ]);
  handle.dispose();
});

function heldAt(project, target) {
  const { tracks } = project.timeline;
  const track = (id) => tracks.find((track) => track.id === id);
  const { clip, composition, node, transition, bus, property } = target;
  const owner = (() => {
    if (clip)
      return tracks.flatMap(({ clips }) => clips).find(({ id }) => id === clip);
    if (composition)
      return project.compositions
        .find(({ id }) => id === composition)
        .nodes.find(({ id }) => id === node).op;
    if (transition)
      return track(transition.track).transitions.find(
        ({ from_clip, to_clip }) =>
          from_clip === transition.from && to_clip === transition.to,
      );
    if (target.track) return track(target.track);
    return bus ? project.audio.buses.find(({ id }) => id === bus) : project;
  })();
  if (property === "captions") return owner.captions.cues;
  return property
    .split(/[.[\]]+/)
    .filter(Boolean)
    .reduce((value, name) => value[name], owner);
}

test(
  "a handle bakes the values the edited project holds, and refuses alike",
  { skip },
  async () => {
    const wasm = await engine();
    const handle = new ProjectHandle(wasm);
    let [answered, refused] = [0, 0];
    const requests = [
      ...surface.edit,
      {
        name: "no target",
        project: "bound",
        request: { op: "bake", targets: [] },
      },
      {
        name: "malformed target",
        project: "bound",
        request: { op: "bake", targets: [{ clip: 3 }] },
      },
    ].filter(({ request }) => request.op === "bake");
    for (const { name, project: id, request } of requests) {
      const project = freeze(surface.projects[id]);
      handle.sync(project);
      const whole = answerOf(() => applyEdit(wasm, project, request).project);
      const values = answerOf(() => handle.bakedValues(request.targets));
      if (whole.answer === undefined) {
        const unplaced = ({ message, ...rest }) => ({
          ...rest,
          message: message.replace(/ at line \d+ column \d+$/, ""),
        });
        assert.deepEqual(unplaced(values), unplaced(whole), name);
        refused += 1;
        continue;
      }
      assert.deepEqual(
        values.answer,
        request.targets.map((target) => heldAt(whole.answer, target)),
        name,
      );
      answered += values.answer.length;
    }
    handle.dispose();
    assert.ok(answered > 10 && refused > 3, `${answered} ${refused}`);
  },
);

const large = () => {
  const samples = 20_000;
  return {
    id: "track",
    anchor: { type: "timeline" },
    kind: "points",
    interpolation: "linear",
    channels: ["nose"],
    times: Array.from({ length: samples }, (_, index) => index * 4_000),
    values: Array.from({ length: 2 * samples }, (_, index) => (index % 7) / 8),
  };
};

function followed(data = large()) {
  const range = { start: 0, end: 80_000 };
  return freeze({
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 160,
      height: 90,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48_000,
    },
    sources: [{ id: "video", kind: "video", locator: "v.mp4" }],
    data: [data],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "T",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "video",
              timeline_range: range,
              source_range: range,
              visual: {
                position: { mode: "data", data: "track", channel: "nose" },
              },
            },
          ],
        },
      ],
    },
  });
}

const target = { clip: "c", property: "visual.position" };

const faded = (project, opacity) => {
  const [track] = project.timeline.tracks;
  const [clip] = track.clips;
  const visual = {
    ...clip.visual,
    opacity: { mode: "constant", value: opacity },
  };
  return freeze({
    ...project,
    timeline: { tracks: [{ ...track, clips: [{ ...clip, visual }] }] },
  });
};

test(
  "a question after a light edit hands over no large part",
  { skip },
  async () => {
    const wasm = await engine();
    const { binding, calls } = recording(wasm);
    const handle = new ProjectHandle(binding);
    const project = followed();
    handle.sync(project);
    assert.equal(calls.length, 1);
    assert.equal(calls[0][1].parts.length, 1);
    handle.sync(project);
    assert.equal(calls.length, 1, "the same document costs nothing");

    const edited = faded(project, 0.5);
    handle.sync(edited);
    const [, update] = calls.at(-1);
    assert.deepEqual(update.parts, []);
    assert.ok(update.project.length + update.leftOut.length < 1_000);
    assert.deepEqual(handle.layersAt(0), evaluateLayers(wasm, edited, 0));
    assert.equal(handle.layersAt(0).layers[0].opacity, 0.5);
    const baked = applyEdit(wasm, edited, { op: "bake", targets: [target] });
    assert.deepEqual(handle.bakedValues([target]), [
      heldAt(baked.project, target),
    ]);
    assert.ok(calls.every(([name]) => name !== "loadProject"));

    const open = structuredClone(project);
    handle.sync(open);
    open.timeline.tracks[0].clips[0].visual.position = {
      mode: "constant",
      value: { x: 0.25, y: 0.75 },
    };
    handle.sync(open);
    assert.deepEqual(handle.layersAt(0).layers[0].transform.position, {
      x: 0.25,
      y: 0.75,
    });
    handle.dispose();
  },
);

test(
  "a handle keeps its project when the next one does not load",
  { skip },
  async () => {
    const wasm = await engine();
    const { binding, calls } = recording(wasm);
    const handle = new ProjectHandle(binding);
    const project = followed();
    handle.sync(project);
    const layers = handle.layersAt(0);
    const invalid = freeze({ ...project, sources: [] });
    assert.deepEqual(
      answerOf(() => handle.sync(invalid)),
      answerOf(() => lintProject(wasm, invalid)),
    );
    assert.deepEqual(handle.layersAt(0), layers);
    handle.sync(faded(project, 0.5));
    const [name, { parts }] = calls.at(-1);
    assert.deepEqual([name, parts], ["syncProject", []]);
    handle.dispose();
  },
);

test(
  "an engine that lacks a part gets the whole project once",
  { skip },
  async () => {
    const wasm = await engine();
    const { binding, calls } = recording(wasm);
    let held;
    const handle = new ProjectHandle({
      WebProjectHandle: class extends binding.WebProjectHandle {
        constructor() {
          super();
          held = this;
        }
      },
    });
    const project = followed();
    handle.sync(project);
    held.loadProject(JSON.stringify(surface.projects.bound));
    calls.length = 0;
    const edited = faded(project, 0.5);
    handle.sync(edited);
    assert.deepEqual(
      calls.map(([name]) => name),
      ["syncProject", "loadProject"],
    );
    assert.deepEqual(handle.layersAt(0), evaluateLayers(wasm, edited, 0));

    calls.length = 0;
    handle.sync(faded(project, 0.25));
    assert.deepEqual(
      calls.map(([name]) => name),
      ["syncProject"],
    );
    assert.equal(calls[0][1].parts.length, 1, "it holds no part after that");
    handle.dispose();
  },
);

test("a trap is not followed by another load", () => {
  let loads = 0;
  const handle = new ProjectHandle({
    WebProjectHandle: class {
      syncProject() {
        throw new WebAssembly.RuntimeError("unreachable");
      }
      loadProject() {
        loads += 1;
      }
    },
  });
  assert.throws(() => handle.sync(followed()), WebAssembly.RuntimeError);
  assert.equal(loads, 0);
});

test(
  "a handle without a project or disposed of refuses questions",
  { skip },
  async () => {
    const wasm = await engine();
    const { binding, calls } = recording(wasm);
    const handle = new ProjectHandle(binding);
    const questions = [
      () => handle.layersAt(0),
      () => handle.lint(),
      () => handle.bakedValues([target]),
    ];
    const invalidState = { code: "INVALID_STATE" };
    for (const ask of questions) assert.throws(ask, invalidState);
    handle.sync(followed());
    for (const ask of questions) ask();
    handle.dispose();
    handle.dispose();
    assert.equal(calls.filter(([name]) => name === "free").length, 1);
    for (const ask of questions) assert.throws(ask, invalidState);
    assert.throws(() => handle.sync(followed()), invalidState);
  },
);
