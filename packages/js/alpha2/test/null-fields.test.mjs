import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import test from "node:test";

import { PROJECT_SHAPE } from "../dist/generated/project-shape.js";
import { diagnoseProject, validateProject } from "../dist/project.js";

const engineFiles = new URL("../wasm/", import.meta.url);
const packaged = existsSync(new URL("alpha2_wasm_bg.wasm", engineFiles));

const constant = (value) => ({ mode: "constant", value });

const project = ({ run = {}, animator = {}, patch = {} }) => ({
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
    {
      id: "g",
      kind: "generated",
      generator: {
        type: "text",
        text: [{ text: "Hello", style: run }],
        style: {
          font_size: 0.1,
          animators: [
            {
              selector: { type: "range" },
              properties: { tracking: constant(0.1), ...animator },
            },
          ],
        },
      },
    },
  ],
  timeline: {
    tracks: [
      {
        id: "s",
        name: "S",
        kind: "caption",
        captions: {
          styles: { named: patch },
          cues: [
            {
              timeline_range: { start: 0, end: 4000 },
              text: "Hi",
              style: "named",
            },
          ],
        },
      },
    ],
  },
});

const nullableFields = (name) =>
  Object.entries(PROJECT_SHAPE.$defs[name].properties)
    .filter(
      ([, field]) =>
        (Array.isArray(field.type) && field.type.includes("null")) ||
        field.anyOf?.some((form) => form.type === "null"),
    )
    .map(([field]) => field);

test(
  "a null field is read as the engine reads it",
  { skip: !packaged && "the wasm package is not built" },
  async () => {
    const engine = await import(new URL("alpha2_wasm.js", engineFiles).href);
    engine.initSync({
      module: await readFile(new URL("alpha2_wasm_bg.wasm", engineFiles)),
    });
    const acceptedByEngine = (value) =>
      diagnoseProject(engine, value).diagnostics.every(
        (found) => found.severity !== "error",
      );
    const cases = [
      ["without nulls", project({})],
      ["TextRun.style", project({ run: null })],
      ...nullableFields("TextRunStyle").map((field) => [
        `TextRunStyle.${field}`,
        project({ run: { [field]: null } }),
      ]),
      ...nullableFields("TextAnimatorProperties").map((field) => [
        `TextAnimatorProperties.${field}`,
        project({ animator: { opacity: constant(0.5), [field]: null } }),
      ]),
      ...nullableFields("TextStylePatch").map((field) => [
        `TextStylePatch.${field}`,
        project({ patch: { [field]: null } }),
      ]),
    ];
    assert.ok(cases.length > 45, `${cases.length} cases`);
    assert.deepEqual(
      cases.filter(([, value]) => !acceptedByEngine(value)).map(([at]) => at),
      [],
    );
    assert.deepEqual(
      cases
        .filter(([, value]) => validateProject(value).length > 0)
        .map(([at]) => at),
      [],
    );
  },
);
