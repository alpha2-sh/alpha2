// GPU-loss recovery through two GPU process crashes. Chrome withdraws GPU access after a page's
// second reset, so this case keeps Chrome's 3D API blocking on.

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

// After the first crash the host recovers on the GPU; after the second the player moves it to the
// CPU renderer on a fresh canvas with no further GPU attempt.
export function gpuResetLadder() {
  return `
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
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
const liveDecoders = [];
for (const file of ["h264-bt709-copy.mp4", "hevc-hvc1.mp4"]) {
  try {
    const blob = await (await fetch("/tests/corpus/" + file)).blob();
    liveDecoders.push({ file, decoder: await MediabunnyVideoDecoder.open(file, blob), at: 0 });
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
const lumaFirst = first.recovered ? await luma() : null;
const liveAfterFirst = { prefetch: await decodeLive("prefetch"), recovery: await decodeLive("device-recovery") };
const afterFirst = { choice: backend.rendererChoice, losses: pageGpuLosses.count(), surfaces };
document.title = "crash-2";
const second = await recoverAfter(2);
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
    first.recovered && afterFirst.choice?.renderer === "gpu" && afterFirst.losses === 1 && lumaFirst === 200 &&
    second.recovered && afterSecond.choice?.renderer === "cpu" && afterSecond.losses === 2 && afterSecond.surfaces > afterFirst.surfaces &&
    lumaSecond === 200 && changes.length === 2 && finalChoice?.renderer === "cpu" && workerErrors.length === 0,
  mode, initial, workerCapabilities: workerCapabilities.renderer, lumaBefore,
  first: { ...first, luma: lumaFirst, ...afterFirst },
  second: { ...second, luma: lumaSecond, ...afterSecond },
  rendererChanges: changes.map((choice) => choice.renderer + "/" + choice.backend),
  workerCapabilitiesAfter: workerCapabilitiesAfter.renderer, workerErrors,
  liveDecoders: { before: liveBefore, afterFirst: liveAfterFirst, afterSecond: liveAfterSecond },
});
`;
}

export function gpuResetTwoHosts() {
  return `
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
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
