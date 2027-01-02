// The editor's browser runtime running engine edits and extractions on the page.

import { BARS, EDITOR_HOST, FRAME_COUNT } from "./bars.mjs";

const prelude = `
const { createDocument, createEditor } = await import("/packages/js/editor/dist/index.js");
const { createBrowserBridge } = await import("/packages/js/editor/dist/browser/index.js");
const extractWorker = "/worker-modules/packages/js/editor/dist/browser/extract-worker-entry.js";
let workerMessages = 0;
const runtimeAssets = {
  wasmUrl: "/packages/js/alpha2/wasm/alpha2_wasm_bg.wasm",
  extractWorkerFactory: () => {
    const worker = new Worker(extractWorker, { type: "module" });
    worker.addEventListener("message", () => (workerMessages += 1));
    return worker;
  },
};
const table = await (await fetch("/tests/cases/surface-conformance.json")).json();
const sha256 = async (bytes) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))]
  .map((byte) => byte.toString(16).padStart(2, "0")).join("");
const codeOf = (promise) => promise.then(() => "resolved", (error) => error?.code ?? String(error));
const { ALL_FORMATS, BlobSource, Input } = await import("mediabunny");
const importVideo = async (
  bridge, bytes,
  /** @type {any} */ file = new File([bytes], "clip.mp4", { type: "video/mp4" }),
  /** @type {any} */ options = undefined,
) => {
  const input = new Input({ source: new BlobSource(bytes), formats: ALL_FORMATS });
  let codec = "no video track";
  let decodes = false;
  try {
    const track = await input.getPrimaryVideoTrack();
    codec = (await track?.getCodecParameterString()) ?? codec;
    const config = (await track?.canDecode()) ? await track.getDecoderConfig() : null;
    decodes = config !== null && (await VideoDecoder.isConfigSupported({
      ...config, hardwareAcceleration: "prefer-software",
    })).supported === true;
  } finally {
    input.dispose();
  }
  try {
    const { assetIds } = await bridge.importFiles([file], options);
    return assetIds[0];
  } catch (error) {
    if (!decodes && error?.cause?.code === "DECODE_UNAVAILABLE")
      skip("webcodecs-video", "this browser does not decode the case's source: " + codec);
    throw error;
  }
};
/** @returns {Promise<{ container?: "webm" }>} */
const exportFormat = async (bridge) => ((await bridge.videoEncoders()).avc ? {} : { container: "webm" });
`;

// A plugin run through bridge.extract and applyExtraction gives the pinned data, loaded by the
// bridge, through the app's fetch or loaded once by the app for several runs, in the extraction
// worker; a cancelled run and a run whose source goes away meanwhile leave the document alone.
export function pluginEditorExtract() {
  return `${prelude}
await skipConvertedPlanes();
const { dataHash } = await import("/scripts/lib/surface-conformance.mjs");
const fixture = table.extract.find((c) => c.name === "plugin-digest-source-h264-bt709-copy");
const manifest = "/plugins/target/browser-fixtures/fixtures/digest/manifest.json";
const plugin = { manifest, sha256: await sha256(await (await fetch(manifest)).arrayBuffer()) };
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const bytes = await (await fetch("/" + fixture.assets.v)).blob();
const id = await importVideo(bridge, bytes);
const run = { ...fixture.request, input: { ...fixture.request.input, source_id: id } };

const removing = bridge.extract(run, { plugin });
const removed = editor.dispatch({ type: "asset.remove", id });
const late = await removing;
const refused = removed.ok === true
  ? /** @type {{ error?: { code: string } }} */ (editor.applyExtraction(late.result)).error?.code
  : removed.error.code;
editor.undo();

const { result, read } = await bridge.extract(run, { plugin });
const applied = editor.applyExtraction(result, { read });
const found = applied.ok === true ? await dataHash(editor.document.project.data) : applied.error.code;
const set = editor.document.project.data?.[0];
const madeFrom = set?.made_from?.content_sha256 === editor.document.assets[id].fingerprint?.content_sha256;

const { loadPlugin } = await import("alpha2/plugins");
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const loaded = await loadPlugin(wasm, manifest, plugin.sha256);
const shared = await Promise.all([1, 2].map(async () =>
  dataHash((await bridge.extract(run, { plugin: loaded })).result.dataSets)));
const fetched = [];
const phases = new Set();
const fetching = await bridge.extract(run, {
  plugin: { ...plugin, fetch: (url, init) => (fetched.push(String(url)), fetch(url, init)) },
  onProgress: (progress) => phases.add(progress.phase),
});
const viaFetch = await dataHash(fetching.result.dataSets);
const sharedOk = shared.every((hash) => hash === found) && viaFetch === found
  && fetched.length >= 2 && phases.has("load") && phases.has("extract") && workerMessages > 0;

const before = editor.document;
const controller = new AbortController();
const cancelling = bridge.extract(run, { plugin, signal: controller.signal });
controller.abort();
const cancelled = await codeOf(cancelling);

const untouched = editor.document === before;
await bridge.dispose();

const dying = createBrowserBridge({ editor, audio: false, runtimeAssets: { ...runtimeAssets, extractWorkerFactory: () => {
  const worker = runtimeAssets.extractWorkerFactory();
  worker.addEventListener("message", () => worker.terminate(), { once: true });
  return worker;
} } });
await dying.relink(id, new File([bytes], "clip.mp4", { type: "video/mp4" }));
const died = await Promise.race([
  dying.extract(run, { plugin }).then(() => "resolved", (error) => error.message),
  new Promise((resolve) => setTimeout(() => resolve("waits"), 20000)),
]);
await dying.dispose();
report({
  ok: refused === "missing_asset" && found === fixture.sha256 && madeFrom && sharedOk
    && cancelled === "cancelled" && untouched && /plugin worker failed/.test(died),
  refused, found, madeFrom, shared, viaFetch, fetched, phases: [...phases], workerMessages, cancelled, died,
});
`;
}

export function pluginEditorProcess() {
  return `${prelude}
const { loadPlugin } = await import("alpha2/plugins");
const { runProcessor } = await import("alpha2/process");
const { validateProject } = await import("alpha2/project");
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const fixture = async (name) => {
  const manifest = "/plugins/target/browser-fixtures/fixtures/" + name + "/manifest.json";
  return { manifest, sha256: await sha256(await (await fetch(manifest)).arrayBuffer()) };
};
const [matteBox, audioGain] = await Promise.all(["matte-box", "audio-gain"].map(fixture));
const editor = createEditor({ document: createDocument({
  schema_version: 1, id: "p", name: "P",
  settings: { width: 320, height: 180, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [], timeline: { tracks: ["m", "v", "a"].map((id) =>
    ({ id, name: id, kind: id === "a" ? "audio" : "video", clips: [] })) },
}) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const id = await importVideo(bridge, await decodableVideo("h264-bt709-copy.mp4", "vp9-128.webm"));
const speech = new File([await (await fetch("/tests/corpus/audio-3.0.wav")).blob()], "voice.wav", { type: "audio/wav" });
const { assetIds: [voice] } = await bridge.importFiles([speech]);
const range = { start: 0, end: 40000 };
const spoken = { start: 0, end: 12000 };
const place = (trackId, clip) => {
  const placed = editor.dispatch({ type: "clip.insert", trackId, clip: { timeline_range: range, source_range: range, ...clip } });
  if (placed.ok === false) throw placed.error;
};
place("a", { id: "voice", source_id: voice, timeline_range: spoken, source_range: spoken });

const phases = new Set();
/** @type {import("/packages/js/alpha2/dist/extractor.js").ProcessRun} */
const video = { params: { width: 64, height: 64 }, input: { from: "source", source_id: id, range } };
const matte = await bridge.process(video, { plugin: matteBox, onProgress: ({ phase }) => phases.add(phase) }).catch((error) => {
  if (error?.code === "ENCODE_ERROR" && /no supported WebCodecs matte video encoder/i.test(error.message))
    skip("webcodecs-video", error.message);
  throw error;
});
const box = matte.outputs.matte;
if (box.kind !== "video_matte") throw new Error("a matte");
/** @type {import("/packages/js/alpha2/dist/extractor.js").ProcessRun} */
const sound = { params: { gain: 0.5 }, input: { from: "timeline", range: spoken } };
const before = workerMessages;
const { audio } = (await bridge.process(sound, { plugin: audioGain })).outputs;
const inWorker = before > 0 && workerMessages > before;

/** @type {import("/packages/js/alpha2/dist/extractor.js").ProcessRun} */
const ofSource = { params: { gain: 0.5 }, input: { from: "source", source_id: voice, range: spoken } };
const loaded = await loadPlugin(wasm, audioGain.manifest, audioGain.sha256);
const direct = await runProcessor({
  binding: wasm, audioBinding: wasm, project: editor.document.project, request: ofSource, media: { [voice]: speech },
}, loaded);
const viaBridge = (await bridge.process(ofSource, { plugin: loaded })).outputs.audio;
const sameBytes = direct.outputs.audio.sha256 === viaBridge.sha256
  && await sha256(await viaBridge.file.arrayBuffer()) === viaBridge.sha256;

const pageAudio = (await bridge.process(sound, { processor: loaded.processor() })).outputs.audio.sha256;

const wrongKind = await codeOf(bridge.process(sound, { plugin: await fixture("digest") }));
const neither = await codeOf(bridge.process(sound, {}));
const controller = new AbortController();
const cancelling = bridge.process(video, { plugin: matteBox, signal: controller.signal });
controller.abort();
const cancelled = await codeOf(cancelling);

const { assetIds: [matteId, audioId] } = await bridge.importFiles(
  [box.file, audio.file], { madeBy: [box.madeBy, audio.madeBy] });
place("m", { id: "box", source_id: matteId });
place("v", { id: "picture", source_id: id, matte: { mode: "luma", source: "box" } });
const { project } = editor.document;
const problems = validateProject(project);
const madeBy = [matteId, audioId].map((made) => project.sources.find((source) => source.id === made)?.made_by);
const original = project.sources.find((source) => source.id === id);
report({
  ok: box.width === 64 && box.frames > 1 && box.file.name === "clip-matte.mp4"
    && phases.has("load") && phases.has("process") && inWorker && sameBytes
    && pageAudio === audio.sha256 && audio.file.name === "timeline-audio.wav"
    && wrongKind === "PLUGIN_LOAD_FAILED" && neither === "invalid_command" && cancelled === "cancelled"
    && problems.length === 0
    && madeBy[0]?.processor === "alpha2.test.matte_box" && madeBy[0].source_id === id
    && madeBy[0].output === "matte" && madeBy[0].plugin?.manifest_sha256 === matteBox.sha256
    && JSON.stringify(madeBy[0].input_fingerprint) === JSON.stringify(original?.fingerprint)
    && madeBy[1]?.processor === "alpha2.test.audio_gain" && madeBy[1].source_id === undefined,
  frames: box.frames, codec: box.codec, phases: [...phases], inWorker, sameBytes, pageAudio, audio: audio.sha256,
  names: [box.file.name, audio.file.name], wrongKind, neither, cancelled, problems, madeBy,
});
await bridge.dispose();
`;
}

export function pluginEditorTimeline() {
  return `${prelude}
const { dataHash } = await import("/scripts/lib/surface-conformance.mjs");
const fixture = table.extract.find((c) => c.name === "plugin-digest-timeline-cpu");
const manifest = "/plugins/target/browser-fixtures/fixtures/digest/manifest.json";
const plugin = { manifest, sha256: await sha256(await (await fetch(manifest)).arrayBuffer()) };
const generated = createEditor({ document: createDocument(table.projects[fixture.project]) });
const drawing = createBrowserBridge({ editor: generated, runtimeAssets, audio: false });
const capabilities = drawing.pluginCapabilities();
const { result, read } = await drawing.extract(fixture.request, { plugin });
const found = await dataHash(result.dataSets);
const applied = generated.applyExtraction(result, { read }).ok;
await drawing.dispose();
const inWorker = workerMessages > 0;
const onPage = createBrowserBridge({ editor: generated, runtimeAssets: { wasmUrl: runtimeAssets.wasmUrl }, audio: false });
const pageFound = await dataHash((await onPage.extract(fixture.request, { plugin })).result.dataSets);
await onPage.dispose();

const editor = createEditor({ document: createDocument({
  schema_version: 1, id: "v", name: "V",
  settings: { width: 320, height: 180, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [], timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [] }] },
}) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const source = await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob();
const id = await importVideo(bridge, source);
editor.dispatch({ type: "clip.insert", trackId: "t", clip: { id: "c", source_id: id,
  timeline_range: { start: 0, end: 40000 }, source_range: { start: 0, end: 40000 } } });
const video = await bridge.extract(fixture.request, { plugin });
const set = /** @type {Extract<import("/packages/js/alpha2/dist/project.js").DataSet, { kind: "scalars" }>} */ (video.result.dataSets[0]);
const distinct = new Set(set.values.map(String)).size;
await bridge.dispose();
const fast = createBrowserBridge({ editor, runtimeAssets, audio: false, videoConversion: "browser" });
await fast.relink(id, new File([source], "clip.mp4", { type: "video/mp4" }));
const engineFrames = await dataHash(video.result.dataSets);
const fastFrames = await dataHash((await fast.extract(fixture.request, { plugin })).result.dataSets);
await fast.dispose();
report({
  ok: found === fixture.sha256 && pageFound === found && inWorker && applied
    && capabilities.inputs.video.includes("timeline")
    && capabilities.inputs.audio.includes("timeline")
    && set.times.length === 10 && distinct > 2 && set.anchor.type === "timeline"
    && fastFrames === engineFrames,
  found, pageFound, inWorker, applied, capabilities, times: set.times.length, distinct, engineFrames, fastFrames,
});
`;
}

export function pluginEditorTimelineAudio() {
  return `${prelude}
const { dataHash, digestValues } = await import("/scripts/lib/surface-conformance.mjs");
const mixed = table.extract.find((c) => c.name === "digest-timeline-audio");
const tapped = table.extract.find((c) => c.name === "digest-timeline-audio-tap");
const refusal = table.extract.find((c) => c.name === "timeline-audio-unknown-node");
const project = table.projects[mixed.project];
const editor = createEditor({ document: createDocument({
  ...project, sources: [],
  timeline: { tracks: project.timeline.tracks.map((track) => ({ ...track, clips: [] })) },
}) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const speech = await (await fetch("/" + mixed.assets.a)).blob();
const { assetIds: [id] } = await bridge.importFiles([new File([speech], "speech.wav", { type: "audio/wav" })]);
for (const track of project.timeline.tracks)
  for (const clip of track.clips) {
    const placed = editor.dispatch({ type: "clip.insert", trackId: track.id, clip: { ...clip, source_id: id } });
    if (placed.ok === false) throw placed.error;
  }
/** @type {import("/packages/js/alpha2/dist/extractor.js").Extractor} */
const digest = {
  describe: () => mixed.extractor.client,
  audio(block, out) {
    const { buffer, byteOffset, byteLength } = block.samples;
    out.sample("digest", block.start, digestValues(new Uint8Array(buffer, byteOffset, byteLength)));
  },
};
const found = {};
for (const fixture of [mixed, tapped])
  found[fixture.name] = await dataHash((await bridge.extract(fixture.request, { extractor: digest })).result.dataSets);
const unknown = await bridge.extract(refusal.request, { extractor: digest })
  .then(() => "resolved", (error) => error?.code + ": " + error?.message);

const { loadPlugin } = await import("alpha2/plugins");
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const manifest = "/plugins/target/browser-fixtures/first-party/beats/manifest.json";
const beats = await loadPlugin(wasm, manifest, await sha256(await (await fetch(manifest)).arrayBuffer()));
/** @type {import("/packages/js/alpha2/dist/extractor.js").ExtractRun} */
const beatsRun = { extractor: "alpha2.beats", version: 1,
  input: { from: "timeline", range: mixed.request.input.range },
  outputs: { beats: "beats", onsets: "onsets", envelope: "envelope" } };
const onPage = await dataHash((await bridge.extract(beatsRun, { extractor: beats.extractor() })).result.dataSets);
const before = workerMessages;
const { result, read } = await bridge.extract(beatsRun, { plugin: beats });
const inWorker = await dataHash(result.dataSets);
const envelope = result.dataSets.find((set) => set.kind === "scalars")?.times.length ?? 0;
const applied = editor.applyExtraction(result, { read }).ok;
const capabilities = bridge.pluginCapabilities();
await bridge.dispose();
report({
  ok: found[mixed.name] === mixed.sha256 && found[tapped.name] === tapped.sha256
    && unknown.startsWith("INVALID_INPUT") && unknown.includes(refusal.refused)
    && inWorker === onPage && envelope > 0 && workerMessages > before && applied
    && capabilities.inputs.audio.includes("timeline"),
  found, unknown, onPage, inWorker, envelope, workerMessages: workerMessages - before, applied,
});
`;
}

// A plugin's resource slots are filled with a File and a directory picker's files: it reads them
// as the native hosts serve them, and its data records what it read.
export function pluginEditorSupplied() {
  return `${prelude}
const fixture = table.extract.find((c) => c.name === "plugin-digest-timeline-cpu");
const manifest = "/plugins/target/browser-fixtures/fixtures/supplied/manifest.json";
const sha = await sha256(await (await fetch(manifest)).arrayBuffer());
const picked = (path, text) =>
  Object.defineProperty(new File([text], path.split("/").at(-1)), "webkitRelativePath", { value: path });
const supplied = {
  model: new File([new Uint8Array([1, 2, 0x77])], "model.bin"),
  extra: [picked("extra/a.txt", "alpha"), picked("extra/.cache/b", "b")],
};
const editor = createEditor({ document: createDocument(table.projects[fixture.project]) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
/** @type {import("/packages/js/alpha2/dist/extractor.js").ExtractRun} */
const run = { ...fixture.request, extractor: "alpha2.test.supplied", outputs: { files: "files" },
  params: { read: ["model", "extra/a.txt", "extra/.cache/b"], context: true } };
const { result } = await bridge.extract(run, { plugin: { manifest, sha256: sha, supplied } });
const set = /** @type {Extract<import("/packages/js/alpha2/dist/project.js").DataSet, { kind: "words" }>} */ (result.dataSets[0]);
const words = set.words.map((word) => word.text);
const context = JSON.parse(words.at(-1).slice("context ".length));
const recorded = set.made_by.plugin?.supplied?.map((file) => file.name);
const missing = await codeOf(bridge.extract(run, { plugin: { manifest, sha256: sha } }));
await bridge.dispose();
report({
  ok: words[0] === "model 3 010277" && words[1] === "extra/a.txt 5 616c706861"
    && words[2] === "extra/.cache/b none"
    && JSON.stringify(context) === JSON.stringify({
      extra: { files: [{ bytes: 5, name: "extra/a.txt" }] },
      model: { files: [{ bytes: 3, name: "model" }] },
    })
    && JSON.stringify(recorded) === JSON.stringify(["extra/a.txt", "model"])
    && missing === "PLUGIN_RESOURCE_INVALID" && workerMessages > 0,
  words, context, recorded, missing, workerMessages,
});
`;
}

export function editorDefaultAudioTrack() {
  return `${prelude}
const T = 120000;
const heard = {};
for (const name of ["audio-default-second.mov", "audio-two-defaults.mov"]) {
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false, waveforms: false, runtimeAssets });
  const file = new File([await (await fetch("/tests/corpus/" + name)).arrayBuffer()], name);
  const { assetIds: [id] } = await bridge.importFiles([file]);
  const placed = editor.dispatch({ type: "track.add", track: { id: "t", kind: "audio", name: "T", clips: [
    { id: "c", source_id: id, timeline_range: { start: 0, end: T }, source_range: { start: 0, end: T } }] } });
  if (placed.ok === false) throw placed.error;
  heard[name] = {
    recorded: editor.document.assets[id].fingerprint?.streams?.audio?.sample_rate,
  };
  /** @type {["source" | "timeline", object][]} */
  const inputs = [["source", { source_id: id }], ["timeline", {}]];
  for (const [from, input] of inputs) {
    let changes = 0;
    let frames = 0;
    let last = 0;
    /** @type {import("/packages/js/alpha2/dist/extractor.js").Extractor} */
    const extractor = {
      describe: () => ({
        id: "alpha2.test.tone", version: 1,
        input: { media: "audio", from: ["source", "timeline"], format: "f32", block_frames: 1024, channels: "mono" },
        params_schema: { type: "object" },
        outputs: [{ name: "frames", kind: "scalars", channels: ["n"], interpolation: "hold" }],
      }),
      audio(block, out) {
        for (const value of block.samples) {
          if (value === 0) continue;
          if (last !== 0 && value > 0 !== last > 0) changes += 1;
          last = value;
        }
        frames += block.frames;
        out.sample("frames", block.start, [block.frames]);
      },
    };
    await bridge.extract({ extractor: "alpha2.test.tone", version: 1,
      input: { from, range: { start: 0, end: T }, ...input }, outputs: { frames: "frames" } }, { extractor });
    heard[name][from] = Math.round((changes * 48000) / frames / 20) * 10;
  }
  await bridge.dispose();
  editor.dispose();
}
const expected = {
  "audio-default-second.mov": { recorded: 12000, source: 880, timeline: 880 },
  "audio-two-defaults.mov": { recorded: 8000, source: 440, timeline: 440 },
};
report({ ok: JSON.stringify(heard) === JSON.stringify(expected), heard });
`;
}

export function editorImportFacts() {
  return `${prelude}
const recorded = {};
const { ADTS, EncodedPacketSink } = await import("mediabunny");
const corpusFile = async (/** @type {string} */ name) => new File([await (await fetch("/tests/corpus/" + name)).arrayBuffer()], name);
const decodedShape = async (/** @type {File} */ file) => {
  const input = new Input({ source: new BlobSource(file), formats: [ADTS] });
  const track = /** @type {any} */ (await input.getPrimaryAudioTrack());
  const config = /** @type {AudioDecoderConfig} */ (await track.getDecoderConfig());
  if ((await globalThis.AudioDecoder?.isConfigSupported(config))?.supported !== true) return null;
  /** @type {any} */
  let shape = null;
  const decoder = new AudioDecoder({
    output: (data) => { shape ??= { channels: data.numberOfChannels, sample_rate: data.sampleRate }; data.close(); },
    error: () => {},
  });
  decoder.configure(config);
  for await (const packet of new EncodedPacketSink(track).packets()) decoder.decode(packet.toEncodedAudioChunk());
  await decoder.flush();
  decoder.close();
  input.dispose();
  return shape;
};
// The stream signals its SBR and parametric stereo implicitly, and Safari decodes only the AAC-LC core.
const core = { channels: 1, sample_rate: 24000 };
const shape = (await decodedShape(await corpusFile("audio-he-aac-v2.aac"))) ?? core;
const shapeKnown = [core, { channels: 2, sample_rate: 48000 }].some((known) => JSON.stringify(known) === JSON.stringify(shape));
const expected = {
  "audio-he-aac-v2.aac": { ...shape, ends: 256000 },
  "audio-mp3-lame.mp3": { channels: 1, sample_rate: 44100, ends: 63007 },
  "video-ima4.mov": { ends: 68000 },
  "audio-pts-ahead.mkv": { channels: 1, sample_rate: 44100 },
};
let refused;
for (const name of Object.keys(expected)) {
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false, waveforms: false, runtimeAssets });
  const file = await corpusFile(name);
  try {
    const { assetIds: [id] } = await bridge.importFiles([file], { thumbnail: false });
    const { streams, duration_ticks } = editor.document.assets[id].fingerprint;
    recorded[name] = { ...streams.audio, ends: duration_ticks };
  } catch (error) {
    if (name !== "video-ima4.mov" || error?.cause?.code !== "DECODE_UNAVAILABLE") throw error;
    refused = error;
    recorded[name] = expected[name];
  }
  await bridge.dispose();
  editor.dispose();
}
const ok = shapeKnown && JSON.stringify(recorded) === JSON.stringify(expected);
if (ok && refused !== undefined) throw refused;
report({ ok, recorded });
`;
}

// bridge.applyEdit called before the engine has loaded waits for it, then commits one step.
export function editorApplyEdit() {
  return `${prelude}
const editor = createEditor({ document: createDocument({
  schema_version: 1, id: "p", name: "P",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "red", kind: "generated", generator: { type: "fill",
    paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [{ id: "c", source_id: "red",
    timeline_range: { start: 0, end: 80000 }, source_range: { start: 0, end: 80000 },
    visual: { opacity: { mode: "data", data: "level", channel: "level" } } }] }] },
  data: [{ id: "level", kind: "scalars", anchor: { type: "timeline" }, channels: ["level"],
    interpolation: "linear", times: [0, 80000], values: [0, 1] }],
}) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
/** @type {import("/packages/js/alpha2/dist/apply-edit.js").EditRequest} */
const request = { op: "bake", targets: [{ clip: "c", property: "visual.opacity" }] };
const { report: made } = await bridge.applyEdit(request, {
  then: [{ type: "data.remove", id: "level" }],
});
const opacity = editor.query().clips.get("c").clip.visual.opacity;
const refusal = await bridge.applyEdit(request).then(() => null, (error) => error?.details?.refusal);
report({
  ok: opacity.mode === "keyframes" && !("data" in editor.document.project)
    && editor.getSnapshot().undoLabel === "bake" && made.created.length === 0
    && refusal === "nothing_to_bake",
  opacity, undoLabel: editor.getSnapshot().undoLabel, refusal,
});
await bridge.dispose();
`;
}

// bridge.conform reports a data set made from other media than its source's original now is.
export function editorConformStaleData() {
  return `${prelude}
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const bytes = await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob();
const id = await importVideo(bridge, bytes);
const fingerprint = editor.document.assets[id].fingerprint;
const madeFrom = { ...fingerprint, content_sha256: "0".repeat(64) };
const put = editor.dispatch({ type: "data.put", dataSet: {
  id: "old", kind: "intervals", anchor: { type: "source", source_id: id }, made_from: madeFrom,
  made_by: { extractor: "com.example.quiet", version: 1, params: {} },
  intervals: [{ start: 0, end: 4000 }],
} });
const conform = await bridge.conform("export_original");
const stale = conform.stale_data;
report({
  ok: put.ok && stale.length === 1 && stale[0].data === "old" && stale[0].source === id
    && stale[0].fields.includes("content"),
  put: put.ok === true ? true : put.error.message, stale,
});
await bridge.dispose();
`;
}

export function editorImportUndecodable() {
  return `${prelude}
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
/** @type {Record<string, any>} */
const seen = {};
for (const [name, type] of [["prores-422-unsited.mov", "video/quicktime"], ["ffv1-alpha.mkv", "video/x-matroska"]]) {
  const before = Object.keys(editor.document.assets).length;
  const bytes = await (await fetch("/tests/corpus/" + name)).blob();
  const caught = await bridge.importFiles([new File([bytes], name, { type })]).then(() => null, (error) => error);
  seen[name] = { added: Object.keys(editor.document.assets).length - before,
    code: caught?.code ?? null, cause: caught?.cause?.code ?? null, facts: caught?.cause?.facts ?? null };
}
const rows = Object.values(seen);
const refused = rows.filter(({ code }) => code !== null);
report({
  ok: refused.length > 0 && refused.every(({ added, code, cause, facts }) =>
    added === 0 && code === "unsupported_media" && cause === "DECODE_UNAVAILABLE" && facts?.kind === "video")
    && rows.every(({ added, code }) => added === (code === null ? 1 : 0)),
  seen,
});
await bridge.dispose();
`;
}

