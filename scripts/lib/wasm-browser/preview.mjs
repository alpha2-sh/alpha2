import { BARS, EDITOR_HOST, FRAME_COUNT } from "./bars.mjs";

const PRESENT_HELPERS = `
// Capture in the presenting task; the next task may find the drawing buffer cleared.
const capture = (canvas, x, y, width = 1, height = 1) => {
  const shot = new VideoFrame(canvas, { timestamp: 0 });
  const probe = new OffscreenCanvas(canvas.width, canvas.height).getContext("2d");
  probe.drawImage(shot, 0, 0);
  shot.close();
  return probe.getImageData(x, y, width, height).data;
};
`;

// An unchanged frame submits no work and takes no canvas texture. Whether the compositor keeps
// showing it can only be checked by eye in a headed browser.
export function previewUnchangedFrame() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
${PRESENT_HELPERS}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
let acquired = 0;
const acquire = GPUCanvasContext.prototype.getCurrentTexture;
GPUCanvasContext.prototype.getCurrentTexture = function (...args) {
  acquired += 1;
  return acquire.apply(this, args);
};
const control = await presentationControl((surface) => capture(surface, 4, 4), 8, 8);
const canvas = new OffscreenCanvas(8, 8);
const engine = await WebEffectRegistry.createForCanvas(canvas);
const adapter = webgpuAdapter(engine);
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "still", name: "Still",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "image" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const size = Array.from(engine.previewSize);
const upload = (value) =>
  engine.uploadRgbaImage("s", 16, 16, new Uint8Array(16 * 16 * 4).fill(value));
const submissions = () => JSON.parse(engine.diagnostics()).work.graphSubmissions;
const render = (ticks) => {
  const before = { submissions: submissions(), acquired };
  const played = JSON.parse(engine.renderAt(BigInt(ticks)));
  return {
    ticks, unchanged: played.unchanged, repeated: played.repeated,
    submissions: submissions() - before.submissions, acquired: acquired - before.acquired,
  };
};
const read = () => Array.from(capture(canvas, 4, 4));
const later = () => new Promise((resolve) => setTimeout(resolve, 20));
upload(200);
const first = render(0);
const drawn = read();
await later();
const same = render(4000);
await later();
const next = render(8000);
upload(60);
const reuploaded = render(12000);
const redrawn = read();
const deviceLost = engine.deviceLost;
engine.free();
const paced = JSON.stringify(size) === "[8,8]" &&
  !first.unchanged && first.submissions === 1 && first.acquired === 1 &&
  [same, next].every((step) => step.unchanged && !step.repeated && step.submissions === 0 && step.acquired === 0) &&
  !reuploaded.unchanged && reuploaded.submissions === 1 && reuploaded.acquired === 1;
const details = { size, first, same, next, reuploaded, drawn, redrawn, deviceLost, adapter, control };
// A device lost on presenting is the browser's.
if (paced && deviceLost)
  skip("webgpu-present", "the device was lost presenting to the canvas", details);
report({ ok: paced && drawn[0] > redrawn[0] && redrawn[0] > 0 && !deviceLost, ...details });
`;
}

export function previewFullResolution() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
${PRESENT_HELPERS}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const [width, height] = [1280, 720];
const control = await presentationControl((surface) => capture(surface, 8, 8), 16, 16);
const canvas = new OffscreenCanvas(16, 16);
const engine = await WebEffectRegistry.createForCanvas(canvas);
const adapter = webgpuAdapter(engine);
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "checker", name: "Checker",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const half = Array.from(engine.previewSize);
let refused = null;
try {
  engine.setPreviewScale(0);
} catch (error) {
  refused = error.code ?? String(error);
}
engine.setPreviewScale(1);
const full = Array.from(engine.previewSize);
canvas.width = full[0];
canvas.height = full[1];
engine.resizeSurface(full[0], full[1]);
const pixels = new Uint8Array(width * height * 4);
for (let y = 0; y < height; y++)
  for (let x = 0; x < width; x++) {
    const value = (x + y) % 2 ? 255 : 0;
    pixels.set([value, value, value, 255], (y * width + x) * 4);
  }
engine.uploadRgbaFrame("s", 0n, width, height, pixels);
const played = JSON.parse(engine.renderAt(0n));
const presented = [canvas.width, canvas.height];
const shown = capture(canvas, 0, 0, width, height);
let wrong = 0;
for (let y = 0; y < height; y++)
  for (let x = 0; x < width; x++) {
    const expected = (x + y) % 2 ? 255 : 0;
    if (Math.abs(shown[(y * width + x) * 4] - expected) > 1) wrong += 1;
  }
const deviceLost = engine.deviceLost;
engine.free();
const sized = JSON.stringify(half) === "[640,360]" && JSON.stringify(full) === "[1280,720]" &&
  refused === "INVALID_INPUT" && played.missingSources.length === 0 &&
  JSON.stringify(presented) === "[1280,720]";
const details = { half, full, refused, presented, wrong, deviceLost, adapter, control };
// A device lost on presenting is the browser's, but a blank capture fails since the control worked.
if (sized && deviceLost)
  skip("webgpu-present", "the device was lost presenting to the canvas", details);
report({ ok: sized && wrong === 0 && !deviceLost, ...details });
`;
}

