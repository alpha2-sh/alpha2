// runExtractor drives the engine's session in wasm over frames the browser decodes, in software
// where it can and by its own choice of decoder otherwise.

import { BARS } from "./bars.mjs";

const prelude = `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { runExtractor } = await import("alpha2/extract");
/** @type {import("/packages/js/alpha2/dist/project.js").Project} */
const project = {
  schema_version: 1, id: "p", name: "P",
  settings: { width: 320, height: 180, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
  timeline: { tracks: [] },
};
const media = async (name) => (await fetch("/tests/corpus/" + name)).blob();
`;

const softwareRefused = (softwareListed) => `
{
  const Original = globalThis.VideoDecoder;
  globalThis.softwareRefusals = 0;
  globalThis.VideoDecoder = new Proxy(Original, {
    construct(target, [init]) {
      const decoder = new target(init);
      const configure = decoder.configure.bind(decoder);
      decoder.configure = (config) => {
        if (config.hardwareAcceleration !== "prefer-software") return configure(config);
        globalThis.softwareRefusals += 1;
        decoder.decode = () => {};
        decoder.flush = () => new Promise(() => {});
        queueMicrotask(() => init.error(new DOMException("Unsupported configuration.", "OperationError")));
      };
      return decoder;
    },
    get(target, key) {
      if (key !== "isConfigSupported") return Reflect.get(target, key);
      return async (config) =>
        ${softwareListed} || config.hardwareAcceleration !== "prefer-software"
          ? target.isConfigSupported(config)
          : { supported: false, config };
    },
  });
}
`;

const shownFrom = `
/** @param {{ slack: number, frames: [number, string][] }} stream */
const shownFrom = ({ slack, frames }) => frames.map(([time, hash]) => [Math.max(0, time - slack), hash]);
`;

// The digest fixture: one scalars sample per frame, the bytes' FNV-1a hash in two halves.
export function extractDigest(decoderWrapper = "", wrapperRan = "true") {
  return `${prelude}${decoderWrapper}
await skipConvertedPlanes();
const fnv1a = (bytes) => {
  let hash = 0x811c9dc5;
  for (const byte of bytes) hash = Math.imul(hash ^ byte, 0x01000193) >>> 0;
  return hash;
};
/** @type {import("/packages/js/alpha2/dist/extractor.js").Extractor} */
const digest = {
  describe: () => ({
    id: "alpha2.test.digest", version: 1,
    input: { media: "video", from: ["source", "timeline"], format: "rgba8", max_size: 960 },
    params_schema: { type: "object" },
    outputs: [{ name: "digest", kind: "scalars", channels: ["hi", "lo"], interpolation: "hold" }],
  }),
  video(frame, out) {
    const hash = fnv1a(frame.data);
    out.sample("digest", frame.time, [(hash >>> 16) / 65536, (hash & 0xffff) / 65536]);
  },
};
const pinned = await (await fetch("/tests/golden/extract-recipe.json")).json();
${shownFrom}
const expectedProgress = (times, end) => {
  const report = (stage, completed, covered) =>
    ({ phase: "extract", stage, pass: 0, completed, total: null, covered, span: end });
  return [
    report("begin", 0, 0),
    report("pass", 0, 0),
    ...times.map((time, index) => report("pass", index + 1, time)),
    report("end", times.length, end),
  ];
};
const sorted = (report) => JSON.stringify(report, Object.keys(report ?? {}).sort());
const found = {};
const undecodable = {};
const decoded = {};
const progressDiffers = {};
let ok = true;
// Every pinned file this browser decodes; H.264 always.
for (const name of Object.keys(pinned)) {
  let result;
  const heard = [];
  try {
    result = await runExtractor({
    binding: wasm, project, media: { v: await media(name) },
    request: {
      extractor: "alpha2.test.digest", version: 1,
      input: { from: "source", source_id: "v", range: { start: 0, end: 40000 }, size: 96 },
      outputs: { digest: "frames" },
    },
    onProgress: (progress) => heard.push(progress),
  }, digest);
  } catch (error) {
    const refused = error?.code === "DECODE_UNAVAILABLE" || error?.code === "PLANAR_DECODE_UNAVAILABLE";
    if (!refused || name === "h264-bt709-copy.mp4") throw error;
    undecodable[name] = error.message;
    continue;
  }
  decoded[name] = result.sourceDecode?.v;
  const set = /** @type {Extract<import("/packages/js/alpha2/dist/project.js").DataSet, { kind: "scalars" }>} */ (result.dataSets[0]);
  found[name] = set.times.map((time, index) => [
    time,
    (Math.round(set.values[index * 2] * 65536) * 65536 + Math.round(set.values[index * 2 + 1] * 65536))
      .toString(16).padStart(8, "0"),
  ]);
  ok &&= JSON.stringify(found[name]) === JSON.stringify(shownFrom(pinned[name]));
  const expected = expectedProgress(pinned[name].frames.map(([time]) => time), 40000).map(sorted);
  const differs = expected.findIndex((report, index) => report !== sorted(heard[index]));
  if (differs >= 0 || heard.length !== expected.length) {
    ok = false;
    progressDiffers[name] = differs < 0 ? expected.length : differs;
  }
}
const fellBack = Object.values(decoded).every(
  (decode) => decode?.hardwareAcceleration === "no-preference" && decode.softwareRefusal !== undefined,
);
report({
  ok: ok && "h264-bt709-copy.mp4" in found${decoderWrapper === "" ? "" : ` && fellBack && ${wrapperRan}`},
  found,
  undecodable,
  decoded,
  progressDiffers,
});
`;
}