export function editorImportJoinedVideo() {
  return `${prelude}
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const load = async (/** @type {string} */ name) =>
  new File([await (await fetch("/tests/corpus/" + name)).blob()], name, { type: "video/mp4" });
const refusal = (/** @type {any} */ error) =>
  ({ code: error.code, cause: error.cause?.code, facts: error.cause?.facts ?? error.facts, message: error.message });
/** @type {Record<string, any>} */
const seen = {};
let refused;
for (const name of ["h264-joined-profiles.mp4", "h264-bt709-two-stsd.mp4"]) {
  const file = await load(name);
  seen[name] = {
    imported: await bridge.importFiles([file]).then(() => "ok", refusal),
    opened: await MediabunnyVideoDecoder.open(name, file, headers).then(async (decoder) => {
      const { frame } = await decoder.refill({ sourceId: name, mediaTimeTicks: 160000n, reason: "seek", generation: 0 });
      frame.close();
      decoder.close();
      return "ok";
    }, (error) => {
      refused = error;
      return refusal(error);
    }),
  };
}
await bridge.dispose();
const joined = seen["h264-joined-profiles.mp4"];
const joinedRefused = joined.imported.code === "unsupported_media" && joined.imported.cause === "DECODE_UNAVAILABLE" &&
  joined.imported.facts.changesSettings === true && joined.imported.message.includes("settings change partway") &&
  joined.opened.code === "DECODE_UNAVAILABLE" && joined.opened.facts.changesSettings === true;
if (joinedRefused && seen["h264-bt709-two-stsd.mp4"].imported.cause === "DECODE_UNAVAILABLE"
  && seen["h264-bt709-two-stsd.mp4"].opened.code === "DECODE_UNAVAILABLE") throw refused;
report({
  ok: joinedRefused && seen["h264-bt709-two-stsd.mp4"].imported === "ok" && seen["h264-bt709-two-stsd.mp4"].opened === "ok",
  seen,
});
`;
}

// Preview with sound on, where one clip names an audio stream its file does not have: that lane
// plays silent and is reported once, while the picture and the other clip's sound play on.
export function editorAudioLaneFailure() {
  return `${prelude}
const twoStreams = await (await fetch("/tests/corpus/audio-two-streams.mov")).blob();
const tone = new AudioBuffer({ numberOfChannels: 2, length: 96000, sampleRate: 48000 });
tone.getChannelData(0).fill(0.25);
tone.getChannelData(1).fill(0.25);
const mediaAdapter = {
  async stage(file) {
    const runtime = file.name === "tone"
      ? { id: "tone", kind: "audio", name: "tone", audioBuffer: tone, hasAudio: true, duration: 2 }
      : { id: "mics", kind: "audio", name: "mics", file, hasAudio: true, audioDecodable: true, duration: 2 };
    return { runtime, description: {}, dispose() {} };
  },
};
const errors = [];
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, mediaAdapter, onError: (error) => errors.push(error) });
await bridge.importFiles([new File([""], "tone"), new File([twoStreams], "mics")]);
const span = { start: 0, end: 240000 };
/** @type {import("/packages/js/alpha2/dist/project.js").MediaSource} */
const color = { id: "color", kind: "generated", generator: { type: "fill",
  paint: { type: "solid", color: { red: 0.2, green: 0.4, blue: 0.8, alpha: 1 } } } };
const result = editor.dispatch({ type: "transaction", commands: [
  { type: "asset.put", asset: { id: "color", kind: "generated", name: "Color", contentRevision: 0 }, source: color },
  { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
    { id: "picture", source_id: "color", timeline_range: span, source_range: span } ] } },
  { type: "track.add", track: { id: "a", kind: "audio", name: "A", clips: [
    { id: "tone-clip", source_id: "tone", timeline_range: span, source_range: span },
    { id: "mics-clip", source_id: "mics", timeline_range: span, source_range: span, audio: { stream: 5 } } ] } },
] });
if (result.ok === false) throw result.error;
const canvas = document.createElement("canvas");
await bridge.bindPreview(canvas);
await bridge.play();
const startTick = bridge.tick;
await new Promise((resolve) => setTimeout(resolve, 1500));
const playingWithSound =
  /** @type {{ host: { audioLatencySource?: string } } | null} */ (bridge.diagnostics)?.host.audioLatencySource ?? null;
const advanced = bridge.tick - startTick;
bridge.pause();
const reported = errors.map((error) => [error.code, error.entityId ?? null]);
if (reported.some(([code]) => code === "audio_unavailable") && /did not start|could not start/.test(errors[0]?.message ?? ""))
  skip("audio-autostart", "audio output did not start in this browser: " + errors[0].message);
report({
  ok: reported.length === 1 && reported[0][0] === "audio_unavailable" && reported[0][1] === "mics"
    && playingWithSound !== null && advanced > 60000,
  reported, playingWithSound, advanced, firstError: errors[0]?.message ?? null,
});
await bridge.dispose();
`;
}

export function editorLiveAudioEdit() {
  return `
const { WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
let underruns = 0;
const NativeNode = globalThis.AudioWorkletNode;
globalThis.AudioWorkletNode = class extends NativeNode {
  constructor(context, name, options) {
    super(context, name, options);
    this.port.addEventListener("message", ({ data }) => {
      if (data?.type === "alpha2-underrun") underruns += 1;
    });
  }
};
const seen = { resets: 0, loads: 0, mixes: 0, longestReplay: 0 };
const { audioNeeds, syncProject, renderAudio, resetAudio } = WebEffectRegistry.prototype;
Object.assign(WebEffectRegistry.prototype, {
  audioNeeds(start, frames) {
    const needs = audioNeeds.call(this, start, frames);
    for (const { startTicks } of JSON.parse(needs))
      seen.longestReplay = Math.max(seen.longestReplay, Number(start) - (Number(startTicks) * 48000) / 120000);
    return needs;
  },
  syncProject(update) {
    seen.loads += 1;
    return syncProject.call(this, update);
  },
  renderAudio(...args) {
    seen.mixes += 1;
    return renderAudio.apply(this, args);
  },
  resetAudio() {
    seen.resets += 1;
    return resetAudio.call(this);
  },
});
${prelude}
const { createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const SECONDS = 20;
const tone = new AudioBuffer({ numberOfChannels: 2, length: SECONDS * 48000, sampleRate: 48000 });
for (const channel of [0, 1])
  tone.getChannelData(channel).forEach((_, index, samples) => { samples[index] = 0.2 * Math.sin((2 * Math.PI * 440 * index) / 48000); });
const mediaAdapter = {
  async stage() {
    return { runtime: { id: "tone", kind: "audio", name: "tone", audioBuffer: tone, hasAudio: true, duration: SECONDS }, description: {}, dispose() {} };
  },
};
const errors = [];
const editor = createEditor({ document: createEmptyDocument({ width: 64, height: 36 }) });
const bridge = createBrowserBridge({ editor, runtimeAssets, mediaAdapter, onError: (error) => errors.push(error) });
await bridge.importFiles([new File([""], "tone")]);
/** @type {(value: number) => { mode: "constant", value: number }} */
const constant = (value) => ({ mode: "constant", value });
const span = { start: 0, end: SECONDS * 120000 };
/** @type {(gain: number) => import("/packages/js/alpha2/dist/project.js").TrackAudio} */
const audio = (gain) => ({ gain: constant(gain), effects: [{ type: "reverb", room_size: 0.9, damping: 0.2, mix: constant(0.4) }] });
const dispatch = (command) => {
  const result = editor.dispatch(command);
  if (result.ok === false) throw result.error;
};
dispatch({ type: "transaction", commands: [
  { type: "project.update", patch: { audio: { limiter: { threshold: 0.9, release_ms: 100 } } } },
  { type: "asset.put", asset: { id: "color", kind: "generated", name: "Color", contentRevision: 0 },
    source: { id: "color", kind: "generated", generator: { type: "fill",
      paint: { type: "solid", color: { red: 0.2, green: 0.4, blue: 0.8, alpha: 1 } } } } },
  { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
    { id: "picture", source_id: "color", timeline_range: span, source_range: span }] } },
  { type: "track.add", track: { id: "a", kind: "audio", name: "A", audio: audio(0.8), clips: [
    { id: "tone-clip", source_id: "tone", timeline_range: span, source_range: span }] } },
] });
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
await bridge.bindPreview(document.createElement("canvas"));
await bridge.play();
await wait(1500);
const latencySource = () =>
  /** @type {{ host: { audioLatencySource?: string } } | null} */ (bridge.diagnostics)?.host.audioLatencySource ?? null;
if (/did not start|could not start/.test(errors[0]?.message ?? "") || latencySource() === null)
  skip("audio-autostart", "audio output did not start in this browser: " + (errors[0]?.message ?? "no audio clock"));
Object.assign(seen, { resets: 0, loads: 0, mixes: 0, longestReplay: 0 });
const before = { tick: bridge.tick, underruns };
for (let round = 0; round < 4; round += 1) {
  const gesture = editor.beginGesture();
  for (let step = 0; step < 12; step += 1) {
    /** @type {import("/packages/js/editor/dist/index.js").Command} */
    const command = round % 2 === 0
      ? { type: "track.update", id: "a", patch: { audio: audio(0.8 - 0.05 * step) } }
      : { type: "clip.trim", id: "tone-clip", edge: "end", at: span.end - (step + 1) * 40000 };
    const updated = gesture.update(command);
    if (updated.ok === false) throw updated.error;
    await wait(16);
  }
  gesture.commit();
  dispatch({ type: "track.update", id: "a", patch: { audio: audio(0.5 + 0.1 * round) } });
  await wait(100);
}
await wait(800);
const after = { tick: bridge.tick, underruns, playing: bridge.playing, latencySource: latencySource() };
const edited = { ...seen };
bridge.pause();
await bridge.dispose();
const advanced = after.tick - before.tick;
report({
  ok: after.playing && after.latencySource !== null && errors.length === 0 && after.underruns === before.underruns
    && edited.resets === 0 && edited.loads >= 12 && edited.mixes > 48 && edited.longestReplay < 4800 && advanced > 120000,
  advanced, before, after, edited, errors: errors.map((error) => String(error?.message ?? error)),
});
`;
}

export function editorLoopSound() {
  return `
/** @type {number[]} */
let heard = [];
const tap = URL.createObjectURL(new Blob(['registerProcessor("tap", class extends AudioWorkletProcessor { process([input]) { if (input[0]) this.port.postMessage(input[0].slice()); return true; } });'], { type: "text/javascript" }));
const connect = /** @type {any} */ (AudioNode.prototype.connect);
AudioNode.prototype.connect = /** @type {any} */ (function (/** @type {any[]} */ ...args) {
  /** @type {AudioNode} */
  const self = this;
  const [to] = args;
  if (to instanceof AudioDestinationNode) void to.context.audioWorklet.addModule(tap).then(() => {
    const node = new AudioWorkletNode(to.context, "tap", { numberOfOutputs: 0 });
    node.port.onmessage = ({ data }) => heard.push(...data);
    connect.call(self, node);
  });
  return connect.apply(self, args);
});
${prelude}
const { createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const RATE = 48000;
const LENGTH = 2 * RATE;
const level = (/** @type {number} */ sample) => 0.1 + (0.8 * sample) / LENGTH;
const sampleAt = (/** @type {number} */ value) => Math.round(((value - 0.1) / 0.8) * LENGTH);
const wav = new DataView(new ArrayBuffer(44 + 4 * LENGTH));
[0x52494646, 0, 0x57415645, 0x666d7420].forEach((word, index) => wav.setUint32(4 * index, word));
wav.setUint32(4, 36 + 4 * LENGTH, true);
wav.setUint32(16, 16, true);
wav.setUint16(20, 3, true);
wav.setUint16(22, 1, true);
wav.setUint32(24, RATE, true);
wav.setUint32(28, 4 * RATE, true);
wav.setUint16(32, 4, true);
wav.setUint16(34, 32, true);
wav.setUint32(36, 0x64617461);
wav.setUint32(40, 4 * LENGTH, true);
for (let sample = 0; sample < LENGTH; sample += 1) wav.setFloat32(44 + 4 * sample, level(sample), true);

/** @type {any[]} */
const errors = [];
const editor = createEditor({ document: createEmptyDocument({ width: 64, height: 36 }) });
const bridge = createBrowserBridge({ editor, runtimeAssets, renderer: "cpu", onError: (error) => errors.push(error) });
const { assetIds } = await bridge.importFiles([new File([wav.buffer], "ramp.wav", { type: "audio/wav" })]);
const fill = (/** @type {string} */ id, /** @type {number} */ red) => ({ type: "asset.put",
  asset: { id, kind: "generated", name: id, contentRevision: 0 },
  source: { id, kind: "generated", generator: { type: "fill", paint: { type: "solid", color: { red, green: 0, blue: 1 - red, alpha: 1 } } } } });
const SPLIT = 72000;
const END = 240000;
const clip = (/** @type {string} */ id, /** @type {number} */ start, /** @type {number} */ end) => ({
  id: id + "-clip", source_id: id, timeline_range: { start, end }, source_range: { start, end } });
const dispatch = (/** @type {any} */ command) => {
  const result = editor.dispatch(command);
  if (result.ok === false) throw result.error;
};
dispatch({ type: "transaction", commands: [
  fill("early", 1), fill("late", 0),
  { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [clip("early", 0, SPLIT), clip("late", SPLIT, END)] } },
  { type: "track.add", track: { id: "a", kind: "audio", name: "A", clips: [clip(assetIds[0], 0, END)] } },
] });
const wait = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
const canvas = document.createElement("canvas");
await bridge.bindPreview(canvas);
const probe = /** @type {OffscreenCanvasRenderingContext2D} */ (new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true }));
const shownEarly = () => {
  probe.drawImage(canvas, 0, 0, 1, 1);
  return probe.getImageData(0, 0, 1, 1).data[0] > 128;
};
const range = (/** @type {number} */ start, /** @type {number} */ end) =>
  dispatch({ type: "metadata.update", patch: { exportRange: { start, end } } });
await bridge.play();
await wait(300);
bridge.pause();
if (heard.every((value) => value === 0))
  skip("audio-autostart", "no sound was recorded in this browser: " + (errors[0]?.message ?? "the output is silent"));

range(12000, 192000);
await bridge.seek(120000);
await wait(200);
heard = [];
await bridge.play(1, { loop: true });
/** @type {number[]} */
const refreshes = [];
let stopped = false;
let waiting = -1;
let last = bridge.tick;
const from = performance.now();
while (performance.now() - from < 5000) {
  await new Promise(requestAnimationFrame);
  stopped ||= !bridge.playing;
  if (bridge.tick < last) waiting = 0;
  last = bridge.tick;
  if (waiting < 0) continue;
  if (shownEarly()) {
    refreshes.push(waiting);
    waiting = -1;
  } else waiting += 1;
}
bridge.pause();
await wait(200);
const LOOP_START = 4800;
const LOOP_END = 76800;
/** @type {{ silent: number, to: number }[]} */
const wraps = [];
let outside = 0;
let previous = -1;
let silent = 0;
let breaks = 0;
for (const value of heard) {
  if (value === 0) {
    silent += 1;
    continue;
  }
  const sample = sampleAt(value);
  if (sample < LOOP_START || sample >= LOOP_END) outside += 1;
  if (previous === LOOP_END - 1) wraps.push({ silent, to: sample });
  else if (previous >= 0 && (silent > 0 || sample !== previous + 1)) breaks += 1;
  previous = sample;
  silent = 0;
}

range(0, 120000);
/** @type {{ samples: number, last: number, tick: number }[]} */
const ends = [];
for (let round = 0; round < 3; round += 1) {
  await bridge.seek(0);
  await wait(200);
  heard = [];
  await bridge.play();
  const started = performance.now();
  while (bridge.playing && performance.now() - started < 5000) await wait(5);
  await wait(250);
  const sounding = heard.filter((value) => value !== 0);
  ends.push({ samples: sounding.length, last: sampleAt(sounding.at(-1) ?? 0), tick: bridge.tick });
}
await bridge.dispose();
report({
  ok: errors.length === 0 && !stopped && outside === 0 && wraps.length >= 2
    && wraps.every((wrap) => wrap.silent === 0 && wrap.to === LOOP_START)
    && refreshes.length >= 2 && refreshes.every((count) => count <= 2)
    && ends.every((end) => end.samples === RATE && end.last === RATE - 1 && end.tick === 116000),
  stopped, outside, wraps, breaks, refreshes, ends, errors: errors.map((error) => String(error?.message ?? error)),
});
`;
}

export function editorPlayAfterHistory() {
  return `
const { WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
const seen = { decodedSeconds: 0, longestMix: 0 };
const { renderAudio, uploadAudioBlock } = WebEffectRegistry.prototype;
Object.assign(WebEffectRegistry.prototype, {
  renderAudio(...args) {
    const started = performance.now();
    try {
      return renderAudio.apply(this, args);
    } finally {
      seen.longestMix = Math.max(seen.longestMix, performance.now() - started);
    }
  },
  uploadAudioBlock(source, start, rate, layout, samples, ends, stream) {
    seen.decodedSeconds += samples.length / 2 / rate;
    return uploadAudioBlock.call(this, source, start, rate, layout, samples, ends, stream);
  },
});
${prelude}
const { createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const { AudioBufferSource, BufferTarget, canEncodeAudio, Mp4OutputFormat, Output } = await import("mediabunny");
const RATE = 48000;
const SECONDS = 50;
const AT = 40 * 120000;
const noise = new AudioBuffer({ numberOfChannels: 2, length: SECONDS * RATE, sampleRate: RATE });
for (const channel of [0, 1])
  noise.getChannelData(channel).forEach((_, index, samples) => { samples[index] = 0.02 * (Math.random() - 0.5); });
const codec = (await canEncodeAudio("aac")) ? "aac" : "opus";
const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
const encoding = new AudioBufferSource({ codec, bitrate: 128000 });
output.addAudioTrack(encoding);
await output.start();
await encoding.add(noise);
await output.finalize();
const recording = /** @type {ArrayBuffer} */ (output.target.buffer);

/** @type {any[]} */
const errors = [];
const editor = createEditor({ document: createEmptyDocument({ width: 64, height: 36 }) });
const bridge = createBrowserBridge({ editor, runtimeAssets, onError: (error) => errors.push(error) });
const NAMES = ["music", "voice", "room"];
const { assetIds } = await bridge.importFiles(NAMES.map((name) => new File([recording], name + ".m4a", { type: "audio/mp4" })));
/** @type {(value: number) => { mode: "constant", value: number }} */
const constant = (value) => ({ mode: "constant", value });
/** @type {(release: number) => any} */
const compressor = (release) => ({ type: "compressor", threshold_db: constant(-18), ratio: constant(4), attack_ms: 10, release_ms: release, lookahead_ms: 0 });
const dispatch = (/** @type {any} */ command) => {
  const result = editor.dispatch(command);
  if (result.ok === false) throw result.error;
};
const span = { start: 0, end: (SECONDS - 1) * 120000 };
dispatch({ type: "transaction", commands: [
  { type: "asset.put", asset: { id: "color", kind: "generated", name: "Color", contentRevision: 0 },
    source: { id: "color", kind: "generated", generator: { type: "fill",
      paint: { type: "solid", color: { red: 0.2, green: 0.4, blue: 0.8, alpha: 1 } } } } },
  { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
    { id: "picture", source_id: "color", timeline_range: span, source_range: span }] } },
  ...NAMES.map((name, index) => ({ type: "track.add", track: { id: name, kind: "audio", name, clips: [
    { id: name + "-clip", source_id: assetIds[index], timeline_range: span, source_range: span }] } })),
] });
const wait = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
await bridge.bindPreview(document.createElement("canvas"));
const latencySource = () =>
  /** @type {{ host: { audioLatencySource?: string } } | null} */ (bridge.diagnostics)?.host.audioLatencySource ?? null;

const playedFromFortySeconds = async (/** @type {any[]} */ effects) => {
  dispatch({ type: "track.update", id: "music", patch: { audio: { gain: constant(1), effects } } });
  const found = { ms: Infinity, decodedSeconds: 0, longestMix: 0, sounding: false };
  for (let round = 0; round < 3; round += 1) {
    bridge.pause();
    await bridge.seek(AT);
    await wait(100);
    Object.assign(seen, { decodedSeconds: 0, longestMix: 0 });
    const started = performance.now();
    await bridge.play();
    while (bridge.tick <= AT && performance.now() - started < 5000) await new Promise(requestAnimationFrame);
    const ms = performance.now() - started;
    if (ms < found.ms) Object.assign(found, seen, { ms });
    await wait(200);
    found.sounding = latencySource() !== null;
  }
  return found;
};
const plain = await playedFromFortySeconds([]);
if (!plain.sounding || /did not start|could not start/.test(errors[0]?.message ?? ""))
  skip("audio-autostart", "audio output did not start in this browser: " + (errors[0]?.message ?? "no audio clock"));
const compressed = await playedFromFortySeconds([compressor(500)]);
const echoed = await playedFromFortySeconds([{ type: "delay", time_ms: 500, feedback: constant(0.5), mix: constant(0.3) }]);
bridge.pause();
await bridge.dispose();
report({
  ok: errors.length === 0 && compressed.decodedSeconds - plain.decodedSeconds < 11
    && echoed.decodedSeconds - plain.decodedSeconds < 15,
  codec, plain, compressed, echoed, errors: errors.map((error) => String(error?.message ?? error)),
});
`;
}

// An export holding audio this browser cannot decode is refused naming it; with undecodableAudio
// "silence" it runs, keeps the other clip's sound and lists the source as written silent.
export function editorExportUndecodableAudio() {
  return `${prelude}
const fetched = async (name) => new File([await (await fetch("/tests/corpus/" + name)).blob()], name);
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const { assetIds: [voice] } = await bridge.importFiles([await fetched("audio-only-aac-priming.m4a")]);
let surround;
let surroundName;
for (surroundName of ["audio-ac3-5.1.mp4", "audio-dts-5.1.mkv"]) {
  ({ assetIds: [surround] } = await bridge.importFiles([await fetched(surroundName)]));
  if (bridge.getAsset(surround).audioDecodable === false) break;
}
if (bridge.getAsset(voice).audioDecodable !== true)
  skip("webcodecs-audio", "this browser decodes no AAC audio");
const span = { start: 0, end: 60000 };
const result = editor.dispatch({ type: "transaction", commands: [
  { type: "asset.put", asset: { id: "color", kind: "generated", name: "Color", contentRevision: 0 },
    source: { id: "color", kind: "generated", generator: { type: "fill",
      paint: { type: "solid", color: { red: 0.2, green: 0.4, blue: 0.8, alpha: 1 } } } } },
  { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
    { id: "picture", source_id: "color", timeline_range: span, source_range: span }] } },
  { type: "track.add", track: { id: "a", kind: "audio", name: "A", clips: [
    { id: "surround-clip", source_id: surround, timeline_range: span, source_range: span }] } },
  { type: "track.add", track: { id: "b", kind: "audio", name: "B", clips: [
    { id: "voice-clip", source_id: voice, timeline_range: span, source_range: span }] } },
] });
if (result.ok === false) throw result.error;
await bridge.conform("export_original");
let refused = null;
try {
  bridge.startExport({ output: { kind: "memory" } });
} catch (error) {
  refused = { code: error.code, names: error.message.includes(surroundName), cause: error.cause?.code };
}
const job = bridge.startExport({ output: { kind: "memory" }, undecodableAudio: "silence" });
const artifact = await job.result;
const blob = artifact.kind === "blob" ? artifact.blob : /** @type {{ readonly file: File }} */ (artifact).file;
const input = new Input({ source: new BlobSource(blob), formats: ALL_FORMATS });
const audioTrack = await input.getPrimaryAudioTrack();
input.dispose();
report({
  ok: refused?.code === "unsupported_media" && refused.names && refused.cause === "DECODE_UNAVAILABLE"
    && JSON.stringify(artifact.report?.silentAudioSources) === JSON.stringify([surround])
    && audioTrack !== null,
  refused, silent: artifact.report?.silentAudioSources ?? null, audio: audioTrack !== null,
});
await /** @type {{ release?: () => Promise<void> }} */ (artifact).release?.();
await bridge.dispose();
`;
}

