import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";

import { applyEdit } from "../dist/apply-edit.js";
import {
  bindableProperties,
  dataReferences,
  validateProject,
} from "../dist/project.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const range = (start, end) => ({ start, end });
const constant = (value) => ({ mode: "constant", value });

function project() {
  return {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 320,
      height: 180,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "v1", kind: "video", locator: "a.mp4" },
      { id: "v2", kind: "video", locator: "b.mp4" },
      { id: "a1", kind: "audio", locator: "c.m4a" },
    ],
    timeline: {
      tracks: [
        {
          id: "t1",
          name: "T1",
          kind: "video",
          clips: [
            {
              id: "c1",
              source_id: "v1",
              timeline_range: range(0, 120000),
              source_range: range(0, 120000),
              masks: [
                {
                  shape: {
                    type: "rectangle",
                    center: { mode: "constant", value: { x: 0.5, y: 0.5 } },
                    size: { mode: "constant", value: { x: 0.5, y: 0.5 } },
                  },
                },
              ],
            },
            {
              id: "c2",
              source_id: "v2",
              timeline_range: range(110000, 230000),
              source_range: range(0, 120000),
            },
          ],
          transitions: [
            {
              from_clip: "c1",
              to_clip: "c2",
              timeline_range: range(110000, 120000),
              easing: { type: "linear" },
              effect: {
                id: "alpha2.transition.directional",
                version: 1,
                params: {},
              },
            },
          ],
        },
        {
          id: "t2",
          name: "T2",
          kind: "audio",
          clips: [
            {
              id: "c3",
              source_id: "a1",
              timeline_range: range(0, 120000),
              source_range: range(0, 120000),
              audio: {
                effects: [
                  {
                    type: "reverb",
                    room_size: 0.5,
                    damping: 0.5,
                    mix: constant(0.25),
                  },
                ],
              },
            },
          ],
          audio: {
            sends: [{ to: "b1" }],
            effects: [
              {
                type: "compressor",
                threshold_db: constant(-12),
                ratio: constant(4),
                attack_ms: 10,
                release_ms: 100,
              },
            ],
          },
        },
        { id: "subs", name: "Subs", kind: "caption", captions: { cues: [] } },
      ],
    },
    audio: {
      effects: [
        {
          type: "ducker",
          sidechain: { bus: "b2" },
          threshold: constant(0.1),
          depth_db: constant(-12),
          attack_ms: 5,
          release_ms: 120,
        },
      ],
      buses: [
        {
          id: "b1",
          sends: [{ to: "b2" }, { to: "b2" }],
          effects: [
            {
              type: "eq",
              bands: [
                {
                  kind: "peaking",
                  frequency_hz: constant(1000),
                  q: constant(1),
                },
                {
                  kind: "low_pass",
                  frequency_hz: constant(8000),
                  q: constant(0.7),
                },
              ],
            },
          ],
        },
        { id: "b2" },
      ],
    },
    data: [
      {
        id: "points",
        anchor: { type: "timeline" },
        kind: "points",
        interpolation: "hold",
        channels: ["a"],
        times: [0],
        values: [0.5, 0.5],
      },
      {
        id: "scalars",
        anchor: { type: "timeline" },
        kind: "scalars",
        interpolation: "hold",
        channels: ["a"],
        times: [0],
        values: [0.5],
      },
      {
        id: "similarity",
        anchor: { type: "source", source_id: "v1" },
        kind: "similarity",
        interpolation: "hold",
        times: [0],
        values: [0, 0, 0, 1],
      },
      {
        id: "words",
        anchor: { type: "timeline" },
        kind: "words",
        words: [{ start: 0, end: 1000, text: "hi" }],
      },
    ],
  };
}

function ownerObject(doc, owner) {
  const tracks = doc.timeline.tracks;
  if (owner.kind === "clip")
    return tracks
      .flatMap((track) => track.clips ?? [])
      .find((clip) => clip.id === owner.clip);
  if (owner.kind === "track")
    return tracks.find((track) => track.id === owner.track);
  if (owner.kind === "transition")
    return tracks
      .find((track) => track.id === owner.track)
      .transitions.find(
        (entry) => entry.from_clip === owner.from && entry.to_clip === owner.to,
      );
  if (owner.kind === "master") return doc;
  if (owner.kind === "bus")
    return doc.audio.buses.find((bus) => bus.id === owner.bus);
  throw new Error(owner.kind);
}