export const extractDigestSoftwareFails = () =>
  extractDigest(softwareRefused(true), "globalThis.softwareRefusals > 0");

export const extractDigestSoftwareUnlisted = () =>
  extractDigest(softwareRefused(false), "globalThis.softwareRefusals === 0");

// The scripted fixture emitting a value no data set can hold is refused with the session's error.
export function extractInvalidEmit() {
  return `${prelude}
/** @type {import("/packages/js/alpha2/dist/extractor.js").Extractor} */
const scripted = {
  describe: () => ({
    id: "alpha2.test.scripted", version: 1,
    input: { media: "video", from: ["source"], format: "luma8" },
    params_schema: { type: "object" },
    outputs: [{ name: "track", kind: "points", channels: ["a"] }],
  }),
  video(frame, out) {
    out.sample("track", frame.time, [20, 0]);
  },
};
let error;
try {
  await runExtractor({
    binding: wasm, project, media: { v: await media("h264-bt709-copy.mp4") },
    request: {
      extractor: "alpha2.test.scripted", version: 1,
      input: { from: "source", source_id: "v", range: { start: 0, end: 40000 }, size: 64 },
      outputs: { track: "t" },
    },
  }, scripted);
} catch (caught) {
  if (caught?.code === "DECODE_UNAVAILABLE") throw caught;
  error = caught;
}
report({
  ok: error?.code === "INVALID_EMIT" && error?.details?.index === 0,
  code: error?.code, message: error?.message, details: error?.details,
});
`;
}

// An emit the wire cannot carry (NaN) fails the step that made it, naming the value.
export function extractUnsendableEmit() {
  return `${prelude}
/** @type {import("/packages/js/alpha2/dist/extractor.js").Extractor} */
const scripted = {
  describe: () => ({
    id: "alpha2.test.scripted", version: 1,
    input: { media: "video", from: ["source"], format: "luma8" },
    params_schema: { type: "object" },
    outputs: [{ name: "track", kind: "points", channels: ["a"] }],
  }),
  video(frame, out) {
    out.sample("track", frame.time, [Number.NaN]);
  },
};
let error;
try {
  await runExtractor({
    binding: wasm, project, media: { v: await media("h264-bt709-copy.mp4") },
    request: {
      extractor: "alpha2.test.scripted", version: 1,
      input: { from: "source", source_id: "v", range: { start: 0, end: 40000 }, size: 64 },
      outputs: { track: "t" },
    },
  }, scripted);
} catch (caught) {
  if (caught?.code === "DECODE_UNAVAILABLE") throw caught;
  error = caught;
}
report({
  ok: error?.code === "EXTRACTOR_FAILED" && /values\\[0\\] must be a finite number/.test(error?.message),
  code: error?.code, message: error?.message,
});
`;
}