export function editorExportAudioOnly() {
  return `${prelude}
const RATE = 48000;
const tone = () => {
  const frames = RATE;
  const bytes = new DataView(new ArrayBuffer(44 + frames * 4));
  const text = (at, value) => [...value].forEach((character, index) => bytes.setUint8(at + index, character.charCodeAt(0)));
  text(0, "RIFF"); bytes.setUint32(4, 36 + frames * 4, true); text(8, "WAVEfmt ");
  bytes.setUint32(16, 16, true); bytes.setUint16(20, 1, true); bytes.setUint16(22, 2, true);
  bytes.setUint32(24, RATE, true); bytes.setUint32(28, RATE * 4, true);
  bytes.setUint16(32, 4, true); bytes.setUint16(34, 16, true);
  text(36, "data"); bytes.setUint32(40, frames * 4, true);
  for (let frame = 0; frame < frames; frame += 1) {
    const sample = Math.round(9000 * Math.sin((2 * Math.PI * 440 * frame) / RATE));
    bytes.setInt16(44 + frame * 4, sample, true);
    bytes.setInt16(46 + frame * 4, sample, true);
  }
  return new File([bytes.buffer], "tone.wav", { type: "audio/wav" });
};
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const { assetIds: [voice] } = await bridge.importFiles([tone()]);
if (bridge.getAsset(voice).audioDecodable !== true)
  skip("webcodecs-audio", "this browser decodes no PCM audio");
const span = { start: 0, end: 60000 };
const result = editor.dispatch({ type: "transaction", commands: [
  { type: "asset.put", asset: { id: "color", kind: "generated", name: "Color", contentRevision: 0 },
    source: { id: "color", kind: "generated", generator: { type: "fill",
      paint: { type: "solid", color: { red: 0.2, green: 0.4, blue: 0.8, alpha: 1 } } } } },
  { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
    { id: "picture", source_id: "color", timeline_range: span, source_range: span }] } },
  { type: "track.add", track: { id: "a", kind: "audio", name: "A", clips: [
    { id: "voice-clip", source_id: voice, timeline_range: span, source_range: span }] } },
] });
if (result.ok === false) throw result.error;
await bridge.conform("export_original");
const bytesOf = async (artifact) => new Uint8Array(await (artifact.kind === "blob"
  ? artifact.blob : /** @type {{ readonly file: File }} */ (artifact).file).arrayBuffer());
const typeOf = (artifact) => (artifact.kind === "blob"
  ? artifact.blob : /** @type {{ readonly file: File }} */ (artifact).file).type;
const { wavChunks } = await import("/scripts/lib/wav.mjs");
const wave = (bytes) => {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const { data } = wavChunks(bytes);
  return {
    riff: String.fromCharCode(...bytes.subarray(0, 4)),
    tag: view.getUint16(view.getUint16(20, true) === 0xfffe ? 44 : 20, true), channels: view.getUint16(22, true),
    rate: view.getUint32(24, true), bits: view.getUint16(34, true),
    dataBytes: data.length,
    loud: data.some((byte) => byte !== 0),
  };
};
let refused = null;
try {
  bridge.startExport({ video: /** @type {any} */ ("no"), output: { kind: "memory" } });
} catch (error) {
  refused = error.code;
}
const job = bridge.startExport({
  video: false, container: "wav", output: { kind: "memory" },
  stems: [
    { node: { track: "a" }, container: "wav", output: { kind: "memory" } },
    { node: { track: "a" }, tap: "pre_fader", container: "wav", audioCodec: "pcm-s16", output: { kind: "memory" } },
  ],
});
const artifact = await job.result;
const frames = Number(artifact.report?.audioFrames);
const mix = wave(await bytesOf(artifact));
const stems = await Promise.all((artifact.stems ?? []).map(async (stem) => ({
  name: stem.name, node: stem.node, tap: stem.tap, container: stem.container, audioCodec: stem.audioCodec,
  type: typeOf(stem), ...wave(await bytesOf(stem)),
})));
const float = (entry) => entry.riff === "RIFF" && entry.tag === 3 && entry.channels === 2 && entry.rate === RATE
  && entry.bits === 32 && entry.dataBytes === frames * 8 && entry.loud;
const audioOnly = frames === RATE / 2 && artifact.report.frames === 0 && artifact.report.videoCodec === null
  && artifact.report.audioCodec === "pcm-f32" && artifact.name.endsWith(".wav") && typeOf(artifact) === "audio/wav"
  && float(mix) && stems.length === 2
  && float(stems[0]) && stems[0].tap === "post_fader" && stems[0].audioCodec === "pcm-f32"
  && stems[0].name.endsWith(".a.wav") && stems[0].type === "audio/wav"
  && stems[1].tag === 1 && stems[1].bits === 16 && stems[1].dataBytes === frames * 4 && stems[1].loud
  && stems[1].name.endsWith(".a.pre.wav") && stems[1].tap === "pre_fader" && stems[1].audioCodec === "pcm-s16";

/** @type {unknown} */
let withVideo = "no video encoder";
if (typeof VideoEncoder !== "undefined") {
  try {
    const exported = await bridge.startExport({
      output: { kind: "memory" },
      stems: [{ node: { track: "a" }, container: "wav", output: { kind: "memory" } }],
    }).result;
    const input = new Input({ source: new BlobSource(exported.kind === "blob" ? exported.blob : /** @type {{ readonly file: File }} */ (exported).file), formats: ALL_FORMATS });
    const video = await input.getPrimaryVideoTrack();
    input.dispose();
    const [stem] = exported.stems ?? [];
    const stemBytes = stem === undefined ? null : await bytesOf(stem);
    const first = (await bytesOf(artifact.stems[0]));
    withVideo = video !== null && stemBytes !== null && stemBytes.length === first.length
      && stemBytes.every((byte, index) => byte === first[index])
      ? "ok" : { video: video !== null, stem: stemBytes === null ? null : wave(stemBytes) };
    await /** @type {{ release?: () => Promise<void> }} */ (exported).release?.();
  } catch (error) {
    if (error?.failure?.code !== "INVALID_INPUT" || !/cannot encode/.test(error.message)) throw error;
    withVideo = "no encoder: " + error.message.slice(0, 80);
  }
}
report({
  ok: refused === "invalid_export_video" && audioOnly && typeof withVideo === "string",
  refused, frames, report: { frames: artifact.report.frames, audioCodec: artifact.report.audioCodec },
  name: artifact.name, mix, stems, withVideo,
});
await /** @type {{ release?: () => Promise<void> }} */ (artifact).release?.();
await bridge.dispose();
`;
}

export function editorExportLoudnessTarget() {
  return `${prelude}
const RATE = 48000;
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { measureLoudness } = await import("/packages/js/alpha2/dist/loudness.js");
const tone = () => {
  const frames = RATE * 2;
  const bytes = new DataView(new ArrayBuffer(44 + frames * 4));
  const text = (at, value) => [...value].forEach((character, index) => bytes.setUint8(at + index, character.charCodeAt(0)));
  text(0, "RIFF"); bytes.setUint32(4, 36 + frames * 4, true); text(8, "WAVEfmt ");
  bytes.setUint32(16, 16, true); bytes.setUint16(20, 1, true); bytes.setUint16(22, 2, true);
  bytes.setUint32(24, RATE, true); bytes.setUint32(28, RATE * 4, true);
  bytes.setUint16(32, 4, true); bytes.setUint16(34, 16, true);
  text(36, "data"); bytes.setUint32(40, frames * 4, true);
  for (let frame = 0; frame < frames; frame += 1) {
    const sample = Math.round(3000 * Math.sin((2 * Math.PI * 997 * frame) / RATE));
    bytes.setInt16(44 + frame * 4, sample, true);
    bytes.setInt16(46 + frame * 4, sample, true);
  }
  return new File([bytes.buffer], "tone.wav", { type: "audio/wav" });
};
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const { assetIds: [voice] } = await bridge.importFiles([tone()]);
if (bridge.getAsset(voice).audioDecodable !== true)
  skip("webcodecs-audio", "this browser decodes no PCM audio");
const span = { start: 0, end: 240000 };
const result = editor.dispatch({ type: "transaction", commands: [
  { type: "track.add", track: { id: "a", kind: "audio", name: "A", clips: [
    { id: "voice-clip", source_id: voice, timeline_range: span, source_range: span }] } },
] });
if (result.ok === false) throw result.error;
await bridge.conform("export_original");
const loudnessOf = async (options) => {
  const artifact = await bridge.startExport({ video: false, container: "wav", output: { kind: "memory" }, ...options }).result;
  const bytes = new Uint8Array(await (artifact.kind === "blob" ? artifact.blob : /** @type {{ readonly file: File }} */ (artifact).file).arrayBuffer());
  await /** @type {{ release?: () => Promise<void> }} */ (artifact).release?.();
  const { wavChunks } = await import("/scripts/lib/wav.mjs");
  const samples = new Float32Array(wavChunks(bytes).data.slice().buffer);
  const planes = [0, 1].map((channel) => samples.filter((_, index) => index % 2 === channel));
  return measureLoudness(wasm, planes, RATE).integratedLufs;
};
const source = await loudnessOf({});
const normalized = await loudnessOf({ loudness: { targetLufs: -14 } });
report({ ok: source < -18 && Math.abs(normalized - -14) < 0.5, source, normalized });
await bridge.dispose();
`;
}

export function editorImportReference() {
  return `${prelude}
const url = "/tests/corpus/h264-bt709-copy.mp4";
const bytes = await (await fetch(url)).blob();
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const copy = await importVideo(bridge, bytes);
const { assetIds: [id] } = await bridge.importFiles([{ url, name: "clip.mp4", path: "/srv/clip.mp4" }]);
const held = bridge.getAsset(id).file;
const same = (field) => JSON.stringify(editor.document.assets[id].fingerprint[field])
  === JSON.stringify(editor.document.assets[copy].fingerprint[field]);
const fingerprinted = ["content_sha256", "byte_length", "streams", "duration_ticks"].every(same);
const span = { start: 0, end: 60000 };
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
  clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
if (placed.ok === false) throw placed.error;
const canvas = document.createElement("canvas");
await bridge.bindPreview(canvas);
const previewed = await bridge.seek(30000);
await bridge.conform("export_original");
const byPath = (await bridge.nativeAssets()).map((asset) => asset.path);
await bridge.relink(id, { url: url + "?again", name: "clip.mp4" });
const relinkedFile = bridge.getAsset(id).file;
const relinked = relinkedFile !== undefined && "url" in relinkedFile && relinkedFile.url.endsWith("?again");
const native = await bridge.nativeAssets();
const artifact = await bridge.startExport({ output: { kind: "memory" } }).result;
const blob = artifact.kind === "blob" ? artifact.blob : /** @type {{ readonly file: File }} */ (artifact).file;
const input = new Input({ source: new BlobSource(blob), formats: ALL_FORMATS });
const exported = (await (await input.getPrimaryVideoTrack())?.computePacketStats())?.packetCount ?? 0;
input.dispose();
report({
  ok: held?.size === bytes.size && fingerprinted && previewed && relinked
    && JSON.stringify(byPath) === JSON.stringify(["/srv/clip.mp4"]) && native.length === 1 && native[0].path === undefined && native[0].blob?.size === bytes.size
    && exported > 0,
  size: held?.size, fingerprinted, previewed, byPath, relinked,
  native: native.map((asset) => ({ path: asset.path, bytes: asset.blob?.size })), exported,
});
await /** @type {{ release?: () => Promise<void> }} */ (artifact).release?.();
await bridge.dispose();
`;
}

const workerPreview = `
const previewWorker = "/worker-modules/packages/js/editor/dist/browser/worker-entry.js";
/** @type {any[]} */
const replies = [];
/** @type {any[]} */
const requests = [];
const recordedWorker = () => {
  const worker = new Worker(previewWorker, { type: "module" });
  const post = worker.postMessage.bind(worker);
  worker.postMessage = (/** @type {any} */ message, /** @type {any} */ transfer) => {
    requests.push(message);
    post(message, transfer ?? []);
  };
  worker.addEventListener("message", ({ data }) => replies.push(data));
  return worker;
};
const copyOf = (/** @type {HTMLCanvasElement} */ canvas) => {
  const copy = new OffscreenCanvas(canvas.width, canvas.height);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
  context.drawImage(canvas, 0, 0);
  return () => sha256(context.getImageData(0, 0, copy.width, copy.height).data);
};
const pictureOf = async (/** @type {HTMLCanvasElement} */ canvas) => copyOf(canvas)();
const decoders = () => replies.findLast((reply) => reply.value?.diagnostics)?.value.diagnostics ?? {};
`;

export function editorCutPrepareAhead() {
  return `${prelude}${workerPreview}
const url = "/tests/corpus/h264-bt709-copy.mp4";
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({
  editor, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker }, audio: false,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
await importVideo(bridge, await (await fetch(url)).blob());
const { assetIds: [a, b] } = await bridge.importFiles([{ url, name: "a.mp4" }, { url: url + "?b", name: "b.mp4" }]);
const warmed = requests.filter(({ type }) => type === "warm-file").map(({ file }) => file.name).sort();
const clip = (id, source, start, from, length) => ({
  id, source_id: source, timeline_range: { start, end: start + length }, source_range: { start: from, end: from + length },
});
const FRAME = 4000;
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
  clip("c1", a, 0, 0, 18 * FRAME),
  clip("c2", a, 18 * FRAME, 30 * FRAME, 12 * FRAME),
  clip("c3", b, 30 * FRAME, 15 * FRAME, 12 * FRAME),
] } });
if (placed.ok === false) throw placed.error;
const cuts = [17, 18, 19, 29, 30, 31];
/** @type {any} */
const played = {};
let prepared = 0;
let open = 0;
for (let frame = 0; frame < 40; frame += 1) {
  await bridge.seek(frame * FRAME);
  if (cuts.includes(frame)) played[frame] = await pictureOf(canvas);
  const { liveDecoders, idleDecoders, preparedDecoders } = decoders();
  prepared = Math.max(prepared, preparedDecoders);
  open = Math.max(open, liveDecoders + idleDecoders + preparedDecoders);
}
const last = decoders();
/** @type {any} */
const sought = {};
for (const frame of cuts.toReversed()) {
  await bridge.seek(frame * FRAME);
  sought[frame] = await pictureOf(canvas);
}
const same = cuts.every((frame) => played[frame] === sought[frame]);
const different = new Set(Object.values(played)).size;
const backend = bridge.previewBackend;
await bridge.dispose();
report({
  ok: backend === "worker" && JSON.stringify(warmed) === '["a.mp4","b.mp4"]' && prepared > 0 && open <= 5
    && last.liveDecoders === 1 && last.idleDecoders > 0 && last.warmedFiles === 0
    && same && different === cuts.length && reported.length === 0,
  backend, warmed, prepared, open, last, same, different, reported,
});
`;
}

const countedDecoders = `
const counts = { configured: 0, held: 0, heldBytes: 0, peakConfigured: 0, peakHeld: 0, chunks: 0 };
const NativeVideoDecoder = globalThis.VideoDecoder;
globalThis.VideoDecoder = class extends NativeVideoDecoder {
  #counted = false;
  constructor(init) {
    super({
      ...init,
      output: (frame) => {
        const bytes = frame.codedWidth * frame.codedHeight * 1.5;
        counts.held += 1;
        counts.heldBytes += bytes;
        counts.peakHeld = Math.max(counts.peakHeld, counts.held);
        const close = frame.close.bind(frame);
        let closed = false;
        frame.close = () => {
          if (!closed) {
            counts.held -= 1;
            counts.heldBytes -= bytes;
          }
          closed = true;
          close();
        };
        init.output(frame);
      },
      error: (error) => {
        this.#release();
        init.error(error);
      },
    });
  }
  #release() {
    if (this.#counted) counts.configured -= 1;
    this.#counted = false;
  }
  configure(config) {
    if (!this.#counted) {
      this.#counted = true;
      counts.configured += 1;
      counts.peakConfigured = Math.max(counts.peakConfigured, counts.configured);
    }
    return super.configure(config);
  }
  decode(chunk) {
    counts.chunks += 1;
    return super.decode(chunk);
  }
  close() {
    this.#release();
    return super.close();
  }
};
`;

const tinyFile = `
const makeFile = async (seconds) => {
  const { canEncodeVideoTrack, MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
  const frameRate = { num: 30, den: 1 };
  /** @type {import("alpha2/rate-control").VideoRateControl} */
  const rate = { bitrate: 4_000_000, bitrateMode: "variable" };
  const encoding = await canEncodeVideoTrack("avc", { width: 1920, height: 1080, frameRate, rate });
  if (encoding === null) skip("webcodecs-video", "this browser has no H.264 encoder");
  const sink = new MediabunnySink({ container: "mp4", durationSeconds: seconds, videoCodec: "avc", videoRateControl: rate, frameRate,
    ...(encoding.codecString === undefined ? {} : { videoCodecString: encoding.codecString }),
    destination: { kind: "memory", maxBytes: 1 << 26 } });
  const pixels = new Uint8Array(1920 * 1080 * 3 / 2);
  for (let index = 0; index < seconds * 30; index += 1) {
    pixels.fill(16 + index, 0, 1920 * 1080);
    pixels.fill(128, 1920 * 1080);
    const frame = new VideoFrame(pixels, { format: "I420", codedWidth: 1920, codedHeight: 1080,
      timestamp: Math.round((index * 1e6) / 30), duration: Math.round(1e6 / 30) });
    await sink.writeVideo({ index: BigInt(index), timeTicks: BigInt(index * 4000), frame });
  }
  await sink.finish();
  return new Uint8Array(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer);
};
`;

export function editorIdleDecoderFrames() {
  return `
if (globalThis.VideoDecoder === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
${countedDecoders}${tinyFile}
const { SourcePixels } = await import("/packages/js/editor/dist/browser/runtime/sources.js");
await loadHeaderReader();
const query = new URL(location.href).searchParams;
const waits = (query.get("idle") ?? "2500,10500").split(",").map(Number);
const bytes = query.has("file") ? await (await fetch(query.get("file"))).arrayBuffer() : await makeFile(4);
const settle = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const play = async (options) => {
  Object.assign(counts, { configured: 0, held: 0, heldBytes: 0, peakConfigured: 0, peakHeld: 0, chunks: 0 });
  const pixels = new SourcePixels(null, options);
  const ids = ["a", "b", "c", "d", "e"];
  const assets = ids.map((id) => ({ id, kind: "video", file: new File([bytes], id + ".mp4", { type: "video/mp4" }) }));
  const started = performance.now();
  try {
    for (const asset of assets)
      for (let frame = 0; frame < 10; frame += 1) {
        await pixels.release(new Set(ids));
        await pixels.retainConsumers(new Set(["clip-" + asset.id]));
        const source = /** @type {any} */ (await pixels.pixelsFor(asset, frame / 30, {
          preferVideoFrame: true, consumerId: "clip-" + asset.id, sourceId: asset.id }));
        if (source.kind !== "video-frame") throw new Error("not decoded: " + source.kind);
        source.frame.close();
      }
    const played = { ...counts, ms: Math.round(performance.now() - started) };
    const idle = [];
    for (const wait of waits) {
      await settle(wait);
      const { liveDecoders, idleDecoders, preparedDecoders } = pixels.diagnostics;
      idle.push({ afterMs: wait, configured: counts.configured, held: counts.held, heldMB: Math.round(counts.heldBytes / 1e6),
        liveDecoders, idleDecoders, preparedDecoders });
    }
    return { played, idle, fallbacks: pixels.decodeFallbacks };
  } finally {
    await pixels.dispose();
    await settle(100);
  }
};
const kept = await play({});
const none = await play({ maxIdleCursors: 0 });
const perDecoder = none.idle[0].held;
report({ ok: kept.idle[0].configured === none.idle[0].configured && kept.idle[0].held < 2 * perDecoder && kept.idle.at(-1).held === 0 && kept.idle.at(-1).liveDecoders === 1
  && kept.idle.at(-1).idleDecoders === 0 && none.idle.at(-1).held === 0, kept, none, after: { ...counts } });
`;
}

export function editorPausedPreviewFrames() {
  return `${prelude}${workerPreview}${tinyFile}
const query = new URL(location.href).searchParams;
const waits = (query.get("idle") ?? "2500,10500").split(",").map(Number);
const clips = Number(query.get("clips") ?? 6);
const length = Number(query.get("length") ?? 30);
const stop = Number(query.get("stop") ?? clips * length - 10);
const asking = new BroadcastChannel("ask-decoders");
const answers = new BroadcastChannel("decoders");
const wrap = URL.createObjectURL(new Blob([${JSON.stringify(countedDecoders)} + \`
const answers = new BroadcastChannel("decoders");
const asking = new BroadcastChannel("ask-decoders");
asking.onmessage = () => answers.postMessage(counts);
\`], { type: "text/javascript" }));
const entry = URL.createObjectURL(new Blob([
  "import " + JSON.stringify(wrap) + "; import " + JSON.stringify(new URL(previewWorker, location.href).href) + ";",
], { type: "text/javascript" }));
const countedWorker = () => {
  const worker = new Worker(entry, { type: "module" });
  worker.addEventListener("message", ({ data }) => replies.push(data));
  return worker;
};
const countsOf = () => new Promise((resolve) => {
  answers.onmessage = ({ data }) => resolve(data);
  asking.postMessage(0);
});
const settle = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const bytes = query.has("file") ? await (await fetch(query.get("file"))).arrayBuffer() : await makeFile(4);
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({
  editor, runtimeAssets: { ...runtimeAssets, workerFactory: countedWorker }, audio: false,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const FRAME = 4000;
const placed = [];
for (let index = 0; index < clips; index += 1) {
  const file = new File([bytes, new Uint8Array([0, 0, 0, 9, 102, 114, 101, 101, index])], "clip" + index + ".mp4", { type: "video/mp4" });
  const { assetIds: [id] } = await bridge.importFiles([file], { thumbnail: false });
  placed.push({ id: "c" + index, source_id: id,
    timeline_range: { start: index * length * FRAME, end: (index + 1) * length * FRAME },
    source_range: { start: 0, end: length * FRAME } });
}
const added = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V", clips: placed } });
if (added.ok === false) throw added.error;
if (query.has("scrub"))
  for (let index = 0; index < clips; index += 1) await bridge.seek((index * length + 5) * FRAME);
else for (let frame = 0; frame < stop; frame += 1) await bridge.seek(frame * FRAME);
const played = await countsOf();
const idle = [];
for (const wait of waits) {
  await settle(wait);
  const { configured, held, heldBytes } = await countsOf();
  idle.push({ afterMs: wait, configured, held, heldMB: Math.round(heldBytes / 1e6) });
}
await bridge.seek(stop * FRAME);
const resumed = await countsOf();
const backend = bridge.previewBackend;
await bridge.dispose();
await settle(200);
report({ ok: backend === "worker" && idle[0].held <= 45 && idle.at(-1).held === 0 && resumed.configured === 1 && reported.length === 0,
  backend, played, idle, resumed, reported });
`;
}

const heldClip = `
const { EncodedPacketSink, EncodedVideoPacketSource, EncodedPacket, Output, BufferTarget, Mp4OutputFormat } = await import("mediabunny");
const longBytes = await (async () => {
  const input = new Input({ source: new BlobSource(await decodableVideo("h264-bt709-copy.mp4", "vp9-128.webm")), formats: ALL_FORMATS });
  const track = await input.getPrimaryVideoTrack();
  if (!track?.codec) throw new Error("the corpus file has no video");
  const seconds = await track.computeDuration();
  const packets = [];
  for await (const packet of new EncodedPacketSink(track).packets()) packets.push(packet);
  const decoderConfig = await track.getDecoderConfig();
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
  const source = new EncodedVideoPacketSource(track.codec);
  output.addVideoTrack(source, { frameRate: 30 });
  await output.start();
  let sequence = 0;
  for (let start = 0; start < 520; start += seconds)
    for (const packet of packets) {
      const copy = new EncodedPacket(packet.data, packet.type, packet.timestamp + start, packet.duration, sequence);
      await source.add(copy, sequence === 0 && decoderConfig ? { decoderConfig } : undefined);
      sequence += 1;
    }
  await output.finalize();
  input.dispose();
  return /** @type {ArrayBuffer} */ (output.target.buffer);
})();
const heldClip = async () => {
  const url = "/__held/" + crypto.randomUUID() + ".mp4";
  await fetch(url, { method: "PUT", body: longBytes });
  return url;
};
const place = (editor, id) => {
  const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: id, timeline_range: { start: 0, end: 120000 },
      source_range: { start: 200 * 120000, end: 201 * 120000 } }] } });
  if (placed.ok === false) throw placed.error;
};
`;

const heldPicture = `
const heldPicture = async () => {
  const drawing = new OffscreenCanvas(64, 36);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (drawing.getContext("2d"));
  context.fillStyle = "red";
  context.fillRect(0, 0, 64, 36);
  const url = "/__held/" + crypto.randomUUID() + ".png";
  await fetch(url, { method: "PUT", body: await drawing.convertToBlob({ type: "image/png" }) });
  return url;
};
const placePicture = (editor, id) => {
  const span = { start: 0, end: 120000 };
  const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
  if (placed.ok === false) throw placed.error;
};
`;

const silentServer = `
const readsOf = async (url) => (await (await fetch(url + "?ranges")).json()).length;
const within = (promise, ms) => Promise.race([
  promise.then(() => "settled", (/** @type {any} */ error) => "rejected " + (error?.code ?? error?.name ?? error)),
  new Promise((resolve) => setTimeout(resolve, ms, "still pending after " + ms + " ms")),
]);
`;

export function editorOpenAfterFailedRead() {
  return `${prelude}${workerPreview}${heldClip}
const preview = async (failures) => {
  const url = await heldClip();
  const editor = createEditor();
  /** @type {string[]} */
  const reported = [];
  const bridge = createBrowserBridge({ editor, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker }, audio: false,
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message) });
  const { assetIds: [id] } = await bridge.importFiles([{ url, name: "clip.mp4" }]);
  place(editor, id);
  if (failures > 0) await fetch(url + "?fail=" + failures, { method: "POST" });
  await bridge.bindPreview(document.createElement("canvas"));
  const shown = [];
  for (const frame of [0, 1, 2]) shown.push(await bridge.seek(frame * 4000).then(Boolean, (error) => String(error?.code ?? error)));
  const backend = bridge.previewBackend;
  await bridge.dispose();
  return { backend, shown, reported };
};
const exported = async (failures, waveforms) => {
  const url = await heldClip();
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker }, audio: false, waveforms });
  await bridge.bindPreview(document.createElement("canvas"));
  const { assetIds: [id] } = await bridge.importFiles([{ url, name: "clip.mp4" }]);
  place(editor, id);
  await bridge.seek(0);
  await bridge.conform("export_original");
  if (failures > 0) await fetch(url + "?fail=" + failures, { method: "POST" });
  const artifact = await bridge.startExport({ ...(await exportFormat(bridge)), output: { kind: "memory" } }).result;
  const { frames, decodeFallbacks } = /** @type {any} */ (artifact.report);
  await /** @type {{ release?: () => Promise<void> }} */ (artifact).release?.();
  await bridge.dispose();
  return { frames, decodeFallbacks };
};
const previews = { none: await preview(0), one: await preview(1) };
const exports = { none: await exported(0, false), one: await exported(1, false), cachedHeader: await exported(1, true) };
report({
  ok: previews.one.backend === "worker" && previews.one.reported.length === 0 && previews.one.shown.every((shown) => shown === true)
    && exports.one.decodeFallbacks.length === 0 && exports.one.frames === exports.none.frames,
  previews, exports,
});
`;
}

export function editorExportCancelWhileServerHangs() {
  return `${prelude}${workerPreview}${heldClip}${silentServer}const wait = Number(new URL(location.href).searchParams.get("wait") ?? 12000);
const SOUND_START = 40 * 120000;
const heldSound = async () => {
  const url = "/__held/" + crypto.randomUUID() + ".wav";
  const dataBytes = 60 * 48000 * 4;
  const header = new DataView(new ArrayBuffer(44));
  const text = (at, value) => [...value].forEach((letter, index) => header.setUint8(at + index, letter.charCodeAt(0)));
  text(0, "RIFF"); header.setUint32(4, 36 + dataBytes, true); text(8, "WAVEfmt ");
  header.setUint32(16, 16, true); header.setUint16(20, 1, true); header.setUint16(22, 2, true);
  header.setUint32(24, 48000, true); header.setUint32(28, 192000, true);
  header.setUint16(32, 4, true); header.setUint16(34, 16, true);
  text(36, "data"); header.setUint32(40, dataBytes, true);
  await fetch(url, { method: "PUT", body: new Blob([header, new Uint8Array(dataBytes)]) });
  return url;
};
const placeSound = (editor, id) => {
  const placed = editor.dispatch({ type: "track.add", track: { id: "a", kind: "audio", name: "A",
    clips: [{ id: "c", source_id: id, timeline_range: { start: 0, end: 120000 }, source_range: { start: SOUND_START, end: SOUND_START + 120000 } }] } });
  if (placed.ok === false) throw placed.error;
};
const placeUnread = (editor, id) => {
  const placed = editor.dispatch({ type: "track.add", track: { id: "unread", kind: "video", name: "Unread",
    clips: [{ id: "u", source_id: id, timeline_range: { start: 0, end: 60000 }, source_range: { start: 400 * 120000, end: 400 * 120000 + 60000 } }] } });
  if (placed.ok === false) throw placed.error;
};
const run = async ({ hangs, waveforms = false, sound = false }) => {
  const url = await (sound ? heldSound() : heldClip());
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker }, audio: false, waveforms });
  if (!sound) await bridge.bindPreview(document.createElement("canvas"));
  const { assetIds: [id] } = await bridge.importFiles([{ url, name: sound ? "sound.wav" : "clip.mp4" }]);
  (sound ? placeSound : place)(editor, id);
  if (!sound) await bridge.seek(90000);
  await bridge.conform("export_original");
  if (hangs) await fetch(url + "?hang", { method: "POST" });
  const before = await readsOf(url);
  if (!sound) placeUnread(editor, id);
  const options = { ...(sound ? { video: false, container: "wav" } : await exportFormat(bridge)), output: { kind: "memory" } };
  const job = bridge.startExport(/** @type {any} */ (options));
  void job.result.catch(() => {});
  const deadline = performance.now() + 20000;
  while (performance.now() < deadline && job.progress.phase !== "completed"
    && !(hangs ? (await readsOf(url)) > before : job.progress.phase === "rendering" && job.progress.fraction > 0))
    await new Promise((resolve) => setTimeout(resolve, 20));
  const at = { ...job.progress, reads: (await readsOf(url)) - before };
  const started = performance.now();
  const cancel = await within(job.cancel(), wait);
  const cancelMs = Math.round(performance.now() - started);
  let next = "starts";
  try {
    void bridge.startExport(/** @type {any} */ (options)).result.catch(() => {});
  } catch (error) {
    next = error.code;
  }
  return { at, cancel, cancelMs, next, dispose: await within(bridge.dispose(), 5000) };
};
const answering = await run({ hangs: false });
const rows = {
  opening: await run({ hangs: true }),
  reading: await run({ hangs: true, waveforms: true }),
  sound: await run({ hangs: true, sound: true }),
};
report({
  ok: Object.values(rows).every(({ at, cancel, next, dispose }) => at.reads > 0 && cancel === "settled" && next === "starts" && dispose === "settled"),
  answering, ...rows,
});
`;
}

