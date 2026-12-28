import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import Ajv2020 from "ajv/dist/2020.js";

import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const repo = new URL("../../../../", import.meta.url);
const readJson = async (path) =>
  JSON.parse(await readFile(new URL(path, repo), "utf8"));

const schema = await readJson("schema/plugin-manifest.v1.json");
const corpus = await readJson("tests/cases/plugin-manifest-corpus.json");
// schemars `format` values (`uint32`, `uint64`) describe the Rust type and are not checked.
const ajv = new Ajv2020({ strict: true, validateFormats: false });
const validate = ajv.compile(schema);

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

let loaded;
async function binding() {
  if (loaded !== undefined) return loaded;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  loaded = wasm;
  return wasm;
}

async function reader() {
  const { parsePluginManifest } = await import("../dist/plugins.js");
  const wasm = await binding();
  return (text) => parsePluginManifest(wasm, text);
}

test("the manifest schema accepts every valid corpus manifest", () => {
  for (const { name, manifest } of corpus.filter((entry) => entry.valid))
    assert.ok(
      validate(manifest),
      `${name}: ${ajv.errorsText(validate.errors)}`,
    );
});

test("the manifest schema rejects missing hashes, unknown ABIs and the other shape errors", () => {
  const rejected = corpus.filter((entry) => entry.rejected_by_schema);
  assert.ok(rejected.some((entry) => entry.name === "missing-artifact-hash"));
  assert.ok(rejected.some((entry) => entry.name === "unknown-abi"));
  for (const { name, manifest } of rejected)
    assert.equal(validate(manifest), false, name);
});

test(
  "parsePluginManifest reads every corpus manifest as the engine's loaders do",
  { skip },
  async () => {
    const parsePluginManifest = await reader();
    for (const { name, valid, error, manifest } of corpus) {
      const text = JSON.stringify(manifest);
      if (valid) {
        assert.deepEqual(parsePluginManifest(text), manifest, name);
        continue;
      }
      assert.throws(
        () => parsePluginManifest(text),
        {
          name: "PluginError",
          code:
            error === "abi" ? "PLUGIN_ABI_UNSUPPORTED" : "PLUGIN_LOAD_FAILED",
        },
        name,
      );
    }
  },
);

test(
  "parsePluginManifest refuses text past the manifest limit and text that is not JSON",
  { skip },
  async () => {
    const { MAX_MANIFEST_BYTES } = await import("../dist/plugins.js");
    const parsePluginManifest = await reader();
    const complete = corpus.find((entry) => entry.name === "complete").manifest;
    const padded = JSON.stringify(complete).replace(
      "{",
      `{"x":"${"\u00e9".repeat(MAX_MANIFEST_BYTES / 2)}",`,
    );
    assert.throws(() => parsePluginManifest(padded), {
      code: "PLUGIN_LOAD_FAILED",
      message: /longer than 1048576 bytes/,
    });
    assert.throws(() => parsePluginManifest("{"), {
      code: "PLUGIN_LOAD_FAILED",
    });
  },
);

test(
  "pluginProblem says why a manifest's plugin does not run with given capabilities",
  { skip },
  async () => {
    const { pluginProblem } = await import("../dist/plugins.js");
    const parsePluginManifest = await reader();
    const read = (name) =>
      parsePluginManifest(
        JSON.stringify(corpus.find((entry) => entry.name === name).manifest),
      );
    const browser = {
      kinds: ["extractor"],
      inputs: { video: ["source", "timeline"], audio: ["source"] },
      artifacts: ["wasm"],
      slots: false,
    };
    const complete = read("complete");
    assert.equal(pluginProblem(complete, browser), undefined);
    const processor = { ...complete, kind: "processor", artifacts: [] };
    assert.equal(pluginProblem(processor, browser)?.reason, "kind");
    assert.equal(
      pluginProblem(
        { ...complete, kind: "processor" },
        { ...browser, kinds: ["extractor", "processor"] },
      ),
      undefined,
    );
    const nativeOnly = {
      ...complete,
      artifacts: complete.artifacts.filter((entry) => entry.type !== "wasm"),
    };
    assert.equal(pluginProblem(nativeOnly, browser)?.reason, "artifact");
    assert.equal(
      pluginProblem(nativeOnly, { ...browser, artifacts: ["wasm", "native"] }),
      undefined,
    );
    const slots = read("supplied-slots");
    assert.equal(pluginProblem(slots, browser)?.reason, "slots");
    assert.equal(pluginProblem(slots, { ...browser, slots: true }), undefined);
    const timelineAudio = {
      ...complete,
      descriptor: {
        ...complete.descriptor,
        input: { ...complete.descriptor.input, from: ["timeline"] },
      },
    };
    assert.equal(pluginProblem(timelineAudio, browser)?.reason, "input");
  },
);

