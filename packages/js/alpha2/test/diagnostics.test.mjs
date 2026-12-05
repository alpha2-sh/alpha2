import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  diagnoseSpec,
  diagnoseTemplate,
  lintTemplate,
} from "../dist/compose.js";
import { diagnoseProject } from "../dist/project.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged =
  existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")) &&
  existsSync(join(wasmDirectory, "alpha2_compose_bg.wasm"));
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

const cases = JSON.parse(
  readFileSync(
    new URL(
      "../../../../tests/cases/diagnose-surface-cases.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

async function load(name) {
  const glue = await import(
    pathToFileURL(join(wasmDirectory, `${name}.js`)).href
  );
  glue.initSync({
    module: readFileSync(join(wasmDirectory, `${name}_bg.wasm`)),
  });
  return glue;
}

test("each surface case answers the engine's report", { skip }, async () => {
  const engine = await load("alpha2_wasm");
  const compose = await load("alpha2_compose");
  for (const entry of cases) {
    const report =
      entry.document === "project"
        ? diagnoseProject(engine, entry.text, entry.options)
        : entry.document === "spec"
          ? diagnoseSpec(compose, entry.text, entry.options)
          : diagnoseTemplate(compose, entry.text, entry.options);
    assert.deepEqual(report, entry.report, entry.name);
  }
});

test(
  "a project object is written as JSON and keeps its paths",
  { skip },
  async () => {
    const engine = await load("alpha2_wasm");
    const shape = cases.find((entry) => entry.name.includes("shape"));
    const report = diagnoseProject(engine, JSON.parse(shape.text));
    assert.equal(report.valid, false);
    assert.deepEqual(
      report.diagnostics.map((diagnostic) => [
        diagnostic.code,
        diagnostic.path,
      ]),
      shape.report.diagnostics.map((diagnostic) => [
        diagnostic.code,
        diagnostic.path,
      ]),
    );
    assert.equal(report.text, undefined);
    assert.throws(
      () => diagnoseProject(engine, "{}", { fixes: true }),
      /options/,
    );
  },
);

test("certain fixes give back the fixed document", { skip }, async () => {
  const engine = await load("alpha2_wasm");
  const syntax = cases.find((entry) => entry.name.includes("syntax"));
  const report = diagnoseProject(engine, syntax.text, { fix: true });
  assert.equal(typeof report.fixed, "string");
  assert.ok(report.applied.length > 0);
  assert.equal(diagnoseProject(engine, report.fixed).valid, true);
});

test(
  "a spec's fonts, a template's data and lint answer diagnostics",
  { skip },
  async () => {
    const compose = await load("alpha2_compose");
    const spec = { duration: 1, body: { type: "color", color: "#336699" } };
    assert.deepEqual(
      diagnoseSpec(compose, spec, { fonts: [] }).diagnostics,
      [],
    );
    const template = {
      template: { id: "acme/card", params: { title: { type: "text" } } },
      spec: {
        duration: 1,
        body: { type: "text", text: { param: "title" } },
      },
    };
    const issues = lintTemplate(compose, template, { titel: "x" });
    assert.ok(issues.every((issue) => issue.code.startsWith("template.")));
    const report = diagnoseTemplate(compose, template, {
      data: { titel: "x" },
    });
    assert.equal(report.document, "template");
    assert.throws(
      () => diagnoseTemplate(compose, template, { facts: {} }),
      /options/,
    );
  },
);