export function editorPreviewEndsWhileServerHangs() {
  return `${prelude}${workerPreview}${heldClip}${heldPicture}${silentServer}
const LIMIT_MS = 1000;
const DRAWN_LIMIT_MS = 5000;
const run = async ({ inWorker, end, picture = false }) => {
  const url = await (picture ? heldPicture() : heldClip());
  const editor = createEditor();
  /** @type {string[]} */
  const reported = [];
  const bridge = createBrowserBridge({ editor, audio: false,
    runtimeAssets: { ...runtimeAssets, ...(inWorker ? { workerFactory: recordedWorker } : {}) },
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message) });
  const bound = await bridge.bindPreview(document.createElement("canvas"));
  const backend = bridge.previewBackend;
  const { assetIds: [id] } = await bridge.importFiles([{ url, name: picture ? "logo.png" : "clip.mp4" }], { thumbnail: false });
  await fetch(url + "?hang", { method: "POST" });
  const before = await readsOf(url);
  (picture ? placePicture : place)(editor, id);
  const seek = bridge.seek(4000).then((drawn) => drawn, (/** @type {any} */ error) => String(error?.code ?? error));
  const deadline = performance.now() + 5000;
  while (performance.now() < deadline && (await readsOf(url)) === before)
    await new Promise((resolve) => setTimeout(resolve, 20));
  const reads = (await readsOf(url)) - before;
  await new Promise((resolve) => setTimeout(resolve, 100));
  await fetch(url + "?fail=0", { method: "POST" });
  const started = performance.now();
  const next = document.createElement("canvas");
  const ended = await within(end === "dispose" ? bridge.dispose() : end === "unbind" ? bound.dispose() : bridge.bindPreview(next), 12000);
  const endMs = Math.round(performance.now() - started);
  const seen = { backend, reads, ended, endMs, seek: await seek, issue: bridge.previewIssue, reported: [...reported] };
  if (end === "dispose") return seen;
  const resumed = performance.now();
  if (end === "unbind") await bridge.bindPreview(next);
  const drawn = await bridge.seek(8000).then((shown) => shown, (/** @type {any} */ error) => String(error?.code ?? error));
  const again = { drawn, drawnMs: Math.round(performance.now() - resumed), backend: bridge.previewBackend, reported: [...reported] };
  await bridge.dispose();
  return { ...seen, again };
};
/** @type {Record<string, any>} */
const rows = {};
for (const inWorker of [false, true])
  for (const picture of [false, true])
    for (const end of ["dispose", "unbind", "rebind"])
      rows[(inWorker ? "worker" : "page") + (picture ? ", picture, " : ", video, ") + end] = await run({ inWorker, end, picture });
const wrong = Object.entries(rows).filter(([name, { backend, reads, ended, endMs, seek, issue, reported, again }]) =>
  backend !== (name.startsWith("worker") ? "worker" : "main-thread") || reads === 0 || ended !== "settled" || endMs > (name.endsWith("rebind") ? DRAWN_LIMIT_MS : LIMIT_MS)
  || seek !== false || issue !== null || reported.length > 0
  || (again !== undefined && (again.drawn !== true || again.drawnMs > DRAWN_LIMIT_MS || again.backend !== backend || again.reported.length > 0))).map(([name]) => name);
report({ ok: wrong.length === 0, wrong, ...rows });
`;
}

export function editorFailedReads() {
  return `${prelude}${workerPreview}${heldClip}${heldPicture}const outcome = (/** @type {Promise<boolean>} */ seek) => seek.then((drawn) => drawn, (/** @type {any} */ error) => String(error?.code ?? error));
const run = async ({ picture = false, fail, status = 503 }) => {
  const url = await (picture ? heldPicture() : heldClip()) + "?key=secret";
  const editor = createEditor();
  /** @type {string[]} */
  const reported = [];
  const bridge = createBrowserBridge({ editor, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker }, audio: false,
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message) });
  await bridge.bindPreview(document.createElement("canvas"));
  const { assetIds: [id] } = await bridge.importFiles([{ url, name: picture ? "logo.png" : "clip.mp4" }], { thumbnail: false });
  await fetch(url + "&fail=" + fail + "&status=" + status, { method: "POST" });
  (picture ? placePicture : place)(editor, id);
  const during = await outcome(bridge.seek(0));
  const issue = bridge.previewIssue;
  const refused = await (await fetch(url + "&ranges=refused")).json();
  await fetch(url + "&fail=0", { method: "POST" });
  const after = await outcome(bridge.seek(4000));
  const seen = { during, issue, refused, after, backend: bridge.previewBackend, reported,
    fallbacks: /** @type {any} */ (bridge.diagnostics.host).decodeFallbackFrames };
  await bridge.dispose();
  return seen;
};
const rows = {
  answers: await run({ fail: 0 }),
  busy: await run({ fail: 3 }),
  down: await run({ fail: 1000 }),
  missing: await run({ fail: 1000, status: 404 }),
  busyPicture: await run({ picture: true, fail: 3 }),
  missingPicture: await run({ picture: true, fail: 1000, status: 404 }),
};
const { answers, busy, down, missing, busyPicture, missingPicture } = rows;
const wrong = [
  ...Object.entries(rows).filter(([, { backend, after }]) => backend !== "worker" || after !== true).map(([name]) => name + " lost the worker or the frame after"),
  ...Object.entries({ answers, busy, busyPicture }).filter(([, { during, reported }]) => during !== true || reported.length > 0).map(([name]) => name + " did not draw"),
  ...Object.entries({ down, missing, missingPicture }).filter(([, { during, issue, reported }]) =>
    during !== "unreadable_media" || issue === null || reported.length > 0).map(([name]) => name + " did not say once why"),
  ...Object.entries({ missing, missingPicture }).filter(([, { refused }]) => refused < 1 || refused > 3).map(([name]) => name + " was asked for again"),
  ...Object.entries(rows).filter(([, { issue }]) => String(issue).includes("secret")).map(([name]) => name + " told the URL's query"),
];
report({ ok: wrong.length === 0, wrong, ...rows });
`;
}

export function editorEditWhilePlaying(threaded) {
  return `${prelude}${workerPreview}
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({
  editor, audio: false,
  runtimeAssets: ${threaded} ? { ...runtimeAssets, workerFactory: recordedWorker } : runtimeAssets,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob());
const title = (/** @type {string} */ content) => ({
  type: "asset.put",
  asset: { id: "title", kind: "text", name: "Title", contentRevision: 0, authoring: { text: { content, fontSize: 96 } } },
  source: { id: "title", kind: "image", locator: "browser://title" },
});
const clip = (/** @type {string} */ name, /** @type {string} */ source, /** @type {number} */ length) => ({
  id: name, source_id: source, timeline_range: { start: 0, end: length }, source_range: { start: 0, end: length },
});
const track = (/** @type {string} */ name, /** @type {any} */ placed) => ({
  type: "track.add", track: { id: name, kind: "video", name, clips: [placed] },
});
const LONG = 60 * 120000;
const dispatch = (/** @type {any[]} */ ...commands) => {
  const done = editor.dispatch({ type: "transaction", commands });
  if (done.ok === false) throw done.error;
};
dispatch(
  { type: "asset.put", asset: { id: "ground", kind: "generated", name: "Ground", contentRevision: 0 },
    source: { id: "ground", kind: "generated", generator: { type: "fill",
      paint: { type: "solid", color: { red: 0.1, green: 0.1, blue: 0.2, alpha: 1 } } } } },
  track("v0", clip("g", "ground", LONG)), track("v1", clip("c", id, 240000)),
  title("Title"), track("v2", clip("t", "title", LONG)),
);
const sleep = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
let stopped = 0;
await bridge.seek(0);
for (let key = 1; key <= 10; key += 1) {
  if (!bridge.playing) await bridge.play();
  await sleep(150);
  dispatch(title("Title " + "x".repeat(key)));
  await sleep(200);
  if (!bridge.playing) stopped += 1;
}
const typing = reported.splice(0);
bridge.pause();
await bridge.seek(0);
await bridge.play();
await sleep(150);
dispatch({ type: "track.remove", id: "v1" }, { type: "asset.remove", id });
await sleep(300);
const playsOnAfterDelete = bridge.playing;
const deleting = reported.splice(0);
const backend = bridge.previewBackend;
await bridge.dispose();
report({
  ok: stopped === 0 && typing.length === 0 && playsOnAfterDelete && deleting.length === 0,
  backend, keys: 10, stopped, typing, playsOnAfterDelete, deleting,
});
`;
}

export function editorRemovesShownProxy() {
  return `${prelude}${workerPreview}
const bytes = await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob();
const hash = await sha256(await bytes.arrayBuffer());
/** @type {Record<string, any>} */
const seen = {};
for (const media of /** @type {("original" | "proxies")[]} */ (["original", "proxies"])) {
  const editor = createEditor();
  /** @type {string[]} */
  const reported = [];
  const bridge = createBrowserBridge({ editor, audio: false,
    runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker },
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message) });
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  await bridge.bindPreview(canvas);
  const id = await importVideo(bridge, bytes);
  const span = { start: 0, end: 240000 };
  const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
  if (placed.ok === false) throw placed.error;
  await bridge.generateProxy(id, { longEdge: 64 });
  bridge.setPreviewMedia(media);
  await bridge.seek(0);
  const kept = (await bridge.listProxies()).length;
  const answers = [];
  for (let turn = 0; turn < 3; turn += 1) {
    const { removed, inUse } = await bridge.removeProxies([hash]);
    answers.push({ removed: removed.length, inUse: inUse.length });
    await bridge.seek(4000 * (turn + 1));
  }
  const left = (await bridge.listProxies()).length;
  bridge.setPreviewMedia("original");
  await bridge.seek(0);
  const afterOriginal = await bridge.removeProxies([hash]);
  seen[media] = { kept, answers, left, removedOnceShowingOriginals: afterOriginal.removed.length, reported };
  await bridge.dispose();
  editor.dispose();
}
report({
  ok: Object.values(seen).every((row) => row.kept === 1 && row.answers[0].removed === 1 && row.left === 0),
  ...seen,
});
`;
}

const proxyWorker = `
const proxyWorker = "/worker-modules/packages/js/editor/dist/browser/proxy-worker-entry.js";
const proxyFiles = async () => {
  const names = [];
  const root = await navigator.storage.getDirectory();
  const directory = await root.getDirectoryHandle("alpha2-proxies").catch(() => null);
  if (directory) for await (const name of directory.keys()) names.push(name);
  return names;
};
`;

export function editorProxyInWorker() {
  return `${prelude}${workerPreview}${proxyWorker}
const bytes = await decodableVideo("h264-1080p.mp4", "vp9-128.webm");
const hash = await sha256(await bytes.arrayBuffer());
let pageEncoders = 0;
const PageVideoEncoder = globalThis.VideoEncoder;
globalThis.VideoEncoder = class extends PageVideoEncoder {
  constructor(init) {
    super(init);
    pageEncoders += 1;
  }
};
/** @type {any[]} */
let proxyReplies = [];
let started = () => {};
let progressed = () => {};
const proxyWorkerFactory = () => {
  const worker = new Worker(proxyWorker, { type: "module" });
  worker.addEventListener("message", ({ data }) => {
    proxyReplies.push(data.type);
    if (data.type === "started") started();
    if (data.type === "progress") progressed();
  });
  return worker;
};
const open = async (assets) => {
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false,
    runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker, ...assets } });
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  await bridge.bindPreview(canvas);
  const id = await importVideo(bridge, bytes);
  const span = { start: 0, end: 40000 };
  const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
  if (placed.ok === false) throw placed.error;
  return { bridge, id, close: async () => { await bridge.dispose(); editor.dispose(); } };
};
const recordOf = async () => {
  const root = await navigator.storage.getDirectory();
  const directory = await root.getDirectoryHandle("alpha2-proxies");
  const { made_from, ...record } = JSON.parse(
    await (await (await directory.getFileHandle(hash + ".json")).getFile()).text());
  return record;
};

const page = await open({});
await page.bridge.generateProxy(page.id);
const onPage = { encoders: pageEncoders, record: await recordOf() };
await page.bridge.removeProxies([hash]);
await page.close();
pageEncoders = 0;

const worker = await open({ proxyWorkerFactory });
const begun = new Promise((resolve) => { started = () => resolve(true); });
let widestGap = 0;
let last = performance.now();
const timer = setInterval(() => {
  widestGap = Math.max(widestGap, performance.now() - last);
  last = performance.now();
}, 5);
const making = worker.bridge.generateProxy(worker.id);
await begun;
const soughtMeanwhile = await worker.bridge.seek(20000);
await making;
clearInterval(timer);
const inWorker = { encoders: pageEncoders, record: await recordOf(), files: await proxyFiles(),
  lastReply: proxyReplies.at(-1), widestGap: Math.round(widestGap) };
await worker.bridge.removeProxies([hash]);

const controller = new AbortController();
proxyReplies = [];
progressed = () => controller.abort();
const cancelled = await codeOf(worker.bridge.generateProxy(worker.id, { signal: controller.signal }));
const afterCancel = { cancelled, lastReply: proxyReplies.at(-1), files: await proxyFiles() };

proxyReplies = [];
let disposal;
progressed = () => { disposal ??= worker.close(); };
const ended = await codeOf(worker.bridge.generateProxy(worker.id));
await disposal;
const afterDispose = { ended, files: await proxyFiles() };
report({
  ok: onPage.encoders > 0 && inWorker.encoders === 0 && inWorker.lastReply === "converted"
    && JSON.stringify(inWorker.record) === JSON.stringify(onPage.record)
    && inWorker.files.length === 2 && soughtMeanwhile
    && cancelled !== "resolved" && afterCancel.files.length === 0
    && ended !== "resolved" && afterDispose.files.length === 0,
  onPage, inWorker, soughtMeanwhile, afterCancel, afterDispose,
});
`;
}

export function editorDeadWorkers() {
  return `${prelude}${proxyWorker}
const bytes = await decodableVideo("h264-1080p.mp4", "vp9-128.webm");
const hash = await sha256(await bytes.arrayBuffer());
const hashWorker = "/worker-modules/packages/js/editor/dist/browser/hash-worker-entry.js";
const settled = (/** @type {Promise<any>} */ promise) => Promise.race([
  promise.then(() => "resolved", (error) => error?.code ?? String(error)),
  new Promise((resolve) => setTimeout(() => resolve("waits"), 40000)),
]);
let dying = true;
const dyingAt = (/** @type {string} */ url, /** @type {string} */ reply) => () => {
  const worker = new Worker(url, { type: "module" });
  worker.addEventListener("message", ({ data }) => {
    if (dying && data.type === reply) worker.terminate();
  });
  return worker;
};
const open = (/** @type {any} */ assets) => {
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false, runtimeAssets: { ...runtimeAssets, ...assets } });
  return { editor, bridge, close: async () => { await bridge.dispose(); editor.dispose(); } };
};
const hashing = open({ hashWorkerFactory: dyingAt(hashWorker, "started") });
let imported = "";
const importing = await settled(importVideo(hashing.bridge, bytes).then((id) => { imported = id; }));
const hashed = { importing, sha256: hashing.editor.document.assets[imported]?.fingerprint?.content_sha256 === hash };
await hashing.close();

const busyUrl = URL.createObjectURL(new Blob([\`onmessage = ({ data }) => navigator.locks.request(data.lifeLock, () => {
  postMessage({ type: "started", held: true });
  setTimeout(() => {
    const end = performance.now() + 2000;
    while (performance.now() < end);
    postMessage({ type: "hashed", sha256: "ab".repeat(32) });
  }, 50);
  return new Promise(() => {});
});\`]));
const busy = open({ hashWorkerFactory: () => new Worker(busyUrl) });
const busyId = await importVideo(busy.bridge, bytes);
const busyHash = busy.editor.document.assets[busyId].fingerprint?.content_sha256 === "ab".repeat(32);
await busy.close();

const proxies = open({ proxyWorkerFactory: dyingAt(proxyWorker, "progress") });
const id = await importVideo(proxies.bridge, bytes);
const died = await settled(proxies.bridge.generateProxy(id));
const left = await proxyFiles();
dying = false;
const next = await settled(proxies.bridge.generateProxy(id));
await proxies.bridge.removeProxies([hash]);
await proxies.close();
report({
  ok: hashed.importing === "resolved" && hashed.sha256 && busyHash && died === "proxy_worker_failed"
    && left.length === 0 && next === "resolved",
  hashed, busyHash, died, left, next,
});
`;
}

export function editorProxyPicture() {
  return `${prelude}
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
const { VideoSampleSink } = await import("mediabunny");
const shown = async (blob, time, size, part) => {
  const input = new Input({ source: new BlobSource(blob), formats: ALL_FORMATS });
  const track = await input.getPrimaryVideoTrack();
  if (!track) throw new Error("no video");
  const width = size?.width ?? (await track.getDisplayWidth());
  const height = size?.height ?? (await track.getDisplayHeight());
  const software = { hardwareAcceleration: /** @type {const} */ ("prefer-software") };
  const { supported } = await VideoDecoder.isConfigSupported({ ...(await track.getDecoderConfig()), ...software });
  const sample = await new VideoSampleSink(track, supported ? software : {}).getSample(time);
  if (!sample) throw new Error("no picture");
  const scaled = await sample.transform({ width, height, fit: "fill", ...part });
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (new OffscreenCanvas(width, height).getContext("2d"));
  scaled.draw(context, 0, 0);
  sample.close();
  scaled.close();
  input.dispose();
  return { width, height, pixels: context.getImageData(0, 0, width, height).data };
};
if (!(await VideoEncoder.isConfigSupported({ codec: "avc1.640028", width: 480, height: 270 })).supported)
  skip("webcodecs-video", "this browser has no H.264 encoder");
const store = createProxyStore({ wasmUrl: runtimeAssets.wasmUrl });
const rows = [];
const uncropped = await decodableVideo("h264-bt709-copy.mp4");
// Firefox and Safari show the columns an H.264 stream hides at its left; no frame says so.
const streamCrops = !navigator.userAgent.includes("Chrome") ? [] : [
  ["h264-bt709-crop-left.mp4", 960, 0, 6, { left: 8, top: 0, width: 120, height: 96 }, "120x96"],
  ["h264-clap-turned.mp4", 960, 0, 6, { left: 8, top: 20, width: 72, height: 90 }, "72x120", 270],
];
for (const [name, longEdge, time, limit, crop, size, rotate] of /** @type {[string, number, number, number, any?, string?, any?][]} */ ([
  ["h264-1080p.mp4", 480, 0.2, 3],
  ["h264-1080p.mp4", 240, 0.2, 4],
  ["h264-1080p.mp4", 500, 0.2, 3],
  ["h264-bars-bt601.mp4", 128, 0, 6],
  ["h264-bars-sar.mp4", 256, 0, 6],
  ["h264-bt709-transverse.mp4", 960, 0, 6],
  ["h264-bt709-copy.mp4", 960, 0, 6],
  ["h264-clap.mp4", 960, 0, 6, { left: 10, top: 8, width: 98, height: 72 }, "98x72"],
  ["h264-pixel-crop.mkv", 960, 0, 6, { left: 10, top: 8, width: 98, height: 72 }, "98x72"],
  ...streamCrops,
])) {
  const media = await decodableVideo(name);
  const content_sha256 = await sha256(await media.arrayBuffer());
  const { file } = await store.generate(media, { content_sha256, byte_length: media.size }, { longEdge });
  const proxy = await shown(file, time);
  const original = await shown(crop ? uncropped : media, time, proxy, crop && { crop, rotate });
  const sized = size === undefined || size === proxy.width + "x" + proxy.height;
  let total = 0;
  for (let at = 0; at < proxy.pixels.length; at += 1) total += Math.abs(proxy.pixels[at] - original.pixels[at]);
  rows.push({ name, size: [proxy.width, proxy.height], sized, limit,
    mean: Number((total / proxy.pixels.length).toFixed(2)) });
  await store.remove([content_sha256]);
}
const { colorConversion } = await import("/packages/js/editor/dist/browser/runtime/proxy-frames.js");
const { loadEngineWasm } = await import("/packages/js/editor/dist/browser/runtime/wasm.js");
report({
  ok: rows.every(({ sized, mean, limit }) => sized && mean <= limit),
  convertsColors: (await colorConversion(() => loadEngineWasm(runtimeAssets.wasmUrl))) !== null,
  rows,
});
`;
}

const proxySounds = `
const { BufferTarget, EncodedAudioPacketSource, EncodedPacketSink, EncodedVideoPacketSource, MkvOutputFormat, Mp4OutputFormat, Output } =
  await import("mediabunny");
const AUDIO_RATE = 48000;
const joined = async (format, blobs) => {
  const output = new Output({ format, target: new BufferTarget() });
  const inputs = blobs.map((blob) => new Input({ source: new BlobSource(blob), formats: ALL_FORMATS }));
  const tracks = (await Promise.all(inputs.map((input) => input.getTracks()))).flat();
  const copies = tracks.map((track) => {
    const source = track.isVideoTrack()
      ? new EncodedVideoPacketSource(track.codec) : new EncodedAudioPacketSource(track.codec);
    if (source instanceof EncodedVideoPacketSource) output.addVideoTrack(source);
    else output.addAudioTrack(source, { name: track.name ?? undefined, languageCode: track.languageCode, disposition: track.disposition });
    return async () => {
      const decoderConfig = await track.getDecoderConfig();
      for await (const packet of new EncodedPacketSink(track).packets()) await source.add(packet, { decoderConfig });
      source.close();
    };
  });
  await output.start();
  await Promise.all(copies.map((copy) => copy()));
  await output.finalize();
  for (const input of inputs) input.dispose();
  return new File([/** @type {ArrayBuffer} */ (output.target.buffer)], "joined" + format.fileExtension);
};
const soundOf = async (artifact) => {
  const file = artifact.kind === "blob" ? artifact.blob : artifact.file;
  const view = new DataView(await file.arrayBuffer());
  let at = 12;
  while (view.getUint32(at, false) !== 0x64617461) at += 8 + view.getUint32(at + 4, true);
  const channels = view.getUint16(22, true);
  return Float32Array.from({ length: view.getUint32(at + 4, true) / 4 / channels },
    (_, frame) => view.getFloat32(at + 8 + frame * 4 * channels, true));
};
const listened = async (media, seconds, /** @type {(number | undefined)[]} */ streams) => {
  const errors = [];
  const results = [];
  for (const stream of streams) {
    const editor = createEditor({ document: createDocument({
      schema_version: 1, id: "p", name: "P",
      settings: { width: 128, height: 96, frame_rate: { num: 30, den: 1 }, sample_rate: AUDIO_RATE },
      sources: [], timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [] }] },
    }) });
    const bridge = createBrowserBridge({ editor, runtimeAssets, renderer: "cpu", previewScale: 1,
      onError: (error) => errors.push(String(error)) });
    const canvas = document.createElement("canvas");
    document.body.append(canvas);
    await bridge.bindPreview(canvas);
    const id = await importVideo(bridge, media, media);
    const span = { start: 0, end: seconds * 120000 };
    const placed = editor.dispatch({ type: "clip.insert", trackId: "t", clip: {
      id: "c", source_id: id, timeline_range: span, source_range: span,
      ...(stream === undefined ? {} : { audio: { stream } }),
    } });
    if (placed.ok === false) throw placed.error;
    const heard = async (purpose, media) => {
      await bridge.conform(purpose);
      return soundOf(await bridge.startExport({ media, video: false, container: "wav", output: { kind: "memory" } }).result);
    };
    const original = await heard("export_original", "original");
    await bridge.generateProxy(id, { longEdge: 64 });
    bridge.setPreviewMedia("proxies");
    await bridge.seek(0);
    const reading = bridge.proxyStatus(id).reading;
    const proxy = await heard("export_proxy", "proxies");
    await bridge.play();
    await new Promise((resolve) => setTimeout(resolve, 300));
    bridge.pause();
      await bridge.dispose();
    canvas.remove();
    results.push({ stream, reading, original, proxy });
  }
  const unheard = errors.find((error) => /did not start|could not start/.test(error));
  if (unheard !== undefined) skip("audio-autostart", "audio output did not start in this browser: " + unheard);
  return { errors, results };
};
const energy = (samples) => samples.reduce((sum, value) => sum + value * value, 0);
const apart = (one, other) => energy(one.map((value, at) => value - (other[at] ?? 0)));
`;

export function editorProxySounds() {
  return `${prelude}${proxySounds}
const two = new File([await (await fetch("/tests/corpus/h264-two-sounds.mp4")).blob()], "two.mp4");
const rows = {};
for (const [name, media] of Object.entries({ mp4: two, mkv: await joined(new MkvOutputFormat(), [two]) })) {
  const { errors, results } = await listened(media, 2, [0, 1, undefined]);
  const [tone, noise] = results.map(({ original }) => original);
  rows[name] = {
    errors,
    reading: results.map(({ reading }) => reading),
    near: results.map(({ proxy, original }) => {
      const other = original === tone ? noise : tone;
      return apart(proxy, original) < 0.5 * apart(proxy, other);
    }),
    loud: results.map(({ proxy }) => energy(proxy) > 1),
  };
}
report({
  ok: Object.values(rows).every(({ errors, reading, near, loud }) => errors.length === 0
    && reading.every((media) => media === "proxy") && near.every(Boolean) && loud.every(Boolean)),
  rows,
});
`;
}