test(
  "resolveLazyResources merges schema defaults and evaluates when predicates like Rust",
  { skip },
  async () => {
    const { resolveLazyResources } = await import("../dist/plugins.js");
    const parsePluginManifest = await reader();
    const hash = "0".repeat(64);
    const manifest = parsePluginManifest(
      JSON.stringify({
        id: "com.example.multi",
        version: "1.0.0",
        abi: "alpha2-plugin/1",
        kind: "processor",
        artifacts: [
          {
            target: "wasm32",
            type: "wasm",
            url: "p.wasm",
            sha256: hash,
            bytes: 4,
          },
        ],
        resources: [
          {
            name: "eager.bin",
            url: "resources/eager.bin",
            sha256: hash,
            bytes: 4,
          },
          {
            name: "always-lazy.bin",
            url: "resources/always-lazy.bin",
            sha256: hash,
            bytes: 4,
            lazy: true,
          },
          {
            name: "high.onnx",
            url: "resources/high.onnx",
            sha256: hash,
            bytes: 4,
            lazy: true,
            when: { quality: ["high"], passes: [1, 2], fast: [false] },
          },
          {
            name: "square.tflite",
            url: "resources/square.tflite",
            sha256: hash,
            bytes: 4,
            lazy: true,
            when: { quality: ["auto", "balanced"], scale: [0.5] },
          },
          {
            name: "optional.bin",
            url: "resources/optional.bin",
            sha256: hash,
            bytes: 4,
            lazy: true,
            when: { extra: ["yes"] },
          },
          { name: "weights", supplied: { shape: "file", required: false } },
        ],
        descriptor: {
          id: "com.example.multi",
          version: 1,
          input: {
            media: "video",
            from: ["source"],
            format: "rgba8",
            max_size: 512,
          },
          params_schema: {
            type: "object",
            properties: {
              quality: { type: "string", default: "high" },
              passes: { type: "integer", default: 2 },
              fast: { type: "boolean", default: false },
              scale: { type: "number", default: 0.5 },
              extra: { type: "string" },
            },
          },
          outputs: [{ name: "matte", kind: "video_matte", format: "luma8" }],
        },
      }),
    );
    const names = (params) =>
      resolveLazyResources(manifest, params).map((resource) => resource.name);

    assert.deepEqual(names({}), ["always-lazy.bin", "high.onnx"]);
    assert.deepEqual(names({ quality: "fast" }), ["always-lazy.bin"]);
    assert.deepEqual(names({ quality: "balanced" }), [
      "always-lazy.bin",
      "square.tflite",
    ]);
    assert.deepEqual(names({ quality: "high", passes: 1.0, extra: "yes" }), [
      "always-lazy.bin",
      "high.onnx",
      "optional.bin",
    ]);
    assert.deepEqual(names({ quality: null }), ["always-lazy.bin"]);
    assert.deepEqual(names({ fast: true }), ["always-lazy.bin"]);
  },
);