// A timeline input reads frames the CPU renderer draws: a red fill gives red samples.
export function extractTimeline() {
  return `${prelude}
const engine = wasm.WebEffectRegistry.createCpu(new OffscreenCanvas(320, 180));
/** @type {import("/packages/js/alpha2/dist/project.js").Project} */
const timeline = {
  ...project,
  sources: [{ id: "red", kind: "generated", generator: { type: "fill",
    paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [{ id: "c", source_id: "red",
    timeline_range: { start: 0, end: 40000 }, source_range: { start: 0, end: 40000 } }] }] },
};
engine.loadProject(JSON.stringify(timeline));
/** @type {import("/packages/js/alpha2/dist/extractor.js").Extractor} */
const mean = {
  describe: () => ({
    id: "com.example.mean", version: 1,
    input: { media: "video", from: ["timeline"], format: "rgba8" },
    params_schema: { type: "object" },
    outputs: [{ name: "red", kind: "scalars", channels: ["r"] }],
  }),
  video(frame, out) {
    let sum = 0;
    for (let index = 0; index < frame.data.length; index += 4) sum += frame.data[index];
    out.sample("red", frame.time, [sum / (frame.data.length / 4) / 255]);
  },
};
const { dataSets } = await runExtractor({
  binding: wasm, project: timeline,
  timelineFrame: (time, width, height) => ({ width, height, rgba: engine.readRgbaAt(time, width, height) }),
  request: {
    extractor: "com.example.mean", version: 1,
    input: { from: "timeline", range: { start: 0, end: 40000 }, size: 64, frame_rate: { num: 30, den: 1 } },
    outputs: { red: "redness" },
  },
}, mean);
const set = /** @type {Extract<import("/packages/js/alpha2/dist/project.js").DataSet, { kind: "scalars" }>} */ (dataSets[0]);
report({ ok: set.times.length === 10 && set.values.every((value) => value === 1), times: set.times, values: set.values });
`;
}