function bound(owner, property, kind) {
  const doc = project();
  const steps = property.replaceAll(/\[(\d+)\]/g, ".$1").split(".");
  let at = ownerObject(doc, owner);
  for (const step of steps.slice(0, -1)) at = at[step] ??= {};
  const last = steps.at(-1);
  if (kind === "similarity") at[last] = { data: "similarity" };
  else if (kind === "words")
    (at[last] ??= {}).from_words = { data: "words", max_chars: 32 };
  else at[last] = { mode: "data", data: kind, channel: "a" };
  return doc;
}

const OWNERS = [
  { kind: "clip", clip: "c1" },
  { kind: "clip", clip: "c3" },
  { kind: "track", track: "t2" },
  { kind: "track", track: "subs" },
  { kind: "transition", track: "t1", from: "c1", to: "c2" },
  { kind: "master" },
  { kind: "bus", bus: "b1" },
];

test("the base project of the bindable properties test is valid", () => {
  assert.deepEqual(validateProject(project()), []);
});

test("every bindable property takes the kinds it lists and refuses the others", () => {
  for (const owner of OWNERS) {
    const properties = bindableProperties(project(), owner);
    assert.ok(properties.length > 0, JSON.stringify(owner));
    for (const { property, accepts } of properties)
      for (const kind of ["points", "scalars", "similarity", "words"]) {
        if (property === "captions" ? kind !== "words" : kind === "words")
          continue;
        const problems = validateProject(bound(owner, property, kind));
        assert.equal(
          problems.length === 0,
          accepts.includes(kind),
          `${JSON.stringify(owner)} ${property} ${kind}: ${problems.join("; ")}`,
        );
      }
  }
});

test("bindable properties follow the owner's kind and what the project has", () => {
  const paths = (owner) =>
    bindableProperties(project(), owner).map((entry) => entry.property);
  assert.deepEqual(paths({ kind: "clip", clip: "c1" }), [
    "visual.position",
    "visual.scale",
    "visual.rotation_degrees",
    "visual.opacity",
    "masks[0].shape.center",
    "masks[0].shape.corner_radius",
    "masks[0].shape.rotation_degrees",
    "masks[0].shape.size",
    "masks[0].feather",
    "audio.gain",
    "audio.pan",
    "visual.correction",
  ]);
  assert.deepEqual(paths({ kind: "clip", clip: "c3" }), [
    "audio.gain",
    "audio.pan",
    "audio.effects[0].mix",
  ]);
  assert.deepEqual(paths({ kind: "track", track: "t1" }), [
    "audio.gain",
    "audio.pan",
  ]);
  assert.deepEqual(paths({ kind: "track", track: "t2" }), [
    "audio.gain",
    "audio.pan",
    "audio.sends[0].gain",
    "audio.effects[0].threshold_db",
    "audio.effects[0].ratio",
    "audio.effects[0].knee_db",
    "audio.effects[0].makeup_db",
  ]);
  assert.deepEqual(paths({ kind: "master" }), [
    "audio.gain",
    "audio.effects[0].threshold",
    "audio.effects[0].depth_db",
  ]);
  assert.deepEqual(paths({ kind: "bus", bus: "b1" }), [
    "gain",
    "pan",
    "sends[0].gain",
    "sends[1].gain",
    "effects[0].bands[0].frequency_hz",
    "effects[0].bands[0].q",
    "effects[0].bands[0].gain_db",
    "effects[0].bands[1].frequency_hz",
    "effects[0].bands[1].q",
    "effects[0].bands[1].gain_db",
  ]);
  assert.deepEqual(paths({ kind: "bus", bus: "missing" }), []);
  assert.deepEqual(paths({ kind: "track", track: "subs" }), ["captions"]);
  assert.deepEqual(paths({ kind: "clip", clip: "missing" }), []);
  assert.deepEqual(paths({ kind: "source", source: "v1" }), []);
});