test(
  "parsePluginManifest refuses a query or fragment in a relative path, as the engine does",
  { skip },
  async () => {
    const parsePluginManifest = await reader();
    const complete = corpus.find((entry) => entry.name === "complete").manifest;
    for (const url of ["silence.wasm?v=1", "silence.wasm#frag"]) {
      const manifest = structuredClone(complete);
      manifest.artifacts[0].url = url;
      assert.throws(
        () => parsePluginManifest(JSON.stringify(manifest)),
        { name: "PluginError", code: "PLUGIN_LOAD_FAILED" },
        url,
      );
    }
    for (const url of [
      "silence.wasm",
      "https://cdn.example.com/silence.wasm?v=1",
    ]) {
      const manifest = structuredClone(complete);
      manifest.artifacts[0].url = url;
      assert.equal(
        parsePluginManifest(JSON.stringify(manifest)).artifacts[0].url,
        url,
      );
    }
  },
);

test(
  "parsePluginManifest refuses an integer field written as a float, as the engine does",
  { skip },
  async () => {
    const parsePluginManifest = await reader();
    const complete = JSON.stringify(
      corpus.find((entry) => entry.name === "complete").manifest,
    );
    for (const written of ["4.0", "4e0"]) {
      const text = complete.replace('"bytes":4', `"bytes":${written}`);
      assert.notEqual(text, complete);
      assert.throws(
        () => parsePluginManifest(text),
        { name: "PluginError", code: "PLUGIN_LOAD_FAILED" },
        written,
      );
    }
  },
);

test(
  "parsePluginManifest gives the engine's message and keeps the binding error as the cause",
  { skip },
  async () => {
    const parsePluginManifest = await reader();
    const complete = corpus.find((entry) => entry.name === "complete").manifest;
    assert.throws(
      () =>
        parsePluginManifest(
          JSON.stringify({ ...complete, abi: "alpha2-plugin/9" }),
        ),
      (error) =>
        error.name === "PluginError" &&
        error.code === "PLUGIN_ABI_UNSUPPORTED" &&
        error.message ===
          "the plugin needs ABI alpha2-plugin/9; this build implements alpha2-plugin/1" &&
        error.cause?.name === "Alpha2Error",
    );
    assert.throws(
      () => parsePluginManifest(JSON.stringify({ ...complete, version: "1" })),
      {
        name: "PluginError",
        code: "PLUGIN_LOAD_FAILED",
        message: "invalid plugin manifest: version 1 is not a semantic version",
      },
    );
  },
);