// A caller that presents on every animation frame without awaiting, over a 2160p source, keeps at
// most one presentation running and one waiting, and the picture keeps advancing.
export function previewEveryAnimationFrame() {
  return `
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Player } = await import("/packages/js/alpha2/dist/player.js");
const [width, height] = [3840, 2160];
const origin = location.origin;
const source = \`
import init, { WebEffectRegistry } from "\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js";
import { createWasmRenderWorkerHost, installRenderWorker } from "\${origin}/packages/js/alpha2/dist/worker.js";
await init();
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, \${JSON.stringify(JSON.stringify({
  schema_version: 1, id: "uhd", name: "UHD",
  settings: { width: 3840, height: 2160, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", locator: "fixture://video", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "video",
    timeline_range: { start: 0, end: 1200000 }, source_range: { start: 0, end: 1200000 } }] }] },
}))}));
self.postMessage({ type: "test-ready" });
\`;
const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
await new Promise((resolve, reject) => {
  worker.addEventListener("message", function ready(event) {
    if (event.data?.type === "test-ready") { worker.removeEventListener("message", ready); resolve(); }
  });
  worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
});
const backend = new WorkerRenderBackend(worker);
let inFlight = 0;
let mostInFlight = 0;
let posted = 0;
const drawn = [];
const present = backend.present.bind(backend);
backend.present = async (timeTicks) => {
  posted += 1;
  inFlight += 1;
  mostInFlight = Math.max(mostInFlight, inFlight);
  try {
    const result = await present(timeTicks);
    if (result.missingFrames.length === 0) drawn.push(result.presentedTimeTicks);
    return result;
  } finally {
    inFlight -= 1;
  }
};
const element = document.createElement("canvas");
element.width = 640;
element.height = 360;
document.body.replaceChildren(element);
const luma = new Uint8Array(width * height * 3 / 2);
const player = new Alpha2Player(backend, {
  onRefill: async (requests) => {
    for (const request of requests) {
      luma.fill(16 + Number((request.mediaTimeTicks / 4000n) % 200n), 0, width * height);
      luma.fill(128, width * height);
      await player.uploadVideoFrame({ sourceId: request.sourceId, requestedTimeTicks: request.mediaTimeTicks,
        decodedTimeTicks: request.mediaTimeTicks, generation: request.generation,
        frame: new VideoFrame(luma, { format: "I420", codedWidth: width, codedHeight: height, timestamp: 0,
          colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false } }) });
    }
  },
});
await player.initialize(element.transferControlToOffscreen());
const failures = [];
let requested = 0;
let mostOutstanding = 0;
let outstanding = 0;
const started = performance.now();
await new Promise((resolve) => {
  const tick = () => {
    if (performance.now() - started > 3000) return resolve();
    const time = BigInt(requested++) * 4000n;
    outstanding += 1;
    mostOutstanding = Math.max(mostOutstanding, outstanding);
    player.present(time).catch((error) => failures.push(String(error?.message ?? error)))
      .finally(() => (outstanding -= 1));
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
});
const last = await player.present(BigInt(requested) * 4000n);
player.dispose();
worker.terminate();
const advancing = drawn.every((time, index) => index === 0 || time > drawn[index - 1]);
report({
  ok: mostInFlight === 1 && failures.length === 0 && drawn.length >= 3 && advancing
    && last?.presentedTimeTicks === BigInt(requested) * 4000n,
  requested, posted, mostInFlight, mostOutstanding, drawnCount: drawn.length,
  firstDrawn: String(drawn[0]), lastDrawn: String(drawn.at(-1)), failures: failures.slice(0, 3),
});
`;
}