export function editorProxyPausedSound() {
  return `${prelude}${proxySounds}
const { pausedSound } = await import("/packages/js/alpha2/test/support/paused-sound.mjs");
const PAUSE = 1.5;
const MILLISECOND = AUDIO_RATE / 1000;
const AAC_BLOCK = 2048;
const { supported: encodesAac } = await AudioEncoder.isConfigSupported(
  { codec: "mp4a.40.2", sampleRate: AUDIO_RATE, numberOfChannels: 1, bitrate: 128000 });
const pictures = await (await fetch("/tests/corpus/h264-1080p.mp4")).blob();
const rows = [];
for (const [name, gap] of /** @type {[string, number][]} */ ([
  ["audio-seek-aac.mp4", 1e-3], ["audio-seek-opus.webm", 0.1], ["audio-mp3-lame.mp3", 1e-3],
])) {
  const bytes = await (await fetch("/tests/corpus/" + name)).arrayBuffer();
  const { file, cutSeconds, endSeconds: withoutPause } = await pausedSound(bytes, "mkv", PAUSE);
  const endSeconds = withoutPause + PAUSE;
  const media = await joined(new Mp4OutputFormat(), [pictures, new Blob([file])]);
  const { errors, results: [{ reading, original, proxy }] } =
    await listened(media, Math.ceil(endSeconds), [undefined]);
  const resumed = Math.round((cutSeconds + PAUSE) * AUDIO_RATE) + 2 * MILLISECOND;
  const after = original.subarray(resumed, Math.floor(endSeconds * AUDIO_RATE) - 2 * MILLISECOND);
  const lags = Array.from({ length: 2 * MILLISECOND + 1 }, (_, at) => at - MILLISECOND);
  const off = Math.min(...lags.map((lag) => apart(after, proxy.subarray(resumed + lag)))) / energy(after);
  const early = Math.round(cutSeconds * AUDIO_RATE) + 2 * MILLISECOND;
  const late = resumed - 4 * MILLISECOND;
  const pause = energy(proxy.subarray(early + AAC_BLOCK, late - AAC_BLOCK));
  const besideSound = energy(proxy.subarray(early, early + AAC_BLOCK)) + energy(proxy.subarray(late - AAC_BLOCK, late));
  rows.push({
    ok: errors.length === 0 && reading === "proxy" && energy(after) > 0.1 && off < gap && pause < 1e-6
      && besideSound < (encodesAac ? 1e-6 * energy(after) : 1e-6),
    name, errors, reading, cutSeconds, endSeconds, loud: energy(after), off, pause, besideSound,
  });
}
report({ ok: rows.every(({ ok }) => ok), rows });
`;
}

export function editorProxyTransparency() {
  return `${prelude}
if (!(await VideoDecoder.isConfigSupported({ codec: "vp09.00.10.08" })).supported)
  skip("webcodecs-video", "this browser does not decode VP9");
const editor = createEditor({ document: createDocument({
  schema_version: 1, id: "p", name: "P",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "red", kind: "generated", generator: { type: "fill",
    paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [
    { id: "below", name: "B", kind: "video", clips: [{ id: "r", source_id: "red",
      timeline_range: { start: 0, end: 40000 }, source_range: { start: 0, end: 40000 } }] },
    { id: "v", name: "V", kind: "video", clips: [] },
  ] },
}) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false, renderer: "cpu", previewScale: 1 });
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const media = await (await fetch("/tests/corpus/vp9-alpha.webm")).blob();
const id = await importVideo(bridge, media, new File([media], "over.webm", { type: "video/webm" }));
const span = { start: 0, end: 40000 };
const placed = editor.dispatch({ type: "clip.insert", trackId: "v",
  clip: { id: "c", source_id: id, timeline_range: span, source_range: span } });
if (placed.ok === false) throw placed.error;
const picture = async () => {
  await bridge.seek(4000);
  const copy = new OffscreenCanvas(canvas.width, canvas.height);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
  context.drawImage(canvas, 0, 0);
  return [...context.getImageData(0, 0, copy.width, copy.height).data];
};
const before = await picture();
const red = before.filter((value, at) => at % 4 === 0 && value > 200).length;
const refused = await bridge.generateProxy(id).then(
  () => "made", (error) => error.code + ": " + error.message);
bridge.setPreviewMedia("proxies");
const after = await picture();
const status = bridge.proxyStatus(id);
await bridge.dispose();
report({
  ok: refused.startsWith("unsupported_media: ") && refused.includes("transparency")
    && red > 0 && before.every((value, at) => value === after[at])
    && status.available === false && status.reading === "original",
  refused, status, red, of: before.length / 4,
});
`;
}

export function editorProxyTimes() {
  return `${prelude}
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
const { EncodedPacketSink } = await import("mediabunny");
if (!(await VideoEncoder.isConfigSupported({ codec: "avc1.640028", width: 64, height: 48 })).supported)
  skip("webcodecs-video", "this browser has no H.264 encoder");
const store = createProxyStore({ wasmUrl: runtimeAssets.wasmUrl });
const pictureTicks = async (file) => {
  const input = new Input({ source: new BlobSource(file), formats: ALL_FORMATS });
  const track = await input.getPrimaryVideoTrack();
  if (!track) throw new Error("no video");
  if (!(await track.canDecode())) skip("webcodecs-video", "this browser does not decode " + track.codec);
  const times = [];
  for await (const { timestamp } of new EncodedPacketSink(track).packets(undefined, undefined, { metadataOnly: true }))
    times.push(Math.round(timestamp * 120000));
  input.dispose();
  return times.sort((one, other) => one - other);
};
const rows = [];
for (const [name, num, den, count, first] of /** @type {[string, number, number, number, number][]} */ ([
  ["frame-rounding-60.webm", 60, 1, 60, 0],
  ["frame-rounding-2997.mkv", 30000, 1001, 60, 0],
  ["frame-rounding-23976.mkv", 24000, 1001, 60, 0],
  ["frame-rounding-30-gop32.mkv", 30, 1, 64, 0],
  ["frame-rounding-late.mkv", 30000, 1001, 60, 60060],
  ["frame-rounding-30-600.mp4", 30, 1, 60, 0],
])) {
  const media = new File([await (await fetch("/tests/corpus/" + name)).blob()], name);
  const off = (times) => Math.max(...times.map((time, frame) => Math.abs(time - first - (frame * 120000 * den) / num)));
  const original = await pictureTicks(media);
  const content_sha256 = await sha256(await media.arrayBuffer());
  const { file } = await store.generate(media, { content_sha256, byte_length: media.size }, { longEdge: 64 });
  const proxy = await pictureTicks(file);
  rows.push({ name, pictures: [original.length, proxy.length, count], originalOff: off(original), proxyOff: off(proxy) });
  await store.remove([content_sha256]);
}
report({
  ok: rows.every(({ pictures: [original, proxy, count], proxyOff }) =>
    original === count && proxy === count && proxyOff <= 3),
  rows,
});
`;
}

export function editorProxyEdits() {
  return `${prelude}
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
if (!(await VideoEncoder.isConfigSupported({ codec: "avc1.640028", width: 128, height: 96 })).supported)
  skip("webcodecs-video", "this browser has no H.264 encoder");
const made = async (name) => {
  const media = await decodableVideo(name);
  const editor = createEditor({ document: createDocument({
    schema_version: 1, id: "p", name: "P",
    settings: { width: 128, height: 96, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [], timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [] }] },
  }) });
  const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false, renderer: "cpu", previewScale: 1 });
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  await bridge.bindPreview(canvas);
  const { assetIds: [id] } = await bridge.importFiles([new File([media], name)]);
  const span = { start: 0, end: 60000 };
  const placed = editor.dispatch({ type: "clip.insert", trackId: "v",
    clip: { id: "c", source_id: id, timeline_range: span, source_range: span } });
  if (placed.ok === false) throw placed.error;
  const error = await bridge.generateProxy(id).then(() => null, ({ code, message, details }) => ({ code, message, details }));
  bridge.setPreviewMedia("proxies");
  await bridge.seek(4000);
  const { available, reading } = bridge.proxyStatus(id);
  const kept = (await bridge.listProxies()).length;
  await bridge.removeProxies((await bridge.listProxies()).map(({ hash }) => hash));
  await bridge.dispose();
  await createProxyStore({ wasmUrl: runtimeAssets.wasmUrl }).remove([await sha256(await media.arrayBuffer())]);
  canvas.remove();
  return { name, error, available, reading, kept };
};
const read = [];
for (const name of ["h264-edit-mid-picture.mp4", "h264-edit-first-offset.mp4", "frame-rounding-30-gop32.mkv"])
  read.push(await made(name));
const refused = await made("h264-edit-gap.mp4");
report({
  ok: read.every(({ error, available, reading, kept }) => !error && available && reading === "proxy" && kept === 1)
    && refused.error?.code === "unsupported_media" && refused.error.message.includes("edit list")
    && refused.kept === 0 && refused.reading === "original",
  read, refused,
});
`;
}

export function editorProxyEncoder() {
  return `${prelude}
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
/** @type {"none" | "works" | "fails"} */
let hardware = "none";
/** @type {any[]} */
let opened = [];
const { supported } = await VideoDecoder.isConfigSupported({ codec: "avc1.640028", hardwareAcceleration: "prefer-software" });
const decoder = supported ? "prefer-software" : "no-preference";
const wrapped = (/** @type {any} */ Native, /** @type {string} */ kind) => class extends Native {
  static async isConfigSupported(/** @type {any} */ config) {
    if (config.bitrateMode === "quantizer") return { supported: true, config };
    if (config.hardwareAcceleration !== "prefer-hardware") return super.isConfigSupported(config);
    if (hardware === "none") return { supported: false, config };
    const { supported } = await super.isConfigSupported({ ...config, hardwareAcceleration: "no-preference" });
    return { supported, config };
  }
  configure(/** @type {any} */ config) {
    const { hardwareAcceleration = "no-preference", codec, bitrateMode } = config;
    opened.push({ kind, hardwareAcceleration, codec: codec.slice(0, 4),
      ...(kind === "encoder" ? { bitrateMode } : {}) });
    if (hardwareAcceleration === "prefer-hardware" && kind === "encoder" && hardware === "fails")
      throw new DOMException("the encoder is busy", "OperationError");
    super.configure({ ...config, hardwareAcceleration: kind === "decoder" ? decoder : "no-preference" });
  }
};
globalThis.VideoEncoder = /** @type {any} */ (wrapped(globalThis.VideoEncoder, "encoder"));
globalThis.VideoDecoder = /** @type {any} */ (wrapped(globalThis.VideoDecoder, "decoder"));
const media = await decodableVideo("h264-1080p.mp4");
const content_sha256 = await sha256(await media.arrayBuffer());
const store = createProxyStore({ wasmUrl: runtimeAssets.wasmUrl });
if (!(await VideoEncoder.isConfigSupported({ codec: "avc1.640028", width: 480, height: 270 })).supported)
  skip("webcodecs-video", "this browser has no H.264 encoder");
/** @type {Record<string, any>} */
const seen = {};
for (const [mode, longEdge] of /** @type {["none" | "works" | "fails", number][]} */ ([
  ["none", 480], ["works", 512], ["fails", 640],
])) {
  hardware = mode;
  opened = [];
  const { record } = await store.generate(media, { content_sha256, byte_length: media.size }, { longEdge });
  seen[mode] = { asked: longEdge, width: record.width, encoders: opened.filter(({ kind }) => kind === "encoder"),
    decoders: opened.filter(({ kind }) => kind === "decoder") };
  await store.remove([content_sha256]);
}
const accelerations = (/** @type {any[]} */ configs) => configs.map(({ hardwareAcceleration }) => hardwareAcceleration);
// mediabunny opens encoders of its own in Firefox before the one that makes the file.
const made = (/** @type {string} */ mode) => seen[mode].encoders.at(-1);
report({
  ok: Object.entries(seen).every(([mode, { asked, width }]) => width === asked
      && made(mode).codec === "avc1" && made(mode).bitrateMode === "variable")
    && made("none").hardwareAcceleration === "no-preference"
    && made("works").hardwareAcceleration === "prefer-hardware"
    && accelerations(seen.works.decoders).includes("prefer-hardware")
    && accelerations(seen.fails.encoders).includes("prefer-hardware")
    && made("fails").hardwareAcceleration === "no-preference",
  ...seen,
});
`;
}

export function editorProxySoftwareDecoder() {
  return `${prelude}${proxyWorker}
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
const media = await decodableVideo("h264-1080p.mp4", "vp9-128.webm");
const content_sha256 = await sha256(await media.arrayBuffer());
let softwareFails = false;
/** @type {string[]} */
let asked = [];
globalThis.VideoDecoder = class extends globalThis.VideoDecoder {
  #error;
  #fails = false;
  constructor(/** @type {VideoDecoderInit} */ init) {
    super(init);
    this.#error = init.error;
  }
  configure(/** @type {VideoDecoderConfig} */ config) {
    const { hardwareAcceleration = "no-preference" } = config;
    asked.push(hardwareAcceleration);
    this.#fails = softwareFails || hardwareAcceleration !== "prefer-software";
    super.configure(config);
  }
  decode(/** @type {EncodedVideoChunk} */ chunk) {
    if (!this.#fails) return super.decode(chunk);
    const failure = new DOMException("no " + asked.at(-1) + " decoder works", "EncodingError");
    setTimeout(() => this.#error(failure), 0);
  }
};
const store = createProxyStore({ wasmUrl: runtimeAssets.wasmUrl });
const make = async (longEdge) => {
  asked = [];
  try {
    const { record } = await store.generate(media, { content_sha256, byte_length: media.size }, { longEdge });
    return { width: record.width, asked };
  } catch (error) {
    return { message: String(error?.message ?? error), asked,
      files: (await proxyFiles()).filter((name) => name.startsWith(content_sha256)) };
  }
};
const falls = await make(96);
await store.remove([content_sha256]);
softwareFails = true;
const fails = await make(64);
report({
  ok: falls.width === 96 && falls.asked.at(-1) === "prefer-software" && falls.asked.includes("no-preference")
    && /no no-preference decoder works/.test(fails.message ?? "") && fails.asked.at(-1) === "prefer-software"
    && fails.files?.length === 0,
  falls, fails,
});
`;
}

export function editorProxyKeepsSound() {
  return `${prelude}
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
const { AudioSampleSink, BufferTarget, EncodedAudioPacketSource, EncodedPacketSink, EncodedVideoPacketSource,
  Mp4OutputFormat, Output } = await import("mediabunny");
const opened = async (blob) => {
  const input = new Input({ source: new BlobSource(blob), formats: ALL_FORMATS });
  return { video: await input.getPrimaryVideoTrack(), audio: await input.getPrimaryAudioTrack() };
};
const corpus = async (name) => (await fetch("/tests/corpus/" + name)).blob();
const joined = async (sound, delay) => {
  const { video } = await opened(await corpus("h264-bt709-copy.mp4"));
  const { audio } = await opened(await corpus(sound));
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
  const tracks = [
    { track: video, source: new EncodedVideoPacketSource("avc"), shift: 0 },
    { track: audio, source: new EncodedAudioPacketSource("aac"), shift: delay },
  ];
  output.addVideoTrack(tracks[0].source);
  output.addAudioTrack(tracks[1].source);
  await output.start();
  await Promise.all(tracks.map(async ({ track, source, shift }) => {
    const decoderConfig = /** @type {any} */ (await track.getDecoderConfig());
    for await (const packet of new EncodedPacketSink(track).packets())
      await source.add(packet.clone({ timestamp: packet.timestamp + shift }), { decoderConfig });
    source.close();
  }));
  await output.finalize();
  return new Blob([output.target.buffer]);
};
const soundOf = async (blob) => {
  const { audio } = await opened(blob);
  const { sampleRate, numberOfChannels } = audio;
  const frames = new Float32Array(Math.ceil(sampleRate * 6) * numberOfChannels);
  let first = null;
  let end = 0;
  for await (const sample of new AudioSampleSink(audio).samples()) {
    const start = Math.round(sample.timestamp * sampleRate);
    const planes = new Float32Array(sample.numberOfFrames * sample.numberOfChannels);
    sample.copyTo(planes, { planeIndex: 0, format: "f32" });
    first ??= start;
    end = start + sample.numberOfFrames;
    if (start >= 0) frames.set(planes.subarray(0, Math.max(0, frames.length - start * numberOfChannels)), start * numberOfChannels);
    sample.close();
  }
  return { codec: audio.codec, sampleRate, numberOfChannels, first: Math.max(0, first ?? 0), end, frames };
};
const store = createProxyStore({ wasmUrl: runtimeAssets.wasmUrl });
const decodesAac = (await AudioDecoder.isConfigSupported({ codec: "mp4a.40.2", sampleRate: 48000, numberOfChannels: 2 })).supported;
if (!decodesAac) skip("webcodecs-audio", "this browser does not decode AAC");
const rows = [];
for (const [name, media] of /** @type {[string, Blob][]} */ ([
  ["starts together", await corpus("h264-bt709-copy.mp4")],
  ["sound longer", await corpus("h264-bt709-audio-longer.mp4")],
  ["picture late", await corpus("late-video.mp4")],
  ["sound late", await joined("audio-seek-aac.mp4", 0.103)],
  ["sound primed twice", await joined("audio-only-aac-priming.m4a", -1024 / 48000)],
  ["5.1", await joined("audio-aac-5.1.mp4", 0)],
  ["HE-AAC v2", await joined("audio-he-aac-v2.m4a", 0)],
])) {
  const original = await soundOf(media);
  const content_sha256 = await sha256(await media.arrayBuffer());
  const { file } = await store.generate(new File([media], name + ".mp4", { type: "video/mp4" }), {
    content_sha256, byte_length: media.size,
    streams: { audio: { sample_rate: original.sampleRate, channels: original.numberOfChannels } },
  });
  const proxy = await soundOf(file);
  let widest = 0;
  for (let at = 0; at < original.frames.length; at += 1)
    widest = Math.max(widest, Math.abs(original.frames[at] - proxy.frames[at]));
  const shape = ({ codec, sampleRate, numberOfChannels, first, end }) => ({ codec, sampleRate, numberOfChannels, first, end });
  rows.push({ name, original: shape(original), proxy: shape(proxy), widest });
  await store.remove([content_sha256]);
}
report({
  ok: rows.every(({ original, proxy, widest }) => JSON.stringify(original) === JSON.stringify(proxy) && widest === 0),
  rows,
});
`;
}

export function editorProxyPcmInPlace() {
  return `${prelude}
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { createProxyStore } = await import("/packages/js/editor/dist/browser/index.js");
const { BufferTarget, EncodedAudioPacketSource, EncodedPacket, EncodedPacketSink, EncodedVideoPacketSource, MovOutputFormat,
  Output } = await import("mediabunny");
globalThis.AudioEncoder = class extends globalThis.AudioEncoder {
  static isConfigSupported = async (/** @type {AudioEncoderConfig} */ config) => ({ supported: false, config });
};
const rate = 48000;
const chunks = [24576, 25600, 25600, 24576, 25600, 25600];
const frames = chunks.reduce((sum, length) => sum + length, 0);
let state = 1;
const noise = Int16Array.from({ length: frames }, () => {
  state = (state * 48271) % 2147483647;
  return (state % 65536) - 32768;
});
const input = new Input({
  source: new BlobSource(await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob()), formats: ALL_FORMATS,
});
const video = await input.getPrimaryVideoTrack();
if (!(await video.canDecode())) skip("webcodecs-video", "this browser does not decode " + video.codec);
const output = new Output({ format: new MovOutputFormat(), target: new BufferTarget() });
const pictures = new EncodedVideoPacketSource("avc");
const sound = new EncodedAudioPacketSource("pcm-s16");
output.addVideoTrack(pictures);
output.addAudioTrack(sound);
await output.start();
const decoderConfig = /** @type {any} */ (await video.getDecoderConfig());
await Promise.all([
  (async () => {
    for await (const packet of new EncodedPacketSink(video).packets()) await pictures.add(packet, { decoderConfig });
    pictures.close();
  })(),
  (async () => {
    let at = 0;
    for (const length of chunks) {
      const bytes = new Uint8Array(noise.slice(at, at + length).buffer);
      await sound.add(new EncodedPacket(bytes, "key", at / rate, length / rate), {
        decoderConfig: { codec: "pcm-s16", numberOfChannels: 1, sampleRate: rate },
      });
      at += length;
    }
    sound.close();
  })(),
]);
await output.finalize();
const original = new Blob([output.target.buffer]);
const content_sha256 = await sha256(await original.arrayBuffer());
const store = createProxyStore({ wasmUrl: runtimeAssets.wasmUrl });
const { file } = await store.generate(new File([original], "pcm.mov", { type: "video/quicktime" }), {
  content_sha256, byte_length: original.size, streams: { audio: { sample_rate: rate, channels: 1 } },
});
const packetsOf = async (blob) => {
  const packets = [];
  const track = await new Input({ source: new BlobSource(blob), formats: ALL_FORMATS }).getPrimaryAudioTrack();
  for await (const packet of new EncodedPacketSink(track).packets()) packets.push(Math.round(packet.duration * rate));
  return packets;
};
const packets = { original: await packetsOf(original), proxy: await packetsOf(file) };
const wrongSamples = async (blob) => {
  const decoder = await MediabunnyAudioDecoder.open("a", new Uint8Array(await blob.arrayBuffer()), wasm);
  try {
    const block = await decoder.refill({ sourceId: "a", startMediaTimeTicks: 0n, endMediaTimeTicks: BigInt(frames * 2.5), generation: 1 }, rate);
    const [plane] = block.channels;
    let wrong = 0;
    for (let at = 0; at < frames; at += 1)
      if (Math.abs(plane[at - Number(block.startSample)] - noise[at] / 32768) > 1e-3) wrong += 1;
    return wrong;
  } finally {
    decoder.close();
  }
};
const wrong = { original: await wrongSamples(original), proxy: await wrongSamples(file) };
await store.remove([content_sha256]);
report({ ok: new Set(packets.original).size > 1 && wrong.original === 0 && wrong.proxy === 0, packets, wrong });
`;
}

export function editorExpiredUrlMainRenderer() {
  return `${prelude}${heldClip}
const url = await heldClip();
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message) });
await bridge.bindPreview(document.createElement("canvas"));
const { assetIds: [id] } = await bridge.importFiles([{ url, name: "clip.mp4" }], { thumbnail: false });
place(editor, id);
await fetch(url + "?fail=1000000&status=403", { method: "POST" });
const seeks = [];
const issues = [];
for (const tick of [0, 40000, 80000]) {
  seeks.push(await bridge.seek(tick).then(String, (/** @type {any} */ error) => String(error?.code)));
  issues.push(bridge.previewIssue);
}
await bridge.seek(0);
await bridge.play();
await new Promise((resolve) => setTimeout(resolve, 500));
const playing = bridge.playing;
bridge.pause();
await fetch(url + "?fail=0", { method: "POST" });
const after = await bridge.seek(40000);
const { previewBackend, previewIssue } = bridge;
await bridge.dispose();
report({
  ok: seeks.filter((seek) => seek !== "false").concat(reported).length === 1 && issues.every((issue) => issue !== null)
    && playing && after && previewIssue === null,
  seeks, issues, playing, after, previewBackend, previewIssue, reported,
});
`;
}

const countedChunks = `
let chunks = 0;
let decoders = 0;
const NativeVideoDecoder = globalThis.VideoDecoder;
globalThis.VideoDecoder = class extends NativeVideoDecoder {
  constructor(init) {
    super(init);
    decoders += 1;
  }
  decode(chunk) {
    chunks += 1;
    return super.decode(chunk);
  }
};
const answers = new BroadcastChannel("chunks");
new BroadcastChannel("ask-chunks").onmessage = () => answers.postMessage({ chunks, decoders });
`;

export function editorSplitDecodesOn() {
  return `${prelude}${workerPreview}${heldClip}
const query = new URL(location.href).searchParams;
const FRAME = 4000;
const CUT = 60;
const from = Number(query.get("from") ?? 220);
const { name: fixture } = await decodableVideo("h264-4k-long-gop.mp4", "vp9-128.webm");
const file = query.get("file") ?? (fixture.endsWith(".webm") ? await heldClip() : "/tests/corpus/" + fixture);
const asking = new BroadcastChannel("ask-chunks");
const answers = new BroadcastChannel("chunks");
const counted = () => new Promise((resolve) => {
  answers.onmessage = ({ data }) => resolve(data);
  asking.postMessage(0);
});
const wrap = URL.createObjectURL(new Blob([${JSON.stringify(countedChunks)}], { type: "text/javascript" }));
const play = async (split) => {
  const entry = URL.createObjectURL(new Blob([
    "import " + JSON.stringify(wrap) + "; import "
      + JSON.stringify(new URL(previewWorker, location.href).href) + ";",
  ], { type: "text/javascript" }));
  const editor = createEditor();
  /** @type {string[]} */
  const reported = [];
  const bridge = createBrowserBridge({
    editor, audio: false,
    runtimeAssets: { ...runtimeAssets, workerFactory: () => {
      const worker = new Worker(entry, { type: "module" });
      worker.addEventListener("message", ({ data }) => replies.push(data));
      return worker;
    } },
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
  });
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  await bridge.bindPreview(canvas);
  const { assetIds: [id] } = await bridge.importFiles([{ url: file, name: "a.mp4" }], { thumbnail: false });
  const clip = (name, start, length) => ({ id: name, source_id: id,
    timeline_range: { start: start * FRAME, end: (start + length) * FRAME },
    source_range: { start: (from + start) * FRAME, end: (from + start + length) * FRAME } });
  const clips = split ? [clip("c1", 0, CUT), clip("c2", CUT, 20)] : [clip("c1", 0, CUT + 20)];
  const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V", clips } });
  if (placed.ok === false) throw placed.error;
  const times = [];
  let before;
  let ahead = 0;
  let due = performance.now();
  for (let frame = 0; frame <= CUT + 5; frame += 1) {
    if (frame === CUT - 32) before = await counted();
    const wait = due - performance.now();
    if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
    due = Math.max(due + 1000 / 30, performance.now());
    const started = performance.now();
    await bridge.seek(frame * FRAME);
    times.push(performance.now() - started);
    ahead = Math.max(ahead, decoders().preparedDecoders);
  }
  const after = await counted();
  const { liveDecoders, idleDecoders, preparedDecoders } = decoders();
  const backend = bridge.previewBackend;
  await bridge.dispose();
  canvas.remove();
  const running = times.slice(CUT - 30, CUT).sort((x, y) => x - y);
  return { split, backend, chunks: after.chunks - before.chunks, opened: after.decoders - before.decoders,
    prepared: ahead, liveDecoders, idleDecoders, preparedDecoders,
    cutMs: Math.round(times[CUT]), usualMs: Math.round(running[15]), reported };
};
const whole = await play(false);
const split = await play(true);
report({ ok: split.opened === 0 && split.prepared === 0 && split.chunks <= whole.chunks + 40 && whole.reported.length + split.reported.length === 0,
  whole, split });
`;
}

const countedOutputs = `
const decoding = { outputs: 0, decoders: 0 };
const BrowserDecoder = globalThis.VideoDecoder;
globalThis.VideoDecoder = class extends BrowserDecoder {
  constructor(/** @type {VideoDecoderInit} */ init) {
    super({ ...init, output: (frame) => { decoding.outputs += 1; init.output(frame); } });
    decoding.decoders += 1;
  }
};
const settled = async () => {
  let last;
  do {
    last = decoding.outputs;
    await new Promise((resolve) => setTimeout(resolve, 250));
  } while (decoding.outputs !== last);
};
`;