export function extractSourceLuma() {
  return `${BARS}
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { runExtractor } = await import("alpha2/extract");
const deliver = async (name, size) => {
  /** @type {any} */
  let seen;
  const result = await runExtractor({
    binding: wasm, media: { s: await mediaFile(name) },
    project: /** @type {any} */ ({ schema_version: 1, id: "bars", name: "Bars", settings: settings(256, 144),
      sources: [{ id: "s", locator: "fixture://s", kind: "video" }], timeline: { tracks: [] } }),
    request: { extractor: "alpha2.test.luma", version: 1,
      input: { from: "source", source_id: "s", range: { start: 0, end: STEP }, size }, outputs: { one: "frames" } },
  }, {
    describe: () => ({ id: "alpha2.test.luma", version: 1,
      input: { media: "video", from: ["source"], format: "luma8", max_size: 960 }, params_schema: { type: "object" },
      outputs: [{ name: "one", kind: "scalars", channels: ["one"], interpolation: "hold" }] }),
    video(frame, out) {
      seen ??= { width: frame.width, height: frame.height, data: frame.data.slice() };
      out.sample("one", frame.time, [0]);
    },
  });
  return { ...seen, format: result.sourceDecode?.s.frameFormat };
};
const lumaOf = ([red, green, blue]) => 0.2126 * red + 0.7152 * green + 0.0722 * blue;
const expected = [...GRAY, ...BARS.map(lumaOf)];
const bands = ({ width, height, data }) => expected.map((_, index) => {
  const band = width / 8, left = (index % 8) * band + 4, top = index < 8 ? 4 : height / 2 + 4;
  let sum = 0, count = 0;
  for (let y = top; y < top + height / 2 - 8; y += 1)
    for (let x = left; x < left + band - 8; x += 1) { sum += data[y * width + x]; count += 1; }
  return sum / count;
});
const { MediabunnyVideoDecoder } = await import("alpha2/mediabunny");
const headers = await loadHeaderReader();
const drawnByBrowser = async (name) => {
  const decoder = await MediabunnyVideoDecoder.open("s", await mediaFile(name), headers, { hardwareAcceleration: "prefer-software" });
  const { frame, streamColor } = await decoder.refill({ sourceId: "s", mediaTimeTicks: 0n, reason: "seek", generation: 0 });
  decoder.close();
  const { displayWidth: width, displayHeight: height, colorSpace } = frame;
  const context = new OffscreenCanvas(width, height).getContext("2d");
  context.drawImage(frame, 0, 0, width, height);
  frame.close();
  const { data } = context.getImageData(0, 0, width, height);
  return { bands: bands({ width, height, data: Array.from({ length: width * height }, (_, index) =>
      lumaOf([data[index * 4], data[index * 4 + 1], data[index * 4 + 2]])) }),
    keepsMatrix: colorSpace.matrix === streamColor?.matrix };
};
const farthest = (got, wanted) => Math.max(...got.map((value, band) => Math.abs(value - wanted[band])));
const read = async (expectedOf) => {
  const rows = {};
  for (const [name, size] of /** @type {[string, number][]} */ ([["h264-bars-bt601.mp4", 256], ["h264-bars-sar.mp4", 512]])) {
    const seen = await deliver(name, size);
    const got = bands(seen);
    const wanted = expectedOf(name);
    rows[name] = { shown: seen.width + "x" + seen.height, format: seen.format,
      off: farthest(got, wanted) };
  }
  const { width, height, data } = await deliver("h264-bt709-transverse.mp4", 64);
  return { rows, turned: { width, height, data } };
};
const own = await read(() => expected);
const drawn = {};
for (const name of Object.keys(own.rows)) {
  const { bands: seen, keepsMatrix } = await drawnByBrowser(name);
  drawn[name] = { bands: seen, keepsMatrix, off: farthest(seen, expected) };
}
Object.defineProperty(VideoFrame.prototype, "format", { get: () => null });
const converted = await read((name) => drawn[name].bands);
const turnedOff = own.turned.data.reduce((sum, value, index) => sum + Math.abs(value - converted.turned.data[index]), 0)
  / own.turned.data.length;
const right = ({ rows }) => rows["h264-bars-bt601.mp4"].shown === "256x144" && rows["h264-bars-sar.mp4"].shown === "512x144"
  && Object.values(rows).every(({ off }) => off <= 3);
report({
  ok: right(own) && right(converted) && Object.values(drawn).every(({ off, keepsMatrix }) => off <= 3 || !keepsMatrix)
    && Object.values(converted.rows).every(({ format }) => format === "opaque")
    && own.turned.width === converted.turned.width && own.turned.height === converted.turned.height && turnedOff <= 3,
  own: own.rows, drawn: Object.entries(drawn).map(([name, { off, keepsMatrix }]) => ({ name, off, keepsMatrix })),
  converted: converted.rows, turned: [own.turned.width, own.turned.height, turnedOff],
});
`;
}

// The digest fixture plugin's wasm artifact, loaded from its manifest, gives the native bytes.
export function pluginDigest() {
  return `${prelude}
await skipConvertedPlanes();
const { loadPlugin } = await import("alpha2/plugins");
const manifestUrl = "/plugins/target/browser-fixtures/fixtures/digest/manifest.json";
const manifestBytes = await (await fetch(manifestUrl)).arrayBuffer();
const sha256 = [...new Uint8Array(await crypto.subtle.digest("SHA-256", manifestBytes))]
  .map((byte) => byte.toString(16).padStart(2, "0")).join("");
let refused;
try {
  await loadPlugin(wasm, manifestUrl, "0".repeat(64));
} catch (error) {
  refused = error.code;
}
const plugin = await loadPlugin(wasm, manifestUrl, sha256);
const pinned = await (await fetch("/tests/golden/extract-recipe.json")).json();
${shownFrom}
const name = "h264-bt709-copy.mp4";
const { dataSets } = await runExtractor({
  binding: wasm, project, media: { v: await media(name) },
  request: {
    extractor: "alpha2.test.digest", version: 1,
    input: { from: "source", source_id: "v", range: { start: 0, end: 40000 }, size: 96 },
    outputs: { digest: "frames" },
  },
}, plugin.extractor());
const set = /** @type {Extract<import("/packages/js/alpha2/dist/project.js").DataSet, { kind: "scalars" }>} */ (dataSets[0]);
const found = set.times.map((time, index) => [
  time,
  (Math.round(set.values[index * 2] * 65536) * 65536 + Math.round(set.values[index * 2 + 1] * 65536))
    .toString(16).padStart(8, "0"),
]);
report({
  ok: refused === "PLUGIN_HASH_MISMATCH" && JSON.stringify(found) === JSON.stringify(shownFrom(pinned[name]))
    && set.made_by.plugin?.artifact_sha256 === plugin.artifactSha256
    && set.made_by.plugin?.manifest_sha256 === plugin.manifestSha256,
  refused, found, madeBy: set.made_by,
});
`;
}

