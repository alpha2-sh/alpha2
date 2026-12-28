export function cpuWorkingSet() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const color = JSON.stringify({ primaries: "bt709", transfer: "bt709", matrix: "bt709", range: "limited", dynamic_range: "sdr" });
const run = async ({ count, planes: [w, h], output: [width, height], deep = false, image = false }) => {
  const engine = WebEffectRegistry.createCpu(new OffscreenCanvas(64, 36));
  const ids = Array.from({ length: count }, (_, index) => "s" + index);
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "set", name: "Set", settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: ids.map((id) => ({ id, locator: "fixture://" + id, kind: image ? "image" : "video" })),
    timeline: { tracks: ids.map((id, index) => ({ id: "t" + id, name: id, kind: "video", clips: [{
      id: "c" + id, source_id: id, timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
      visual: { position: { mode: "constant", value: { x: 0.25 + 0.5 * (index % 2), y: 0.25 + 0.5 * (index >> 1) } },
        scale: { mode: "constant", value: { x: 0.5, y: 0.5 } } } }] })) },
  }));
  const bytes = deep ? 2 : 1, luma = w * h * bytes, visible = Uint32Array.from([0, 0, w, h]);
  const data = image ? new Uint8Array(w * h * 4).fill(255) : new Uint8Array(luma * 3 / 2);
  if (!image && deep) new Uint16Array(data.buffer).fill(512, 0); else if (!image) data.fill(128);
  const layout = Uint32Array.from([0, w * bytes, luma, w * bytes / 2, luma * 5 / 4, w * bytes / 2]);
  let ticket = engine.beginExportAt(0n, "h264");
  const uploads = [];
  for (const need of ticket.kind === "waiting" ? ticket.missingFrames : []) {
    try {
      if (image) engine.uploadPresentedRgbaImage(need.sourceId, w, h, data, false, width, height);
      else engine.uploadYuvFrame(need.sourceId, BigInt(need.mediaTimeTicks), deep ? "I420P10" : "I420", w, h, data, layout, visible, w, h,
        color, "left", width, height, 0, false);
      uploads.push("taken");
    } catch (error) {
      uploads.push([error.code, error.failure?.stage, error.failure?.requestedBytes].join(" ") || String(error));
    }
  }
  const held = Number(engine.uploadedFrameBytes);
  if (uploads.every((upload) => upload === "taken")) ticket = engine.beginExportAt(0n, "h264");
  const result = { count, planes: w + "x" + h + (image ? " image" : deep ? " 10-bit" : ""), output: width + "x" + height, uploads, held, frame: ticket.kind };
  engine.free();
  return result;
};
const uhd = [3840, 2160], hd = [1920, 1080];
/** @type {any[]} */
const cases = [
  { count: 4, planes: uhd, output: uhd }, { count: 4, planes: hd, output: uhd }, { count: 4, planes: uhd, output: uhd, deep: true },
  { count: 3, planes: uhd, output: uhd, deep: true }, { count: 3, planes: uhd, output: uhd, image: true },
  { count: 3, planes: uhd, output: uhd }, { count: 2, planes: uhd, output: uhd, deep: true }, { count: 2, planes: uhd, output: uhd, image: true },
  { count: 4, planes: uhd, output: hd },
  { count: 4, planes: [854, 480], output: uhd }, { count: 5, planes: [854, 480], output: uhd },
];
const rows = [];
for (const one of cases) rows.push(await run(one));
report({ ok: rows.every((row) => row.frame === "rendered"), rows });
`;
}

export function cpuWorkingSetEditor() {
  return `