test("a split value lists its channels and a position on a path its distance", () => {
  const doc = project();
  const clip = ownerObject(doc, { kind: "clip", clip: "c1" });
  const one = { mode: "constant", value: 1 };
  clip.visual = {
    ...clip.visual,
    scale: { mode: "split", channels: [one, one] },
    position: {
      mode: "path",
      path: {
        subpaths: [
          {
            vertices: [
              { point: { x: 0.2, y: 0.5 } },
              { point: { x: 0.8, y: 0.5 } },
            ],
          },
        ],
      },
      distance: { mode: "constant", value: 0.5 },
    },
  };
  assert.deepEqual(validateProject(doc), []);
  const owner = { kind: "clip", clip: "c1" };
  const listed = bindableProperties(doc, owner);
  assert.deepEqual(listed.map((entry) => entry.property).slice(0, 6), [
    "visual.position",
    "visual.position.distance",
    "visual.scale",
    "visual.scale.channels[0]",
    "visual.scale.channels[1]",
    "visual.rotation_degrees",
  ]);
  for (const { property, accepts } of listed.slice(1, 5)) {
    if (!property.includes(".channels[") && !property.endsWith(".distance"))
      continue;
    assert.deepEqual(accepts, ["scalars"], property);
    for (const kind of ["points", "scalars"]) {
      const bound = structuredClone(doc);
      const steps = property.replaceAll(/\[(\d+)\]/g, ".$1").split(".");
      let at = ownerObject(bound, owner);
      for (const step of steps.slice(0, -1)) at = at[step];
      at[steps.at(-1)] = { mode: "data", data: kind, channel: "a" };
      assert.equal(
        validateProject(bound).length === 0,
        kind === "scalars",
        `${property} ${kind}: ${validateProject(bound).join("; ")}`,
      );
    }
  }
});

test("a composition node's bindable properties are its effect's data parameters", async () => {
  const { readFile } = await import("node:fs/promises");
  const corpus = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/project-validation-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const { project: doc } = corpus.find(
    (entry) => entry.name === "data-node-param-follows",
  );
  assert.deepEqual(validateProject(doc), []);
  const blur = bindableProperties(doc, {
    kind: "node",
    composition: "k",
    node: "n",
  });
  assert.ok(
    blur.some(
      (entry) =>
        entry.property === "effect.params.radius" &&
        JSON.stringify(entry.accepts) === JSON.stringify(["scalars"]),
    ),
    JSON.stringify(blur),
  );
  assert.deepEqual(
    bindableProperties(doc, { kind: "node", composition: "k", node: "media" }),
    [],
  );
});

test("a group control held as split lists its channels, as the parameter it sets does", () => {
  const one = () => ({ mode: "constant", value: 0.5 });
  const split = () => ({ mode: "split", channels: [one(), one()] });
  const burst = (center) => ({
    id: "alpha2.effect.radial-blur",
    version: 1,
    params: { center },
  });
  const doc = project();
  doc.data.push({
    id: "followed",
    anchor: { type: "source", source_id: "v1" },
    kind: "scalars",
    interpolation: "hold",
    channels: ["a"],
    times: [0],
    values: [0.5],
  });
  doc.compositions = [
    {
      id: "look",
      inputs: ["Picture"],
      controls: [{ name: "at", node: "burst", param: "center" }],
      nodes: [
        { id: "in", op: { type: "group_input", index: 0 } },
        { id: "burst", op: { type: "effect", input: "in", effect: burst() } },
      ],
      output: "burst",
    },
    {
      id: "k",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        { id: "shot", op: { type: "media", source_id: "v1" } },
        {
          id: "plain",
          op: { type: "effect", input: "clip", effect: burst(split()) },
        },
        {
          id: "grouped",
          op: {
            type: "group",
            composition: "look",
            inputs: ["plain"],
            controls: { at: split() },
          },
        },
      ],
      output: "grouped",
    },
  ];
  delete doc.compositions[0].nodes[1].op.effect.params;
  ownerObject(doc, { kind: "clip", clip: "c1" }).composition = { id: "k" };
  assert.deepEqual(validateProject(doc), []);
  const node = (id) => ({ kind: "node", composition: "k", node: id });
  const under = (id, prefix) =>
    bindableProperties(doc, node(id))
      .filter(({ property }) => property.startsWith(prefix))
      .map(({ property, accepts }) => [
        property.slice(prefix.length),
        ...accepts,
      ]);
  const channels = [
    ["", "points", "scalars"],
    [".channels[0]", "scalars"],
    [".channels[1]", "scalars"],
  ];
  assert.deepEqual(under("plain", "effect.params.center"), channels);
  const bound = structuredClone(doc);
  bound.compositions[1].nodes[3].op.controls.at.channels[0] = {
    mode: "data",
    data: "followed",
    channel: "a",
    via: { node: "shot" },
  };
  assert.deepEqual(validateProject(bound), []);
  assert.deepEqual(
    dataReferences(bound).map((reference) => reference.property),
    ["controls.at.channels[0]"],
  );
  assert.deepEqual(under("grouped", "controls.at"), channels);
});