export function pluginConformance() {
  return `${prelude}
await skipConvertedPlanes();
const { engineTimelineAudio, mediaAudioSupply } = await import("alpha2/extract");
const { loadPlugin } = await import("alpha2/plugins");
const { applyEdit } = await import("alpha2/apply-edit");
const { dataHash, digestValues } = await import("/scripts/lib/surface-conformance.mjs");
const table = await (await fetch("/tests/cases/surface-conformance.json")).json();
const sha256 = async (bytes) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))]
  .map((byte) => byte.toString(16).padStart(2, "0")).join("");
const sorted = (value) =>
  Array.isArray(value) ? value.map(sorted)
    : value !== null && typeof value === "object"
      ? Object.fromEntries(Object.keys(value).sort().map((key) => [key, sorted(value[key])]))
      : value;
const same = (a, b) => JSON.stringify(sorted(a)) === JSON.stringify(sorted(b));
const failed = [];
for (const fixture of table.edit) {
  const { expected } = fixture;
  try {
    const binding = /** @type {import("/packages/js/alpha2/dist/apply-edit.js").ApplyEditBinding} */ (/** @type {unknown} */ (wasm));
    const edited = applyEdit(binding, table.projects[fixture.project], fixture.request);
    const hash = await sha256(new TextEncoder().encode(edited.projectJson));
    if (hash !== expected.project_sha256 || !same(edited.report, expected.report))
      failed.push(fixture.name);
  } catch (error) {
    if (error?.code !== expected.code || error?.details?.refusal !== expected.refusal) failed.push(fixture.name);
  }
}
const plugins = {};
const plugin = async (name) => {
  const url = "/plugins/target/browser-fixtures/" + name.slice("plugins/".length) + "/manifest.json";
  plugins[name] ??= await loadPlugin(wasm, url, await sha256(await (await fetch(url)).arrayBuffer()));
  return plugins[name];
};
const found = {};
const undecodable = {};
let h264Unavailable;
for (const fixture of table.extract) {
  const project = table.projects[fixture.project];
  /** @type {Record<string, Blob>} */
  const media = {};
  for (const [id, path] of Object.entries(fixture.assets)) media[id] = await (await fetch("/" + path)).blob();
  let timelineFrame;
  let timelineAudio;
  let audio;
  if (fixture.request.input.from === "timeline") {
    const engine = wasm.WebEffectRegistry.createCpu(
      new OffscreenCanvas(project.settings.width, project.settings.height));
    engine.loadProject(JSON.stringify(project));
    timelineFrame = (time, width, height) => ({ width, height, rgba: engine.readRgbaAt(time, width, height) });
    audio = mediaAudioSupply(engine, media, wasm);
    timelineAudio = engineTimelineAudio(engine, audio.supply);
  }
  const loaded = fixture.extractor.plugin === undefined ? undefined : await plugin(fixture.extractor.plugin);
  const extractor = loaded?.extractor() ?? {
    describe: () => fixture.extractor.client,
    video(frame, out) {
      out.sample("digest", frame.time, digestValues(frame.data));
    },
    audio(block, out) {
      const { buffer, byteOffset, byteLength } = block.samples;
      out.sample("digest", block.start, digestValues(new Uint8Array(buffer, byteOffset, byteLength)));
    },
  };
  let result;
  try {
    result = await runExtractor({
      binding: wasm, audioBinding: wasm, project, media, timelineFrame, timelineAudio,
      request: fixture.request,
    }, extractor);
  } catch (error) {
    audio?.close();
    if (fixture.refused !== undefined) {
      if (!String(error?.message).includes(fixture.refused)) failed.push(fixture.name);
      continue;
    }
    if (error?.code !== "DECODE_UNAVAILABLE") throw error;
    undecodable[fixture.name] = error.message;
    h264Unavailable ??= fixture.name.includes("h264") ? error : undefined;
    continue;
  }
  audio?.close();
  if (fixture.refused !== undefined) {
    failed.push(fixture.name);
    continue;
  }
  found[fixture.name] = await dataHash(result.dataSets);
  if (found[fixture.name] !== fixture.sha256) failed.push(fixture.name);
}
// Without H.264 the case skips, unless something it could run failed.
if (h264Unavailable !== undefined && failed.length === 0) throw h264Unavailable;
report({ ok: failed.length === 0, failed, found, undecodable });
`;
}