export function editorStepBack() {
  return `${countedOutputs}${prelude}
const FRAME = 4000;
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, await (await fetch("/tests/corpus/h264-4k-long-gop.mp4")).blob());
const span = { start: 0, end: 300 * FRAME };
const placed = editor.dispatch({ type: "transaction", commands: [
  { type: "project.update", patch: { settings: {
    width: 1920, height: 1080, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 } } },
  { type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } },
] });
if (placed.ok === false) throw placed.error;
for (let frame = 110; frame <= 130; frame += 1) await bridge.seek(frame * FRAME);
const steps = [];
for (const frame of [129, 128, 127, 128, 129, 130, 131]) {
  await settled();
  const before = { ...decoding };
  const started = performance.now();
  const shown = await bridge.seek(frame * FRAME);
  steps.push({ frame, shown, ms: Math.round(performance.now() - started),
    outputs: decoding.outputs - before.outputs, decoders: decoding.decoders - before.decoders });
}
const backend = bridge.previewBackend;
await bridge.dispose();
report({
  ok: steps.slice(0, 6).every(({ shown, outputs }) => shown && outputs === 0),
  backend, steps,
});
`;
}

export function editorDragTitleLookups() {
  return `${prelude}${workerPreview}
const STEPS = 20;
const { TEXT_DEFAULTS } = await import("/packages/js/editor/dist/index.js");
const FRAME = 4000;
const SECOND = 120000;
const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
const footage = await decodableVideo("h264-bt709-copy.mp4", "vp9-128.webm");
const fontBytes = await (await fetch("/tests/fonts/Alpha2Fixture.ttf")).arrayBuffer();
/** @type {Record<string, any>} */
const seen = {};
for (const [media, titles] of [[40, 15], [120, 50]]) {
  /** @type {string[]} */
  const errors = [];
  requests.length = 0;
  replies.length = 0;
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false, resourceLimit: 256, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker },
    onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
  const canvas = document.createElement("canvas");
  document.body.replaceChildren(canvas);
  await bridge.importFiles(["Brand", "Inter"].map((name) => new File([fontBytes], name + ".ttf")));
  const { assetIds } = await bridge.importFiles(Array.from({ length: media }, (_, index) =>
    new File([footage], "clip " + index + "." + footage.name.split(".").pop(), { type: footage.type })), { contentHash: false, thumbnail: false });
  const clip = (/** @type {string} */ id, /** @type {string} */ source, /** @type {number} */ at) => ({ id, source_id: source,
    timeline_range: { start: at * SECOND, end: at * SECOND + SECOND }, source_range: { start: 0, end: SECOND } });
  const texts = Array.from({ length: titles }, (_, index) => "title" + index);
  const made = editor.dispatch({ type: "transaction", commands: /** @type {any} */ ([
    ...texts.map((id, index) => ({ type: "asset.put",
      asset: { id, kind: "text", name: "Title " + index, contentRevision: 0,
        authoring: { text: { ...TEXT_DEFAULTS, content: "Title number " + index, fontSize: 60 } } },
      source: { id, kind: "image", locator: "browser://" + id } })),
    { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: assetIds.map((id, index) => clip("v" + index, id, index)) } },
    { type: "track.add", track: { id: "t", kind: "video", name: "T", clips: texts.map((id, index) => clip("t" + index, id, index)) } },
  ]) });
  if (made.ok === false) throw made.error;
  await bridge.bindPreview(canvas);
  await bridge.seek(0);
  const drag = async () => {
    const gesture = editor.beginGesture();
    for (let step = 1; step <= STEPS; step += 1) {
      const moved = gesture.update({ type: "clip.move", id: "v" + (media - 1), at: media * SECOND + step * FRAME });
      if (moved.ok === false) throw moved.error;
      await frame();
    }
    gesture.cancel();
    await bridge.seek(0);
  };
  await drag();
  const lists = [Object.keys(editor.document.assets).length, editor.document.project.sources.length];
  const walks = { searches: 0, visited: 0 };
  const find = Array.prototype.find;
  Array.prototype.find = /** @type {any} */ (function (/** @type {any} */ matches, /** @type {any} */ self) {
    if (!lists.includes(this.length)) return find.call(this, matches, self);
    walks.searches += 1;
    return find.call(this, (/** @type {any} */ ...values) => {
      walks.visited += 1;
      return matches.apply(self, values);
    });
  });
  const counted = requests.length;
  await drag();
  const refreshes = (requests.length - counted) / 2;
  const dragged = { ...walks };
  Object.assign(walks, { searches: 0, visited: 0 });
  for (let step = 1; step <= 20; step += 1) await bridge.seek(step * FRAME);
  Array.prototype.find = find;
  seen[media + " media, " + titles + " titles"] = {
    assets: lists[0], refreshes,
    walksPerRefresh: { searches: Math.round(dragged.searches / refreshes), visited: Math.round(dragged.visited / refreshes) },
    walksPerSeek: { searches: Math.round(walks.searches / 20), visited: Math.round(walks.visited / 20) },
    errors: errors.slice(0, 2),
  };
  await bridge.dispose();
  editor.dispose();
}
report({ ok: Object.values(seen).every(({ walksPerRefresh, assets, errors }) => walksPerRefresh.visited <= 10 * assets && errors.length === 0), steps: STEPS, seen });
`;
}

export function effectsPreparedWhileIdle() {
  return `
${prelude}${workerPreview}
const inWorker = await presentsWebgpu();
if (!inWorker) Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const SECOND = 120000;
const EFFECTS = ["alpha2.effect.halftone", "alpha2.effect.emboss", "alpha2.effect.crt"];
const documentOf = (/** @type {string[]} */ effects) => createDocument({
  schema_version: 1, id: "effects", name: "Effects",
  settings: { width: 320, height: 180, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "red", kind: "generated", generator: { type: "fill",
    paint: { type: "solid", color: { red: 0.8, green: 0.3, blue: 0.1, alpha: 1 } } } }],
  compositions: effects.map((id, index) => ({ id: "k" + index, output: "fx", nodes: [
    { id: "clip", op: { type: "clip" } }, { id: "fx", op: { type: "effect", input: "clip", effect: { id, version: 1 } } }] })),
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: Array.from({ length: 4 }, (_, index) => ({
    id: "c" + index, source_id: "red", timeline_range: { start: index * SECOND, end: (index + 1) * SECOND },
    source_range: { start: 0, end: SECOND }, ...(index > 0 && effects[index - 1] ? { composition: { id: "k" + (index - 1) } } : {}) })) }] },
});
const wait = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
const run = async (/** @type {string[]} */ effects, drawnAlone = 0) => {
  /** @type {string[]} */
  const errors = [];
  const editor = createEditor({ document: documentOf(effects) });
  const bridge = createBrowserBridge({ editor, audio: false, renderer: "gpu",
    runtimeAssets: inWorker ? { ...runtimeAssets, workerFactory: recordedWorker } : runtimeAssets,
    onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
  const canvas = document.createElement("canvas");
  document.body.replaceChildren(canvas);
  await bridge.bindPreview(canvas);
  let near = 0;
  const created = async (/** @type {number} */ at) => {
    await bridge.seek(at);
    await wait(300);
    await bridge.seek(at + 4000 * (1 + (near++ % 4)));
    return Number(/** @type {any} */ (bridge.diagnostics)?.pipelineCreation?.created);
  };
  const first = await created(0);
  let idle = first;
  for (let waits = 0; waits < 60 && idle < drawnAlone + effects.length; waits += 1) {
    await wait(100);
    idle = await created(0);
  }
  const drawn = [];
  for (const [index] of effects.entries()) drawn.push(await created((index + 1) * SECOND));
  const row = { backend: bridge.previewBackend, first, idle, drawn, errors };
  await bridge.dispose();
  editor.dispose();
  return row;
};
const none = await run([]);
const three = await run(EFFECTS, none.idle);
report({
  ok: three.drawn.every((created) => created === three.idle) && three.idle >= EFFECTS.length + none.idle
    && none.idle === none.first && three.errors.length === 0 && none.errors.length === 0,
  three, none,
});
`;
}

export function editorSvgWithItsImage() {
  return `
${prelude}${workerPreview}
const inWorker = await presentsWebgpu();
const SECOND = 120000;
const png = async (/** @type {string} */ color) => {
  const canvas = new OffscreenCanvas(8, 8);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (canvas.getContext("2d"));
  context.fillStyle = color;
  context.fillRect(0, 0, 8, 8);
  return new File([await canvas.convertToBlob({ type: "image/png" })], "a.png", { type: "image/png" });
};
const logo = (/** @type {string} */ name) => new File([
  '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="36"><rect width="64" height="36" fill="#00ff00"/>'
  + '<image href="a.png" width="32" height="36" preserveAspectRatio="none"/>'
  + '<text x="40" y="20" font-family="DejaVu Sans" font-size="12">Ag</text></svg>'], name, { type: "image/svg+xml" });
const editor = createEditor({ document: createDocument({ schema_version: 1, id: "p", name: "P",
  settings: { width: 64, height: 36, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 }, sources: [], timeline: { tracks: [] } }) });
/** @type {string[]} */
const errors = [];
const bridge = createBrowserBridge({ editor, audio: false, waveforms: false,
  runtimeAssets: { ...runtimeAssets, ...(inWorker ? { workerFactory: recordedWorker } : {}),
    extensionsWorkerFactory: () => new Worker("/worker-modules/packages/js/editor/dist/browser/extensions-worker-entry.js", { type: "module" }) },
  onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
const ids = [];
for (const [name, resources] of /** @type {const} */ ([
  ["red.svg", { "a.png": await png("#ff0000") }], ["blue.svg", { "a.png": await png("#0000ff") }], ["alone.svg", undefined],
])) ids.push((await bridge.importFiles([logo(name)], { resources })).assetIds[0]);
const placed = editor.dispatch({ type: "track.add", track: { id: "t", kind: "video", name: "T", clips: ids.map((id, index) => ({
  id: "c" + index, source_id: id, timeline_range: { start: index * SECOND / 4, end: (index + 1) * SECOND / 4 },
  source_range: { start: 0, end: SECOND / 4 } })) } });
if (placed.ok === false) throw placed.error;
const canvas = document.createElement("canvas");
document.body.replaceChildren(canvas);
await bridge.bindPreview(canvas);
const colorsOf = (/** @type {CanvasImageSource & { width: number, height: number }} */ picture) => {
  const copy = new OffscreenCanvas(64, 36);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
  context.drawImage(picture, 0, 0, 64, 36);
  return [8, 34].map((x) => [...context.getImageData(x, 4, 1, 1).data]
    .slice(0, 3).map((value) => (value > 200 ? "f" : value < 60 ? "0" : "?")).join(""));
};
const shown = async () => {
  const seen = [];
  for (const index of ids.keys()) {
    await bridge.seek(index * SECOND / 4 + 4000);
    seen.push(colorsOf(canvas).join(" "));
  }
  return seen;
};
const missing = () => ids.map((id) => (bridge.getAsset(id)?.report?.diagnostics ?? []).map(({ kind }) => kind).sort().join(","));
const before = { shown: await shown(), missing: missing(),
  thumbnails: ids.map((id) => bridge.getAsset(id)?.thumbnail?.dataUrl) };
const fontBytes = await (await fetch("/tests/fonts/Alpha2Fixture.ttf")).arrayBuffer();
await bridge.importFiles([new File([fontBytes], "Lettering.ttf")]);
for (let waits = 0; waits < 100 && missing().some((kinds) => kinds.includes("missing_font")); waits += 1)
  await new Promise((resolve) => setTimeout(resolve, 100));
const after = { shown: await shown(), missing: missing() };
const native = (await bridge.nativeAssets()).filter(({ kind }) => kind === "resources")
  .map(({ id, name, locator }) => [ids.indexOf(id), name, locator].join(" "));
const artifact = await bridge.startExport({ container: "webm", videoCodec: "vp9", videoQuality: "high", output: { kind: "memory" } }).result;
const { MediabunnyVideoDecoder } = await import("alpha2/mediabunny");
const headers = await loadHeaderReader();
// VideoToolbox decodes no VP9 picture under 64 rows, so only a reader that falls back to software opens this file.
const decoder = await MediabunnyVideoDecoder.open("export", /** @type {any} */ (artifact).blob, headers);
const exported = [];
for (const index of ids.keys()) {
  const { frame } = await decoder.refill({ sourceId: "export", mediaTimeTicks: BigInt(index * SECOND / 4 + 4000), reason: "seek", generation: 0 });
  exported.push(colorsOf(/** @type {any} */ (frame)).join(" "));
  frame.close();
}
decoder.close();
const backend = bridge.previewBackend;
await bridge.dispose();
editor.dispose();
const pictures = ["f00 0f0", "00f 0f0", "0f0 0f0"].join();
report({
  ok: [before.shown, after.shown, exported].every((seen) => seen.join() === pictures)
    && before.missing.join(" ") === "missing_font missing_font missing_font,missing_image" && after.missing.join(" ").trim() === "missing_image"
    && new Set(before.thumbnails).size === 3 && native.join() === "0 a.png a.png,1 a.png a.png"
    && (backend === "worker") === inWorker && errors.length === 0,
  backend, before: { ...before, thumbnails: new Set(before.thumbnails).size }, after, native, exported, errors,
});
`;
}

export function editorStillsStandUpright() {
  return `
${prelude}${workerPreview}
const inWorker = await presentsWebgpu();
const SECOND = 120000;
const SHOWN = ["ab cd", "ba dc", "dc ba", "cd ab", "ac bd", "ca db", "db ca", "bd ac"];
const COLORS = { a: [255, 0, 0], b: [0, 255, 0], c: [0, 0, 255], d: [255, 255, 255] };
const drawing = new OffscreenCanvas(64, 32);
const context = /** @type {OffscreenCanvasRenderingContext2D} */ (drawing.getContext("2d"));
for (const [index, color] of Object.values(COLORS).entries()) {
  context.fillStyle = "rgb(" + color.join(" ") + ")";
  context.fillRect((index % 2) * 32, index > 1 ? 16 : 0, 32, 16);
}
const bytesOf = async (/** @type {string} */ type) => {
  const blob = await drawing.convertToBlob({ type, quality: 1 });
  return blob.type === type ? new Uint8Array(await blob.arrayBuffer()) : null;
};
const latin = (/** @type {string} */ text) => Uint8Array.from(text, (letter) => letter.charCodeAt(0));
const uint32 = (/** @type {number} */ value, little = false) => {
  const bytes = new Uint8Array(4);
  new DataView(bytes.buffer).setUint32(0, value, little);
  return bytes;
};
const join = (/** @type {(Uint8Array | string)[]} */ ...parts) =>
  new Uint8Array(parts.flatMap((part) => [...(typeof part === "string" ? latin(part) : part)]));
const crc32 = (/** @type {Uint8Array} */ bytes) => {
  let crc = -1;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
  }
  return ~crc >>> 0;
};
const exifOf = (/** @type {number} */ orientation, /** @type {string} */ prefix) =>
  join(prefix, "II*\\0\\x08\\0\\0\\0\\x01\\0\\x12\\x01\\x03\\0\\x01\\0\\0\\0", Uint8Array.of(orientation), "\\0\\0\\0\\0\\0\\0\\0");
const pngWith = (/** @type {Uint8Array} */ png, /** @type {Uint8Array} */ exif) =>
  join(png.subarray(0, 33), uint32(exif.length), "eXIf", exif, uint32(crc32(join("eXIf", exif))), png.subarray(33));
const webpWith = (/** @type {Uint8Array} */ webp, /** @type {Uint8Array} */ exif) => {
  const first = String.fromCharCode(...webp.subarray(12, 16));
  const body = join("WEBP", ...(first === "VP8X" ? [] : ["VP8X", uint32(10, true), Uint8Array.of(0x18, 0, 0, 0, 63, 0, 0, 31, 0, 0)]),
    webp.subarray(12), "EXIF", uint32(exif.length, true), exif);
  if (first === "VP8X") body[12] |= 8;
  return join("RIFF", uint32(body.length, true), body);
};
const PREFIX = "Exif\\0\\0";
const png = /** @type {Uint8Array} */ (await bytesOf("image/png"));
const webp = await bytesOf("image/webp");
/** @type {{ type: string, orientation: number, bytes: Uint8Array }[]} */
const stills = [
  ...SHOWN.map((_, index) => ({ type: "png", orientation: index + 1, bytes: pngWith(png, exifOf(index + 1, PREFIX)) })),
  { type: "png", orientation: 6, bytes: pngWith(png, exifOf(6, "")) },
  ...(webp ? ["", PREFIX].map((prefix) => ({ type: "webp", orientation: 6, bytes: webpWith(webp, exifOf(6, prefix)) })) : []),
];
const editor = createEditor({ document: createDocument({ schema_version: 1, id: "p", name: "P",
  settings: { width: 64, height: 64, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 }, sources: [], timeline: { tracks: [] } }) });
/** @type {string[]} */
const errors = [];
const bridge = createBrowserBridge({ editor, audio: false, waveforms: false,
  runtimeAssets: { ...runtimeAssets, ...(inWorker ? { workerFactory: recordedWorker } : {}) },
  onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
const ids = [];
for (const [index, { type, bytes }] of stills.entries())
  ids.push((await bridge.importFiles([new File([/** @type {any} */ (bytes)], index + "." + type, { type: "image/" + type })])).assetIds[0]);
const placed = editor.dispatch({ type: "track.add", track: { id: "t", kind: "video", name: "T", clips: ids.map((id, index) => ({
  id: "c" + index, source_id: id, timeline_range: { start: index * SECOND / 4, end: (index + 1) * SECOND / 4 },
  source_range: { start: 0, end: SECOND / 4 } })) } });
if (placed.ok === false) throw placed.error;
const canvas = document.createElement("canvas");
document.body.replaceChildren(canvas);
await bridge.bindPreview(canvas);
const rows = [];
for (const [index, { type, orientation }] of stills.entries()) {
  await bridge.seek(index * SECOND / 4 + 4000);
  const copy = new OffscreenCanvas(64, 64);
  const read = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
  read.drawImage(canvas, 0, 0, 64, 64);
  const corner = (/** @type {number} */ x, /** @type {number} */ y) => {
    const pixel = read.getImageData(x, y, 1, 1).data;
    return Object.entries(COLORS).find(([, color]) => color.every((value, channel) => Math.abs(value - pixel[channel]) < 40))?.[0] ?? "?";
  };
  const [x, y] = orientation < 5 ? [16, 24] : [24, 16];
  const shown = corner(x, y) + corner(63 - x, y) + " " + corner(x, 63 - y) + corner(63 - x, 63 - y);
  const { width, height } = /** @type {any} */ (bridge.getAsset(ids[index]));
  const size = width + "x" + height;
  rows.push({ type, orientation, shown, size,
    ok: shown === SHOWN[orientation - 1] && size === (orientation < 5 ? "64x32" : "32x64") });
}
await bridge.dispose();
editor.dispose();
report({ ok: rows.every(({ ok }) => ok) && errors.length === 0, rows, webp: webp !== null, errors });
`;
}

export function rendererOversizedProject({ webgpu, webgl2Opens }) {
  return `
const LIMIT = 8192;
const [WIDTH, HEIGHT] = [11520, 1080];
const { MAX_TEXTURE_SIZE, MAX_VERTEX_ATTRIBS } = WebGL2RenderingContext;
const UNMASKED_RENDERER = 0x9246;
const getParameter = WebGL2RenderingContext.prototype.getParameter;
WebGL2RenderingContext.prototype.getParameter = function (name) {
  if (name === MAX_TEXTURE_SIZE) return LIMIT;
  if (name === MAX_VERTEX_ATTRIBS && !${webgl2Opens}) return 8;
  if (name === UNMASKED_RENDERER) return "ANGLE (ARM, Mali-G57, OpenGL ES 3.2)";
  return getParameter.call(this, name);
};
if (${webgpu}) {
  if (!(await navigator.gpu?.requestAdapter())) skip("webgpu", "no WebGPU adapter");
  Object.defineProperty(GPUSupportedLimits.prototype, "maxTextureDimension2D", { get: () => LIMIT });
  Object.defineProperty(GPUAdapter.prototype, "info", { get: () => ({
    vendor: "arm", architecture: "valhall", device: "", description: "", isFallbackAdapter: false }) });
} else {
  if (!new OffscreenCanvas(1, 1).getContext("webgl2")) skip("webgl2", "no WebGL2 context");
  Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
}
${prelude}
const { WebEffectRegistry, default: init } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const { createRenderer } = await import("/packages/js/alpha2/dist/renderer-choice.js");
const failureOf = (/** @type {any} */ error) => ({ code: error?.code ?? null, message: String(error?.message ?? error) });
const made = async (/** @type {any} */ surface, /** @type {any} */ mode) => {
  try {
    const { wasm, choice } = await createRenderer(/** @type {any} */ (WebEffectRegistry), surface, mode);
    /** @type {any} */ (wasm).free();
    return choice;
  } catch (error) {
    return failureOf(error);
  }
};
const htmlCanvas = (/** @type {number} */ width, /** @type {number} */ height) =>
  Object.assign(document.createElement("canvas"), { width, height });
/** @type {Record<string, any>} */
const choices = {
  large: await made(new OffscreenCanvas(WIDTH, HEIGHT), "auto"),
  largeOnPage: await made(htmlCanvas(WIDTH, HEIGHT), "auto"),
  largeOnGpu: await made(new OffscreenCanvas(WIDTH, HEIGHT), "gpu"),
  largeOnCpu: await made(new OffscreenCanvas(WIDTH, HEIGHT), "cpu"),
  small: await made(new OffscreenCanvas(1920, 1080), "auto"),
  smallOnPage: await made(htmlCanvas(1920, 1080), "auto"),
};
const span = { start: 0, end: 8000 };
/** @type {string[]} */
const reported = [];
const editor = createEditor({ document: createDocument({
  schema_version: 1, id: "wide", name: "Wide",
  settings: { width: WIDTH, height: HEIGHT, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "red", kind: "generated", generator: { type: "fill",
    paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [
    { id: "c", source_id: "red", timeline_range: span, source_range: span }] }] },
}) });
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false, renderer: "auto",
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message) });
/** @type {any} */
let preview;
/** @type {any} */
let exported;
try {
  const canvas = document.createElement("canvas");
  await bridge.bindPreview(canvas);
  const drawn = await bridge.seek(4000);
  const copy = /** @type {OffscreenCanvasRenderingContext2D} */ (new OffscreenCanvas(1, 1).getContext("2d"));
  copy.drawImage(canvas, canvas.width >> 1, canvas.height >> 1, 1, 1, 0, 0, 1, 1);
  preview = { drawn, size: [canvas.width, canvas.height], pixel: [...copy.getImageData(0, 0, 1, 1).data],
    renderer: bridge.capabilities.renderer?.renderer ?? null };
} catch (error) {
  preview = failureOf(error);
}
try {
  await bridge.conform("export_original");
  const artifact = await bridge.startExport({ container: "webm", videoCodec: "vp9", videoQuality: "very-low", output: { kind: "memory" } }).result;
  exported = { frames: artifact.report.frames, renderer: /** @type {any} */ (artifact.report.renderer)?.renderer ?? null };
} catch (error) {
  exported = failureOf(error);
}
await bridge.dispose();
editor.dispose();
const small = ${webgl2Opens} ? "gpu" : "cpu";
const { canEncodeVideo } = await import("mediabunny");
const encodes = await canEncodeVideo("vp9", { width: WIDTH, height: HEIGHT, bitrate: 1_000_000 });
const drawsRight = choices.large.renderer === "cpu" && choices.largeOnPage.renderer === "cpu" && choices.largeOnCpu.renderer === "cpu"
    && choices.largeOnGpu.code === (${webgl2Opens} ? "INVALID_INPUT" : "GPU_INIT_FAILED")
    && choices.small.renderer === small && choices.smallOnPage.renderer === small
    && preview.drawn === true && preview.renderer === "cpu" && String(preview.pixel) === "255,0,0,255";
if (drawsRight && !encodes && exported.code === "INVALID_INPUT")
  skip("webcodecs-large-encode", "this browser encodes no VP9 at " + WIDTH + "x" + HEIGHT, { choices, preview, exported });
report({
  ok: drawsRight && exported.frames === 2 && exported.renderer === "cpu",
  choices, preview, exported, reported,
});
`;
}

// Chrome and Firefox keep `WebGL2RenderingContext` when they refuse every context.
export function exportWithoutAnyGpu() {
  return `
const withoutGpu = (/** @type {boolean} */ lacksWebgl2) => {
  Object.defineProperty(Object.getPrototypeOf(navigator), "gpu", { configurable: true, get: () => undefined });
  const { getContext } = OffscreenCanvas.prototype;
  OffscreenCanvas.prototype.getContext = function (/** @type {any[]} */ ...asked) {
    return asked[0] === "webgl2" ? null : getContext.apply(this, /** @type {any} */ (asked));
  };
  if (lacksWebgl2) Reflect.deleteProperty(globalThis, "WebGL2RenderingContext");
};
const origin = location.origin;
const inWorker = async (/** @type {boolean} */ lacksWebgl2, /** @type {string} */ mode) => {
  const source = \`
(\${withoutGpu})(\${lacksWebgl2});
const { default: init, WebEffectRegistry } = await import("\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js");
const { createWasmRenderWorkerHost, installRenderWorker } = await import("\${origin}/packages/js/alpha2/dist/worker.js");
await init();
const project = await fetch("\${origin}/tests/cases/host-parity-project.json").then((response) => response.text());
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, project, { renderer: "\${mode}" }));
self.postMessage({ type: "test-ready" });
\`;
  const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
  await new Promise((resolve, reject) => {
    worker.addEventListener("message", (event) => { if (event.data?.type === "test-ready") resolve(null); });
    worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
  });
  const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
  const { classifyBrowserFailure } = await import("/packages/js/alpha2/dist/export-failure.js");
  const backend = new WorkerRenderBackend(worker);
  try {
    await backend.initialize(new OffscreenCanvas(64, 48));
    return { renderer: backend.rendererChoice?.renderer ?? null };
  } catch (error) {
    const { code, resource } = classifyBrowserFailure(error, { phase: "prepare" });
    return { error: /** @type {any} */ (error)?.code ?? null, code, resource };
  } finally {
    backend.dispose();
  }
};
const worker = {
  refused: await inWorker(false, "gpu"),
  lacking: await inWorker(true, "gpu"),
  auto: await inWorker(true, "auto"),
};
${prelude}
const span = { start: 0, end: 8000 };
const document_ = createDocument({
  schema_version: 1, id: "none", name: "None",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "red", kind: "generated", generator: { type: "fill",
    paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [
    { id: "c", source_id: "red", timeline_range: span, source_range: span }] }] },
});
const exported = async (/** @type {"gpu" | "auto"} */ renderer) => {
  const editor = createEditor({ document: document_ });
  const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false, renderer });
  await bridge.conform("export_original");
  const job = bridge.startExport({ container: "webm", videoCodec: "vp9", videoQuality: "very-low", output: { kind: "memory" } });
  /** @type {any} */
  const ended = await job.result.catch((/** @type {any} */ error) => ({ error: error?.code ?? null }));
  const seen = {
    tries: job.attempts.length,
    failure: job.attempts.map(({ failure }) => failure && [failure.code, failure.resource, failure.phase].join(" ")),
    error: ended.error ?? null,
    drawnOn: ended.report?.renderer?.renderer ?? null,
  };
  await bridge.dispose();
  editor.dispose();
  return seen;
};
withoutGpu(false);
const refused = await exported("gpu");
withoutGpu(true);
const lacking = await exported("gpu");
const auto = await exported("auto");
const permanent = "INVALID_INPUT gpu prepare";
report({
  ok: lacking.tries === 1 && lacking.error === "GPU_INIT_FAILED" && lacking.failure[0] === permanent
    && refused.tries === 3 && refused.error === "GPU_INIT_FAILED" && refused.failure.every((failure) => failure === "UNKNOWN unknown prepare")
    && auto.tries === 1 && auto.drawnOn === "cpu"
    && worker.lacking.error === "GPU_INIT_FAILED" && worker.lacking.code === "INVALID_INPUT" && worker.lacking.resource === "gpu"
    && worker.refused.error === "GPU_INIT_FAILED" && worker.refused.code === "UNKNOWN" && worker.auto.renderer === "cpu",
  lacking, refused, auto, worker,
});
`;
}

