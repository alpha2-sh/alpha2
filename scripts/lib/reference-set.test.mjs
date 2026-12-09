import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

import {
  Placements,
  renderComposeTopic,
  renderEffectsTopic,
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

const rgba = {
  description: "A color.",
  type: "object",
  additionalProperties: false,
  properties: { red: { type: "number" } },
};

function composeSchemas(coreRgba = rgba) {
  const node = (type, properties, extra = {}) => ({
    type: "object",
    additionalProperties: false,
    required: ["type"],
    properties: { type: { const: type, type: "string" }, ...properties },
    ...extra,
  });
  const placement = {
    at: { type: "number", description: "Seconds." },
  };
  const titleData = {
    text: { type: "string", title: "The title" },
  };
  const core = {
    description: "A spec.",
    type: "object",
    additionalProperties: false,
    required: ["body"],
    properties: { body: { $ref: "#/$defs/Node", description: "The body." } },
    $defs: {
      Rgba: coreRgba,
      Node: {
        description: "One part of a video.",
        oneOf: [
          node(
            "color",
            { color: { $ref: "#/$defs/Rgba", description: "Its color." } },
            { description: "A color." },
          ),
          node(
            "title",
            { ...titleData, ...placement },
            { description: "A title." },
          ),
          node(
            "alpha2/title",
            {
              version: { const: 1, description: "The template's version." },
              with: {
                type: "object",
                additionalProperties: false,
                properties: titleData,
                description: "The data.",
              },
              ...placement,
            },
            { description: "A title." },
          ),
          {
            type: "object",
            additionalProperties: false,
            required: ["type"],
            description: "A node template by its id.",
            properties: {
              type: {
                type: "string",
                pattern: "^[a-z]+/[a-z]+$",
                not: { pattern: "^alpha2/" },
              },
              with: { type: "object", description: "The data." },
            },
          },
        ],
      },
    },
  };
  const full = structuredClone(core);
  full.$defs.Node.oneOf.push(
    node(
      "raw",
      {
        tracks: {
          type: "array",
          items: { type: "string" },
          description: "Tracks.",
        },
      },
      { description: "Raw." },
    ),
  );
  return {
    core,
    full,
    project: { $defs: { Rgba: rgba } },
    projectFamilies: [],
  };
}

const composeSpec = {
  topic: "compose",
  root: "VideoSpec",
  families: [],
  groups: [
    {
      id: "spec",
      title: "Spec",
      summary: "The spec.",
      names: ["VideoSpec", "Node", "color"],
    },
    {
      id: "templates",
      title: "Templates",
      summary: "Templates.",
      names: ["title", "owner/name"],
    },
  ],
  engine: { id: "engine", title: "Engine", summary: "Engine.", names: ["raw"] },
};

function renderCompose(schemas) {
  const placements = new Placements();
  placements.add("Rgba", "project/animation.md");
  const groups = renderComposeTopic(composeSpec, schemas, {
    limits: {},
    placements,
  });
  return { groups, files: topicFiles("compose", "core.json", groups) };
}

test("a template node is one entry under both its names", () => {
  const { groups, files } = renderCompose(composeSchemas());
  const templates = files.get("compose/templates.md") ?? "";
  assert.equal(templates.match(/^## title$/gm)?.length, 1);
  assert.doesNotMatch(templates, /^## alpha2\/title$/m);
  assert.match(
    sectionOf(templates, "title") ?? "",
    /Also written `\{"type": "alpha2\/title", "version": 1, "with": \{\.\.\.\}\}`/,
  );
  const index = topicIndex("compose", groups);
  const title = index.groups[1].definitions[0];
  assert.equal(title.name, "title");
  assert.deepEqual(title.also, ["alpha2/title"]);
  assert.match(
    files.get("compose/spec.md") ?? "",
    /\| \[`title`, `alpha2\/title`\]\(templates\.md#title\) \| A title\. \|/,
  );
  assert.match(
    sectionOf(templates, "owner/name") ?? "",
    /\| `with` \| `Record<string, unknown>` \|/,
  );
  assert.match(
    files.get("compose/engine.md") ?? "",
    /Generated from `schema\/compose\.v1\.schema\.json`[\s\S]*## raw/,
  );
});

test("a model type in the core schema links to the project reference", () => {
  const { files } = renderCompose(composeSchemas());
  const spec = files.get("compose/spec.md") ?? "";
  assert.match(
    sectionOf(spec, "color") ?? "",
    /\| `color` \| \[`Rgba`\]\(\.\.\/project\/animation\.md#rgba\) \| optional \|/,
  );
  for (const text of files.values()) assert.doesNotMatch(text, /^## Rgba$/m);
  const changed = { ...rgba, description: "A different color." };
  assert.throws(
    () => renderCompose(composeSchemas(changed)),
    /compose: the core schema's Rgba differs from the project schema's/,
  );
});

const param = (name, extra) => ({
  animatable: true,
  default: 0,
  enumValues: [],
  label: name.toUpperCase(),
  max: null,
  min: null,
  name,
  step: null,
  type: "float",
  unit: "normalized",
  ...extra,
});

const catalog = {
  effects: [
    {
      group: "Blur",
      id: "alpha2.effect.blur",
      inputs: [],
      kind: "effect",
      label: "Blur",
      description: "Softens the picture. Larger radii blur more.",
      params: [
        param("radius", {
          min: 0,
          max: 0.10000000149011612,
          step: 0.0010000000474974513,
          default: 0.019999999552965164,
          description: "How far each pixel spreads.",
        }),
      ],
      resources: [],
      version: 2,
    },
    {
      group: "Color",
      id: "alpha2.effect.levels",
      inputs: [{ name: "matte" }],
      kind: "effect",
      label: "Levels",
      params: [
        param("channel", {
          type: "enum",
          unit: "enum",
          animatable: false,
          enumValues: ["all", "red"],
        }),
      ],
      resources: [{ kind: "lut3d", name: "lut" }],
      version: 1,
    },
  ],
  transitions: [],
  generators: [],
};

function renderCatalog(files) {
  const placements = new Placements();
  for (const name of ["EffectUse", "Transition", "GeneratorUse"])
    placements.add(name, "compose/motion.md");
  const groups = renderEffectsTopic(catalog, files, placements);
  return {
    groups,
    text:
      topicFiles("effects", "effects.json", groups).get("effects/effects.md") ??
      "",
  };
}

const effectFiles = [
  { id: "effects", title: "Effects", list: "effects" },
  { id: "transitions", title: "Transitions", list: "transitions" },
  { id: "generators", title: "Generators", list: "generators" },
];

test("an effect entry lists each parameter with its range and unit", () => {
  const { text } = renderCatalog(effectFiles);
  const blur = sectionOf(text, "alpha2.effect.blur") ?? "";
  assert.match(blur, /^Blur, in the group Blur, version 2\./m);
  assert.match(blur, /^Softens the picture\. Larger radii blur more\.$/m);
  assert.match(
    blur,
    /^\| `radius` \| RADIUS \| `float` \| 0 to 0\.1 \| 0\.001 \| `0\.02` \| normalized \| yes \| {2}\| How far each pixel spreads\. \|$/m,
  );
  const levels = sectionOf(text, "alpha2.effect.levels") ?? "";
  assert.match(levels, /^Image inputs: `matte`\.$/m);
  assert.match(levels, /^Resources: `lut` \(lut3d\)\.$/m);
  assert.match(
    levels,
    /\| `channel` \| CHANNEL \| `enum` \| {2}\| {2}\| `0` \| enum \| no \| `all` \(0\), `red` \(1\) \| {2}\|$/m,
  );
  assert.throws(
    () =>
      renderCatalog([
        ...effectFiles.slice(0, 2),
        { id: "blurs", title: "Blurs", list: "effects", groups: ["Blur"] },
      ]),
    /effects: alpha2\.effect\.blur \(group Blur\) is in 2 files of the table, not one/,
  );
});

test("an effect is listed under its compose name and its full id", () => {
  const { groups, text } = renderCatalog(effectFiles);
  assert.match(text, /^## alpha2\.effect\.blur$/m);
  assert.match(
    sectionOf(text, "alpha2.effect.blur") ?? "",
    /Compose name: `blur`\./,
  );
  assert.match(text, /\[`EffectUse`\]\(\.\.\/compose\/motion\.md#effectuse\)/);
  assert.match(
    text,
    /^A host may also register its own effects as WGSL .*`time\(\)`.*`progress\(\)`/m,
  );
  const [effects] = topicIndex("effects", groups).groups;
  assert.equal(effects.file, "effects/effects.md");
  assert.deepEqual(
    effects.definitions.map((definition) => [definition.name, definition.also]),
    [
      ["alpha2.effect.blur", ["blur"]],
      ["alpha2.effect.levels", ["levels"]],
    ],
  );
  assert.deepEqual(
    effects.definitions.map((definition) => definition.summary),
    ["Blur (Blur): Softens the picture.", "Levels (Color)."],
  );
});