// A timeline frame read for extraction is drawn at export quality whatever drew before it: after
// a preview render or an export, a minified layer reads the bytes a fresh renderer reads.
export function extractTimelineQuality() {
  return `${prelude}
// A layer drawn at a twentieth of its size, so its filter wants more samples than preview allows.
const shrunk = {
  ...project,
  sources: [{ id: "image", locator: "fixture://image", kind: "image" }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [{ id: "c", source_id: "image",
    timeline_range: { start: 0, end: 40000 }, source_range: { start: 0, end: 40000 },
    visual: { scale: { mode: "constant", value: { x: 0.05, y: 0.05 } } } }] }] },
};
const checker = new Uint8Array(320 * 180 * 4);
for (let y = 0; y < 180; y++)
  for (let x = 0; x < 320; x++) {
    const value = (x + y) % 2 ? 255 : 0;
    checker.set([value, value, value, 255], (y * 320 + x) * 4);
  }
const make = () => {
  const engine = wasm.WebEffectRegistry.createCpu(new OffscreenCanvas(320, 180));
  engine.loadProject(JSON.stringify(shrunk));
  engine.uploadRgbaImage("image", 320, 180, checker);
  return engine;
};
const readAfter = async (before) => {
  const engine = make();
  await before(engine);
  const rgba = engine.readRgbaAt(4000n, 320, 180);
  engine.free();
  return rgba;
};
const differing = (a, b) => {
  let count = 0;
  for (let index = 0; index < a.length; index++) if (a[index] !== b[index]) count += 1;
  return count;
};
const fresh = await readAfter(() => {});
const afterPreview = await readAfter((engine) => engine.renderAt(4000n));
const afterExport = await readAfter(async (engine) => {
  const ticket = engine.beginExportAt(4000n, "h264");
  if (ticket.kind === "rendered") await ticket.readback;
});
const previewDiffers = differing(fresh, afterPreview);
const exportDiffers = differing(fresh, afterExport);
report({ ok: fresh.length === 320 * 180 * 4 && previewDiffers === 0 && exportDiffers === 0, previewDiffers, exportDiffers });
`;
}

