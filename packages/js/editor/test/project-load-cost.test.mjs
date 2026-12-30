import test from "node:test";
import assert from "node:assert/strict";
import { compileEditorDocument, createDocument } from "../dist/index.js";
import {
  FRAME,
  clip,
  constant,
  cpuPreview,
  fill,
  settings,
  skip,
} from "./support/cpu-preview.mjs";

const NOTHING = { written: 0, handed: 0, wholeLoads: 0, parsed: 0 };
const cost = { ...NOTHING };
const updateLength = (update) =>
  [{ json: update.project, leftOut: update.leftOut }, ...update.parts].reduce(
    (sum, { json, leftOut = "" }) =>
      sum + json.length + leftOut.replace(/"key":\d+/g, "").length,
    0,
  );
if (!skip) {
  const { WebEffectRegistry } = await import("alpha2/wasm");
  const { parse, stringify } = JSON;
  JSON.parse = (text, ...rest) => {
    cost.parsed += text?.length ?? 0;
    return parse(text, ...rest);
  };
  JSON.stringify = (...args) => {
    const text = stringify(...args);
    cost.written += text?.length ?? 0;
    return text;
  };
  const { loadProject, syncProject } = WebEffectRegistry.prototype;
  WebEffectRegistry.prototype.loadProject = function (text) {
    cost.wholeLoads += 1;
    cost.handed += text.length;
    return loadProject.call(this, text);
  };
  WebEffectRegistry.prototype.syncProject = function (update) {
    cost.handed += updateLength(update);
    return syncProject.call(this, update);
  };
}

const DIAGNOSTICS_EVERY_MS = 260;

const path = (vertices) => ({
  type: "path",
  path: constant({
    subpaths: [
      {
        closed: true,
        vertices: Array.from({ length: vertices }, (_, index) => ({
          point: { x: (index % 8) / 8, y: (index % 9) / 16 },
        })),
      },
    ],
  }),
});

const LARGE_PARTS = {
  "a data set": (size) => ({
    data: [
      {
        id: "track",
        anchor: { type: "timeline" },
        kind: "scalars",
        interpolation: "linear",
        channels: ["level"],
        times: Array.from({ length: size }, (_, index) => index),
        values: Array.from({ length: size }, (_, index) => (index % 7) / 8),
      },
    ],
  }),
  "a drawing": (size) => ({
    generator: {
      type: "shapes",
      items: Array.from({ length: size / 200 }, () => path(200)),
    },
  }),
  "a composition": (size) => ({
    compositions: [
      {
        id: "look",
        nodes: Array.from({ length: size / 125 }, (_, index) => ({
          id: `node-${String(index).padStart(6, "0")}`,
          op: { type: "generator", generator: fill(0.25) },
        })),
        output: "node-000000",
      },
    ],
  }),
  "another clip's keyframes": (size) => ({
    visual: {
      opacity: {
        mode: "keyframes",
        keyframes: Array.from({ length: size / 4 }, (_, index) => ({
          time: index,
          value: 0.5,
          interpolation: { type: "linear" },
        })),
      },
    },
  }),
};

function document({ generator = fill(0.5), visual, ...project }) {
  return createDocument({
    schema_version: 1,
    id: "p",
    name: "P",
    settings,
    sources: [
      { id: "light", kind: "generated", generator: fill(0.75) },
      { id: "large", kind: "generated", generator },
    ],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "T",
          kind: "video",
          clips: [
            clip("dragged", "light", 0, 10),
            clip("heavy", "large", 10, 10, visual ? { visual } : {}),
          ],
        },
      ],
    },
    ...project,
  });
}

const POSITIONS = [31, 32, 33, 34, 35, 36, 37, 38, 39, 41].map(
  (hundredths) => hundredths / 100,
);

const dragClip = (_, x) => ({
  type: "clip.update",
  id: "dragged",
  patch: { visual: { position: constant({ x, y: 0.5 }) } },
});

async function dragged(project, { command = dragClip, requests } = {}) {
  const { editor, bridge, reported, close } = await cpuPreview(
    document(project),
    { requests },
  );
  const gesture = editor.beginGesture();
  const steps = [];
  for (const x of POSITIONS) {
    Object.assign(cost, NOTHING);
    if (requests) requests.length = 0;
    const result = gesture.update(command(editor.draft, x));
    assert.ok(result.ok, result.error?.message);
    Object.defineProperty(compileEditorDocument(editor.draft), "revisionKey", {
      get: () => assert.fail("a drag reads the text of the whole project"),
    });
    assert.equal(await bridge.seek(0), true);
    const step = { ...cost };
    const loads = (requests ?? []).filter(
      ({ type }) => type === "replace-project",
    );
    if (requests) assert.equal(loads.length, 1);
    const posted = loads.map(
      ({ project, sent }) =>
        JSON.stringify(project).length + updateLength(sent.update),
    );
    steps.push({ ...step, posted: posted[0] ?? 0 });
  }
  assert.deepEqual(reported, []);
  await new Promise((resolve) => setTimeout(resolve, DIAGNOSTICS_EVERY_MS));
  assert.equal(await bridge.seek(FRAME), true);
  const { host } = bridge.diagnostics;
  gesture.cancel();
  await close();
  return { steps, host };
}

