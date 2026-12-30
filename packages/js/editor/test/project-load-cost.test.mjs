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
const lengthOf = (sent) => sent.replaceAll(/(key\\*":)\d+/g, "$1").length;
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
    cost.handed += lengthOf(stringify(update));
    return syncProject.call(this, update);
  };
}

const DIAGNOSTICS_EVERY_MS = 260;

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
      items: Array.from({ length: size / 200 }, () => ({
        type: "path",
        path: constant({
          subpaths: [
            {
              closed: true,
              vertices: Array.from({ length: 200 }, (_, index) => ({
                point: { x: (index % 8) / 8, y: (index % 9) / 16 },
              })),
            },
          ],
        }),
      })),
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

async function dragged(project, requests) {
  const { editor, bridge, reported, close } = await cpuPreview(
    document(project),
    { requests },
  );
  const gesture = editor.beginGesture();
  const steps = [];
  for (const x of POSITIONS) {
    Object.assign(cost, NOTHING);
    if (requests) requests.length = 0;
    const result = gesture.update({
      type: "clip.update",
      id: "dragged",
      patch: { visual: { position: constant({ x, y: 0.5 }) } },
    });
    assert.ok(result.ok, result.error?.message);
    Object.defineProperty(compileEditorDocument(editor.draft), "revisionKey", {
      get: () => assert.fail("a drag reads the text of the whole project"),
    });
    assert.equal(await bridge.seek(0), true);
    const step = { ...cost };
    const sent = (requests ?? [])
      .filter(({ type }) => type === "replace-project")
      .map(({ project, sent }) => JSON.stringify([project, sent.update]));
    if (requests) assert.equal(sent.length, 1);
    steps.push({ ...step, posted: lengthOf(sent.join("")) });
  }
  assert.deepEqual(reported, []);
  await new Promise((resolve) => setTimeout(resolve, DIAGNOSTICS_EVERY_MS));
  assert.equal(await bridge.seek(FRAME), true);
  const { host } = bridge.diagnostics;
  gesture.cancel();
  await close();
  return { steps, host };
}

for (const [place, make] of Object.entries(LARGE_PARTS))
  for (const [where, requests] of [
    ["on the page", () => undefined],
    ["in the preview worker", () => []],
  ])
    test(
      `dragging a light clip ${where} costs the same however large ${place} is`,
      { skip },
      async () => {
        const small = await dragged(make(4_000), requests());
        const large = await dragged(make(32_000), requests());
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
