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
import {
  diagnose,
  diagnosePluginManifest,
  documentKind,
} from "../dist/diagnostics.js";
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
        : entry.document === "plugin_manifest"
          ? diagnosePluginManifest(engine, entry.text, entry.options)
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

test("documentKind classifies projects, templates, plugin manifests and specs", () => {
  assert.equal(documentKind({ schema_version: 1, timeline: {} }), "project");
  assert.equal(documentKind('{"schema_version": 1, "timeline": {'), "project");
  assert.equal(
    documentKind('```json\n{"template": {"id": "a/b"}, '),
    "template",
  );
  assert.equal(
    documentKind({ abi: "alpha2-plugin/1", artifacts: [] }),
    "plugin_manifest",
  );
  assert.equal(documentKind('{"abi": "alpha2-plugn/1", '), "plugin_manifest");
  assert.equal(documentKind({ duration: 1, body: {} }), "spec");
});

test(
  "plugin manifests are diagnosed directly and through unified diagnose dispatch",
  { skip },
  async () => {
    const engine = await load("alpha2_wasm");
    const compose = await load("alpha2_compose");
    const manifestCorpus = JSON.parse(
      readFileSync(
        new URL(
          "../../../../tests/cases/plugin-manifest-corpus.json",
          import.meta.url,
        ),
        "utf8",
      ),
    );
    const validManifest = manifestCorpus.find(
      (entry) => entry.valid === true,
    ).manifest;
    const valid = diagnosePluginManifest(engine, validManifest);
    assert.equal(valid.document, "plugin_manifest");
    assert.equal(valid.valid, true);
    assert.deepEqual(valid.diagnostics, []);

    const unsupported = diagnosePluginManifest(
      engine,
      { abi: "alpha2-plugin/2" },
      { text: true },
    );
    assert.equal(unsupported.document, "plugin_manifest");
    assert.equal(unsupported.valid, false);
    assert.equal(unsupported.diagnostics[0].code, "manifest.unsupported_abi");
    assert.match(unsupported.text, /^plugin_manifest: invalid/);

    const raw = JSON.stringify(validManifest);
    const fixed = diagnosePluginManifest(engine, `${raw.slice(0, -1)},}`, {
      fix: true,
    });
    assert.equal(fixed.valid, true);
    assert.deepEqual(JSON.parse(fixed.fixed), validManifest);

    assert.throws(
      () => diagnosePluginManifest(engine, "{}", { fixes: true }),
      (error) =>
        error instanceof Error &&
        error.name === "Alpha2Error" &&
        error.code === "INVALID_INPUT" &&
        error.fatal === false &&
        /options/.test(error.message),
    );

    const both = {
      diagnoseProject: engine.diagnoseProject,
      diagnosePluginManifest: engine.diagnosePluginManifest,
      composeDiagnose: compose.composeDiagnose,
    };
    assert.deepEqual(diagnose(both, validManifest), valid);
    assert.equal(
      diagnose(both, { duration: 1, body: { type: "color", color: "#336699" } })
        .document,
      "spec",
    );
    assert.equal(
      diagnose(both, "{}", { kind: "plugin_manifest" }).document,
      "plugin_manifest",
    );
    assert.throws(
      () => diagnose(compose, validManifest),
      /diagnosePluginManifest/,
    );
  },
);

test("documentKind calls a document with either project key a project", () => {
  assert.equal(
    documentKind({
      schema_version: 1,
      id: "p",
      name: "p",
      settings: {},
      sources: [],
      timline: {},
    }),
    "project",
  );
  assert.equal(
    documentKind('{"id": "p", "timeline": {"tracks": []}}'),
    "project",
  );
  assert.equal(documentKind('{"schema_version": 1, "timline": {'), "project");
});

test("documentKind keeps a broken plugin manifest naming timeline as a value", () => {
  assert.equal(
    documentKind(
      '{"abi": "alpha2-plugin/2", "reads": {"from": ["source", "timeline"]',
    ),
    "plugin_manifest",
  );
  assert.equal(documentKind('{"duration": 1, "body": {'), "spec");
});

test(
  "unified diagnose still refuses an option no kind takes",
  { skip },
  async () => {
    const engine = await load("alpha2_wasm");
    const compose = await load("alpha2_compose");
    const both = {
      diagnoseProject: engine.diagnoseProject,
      diagnosePluginManifest: engine.diagnosePluginManifest,
      composeDiagnose: compose.composeDiagnose,
    };
    const shape = cases.find((entry) => entry.name.includes("shape"));
    for (const document of [
      shape.text,
      { abi: "alpha2-plugin/2" },
      {
        template: { id: "acme/card", params: {} },
        spec: { duration: 1, body: { type: "text", text: "x" } },
      },
      { duration: 1, body: { type: "text", text: "x" } },
    ])
      assert.throws(
        () => diagnose(both, document, { bogus: true }),
        (error) => error.code === "INVALID_INPUT",
      );
  },
);

test(
  "unified diagnose gives each kind only the options it takes",
  { skip },
  async () => {
    const engine = await load("alpha2_wasm");
    const compose = await load("alpha2_compose");
    const both = {
      diagnoseProject: engine.diagnoseProject,
      diagnosePluginManifest: engine.diagnosePluginManifest,
      composeDiagnose: compose.composeDiagnose,
    };
    const shape = cases.find((entry) => entry.name.includes("shape"));
    assert.deepEqual(
      diagnose(both, shape.text, { templates: [], theme: {}, limit: 100 }),
      diagnose(both, shape.text, { limit: 100 }),
    );
    const manifest = { abi: "alpha2-plugin/2" };
    assert.deepEqual(
      diagnose(both, manifest, { facts: {}, data: {} }),
      diagnose(both, manifest),
    );
    const template = {
      template: { id: "acme/card", params: { title: { type: "text" } } },
      spec: { duration: 1, body: { type: "text", text: { param: "title" } } },
    };
    assert.deepEqual(
      diagnose(both, template, { facts: {}, theme: {} }),
      diagnose(both, template),
    );
  },
);