export function playerCutToAnotherFile() {
  return `
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Player } = await import("/packages/js/alpha2/dist/player.js");
const { DecoderRefillCoordinator } = await import("/packages/js/alpha2/dist/media.js");
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const { BufferTarget, canEncodeVideo, Mp4OutputFormat, Output, VideoSample, VideoSampleSource } = await import("mediabunny");
const query = new URL(location.href).searchParams;
const FRAME = 4000;
const CUT = 45;
const inPoint = Number(query.get("in") ?? 110);
const [width, height] = (query.get("size") ?? "1280x720").split("x").map(Number);
if (!(await canEncodeVideo("avc", { width, height, bitrate: 4_000_000 })))
  skip("webcodecs-video", "this browser has no H.264 encoder");
const makeFile = async (shade) => {
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
  const source = new VideoSampleSource({ codec: "avc", bitrate: 4_000_000, keyFrameInterval: 1000 });
  output.addVideoTrack(source, { frameRate: 30 });
  await output.start();
  const pixels = new Uint8Array(width * height * 3 / 2).fill(128);
  for (let index = 0; index < inPoint + CUT + 30; index += 1) {
    pixels.fill(shade + (index % 60), 0, width * height);
    const sample = new VideoSample(pixels, { format: "I420", codedWidth: width, codedHeight: height, timestamp: index / 30, duration: 1 / 30 });
    await source.add(sample);
    sample.close();
  }
  await output.finalize();
  return new Blob([/** @type {ArrayBuffer} */ (output.target.buffer)]);
};
/** @type {Record<string, Blob>} */
const files = { a: await makeFile(20), b: await makeFile(120) };
let outputs = 0;
const NativeDecoder = globalThis.VideoDecoder;
globalThis.VideoDecoder = class extends NativeDecoder {
  constructor(/** @type {VideoDecoderInit} */ init) {
    super({ ...init, output: (frame) => {
      outputs += 1;
      init.output(frame);
    } });
  }
};
const origin = location.origin;
const clip = (id, source, start, from) => ({
  id, source_id: source, timeline_range: { start: start * FRAME, end: (start + CUT) * FRAME },
  source_range: { start: from * FRAME, end: (from + CUT) * FRAME },
});
const play = async (second, lookAheadTicks) => {
  const project = { schema_version: 1, id: "cut", name: "Cut",
    settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: ["a", "b"].map((id) => ({ id, locator: "fixture://" + id, kind: "video" })),
    timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [clip("c1", "a", 0, 0), second] }] } };
  const script = \`
import init, { WebEffectRegistry } from "\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js";
import { createWasmRenderWorkerHost, installRenderWorker } from "\${origin}/packages/js/alpha2/dist/worker.js";
await init();
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, \${JSON.stringify(JSON.stringify(project))}));
self.postMessage({ type: "test-ready" });
\`;
  const worker = new Worker(URL.createObjectURL(new Blob([script], { type: "text/javascript" })), { type: "module" });
  await new Promise((resolve, reject) => {
    worker.addEventListener("message", function ready(event) {
      if (event.data?.type === "test-ready") { worker.removeEventListener("message", ready); resolve(undefined); }
    });
    worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
  });
  const asked = [];
  const coordinator = new DecoderRefillCoordinator((id) => MediabunnyVideoDecoder.open(id, files[id], headers), (frame) => player.uploadVideoFrame(frame));
  const player = new Alpha2Player(new WorkerRenderBackend(worker), {
    lookAheadTicks,
    onRefill: async (requests) => {
      asked.push(...requests.map(({ consumerId }) => consumerId));
      await Promise.all(requests.map((request) => coordinator.refill(request)));
    },
  });
  const element = document.createElement("canvas");
  element.width = width;
  element.height = height;
  document.body.replaceChildren(element);
  await player.initialize(element.transferControlToOffscreen());
  const waits = [];
  let decodedAtCut;
  let askedAtCut;
  let due = performance.now();
  for (let frame = 0; frame < CUT + 10; frame += 1) {
    const wait = due - performance.now();
    if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
    due = Math.max(due + 1000 / 30, performance.now());
    const before = { outputs, asked: asked.length, at: performance.now() };
    const shown = await player.present(BigInt(frame * FRAME));
    if (shown?.missingFrames.length !== 0) throw new Error("frame " + frame + " is not shown");
    waits.push(performance.now() - before.at);
    if (frame !== CUT) continue;
    decodedAtCut = outputs - before.outputs;
    askedAtCut = asked.slice(before.asked);
  }
  coordinator.close();
  player.dispose();
  worker.terminate();
  const usual = waits.filter((_, frame) => frame > 0 && frame !== CUT).sort((x, y) => x - y);
  return { cutMs: Math.round(waits[CUT]), usualMs: Math.round(usual[usual.length >> 1]), longestOtherMs: Math.round(usual.at(-1)), decodedAtCut, askedAtCut };
};
const other = clip("c2", "b", CUT, inPoint);
const ahead = await play(other, undefined);
const without = await play(other, 0);
const more = query.has("all")
  ? { jump: await play(clip("c2", "a", CUT, inPoint), undefined), jumpWithout: await play(clip("c2", "a", CUT, inPoint), 0),
      split: await play(clip("c2", "a", CUT, CUT), undefined), splitWithout: await play(clip("c2", "a", CUT, CUT), 0) }
  : {};
report({ ok: ahead.askedAtCut.length === 0 && ahead.decodedAtCut < 30 && without.askedAtCut.length === 1 && without.decodedAtCut >= 50,
  ahead, without, ...more });
`;
}

