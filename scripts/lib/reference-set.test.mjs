import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

import {
  Placements,
  renderSchemaTopic,
  sectionOf,
  topicFiles,
  topicIndex,
} from "./reference-set.mjs";

const root = join(import.meta.dirname, "..", "..");

const schema = {
  description: "A small document.",
  type: "object",
  additionalProperties: false,
  required: ["clips"],
  properties: {
    clips: {
      type: "array",
      items: { $ref: "#/$defs/Clip" },
      description: "The clips.",
    },
  },
  $defs: {
    Clip: {
      description: "A clip. It shows a source.",
      type: "object",
      additionalProperties: false,
      required: ["id"],
      properties: {
        id: { $ref: "#/$defs/ClipId", description: "The id." },
        fit: { $ref: "#/$defs/Fit" },
      },
    },
    ClipId: { description: "A clip's id.", type: "string", minLength: 1 },
    Fit: {
      description: "How a picture fills its area.",
      oneOf: [
        { const: "contain", type: "string", description: "All of it." },
        { const: "cover", type: "string", description: "All of the area." },
      ],
    },
  },
};

const spec = (groups) => ({ topic: "doc", root: "Doc", families: [], groups });

function render(groups) {
  return renderSchemaTopic(spec(groups), schema, {
    limits: {},
    placements: new Placements(),
  });
}

test("a definition in no group stops generation with its name", () => {
  assert.throws(
    () =>
      render([
        {
          id: "main",
          title: "Main",
          summary: "All.",
          names: ["Doc", "Clip", "ClipId"],
        },
      ]),
    /doc: Fit is in no group/,
  );
});

test("a definition in two groups stops generation", () => {
  assert.throws(
    () =>
      render([
        {
          id: "main",
          title: "Main",
          summary: "All.",
          names: ["Doc", "Clip", "ClipId", "Fit"],
        },
        { id: "more", title: "More", summary: "More.", names: ["Fit"] },
      ]),
    /doc: Fit is in two groups, main and more/,
  );
  assert.throws(
    () =>
      render([
        {
          id: "main",
          title: "Main",
          summary: "All.",
          names: ["Doc", "Clip", "ClipId", "Fit", "Gone"],
        },
      ]),
    /doc: the group table names Gone, which the schema does not have/,
  );
});

function definitions(index) {
  return index.topics.flatMap((topic) =>
    topic.groups.flatMap((group) => group.definitions),
  );
}

test("the index names the file and the references of each definition", () => {
  const groups = render([
    { id: "main", title: "Main", summary: "All.", names: ["Doc", "Clip"] },
    {
      id: "values",
      title: "Values",
      summary: "Values.",
      names: ["ClipId", "Fit"],
    },
  ]);
  const index = { topics: [topicIndex("doc", groups)] };
  assert.deepEqual(index.topics[0].groups[0], {
    id: "main",
    title: "Main",
    summary: "All.",
    file: "doc/main.md",
    definitions: [
      { name: "Doc", summary: "A small document.", refers_to: ["Clip"] },
      { name: "Clip", summary: "A clip.", refers_to: ["ClipId", "Fit"] },
    ],
  });
  const committed = JSON.parse(
    readFileSync(join(root, "schema/reference/index.json"), "utf8"),
  );
  for (const found of [index, committed]) {
    const names = new Set(
      definitions(found).flatMap((definition) => [
        definition.name,
        ...(definition.also ?? []),
      ]),
    );
    for (const definition of definitions(found)) {
      for (const name of definition.refers_to) {
        assert.ok(
          names.has(name),
          `${definition.name} refers to ${name}, which the index does not hold`,
        );
      }
    }
  }
});

test("a section is found by its heading", () => {
  const groups = render([
    {
      id: "main",
      title: "Main",
      summary: "All.",
      names: ["Doc", "Clip", "ClipId", "Fit"],
    },
  ]);
  const text = topicFiles("doc", "doc.json", groups).get("doc/main.md") ?? "";
  const clip = sectionOf(text, "Clip") ?? "";
  assert.match(clip, /^## Clip\n\nA clip\. It shows a source\.\n/);
  assert.match(clip, /\| `id` \| \[`ClipId`\]\(#clipid\) \| required \|/);
  assert.match(
    clip,
    /\| `fit` \| \[`Fit`\]\(#fit\) \| optional \| {2}\| How a picture fills its area\. \|/,
  );
  assert.doesNotMatch(clip, /## ClipId/);
  assert.equal(clip.match(/^## /gm)?.length, 1);
  assert.equal(sectionOf(text, "Missing"), undefined);
  assert.match(
    sectionOf(text, "Fit") ?? "",
    /\| `"cover"` \| All of the area\. \|$/,
  );
});
