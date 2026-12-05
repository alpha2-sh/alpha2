import assert from "node:assert/strict";
import test from "node:test";

import {
  definitionSection,
  familySection,
  fieldRows,
  referenceContext,
  typeExpression,
  withLimitNumbers,
} from "./schema-reference.mjs";

const link = (name) => `#${name.toLowerCase()}`;

function context(defs, options = {}) {
  return referenceContext({ $defs: defs }, { link, ...options });
}

const objectOf = (properties, extra = {}) => ({
  type: "object",
  properties,
  additionalProperties: false,
  ...extra,
});

test("a reference field is written as its type name and linked", () => {
  const defs = {
    ClipId: { type: "string", description: "A clip's id." },
    Clip: objectOf(
      { id: { $ref: "#/$defs/ClipId", description: "The id." } },
      { required: ["id"] },
    ),
  };
  const expression = typeExpression({ $ref: "#/$defs/ClipId" }, context(defs));
  assert.equal(expression.text, "ClipId");
  assert.equal(expression.markdown, "[`ClipId`](#clipid)");
  assert.deepEqual(expression.names, ["ClipId"]);
  const section = definitionSection("Clip", defs.Clip, context(defs));
  assert.match(
    section.text,
    /^\| `id` \| \[`ClipId`\]\(#clipid\) \| required \| {2}\| The id\. \|$/m,
  );
  assert.deepEqual(section.refersTo, ["ClipId"]);
});

test("a nullable and an array are written as typescript writes them", () => {
  const defs = {
    Mask: { type: "object", properties: {}, additionalProperties: false },
  };
  const write = (node) => typeExpression(node, context(defs)).text;
  assert.equal(write({ type: ["string", "null"] }), "string | null");
  assert.equal(
    write({ anyOf: [{ $ref: "#/$defs/Mask" }, { type: "null" }] }),
    "Mask | null",
  );
  assert.equal(
    write({ type: "array", items: { $ref: "#/$defs/Mask" } }),
    "Mask[]",
  );
  assert.equal(
    write({
      type: "array",
      items: { anyOf: [{ $ref: "#/$defs/Mask" }, { type: "null" }] },
    }),
    "(Mask | null)[]",
  );
  assert.equal(
    write({
      type: "array",
      items: { type: "number" },
      minItems: 2,
      maxItems: 2,
    }),
    "[number, number]",
  );
  assert.equal(
    write({
      type: "array",
      items: { type: "array", items: { type: "integer" } },
    }),
    "integer[][]",
  );
  assert.equal(
    write({ type: "object", additionalProperties: { type: "boolean" } }),
    "Record<string, boolean>",
  );
});

test("a tagged union is one table per variant", () => {
  const defs = {
    Shape: {
      description: "A shape.",
      oneOf: [
        objectOf(
          {
            kind: { const: "rect", type: "string" },
            width: { type: "number", description: "Width." },
          },
          { description: "A rectangle.", required: ["kind", "width"] },
        ),
        objectOf(
          {
            kind: { const: "circle", type: "string" },
            radius: { type: "number", description: "Radius.", default: 1 },
            width: { type: "number", description: "Stroke width." },
          },
          { description: "A circle.", required: ["kind"] },
        ),
      ],
    },
  };
  const { text } = definitionSection("Shape", defs.Shape, context(defs));
  const rect = text.indexOf('### kind: "rect"');
  const circle = text.indexOf('### kind: "circle"');
  assert.ok(rect > 0 && circle > rect, text);
  assert.match(text.slice(rect, circle), /A rectangle\.\n\n\| Field/);
  assert.match(
    text.slice(rect, circle),
    /\| `width` \| `number` \| required \|/,
  );
  assert.match(text.slice(circle), /\| `radius` \| `number` \| default `1` \|/);
  assert.match(
    text.slice(circle),
    /\| `width` \| `number` \| optional \| {2}\| Stroke width\. \|/,
  );
  assert.doesNotMatch(text, /\| `kind` \|/);
});

test("a generic family is one section listing its instances", () => {
  const animated = (value) => ({
    description: "A value over time.",
    oneOf: [
      objectOf(
        {
          mode: { const: "constant", type: "string" },
          value: { ...value, description: "The value." },
        },
        { required: ["mode", "value"] },
      ),
      objectOf(
        {
          mode: { const: "keys", type: "string" },
          count: { type: "integer", description: "How many." },
        },
        { required: ["mode"] },
      ),
    ],
  });
  const defs = {
    Vec2: objectOf(
      { x: { type: "number" }, y: { type: "number" } },
      { description: "A point." },
    ),
    Animated_float: animated({ type: "number", format: "float" }),
    Animated_Vec2: animated({ $ref: "#/$defs/Vec2" }),
    Holder: objectOf({
      at: { $ref: "#/$defs/Animated_float", description: "Where." },
    }),
  };
  const ctx = context(defs, { families: [{ name: "Animated" }] });
  const section = familySection("Animated", ctx);
  assert.match(section.text, /^## Animated$/m);
  assert.match(section.text, /`T` is one of \[`Vec2`\]\(#vec2\), `number`\./);
  assert.match(section.text, /\| `value` \| `T` \| required \|/);
  assert.match(section.text, /\| `count` \| `integer` \| optional \|/);
  assert.equal(section.text.match(/^## /gm)?.length, 1);
  assert.deepEqual(section.refersTo, ["Vec2"]);
  const holder = definitionSection("Holder", defs.Holder, ctx);
  assert.match(holder.text, /\[`Animated`\]\(#animated\)`<number>`/);
  assert.deepEqual(holder.refersTo, ["Animated"]);
});

test("a field takes its text from description then title then a branch", () => {
  const defs = {
    Fit: {
      type: "string",
      description: "How a picture fills its area. Default contain.",
    },
  };
  const node = objectOf({
    a: { type: "number", description: "Described.", title: "Titled" },
    b: { type: "number", title: "Titled" },
    c: {
      anyOf: [
        { type: "number", title: "First branch" },
        { type: "string", title: "Second" },
      ],
    },
    d: { $ref: "#/$defs/Fit" },
    e: { anyOf: [{ $ref: "#/$defs/Fit" }, { type: "null" }] },
    f: { type: "number" },
  });
  const rows = fieldRows(node, context(defs), "#").rows;
  assert.deepEqual(
    rows.map((row) => row.text),
    [
      "Described.",
      "Titled",
      "First branch",
      "How a picture fills its area.",
      "How a picture fills its area.",
      "",
    ],
  );
});

test("a named limit is followed by its number", () => {
  const limits = { MAX_CLIP_MASKS: 8 };
  assert.equal(
    withLimitNumbers("At most [`MAX_CLIP_MASKS`]; not `MAX_OTHER`.", limits),
    "At most `MAX_CLIP_MASKS` (8); not `MAX_OTHER`.",
  );
  const node = objectOf({
    masks: {
      type: "array",
      items: { type: "number", minimum: 0 },
      maxItems: 8,
      description: "At most `MAX_CLIP_MASKS`.",
    },
  });
  const [row] = fieldRows(node, context({}, { limits }), "#").rows;
  assert.equal(row.text, "At most `MAX_CLIP_MASKS` (8).");
  assert.deepEqual(row.limits, ["items <= 8", "each >= 0"]);
});

test("an unknown construct stops with its path", () => {
  const defs = {
    Clip: objectOf({
      inner: objectOf({ odd: { type: "number", multipleOf: 2 } }),
    }),
  };
  assert.throws(
    () => definitionSection("Clip", defs.Clip, context(defs)),
    /#\/\$defs\/Clip\/properties\/inner\/properties\/odd: unknown schema keyword `multipleOf`/,
  );
  assert.throws(
    () => typeExpression({ $ref: "#/$defs/Missing" }, context(defs), "#/x"),
    /#\/x: dangling reference/,
  );
  assert.throws(
    () =>
      definitionSection(
        "Clip",
        objectOf({ a: { type: "number", description: "caf\u00e9" } }),
        context(defs),
      ),
    /#\/\$defs\/Clip\/properties\/a: non-ASCII/,
  );
});

test("a pipe or a line break in text does not break the table", () => {
  const defs = {
    Mode: objectOf({
      m: {
        type: "string",
        pattern: "^(a|b)$",
        description:
          "Either a | b, wrapped\nover two lines.\n\nA second paragraph.",
      },
    }),
  };
  const { text } = definitionSection("Mode", defs.Mode, context(defs));
  const row = text.split("\n").find((line) => line.startsWith("| `m`"));
  assert.equal(
    row,
    "| `m` | `string` | optional | pattern `^(a\\|b)$` | Either a \\| b, wrapped over two lines.<br>A second paragraph. |",
  );
  assert.equal(row.replaceAll("\\|", "").split("|").length, 7);
});
