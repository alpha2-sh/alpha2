import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  bindTemplate,
  builtinTemplates,
  compileCompose,
  composeRequirements,
  diagnoseSpec,
  lintTemplate,
  templateDataSchema,
} from "../dist/compose.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_compose_bg.wasm"));
// Skipped before `npm run build`; ALPHA2_REQUIRE=wasm makes that a failure.
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

async function binding() {
  const glue = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_compose.js")).href
  );
  glue.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_compose_bg.wasm")),
  });
  return glue;
}

const template = {
  template: { id: "acme/card", version: 1, kind: "video", title: "Card" },
  params: [
    { name: "title", type: "text", max_chars: 12 },
    { name: "photo", type: "media", accept: ["image"] },
  ],
  canvas: "square",
  duration: 2,
  body: {
    type: "box",
    flex_direction: "column",
    padding: "40px",
    background: { $theme: "surface" },
    children: [
      { type: "shape", shapes: [{ shape: "rect", corner_radius: 0.1 }] },
      { type: "text", text: "{{title}}", style: "title" },
    ],
  },
  overlays: [
    {
      type: "alpha2/circle-reveal",
      with: { content: { type: "media", path: { $param: "photo" } } },
    },
  ],
};

test(
  "a template binds, lints and compiles in the browser module",
  { skip },
  async () => {
    const wasm = await binding();
    const spec = bindTemplate(wasm, template, {
      title: "Hello",
      photo: "a.png",
    });
    assert.equal(spec.body.children[1].text, "Hello");
    assert.deepEqual(
      lintTemplate(wasm, template, { title: "Hello", photo: "a.png" }),
      [],
    );
    const schema = templateDataSchema(wasm, template);
    assert.equal(schema.properties.title.maxLength, 12);
    assert.deepEqual(composeRequirements(wasm, spec).media, [
      { path: "a.png", kind: "image" },
    ]);
    const compiled = compileCompose(wasm, spec, {
      facts: { media: { "a.png": { width: 400, height: 300 } } },
    });
    assert.equal(compiled.project.schema_version, 1);
    assert.equal(compiled.assets[Object.keys(compiled.assets)[0]], "a.png");
    assert.ok(builtinTemplates(wasm).length >= 2);
  },
);

test("template nodes in the data expand", { skip }, async () => {
  const wasm = await binding();
  const card = {
    template: { id: "acme/card", version: 1, kind: "node" },
    params: [{ name: "label", type: "text" }],
    node: { type: "text", text: "{{label}}" },
  };
  const framed = {
    template: { id: "acme/framed", version: 1 },
    params: [{ name: "content", type: "node" }],
    body: { type: "stack", children: [{ $param: "content" }] },
  };
  const content = { type: "acme/card", with: { label: "hi" } };
  const spec = bindTemplate(wasm, framed, { content }, { templates: [card] });
  assert.deepEqual(spec.body.children[0], {
    type: "stack",
    children: [{ type: "text", text: "hi" }],
  });
});

test("compose errors name where the spec or data fails", { skip }, async () => {
  const wasm = await binding();
  const isComposeAlpha2Error = (error, path, problemPattern) =>
    error instanceof Error &&
    error.name === "Alpha2Error" &&
    error.code === "INVALID_INPUT" &&
    error.fatal === false &&
    error.path === path &&
    typeof error.problem === "string" &&
    (problemPattern === undefined || problemPattern.test(error.problem));
  assert.throws(
    () =>
      bindTemplate(wasm, template, { title: "x".repeat(13), photo: "a.png" }),
    (error) => isComposeAlpha2Error(error, "data.title", /at most 12/),
  );
  assert.throws(
    () => compileCompose(wasm, { body: { type: "nope" } }),
    (error) => isComposeAlpha2Error(error, "spec.body.type"),
  );
  assert.throws(
    () => composeRequirements(wasm, { body: { type: "nope" } }),
    (error) => isComposeAlpha2Error(error, "spec.body.type"),
  );
  const misspelt = { name: "title", type: "text", max_char: 12 };
  assert.throws(
    () => bindTemplate(wasm, { ...template, params: [misspelt] }, {}),
    (error) => isComposeAlpha2Error(error, "template.params[0].max_char"),
  );
  assert.throws(
    () => templateDataSchema(wasm, { template: { id: "bad" } }),
    (error) => isComposeAlpha2Error(error, "template.template.id"),
  );
  assert.throws(
    () => diagnoseSpec(wasm, "{}", { unknownOption: true }),
    (error) => isComposeAlpha2Error(error, "options"),
  );
});

test(
  "the browser module compiles every pinned spec to the bytes native compiles",
  { skip },
  async () => {
    const wasm = await binding();
    const golden = JSON.parse(
      readFileSync(
        new URL(
          "../../../../crates/compose/tests/old-specs.golden.json",
          import.meta.url,
        ),
        "utf8",
      ),
    );
    const facts = JSON.stringify(golden.facts);
    for (const { spec, compiled } of golden.cases) {
      assert.equal(
        wasm.composeCompile(JSON.stringify(spec), facts, []),
        compiled,
        JSON.stringify(spec),
      );
    }
  },
);
