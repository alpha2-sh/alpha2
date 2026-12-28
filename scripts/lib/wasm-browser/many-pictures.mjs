/**
 * `n` pictures in one frame of the editor, drawn in the preview and exported.
 *
 * @param {Record<string, string>} defaults Values for query names the URL leaves out: `w`, `h`,
 *   `n`, `pw`, `ph`, `type`, `renderer`, `scale`, `worker`, `steps`, `rebind`, `auto`, `extract`,
 *   `preview`, `export`.
 */
export function manyPictures(defaults = {}) {
  return `
const { createEditor, createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const { createBrowserBridge } = await import("/packages/js/editor/dist/browser/index.js");
const { WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
const q = new URLSearchParams({ ...${JSON.stringify(defaults)}, ...Object.fromEntries(new URL(location.href).searchParams) });
const number = (name, fallback) => Number(q.get(name) ?? fallback);
const [w, h, n, pw, ph] = [number("w", 3840), number("h", 2160), number("n", 17), number("pw", 64), number("ph", 64)];
const renderer = /** @type {any} */ (q.get("renderer") ?? "gpu");
const useWorker = q.get("worker") === "1";
const steps = (q.get("steps") ?? String(n)).split(",").map(Number);
const previewScale = number("scale", 0.25);
const wantsExport = q.get("export") !== "0";
if (renderer === "gpu") await skipWithoutGpu();

const uploads = { count: 0, bytes: 0, exportCount: 0 };
let exporting = false;
const image = WebEffectRegistry.prototype.uploadPresentedRgbaImage;
WebEffectRegistry.prototype.uploadPresentedRgbaImage = function (...args) {
  if (exporting) uploads.exportCount += 1; else { uploads.count += 1; uploads.bytes += args[3].byteLength; }
  return image.apply(this, args);
};

const columns = Math.ceil(Math.sqrt(n));
const colorOf = (index) => [40 + (index * 53) % 200, 40 + (index * 97) % 200, 40 + (index * 151) % 200];
const picture = async (index) => {
  if (q.get("type") === "svg")
    return new File(['<svg xmlns="http://www.w3.org/2000/svg" width="' + pw + '" height="' + ph + '"><rect width="100%" height="100%" fill="rgb(' + colorOf(index).join() + ')"/></svg>'], "p" + index + ".svg", { type: "image/svg+xml" });
  const canvas = new OffscreenCanvas(pw, ph);
  const context = canvas.getContext("2d");
  context.fillStyle = "rgb(" + colorOf(index).join() + ")";
  context.fillRect(0, 0, pw, ph);
  const type = q.get("type") ?? "image/png";
  return new File([await canvas.convertToBlob({ type, quality: 0.9 })], "p" + index + (type === "image/png" ? ".png" : ".jpg"), { type });
};
const files = [];
for (let index = 0; index < Math.max(n, ...steps); index += 1) files.push(await picture(index));

const errors = [];
const say = (error) => ({ name: error?.name ?? null, code: error?.code ?? null,
  message: String(error?.message ?? error).slice(0, 700),
  ...(error?.failure ? { failure: { code: error.failure.code, phase: error.failure.phase, stage: error.failure.stage, requestedBytes: error.failure.requestedBytes, attempts: error.failure.attempts ?? null } } : {}),
  ...(error?.cause ? { cause: { code: error.cause.code ?? null, message: String(error.cause.message ?? error.cause).slice(0, 300) } } : {}) });
const editor = createEditor({ document: createEmptyDocument({ width: w, height: h }) });
const bridge = createBrowserBridge({ editor, audio: false, renderer, previewScale,
  runtimeAssets: { wasmUrl: "/packages/js/alpha2/wasm/alpha2_wasm_bg.wasm",
    extensionModuleUrls: { core: "/packages/js/alpha2/wasm/alpha2_extensions_bg.wasm" },
    ...(useWorker ? { workerFactory: () => new Worker("/worker-modules/packages/js/editor/dist/browser/worker-entry.js", { type: "module" }) } : {}) },
  onError: (error) => errors.push(say(error)),
});
const canvas = document.createElement("canvas");
document.body.append(canvas);
const span = { start: 0, end: 4000 };
const bind = q.get("preview") === "0" ? null : await bridge.bindPreview(canvas).then(() => null, say);
const ids = [];
const pixels = [];
const seen = (/** @type {any} */ from = canvas) => {
  const copy = new OffscreenCanvas(from.width, from.height);
  const context = copy.getContext("2d", { willReadFrequently: true });
  context.drawImage(from, 0, 0);
  let shown = 0;
  pixels.length = 0;
  for (let index = 0; index < ids.length; index += 1) {
    const x = Math.floor(((index % columns) + 0.5) / columns * copy.width);
    const y = Math.floor((Math.floor(index / columns) + 0.5) / columns * copy.height);
    const [r, g, b] = context.getImageData(x, y, 1, 1).data;
    const want = colorOf(index);
    if (index < 4) pixels.push([r, g, b, ...want]);
    if (Math.abs(r - want[0]) + Math.abs(g - want[1]) + Math.abs(b - want[2]) < 30) shown += 1;
  }
  return shown;
};
/** @type {any[]} */
const rows = [];
const { assetIds: imported } = await bridge.importFiles(files);
for (const until of steps) {
  const before = uploads.count, errorsBefore = errors.length;
  const assetIds = imported.slice(ids.length, until);
  /** @type {any[]} */
  const commands = assetIds.map((id, offset) => {
    const index = ids.length + offset;
    return { type: "track.add", track: { id: "t" + index, kind: "video", name: "T" + index, clips: [{
      id: "c" + index, source_id: id, timeline_range: span, source_range: span,
      visual: { position: { mode: "constant", value: { x: ((index % columns) + 0.5) / columns, y: (Math.floor(index / columns) + 0.5) / columns } },
        scale: { mode: "constant", value: { x: 0.8 / columns, y: 0.8 / columns } } },
    }] } };
  });
  ids.push(...assetIds);
  const placed = editor.dispatch({ type: "transaction", commands });
  if (placed.ok === false) throw placed.error;
  if (q.get("preview") === "0") continue;
  const started = performance.now();
  const sought = await bridge.seek(0).then((rendered) => ({ rendered }), (error) => ({ error: say(error) }));
  const ms = Math.round(performance.now() - started);
  const again = q.get("again") === "0" ? null : await bridge.seek(0).then((rendered) => ({ rendered }), (error) => ({ error: say(error) }));
  let shown = q.get("again") === "0" ? null : seen();
  const settledBy = performance.now() + 20_000;
  while (bridge.previewRecoveries > 0 && shown !== null && shown < ids.length && performance.now() < settledBy) {
    await new Promise((resolve) => setTimeout(resolve, 200));
    await bridge.seek(0).catch(() => false);
    shown = seen();
  }
  rows.push({ pictures: ids.length, ...sought, ms, uploads: uploads.count - before, shown, again,
    backend: bridge.previewBackend, drawnBy: bridge.capabilities.renderer?.renderer, issue: bridge.previewIssue ?? null, recoveries: bridge.previewRecoveries,
    errors: errors.slice(errorsBefore) });
}
/** @type {any} */
let rebound = null;
if (q.get("rebind") === "1") {
  const next = document.createElement("canvas");
  const before = uploads.count, errorsBefore = errors.length;
  await bridge.bindPreview(next);
  const started = performance.now();
  rebound = await bridge.seek(0).then((rendered) => ({ rendered }), (error) => ({ error: say(error) }));
  Object.assign(rebound, { ms: Math.round(performance.now() - started), uploads: uploads.count - before, errors: errors.slice(errorsBefore) });
}
let automatic = null;
if (q.get("auto") === "1") {
  const before = uploads.count, errorsBefore = errors.length;
  editor.dispatch({ type: "project.update", patch: { name: "again" } });
  editor.dispatch({ type: "clip.update", id: "c0", patch: { visual: { scale: { mode: "constant", value: { x: 0.1, y: 0.1 } } } } });
  await new Promise((resolve) => setTimeout(resolve, 1500));
  const refreshed = { uploads: uploads.count - before, errors: errors.slice(errorsBefore) };
  const playBefore = uploads.count, playErrors = errors.length;
  const played = await bridge.play().then(() => "playing", (error) => ({ error: say(error) }));
  await new Promise((resolve) => setTimeout(resolve, 1500));
  bridge.pause();
  automatic = { refreshed, played, playUploads: uploads.count - playBefore, playErrors: errors.slice(playErrors) };
}
/** @type {any} */
let extracted = null;
if (q.get("extract") === "1") {
  const looked = [];
  /** @type {any} */
  const extractor = {
    describe: () => ({ id: "app.look", version: 1, params_schema: { type: "object" },
      input: { media: "video", from: ["timeline"], format: "rgba8", max_size: 960 },
      outputs: [{ name: "seen", kind: "scalars", channels: ["n"], interpolation: "hold" }] }),
    video(frame, out) {
      const picture = new OffscreenCanvas(frame.width, frame.height);
      picture.getContext("2d").putImageData(new ImageData(new Uint8ClampedArray(frame.data), frame.width, frame.height), 0, 0);
      looked.push(seen(picture));
      out.sample("seen", frame.time, [looked.at(-1)]);
    },
  };
  extracted = await bridge.extract({ extractor: "app.look", version: 1, outputs: { seen: "seen" },
    input: { from: "timeline", range: { start: 0, end: 4000 }, size: 640, frame_rate: { num: 30, den: 1 } } }, { extractor })
    .then(() => ({ looked }), (error) => ({ error: say(error), looked }));
}
/** @type {any} */
let exported = null;
/** @type {any} */
let job = null;
if (wantsExport) {
  exporting = true;
  await bridge.conform("export_original");
  const container = (await bridge.videoEncoders()).avc ? "mp4" : "webm";
  job = bridge.startExport({ includeAudio: false, container, output: { kind: "memory" } });
  exported = await job.result
    .then(async (/** @type {any} */ artifact) => {
      const { ALL_FORMATS, BlobSource, CanvasSink, Input } = await import("mediabunny");
      const input = new Input({ source: new BlobSource(artifact.kind === "blob" ? artifact.blob : artifact.file), formats: ALL_FORMATS });
      const track = await input.getPrimaryVideoTrack();
      const first = await new CanvasSink(track, { decoderOptions: { hardwareAcceleration: "prefer-software" } }).getCanvas(0);
      const shown = seen(first.canvas);
      input.dispose();
      return { frames: artifact.report.frames, size: [first.canvas.width, first.canvas.height], shown };
    }, (error) => ({ error: say(error) }));
}
const diagnostics = bridge.diagnostics;
const recovered = rows.some((row) => row.recoveries > 0);
const presents = !recovered || (await presentsWebgpu());
const drawn = rows.every((row) => row.rendered && (row.shown === null || row.shown === row.pictures)) && (!recovered || !presents)
  && (steps.length > 1 || rows.every((row) => row.uploads === n * (1 + row.recoveries))) && !rebound?.error && !extracted?.error
  && (!wantsExport || exported?.shown === ids.length);
report({ ok: drawn, presents, extracted, pixels, canvas: [canvas.width, canvas.height], project: [w, h], picture: [pw, ph], bind, rows, rebound, automatic, exported, exportUploads: uploads.exportCount,
  attempts: job?.attempts.map((one) => ({ renderer: one.renderer, profile: one.profile.name, outcome: one.outcome, code: one.failure?.code, message: one.failure?.message?.slice(0, 200), decision: one.decision })),
  renderer: bridge.capabilities.renderer, sourceFrames: diagnostics?.sourceFrames ?? null, adapter: diagnostics?.adapter ?? null });
await bridge.dispose();
`;
}