export function editorOpenSecondProject() {
  return `${prelude}
const { createEmptyDocument, parseDocument, serializeDocument } = await import("/packages/js/editor/dist/index.js");
const { CanvasSink } = await import("mediabunny");
const SIZE = { width: 128, height: 72 };
const span = { start: 0, end: 60000 };
const COLORS = { red: [1, 0, 0], blue: [0, 0, 1] };
const meanOf = (/** @type {any} */ canvas) => {
  const copy = new OffscreenCanvas(1, 1);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
  context.drawImage(canvas, 0, 0, 1, 1);
  return Array.from(context.getImageData(0, 0, 1, 1).data.subarray(0, 3));
};
const nearest = (/** @type {number[]} */ [red, , blue]) => (red > 180 && blue < 60 ? "red" : blue > 180 && red < 60 ? "blue" : "neither");
const bridgeFor = (/** @type {any} */ editor) => createBrowserBridge({ editor, runtimeAssets, audio: false, waveforms: false });
const clipOf = async (/** @type {"red" | "blue"} */ name) => {
  const [red, green, blue] = COLORS[name];
  const editor = createEditor({ document: createDocument({
    ...createEmptyDocument(SIZE).project,
    sources: [{ id: "fill", kind: "generated", generator: { type: "fill",
      paint: { type: "solid", color: { red, green, blue, alpha: 1 } } } }],
    timeline: { tracks: [{ id: "v", kind: "video", name: "V", clips: [
      { id: "c", source_id: "fill", timeline_range: span, source_range: span }] }] },
  }) });
  const bridge = bridgeFor(editor);
  await bridge.conform("export_original");
  const artifact = /** @type {any} */ (await bridge.startExport({ ...(await exportFormat(bridge)), output: { kind: "memory" } }).result);
  await bridge.dispose();
  editor.dispose();
  return new File([artifact.blob], name + (/webm/.test(artifact.blob.type) ? ".webm" : ".mp4"), { type: artifact.blob.type });
};
const files = { red: await clipOf("red"), blue: await clipOf("blue") };
const project = (/** @type {string} */ name) => ({
  ...createEmptyDocument(SIZE).project, id: name, name,
  sources: [{ id: "s1", kind: /** @type {const} */ ("video"), locator: name }],
  timeline: { tracks: [{ id: "v", kind: /** @type {const} */ ("video"), name: "V", clips: [
    { id: "c", source_id: "s1", timeline_range: span, source_range: span }] }] },
});
const making = createEditor({ document: createDocument(project("blue")) });
const maker = bridgeFor(making);
await maker.relink("s1", files.blue);
const saved = serializeDocument(making.document);
await maker.dispose();
making.dispose();

const editor = createEditor({ document: createDocument(project("red")) });
const bridge = bridgeFor(editor);
const canvas = document.createElement("canvas");
document.body.replaceChildren(canvas);
await bridge.bindPreview(canvas);
await bridge.relink("s1", files.red);
await bridge.seek(0);
const first = { shown: nearest(meanOf(canvas)), revision: editor.document.assets.s1.contentRevision };
const second = parseDocument(saved);
const sameNumber = second.assets.s1.contentRevision === first.revision;
editor.open(second);
const unlinked = {
  seek: await codeOf(bridge.seek(0)),
  ready: (await bridge.conform("export_original")).ready,
  exported: await codeOf((async () => bridge.startExport({ output: { kind: "memory" } }).result)()),
};
await bridge.relink("s1", files.blue);
await bridge.seek(0);
const shown = nearest(meanOf(canvas));
await bridge.conform("export_original");
const artifact = /** @type {any} */ (await bridge.startExport({ ...(await exportFormat(bridge)), output: { kind: "memory" } }).result);
const input = new Input({ source: new BlobSource(artifact.blob), formats: ALL_FORMATS });
const track = /** @type {any} */ (await input.getPrimaryVideoTrack());
const picture = await new CanvasSink(track).getCanvas(0);
const exported = nearest(meanOf(picture?.canvas));
input.dispose();
report({
  ok: first.shown === "red" && sameNumber && unlinked.seek === "missing_asset" && !unlinked.ready
    && unlinked.exported === "conform_failed" && shown === "blue" && exported === "blue",
  first, sameNumber, unlinked, shown, exported,
});
await bridge.dispose();
editor.dispose();
`;
}

export function editorOfflineFont() {
  return `${prelude}
const { createEmptyDocument, parseDocument, serializeDocument } = await import("/packages/js/editor/dist/index.js");
const span = { start: 0, end: 60000 };
const read = async (/** @type {string} */ name) =>
  new Uint8Array(await (await fetch("/tests/fonts/" + name + ".ttf")).arrayBuffer());
const fonts = [{ id: "fallback", name: "Fallback", bytes: await read("Alpha2FixtureStyles"), faceIndex: 0 }];
const font = new File([await read("Alpha2Fixture")], "Brand.ttf");
const pixels = (/** @type {HTMLCanvasElement} */ canvas) => {
  const copy = new OffscreenCanvas(canvas.width, canvas.height);
  const context = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
  context.drawImage(canvas, 0, 0);
  return context.getImageData(0, 0, canvas.width, canvas.height).data;
};
const differing = (/** @type {Uint8ClampedArray} */ a, /** @type {Uint8ClampedArray} */ b) =>
  a.reduce((count, value, index) => count + (Math.abs(value - b[index]) > 40 ? 1 : 0), 0);
const open = async (/** @type {any} */ document_) => {
  /** @type {string[]} */
  const errors = [];
  const editor = createEditor({ document: document_ });
  const bridge = createBrowserBridge({ editor, audio: false, waveforms: false, previewScale: 1,
    runtimeAssets: { ...runtimeAssets, fonts }, onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
  const canvas = document.createElement("canvas");
  document.body.replaceChildren(canvas);
  await bridge.bindPreview(canvas);
  await bridge.seek(0);
  return { editor, bridge, canvas, errors };
};
const exported = async (/** @type {any} */ bridge) =>
  (await bridge.startExport({ ...(await exportFormat(bridge)), output: { kind: "memory" } }).result).report;
const first = await open(createDocument({
  ...createEmptyDocument({ width: 160, height: 90 }).project,
  sources: [{ id: "title", kind: "generated", generator: { type: "text", text: "HIHIHI",
    style: { font_family: "DejaVu Sans", font_size: 0.3, anchor: { x: 0.5, y: 0.5 }, position: { x: 0.5, y: 0.5 } } } }],
  timeline: { tracks: [{ id: "v", kind: "video", name: "V", clips: [
    { id: "c", source_id: "title", timeline_range: span, source_range: span }] }] },
}));
const inFallback = pixels(first.canvas);
const { assetIds: [id] } = await first.bridge.importFiles([font]);
await first.bridge.seek(0);
const inFont = pixels(first.canvas);
const saved = serializeDocument(first.editor.document);
await first.bridge.dispose();
first.editor.dispose();

const { editor, bridge, canvas, errors } = await open(parseDocument(saved));
const offline = {
  sameAsFallback: differing(inFallback, pixels(canvas)) === 0,
  issue: bridge.previewIssue,
  ready: (await bridge.conform("export_original")).ready,
  exported: await codeOf((async () => exported(bridge))()),
};
await bridge.relink(id, font);
await bridge.seek(0);
const linked = {
  sameAsFont: differing(inFont, pixels(canvas)) === 0,
  issue: bridge.previewIssue,
  ready: (await bridge.conform("export_original")).ready,
  unmatched: (await exported(bridge)).unmatchedFontFamilies,
};
editor.undo();
const removed = editor.dispatch({ type: "asset.remove", id });
if (removed.ok === false) throw removed.error;
await bridge.seek(0);
const without = {
  issue: bridge.previewIssue,
  ready: (await bridge.conform("export_original")).ready,
  unmatched: (await exported(bridge)).unmatchedFontFamilies,
};
report({
  ok: differing(inFallback, inFont) > 0 && offline.sameAsFallback && /Brand/.test(offline.issue ?? "")
    && !offline.ready && offline.exported === "missing_asset" && linked.sameAsFont && linked.issue === null
    && linked.ready && linked.unmatched.length === 0 && without.issue === null && without.ready
    && without.unmatched.join() === "DejaVu Sans" && errors.length === 0,
  offline, linked, without, errors,
});
await bridge.dispose();
editor.dispose();
`;
}

export function editorTitlePictureSize() {
  return `${prelude}${workerPreview}
const { createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const TITLES = 8;
const span = { start: 0, end: 240000 };
/** @type {Record<string, any>} */
const seen = {};
for (const [width, height] of [[1920, 1080], [3840, 2160]]) {
  /** @type {string[]} */
  const errors = [];
  /** @type {(index: number, text: string) => import("/packages/js/editor/dist/index.js").Command} */
  const put = (index, text) => ({ type: "asset.put",
    asset: { id: "title" + index, kind: "text", name: "Title " + index, contentRevision: 0,
      authoring: { text: { content: text, fontSize: Math.round(height / 9), fontFamily: "monospace", color: "#ffffff" } } },
    source: { id: "title" + index, kind: "image", locator: "browser://title" + index } });
  const editor = createEditor({ document: createEmptyDocument({ width, height }) });
  const made = editor.dispatch({ type: "transaction", commands: Array.from({ length: TITLES }, (_, index) => [
    put(index, "Lower third no. " + (10 + index)),
    /** @type {import("/packages/js/editor/dist/index.js").Command} */
    ({ type: "track.add", track: { id: "t" + index, kind: "video", name: "T" + index, clips: [
      { id: "c" + index, source_id: "title" + index, timeline_range: span, source_range: span }] } }),
  ]).flat() });
  if (made.ok === false) throw made.error;
  const bridge = createBrowserBridge({ editor, audio: false, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker },
    onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
  const canvas = document.createElement("canvas");
  document.body.replaceChildren(canvas);
  await bridge.bindPreview(canvas);
  await bridge.seek(0);
  const kept = decoders().cachedRasterBytes;
  const own = Array.from({ length: TITLES }, (_, index) => /** @type {any} */ (bridge.getAsset("title" + index)).raster.rgba8.byteLength)
    .reduce((sum, bytes) => sum + bytes, 0);
  const look = async () => {
    const copy = new OffscreenCanvas(width, height);
    const context = /** @type {OffscreenCanvasRenderingContext2D} */ (copy.getContext("2d"));
    context.drawImage(canvas, 0, 0, width, height);
    return context.getImageData(0, 0, width, height).data;
  };
  const before = await look();
  const changed = editor.dispatch(put(TITLES - 1, "Lower third no. 88"));
  if (changed.ok === false) throw changed.error;
  await bridge.seek(0);
  const after = await look();
  const same = before.every((value, index) => value === after[index]);
  seen[width + "x" + height] = { backend: bridge.previewBackend, kept, own, canvases: TITLES * width * height * 4, sameAfterEdit: same, errors };
  await bridge.dispose();
  editor.dispose();
}
report({
  ok: Object.values(seen).every(({ kept, own, sameAfterEdit, errors }) => kept === own && !sameAfterEdit && errors.length === 0),
  titles: TITLES, seen,
});
`;
}

export function editorTitleThumbnailPerStep() {
  return `${prelude}${workerPreview}
const { createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const STEPS = 30;
let pictures = 0;
const toDataURL = HTMLCanvasElement.prototype.toDataURL;
HTMLCanvasElement.prototype.toDataURL = function (/** @type {any[]} */ ...values) {
  pictures += 1;
  return toDataURL.apply(this, /** @type {any} */ (values));
};
const span = { start: 0, end: 240000 };
/** @type {Record<string, any>} */
const seen = {};
for (const [width, height] of [[1920, 1080], [3840, 2160]])
  for (const inWorker of [true, false]) {
    /** @type {string[]} */
    const errors = [];
    /** @type {(step: number) => import("/packages/js/editor/dist/index.js").Command} */
    const put = (step) => ({ type: "asset.put", asset: { id: "t", kind: "text", name: "Title", contentRevision: 0,
      authoring: { text: { content: "Lower third no. 10 " + String(step).padStart(2, "0"), fontSize: Math.round(height / 9), fontFamily: "sans-serif", color: "#ffffff" } } },
      source: { id: "t", kind: "image", locator: "browser://t" } });
    const editor = createEditor({ document: createEmptyDocument({ width, height }) });
    const made = editor.dispatch({ type: "transaction", commands: [put(0), { type: "track.add", track: { id: "v", kind: "video", name: "V",
      clips: [{ id: "c", source_id: "t", timeline_range: span, source_range: span }] } }] });
    if (made.ok === false) throw made.error;
    const bridge = createBrowserBridge({ editor, audio: false, runtimeAssets: inWorker ? { ...runtimeAssets, workerFactory: recordedWorker } : runtimeAssets,
      onError: (/** @type {any} */ error) => errors.push(String(error?.message ?? error)) });
    const canvas = document.createElement("canvas");
    document.body.replaceChildren(canvas);
    await bridge.bindPreview(canvas);
    await bridge.seek(0);
    pictures = 0;
    const gesture = editor.beginGesture();
    for (let step = 1; step <= STEPS; step += 1) {
      const changed = gesture.update(put(step));
      if (changed.ok === false) throw changed.error;
      await bridge.seek(0);
    }
    const unread = pictures;
    const read = bridge.getAsset("t")?.thumbnail;
    const again = bridge.getAsset("t")?.thumbnail;
    gesture.cancel();
    seen[width + "x" + height + " " + bridge.previewBackend] = { unread, made: pictures - unread, same: read === again,
      png: String(read && "dataUrl" in read ? read.dataUrl : null).startsWith("data:image/png;base64,"), errors };
    await bridge.dispose();
    editor.dispose();
  }
report({
  ok: Object.values(seen).every(({ unread, made, same, png, errors }) => unread === 0 && made === 1 && same && png && errors.length === 0),
  steps: STEPS, seen,
});
`;
}

export function editorRangeCacheAndCancel() {
  return `${prelude}${workerPreview}
const { EncodedPacketSink, EncodedVideoPacketSource, EncodedPacket, Output, BufferTarget, Mp4OutputFormat } = await import("mediabunny");
const { rangeCacheBytes } = await import("/packages/js/editor/dist/browser/runtime/range-file.js");
const LOOPS = 260;
const LOOP_SECONDS = 2;
const BLOCK = 256 * 1024;
const clipBytes = await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob();
const input = new Input({ source: new BlobSource(clipBytes), formats: ALL_FORMATS });
const track = await input.getPrimaryVideoTrack();
if (!track) throw new Error("the corpus file has no video");
const packets = [];
for await (const packet of new EncodedPacketSink(track).packets()) packets.push(packet);
const decoderConfig = await track.getDecoderConfig();
const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
const source = new EncodedVideoPacketSource("avc");
output.addVideoTrack(source, { frameRate: 30 });
await output.start();
let sequence = 0;
for (let loop = 0; loop < LOOPS; loop += 1)
  for (const packet of packets) {
    const copy = new EncodedPacket(packet.data, packet.type, packet.timestamp + loop * LOOP_SECONDS, packet.duration, sequence);
    await source.add(copy, sequence === 0 && decoderConfig ? { decoderConfig } : undefined);
    sequence += 1;
  }
await output.finalize();
input.dispose();
const long = /** @type {ArrayBuffer} */ (output.target.buffer);
const url = "/__held/" + crypto.randomUUID() + ".mp4";
await fetch(url, { method: "PUT", body: long });
const lastBlock = Math.floor((long.byteLength - 1) / BLOCK);
const blocksAsked = async () => /** @type {[number, number][]} */ (await (await fetch(url + "?ranges")).json())
  .filter(([first, last]) => last > first)
  .map(([first, last]) => [Math.floor(first / BLOCK), Math.floor(last / BLOCK)]);

const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({
  editor, runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker }, audio: false,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, new Blob([long]), { url: url + "?delay=25", name: "long.mp4" },
  { contentHash: false, thumbnail: false });
const kept = rangeCacheBytes();
const handed = requests.filter(({ type }) => type === "warm-file").map(({ blocks }) => blocks.length);
const span = { start: 0, end: LOOPS * LOOP_SECONDS * 120000 };
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
  clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
if (placed.ok === false) throw placed.error;
const at = (/** @type {number} */ loop) => (loop * LOOP_SECONDS + 0.5) * 120000;
await bridge.seek(at(0));
const picture = await pictureOf(canvas);
await bridge.seek(at(0) + 4000);
const other = await pictureOf(canvas);
/** @type {boolean[]} */
const shown = [];
for (const loop of [LOOPS - 20, 30, 140, 32, 8]) {
  await bridge.seek(at(loop));
  shown.push((await pictureOf(canvas)) === picture);
}
const scrubbed = [];
for (const loop of [60, 200, 62, 100, 201, 64, 202]) {
  scrubbed.push(bridge.seek(at(loop)));
  await new Promise((resolve) => setTimeout(resolve, 10));
}
await Promise.all(scrubbed);
shown.push((await pictureOf(canvas)) === picture);
const asked = await blocksAsked();
const ahead = asked.some(([first, last]) => first > 0 && last > first);
const header = asked.filter(([first]) => first === 0).length;
const { liveDecoders, idleDecoders, preparedDecoders, decodeFallbackFrames } = decoders();
const backend = bridge.previewBackend;
await bridge.dispose();
const left = rangeCacheBytes();
report({
  ok: backend === "worker" && lastBlock > 16 && kept > 0 && left === 0 && handed.length === 1 && handed[0] > 0
    && picture !== other && shown.every(Boolean) && ahead && header === 1
    && liveDecoders === 1 && idleDecoders === 0 && preparedDecoders === 0 && decodeFallbackFrames === 0
    && reported.length === 0,
  backend, bytes: long.byteLength, lastBlock, kept, handed, shown, ahead, header, requests: asked.length, left,
  liveDecoders, idleDecoders, preparedDecoders, decodeFallbackFrames, reported,
});
`;
}

export function editorScrubNearestFirst() {
  return `${prelude}${workerPreview}
const FRAME = 4000;
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const canvas = document.createElement("canvas");
document.body.append(canvas);
/** @type {Promise<() => Promise<string>>[]} */
const nearest = [];
let arrived = () => {};
const nextTask = () => new Promise((resolve) => {
  const { port1, port2 } = new MessageChannel();
  port1.onmessage = resolve;
  port2.postMessage(null);
});
const nearestAfter = (/** @type {number} */ count) => nearest.length > count ? Promise.resolve()
  : new Promise((resolve) => (arrived = () => resolve(undefined)));
const bridge = createBrowserBridge({
  editor, audio: false, previewScale: 0.25,
  runtimeAssets: { ...runtimeAssets, workerFactory: () => {
    const worker = recordedWorker();
    worker.addEventListener("message", ({ data }) => {
      if (data.type !== "provisional-frame") return;
      nearest.push(nextTask().then(() => copyOf(canvas)));
      arrived();
    });
    return worker;
  } },
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, await (await fetch("/tests/corpus/h264-4k-long-gop.mp4")).blob());
const span = { start: 0, end: 300 * FRAME };
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
  clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
if (placed.ok === false) throw placed.error;
/** @type {Record<number, string>} */
const keyframes = {};
for (const frame of [150, 0]) {
  await bridge.seek(frame * FRAME);
  keyframes[frame] = await pictureOf(canvas);
}
const early = nearest.length;
const started = performance.now();
const far = bridge.seek(290 * FRAME);
await nearestAfter(early);
const nearestMs = performance.now() - started;
const shownFirst = (await (await nearest[early])()) === keyframes[150];
const drawn = await far;
const exactMs = performance.now() - started;
const exact = await pictureOf(canvas);

const cancels = () => requests.filter(({ type }) => type === "cancel").length;
const before = cancels();
const target = 40;
const longest = [1, 3];
const scrubbed = [];
for (const frame of [100, 280, 60, 295, target]) {
  const count = nearest.length;
  const seek = bridge.seek(frame * FRAME);
  scrubbed.push(seek);
  await Promise.race([nearestAfter(count), seek]);
}
const results = await Promise.all(scrubbed);
const stopped = cancels() - before;
const last = await pictureOf(canvas);
const given = await Promise.all(nearest.slice(early).map(async (copy) => (await copy)()));
await bridge.seek((target - 1) * FRAME);
await bridge.seek(target * FRAME);
const again = await pictureOf(canvas);
const { decodeFallbackFrames, liveDecoders } = decoders();
const backend = bridge.previewBackend;
await bridge.dispose();
report({
  ok: backend === "worker" && early === 0 && shownFirst && drawn && exact !== keyframes[150] && nearestMs < exactMs
    && results.at(-1) === true && longest.every((seek) => results[seek] === false) && stopped === 4
    && given.length === 6 && given.every((picture) => Object.values(keyframes).includes(picture))
    && last === again && last !== keyframes[0]
    && decodeFallbackFrames === 0 && liveDecoders === 1 && reported.length === 0,
  backend, early, shownFirst, drawn, nearestMs, exactMs, results, stopped, given: given.length, same: last === again,
  decodeFallbackFrames, liveDecoders, reported,
});
`;
}

export function editorDragLongGop() {
  return `${prelude}${workerPreview}
const FRAME = 4000;
const counting = URL.createObjectURL(new Blob([\`
  const decoding = { outputs: 0, decoders: 0 };
  const BrowserDecoder = globalThis.VideoDecoder;
  globalThis.VideoDecoder = class extends BrowserDecoder {
    constructor(init) {
      super({ ...init, output: (frame) => { decoding.outputs += 1; init.output(frame); } });
      decoding.decoders += 1;
    }
  };
  const answers = new BroadcastChannel("decoding");
  new BroadcastChannel("ask-decoding").onmessage = () => answers.postMessage(decoding);
\`], { type: "text/javascript" }));
const counted = URL.createObjectURL(new Blob([
  "import " + JSON.stringify(counting) + "; import " + JSON.stringify(new URL(previewWorker, location.href).href) + ";",
], { type: "text/javascript" }));
const asks = new BroadcastChannel("ask-decoding");
const answers = new BroadcastChannel("decoding");
/** @returns {Promise<{ outputs: number, decoders: number }>} */
const decoded = () => new Promise((resolve) => {
  answers.onmessage = ({ data }) => resolve(data);
  asks.postMessage(null);
});
const settled = async () => {
  let last;
  let now = await decoded();
  do {
    last = now.outputs;
    await new Promise((resolve) => setTimeout(resolve, 250));
    now = await decoded();
  } while (now.outputs !== last);
  return now;
};
/** @type {string[]} */
const reported = [];
const file = await (await fetch("/tests/corpus/h264-4k-long-gop.mp4")).blob();
const open = async (/** @type {() => Worker} */ workerFactory) => {
  const editor = createEditor();
  const bridge = createBrowserBridge({
    editor, audio: false, previewScale: 0.25, runtimeAssets: { ...runtimeAssets, workerFactory },
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
  });
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  await bridge.bindPreview(canvas);
  const id = await importVideo(bridge, file);
  const span = { start: 0, end: 300 * FRAME };
  const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
  if (placed.ok === false) throw placed.error;
  return { bridge, canvas };
};
const { bridge, canvas } = await open(() => new Worker(counted, { type: "module" }));
const drag = async (/** @type {number[]} */ frames) => {
  const before = await settled();
  const started = performance.now();
  const seeks = [];
  for (const frame of frames) {
    seeks.push(bridge.seek(frame * FRAME));
    await new Promise((resolve) => setTimeout(resolve, 33));
  }
  const shown = await Promise.all(seeks);
  const ms = Math.round(performance.now() - started);
  const after = await settled();
  return { last: shown.at(-1), ms, outputs: after.outputs - before.outputs, decoders: after.decoders - before.decoders,
    picture: await pictureOf(canvas) };
};
const far = await drag([280, 20, 240, 60, 200, 80, 290, 40, 260, 100]);
const forward = await drag([102, 104, 106, 108, 110, 112, 114, 116, 118, 120]);
const beforeBack = await decoded();
const back = [];
for (const frame of [119, 118, 117, 116, 115])
  back.push({ last: await bridge.seek(frame * FRAME), picture: await pictureOf(canvas) });
const afterBack = await decoded();
const backCosts = { outputs: afterBack.outputs - beforeBack.outputs, decoders: afterBack.decoders - beforeBack.decoders };
await bridge.dispose();
const fresh = await open(() => new Worker(previewWorker, { type: "module" }));
/** @type {Record<number, string>} */
const pictures = {};
for (const frame of [100, 115, 116, 117, 118, 119, 120]) {
  await fresh.bridge.seek(frame * FRAME);
  pictures[frame] = await pictureOf(fresh.canvas);
}
await fresh.bridge.dispose();
const steps = [far, forward, ...back];
const distinct = new Set(Object.values(pictures)).size;
const same = steps.map(({ picture }, index) => picture === pictures[[100, 120, 119, 118, 117, 116, 115][index]]);
report({
  ok: steps.every(({ last }) => last === true) && same.every(Boolean) && distinct === 6
    && forward.decoders === 0 && backCosts.outputs === 0 && backCosts.decoders === 0 && reported.length === 0,
  steps: steps.map(({ picture, ...step }) => step), backCosts, same, distinct, reported,
});
`;
}

export function editorScrubForwardSteps() {
  return `${countedOutputs}${prelude}
const path = new URL(location.href).searchParams.get("source") ?? "/target/perf/scrub-4k60.mp4";
const response = await fetch(path);
if (!response.ok) throw new Error(path + " answered " + response.status + "; make a 24 s 3840x2160 H.264 file at 60 fps with a keyframe every 60 frames first");
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false, previewScale: 0.25 });
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, await response.blob());
const span = { start: 0, end: 24 * 120000 };
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
  clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
if (placed.ok === false) throw placed.error;
const median = (/** @type {number[]} */ values) => values.toSorted((a, b) => a - b)[values.length >> 1] ?? 0;
/** @type {Record<string, { ms: number, outputs: number, decoders: number, steps: number }>} */
const found = {};
for (const rests of [true, false])
  for (const seconds of [1.9, 2.1]) {
    const costs = [];
    for (const start of [0.37, 0.61, 0.83]) {
      await bridge.seek(Math.round(start * 120000));
      await settled();
      for (let at = start + seconds; at < 23; at += seconds) {
        const before = { ...decoding };
        const started = performance.now();
        await bridge.seek(Math.round(at * 120000));
        costs.push({ ms: performance.now() - started, outputs: decoding.outputs - before.outputs,
          decoders: decoding.decoders - before.decoders });
        if (rests) await settled();
      }
    }
    found[(rests ? "rests " : "drag ") + seconds] = {
      ms: Math.round(median(costs.map(({ ms }) => ms))),
      outputs: median(costs.map(({ outputs }) => outputs)),
      decoders: costs.reduce((sum, { decoders }) => sum + decoders, 0),
      steps: costs.length,
    };
  }
await bridge.dispose();
report({ ok: found["drag 1.9"].ms - found["drag 2.1"].ms < 100, found });
`;
}

