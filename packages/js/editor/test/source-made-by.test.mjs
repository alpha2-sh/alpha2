import test from "node:test";
import assert from "node:assert/strict";
import { createDocument, createEditor } from "../dist/index.js";

const HASH_A = "a".repeat(64);
const HASH_B = "b".repeat(64);
const HASH_C = "c".repeat(64);

const initialDocument = () =>
  createDocument({
    schema_version: 1,
    id: "p",
    name: "Derived Sources",
    settings: {
      width: 1920,
      height: 1080,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "original", kind: "video", locator: "asset://original.mp4" },
    ],
    timeline: { tracks: [] },
  });

const fullMadeBy = {
  processor: "alpha2.matte",
  version: 1,
  output: "matte",
  params: { quality: "balanced" },
  source_id: "original",
  range: { start: 0, end: 120000 },
  input_fingerprint: {
    content_sha256: HASH_A,
    byte_length: 4096,
    duration_ticks: 120000,
  },
  plugin: {
    version: "0.11.0",
    artifact_sha256: HASH_A,
    manifest_sha256: HASH_B,
    supplied: [{ name: "model/matte.onnx", sha256: HASH_C, bytes: 128 }],
  },
};

test("asset.put preserves made_by on add and update, and undo restores it", () => {
  const editor = createEditor({ document: initialDocument() });
  const added = editor.dispatch({
    type: "asset.put",
    asset: { id: "matte", kind: "video", name: "Matte", contentRevision: 1 },
    source: {
      id: "matte",
      kind: "video",
      locator: "asset://matte.mp4",
      made_by: fullMadeBy,
    },
  });
  assert.equal(added.ok, true);
  assert.deepEqual(
    editor.document.project.sources.find((s) => s.id === "matte")?.made_by,
    fullMadeBy,
  );

  const updatedMadeBy = {
    processor: "alpha2.matte",
    version: 2,
    output: "matte",
    params: { quality: "fast" },
    source_id: "original",
    range: { start: 0, end: 240000 },
  };
  const updated = editor.dispatch({
    type: "asset.put",
    asset: { id: "matte", kind: "video", name: "Matte", contentRevision: 2 },
    source: {
      id: "matte",
      kind: "video",
      locator: "asset://matte-v2.mp4",
      made_by: updatedMadeBy,
    },
  });
  assert.equal(updated.ok, true);
  assert.deepEqual(
    editor.document.project.sources.find((s) => s.id === "matte")?.made_by,
    updatedMadeBy,
  );

  assert.equal(editor.undo(), true);
  assert.deepEqual(
    editor.document.project.sources.find((s) => s.id === "matte")?.made_by,
    fullMadeBy,
  );
  editor.dispose();
});

test("asset.remove on original source succeeds when a derived source records made_by.source_id", () => {
  const editor = createEditor({ document: initialDocument() });
  assert.equal(
    editor.dispatch({
      type: "asset.put",
      asset: { id: "matte", kind: "video", name: "Matte", contentRevision: 1 },
      source: {
        id: "matte",
        kind: "video",
        locator: "asset://matte.mp4",
        made_by: fullMadeBy,
      },
    }).ok,
    true,
  );

  const removed = editor.dispatch({ type: "asset.remove", id: "original" });
  assert.equal(removed.ok, true);
  assert.equal(
    editor.document.project.sources.some((s) => s.id === "original"),
    false,
  );
  assert.equal(
    editor.document.project.sources.find((s) => s.id === "matte")?.made_by
      ?.source_id,
    "original",
  );
  editor.dispose();
});

test("asset.put refuses invalid made_by and made_by on generated sources", () => {
  const editor = createEditor({ document: initialDocument() });
  const badVersion = editor.dispatch({
    type: "asset.put",
    asset: { id: "bad", kind: "audio", name: "Bad", contentRevision: 1 },
    source: {
      id: "bad",
      kind: "audio",
      locator: "asset://bad.wav",
      made_by: { processor: "alpha2.denoise", version: 0 },
    },
  });
  assert.equal(badVersion.ok, false);

  const onGenerated = editor.dispatch({
    type: "asset.put",
    asset: { id: "gen", kind: "generated", name: "Gen", contentRevision: 1 },
    source: {
      id: "gen",
      kind: "generated",
      generator: { type: "fill", paint: "#ff0000" },
      made_by: { processor: "alpha2.matte", version: 1 },
    },
  });
  assert.equal(onGenerated.ok, false);
  editor.dispose();
});
