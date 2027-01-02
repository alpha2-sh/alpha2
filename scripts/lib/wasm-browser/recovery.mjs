// GPU-loss recovery through two GPU process crashes. Chrome withdraws GPU access after a page's
// second reset, so this case keeps Chrome's 3D API blocking on.

const PAST_ONE_RESET_MS = 1_100;
const RECOVERY_WAIT_MS = 20_000;

// Crashes Chrome's GPU process whenever the page sets its title to `crash-<n>`.
export async function crashGpuOnSignal(cdp, sessionId) {
  let crashes = 0;
  for (;;) {
    const { result } = await cdp.send(
      "Runtime.evaluate",
      { expression: "document.title", returnByValue: true },
      sessionId,
    );
    const title = result?.value ?? "";
    if (title.startsWith("%7B") || title.startsWith("%7b")) return;
    if (title === `crash-${crashes + 1}`) {
      crashes += 1;
      await cdp.send("Browser.crashGpuProcess");
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

const SKIP_WITHOUT_GPU_CRASH = `if (!("userAgentData" in navigator)) skip("browser-gpu-process", "nothing here can crash this browser's GPU process");
`;

// After the first crash the host recovers on the GPU; after the second the player moves it to the
// CPU renderer on a fresh canvas with no further GPU attempt.
export function gpuResetLadder() {
  return `
${SKIP_WITHOUT_GPU_CRASH}const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Player } = await import("/packages/js/alpha2/dist/player.js");
const { pageGpuLosses } = await import("/packages/js/alpha2/dist/gpu-recovery.js");
const { detectBrowserCapabilities } = await import("/packages/js/alpha2/dist/robustness.js");
const capabilities = await detectBrowserCapabilities();
if (!capabilities.webgpu && !capabilities.webgl2) skip("webgpu", "the browser offers no GPU to lose", { capabilities });
// Mode gpu draws on a software adapter (SwiftShader) too.
const mode = capabilities.renderer === "gpu" ? "auto" : "gpu";
const origin = location.origin;
const source = \`
import init, { WebEffectRegistry } from "\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js";
import { createWasmRenderWorkerHost, installRenderWorker } from "\${origin}/packages/js/alpha2/dist/worker.js";
await init();
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, \${JSON.stringify(JSON.stringify({
  schema_version: 1, id: "ladder", name: "Ladder",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", locator: "fixture://video", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "video",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 } }] }] },
}))}, { renderer: \${JSON.stringify(mode)} }));
self.postMessage({ type: "test-ready" });
\`;
const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
const workerErrors = [];
worker.addEventListener("error", (event) => workerErrors.push(String(event.message)));
await new Promise((resolve, reject) => {
  worker.addEventListener("message", function ready(event) {
    if (event.data?.type === "test-ready") { worker.removeEventListener("message", ready); resolve(); }
  });
  worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
});
const backend = new WorkerRenderBackend(worker);
const canvas = () => {
  const element = document.createElement("canvas");
  element.width = 64;
  element.height = 48;
  document.body.replaceChildren(element);
  return element.transferControlToOffscreen();
};
const frame = () => {
  const data = new Uint8Array(64 * 48 * 3 / 2).fill(128);
  data.fill(200, 0, 64 * 48);
  return new VideoFrame(data, { format: "I420", codedWidth: 64, codedHeight: 48, timestamp: 0,
    colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false } });
};
const changes = [];
let surfaces = 0;
const player = new Alpha2Player(backend, {
  onRefill: async (requests) => {
    for (const request of requests)
      await player.uploadVideoFrame({ sourceId: request.sourceId, requestedTimeTicks: request.mediaTimeTicks,
        decodedTimeTicks: request.mediaTimeTicks, generation: request.generation, frame: frame() });
  },
  replaceSurface: async () => { surfaces += 1; return canvas(); },
  onRendererChange: (choice) => changes.push(choice),
});
await player.initialize(canvas());
const initial = backend.rendererChoice;
if (initial?.renderer !== "gpu") skip("webgpu", "the host draws on the CPU from the start", { initial, capabilities });
const workerCapabilities = await backend.detectCapabilities();
const luma = async () => {
  try {
    const ticket = await backend.beginExport(0n, "h264", 0n);
    if (ticket.kind !== "rendered") return null;
    const exported = await ticket.readback;
    const copy = new Uint8Array(exported.allocationSize());
    const planes = await exported.copyTo(copy);
    exported.close();
    return copy[planes[0].offset + 24 * planes[0].stride + 32];
  } catch (error) {
    return String(error?.message ?? error);
  }
};
const onPage = async () => {
  await new Promise((resolve) => setTimeout(resolve, 200));
  const context = new OffscreenCanvas(64, 48).getContext("2d", { willReadFrequently: true });
  context.drawImage(document.querySelector("canvas"), 0, 0);
  return context.getImageData(32, 24, 1, 1).data[3] === 255;
};
const presentOnce = async () => {
  try {
    const result = await player.present(0n);
    return { presented: result?.presentedTimeTicks === 0n };
  } catch (error) {
    return { error: String(error?.message ?? error), code: error?.code ?? null };
  }
};
const recoverAfter = async (recoveries) => {
  const deadline = performance.now() + ${RECOVERY_WAIT_MS};
  let last = null;
  while (performance.now() < deadline) {
    last = await presentOnce();
    if (last.code === "GPU_DEVICE_LOST") return { last, recovered: false };
    if (changes.length >= recoveries && last.presented) return { last, recovered: true };
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return { last, recovered: false };
};
// Live page decoders through the resets: which errors they report, and whether a device-recovery
// request decodes again. Recorded, not required.
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const liveDecoders = [];
for (const file of ["h264-bt709-copy.mp4", "hevc-hvc1.mp4"]) {
  try {
    const blob = await (await fetch("/tests/corpus/" + file)).blob();
    liveDecoders.push({ file, decoder: await MediabunnyVideoDecoder.open(file, blob, headers), at: 0 });
  } catch (error) {
    liveDecoders.push({ file, opened: String(error?.name ?? error) });
  }
}
const decodeLive = async (reason) => {
  const outcomes = {};
  for (const live of liveDecoders) {
    if (live.decoder === undefined) { outcomes[live.file] = live.opened; continue; }
    try {
      const decoded = await live.decoder.refill({ sourceId: live.file, mediaTimeTicks: BigInt(live.at++) * 4000n, reason, generation: 0 });
      decoded.frame.close();
      outcomes[live.file] = "ok" + (live.decoder.softwareFallback === undefined ? "" : " software");
    } catch (error) {
      outcomes[live.file] = String(error?.name) + ": " + String(error?.code ?? error?.message ?? "");
    }
  }
  return outcomes;
};
const liveBefore = await decodeLive("prefetch");
const before = await presentOnce();
const lumaBefore = await luma();
// Headless SwiftShader loses its device presenting to a canvas before any crash.
if (lumaBefore !== 200 && backend.isDeviceLost())
  skip("webgpu-present", "the device was lost presenting to the canvas before any crash", { before, lumaBefore, initial });
document.title = "crash-1";
const first = await recoverAfter(1);
const shownFirst = first.recovered && (await onPage());
const lumaFirst = first.recovered ? await luma() : null;
const liveAfterFirst = { prefetch: await decodeLive("prefetch"), recovery: await decodeLive("device-recovery") };
const afterFirst = { choice: backend.rendererChoice, losses: pageGpuLosses.count(), surfaces };
await new Promise((resolve) => setTimeout(resolve, ${PAST_ONE_RESET_MS}));
document.title = "crash-2";
const second = await recoverAfter(2);
const shownSecond = second.recovered && (await onPage());
const lumaSecond = second.recovered ? await luma() : null;
const liveAfterSecond = { prefetch: await decodeLive("prefetch"), recovery: await decodeLive("device-recovery") };
for (const live of liveDecoders) live.decoder?.close();
const afterSecond = { choice: backend.rendererChoice, losses: pageGpuLosses.count(), surfaces };
for (let index = 0; index < 5; index += 1) await presentOnce();
const finalChoice = backend.rendererChoice;
const workerCapabilitiesAfter = await backend.detectCapabilities();
player.dispose();
report({
  ok: before.presented && lumaBefore === 200 &&
    (mode !== "auto" || workerCapabilities.renderer === initial.renderer) &&
    shownFirst && shownSecond && first.recovered && afterFirst.choice?.renderer === "gpu" && afterFirst.losses === 1 && lumaFirst === 200 &&
    second.recovered && afterSecond.choice?.renderer === "cpu" && afterSecond.losses === 2 && afterSecond.surfaces > afterFirst.surfaces &&
    lumaSecond === 200 && changes.length === 2 && finalChoice?.renderer === "cpu" && workerErrors.length === 0,
  mode, initial, workerCapabilities: workerCapabilities.renderer, lumaBefore,
  first: { ...first, shown: shownFirst, luma: lumaFirst, ...afterFirst },
  second: { ...second, shown: shownSecond, luma: lumaSecond, ...afterSecond },
  rendererChanges: changes.map((choice) => choice.renderer + "/" + choice.backend),
  workerCapabilitiesAfter: workerCapabilitiesAfter.renderer, workerErrors,
  liveDecoders: { before: liveBefore, afterFirst: liveAfterFirst, afterSecond: liveAfterSecond },
});
`;
}

export function lostCanvasSurface() {
  return `
if (!(await navigator.gpu?.requestAdapter())) skip("webgpu", "no WebGPU adapter");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const settle = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** @type {GPUDevice | undefined} */
let device;
const { requestDevice } = GPUAdapter.prototype;
GPUAdapter.prototype.requestDevice = async function (/** @type {any[]} */ ...args) {
  return (device = await requestDevice.apply(this, /** @type {any} */ (args)));
};
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
const span = { start: 0, end: 120000 };
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "red", name: "Red",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", kind: "generated", generator: { type: "fill", paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "s", timeline_range: span, source_range: span }] }] },
}));
const { getCurrentTexture } = GPUCanvasContext.prototype;
let refusals = 0;
GPUCanvasContext.prototype.getCurrentTexture = function () {
  if (refusals > 0) {
    refusals -= 1;
    throw new DOMException("the canvas context is lost", "InvalidStateError");
  }
  return getCurrentTexture.call(this);
};
const code = () => {
  try {
    engine.renderAt(0n);
    return null;
  } catch (error) {
    return /** @type {any} */ (error)?.code ?? String(error);
  }
};
refusals = 1;
const once = { code: code(), lost: engine.deviceLost };
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "empty", name: "Empty",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [], timeline: { tracks: [] },
}));
refusals = 2;
const from = Date.now();
const twice = { code: code(), lost: engine.deviceLost };
const { lostAt } = JSON.parse(engine.lossReport ?? "{}");
const log = () => JSON.stringify(JSON.parse(engine.diagnostics()).gpu);
const after = log();
device?.destroy();
await settle(200);
const later = log();
const marks = (/** @type {string} */ text) => text.split("canvas-surface-lost").length - 1;
report({
  ok: once.code === null && !once.lost && twice.code === "GPU_DEVICE_LOST" && twice.lost
    && lostAt >= from && lostAt <= Date.now() && marks(after) === 1 && later === after,
  once, twice, lostAt, after, later,
});
`;
}

export function transparentFramesAfterGpuLoss() {
  return `
${SKIP_WITHOUT_GPU_CRASH}if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const settle = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const project = JSON.stringify({
  schema_version: 1, id: "overlay", name: "Overlay",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", locator: "fixture://video", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "clip", source_id: "video",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
});
const made = async () => {
  const deadline = performance.now() + 20000;
  for (;;) {
    try {
      const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
      engine.loadProject(project);
      return engine;
    } catch (error) {
      if (performance.now() > deadline) throw error;
      await settle(200);
    }
  }
};
const frame = (width, height, left) => {
  const pixels = new Uint8Array(width * height * 4);
  const row = new Uint8Array(width * 4);
  row.fill(255, (left * width) / 2, ((left + 1) * width) / 2);
  for (let y = height / 4; y < (height * 3) / 4; y += 1) pixels.set(row, y * width * 4);
  return new VideoFrame(pixels, { format: "RGBA", codedWidth: width, codedHeight: height, timestamp: 0 });
};
const moved = async (engine, width, height) => {
  const lumas = [];
  for (const [ticks, left] of [[0n, 1], [4000n, 5]]) {
    engine.uploadPresentedVideoFrame("video", ticks, frame(width, height, left), width, height, 0, false);
    const ticket = engine.beginExportAt(ticks, "h264");
    const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
    if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
    const { offset, stride } = rendered.layout[0];
    const at = (eighths) => rendered.pixels[offset + 24 * stride + eighths * 8 + 4];
    lumas.push([at(1), at(5)]);
  }
  return lumas;
};
const covered = async (engine, ticks) => {
  const white = new VideoFrame(new Uint8Array(1920 * 1080 * 4).fill(255),
    { format: "RGBA", codedWidth: 1920, codedHeight: 1080, timestamp: 0 });
  engine.uploadPresentedVideoFrame("video", ticks, white, 1920, 1080, 0, false);
  const { pixels, layout: [{ offset, stride }] } = await engine.beginExportAt(ticks, "h264").readback;
  return pixels[offset + 24 * stride + 32];
};
const first = await made();
const adapter = webgpuAdapter(first);
const before = await moved(first, 1920, 1080);
if ((await covered(first, 40000n)) !== 235) throw new Error("a white frame is not white before the loss");
document.title = "crash-1";
const deadline = performance.now() + 20000;
while (!first.deviceLost && performance.now() < deadline) await settle(20);
const lost = first.deviceLost;
first.free();
const second = await made();
const recovered = performance.now();
const opaque = [];
for (let ticks = 40000n; ticks < 100000n && opaque.at(-1)?.luma !== 235; ticks += 4000n) {
  opaque.push({ ms: Math.round(performance.now() - recovered), luma: await covered(second, ticks) });
  await settle(20);
}
await settle(1500);
const later = await moved(second, 1920, 1080);
const newCanvas = await moved(second, 1280, 720);
report({ ok: lost && opaque[0].luma === 235 && [later, newCanvas].every((lumas) => JSON.stringify(lumas) === JSON.stringify(before)),
  adapter, lost, before, opaque, later, newCanvas });
`;
}

export function gpuResetTwoHosts() {
  return `
${SKIP_WITHOUT_GPU_CRASH}const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Player } = await import("/packages/js/alpha2/dist/player.js");
const { pageGpuLosses } = await import("/packages/js/alpha2/dist/gpu-recovery.js");
const { detectBrowserCapabilities } = await import("/packages/js/alpha2/dist/robustness.js");
const capabilities = await detectBrowserCapabilities();
if (!capabilities.webgpu && !capabilities.webgl2) skip("webgpu", "the browser offers no GPU to lose", { capabilities });
const mode = capabilities.renderer === "gpu" ? "auto" : "gpu";
const origin = location.origin;
const source = \`
import init, { WebEffectRegistry } from "\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js";
import { createWasmRenderWorkerHost, installRenderWorker } from "\${origin}/packages/js/alpha2/dist/worker.js";
await init();
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, \${JSON.stringify(JSON.stringify({
  schema_version: 1, id: "two", name: "Two",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", locator: "fixture://video", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "video",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 } }] }] },
}))}, { renderer: \${JSON.stringify(mode)} }));
self.postMessage({ type: "test-ready" });
\`;
const canvas = () => {
  const element = document.createElement("canvas");
  element.width = 64;
  element.height = 48;
  document.body.append(element);
  return element.transferControlToOffscreen();
};
const frame = () => {
  const data = new Uint8Array(64 * 48 * 3 / 2).fill(128);
  data.fill(200, 0, 64 * 48);
  return new VideoFrame(data, { format: "I420", codedWidth: 64, codedHeight: 48, timestamp: 0,
    colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false } });
};
const host = async (name) => {
  const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
  await new Promise((resolve, reject) => {
    worker.addEventListener("message", function ready(event) {
      if (event.data?.type === "test-ready") { worker.removeEventListener("message", ready); resolve(); }
    });
    worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
  });
  const backend = new WorkerRenderBackend(worker);
  const changes = [];
  const player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      for (const request of requests)
        await player.uploadVideoFrame({ sourceId: request.sourceId, requestedTimeTicks: request.mediaTimeTicks,
          decodedTimeTicks: request.mediaTimeTicks, generation: request.generation, frame: frame() });
    },
    replaceSurface: async () => canvas(),
    onRendererChange: (choice) => changes.push(choice.renderer + "/" + choice.backend),
  });
  await player.initialize(canvas());
  return { name, player, backend, changes, initial: backend.rendererChoice };
};
const presentOnce = async ({ player }) => {
  try {
    const result = await player.present(0n);
    return { presented: result?.presentedTimeTicks === 0n };
  } catch (error) {
    return { error: String(error?.message ?? error), code: error?.code ?? null };
  }
};
const hosts = [await host("first"), await host("second")];
for (const each of hosts) {
  if (each.initial?.renderer !== "gpu") skip("webgpu", "the host draws on the CPU from the start", { initial: each.initial, capabilities });
  each.before = await presentOnce(each);
  if (each.backend.isDeviceLost()) skip("webgpu-present", "the device was lost presenting to the canvas before any crash", { before: each.before });
}
document.title = "crash-1";
for (const each of hosts) {
  const deadline = performance.now() + ${RECOVERY_WAIT_MS};
  while (performance.now() < deadline) {
    each.after = await presentOnce(each);
    if (each.after.code === "GPU_DEVICE_LOST" || (each.changes.length > 0 && each.after.presented)) break;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}
const seen = hosts.map((each) => ({ name: each.name, initial: each.initial, changes: each.changes, before: each.before, after: each.after }));
for (const { player } of hosts) player.dispose();
report({
  ok: hosts.every(({ changes }) => changes.length === 1 && changes[0].startsWith("gpu/")) && pageGpuLosses.count() === 1,
  mode, losses: pageGpuLosses.count(), hosts: seen,
});
`;
}

export function pausedPicturesAfterGpuReset() {
  return `
${SKIP_WITHOUT_GPU_CRASH}const { createEditor, createDocument } = await import("/packages/js/editor/dist/index.js");
const { createBrowserBridge } = await import("/packages/js/editor/dist/browser/index.js");
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Player } = await import("/packages/js/alpha2/dist/player.js");
const settle = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms));
const span = { start: 0, end: 120000 };
const project = {
  schema_version: 1, id: "paused", name: "Paused",
  settings: { width: 320, height: 240, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", kind: "generated", generator: { type: "fill", paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "s", timeline_range: span, source_range: span }] }] },
};
const element = () => {
  const canvas = document.createElement("canvas");
  canvas.width = 320;
  canvas.height = 240;
  document.body.append(canvas);
  return canvas;
};
const red = (/** @type {HTMLCanvasElement} */ canvas) => {
  const context = new OffscreenCanvas(canvas.width, canvas.height).getContext("2d", { willReadFrequently: true });
  context.drawImage(canvas, 0, 0);
  const [r, g, , a] = context.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data;
  return r > 200 && g < 40 && a === 255;
};
const errors = [];
const shown = [];
for (const useWorker of [false, true]) {
  const editor = createEditor({ document: createDocument(/** @type {any} */ (project)) });
  const bridge = createBrowserBridge({ editor, audio: false, renderer: "cpu",
    runtimeAssets: { wasmUrl: "/packages/js/alpha2/wasm/alpha2_wasm_bg.wasm",
      ...(useWorker ? { workerFactory: () => new Worker("/worker-modules/packages/js/editor/dist/browser/worker-entry.js", { type: "module" }) } : {}) },
    onError: (error) => errors.push(String(error)) });
  const canvas = element();
  await bridge.bindPreview(canvas);
  await bridge.seek(0);
  shown.push({ name: bridge.previewBackend, red: () => red(canvas), end: () => bridge.dispose() });
}
const source = \`
import init, { WebEffectRegistry } from "\${location.origin}/packages/js/alpha2/wasm/alpha2_wasm.js";
import { createWasmRenderWorkerHost, installRenderWorker } from "\${location.origin}/packages/js/alpha2/dist/worker.js";
await init();
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, \${JSON.stringify(JSON.stringify(project))}, { renderer: "cpu" }));
self.postMessage({ type: "test-ready" });
\`;
const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
await new Promise((resolve, reject) => {
  worker.addEventListener("message", (event) => event.data?.type === "test-ready" && resolve(undefined));
  worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
});
const playerCanvas = element();
const player = new Alpha2Player(new WorkerRenderBackend(worker));
await player.initialize(playerCanvas.transferControlToOffscreen());
await player.present(0n);
shown.push({ name: "player", red: () => red(playerCanvas), end: () => player.dispose() });
await settle(200);
const states = () => Object.fromEntries(shown.map((each) => [each.name, each.red()]));
const every = (/** @type {Record<string, boolean>} */ state) => Object.values(state).every(Boolean);
const before = states();
const resets = [];
for (const crash of [1, 2]) {
  document.title = "crash-" + crash;
  const from = performance.now();
  let emptied = false;
  for (let whole = false; performance.now() - from < (whole ? 2000 : 15000); await settle(20)) {
    whole = every(states());
    emptied ||= !whole;
  }
  resets.push({ emptied, after: states() });
}
for (const each of shown) await each.end();
report({ ok: shown.length === 3 && every(before) && resets.every(({ after }) => every(after)) && errors.length === 0, before, resets, errors });
`;
}