export function editorPauseShowsPlayhead(
  threaded = true,
  { url = "/tests/corpus/h264-bt709-copy.mp4", frames = 60 } = {},
) {
  return `${prelude}${workerPreview}
const FRAME = 4000;
const PAUSES = 12;
const SEARCHED = 20;
const REST_MS = 1000;
const FIRST_REST_MS = 5000;
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({
  editor, audio: false,
  runtimeAssets: ${threaded} ? { ...runtimeAssets, workerFactory: recordedWorker } : runtimeAssets,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
const KEPT = 4;
/** @type {{ madeAt: number, tick: number, picture: Promise<ImageBitmap> }[]} */
let copies = [];
/** @type {any} */
let engineCanvas = null;
let keeping = false;
const makeBitmap = /** @type {any} */ (globalThis.createImageBitmap.bind(globalThis));
globalThis.createImageBitmap = /** @type {any} */ (async (/** @type {any[]} */ ...args) => {
  const madeAt = performance.now();
  if (args[0] instanceof OffscreenCanvas) engineCanvas = args[0];
  const bitmap = await makeBitmap(...args);
  if (!keeping || args[0] !== engineCanvas) return bitmap;
  copies.push({ madeAt, tick: bridge.tick, picture: makeBitmap(bitmap) });
  for (const { picture } of copies.splice(0, copies.length - KEPT)) void picture.then((kept) => kept.close());
  return bitmap;
});
/** @type {(roles: Record<string, string | number | null>) => string} */
const wrongStep = ({ engine, copy, onTick }) => {
  if (copy === null) return "not probed: the page copied no picture";
  if (!onTick) return "the bridge drew nothing at this tick";
  if (copy === 0) return "showing the copy";
  if (engine === 0) return "the copy";
  if (engine === "empty") return "the copy or the draw: the engine's canvas was empty when it was read";
  return "the draw";
};
/** @type {object[]} */
const wrong = [];
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, await (await fetch("${url}")).blob());
const span = { start: 0, end: ${frames} * FRAME };
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V",
  clips: [{ id: "c", source_id: id, timeline_range: span, source_range: span }] } });
if (placed.ok === false) throw placed.error;
const sleep = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** @type {Record<string, number>} */
const framesBehind = {};
let issues = 0;
let playedMs = 0;
let drawn = 0;
let moved = 0;
/** @type {number | null} */
let lateFirstPictureMs = null;
for (let turn = 0; turn < PAUSES; turn += 1) {
  await bridge.seek(0);
  keeping = true;
  await bridge.play();
  const transfers = () => /** @type {any} */ (bridge.diagnostics.host).bitmapTransfers;
  const before = transfers();
  const started = performance.now();
  await sleep(300 + ((turn * 37) % 400));
  bridge.pause();
  const pausedAt = performance.now();
  playedMs += performance.now() - started;
  drawn += transfers() - before;
  await sleep(REST_MS);
  const tick = bridge.tick;
  if (tick >= FRAME) moved += 1;
  let left = await pictureOf(canvas);
  while (turn === 0 && performance.now() - pausedAt < FIRST_REST_MS) {
    await sleep(100);
    const now = await pictureOf(canvas);
    if (now !== left) lateFirstPictureMs = Math.round(performance.now() - pausedAt);
    left = now;
  }
  keeping = false;
  const kept = copies;
  copies = [];
  const engineNow = engineCanvas === null ? null : await makeBitmap(engineCanvas).catch(() => null);
  const issue = bridge.previewIssue;
  if (issue !== null) issues += 1;
  /** @type {string | number} */
  let behind = "another picture";
  /** @type {Map<string, number>} */
  const searched = new Map();
  for (let back = Math.min(SEARCHED, tick / FRAME); back >= 0; back -= 1) {
    await bridge.seek(tick - back * FRAME);
    const picture = await pictureOf(canvas);
    searched.set(picture, back);
    if (picture === left) behind = back;
  }
  framesBehind[behind] = (framesBehind[behind] ?? 0) + 1;
  if (behind !== 0) {
    const empty = await pictureOf(/** @type {any} */ (new OffscreenCanvas(canvas.width, canvas.height)));
    /** @type {(picture: any) => Promise<string | number>} */
    const roleOf = async (picture) => {
      if (picture === null) return "unreadable";
      const hash = await pictureOf(picture);
      return hash === empty ? "empty" : (searched.get(hash) ?? "another picture " + hash);
    };
    const seen = [];
    for (const { madeAt, tick: copiedTick, picture } of kept)
      seen.push({ behind: await roleOf(await picture), tick: copiedTick, msAfterPause: Math.round(madeAt - pausedAt) });
    const last = seen.at(-1);
    const engine = engineCanvas === null ? null : await roleOf(engineNow);
    wrong.push({
      turn, tick, behind, engine, copies: seen,
      wrongStep: wrongStep({ engine, copy: last?.behind ?? null, onTick: last?.tick === tick ? 1 : 0 }),
      issue, reported: [...reported],
    });
  }
  engineNow?.close();
  for (const { picture } of kept) void picture.then((copy) => copy.close());
}
const backend = bridge.previewBackend;
await bridge.dispose();
report({
  ok: moved > 0 && framesBehind[0] === PAUSES && reported.length === 0,
  backend, pauses: PAUSES, moved, framesBehind, picturesPerSecond: Math.round((1000 * drawn) / playedMs), issues, reported, lateFirstPictureMs,
  ...(wrong.length === 0 ? {} : { wrong }),
});
`;
}

export function editorPauseKeepsEdit(
  threaded = true,
  { url = "/tests/corpus/h264-bt709-copy.mp4", frames = 60 } = {},
) {
  return `${prelude}${workerPreview}
const FRAME = 4000;
const TURNS = 8;
const LENGTH = Math.floor(${frames} / 3);
const editor = createEditor();
/** @type {string[]} */
const reported = [];
const bridge = createBrowserBridge({
  editor, audio: false,
  runtimeAssets: ${threaded} ? { ...runtimeAssets, workerFactory: recordedWorker } : runtimeAssets,
  onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
});
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const id = await importVideo(bridge, await (await fetch("${url}")).blob());
const placed = editor.dispatch({ type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [{
  id: "c", source_id: id, timeline_range: { start: 0, end: LENGTH * FRAME },
  source_range: { start: LENGTH * FRAME, end: 2 * LENGTH * FRAME } }] } });
if (placed.ok === false) throw placed.error;
const sleep = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
let hidden = false;
Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
const turnPage = (/** @type {boolean} */ away) => {
  hidden = away;
  document.dispatchEvent(new Event("visibilitychange"));
};
/** @type {Record<string, () => void>} */
const interruptions = {
  nothing: () => {},
  pause: () => bridge.pause(),
  hidden: () => { turnPage(true); turnPage(false); },
};
/** @type {Record<string, (turn: number) => any>} */
const edits = {
  otherSourceFrame: (turn) => ({ type: "clip.slip", id: "c", delta: (turn % 2 ? -1 : 1) * (LENGTH - 2) * FRAME }),
  sameSourceFrame: (turn) => ({ type: "clip.update", id: "c",
    patch: { visual: { opacity: { mode: "constant", value: turn % 2 ? 1 : 0.4 } } } }),
};
/** @type {Record<string, { turns: number, stale: number, same: number, issues: number }>} */
const seen = {};
for (const [name, edit] of Object.entries(edits))
  for (const [what, interrupt] of Object.entries(interruptions)) {
    const counts = { turns: TURNS, stale: 0, same: 0, issues: 0 };
    await bridge.seek(5 * FRAME);
    for (let turn = 0; turn < TURNS; turn += 1) {
      const before = await pictureOf(canvas);
      const result = editor.dispatch(edit(turn));
      if (result.ok === false) throw result.error;
      await sleep((turn * 7) % 61);
      interrupt();
      await sleep(700);
      const left = await pictureOf(canvas);
      if (bridge.previewIssue !== null) counts.issues += 1;
      await bridge.seek(bridge.tick);
      const right = await pictureOf(canvas);
      if (left !== right) counts.stale += 1;
      if (right === before) counts.same += 1;
    }
    seen[name + ", " + what] = counts;
  }
const backend = bridge.previewBackend;
await bridge.dispose();
const all = Object.values(seen);
report({
  ok: all.every(({ stale, same }) => stale === 0 && same === 0) && reported.length === 0,
  backend, seen, reported,
});
`;
}

export function editorDragStepCost() {
  return `${prelude}${workerPreview}
const STEPS = 30;
const FRAME = 4000;
const plain = JSON.stringify;
let limit = Infinity;
/** @type {Record<string, { calls: number, ms: number }>} */
let spent = {};
const spend = (/** @type {string} */ what, /** @type {() => any} */ run) => {
  const started = performance.now();
  const result = run();
  const ms = performance.now() - started;
  const entry = (spent[what] ??= { calls: 0, ms: 0 });
  entry.calls += 1;
  entry.ms += ms;
  return result;
};
JSON.stringify = /** @type {any} */ (function (/** @type {any[]} */ ...values) {
  const started = performance.now();
  const text = /** @type {any} */ (plain)(...values);
  if (text !== undefined && text.length > limit) {
    const entry = (spent.stringify ??= { calls: 0, ms: 0 });
    entry.calls += 1;
    entry.ms += performance.now() - started;
  }
  return text;
});
const post = Worker.prototype.postMessage;
Worker.prototype.postMessage = /** @type {any} */ (function (/** @type {any} */ message, /** @type {any} */ transfer) {
  const send = () => post.call(this, message, transfer);
  return message?.sent ? spend("copy to the worker", send) : send();
});
const wasm = await import("alpha2/wasm");
const warm = createBrowserBridge({ editor: createEditor(), runtimeAssets, audio: false });
await warm.conform("export_original").catch(() => {});
await warm.dispose();
const load = wasm.WebEffectRegistry.prototype.syncProject;
wasm.WebEffectRegistry.prototype.syncProject = function (/** @type {any} */ update) {
  return spend("engine load", () => load.call(this, update));
};
const assetDecisions = { ...wasm, conformProject: (/** @type {[any, any, any]} */ ...call) =>
  spend("engine conform", () => wasm.conformProject(...call)) };
const documentOf = (/** @type {number} */ clips, /** @type {number} */ cues) => {
  const editor = createEditor();
  const made = editor.dispatch({ type: "transaction", commands: [
    { type: "asset.put", asset: { id: "ground", kind: "generated", name: "Ground", contentRevision: 0 },
      source: { id: "ground", kind: "generated", generator: { type: "fill",
        paint: { type: "solid", color: { red: 0.1, green: 0.1, blue: 0.2, alpha: 1 } } } } },
    { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: Array.from({ length: clips }, (_, at) => ({
      id: "c" + at, source_id: "ground",
      timeline_range: { start: at * 120000, end: at * 120000 + 100000 },
      source_range: { start: 0, end: 100000 } })) } },
    { type: "track.add", track: { id: "s", kind: "caption", name: "S", captions: { cues: Array.from({ length: cues }, (_, at) => ({
      timeline_range: { start: at * 120000, end: at * 120000 + 110000 },
      text: Array.from({ length: 8 }, (_, word) => ({ text: "word" + word + " ",
        time: { start: word * 12000, end: word * 12000 + 12000 } })) })) } } },
  ] });
  if (made.ok === false) throw made.error;
  return /** @type {any} */ (editor);
};
/** @type {Record<string, any>} */
const seen = {};
for (const [clips, cues] of [[30, 0], [300, 300], [1000, 1500]]) {
  const editor = documentOf(clips, cues);
  const bytes = plain(editor.document.project).length;
  const bridge = createBrowserBridge({ editor, audio: false, assetDecisions,
    runtimeAssets: { ...runtimeAssets, workerFactory: recordedWorker } });
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  await bridge.bindPreview(canvas);
  await bridge.seek(0);
  limit = bytes * 0.8;
  const gesture = editor.beginGesture();
  /** @type {any} */
  const row = { kib: Math.round(bytes / 1024), backend: bridge.previewBackend };
  spent = {};
  let updateMs = 0;
  for (let step = 1; step <= STEPS; step += 1) {
    const started = performance.now();
    const moved = gesture.update({ type: "clip.move", id: "c" + (clips - 1), at: clips * 120000 + step * FRAME });
    if (moved.ok === false) throw moved.error;
    updateMs += performance.now() - started;
    await bridge.seek(0);
  }
  limit = Infinity;
  gesture.cancel();
  row.perStep = { "the edit itself": { calls: 1, ms: Math.round((10 * updateMs) / STEPS) / 10 } };
  for (const [what, { calls, ms }] of Object.entries(spent))
    row.perStep[what] = { calls: Math.round((100 * calls) / STEPS) / 100, ms: Math.round((10 * ms) / STEPS) / 10 };
  const once = [];
  for (let turn = 0; turn < 10; turn += 1) {
    const started = performance.now();
    plain(editor.document.project);
    once.push(performance.now() - started);
  }
  row.oneStringifyMs = Math.round(10 * Math.min(...once)) / 10;
  seen[clips + " clips, " + cues + " cues"] = row;
  await bridge.dispose();
  editor.dispose();
}
report({
  ok: Object.values(seen).every(({ perStep }) =>
    perStep["engine load"].calls > 0 &&
    perStep.stringify === undefined &&
    (perStep["engine conform"]?.calls ?? 0) * STEPS <= 1),
  ...seen,
});
`;
}

// ALPHA2_CASE_QUERY='?project=<perf project>&assets=<id>:<path>,...&decode=software' \
//   node scripts/test-wasm-browser.mjs --case editor-export-perf
export function editorExportPerf() {
  return `${prelude}
const parameters = new URL(location.href).searchParams;
const projectPath = parameters.get("project") ?? "/target/perf/p2c.json";
const assetPaths = new Map((parameters.get("assets")
  ?? "cuts:/target/perf/source-cuts-1080p60.mp4,src:/target/perf/source-1080p.mp4")
  .split(",").map((pair) => [pair.slice(0, pair.indexOf(":")), pair.slice(pair.indexOf(":") + 1)]));
const fetched = async (path) => {
  const response = await fetch(path);
  if (!response.ok) throw new Error(path + " answered " + response.status + "; make the perf inputs first");
  return response;
};
const project = await (await fetched(projectPath)).json();
const editor = createEditor();
const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
const assetIds = new Map();
/** @type {any[]} */
const commands = [{ type: "project.update", patch: { settings: project.settings } }];
for (const source of project.sources) {
  if (source.kind !== "video") {
    commands.push({ type: "asset.put", asset: { id: source.id, kind: source.kind, name: source.id, contentRevision: 0 }, source });
    assetIds.set(source.id, source.id);
    continue;
  }
  const path = assetPaths.get(source.id);
  if (path === undefined) throw new Error("no ?assets= file for source " + source.id);
  assetIds.set(source.id, await importVideo(bridge, await (await fetched(path)).blob()));
}
const used = new Set(project.timeline.tracks.flatMap((track) => track.clips.map((clip) => clip.source_id)));
for (const track of project.timeline.tracks)
  commands.push({ type: "track.add", track: { ...track, clips: track.clips.map((clip) => ({ ...clip, source_id: assetIds.get(clip.source_id) })) } });
const edited = editor.dispatch({ type: "transaction", commands });
if (edited.ok === false) throw edited.error;
await bridge.conform("export_original");
const started = performance.now();
const { MediabunnyVideoDecoder } = await import("alpha2/mediabunny");
const opens = new Map();
const open = MediabunnyVideoDecoder.open;
MediabunnyVideoDecoder.open = (id, ...rest) => {
  opens.set(id, (opens.get(id) ?? 0) + 1);
  return open.call(MediabunnyVideoDecoder, id, ...rest);
};
const videoDecode = parameters.get("decode") === "software" ? "software" : "auto";
const artifact = await bridge.startExport({
  includeAudio: false, media: "original", videoDecode, output: { kind: "memory", maxBytes: 1 << 30 },
}).result;
const wallMs = performance.now() - started;
MediabunnyVideoDecoder.open = open;
const end = Math.max(...project.timeline.tracks.flatMap((track) => track.clips.map((clip) => clip.timeline_range.end)));
const expected = Math.round((end / 120000) * project.settings.frame_rate.num / project.settings.frame_rate.den);
const result = /** @type {{ frames: number, renderMs: number, fps: number, performance: unknown, videoCodecString?: string }} */ (artifact.report);
report({
  ok: result.frames === expected,
  frames: result.frames,
  expected,
  decoderOpens: Object.fromEntries([...assetIds].filter(([source]) => used.has(source)).map(([source, asset]) => [source, opens.get(asset) ?? 0])),
  renderMs: Math.round(result.renderMs),
  wallMs: Math.round(wallMs),
  fps: +result.fps.toFixed(2),
  performance: result.performance,
  videoDecode,
  videoCodecString: result.videoCodecString,
});
await /** @type {{ release?: () => Promise<void> }} */ (artifact).release?.();
await bridge.dispose();
`;
}

export function editorGeneratorResource() {
  return `${prelude}
await skipWithoutGpu();
const { CanvasSink } = await import("mediabunny");
const invertingCube = "LUT_3D_SIZE 2\\n1 1 1\\n0 1 1\\n1 0 1\\n0 0 1\\n1 1 0\\n0 1 0\\n1 0 0\\n0 0 0\\n";
const drawn = async (/** @type {boolean} */ named) => {
  const editor = createEditor({ document: createDocument({
    schema_version: 1, id: "p", name: "P",
    settings: { width: 64, height: 64, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [], timeline: { tracks: [] },
  }) });
  /** @type {string[]} */
  const reported = [];
  const bridge = createBrowserBridge({
    editor, runtimeAssets, audio: false, renderer: "gpu",
    onError: (/** @type {any} */ error) => reported.push(String(error?.code) + ": " + error?.message),
  });
  const { assetIds: [lut] } = await bridge.importFiles([new File([invertingCube], "inverted.cube")]);
  await bridge.registerEffects([{
    id: "test.graded-generator", version: 1, kind: "generator",
    resources: [{ name: "grade", kind: "lut3d" }],
    wgslBody: "fn generate(uv: vec2f) -> vec4f { return vec4f(sample_grade(vec3f(0.2, 0.4, 0.8)), 1.0); }",
  }]);
  const generator = { type: "effect", effect: { id: "test.graded-generator", version: 1, resources: { grade: lut } } };
  const span = { start: 0, end: 120000 };
  const run = (/** @type {any} */ command) => {
    const result = editor.dispatch(command);
    if (result.ok === false) throw result.error;
  };
  run({ type: "asset.put", asset: { id: "g", kind: "generated", name: "Painted", contentRevision: 0 },
    source: { id: "g", kind: "generated", generator } });
  run({ type: "track.add", track: { id: "v", kind: "video", name: "V",
    clips: [{ id: "c", source_id: "g", timeline_range: span, source_range: span }] } });
  if (named) {
    run({ type: "composition.add", composition: { id: "graded", nodes: [
      { id: "clip", op: { type: "clip" } },
      { id: "grade", op: { type: "effect", input: "clip", effect: { id: "alpha2.effect.lut-3d", version: 1, resources: { lut } } } },
    ], output: "grade" } });
    run({ type: "asset.put", asset: { id: "fill", kind: "generated", name: "Fill", contentRevision: 0 },
      source: { id: "fill", kind: "generated", generator: { type: "fill", paint: { type: "solid", color: { red: 0, green: 0, blue: 0, alpha: 1 } } } } });
    run({ type: "track.add", track: { id: "w", kind: "video", name: "W",
      clips: [{ id: "d", source_id: "fill", timeline_range: { start: 0, end: 4000 }, source_range: { start: 0, end: 4000 }, composition: { id: "graded" } }] } });
  }
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  const failure = (/** @type {any} */ error) => String(error?.code) + ": " + error?.message;
  /** @type {any} */
  const result = {};
  result.bound = await bridge.bindPreview(canvas).then(() => "ok", failure);
  result.sought = await bridge.seek(60000).then(String, failure);
  await bridge.conform("export_original");
  result.exported = await bridge.startExport({ output: { kind: "memory" } }).result
    .then(async (/** @type {any} */ artifact) => {
      const input = new Input({ source: new BlobSource(artifact.blob ?? artifact.file), formats: ALL_FORMATS });
      const track = /** @type {any} */ (await input.getPrimaryVideoTrack());
      const picture = await new CanvasSink(track).getCanvas(0.5);
      const context = /** @type {any} */ (picture?.canvas.getContext("2d"));
      result.pixel = [...context.getImageData(32, 32, 1, 1).data];
      input.dispose();
      await artifact.release?.();
      return "ok";
    }, failure);
  result.reported = reported;
  canvas.remove();
  await bridge.dispose();
  return result;
};
const control = await drawn(true);
const alone = await drawn(false);
const inverted = (/** @type {number[] | undefined} */ pixel) => [204, 153, 51].every((value, i) => Math.abs((pixel?.[i] ?? -99) - value) <= 6);
const previewed = [control, alone].every((run) => run.sought === "true" && run.reported.length === 0);
const presents = previewed || (await presentsWebgpu());
const refused = (/** @type {string} */ message) => /^(effect_unavailable|EFFECT_ERROR): /.test(message);
report({
  ok: [control, alone].every((run) => run.exported === "ok" && inverted(run.pixel)
    && (previewed || (!presents && run.reported.length > 0 && run.reported.every(refused)))),
  presents, control, alone,
});
`;
}

export function editorHiddenTrackLength() {
  return `${prelude}
const { programEnd } = await import("/packages/js/editor/dist/index.js");
const fill = (/** @type {string} */ id) => /** @type {any} */ ({ id, kind: "generated",
  generator: { type: "fill", paint: { type: "solid", color: { red: 1, green: 1, blue: 1, alpha: 1 } } } });
const clip = (/** @type {string} */ id, /** @type {string} */ source, /** @type {number} */ end, extra = {}) => ({
  id, source_id: source, timeline_range: { start: 0, end }, source_range: { start: 0, end }, ...extra });
const exported = async (/** @type {any} */ z) => {
  const editor = createEditor({ document: createDocument({
    schema_version: 1, id: "p", name: "P",
    settings: { width: 64, height: 64, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [fill("m"), fill("t")],
    timeline: { tracks: [
      { id: "v1", name: "V1", kind: "video", clips: [clip("c", "m", 480000)] },
      { id: "v2", name: "V2", kind: "video", clips: [clip("z", "t", 120000, z)] },
    ] },
  }) });
  const bridge = createBrowserBridge({ editor, runtimeAssets, audio: false });
  const hidden = editor.dispatch({ type: "track.metadata", id: "v1", patch: { enabled: false } });
  if (hidden.ok === false) throw hidden.error;
  await bridge.conform("export_original");
  const artifact = /** @type {any} */ (await bridge.startExport({ ...(await exportFormat(bridge)), output: { kind: "memory" } }).result);
  const input = new Input({ source: new BlobSource(artifact.blob ?? artifact.file), formats: ALL_FORMATS });
  const frames = (await (await input.getPrimaryVideoTrack())?.computePacketStats())?.packetCount ?? 0;
  input.dispose();
  await artifact.release?.();
  await bridge.dispose();
  return { frames, programEnd: programEnd(editor.document) };
};
const control = await exported({});
const matte = await exported({ matte: { source: "c", mode: "alpha" } });
report({ ok: control.frames === 30 && matte.frames === 30, control, matte });
`;
}

export function editorElementSeekFrames() {
  return `
const supported = VideoDecoder.isConfigSupported.bind(VideoDecoder);
const refusing = async (/** @type {VideoDecoderConfig} */ config) => ({ supported: false, config });
VideoDecoder.isConfigSupported = refusing;
let softwareEncoders = 0;
const configure = VideoEncoder.prototype.configure;
VideoEncoder.prototype.configure = function (config) {
  softwareEncoders += 1;
  configure.call(this, { ...config, hardwareAcceleration: "prefer-software" });
};
${BARS}${EDITOR_HOST}${FRAME_COUNT}
const { MediabunnyVideoDecoder } = await import("alpha2/mediabunny");
const headers = await loadHeaderReader();
const misses = (/** @type {number[][]} */ shown) => shown.filter(([frame, got]) => got !== frame).map(([frame, got]) => frame + ">" + got);
const exportedFrames = async (/** @type {Blob} */ file, /** @type {number} */ step) => {
  VideoDecoder.isConfigSupported = supported;
  try {
    const decoder = await MediabunnyVideoDecoder.open("export", file, headers);
    const shown = [];
    for (let index = 0; index < 30; index += 1) {
      const { frame } = await decoder.refill({ sourceId: "export", mediaTimeTicks: BigInt(index * step), reason: "seek", generation: 0 });
      shown.push([index, numberShown(frame)]);
      frame.close();
    }
    decoder.close();
    return shown;
  } finally {
    VideoDecoder.isConfigSupported = refusing;
  }
};
/** @type {any} */
const found = {};
const wrong = [];
for (const [name, num, den] of /** @type {[string, number, number][]} */ ([["h264-frame-count-30.mp4", 30, 1], ["h264-frame-count-2398.mp4", 24000, 1001], ["prores4444-frame-count.mov", 30, 1]])) {
  const element = Object.assign(document.createElement("video"), { muted: true, preload: "auto", src: "/tests/corpus/" + name });
  const plays = await new Promise((resolve) => {
    element.onloadeddata = () => resolve(true);
    element.onerror = () => resolve(false);
    element.load();
  });
  element.removeAttribute("src");
  if (!plays) {
    found[name] = "no media element plays it";
    continue;
  }
  const opened = await openEditor(await mediaFile(name), name, { size: [160, 96], frames: 30, rate: { num, den } });
  try {
    const shown = [];
    const started = performance.now();
    for (let index = 0; index < 30; index += 1) {
      const frame = ((index + 1) * 7) % 30;
      await opened.seek(frame);
      shown.push([frame, numberShown(opened.canvas)]);
    }
    const msPerFrame = (performance.now() - started) / 30;
    const artifact = /** @type {any} */ (await opened.bridge.startExport({ includeAudio: false, output: { kind: "memory" } }).result);
    const exported = await exportedFrames(artifact.blob ?? artifact.file, (T * den) / num);
    const read = (artifact.report.decodeFallbacks ?? []).find((/** @type {any} */ { kind }) => kind === "element-seek")?.frames ?? 0;
    found[name] = { msPerFrame, preview: misses(shown), exported: misses(exported), elementFrames: read, errors: opened.errors };
    if (misses(shown).length + misses(exported).length + opened.errors.length > 0) wrong.push(name);
    if (read < 30) wrong.push(name + ": " + read + " exported frames came from the element");
    await artifact.release?.();
  } finally {
    await opened.close();
  }
}
if (Object.values(found).every((entry) => typeof entry === "string")) skip("webcodecs-video", "no media element plays the files", { found });
if (softwareEncoders === 0) wrong.push("no export used the encoder of this page");
report({ ok: wrong.length === 0, wrong, found });
`;
}