const PLACES = [
  ["on the page", () => undefined],
  ["in the preview worker", () => []],
];

for (const [place, make] of Object.entries(LARGE_PARTS))
  for (const [where, requests] of PLACES)
    test(
      `dragging a light clip ${where} costs the same however large ${place} is`,
      { skip },
      async () => {
        const small = await dragged(make(4_000), { requests: requests() });
        const large = await dragged(make(32_000), { requests: requests() });
        for (const what of ["handed", "posted"]) {
          const costs = ({ steps }) => steps.map((step) => step[what]);
          assert.deepEqual(costs(large), costs(small), what);
        }
        const receivers = requests() ? 2 : 1;
        for (const { handed, written, parsed, wholeLoads } of large.steps) {
          assert.ok(handed > 0, "every step loads the project");
          assert.equal(wholeLoads, 0);
          assert.ok(
            written < 4_000 * receivers,
            `${written} characters written`,
          );
          assert.ok(parsed < 40_000, `${parsed} characters parsed`);
        }
        const { host } = large;
        assert.ok(host.projectLoads > 0);
        assert.equal(host.projectFullLoads, 0);
        assert.ok(host.projectPartsReused > 0);
        assert.ok(host.projectBytesSent > host.projectBytesSerialized / 2);
        assert.ok(host.lastProjectLoadMs > 0);
      },
    );

const PATHS = 15;
const equalPaths = () => Array.from({ length: PATHS }, () => path(400));
const shapes = (items) => ({ generator: { type: "shapes", items } });
const withVertexAt = (items, x) => {
  const { path, ...item } = items[7];
  const [{ vertices, ...subpath }] = path.value.subpaths;
  const moved = [{ point: { x, y: 0.5 } }, ...vertices.slice(1)];
  return items.with(7, {
    ...item,
    path: constant({ subpaths: [{ ...subpath, vertices: moved }] }),
  });
};
const drawing = (change) => (draft, x) => {
  const source = draft.project.sources.find(({ id }) => id === "large");
  const items = change(source.generator.items, x);
  return {
    type: "asset.put",
    asset: draft.assets.large,
    source: { ...source, ...shapes(items) },
  };
};
const blur = (index, x) => ({
  id: `blur-${index}`,
  op: {
    type: "effect",
    input: "clip",
    effect: {
      id: "alpha2.effect.gaussian-blur",
      version: 1,
      params: {
        radius: {
          mode: "keyframes",
          keyframes: Array.from({ length: 200 }, (_, time) => ({
            time,
            value: { type: "float", value: time ? 0.5 : x },
            interpolation: { type: "linear" },
          })),
        },
      },
    },
  },
});

const INNER_EDITS = {
  "a vertex of one path": [shapes(equalPaths()), drawing(withVertexAt)],
  "a vertex of one path in nested groups": [
    shapes([
      { type: "group", items: [{ type: "group", items: equalPaths() }] },
    ]),
    drawing(([outer], x) => {
      const [inner] = outer.items;
      const items = withVertexAt(inner.items, x);
      return [{ ...outer, items: [{ ...inner, items }] }];
    }),
  ],
  "a parameter of one node": [
    {
      compositions: [
        {
          id: "look",
          nodes: [
            { id: "clip", op: { type: "clip" } },
            ...Array.from({ length: PATHS }, (_, index) => blur(index, 0.5)),
          ],
          output: "blur-0",
        },
      ],
    },
    (_, x) => ({
      type: "graph.node.update",
      compositionId: "look",
      node: blur(7, x),
    }),
  ],
};

for (const [what, [project, command]] of Object.entries(INNER_EDITS))
  for (const [where, requests] of PLACES)
    test(
      `dragging ${what} ${where} costs what that element holds`,
      { skip },
      async () => {
        const whole = JSON.stringify(document(project).project).length;
        const { steps, host } = await dragged(project, {
          command,
          requests: requests(),
        });
        const enough = 1.1 * (whole / PATHS) + 2_000;
        const receivers = requests() ? 2 : 1;
        for (const { handed, written, posted, wholeLoads } of steps) {
          assert.equal(wholeLoads, 0);
          assert.ok(
            handed < enough * receivers,
            `${handed} of ${whole} handed over`,
          );
          assert.ok(posted < enough, `${posted} of ${whole} posted`);
          assert.ok(
            written < (enough + 4_000) * receivers,
            `${written} of ${whole} written`,
          );
        }
        assert.equal(host.projectFullLoads, 0);
      },
    );