function composed() {
  const doc = project();
  const blur = () => ({
    id: "alpha2.effect.gaussian-blur",
    version: 1,
    params: {},
  });
  const [first] = doc.timeline.tracks[0].clips;
  first.visual = {
    position: {
      mode: "path",
      path: {
        subpaths: [
          {
            vertices: [
              { point: { x: 0.2, y: 0.5 } },
              { point: { x: 0.8, y: 0.5 } },
            ],
          },
        ],
      },
      distance: constant(0.5),
    },
    scale: { mode: "split", channels: [constant(1), constant(1)] },
  };
  doc.compositions = [
    {
      id: "soft",
      inputs: ["source"],
      nodes: [
        { id: "in", op: { type: "group_input", index: 0 } },
        { id: "blur", op: { type: "effect", input: "in", effect: blur() } },
      ],
      output: "blur",
      controls: [{ name: "radius", node: "blur", param: "radius" }],
    },
    {
      id: "look",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        { id: "fx", op: { type: "effect", input: "clip", effect: blur() } },
        {
          id: "move",
          op: {
            type: "transform",
            input: "fx",
            transform: structuredClone(first.visual),
          },
        },
        {
          id: "cut",
          op: {
            type: "shape_mask",
            input: "move",
            masks: structuredClone(first.masks),
          },
        },
        {
          id: "group",
          op: { type: "group", composition: "soft", inputs: ["cut"] },
        },
        {
          id: "both",
          op: {
            type: "merge",
            layers: [{ input: "group" }, { input: "clip" }],
          },
        },
        {
          id: "mixed",
          op: { type: "key_mix", backdrop: "both", input: "clip", mask: "cut" },
        },
        {
          id: "wipe",
          op: {
            type: "transition",
            from: "mixed",
            to: "clip",
            progress: constant(0.5),
            effect: {
              id: "alpha2.transition.directional",
              version: 1,
              params: {},
            },
          },
        },
      ],
      output: "wipe",
    },
  ];
  first.composition = { id: "look" };
  return doc;
}

const NODES = ["fx", "move", "cut", "group", "both", "mixed", "wipe"].map(
  (node) => ({ kind: "node", composition: "look", node }),
);

function bakeTarget({ kind, ...ids }, property) {
  if (kind === "master") return { master: true, property };
  return kind === "transition"
    ? { transition: ids, property }
    : { ...ids, property };
}

function composedAndBound(owner, property, kind) {
  const doc = composed();
  const node = owner.kind === "node";
  const steps = property.replaceAll(/\[(\d+)\]/g, ".$1").split(".");
  let at = node
    ? doc.compositions[1].nodes.find((entry) => entry.id === owner.node).op
    : ownerObject(doc, owner);
  for (const step of steps.slice(0, -1)) at = at[step] ??= {};
  const last = steps.at(-1);
  if (kind === "words")
    (at[last] ??= {}).from_words = { data: "words", max_chars: 32 };
  else at[last] = { mode: "data", data: kind, channel: "a" };
  if (node) {
    at[last].via = { node: "clip" };
    if (kind === "points") at[last].space = "picture";
    for (const set of doc.data)
      set.anchor = { type: "source", source_id: "v1" };
  }
  return doc;
}

const wasmBytes = new URL("../wasm/alpha2_wasm_bg.wasm", import.meta.url);

test(
  "every property that takes a binding can be baked",
  {
    skip:
      !existsSync(wasmBytes) &&
      missingCapability(
        "wasm",
        suiteOf(import.meta.url),
        "the wasm package is not built",
      ),
  },
  async () => {
    const wasm = await import("../wasm/alpha2_wasm.js");
    wasm.initSync({ module: readFileSync(wasmBytes) });
    assert.deepEqual(validateProject(composed()), []);
    const refused = [];
    const corrections = [];
    let baked = 0;
    for (const owner of [...OWNERS, ...NODES]) {
      const properties = bindableProperties(composed(), owner);
      assert.ok(properties.length > 0, JSON.stringify(owner));
      for (const { property, accepts } of properties) {
        const kind = ["points", "scalars", "words"].find((kind) =>
          accepts.includes(kind),
        );
        const name = `${JSON.stringify(owner)} ${property}`;
        if (kind === undefined) {
          corrections.push(property);
          continue;
        }
        const doc = composedAndBound(owner, property, kind);
        assert.deepEqual(validateProject(doc), [], name);
        try {
          const { projectJson } = applyEdit(wasm, doc, {
            op: "bake",
            targets: [bakeTarget(owner, property)],
          });
          assert.ok(!/"mode":"data"|"from_words"/.test(projectJson), name);
          baked++;
        } catch (error) {
          refused.push(`${name}: ${error.message}`);
        }
      }
    }
    assert.deepEqual(refused, [], `${baked} were baked`);
    assert.deepEqual([...new Set(corrections)], ["visual.correction"]);
    assert.ok(baked > 50, `${baked}`);
  },
);