const { createEditor, createEmptyDocument } = await import("/packages/js/editor/dist/index.js");
const { createBrowserBridge } = await import("/packages/js/editor/dist/browser/index.js");
const { BufferTarget, CanvasSource, getFirstEncodableVideoCodec, Mp4OutputFormat, Output } = await import("mediabunny");
const q = new URL(location.href).searchParams;
const [w, h] = [3840, 2160];
const paint = (width, height, color) => {
  const canvas = new OffscreenCanvas(width, height), context = canvas.getContext("2d");
  context.fillStyle = color; context.fillRect(0, 0, width, height);
  return canvas;
};
const still = async (name, width, height, color) => new File([await paint(width, height, color).convertToBlob({ type: "image/png" })], name, { type: "image/png" });
const codec = await getFirstEncodableVideoCodec(["avc", "vp9"], { width: 3840, height: 2160, bitrate: 2_000_000 });
if (codec === null) skip("webcodecs-video", "this browser encodes neither H.264 nor VP9 at 3840x2160");
const video = async (name, color) => {
  const target = new BufferTarget(), output = new Output({ format: new Mp4OutputFormat(), target });
  const source = new CanvasSource(paint(3840, 2160, color), { codec, bitrate: 2_000_000 });
  output.addVideoTrack(source, { frameRate: 30 });
  await output.start();
  for (let frame = 0; frame < 6; frame += 1) await source.add(frame / 30, 1 / 30);
  await output.finalize();
  return new File([target.buffer], name, { type: "video/mp4" });
};
const files = [await still("background.png", 3840, 2160, "#204060"), await video("a.mp4", "#802020"), await video("b.mp4", "#208020"), await still("logo.png", 256, 256, "#ffffff")];
const say = (error) => ({ code: error?.code ?? null, message: String(error?.message ?? error).slice(0, 400), stage: error?.failure?.stage ?? null, requestedBytes: error?.failure?.requestedBytes ?? null, frameIndex: error?.failure?.frameIndex ?? null });
const errors = [];
const editor = createEditor({ document: createEmptyDocument({ width: w, height: h }) });
const bridge = createBrowserBridge({ editor, audio: false, previewScale: 0.25, renderer: /** @type {any} */ (q.get("renderer") ?? "auto"),
  runtimeAssets: { wasmUrl: "/packages/js/alpha2/wasm/alpha2_wasm_bg.wasm" }, onError: (error) => errors.push(say(error)) });
const canvas = document.createElement("canvas");
document.body.append(canvas);
await bridge.bindPreview(canvas);
const { assetIds } = await bridge.importFiles(files);
const frame = 4000, clips = [[0, 9], [0, 6], [3, 9], [0, 9]];
/** @type {any[]} */
const commands = assetIds.map((id, index) => {
  const [from, to] = clips[index];
  return { type: "track.add", track: { id: "t" + index, name: "T" + index, kind: "video", clips: [{
    id: "c" + index, source_id: id, timeline_range: { start: from * frame, end: to * frame }, source_range: { start: 0, end: (to - from) * frame },
    ...(index === 2 ? { visual: { opacity: { mode: "constant", value: 0.5 } } } : index === 3 ? { visual: { scale: { mode: "constant", value: { x: 0.1, y: 0.1 } } } } : {}) }] } };
});
const placed = editor.dispatch({ type: "transaction", commands });
if (placed.ok === false) throw placed.error;
const look = async (at) => bridge.seek(at * frame).then((rendered) => rendered, say);
const preview = { start: await look(0), crossfade: await look(4) };
const container = (await bridge.videoEncoders()).avc ? "mp4" : "webm";
const job = bridge.startExport({ includeAudio: false, container, output: { kind: "memory" } });
/** @type {any} */
const exported = await job.result.then((artifact) => ({ frames: artifact.report.frames }), say);
report({ ok: preview.start === true && preview.crossfade === true && errors.length === 0 && exported.frames === 9, project: [w, h], sources: commands.length, renderer: bridge.capabilities.renderer, preview, errors: errors.slice(0, 4), exported,
  attempts: job.attempts.map((one) => ({ renderer: one.renderer, profile: one.profile.name, outcome: one.outcome, code: one.failure?.code, message: one.failure?.message?.slice(0, 200), decision: one.decision })) });
await bridge.dispose();
`;
}