export function pluginProcess() {
  return `${prelude}
const { loadPlugin } = await import("alpha2/plugins");
const { runProcessor } = await import("alpha2/process");
const { ALL_FORMATS, BlobSource, EncodedPacketSink, Input } = await import("mediabunny");
const sha256 = async (bytes) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))]
  .map((byte) => byte.toString(16).padStart(2, "0")).join("");
const loadFixture = async (name) => {
  const url = "/plugins/target/browser-fixtures/fixtures/" + name + "/manifest.json";
  const manifestBytes = await (await fetch(url)).arrayBuffer();
  return loadPlugin(wasm, url, await sha256(manifestBytes));
};
const audioGain = await loadFixture("audio-gain");
const matteBox = await loadFixture("matte-box");
const audioResult = await runProcessor({
  binding: wasm,
  project,
  request: {
    params: { gain: 0.5, skip_leading_samples: 480 },
    input: { from: "timeline", range: { start: 1_200_000, end: 1_212_000 } },
  },
  timelineAudio: (_start, frames) => ({
    left: new Float32Array(frames).fill(0.8),
    right: new Float32Array(frames).fill(-0.4),
  }),
}, audioGain);
const audioOut = audioResult.outputs.audio;
if (audioOut?.kind !== "audio") throw new Error("expected audio output");
const wavView = new DataView(await audioOut.blob.arrayBuffer());
let samplesAt = 12;
while (wavView.getUint32(samplesAt) !== 0x64617461)
  samplesAt += 8 + wavView.getUint32(samplesAt + 4, true);
samplesAt += 8;
let leadingZero = true;
for (let frame = 0; frame < 480; frame += 1) {
  if (wavView.getFloat32(samplesAt + frame * 8, true) !== 0 || wavView.getFloat32(samplesAt + frame * 8 + 4, true) !== 0) {
    leadingZero = false;
    break;
  }
}
const scaledLeft = wavView.getFloat32(samplesAt + 480 * 8, true);
let emptyAudioCode;
try {
  await runProcessor({
    binding: wasm,
    project,
    request: {
      params: { emit_nothing: true },
      input: { from: "timeline", range: { start: 1_200_000, end: 1_212_000 } },
    },
    timelineAudio: (_start, frames) => ({
      left: new Float32Array(frames).fill(0.5),
      right: new Float32Array(frames).fill(0.5),
    }),
  }, audioGain);
} catch (error) {
  emptyAudioCode = error?.code;
}
let oddMatteCode;
try {
  await runProcessor({
    binding: wasm,
    project,
    request: {
      params: { width: 255, height: 256 },
      input: { from: "timeline", range: { start: 1_200_000, end: 1_208_000 }, size: 64, frame_rate: { num: 30, den: 1 } },
    },
    timelineFrame: (_time, width, height) => ({ width, height, rgba: new Uint8Array(width * height * 4) }),
  }, matteBox);
} catch (error) {
  oddMatteCode = error?.code;
}
let matteResult;
let skipped;
try {
  matteResult = await runProcessor({
    binding: wasm,
    project,
    request: {
      input: { from: "timeline", range: { start: 1_200_000, end: 1_220_000 }, size: 64, frame_rate: { num: 24, den: 1 } },
    },
    timelineFrame: (_time, width, height) => ({ width, height, rgba: new Uint8Array(width * height * 4) }),
  }, matteBox);
} catch (error) {
  if (error?.code === "ENCODE_ERROR" && /no supported WebCodecs matte video encoder/i.test(String(error?.message))) {
    skipped = { skipped: error.message, capability: "webcodecs-video" };
  } else {
    throw error;
  }
}
if (skipped !== undefined) {
  report(skipped);
} else {
  const matteOut = matteResult.outputs.matte;
  if (matteOut?.kind !== "video_matte") throw new Error("expected video_matte output");
  const input = new Input({ source: new BlobSource(matteOut.blob), formats: ALL_FORMATS });
  const matteTicks = [];
  try {
    const track = await input.getPrimaryVideoTrack();
    if (track === null) throw new Error("matte MP4 has no video track");
    for await (const packet of new EncodedPacketSink(track).packets())
      matteTicks.push(Math.round(packet.timestamp * 120_000));
    matteTicks.sort((a, b) => a - b);
  } finally {
    input.dispose();
  }
  report({
    ok: audioOut.frames === 4800
      && leadingZero
      && Math.abs(scaledLeft - 0.4) < 1e-5
      && emptyAudioCode === "EXTRACTOR_FAILED"
      && oddMatteCode === "INVALID_EMIT"
      && (matteOut.codec === "h264" || matteOut.codec === "vp9" || matteOut.codec === "av1")
      && matteOut.width === 256
      && matteOut.height === 256
      && matteOut.frames === 4
      && JSON.stringify(matteTicks) === JSON.stringify([0, 5000, 10_000, 15_000]),
    audioFrames: audioOut.frames,
    leadingZero,
    scaledLeft,
    emptyAudioCode,
    oddMatteCode,
    codec: matteOut.codec,
    matteFrames: matteOut.frames,
    matteTicks,
  });
}
`;
}
