import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { shownSources } from "../dist/index.js";

const corpus = JSON.parse(
  await readFile(
    new URL(
      "../../../../tests/cases/used-sources-corpus.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

// The engine's `Project::used_sources` runs the same corpus.
for (const { name, project, used } of corpus)
  test(`shown sources: ${name}`, () => {
    assert.deepEqual([...shownSources(project)].sort(), used);
  });

test("the effect resources a render reads are those what it draws names", async () => {
  const { drawnEffectResources } = await import("../dist/index.js");
  const lut = (id) => ({
    id: "alpha2.effect.lut-3d",
    version: 1,
    resources: { lut: id },
  });
  const project = {
    ...corpus[0].project,
    sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
    effect_resources: [
      "drawn",
      "bypassed",
      "elsewhere",
      "crossfade",
      "unused",
    ].map((id) => ({ id, kind: "lut3d", locator: `${id}.cube` })),
    compositions: [
      {
        id: "look",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "graded",
            op: { type: "effect", input: "clip", effect: lut("drawn") },
          },
          {
            id: "off",
            bypass: true,
            op: { type: "effect", input: "graded", effect: lut("bypassed") },
          },
        ],
        output: "off",
      },
      {
        id: "spare",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "graded",
            op: { type: "effect", input: "clip", effect: lut("elsewhere") },
          },
        ],
        output: "graded",
      },
    ],
    timeline: {
      tracks: [
        {
          id: "t1",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c1",
              source_id: "v",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
              composition: { id: "look" },
            },
          ],
          transitions: [{ effect: lut("crossfade") }],
        },
      ],
    },
  };
  assert.deepEqual([...drawnEffectResources(project)].sort(), [
    "crossfade",
    "drawn",
  ]);
});

test("a render reads the effect resources its drawn generators name", async () => {
  const { drawnEffectResources } = await import("../dist/index.js");
  const look = (id) => ({
    id: "test.paint",
    version: 1,
    resources: { look: id },
  });
  const generator = (id) => ({ type: "effect", effect: look(id) });
  const range = { start: 0, end: 120000 };
  const project = {
    ...corpus[0].project,
    sources: [
      { id: "v", kind: "video", locator: "v.mp4" },
      { id: "g", kind: "generated", generator: generator("sourced") },
      { id: "m", kind: "generated", generator: generator("shown") },
      { id: "h", kind: "generated", generator: generator("covered") },
    ],
    effect_resources: [
      "effect",
      "painted",
      "sourced",
      "shown",
      "unreached",
      "covered",
    ].map((id) => ({ id, kind: "lut3d", locator: `${id}.cube` })),
    compositions: [
      {
        id: "look",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "graded",
            op: { type: "effect", input: "clip", effect: look("effect") },
          },
          {
            id: "paint",
            op: { type: "generator", generator: generator("painted") },
          },
          {
            id: "spare",
            op: { type: "generator", generator: generator("unreached") },
          },
          {
            id: "both",
            op: {
              type: "merge",
              layers: [
                { input: "graded" },
                { input: "paint" },
                { input: "media" },
              ],
            },
          },
          { id: "media", op: { type: "media", source_id: "m", start: 0 } },
        ],
        output: "both",
      },
      {
        id: "without-clip",
        nodes: [
          {
            id: "fill",
            op: { type: "generator", generator: generator("painted") },
          },
        ],
        output: "fill",
      },
    ],
    timeline: {
      tracks: [
        {
          id: "t1",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c1",
              source_id: "v",
              timeline_range: range,
              source_range: range,
              composition: { id: "look" },
            },
          ],
        },
        {
          id: "t2",
          name: "Generated",
          kind: "video",
          clips: [
            {
              id: "c2",
              source_id: "g",
              timeline_range: range,
              source_range: range,
            },
            {
              id: "c3",
              source_id: "h",
              timeline_range: { start: 120000, end: 240000 },
              source_range: range,
              composition: { id: "without-clip" },
            },
          ],
        },
      ],
    },
  };
  const { validateProject } = await import("alpha2/project");
  assert.deepEqual(validateProject(project), [], "the project is valid");
  assert.deepEqual([...drawnEffectResources(project)].sort(), [
    "effect",
    "painted",
    "shown",
    "sourced",
  ]);
});