export function editorPreviewCapturesFinishedWork(simulations = []) {
  const simulated = simulations.length > 0;
  return `${BARS}${EDITOR_HOST}${FRAME_COUNT}${PRESENT_HELPERS}
if (!(await navigator.gpu?.requestAdapter())) skip("webgpu", "no WebGPU adapter");
${simulated ? "await presentationControl((surface) => capture(surface, 4, 4), 8, 8);" : ""}
const renderer = ${JSON.stringify(simulated ? "gpu" : "auto")};
const seeks = Number(new URL(location.href).searchParams.get("seeks") ?? 12);
const hashOf = async (canvas) => {
  const copy = new OffscreenCanvas(240, 135).getContext("2d", { willReadFrequently: true });
  copy.drawImage(canvas, 0, 0, 240, 135);
  const digest = await crypto.subtle.digest("SHA-256", copy.getImageData(0, 0, 240, 135).data);
  return Array.from(new Uint8Array(digest).subarray(0, 6)).join(".");
};
const [counted, large] = [await mediaFile("h264-frame-count-30.mp4"), await mediaFile("h264-4k-long-gop.mp4")];
const found = {};
const wrong = [];
for (const [thread, simulated] of [["worker", ${JSON.stringify(simulations)}], ["page", undefined]]) {
  const first = [];
  for (let turn = 0; turn < 3; turn += 1) {
    const opened = await openEditor(counted, "count.mp4", { size: [160, 96], frames: 30, simulated, renderer });
    await opened.seek(21);
    first.push(numberShown(opened.canvas));
    if (turn === 2) {
      const shown = [];
      for (let index = 0; index < seeks; index += 1) {
        const frame = (index * 11 + 3) % 30;
        await opened.seek(frame);
        shown.push([frame, numberShown(opened.canvas)]);
      }
      const late = shown.filter(([frame, seen]) => frame !== seen);
      if (late.length > 0) wrong.push(thread + ": other frames after a seek " + JSON.stringify(late));
    }
    await opened.close();
  }
  if (first.some((frame) => frame !== 21)) wrong.push(thread + ": first pictures " + first.join(" "));
  const opened = await openEditor(large, "large.mp4", { size: [960, 540], frames: 300, simulated, renderer });
  const visits = new Map();
  for (let index = 0; index < seeks; index += 1) {
    const frame = [0, 150, 1, 151, 2, 0, 1, 150, 2, 151][index % 10];
    await opened.seek(frame);
    visits.set(frame, (visits.get(frame) ?? new Set()).add(await hashOf(opened.canvas)));
  }
  const { errors } = opened;
  await opened.close();
  const changed = [...visits].filter(([, pictures]) => pictures.size > 1).map(([frame]) => frame);
  const different = new Set([...visits.values()].flatMap((pictures) => [...pictures])).size;
  if (changed.length > 0) wrong.push(thread + ": frames with more than one picture " + changed.join(" "));
  if (different < visits.size) wrong.push(thread + ": " + visits.size + " frames gave " + different + " pictures");
  if (errors.length > 0) wrong.push(thread + ": " + errors[0]);
  found[thread] = { first, frames: visits.size, different };
}
report({ ok: wrong.length === 0, wrong, found });
`;
}
