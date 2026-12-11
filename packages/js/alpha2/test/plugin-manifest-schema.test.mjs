import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import Ajv2020 from "ajv/dist/2020.js";

const repo = new URL("../../../../", import.meta.url);
const readJson = async (path) =>
  JSON.parse(await readFile(new URL(path, repo), "utf8"));

const schema = await readJson("schema/plugin-manifest.v1.json");
const corpus = await readJson("tests/cases/plugin-manifest-corpus.json");
// schemars `format` values (`uint32`, `uint64`) describe the Rust type and are not checked.
const ajv = new Ajv2020({ strict: true, validateFormats: false });
const validate = ajv.compile(schema);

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

test("parsePluginManifest reads every corpus manifest as the engine's loaders do", async () => {
  const { parsePluginManifest } = await import("../dist/plugins.js");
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
        code: error === "abi" ? "PLUGIN_ABI_UNSUPPORTED" : "PLUGIN_LOAD_FAILED",
      },
      name,
    );
  }
});

test("parsePluginManifest refuses text past the manifest limit and text that is not JSON", async () => {
  const { MAX_MANIFEST_BYTES, parsePluginManifest } =
    await import("../dist/plugins.js");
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
});

test("pluginProblem says why a manifest's plugin does not run with given capabilities", async () => {
  const { parsePluginManifest, pluginProblem } =
    await import("../dist/plugins.js");
  const read = (name) =>
    parsePluginManifest(
      JSON.stringify(corpus.find((entry) => entry.name === name).manifest),
    );
  const browser = {
    inputs: { video: ["source", "timeline"], audio: ["source"] },
    artifacts: ["wasm"],
    slots: false,
  };
  const complete = read("complete");
  assert.equal(pluginProblem(complete, browser), undefined);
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
});

test("resolveLazyResources merges schema defaults and evaluates when predicates like Rust", async () => {
  const { parsePluginManifest, resolveLazyResources } =
    await import("../dist/plugins.js");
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
});
