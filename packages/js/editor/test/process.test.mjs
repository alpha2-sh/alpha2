import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createEditor } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");

const range = { start: 0, end: 12000 };
const wav = () =>
  new File(
    [
      readFileSync(
        join(import.meta.dirname, "../../../../tests/corpus/audio-3.0.wav"),
      ),
    ],
    "voice.take1.wav",
    { type: "audio/wav" },
  );

const halved = {
  describe: () => ({
    id: "com.example.half",
    version: 3,
    input: {
      media: "audio",
      from: ["source", "timeline"],
      format: "f32",
      sample_rate: 48000,
      channels: "source",
      block_frames: 1024,
    },
    params_schema: { type: "object" },
    outputs: [
      {
        name: "quiet",
        kind: "audio",
        format: "f32",
        sample_rate: 48000,
        channels: "source",
      },
    ],
  }),
  audio(block, out) {
    out.audioBlock(
      "quiet",
      block.startSample,
      block.frames,
      block.rate,
      block.channels,
      block.samples.map((sample) => sample / 2),
    );
  },
};

async function openBridge(t, options = {}) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false, ...options });
  t.after(async () => {
    await bridge.dispose();
    editor.dispose();
  });
  return { editor, bridge };
}

const madeByOf = (editor, id) =>
  editor.document.project.sources.find((source) => source.id === id).made_by;

test(
  "a processor's file is imported as a source that says what made it",
  { skip },
  async (t) => {
    const { editor, bridge } = await openBridge(t);
    const { assetIds } = await bridge.importFiles([wav()]);
    const [source_id] = assetIds;
    const { outputs } = await bridge.process(
      { params: { by: 2 }, input: { from: "source", source_id, range } },
      { processor: halved },
    );
    const { file, madeBy, frames, kind } = outputs.quiet;
    assert.equal(kind, "audio");
    assert.equal(frames, 4800);
    assert.equal(file.name, "voice.take1-quiet.wav");
    assert.equal(file.type, "audio/wav");
    assert.equal("blob" in outputs.quiet, false);
    const { fingerprint } = editor.document.project.sources[0];
    assert.deepEqual(madeBy, {
      processor: "com.example.half",
      version: 3,
      output: "quiet",
      params: { by: 2 },
      source_id,
      range,
      input_fingerprint: fingerprint,
    });
    const made = await bridge.importFiles([wav(), file], {
      madeBy: [null, madeBy],
    });
    assert.equal(madeByOf(editor, made.assetIds[0]), undefined);
    assert.deepEqual(madeByOf(editor, made.assetIds[1]), madeBy);
  },
);

test(
  "a processor run is refused, cancelled and disposed as an extraction is",
  { skip },
  async (t) => {
    const { bridge } = await openBridge(t);
    const { assetIds } = await bridge.importFiles([wav()]);
    const [source_id] = assetIds;
    const run = { input: { from: "source", source_id, range } };
    await assert.rejects(bridge.process(run, {}), {
      code: "invalid_command",
      operation: "process",
    });
    await assert.rejects(
      bridge.process(
        { input: { ...run.input, source_id: "gone" } },
        { processor: halved },
      ),
      { code: "missing_asset", operation: "process" },
    );
    const controller = new AbortController();
    const aborting = {
      ...halved,
      audio: () => controller.abort(),
    };
    await assert.rejects(
      bridge.process(run, { processor: aborting, signal: controller.signal }),
      { code: "cancelled", operation: "process" },
    );
    const stopped = bridge.process(run, { processor: halved });
    await bridge.dispose();
    await assert.rejects(stopped, { code: "cancelled" });
    await assert.rejects(bridge.process(run, { processor: halved }), {
      code: "disposed",
    });
  },
);

test(
  "importFiles takes one valid madeBy per file, which a relink replaces",
  { skip },
  async (t) => {
    const { editor, bridge } = await openBridge(t);
    const madeBy = (version) => ({ processor: "com.example.half", version });
    const { document } = editor;
    for (const [entries, said] of [
      [[], /0 entries for 1 files/],
      [[madeBy(1), madeBy(1)], /2 entries for 1 files/],
      [[madeBy(0)], /madeBy\[0\]/],
      [["com.example.half"], /madeBy\[0\]/],
    ])
      await assert.rejects(bridge.importFiles([wav()], { madeBy: entries }), {
        code: "invalid_command",
        message: said,
      });
    assert.equal(editor.document, document);

    const { assetIds } = await bridge.importFiles([wav()], {
      madeBy: [madeBy(1)],
    });
    const [id] = assetIds;
    await bridge.relink(id, wav());
    assert.deepEqual(madeByOf(editor, id), madeBy(1));
    await bridge.importFiles([wav()], { relinkId: id, madeBy: [madeBy(2)] });
    assert.deepEqual(madeByOf(editor, id), madeBy(2));
  },
);

test("a file that becomes no source takes no madeBy", { skip }, async (t) => {
  let released = 0;
  const { editor, bridge } = await openBridge(t, {
    mediaAdapter: {
      async stage(file) {
        return {
          runtime: { id: "look", kind: "lut3d", name: file.name, file },
          description: { id: "look", kind: "lut3d", name: file.name },
          dispose: () => (released += 1),
        };
      },
    },
  });
  const { document } = editor;
  await assert.rejects(
    bridge.importFiles([new File(["cube"], "look.cube")], {
      madeBy: [{ processor: "com.example.half", version: 1 }],
    }),
    { code: "invalid_command" },
  );
  assert.equal(editor.document, document);
  assert.equal(released, 1);
  assert.equal(bridge.resourceCount, 0);
});