test(
  "the exported manifest limits are the engine's: accepted at each, refused one past it",
  { skip },
  async () => {
    const limits = await import("../dist/plugins.js");
    const parsePluginManifest = await reader();
    const complete = corpus.find((entry) => entry.name === "complete").manifest;
    const hash = "0".repeat(64);
    const pinned = (name, bytes = 1) => ({
      name,
      url: name,
      sha256: hash,
      bytes,
    });
    const slot = (name, supplied = {}) => ({
      name,
      supplied: { shape: "file", ...supplied },
    });
    const range = (count) => [...Array(count).keys()];
    const withOutput = (fields) => (manifest) => {
      Object.assign(manifest.descriptor.outputs[0], fields);
    };
    const withAbout = (fields) => (manifest) => {
      manifest.about = { name: "Silence", ...fields };
    };
    const withLazy = (when, properties) => (manifest) => {
      manifest.resources = [{ ...pinned("lazy.bin"), lazy: true, when }];
      manifest.descriptor.params_schema = { type: "object", properties };
    };
    const cases = {
      MAX_PLUGIN_ARTIFACTS: (count) => (manifest) => {
        manifest.artifacts = range(count).map((index) => ({
          ...complete.artifacts[index === 0 ? 0 : 1],
          target: index === 0 ? "wasm32" : `target-${index}`,
        }));
      },
      MAX_PLUGIN_RESOURCES: (count) => (manifest) => {
        manifest.resources = range(count).map((index) => pinned(`r${index}`));
      },
      MAX_PLUGIN_SLOTS: (count) => (manifest) => {
        manifest.resources = range(count).map((index) => slot(`s${index}`));
      },
      MAX_PLUGIN_ARTIFACT_BYTES: (bytes) => (manifest) => {
        manifest.artifacts[0].bytes = bytes;
      },
      MAX_PLUGIN_RESOURCE_BYTES: (bytes) => (manifest) => {
        manifest.resources = [pinned("big.bin", bytes)];
      },
      MAX_PLUGIN_RESOURCES_TOTAL_BYTES: (bytes) => (manifest) => {
        const most = limits.MAX_PLUGIN_RESOURCE_BYTES;
        manifest.resources = range(Math.ceil(bytes / most)).map((index) =>
          pinned(`part${index}`, Math.min(most, bytes - index * most)),
        );
      },
      MAX_SLOT_NAME_BYTES: (length) => (manifest) => {
        manifest.resources = [slot("s".repeat(length))];
      },
      MAX_SLOT_ACCEPT: (count) => (manifest) => {
        manifest.resources = [
          slot("model", { accept: range(count).map((index) => `.x${index}`) }),
        ];
      },
      MAX_SLOT_ACCEPT_BYTES: (length) => (manifest) => {
        manifest.resources = [slot("model", { accept: [".".repeat(length)] })];
      },
      MAX_ABOUT_NAME_CHARS: (length) =>
        withAbout({ name: "\u00e9".repeat(length) }),
      MAX_ABOUT_SUMMARY_CHARS: (length) =>
        withAbout({ summary: "\u00e9".repeat(length) }),
      MAX_ABOUT_AUTHOR_CHARS: (length) =>
        withAbout({ author: "\u00e9".repeat(length) }),
      MAX_ABOUT_HOMEPAGE_CHARS: (length) =>
        withAbout({
          homepage: `https://${"a".repeat(length - "https://".length)}`,
        }),
      MAX_ABOUT_LICENSE_CHARS: (length) =>
        withAbout({ license: "M".repeat(length) }),
      MAX_OUTPUT_LABEL_CHARS: (length) =>
        withOutput({ label: "\u00e9".repeat(length) }),
      MAX_OUTPUT_DESCRIPTION_CHARS: (length) =>
        withOutput({ description: "\u00e9".repeat(length) }),
      MAX_EXTRACTOR_OUTPUTS: (count) => (manifest) => {
        manifest.descriptor.outputs = range(count).map((index) => ({
          name: `o${index}`,
          kind: "intervals",
        }));
      },
      MAX_RESOURCE_WHEN_KEYS: (count) =>
        withLazy(
          Object.fromEntries(range(count).map((index) => [`k${index}`, [1]])),
          Object.fromEntries(
            range(count).map((index) => [`k${index}`, { type: "number" }]),
          ),
        ),
      MAX_RESOURCE_WHEN_VALUES: (count) =>
        withLazy({ k: range(count) }, { k: { type: "number" } }),
    };
    const exported = Object.keys(limits).filter(
      (name) => name.startsWith("MAX_") && name !== "MAX_SLOT_DEPTH",
    );
    assert.deepEqual(
      exported.toSorted(),
      [...Object.keys(cases), "MAX_MANIFEST_BYTES"].toSorted(),
    );
    for (const [name, edit] of Object.entries(cases)) {
      const read = (value) => {
        const manifest = structuredClone(complete);
        edit(value)(manifest);
        return parsePluginManifest(JSON.stringify(manifest));
      };
      assert.doesNotThrow(() => read(limits[name]), name);
      assert.throws(
        () => read(limits[name] + 1),
        { name: "PluginError", code: "PLUGIN_LOAD_FAILED" },
        name,
      );
    }
    const text = JSON.stringify(complete);
    const padded = (bytes) => text.padEnd(bytes, " ");
    assert.doesNotThrow(() =>
      parsePluginManifest(padded(limits.MAX_MANIFEST_BYTES)),
    );
    assert.throws(
      () => parsePluginManifest(padded(limits.MAX_MANIFEST_BYTES + 1)),
      {
        name: "PluginError",
        code: "PLUGIN_LOAD_FAILED",
        message: /longer than 1048576 bytes/,
      },
    );
  },
);
