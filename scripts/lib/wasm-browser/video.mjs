import { BARS, DRAW_HOST, EDITOR_HOST, EXTRACT_HOST } from "./bars.mjs";

// An anamorphic frame's planes fill its display size; square pixels would leave it half as wide.
export function yuvAnamorphic() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "anamorphic", name: "Anamorphic",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const sdr = JSON.stringify({ primaries: "bt709", transfer: "bt709", matrix: "bt709", range: "full", dynamic_range: "sdr" });
const planes = new Uint8Array(32 * 48 + 2 * 16 * 24);
planes.fill(255, 0, 32 * 48);
planes.fill(128, 32 * 48);
engine.uploadYuvFrame("s", 0n, "I420", 32, 48, planes,
  Uint32Array.from([0, 32, 32 * 48, 16, 32 * 48 + 16 * 24, 16]), Uint32Array.from([0, 0, 32, 48]),
  64, 48, sdr, "left", 64, 48, 0, false);
const ticket = engine.beginExportAt(0n, "h264");
const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
const { offset, stride } = rendered.layout[0];
const row = rendered.pixels.subarray(offset + 24 * stride, offset + 24 * stride + 64);
const white = Array.from(row).filter((value) => value > 200).length;
engine.free();
report({ ok: white === 64, white });
`;
}

// A converted frame must not survive a reload that changes the color pipeline or declared color.
export function presentationCacheColor() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
const pq = { primaries: "bt2020", transfer: "pq", matrix: "bt2020_ncl", range: "limited", dynamic_range: "hdr" };
const load = (color, sourceColor) => engine.loadProject(JSON.stringify({
  schema_version: 1, id: "color", name: "Color",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000, color },
  sources: [{ id: "s", locator: "fixture://s", kind: "video", ...(sourceColor ? { color_metadata: sourceColor } : {}) }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const luma = async () => { try {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") return rendered.kind;
  return rendered.pixels[rendered.layout[0].offset + 8 * rendered.layout[0].stride + 8];
} catch (error) { return String(error?.message ?? error); } };
// PQ code 700 (10-bit limited) is about 900 nits: near white at a 1000-nit peak, dim at 4000.
const planes = new Uint16Array(16 * 16 + 2 * 8 * 8);
planes.fill(700, 0, 256);
planes.fill(512, 256);
const upload = () => engine.uploadYuvFrame("s", 0n, "I420P10", 16, 16, new Uint8Array(planes.buffer),
  Uint32Array.from([0, 32, 512, 16, 640, 16]), Uint32Array.from([0, 0, 16, 16]),
  16, 16, JSON.stringify(pq), "left", 16, 16, 0, false);
const peak = (nits) => ({ hdr: "tone_map", hdr_peak_nits: nits });
load(peak(1000));
upload();
const at1000 = await luma();
load(peak(1000));
const keptOnSameColor = engine.uploadedFrameCount;
const sameColor = await luma();
load(peak(4000));
const keptOnNewPeak = engine.uploadedFrameCount;
const staleAt4000 = await luma();
upload();
const at4000 = await luma();
load(peak(4000), { ...pq, transfer: "hlg" });
const keptOnNewDeclaration = engine.uploadedFrameCount;
load(peak(4000), { ...pq, transfer: "hlg" });
upload();
load({ hdr: "reject" }, { ...pq, transfer: "hlg" });
const keptOnReject = engine.uploadedFrameCount;
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  ok: typeof at1000 === "number" && sameColor === at1000 && typeof at4000 === "number" && at4000 < at1000
    && keptOnSameColor === 1 && keptOnNewPeak === 0 && staleAt4000 === "waiting"
    && keptOnNewDeclaration === 0 && keptOnReject === 0 && uncaptured.length === 0,
  at1000, sameColor, staleAt4000, at4000, keptOnSameColor, keptOnNewPeak, keptOnNewDeclaration, keptOnReject,
  ...(uncaptured.length ? { uncaptured: uncaptured.slice(0, 2).map((event) => event.message.slice(0, 300)) } : {}),
});
`;
}

// A same-size edit keeps uploads; a resize waits for the video frame to be uploaded again.
export function presentationCacheResize() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
const project = await fetch("/tests/cases/host-video-export-project.json").then(r => r.json());
project.sources.push({ id: "audio-extra", locator: "fixture://audio", kind: "audio" });
project.settings.width = 64;
project.settings.height = 64;
engine.loadProject(JSON.stringify(project));
const pixels = new Uint8Array(128 * 64 * 4).fill(255);
const upload = () => engine.uploadVideoFrame("video-source", 0n,
  new VideoFrame(pixels, { format: "RGBA", codedWidth: 128, codedHeight: 64, timestamp: 0 }));
engine.uploadRgbaImage("still-extra", 128, 64, pixels);
engine.uploadAudioBlock("audio-extra", 0n, 48000, 2, new Float32Array(2048));
const exported = async () => {
  engine.beginExport(0n, 4000n, 30, 1, "h264");
  const result = await engine.exportFrame();
  engine.endExport();
  return result;
};
await duringVideoImport(engine, upload);
const original = await exported();
project.name = "same-size edit";
engine.loadProject(JSON.stringify(project));
const sameSize = await exported();
project.settings.width = 128;
engine.loadProject(JSON.stringify(project));
const retained = engine.uploadedFrameCount;
const needsUpload = await exported();
await duringVideoImport(engine, upload);
const resized = await exported();
const luma = resized.kind === "rendered"
  ? Array.from({ length: 64 }, (_, row) => Array.from(resized.pixels.subarray(
      resized.layout[0].offset + row * resized.layout[0].stride,
      resized.layout[0].offset + row * resized.layout[0].stride + 128))).flat()
  : [];
const white = luma.filter(y => y > 220).length;
report({
  ok: original.kind === "rendered" && sameSize.kind === "rendered" &&
    needsUpload.kind === "waiting" && retained === 1 && engine.audioRetainedFrames() === 1024 && white === 8192,
  sameSize: sameSize.kind, resizedBeforeUpload: needsUpload.kind, retained, white,
});
`;
}

// WebCodecsVideoDecoder answers with the frame presented at each time even when the browser outputs
// B-frames in decode order (Safari 16.4 to 26.3, or the simulation in Chrome).
export function webcodecsDecodeOrder() {
  return `
if (typeof VideoDecoder === "undefined") skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
const { WebCodecsVideoDecoder } = await import("/packages/js/alpha2/dist/media.js");
const headers = await loadHeaderReader();
const mb = await import("mediabunny");
const bytes = new Uint8Array(await (await fetch("/tests/corpus/h264-long-gop.mp4")).arrayBuffer());
const input = new mb.Input({ source: new mb.BufferSource(bytes), formats: mb.ALL_FORMATS });
const track = await input.getPrimaryVideoTrack();
const config = await track.getDecoderConfig();
const packets = new mb.EncodedPacketSink(track);
const times = [];
let decodeOrderDiffers = false;
let previous = -Infinity;
for await (const packet of packets.packets()) {
  if (packet.timestamp < previous) decodeOrderDiffers = true;
  previous = packet.timestamp;
  times.push(packet.timestamp);
}
times.sort((a, b) => a - b);
const decoder = new WebCodecsVideoDecoder("s", {
  config,
  chunksFrom: async function* (mediaTimeTicks, signal) {
    const seconds = Number(mediaTimeTicks) / 120000;
    const key = (await packets.getKeyPacket(seconds)) ?? (await packets.getFirstKeyPacket());
    for await (const packet of packets.packets(key)) {
      if (signal.aborted) return;
      yield packet.toEncodedVideoChunk();
    }
  },
}, headers);
const wrong = [];
const asked = [...times.keys(), times.length - 2, times.length >> 1, 3];
for (const index of asked) {
  const ticks = BigInt(Math.round(times[index] * 120000));
  const decoded = await decoder.refill({ sourceId: "s", mediaTimeTicks: ticks, reason: "prefetch", generation: 1 });
  if (decoded.decodedTimeTicks !== ticks) wrong.push({ index, asked: Number(ticks), got: Number(decoded.decodedTimeTicks) });
  decoded.frame.close();
}
decoder.close();
input.dispose();
report({ ok: decodeOrderDiffers && wrong.length === 0, decodeOrderDiffers, frames: asked.length, wrong: wrong.slice(0, 5) });
`;
}

// SDR keeps display-referred R'G'B'. Check `copyExternalImageToTexture` against decoded YUV.
const COLOR_FIXTURE_FIRST_FRAME = `const video = document.createElement("video");
video.muted = true;
video.src = "/tests/corpus/vp9-color.webm";
await new Promise((resolve, reject) => {
  video.onloadeddata = resolve;
  video.onerror = () => reject(new Error("the browser cannot decode the fixture"));
});
// Chrome now and then has no frame to give for a few milliseconds after \`loadeddata\`.
const firstFrame = async () => {
  for (let left = 100; ; left -= 1)
    try {
      return new VideoFrame(video, { timestamp: 0 });
    } catch (error) {
      if (left === 0 || /** @type {Error} */ (error).name !== "InvalidStateError") throw error;
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
};
`;

export function videoColorContract() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
${COLOR_FIXTURE_FIRST_FRAME}const width = video.videoWidth;
const height = video.videoHeight;
const source = await firstFrame();
const layout = { format: source.format, colorSpace: source.colorSpace.toJSON() };
if (source.format !== "I420" && source.format !== "NV12") {
  source.close();
  skip("yuv-video-frames", "the browser decodes this fixture to " + layout.format + ", not 8-bit 4:2:0");
}
const raw = new Uint8Array(source.allocationSize());
const planes = await source.copyTo(raw);
const plane = (index, w, h, step = 1, phase = 0) => {
  const out = new Uint8Array(w * h);
  for (let row = 0; row < h; row++)
    for (let column = 0; column < w; column++)
      out[row * w + column] = raw[planes[index].offset + row * planes[index].stride + column * step + phase];
  return out;
};
const expected = source.format === "I420"
  ? [plane(0, width, height), plane(1, width / 2, height / 2), plane(2, width / 2, height / 2)]
  : [plane(0, width, height), plane(1, width / 2, height / 2, 2, 0), plane(1, width / 2, height / 2, 2, 1)];
const project = JSON.stringify({
  schema_version: 1, id: "video-color", name: "Video color",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", locator: "fixture://video", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "clip", source_id: "video",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
});
// \`?source=cpu\` hands over the same planes as a CPU frame sized to the visible rect.
const decoderFrame = new URL(location.href).searchParams.get("source") !== "cpu";
const frame = decoderFrame ? source : new VideoFrame(raw, {
  format: source.format,
  codedWidth: source.visibleRect.width,
  codedHeight: source.visibleRect.height,
  timestamp: 0,
  layout: planes,
  colorSpace: source.colorSpace.toJSON(),
});
const { FrameSupply } = await import("/packages/js/alpha2/dist/frame-supply.js");
// Chroma resampling only matters where chroma changes, so flat samples (3x3 neighbourhood within 2
// codes) get the worst-code bound and edges a mean bound. Edge means measure 3.7 to 4.0 codes in
// every browser, so 6 allows rounding but fails a conversion that moves whole edges.
const EDGE_MEAN_BOUND = 6;
const measure = async (upload) => {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  document.body.append(canvas);
  const engine = await WebEffectRegistry.createForHtmlCanvas(canvas);
  engine.loadProject(project);
  if (engine.deviceLost) throw Object.assign(new Error("the device was lost before the upload"), { beforeImport: true });
  await duringVideoImport(engine, () => upload(engine, frame.clone()));
  const ticket = engine.beginExportAt(0n, "h264");
  let rendered;
  try {
    rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  } catch (error) {
    throw new Error(String(error?.message ?? error) + " gpu=" + JSON.stringify(JSON.parse(engine.diagnostics()).gpu));
  }
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + JSON.stringify(rendered));
  // Safari ignores the \`layout\` of a VideoFrame built from a buffer.
  const exported = new Uint8Array(width * height * 3 / 2);
  let packed = 0;
  for (const [index, { offset, stride }] of rendered.layout.entries()) {
    const [columns, rows] = index === 0 ? [width, height] : [width / 2, height / 2];
    for (let row = 0; row < rows; row++, packed += columns)
      exported.set(rendered.pixels.subarray(offset + row * stride, offset + row * stride + columns), packed);
  }
  engine.free();
  const sizes = [width * height, width * height / 4, width * height / 4];
  let offset = 0;
  const worst = [], mean = [], edgeMean = [];
  const samples = [];
  for (let index = 0; index < 3; index++) {
    const planeWidth = index === 0 ? width : width / 2;
    const planeHeight = sizes[index] / planeWidth;
    const want = expected[index];
    let max = 0, sum = 0, count = 0, edgeSum = 0, edgeCount = 0;
    for (let y = 0; y < planeHeight; y++)
      for (let x = 0; x < planeWidth; x++) {
        let low = 255, high = 0;
        for (let dy = -1; dy <= 1; dy++)
          for (let dx = -1; dx <= 1; dx++) {
            const value = want[Math.min(planeHeight - 1, Math.max(0, y + dy)) * planeWidth +
              Math.min(planeWidth - 1, Math.max(0, x + dx))];
            low = Math.min(low, value);
            high = Math.max(high, value);
          }
        const flat = high - low <= 2;
        const got = exported[offset + y * planeWidth + x];
        const d = Math.abs(got - want[y * planeWidth + x]);
        if (d > 0) samples.push({ plane: index, x, y, got, want: want[y * planeWidth + x], flat, d });
        if (flat) { max = Math.max(max, d); sum += d; count++; }
        else { edgeSum += d; edgeCount++; }
      }
    worst.push(max);
    mean.push(+(sum / Math.max(1, count)).toFixed(3));
    edgeMean.push(+(edgeSum / Math.max(1, edgeCount)).toFixed(3));
    offset += sizes[index];
  }
  samples.sort((a, b) => b.d - a.d);
  const largest = (flat) => samples.filter((sample) => sample.flat === flat).slice(0, 8)
    .map(({ plane, x, y, got, want }) => ({ plane, x, y, got, want }));
  const over = samples.filter((sample) => sample.flat && sample.d > (sample.plane === 0 ? 2 : 3));
  const span = (key) => over.length === 0 ? null : [Math.min(...over.map((sample) => sample[key])), Math.max(...over.map((sample) => sample[key]))];
  const lumaBias = (() => { let s = 0; for (let i = 0; i < sizes[0]; i++) s += exported[i] - expected[0][i]; return +(s / sizes[0]).toFixed(3); })();
  return {
    ok: worst[0] <= 2 && worst[1] <= 3 && worst[2] <= 3 && edgeMean.every((value) => value <= EDGE_MEAN_BOUND),
    worst, mean, edgeMean, flatOver: { count: over.length, x: span("x"), y: span("y") },
    worstFlat: largest(true), worstEdge: largest(false), lumaBias,
  };
};
// The contract is the default route (planes converted by the engine). The browser's own conversion
// (\`uploadVideoFrame\`) is informational: on some decoders it reads past the right edge.
const contract = await measure((engine, copy) => new FrameSupply(engine).supply(0n, {
  width, height,
  liveSourceIds: new Set(["video"]),
  getLayer: () => ({ id: "video", kind: "video" }),
  pixelsFor: async () => ({ kind: "video-frame", frame: copy }),
  isCurrent: () => true,
}));
let browserRoute;
try {
  const { ok: withinContract, ...measured } = await measure((engine, copy) => engine.uploadVideoFrame("video", 0n, copy));
  browserRoute = { withinContract, ...measured };
} catch (error) {
  browserRoute = { error: String(error?.message ?? error) };
}
frame.close();
if (!decoderFrame) source.close();
report({ ok: contract.ok, source: decoderFrame ? "decoder" : "cpu", ...contract, layout, browserRoute });
`;
}

// Left-sited chroma (H.264, HEVC) must convert as a native host does. The browser's own conversion
// sites it elsewhere and is measured to show the case can tell them apart.
export function sdrChromaSiting() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
const { FrameSupply } = await import("/packages/js/alpha2/dist/frame-supply.js");
await init();
const width = 64, height = 16;
const cw = width / 2, ch = height / 2;
const planes = new Uint8Array(width * height + 2 * cw * ch);
planes.fill(126, 0, width * height);
for (let y = 0; y < ch; y++) for (let x = 0; x < cw; x++) {
  const red = (x >> 2) % 2 === 0;
  planes[width * height + y * cw + x] = red ? 90 : 200;
  planes[width * height + cw * ch + y * cw + x] = red ? 220 : 70;
}
const layout = [{ offset: 0, stride: width }, { offset: width * height, stride: cw }, { offset: width * height + cw * ch, stride: cw }];
/** @type {VideoColorSpaceInit} */
const colorSpace = { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false };
const project = JSON.stringify({
  schema_version: 1, id: "siting", name: "Siting",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
});
const exported = async (upload) => {
  const canvas = document.createElement("canvas");
  canvas.width = width; canvas.height = height;
  document.body.append(canvas);
  const engine = await WebEffectRegistry.createForHtmlCanvas(canvas);
  engine.loadProject(project);
  await duringVideoImport(engine, () => upload(engine));
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const out = [];
  for (const plane of rendered.layout.slice(1))
    for (let x = 0; x < cw; x++) out.push(rendered.pixels[plane.offset + 2 * plane.stride + x]);
  engine.free();
  return out;
};
const supplied = (videoConversion) => (engine) =>
  new FrameSupply(engine, videoConversion === undefined ? {} : { videoConversion }).supply(0n, {
    width, height,
    liveSourceIds: new Set(["s"]),
    getLayer: () => ({ id: "s", kind: "video" }),
    pixelsFor: async () => ({
      kind: "video-frame",
      frame: new VideoFrame(planes, { format: "I420", codedWidth: width, codedHeight: height, timestamp: 0, layout, colorSpace }),
      chromaSiting: "left",
    }),
    isCurrent: () => true,
  });
const sdr = JSON.stringify({ primaries: "bt709", transfer: "bt709", matrix: "bt709", range: "limited", dynamic_range: "sdr" });
const reference = await exported((engine) => engine.uploadYuvFrame("s", 0n, "I420", width, height, planes,
  Uint32Array.from(layout.flatMap((p) => [p.offset, p.stride])), Uint32Array.from([0, 0, width, height]),
  width, height, sdr, "left", width, height, 0, false));
const worst = (values) => Math.max(...values.map((value, index) => Math.abs(value - reference[index])));
const supply = worst(await exported(supplied()));
const browser = worst(await exported(supplied("browser")));
report({ ok: supply <= 1 && browser >= 3, supply, browser });
`;
}

// Chrome on macOS converts the transfer of a hardware-decoded BT.709 frame when WebGPU copies it.
export function decodedFrameColor() {
  return `
if (typeof VideoEncoder === "undefined" || typeof VideoDecoder === "undefined")
  skip("webcodecs-video", "this browser has no WebCodecs video codecs");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const width = 1280, height = 720, band = 320;
const bands = [64, 112, 160, 208];
const planes = new Uint8Array(width * height * 3 / 2).fill(128);
for (let y = 0; y < height; y++)
  for (let x = 0; x < width; x++) planes[y * width + x] = bands[Math.floor(x / band)];
/** @type {VideoColorSpaceInit} */
const colorSpace = { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false };
const codec = "avc1.42001f";
/** @type {VideoEncoderConfig} */
const encoding = { codec, width, height, bitrate: 4_000_000, avc: { format: "annexb" } };
if (!(await VideoEncoder.isConfigSupported(encoding)).supported)
  skip("webcodecs-video", "this browser encodes no H.264");
/** @type {EncodedVideoChunk[]} */
const chunks = [];
const encoder = new VideoEncoder({ output: (chunk) => chunks.push(chunk), error: () => {} });
encoder.configure(encoding);
const source = new VideoFrame(planes, { format: "I420", codedWidth: width, codedHeight: height, timestamp: 0, colorSpace });
encoder.encode(source, { keyFrame: true });
source.close();
await encoder.flush();
encoder.close();
if (chunks.length === 0) throw new Error("the encoder gave no chunk");
/** @type {VideoDecoderConfig} */
const decoding = { codec, codedWidth: width, codedHeight: height, colorSpace };
/** @param {HardwareAcceleration} hardwareAcceleration */
const decodeWith = async (hardwareAcceleration) => {
  /** @type {VideoFrame[]} */
  const decoded = [];
  /** @type {unknown} */
  let failure;
  const decoder = new VideoDecoder({ output: (frame) => decoded.push(frame), error: (error) => { failure ??= error; } });
  try {
    decoder.configure({ ...decoding, hardwareAcceleration });
    decoder.decode(chunks[0]);
    await decoder.flush();
  } catch (error) {
    failure ??= error;
  }
  if (decoder.state !== "closed") decoder.close();
  if (failure === undefined && decoded.length === 0) failure = new Error("the decoder gave no frame");
  for (const extra of failure === undefined ? decoded.slice(1) : decoded) extra.close();
  if (failure !== undefined) throw failure;
  return decoded[0];
};
/** @type {HardwareAcceleration[]} */
const modes = ["prefer-hardware", "no-preference", "prefer-software"];
/** @type {HardwareAcceleration[]} */
const claimed = [];
/** @type {string[]} */
const failed = [];
/** @type {{ frame: VideoFrame, mode: HardwareAcceleration } | null} */
let shot = null;
for (const mode of modes) {
  if ((await VideoDecoder.isConfigSupported({ ...decoding, hardwareAcceleration: mode })).supported !== true) continue;
  claimed.push(mode);
  try {
    shot = { frame: await decodeWith(mode), mode };
    break;
  } catch (error) {
    failed.push(mode + ": " + error);
  }
}
if (claimed.length === 0) skip("webcodecs-video", "this browser decodes no H.264");
if (shot === null) throw new Error("no claimed decoder gave a frame: " + failed.join("; "));
const { frame, mode } = shot;
const hardware = claimed.includes("prefer-hardware");
const format = frame.format;
if (format !== "I420" && format !== "NV12") {
  frame.close();
  skip("webcodecs-video", "the decoder gave " + format + " frames, which copy out as no planes");
}
const copied = new Uint8Array(frame.allocationSize());
const layout = await frame.copyTo(copied);
const project = JSON.stringify({
  schema_version: 1, id: "decoded", name: "Decoded",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
});
const lumaAtBands = async (upload) => {
  const engine = await gpuEngine(WebEffectRegistry);
  const adapter = webgpuAdapter(engine);
  engine.loadProject(project);
  await duringVideoImport(engine, () => upload(engine));
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const { offset, stride } = rendered.layout[0];
  const row = offset + (height / 2) * stride;
  const luma = bands.map((_, index) => rendered.pixels[row + index * band + band / 2]);
  engine.free();
  return { adapter, luma };
};
const range = frame.colorSpace?.fullRange ? "full" : "limited";
const sdr = JSON.stringify({ primaries: "bt709", transfer: "bt709", matrix: "bt709", range, dynamic_range: "sdr" });
const shown = frame.visibleRect ?? { width, height };
const planar = await lumaAtBands((engine) => engine.uploadYuvFrame("s", 0n, format, shown.width, shown.height,
  copied, Uint32Array.from(layout.flatMap((plane) => [plane.offset, plane.stride])),
  Uint32Array.from([0, 0, width, height]), width, height, sdr, "left", width, height, 0, false));
const presented = await lumaAtBands((engine) => engine.uploadPresentedVideoFrame("s", 0n, frame, width, height, 0, false));
const worst = Math.max(...presented.luma.map((value, index) => Math.abs(value - planar.luma[index])));
report({ adapter: presented.adapter, ok: worst <= 2, worst, format, hardware, mode, failed, planar: planar.luma, presented: presented.luma });
`;
}

// copyExternalImageToTexture into an srgb-tagged rgba8unorm texture must not change the transfer.
export function browserVideoConversion() {
  return `
${COLOR_FIXTURE_FIRST_FRAME}const frame = await firstFrame();
const width = frame.displayWidth, height = frame.displayHeight;
if (frame.format !== "I420" && frame.format !== "NV12") {
  const format = frame.format;
  frame.close();
  skip("yuv-video-frames", "the browser decodes this fixture to " + format + ", not 8-bit 4:2:0");
}
const raw = new Uint8Array(frame.allocationSize());
const planes = await frame.copyTo(raw);
const sample = (index, x, y, step = 1, phase = 0) =>
  raw[planes[index].offset + y * planes[index].stride + x * step + phase];
/** @returns {[number, number, number]} */
const yuv = (x, y) => {
  const cx = x >> 1, cy = y >> 1;
  return frame.format === "I420"
    ? [sample(0, x, y), sample(1, cx, cy), sample(2, cx, cy)]
    : [sample(0, x, y), sample(1, cx, cy, 2, 0), sample(1, cx, cy, 2, 1)];
};
const adapter = await navigator.gpu?.requestAdapter();
if (!adapter) skip("webgpu", "this browser exposes no WebGPU adapter");
const device = await adapter.requestDevice();
const texture = device.createTexture({
  size: [width, height], format: "rgba8unorm",
  usage: GPUTextureUsage.COPY_DST | GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
});
// A decoder-backed frame loses the device on some headless setups, hence ?source=cpu.
const cpu = new URL(location.href).searchParams.get("source") === "cpu";
const copied = cpu
  ? new VideoFrame(raw, {
      format: frame.format, codedWidth: frame.codedWidth, codedHeight: frame.codedHeight,
      timestamp: 0, layout: planes, colorSpace: frame.colorSpace.toJSON(),
    })
  : frame;
const row = Math.ceil((width * 4) / 256) * 256;
const buffer = device.createBuffer({ size: row * height, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
let lost = false;
device.lost.then(() => {
  lost = true;
});
const importing = {
  submittedWorkDone: () => device.queue.onSubmittedWorkDone(),
  get deviceLost() {
    return lost;
  },
};
await duringVideoImport(importing, () =>
  device.queue.copyExternalImageToTexture(
    { source: copied, flipY: false },
    { texture, colorSpace: "srgb", premultipliedAlpha: false },
    [width, height],
  ));
const encoder = device.createCommandEncoder();
encoder.copyTextureToBuffer({ texture }, { buffer, bytesPerRow: row }, [width, height]);
device.queue.submit([encoder.finish()]);
await buffer.mapAsync(GPUMapMode.READ);
const rgba = new Uint8Array(buffer.getMappedRange());
const matrix = ([y, u, v]) => {
  const Y = (y - 16) / 219, Cb = (u - 128) / 224, Cr = (v - 128) / 224;
  const kr = 0.2126, kb = 0.0722, kg = 1 - kr - kb;
  return [Y + 2 * (1 - kr) * Cr, Y - (2 * kb * (1 - kb) / kg) * Cb - (2 * kr * (1 - kr) / kg) * Cr, Y + 2 * (1 - kb) * Cb];
};
const clamp = (x) => Math.min(1, Math.max(0, x));
const bt709ToSrgb = (e) => {
  const linear = e < 0.081 ? e / 4.5 : Math.pow((e + 0.099) / 1.099, 1 / 0.45);
  return linear <= 0.0031308 ? 12.92 * linear : 1.055 * Math.pow(linear, 1 / 2.4) - 0.055;
};
const stats = () => ({ worst: 0, sum: 0, bias: 0 });
const contract = stats(), reencoded = stats();
let count = 0;
// Browsers upsample chroma differently, so pixels within 3 of a block edge are skipped and the
// rest compared at chroma sample sites.
const nearEdge = (x, y) => Math.abs(y - 32) <= 3 || (y > 32 && [0, 64, 128, 192, 256].some((edge) => Math.abs(x - edge) <= 3));
for (let y = 0; y < height; y += 2)
  for (let x = 0; x < width; x += 2) {
    if (nearEdge(x, y)) continue;
    const encoded = matrix(yuv(x, y)).map(clamp);
    for (let c = 0; c < 3; c++) {
      const actual = rgba[y * row + x * 4 + c];
      for (const [target, value] of /** @type {[ReturnType<typeof stats>, number][]} */ ([[contract, encoded[c]], [reencoded, bt709ToSrgb(encoded[c])]])) {
        const d = actual - value * 255;
        target.worst = Math.max(target.worst, Math.abs(d));
        target.sum += Math.abs(d);
        target.bias += d;
      }
    }
    count += 3;
  }
const summary = (s) => ({ worst: +s.worst.toFixed(2), mean: +(s.sum / count).toFixed(2), bias: +(s.bias / count).toFixed(2) });
frame.close();
report({
  ok: contract.worst <= 2 * 1.01,
  frame: { format: planes.length, colorSpace: frame.colorSpace?.toJSON?.() },
  contract: summary(contract),
  reencodedToSrgb: summary(reencoded),
  adapter: adapter.info?.description || adapter.info?.vendor || "",
});
`;
}

// A hardware decoder may fail on a stream it claims to decode (Chromium's VA-API on Linux), and the
// package must retry in software. The first non-software decoder fails its first decode here.
export function decoderSoftwareFallback() {
  return `
const Native = globalThis.VideoDecoder;
if (Native === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
let injected = 0;
const configured = [];
globalThis.VideoDecoder = class extends Native {
  #error;
  #failing = false;
  #reported = false;
  constructor(init) {
    super(init);
    this.#error = init.error;
  }
  configure(config) {
    configured.push(config.hardwareAcceleration ?? "no-preference");
    this.#failing = config.hardwareAcceleration !== "prefer-software" && injected === 0;
    if (this.#failing) injected += 1;
    return super.configure(config);
  }
  decode(chunk) {
    if (!this.#failing) return super.decode(chunk);
    if (!this.#reported) {
      this.#reported = true;
      setTimeout(() => this.#error(new DOMException("injected decoder failure", "EncodingError")), 0);
    }
  }
};
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const bytes = new Uint8Array(await (await fetch("/tests/corpus/h264-long-gop.mp4")).arrayBuffer());
const decoder = await MediabunnyVideoDecoder.open("clip", bytes, headers);
let decoded;
try {
  decoded = await decoder.refill({ sourceId: "clip", mediaTimeTicks: 0n, reason: "seek", generation: 0 });
} finally {
  globalThis.VideoDecoder = Native;
}
const frame = decoded.frame;
const size = [frame.displayWidth, frame.displayHeight];
frame.close();
const softwareFallback = decoder.softwareFallback ?? null;
decoder.close();
report({
  ok: injected === 1 && JSON.stringify(size) === "[128,96]" && /^EncodingError/.test(softwareFallback ?? ""),
  injected, configured, size, softwareFallback,
});
`;
}

// A backward run reads its frames from reverse windows of copies. Each must hold the decoder's
// planes as the forward path gives them, also when the browser refuses a copy once.
export function reverseWindowPixels() {
  return `
if (globalThis.VideoDecoder === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const bytes = new Uint8Array(await (await fetch("/tests/corpus/h264-long-gop.mp4")).arrayBuffer());
const FRAMES = 24;
const read = async (frame) => {
  const copy = new Uint8Array(frame.allocationSize());
  await frame.copyTo(copy);
  return { format: frame.format, copy };
};
const decodeAll = async (order, refuseOnce) => {
  const decoder = await MediabunnyVideoDecoder.open("clip", bytes, headers);
  const copyTo = VideoFrame.prototype.copyTo;
  let refused = 0;
  const frames = new Map();
  try {
    for (const index of order) {
      if (refuseOnce) {
        let calls = 0;
        VideoFrame.prototype.copyTo = function (...args) {
          calls += 1;
          if (calls === 2) {
            refused += 1;
            return Promise.reject(new DOMException("injected readback refusal", "InvalidStateError"));
          }
          return copyTo.apply(this, args);
        };
      }
      let decoded;
      try {
        decoded = await decoder.refill({ sourceId: "clip", mediaTimeTicks: BigInt(index) * 4000n, reason: "prefetch", generation: 0 });
      } finally {
        VideoFrame.prototype.copyTo = copyTo;
      }
      frames.set(index, await read(decoded.frame));
      decoded.frame.close();
    }
    return { frames, windows: decoder.reverseWindowsBuilt, refused };
  } finally {
    decoder.close();
  }
};
const indices = [...Array(FRAMES).keys()];
const forward = await decodeAll(indices, false);
const results = {};
for (const refuseOnce of [false, true]) {
  const reverse = await decodeAll([...indices].reverse(), refuseOnce);
  let maxDiff = 0;
  const formats = new Set();
  for (const index of indices) {
    const a = forward.frames.get(index);
    const b = reverse.frames.get(index);
    formats.add(b.format);
    if (a.format !== b.format || a.copy.length !== b.copy.length) { maxDiff = Infinity; continue; }
    for (let i = 0; i < a.copy.length; i += 1) maxDiff = Math.max(maxDiff, Math.abs(a.copy[i] - b.copy[i]));
  }
  results[refuseOnce ? "refusedOnce" : "clean"] = { maxDiff, windows: reverse.windows, refused: reverse.refused, formats: [...formats] };
}
const forwardFormat = forward.frames.get(0).format;
report({
  ok: Object.values(results).every((result) => result.maxDiff === 0 && result.windows > 0)
    && results.refusedOnce.refused > 0,
  forwardFormat, ...results,
});
`;
}

export function roundedPictureTimes() {
  return `
if (globalThis.VideoDecoder === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
if (!(await VideoDecoder.isConfigSupported({ codec: "vp09.00.10.08" })).supported) skip("webcodecs-video", "this browser does not decode VP9");
const wasm = await loadHeaderReader();
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { runExtractor } = await import("alpha2/extract");
const FRAME_TICKS = 2000;
const JUST_BEFORE_A_FRAME = 1970;
const clip = await (await fetch("/tests/corpus/frame-rounding-60.webm")).blob();
const pictureOf = (luma) => Math.round((luma - 16) / 3);
const decoder = await MediabunnyVideoDecoder.open("v", clip, wasm);
const shown = [];
const luma = [];
for (let frame = 0; frame < 50; frame += 1) {
  const mediaTimeTicks = BigInt(JUST_BEFORE_A_FRAME + frame * FRAME_TICKS);
  const answer = await decoder.refill({ sourceId: "v", mediaTimeTicks, reason: "prefetch", generation: 0 });
  shown.push(Number(answer.decodedTimeTicks) / FRAME_TICKS);
  const planar = ["I420", "NV12"].includes(answer.frame.format ?? "");
  const bytes = new Uint8Array(planar ? answer.frame.allocationSize() : 1);
  if (planar) await answer.frame.copyTo(bytes);
  luma.push(planar ? pictureOf(bytes[0] ?? 0) : frame);
  answer.frame.close();
}
decoder.close();
const extracted = [];
await runExtractor({
  binding: wasm, media: { v: clip },
  project: /** @type {any} */ ({
    schema_version: 1, id: "p", name: "P",
    settings: { width: 64, height: 48, frame_rate: { num: 60, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "v", kind: "video", locator: "v.webm" }],
    timeline: { tracks: [] },
  }),
  request: { extractor: "alpha2.test.times", version: 1, input: { from: "source", source_id: "v", range: { start: 0, end: 50 * FRAME_TICKS } }, outputs: { n: "n" } },
}, {
  describe: () => ({
    id: "alpha2.test.times", version: 1,
    input: { media: "video", from: ["source"], format: "luma8", max_size: 960 },
    params_schema: { type: "object" },
    outputs: [{ name: "n", kind: "scalars", channels: ["n"], interpolation: "hold" }],
  }),
  video(frame, out) {
    extracted.push(frame.time);
    out.sample("n", frame.time, [extracted.length]);
  },
});
const frames = [...shown.keys()];
report({
  ok: JSON.stringify([shown, luma]) === JSON.stringify([frames, frames])
    && extracted.length === 50
    && extracted.every((time, index) => Math.abs(Number(time) - index * FRAME_TICKS) <= 2),
  shown, luma, extracted,
});
`;
}

export function editedPictureTimes() {
  return `
if (globalThis.VideoDecoder === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
const wasm = await loadHeaderReader();
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { runExtractor } = await import("alpha2/extract");
const { withEdits } = await import("/packages/js/alpha2/test/support/edit-list.mjs");
const whole = await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).arrayBuffer();
const MOVIE = 1000;
const MEDIA = 15360;
const PICTURE = 512;
const FIRST_PICTURE = 1024;
const files = Object.entries({
  "one edit": [[9165, 1000]],
  "two edits": [[9165, 410], [20000, 605]],
  "two edits and a gap": [[1024, 700], [-1, 300], [16384, 900]],
}).map(([name, edits]) => {
  const pictures = [];
  let start = 0;
  let movie = 0;
  for (const [mediaTime, duration] of edits) {
    movie += duration;
    const end = Math.round((movie * MEDIA) / MOVIE);
    for (let picture = 0; mediaTime >= 0 && picture < 60; picture += 1) {
      const at = FIRST_PICTURE + picture * PICTURE - mediaTime + start;
      const shown = Math.max(at, start);
      if (shown < Math.min(at + PICTURE, end)) pictures.push({ time: Math.round((shown * 120000) / MEDIA), picture });
    }
    start = end;
  }
  const entries = edits.map(([mediaTime, duration]) => ({ mediaTime, duration }));
  return { name, pictures, blob: new Blob([withEdits(whole, 0, entries)]), ticks: Math.round((start * 120000) / MEDIA) };
});
const lumaOf = async (frame) => {
  const canvas = new OffscreenCanvas(frame.displayWidth, frame.displayHeight);
  const context = canvas.getContext("2d");
  context.drawImage(frame, 0, 0);
  frame.close();
  return context.getImageData(0, 0, canvas.width, canvas.height).data;
};
const differs = (a, b) => a.some((value, index) => Math.abs(value - b[index]) > 1);
const wrong = [];
const reads = async (blob, wanted, reason) => {
  const decoder = await MediabunnyVideoDecoder.open("v", blob, wasm);
  const pictures = [];
  for (const time of wanted) {
    const nearest = [];
    const answer = await decoder.refill(
      { sourceId: "v", mediaTimeTicks: BigInt(time), reason, generation: 0 }, undefined,
      ({ decodedTimeTicks, frame }) => { nearest.push(Number(decodedTimeTicks)); frame.close(); });
    wrong.push(...nearest.filter((given) => given < 0).map((given) => ({ time, given })));
    pictures.push({ time: Number(answer.decodedTimeTicks), data: await lumaOf(answer.frame) });
  }
  decoder.close();
  return pictures;
};
const extractedTimes = async (blob, ticks) => {
  const extracted = [];
  await runExtractor({
    binding: wasm, media: { v: blob },
    project: /** @type {any} */ ({
      schema_version: 1, id: "p", name: "P",
      settings: { width: 320, height: 180, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
      sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
      timeline: { tracks: [] },
    }),
    request: { extractor: "alpha2.test.times", version: 1, input: { from: "source", source_id: "v", range: { start: 0, end: ticks } }, outputs: { n: "n" } },
  }, {
    describe: () => ({
      id: "alpha2.test.times", version: 1,
      input: { media: "video", from: ["source"], format: "luma8", max_size: 320 },
      params_schema: { type: "object" },
      outputs: [{ name: "n", kind: "scalars", channels: ["n"], interpolation: "hold" }],
    }),
    video(frame, out) {
      extracted.push(frame.time);
      out.sample("n", frame.time, [extracted.length]);
    },
  });
  return extracted;
};
const inWhole = await reads(new Blob([whole]), Array.from({ length: 60 }, (_, picture) => picture * 4000), "prefetch");
const extracts = {};
for (const { name, pictures, blob, ticks } of files) {
  const all = [...pictures.keys()];
  for (const [reason, order] of /** @type {["seek" | "prefetch", number[]][]} */ ([["seek", [all.length - 1, 0, 12]], ["prefetch", all], ["prefetch", all.toReversed()]])) {
    const found = await reads(blob, order.map((index) => pictures[index].time), reason);
    for (const [at, index] of order.entries())
      if (Math.abs(found[at].time - pictures[index].time) > 1 || differs(found[at].data, inWhole[pictures[index].picture].data))
        wrong.push({ name, reason, index, time: found[at].time, wanted: pictures[index] });
  }
  const extracted = await extractedTimes(blob, ticks);
  extracts[name] = extracted;
  if (extracted.length !== pictures.length || extracted.some((time, index) => Math.abs(time - pictures[index].time) > 1))
    wrong.push({ name, extracted: extracted.length, wanted: pictures.length });
}
report({ ok: wrong.length === 0, wrong: wrong.slice(0, 8), extracts });
`;
}

export function decoderDamagedPacket() {
  return `
if (globalThis.VideoDecoder === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
const { ALL_FORMATS, BlobSource, BufferTarget, EncodedPacket, EncodedPacketSink, EncodedVideoPacketSource, Input, Mp4OutputFormat, Output } =
  await import("mediabunny");
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const DAMAGED = 5;
const NAL_LENGTH_PAST_THE_PACKET = [0x7f, 0xff, 0xff, 0xff];
const NO_VP9_FRAME_MARKER = [0, 0, 0, 0];
const input = new Input({ source: new BlobSource(await decodableVideo("h264-1080p.mp4", "vp9-128.webm")), formats: ALL_FORMATS });
const track = await input.getPrimaryVideoTrack();
if (!track?.codec) throw new Error("the corpus file has no video");
if (!(await track.canDecode())) skip("webcodecs-video", "this browser decodes neither H.264 nor VP9");
const { codec } = track;
const decoderConfig = await track.getDecoderConfig();
const packets = [];
for await (const packet of new EncodedPacketSink(track).packets()) packets.push(packet);
input.dispose();
const file = async (damaged) => {
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target: new BufferTarget() });
  const source = new EncodedVideoPacketSource(codec);
  output.addVideoTrack(source, { frameRate: 30 });
  await output.start();
  for (const [index, packet] of packets.entries()) {
    const data = packet.data.slice();
    if (index === damaged) data.set(codec === "avc" ? NAL_LENGTH_PAST_THE_PACKET : NO_VP9_FRAME_MARKER);
    await source.add(new EncodedPacket(data, packet.type, packet.timestamp, packet.duration, index),
      index === 0 ? { decoderConfig } : undefined);
  }
  await output.finalize();
  return new File([output.target.buffer], "a.mp4", { type: "video/mp4" });
};
const Native = globalThis.VideoDecoder;
let decoded = 0;
globalThis.VideoDecoder = class extends Native {
  constructor(init) {
    super({ ...init, output: (frame) => { decoded += 1; init.output(frame); } });
  }
};
const read = async (damaged, frames) => {
  decoded = 0;
  const decoder = await MediabunnyVideoDecoder.open("a", await file(damaged), headers);
  const answers = [];
  try {
    for (const frame of frames)
      answers.push(await decoder.refill({ sourceId: "a", mediaTimeTicks: BigInt(frame) * 4000n, reason: "prefetch", generation: 0 })
        .then((answer) => { answer.frame.close(); return "frame"; }, (error) => error.name + ": " + error.message));
  } finally {
    decoder.close();
  }
  return { answers, decoded };
};
const whole = await read(-1, [10]);
const later = await read(DAMAGED, [0, 10]);
const first = await read(DAMAGED, [10]);
report({
  ok: whole.answers[0] === "frame" && ["frame", "EncodingError"].includes(later.answers[0].split(":")[0]) &&
    [later.answers[1], first.answers[0]].every((answer) => answer.startsWith("EncodingError")),
  codec, packets: packets.length, keyframes: packets.filter(({ type }) => type === "key").length, whole, later, first,
});
`;
}

// Trimmed clips of N 1080p files played in turn through one refill coordinator, with its default
// cursor budget and with none: live configured decoders, decoded frames not closed, and the first
// failure. The first N at which a browser fails without the budget bounds the default.
export function decoderCursorBudget() {
  return `
const Native = globalThis.VideoDecoder;
if (Native === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
const counts = { live: 0, peak: 0, framesHeld: 0 };
globalThis.VideoDecoder = class extends Native {
  #counted = false;
  constructor(init) {
    super({
      ...init,
      output: (frame) => {
        counts.framesHeld += 1;
        const close = frame.close.bind(frame);
        let closed = false;
        frame.close = () => {
          if (!closed) counts.framesHeld -= 1;
          closed = true;
          close();
        };
        init.output(frame);
      },
      // A decode error closes the decoder without a close() call.
      error: (error) => {
        this.#release();
        init.error(error);
      },
    });
  }
  #release() {
    if (this.#counted) counts.live -= 1;
    this.#counted = false;
  }
  configure(config) {
    if (!this.#counted) {
      this.#counted = true;
      counts.live += 1;
      counts.peak = Math.max(counts.peak, counts.live);
    }
    return super.configure(config);
  }
  close() {
    this.#release();
    return super.close();
  }
};
const { canEncodeVideoTrack, MediabunnySink, MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const { DecoderRefillCoordinator } = await import("/packages/js/alpha2/dist/media.js");
// A 4 s 1080p file made here, so a clip of its first frames never reaches the end of its stream.
const frameRate = { num: 30, den: 1 };
/** @type {import("/packages/js/alpha2/dist/rate-control.js").VideoRateControl} */
const rate = { bitrate: 4_000_000, bitrateMode: "variable" };
const encoding = await canEncodeVideoTrack("avc", { width: 1920, height: 1080, frameRate, rate });
if (encoding === null) skip("webcodecs-video", "this browser has no H.264 encoder");
const sink = new MediabunnySink({ container: "mp4", durationSeconds: 4, videoCodec: "avc", videoRateControl: rate, frameRate,
  ...(encoding.codecString === undefined ? {} : { videoCodecString: encoding.codecString }),
  destination: { kind: "memory", maxBytes: 1 << 26 } });
const pixels = new Uint8Array(1920 * 1080 * 3 / 2);
for (let index = 0; index < 120; index += 1) {
  pixels.fill(16 + index, 0, 1920 * 1080);
  pixels.fill(128, 1920 * 1080);
  const frame = new VideoFrame(pixels, { format: "I420", codedWidth: 1920, codedHeight: 1080,
    timestamp: Math.round((index * 1e6) / 30), duration: Math.round(1e6 / 30) });
  await sink.writeVideo({ index: BigInt(index), timeTicks: BigInt(index * 4000), frame });
}
await sink.finish();
const bytes = new Uint8Array(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer);
const settle = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const play = async (sources, options) => {
  Object.assign(counts, { live: 0, peak: 0, framesHeld: 0 });
  const coordinator = new DecoderRefillCoordinator(
    (sourceId) => MediabunnyVideoDecoder.open(sourceId, bytes, headers),
    async (decoded) => decoded.frame.close(),
    options,
  );
  let failure = null;
  const started = performance.now();
  try {
    for (let source = 0; source < sources && failure === null; source += 1)
      for (let frame = 0; frame < 10 && failure === null; frame += 1)
        try {
          await coordinator.refill({ sourceId: "file-" + source, consumerId: "clip-" + source,
            mediaTimeTicks: BigInt(frame) * 4000n, reason: frame === 0 ? "seek" : "prefetch", generation: 0 });
        } catch (error) {
          failure = { source, frame, error: String(error?.name) + ": " + String(error?.message ?? error) };
        }
    const played = { live: counts.live, framesHeld: counts.framesHeld, ms: Math.round(performance.now() - started) };
    await settle(2500);
    return { sources, failure, peak: counts.peak, played, idle: { live: counts.live, framesHeld: counts.framesHeld },
      diagnostics: coordinator.diagnostics };
  } finally {
    coordinator.close();
    await settle(100);
  }
};
const unbounded = { maxCursors: Number.MAX_SAFE_INTEGER, idleMs: Number.MAX_SAFE_INTEGER };
const results = {};
for (const sources of [12, 40]) {
  results["budget-" + sources] = await play(sources, {});
  results["none-" + sources] = await play(sources, unbounded);
}
globalThis.VideoDecoder = Native;
const budgeted = [results["budget-12"], results["budget-40"]];
report({
  ok: budgeted.every((result) => result.failure === null && result.peak <= 16 + 1 && result.idle.framesHeld === 0),
  ...results,
});
`;
}

export function webcodecsDecoderQueue() {
  return `
const NativeDecoder = globalThis.VideoDecoder;
if (NativeDecoder === undefined) skip("webcodecs-video", "this browser has no WebCodecs VideoDecoder");
const query = new URL(location.href).searchParams;
const count = { chunks: 0, queue: 0, outputs: 0, open: 0 };
const pictures = new WeakMap();
const follow = (/** @type {VideoFrame} */ frame, /** @type {any} */ picture) => {
  if (picture === undefined) return frame;
  pictures.set(frame, picture);
  if (picture.open === 0) count.open += 1;
  picture.open += 1;
  return frame;
};
const { close, clone } = VideoFrame.prototype;
VideoFrame.prototype.close = function () {
  const picture = pictures.get(this);
  if (picture !== undefined) {
    pictures.delete(this);
    picture.open -= 1;
    if (picture.open === 0) count.open -= 1;
  }
  return close.call(this);
};
VideoFrame.prototype.clone = function () {
  return follow(clone.call(this), pictures.get(this));
};
globalThis.VideoDecoder = class extends NativeDecoder {
  constructor(/** @type {VideoDecoderInit} */ init) {
    super({ ...init, output: (frame) => {
      count.outputs += 1;
      init.output(follow(frame, { open: 0 }));
    } });
  }
  decode(/** @type {EncodedVideoChunk} */ chunk) {
    super.decode(chunk);
    count.chunks += 1;
    count.queue = Math.max(count.queue, this.decodeQueueSize);
  }
};
const { ALL_FORMATS, BlobSource, EncodedPacketSink, Input } = await import("mediabunny");
const { WebCodecsVideoDecoder } = await import(query.get("media") ?? "/packages/js/alpha2/dist/media.js");
const headers = await loadHeaderReader();
const file = await (await fetch(query.get("file") ?? "/tests/corpus/h264-4k-long-gop.mp4")).blob();
const input = new Input({ source: new BlobSource(file), formats: ALL_FORMATS });
const track = await input.getPrimaryVideoTrack();
const packets = new EncodedPacketSink(track);
const key = Number(query.get("key") ?? 0);
const all = [];
for await (const packet of packets.packets(await packets.getKeyPacket(key / 30))) all.push(packet.toEncodedVideoChunk());
const decoder = new WebCodecsVideoDecoder("clip", {
  config: await track.getDecoderConfig(),
  async *chunksFrom() {
    yield* all;
  },
}, headers, { maxReadyFrameBytes: 64 * 1024 * 1024 });
const megabytes = (track.codedWidth * track.codedHeight * 1.5) / 1e6;
const seen = [];
for (const distance of (query.get("distances") ?? "0,10,20,40,80,140").split(",").map(Number)) {
  Object.assign(count, { chunks: 0, queue: 0, outputs: 0 });
  const started = performance.now();
  const answer = await decoder.refill({ sourceId: "clip", mediaTimeTicks: BigInt(key + distance) * 4000n, reason: "seek", generation: 0 });
  const ms = Math.round(performance.now() - started);
  const shown = Math.round(Number(answer.decodedTimeTicks) / 4000);
  answer.frame.close();
  const answered = { chunks: count.chunks, outputs: count.outputs };
  await new Promise((resolve) => setTimeout(resolve, 1500));
  seen.push({ distance, shown, needed: distance + 1, chunksWhenAnswered: answered.chunks, outputsWhenAnswered: answered.outputs, longestQueue: count.queue,
    openLater: count.open, megabytes: Math.round(count.open * megabytes), ms });
}
decoder.close();
await new Promise((resolve) => setTimeout(resolve, 200));
input.dispose();
report({
  ok: seen.every(({ shown, distance, longestQueue }) => shown === key + distance && longestQueue <= 12),
  size: [track.displayWidth, track.displayHeight], chunks: all.length, seen, openAfterClose: count.open,
});
`;
}

// Phone HDR video (HEVC Main 10, HLG) through the SDK and the editor's import: either it renders on
// every route, or both refuse it at import, typed. With `degraded`, a source decoded only to frames
// without planes is previewed through the browser's tone mapping and its export refused.
export function hdrHevcSource({ degraded = false } = {}) {
  return `
const DEGRADED = ${degraded};
const T = 120000;
const FPS = 30;
const TICKS_PER_FRAME = T / FPS;
const FRAMES = 3;
/** @type {import("/packages/js/alpha2/dist/project.js").ColorMetadata} */
const HLG = { primaries: "bt2020", transfer: "hlg", matrix: "bt2020_ncl", range: "limited", dynamic_range: "hdr" };
const FILES = [
  { path: "/tests/corpus/hevc-main10-hlg.mp4", hdr: true, subject: true },
  { path: "/tests/corpus/hdr-hlg.mp4", hdr: true, optional: true },
  { path: "/tests/corpus/h264-padded.mp4", hdr: false },
  { path: "/tests/corpus/hevc-main10-padded.mp4", hdr: false },
];
const REFUSALS = new Set(["PLANAR_DECODE_UNAVAILABLE", "DECODE_UNAVAILABLE"]);
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const { probePlanarDecode, MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const { createWasmRenderWorkerHost } = await import("/packages/js/alpha2/dist/worker.js");
const { DecoderRefillCoordinator } = await import("/packages/js/alpha2/dist/media.js");
const { Alpha2Exporter, exportToSink } = await import("/packages/js/alpha2/dist/exporter.js");
const { classifyBrowserFailure } = await import("/packages/js/alpha2/dist/export-failure.js");
const { isRetryableFailure } = await import("/packages/js/alpha2/dist/export-retry.js");
const { AssetLibrary } = await import("/packages/js/editor/dist/browser/runtime/assets.js");
const { FrameSupply } = await import("/packages/js/alpha2/dist/frame-supply.js");
if (!(await navigator.gpu?.requestAdapter())) skip("webgpu", "no WebGPU adapter");
const STEP_MS = 30000;
const within = (what, work) => {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(what + " did not settle within " + STEP_MS + " ms")), STEP_MS);
  });
  return Promise.race([Promise.resolve().then(work), late]).finally(() => clearTimeout(timer));
};
const refusalOf = (error) => {
  const failure = classifyBrowserFailure(error, { phase: "decode" });
  return {
    name: error?.name ?? null,
    code: error?.code ?? null,
    causeCode: error?.cause?.code ?? null,
    message: String(error?.message ?? error).slice(0, 300),
    failure: failure.code,
    retryable: isRetryableFailure(failure),
    softwareDecoder: error?.facts?.softwareDecoder ?? null,
  };
};
const lumaOf = (pixels, plane, width, height) => {
  const step = Math.max(1, Math.floor(Math.min(width, height) / 32));
  let sum = 0, squares = 0, count = 0;
  for (let y = 0; y < height; y += step)
    for (let x = 0; x < width; x += step) {
      const value = pixels[plane.offset + y * plane.stride + x];
      sum += value;
      squares += value * value;
      count += 1;
    }
  const mean = sum / count;
  return { mean: Math.round(mean), std: Math.round(Math.sqrt(Math.max(0, squares / count - mean * mean))) };
};
const projectFor = (id, size, color) => ({
  schema_version: 1, id: "hdr-hevc-source", name: "HDR HEVC source",
  settings: {
    width: size[0], height: size[1], frame_rate: { num: FPS, den: 1 }, sample_rate: 48000,
    color: { hdr: "tone_map", hdr_peak_nits: 1000 },
  },
  sources: [{ id, locator: "fixture://" + id, kind: "video", ...(color ? { color_metadata: color } : {}) }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "clip", source_id: id,
    timeline_range: { start: 0, end: FRAMES * TICKS_PER_FRAME },
    source_range: { start: 0, end: FRAMES * TICKS_PER_FRAME },
  }] }] },
});
// The SDK's export route: decoders feed the render worker host through exportToSink, which retries
// a returned frame in software.
const render = async (file, id, color) => {
  const probe = await MediabunnyVideoDecoder.open(id, file, headers);
  let size;
  try {
    const first = await probe.refill({ sourceId: id, mediaTimeTicks: 0n, reason: "seek", generation: 0 });
    size = [first.frame.displayWidth, first.frame.displayHeight];
    first.frame.close();
  } finally {
    probe.close();
  }
  const host = await createWasmRenderWorkerHost(
    /** @type {import("/packages/js/alpha2/dist/effects.js").WasmEffectRegistryBinding} */ (WebEffectRegistry),
    JSON.stringify(projectFor(id, size, color)),
    { renderer: "gpu" },
  )(
    new OffscreenCanvas(size[0], size[1]),
  );
  const coordinator = new DecoderRefillCoordinator(
    (sourceId, { decode }) =>
      MediabunnyVideoDecoder.open(sourceId, file, headers, decode === "software" ? { hardwareAcceleration: "prefer-software" } : {}),
    async (decoded) => host.uploadVideoFrame(decoded),
  );
  try {
    const luma = [];
    const exporter = new Alpha2Exporter(
      {
        begin: async (ticks, outputTicks) => host.beginExport(ticks, "h264", outputTicks),
        isDeviceLost: () => host.isDeviceLost(),
        abort() {},
      },
      { num: BigInt(FPS), den: 1n },
      0n,
      BigInt(FRAMES * TICKS_PER_FRAME),
    );
    await exportToSink(
      exporter,
      {
        async writeVideo({ frame }) {
          try {
            const copy = new Uint8Array(frame.allocationSize());
            const planes = await frame.copyTo(copy);
            luma.push(lumaOf(copy, planes[0], frame.codedWidth, frame.codedHeight));
          } finally {
            frame.close();
          }
        },
        async finish() {},
        abort() {},
      },
      (waiting) =>
        Promise.all(
          waiting.missingFrames.map((missing) =>
            coordinator.refill({
              sourceId: missing.sourceId,
              mediaTimeTicks: missing.mediaTimeTicks,
              reason: "prefetch",
              generation: 0,
              consumerId: missing.clipId,
              ...(missing.decode === undefined ? {} : { decode: missing.decode }),
            }),
          ),
        ).then(() => {}),
    );
    return { luma, recovery: host.readbackRecovery };
  } finally {
    coordinator.close();
    host.dispose();
  }
};
// A degraded-only source previews three frames, then its export must be refused.
const previewDegraded = async (file, id, color) => {
  const probe = await MediabunnyVideoDecoder.open(id, file, headers);
  let size;
  try {
    const first = await probe.refill({ sourceId: id, mediaTimeTicks: 0n, reason: "seek", generation: 0 });
    size = [first.frame.displayWidth, first.frame.displayHeight];
    first.frame.close();
  } finally {
    probe.close();
  }
  const canvas = new OffscreenCanvas(size[0], size[1]);
  const engine = await WebEffectRegistry.createForCanvas(canvas);
  engine.loadProject(JSON.stringify(projectFor(id, size, color)));
  engine.setPreviewScale?.(1);
  const supply = new FrameSupply(engine, { opaqueEngineFrames: "present-degraded" });
  const decoders = new Map();
  const decoderFor = (decode) => {
    let opened = decoders.get(decode);
    if (opened === undefined) {
      opened = MediabunnyVideoDecoder.open(id, file, headers, decode === "software" ? { hardwareAcceleration: "prefer-software" } : {});
      decoders.set(decode, opened);
    }
    return opened;
  };
  const copy = new OffscreenCanvas(size[0], size[1]).getContext("2d");
  const frames = [];
  try {
    for (let index = 0; index < FRAMES; index += 1) {
      const ticks = BigInt(index * TICKS_PER_FRAME);
      const playback = await supply.render(ticks, {
        width: size[0], height: size[1],
        liveSourceIds: new Set([id]),
        getLayer: () => ({ id, kind: "video" }),
        pixelsFor: async (_layer, seconds, options) => {
          const decoder = await decoderFor(options.decode ?? "default");
          const decoded = await decoder.refill({
            sourceId: id, mediaTimeTicks: BigInt(Math.round(seconds * T)), reason: "prefetch", generation: 0,
          });
          return { kind: "video-frame", frame: decoded.frame, chromaSiting: decoded.chromaSiting };
        },
        isCurrent: () => true,
      });
      const bitmap = canvas.transferToImageBitmap();
      copy.drawImage(bitmap, 0, 0);
      bitmap.close();
      const rgba = copy.getImageData(0, 0, size[0], size[1]).data;
      const luma = new Uint8Array(size[0] * size[1]);
      for (let i = 0; i < luma.length; i += 1)
        luma[i] = Math.round(0.2126 * rgba[i * 4] + 0.7152 * rgba[i * 4 + 1] + 0.0722 * rgba[i * 4 + 2]);
      frames.push({
        degradedSources: playback?.degradedSources ?? null,
        luma: lumaOf(luma, { offset: 0, stride: size[0] }, size[0], size[1]),
      });
    }
    let exportRefusal = null;
    try {
      const ticket = engine.beginExportAt(0n, "h264");
      if (ticket.kind === "rendered") (await ticket.readback);
    } catch (error) {
      exportRefusal = refusalOf(error);
    }
    return { frames, exportRefusal, readback: supply.readbackRecovery };
  } finally {
    for (const opened of decoders.values()) void opened.then((decoder) => decoder.close(), () => {});
  }
};
// Firefox plays HEVC in a media element and decodes none through WebCodecs.
const elementPlays = (file) => {
  const url = URL.createObjectURL(file);
  const element = Object.assign(document.createElement("video"), { muted: true, preload: "auto", src: url });
  return new Promise((resolve) => {
    element.onloadeddata = () => resolve(element.videoWidth > 0);
    element.onerror = () => resolve(false);
    element.load();
  }).finally(() => {
    element.removeAttribute("src");
    URL.revokeObjectURL(url);
  });
};
const results = [];
for (const entry of FILES) {
  const name = entry.path.split("/").at(-1);
  const bytes = await (await fetch(entry.path)).arrayBuffer();
  const file = new File([bytes], name, { type: "video/mp4" });
  const result = { name, subject: entry.subject === true, optional: entry.optional === true };
  try {
    result.sdk = await within("sdk probe of " + name, () =>
      probePlanarDecode(file, { declared: entry.hdr ? HLG : null }),
    );
  } catch (error) {
    result.sdk = { refused: refusalOf(error) };
  }
  try {
    const rendered = await within("render of " + name, () => render(file, "clip", entry.hdr ? HLG : null));
    result.luma = rendered.luma;
    result.recovery = rendered.recovery;
  } catch (error) {
    result.renderError = refusalOf(error);
  }
  const opaqueOnly = result.sdk.refused?.code === "PLANAR_DECODE_UNAVAILABLE" && result.sdk.refused.softwareDecoder !== null;
  if (DEGRADED && opaqueOnly) {
    try {
      result.degraded = await within("degraded preview of " + name, () => previewDegraded(file, "clip", entry.hdr ? HLG : null));
    } catch (error) {
      result.degradedError = refusalOf(error);
    }
  }
  const library = new AssetLibrary(DEGRADED ? { hdrWithoutPlanes: "preview-degraded" } : {});
  try {
    const asset = await within("editor import of " + name, () => library.importFile(file));
    result.editor = { imported: asset.kind, planarDecode: asset.planarDecode ?? null };
  } catch (error) {
    result.editor = { refused: refusalOf(error) };
  } finally {
    library.dispose();
  }
  result.elementPlays = await elementPlays(file);
  results.push(result);
}
const renders = (result) =>
  Array.isArray(result.luma) && result.luma.length === FRAMES && result.luma.every((l) => l.std >= 4);
const refusedTyped = (refusal) =>
  refusal !== undefined && refusal.retryable === false &&
  (REFUSALS.has(refusal.code) || REFUSALS.has(refusal.causeCode));
const previewsDegraded = (result) =>
  result.degraded !== undefined
  && result.degraded.frames.length === FRAMES
  && result.degraded.frames.every((frame) => frame.luma.std >= 4 && frame.degradedSources?.includes("clip"))
  && result.degraded.exportRefusal?.code === "PLANAR_DECODE_UNAVAILABLE"
  && result.degraded.exportRefusal.retryable === false
  && result.editor.planarDecode === "unavailable";
const verdict = (result) => {
  if (renders(result) && !result.sdk.refused && result.editor.imported) return "renders";
  if (DEGRADED && previewsDegraded(result) && refusedTyped(result.sdk.refused) && refusedTyped(result.renderError))
    return "degraded-preview";
  if (refusedTyped(result.sdk.refused) && refusedTyped(result.editor.refused) && refusedTyped(result.renderError)
    && !(DEGRADED && result.sdk.refused.softwareDecoder !== null))
    return "refused-at-import";
  // No decoder (HEVC in Chrome on Linux), or one that refuses the configuration at the first frame,
  // must be refused typed.
  const undecodable = result.sdk.refused ?? result.renderError;
  const typed = undecodable?.code === "DECODE_UNAVAILABLE" && !undecodable.retryable;
  if (typed && refusedTyped(result.renderError)) {
    if (result.editor.refused?.retryable === false) return "no-decoder";
    if (result.editor.imported && result.elementPlays) return "element-only";
  }
  return "inconsistent";
};
for (const result of results) result.verdict = verdict(result);
const subject = results.find((result) => result.subject);
const controls = results.filter((result) => !result.subject);
const NATIVE_HOST_LUMA = { mean: 111, std: 60 };
const subjectLumaRight = !Array.isArray(subject.luma)
  || subject.luma.every(({ mean, std }) =>
    Math.abs(mean - NATIVE_HOST_LUMA.mean) <= 2 && Math.abs(std - NATIVE_HOST_LUMA.std) <= 2);
report({
  ok:
    ["renders", "refused-at-import", "degraded-preview"].includes(subject.verdict) &&
    subjectLumaRight &&
    controls.every((result) => ["renders", "no-decoder", "element-only"].includes(result.verdict)
      || (result.optional && result.verdict === "refused-at-import")),
  subject: subject.verdict,
  subjectLumaRight,
  results,
});
`;
}

export function videoStreamColor(simulations) {
  return `${BARS}${DRAW_HOST}${EXTRACT_HOST}${EDITOR_HOST}
const bands = (at) => BARS.map((_, band) => at(band * 32 + 16, 108));
const bt601 = { primaries: "bt601", transfer: "bt709", matrix: "bt601", range: "limited", dynamic_range: "sdr" };
const hlg = { primaries: "bt2020", transfer: "hlg", matrix: "bt2020_ncl", range: "limited", dynamic_range: "hdr" };
const edited = async (file, name, simulated) => {
  const opened = await openEditor(file, name, { size: [256, 144], frames: 4, simulated });
  try {
    for (const frame of [2, 0]) await opened.seek(frame);
    return bands(pixelsOf(opened.canvas, 256, 144));
  } finally {
    await opened.close();
  }
};
// Safari's decoders give 8 bits of a 10-bit stream, and a code is up to 3 codes of the drawn HLG picture.
const rows = [];
for (const [name, optional, limit, expected, declared] of [
  ["h264-bars-bt601.mp4", false, 3, BARS, bt601], ["hevc-bars-bt601.mp4", true, 3, BARS, bt601],
  ["h264-bars-hlg.mp4", true, 4, NATIVE_HLG_BARS, hlg], ["hevc-bars-hlg.mp4", true, 4, NATIVE_HLG_BARS, hlg],
]) {
  const file = await mediaFile(name);
  const judged = (draw) => async () => ({ bands: { got: await draw(), expected } });
  rows.push([name, optional, limit, {
    undeclared: judged(async () => bands(await drawFile(file, null, [256, 144]))),
    declared: judged(async () => bands(await drawFile(file, declared, [256, 144]))),
    extracted: judged(async () => bands(await extractFrame(file, null, [256, 144]))),
    "extracted, declared": judged(async () => bands(await extractFrame(file, declared, [256, 144]))),
    ...(expected === BARS ? {
      "editor page": judged(() => edited(file, name)),
      "editor worker": judged(() => edited(file, name, ${JSON.stringify(simulations ?? [])})),
    } : {}),
  }]);
}
report(await judgeRoutes(rows));
`;
}

export function videoDisplayAspect(simulations) {
  return `${BARS}${DRAW_HOST}${EXTRACT_HOST}${EDITOR_HOST}
const parts = (at) => ({
  gray: { got: GRAY.map((_, band) => at(band * 64 + 32, 36)), expected: GRAY.map((gray) => [gray, gray, gray]) },
  bars: { got: BARS.map((_, band) => at(band * 64 + 32, 108)), expected: BARS },
});
const edited = async (file, name, options) => {
  const opened = await openEditor(file, name, { size: [512, 144], frames: 4, ...options });
  try {
    for (const frame of [2, 1, 0]) await opened.seek(frame);
    return parts(pixelsOf(opened.canvas, 512, 144));
  } finally {
    await opened.close();
  }
};
const rows = [];
for (const [name, optional] of [["h264-bars-sar.mp4", false], ["vp9-alpha-bars-bt601-full.webm", true]]) {
  const file = await mediaFile(name);
  // Firefox's own conversion of its BGRX frames is up to 12 codes off.
  rows.push([name, optional, 16, {
    drawn: async () => parts(await drawFile(file, null, [512, 144])),
    extracted: async () => parts(await extractFrame(file, null, [512, 144])),
    "editor page": () => edited(file, name, {}),
    "editor worker": () => edited(file, name, { simulated: ${JSON.stringify(simulations ?? [])} }),
    reversed: () => edited(file, name, { clip: { time_map: { type: "reverse" } } }),
  }]);
}
report(await judgeRoutes(rows));
`;
}

export function containerCroppedVideo(simulations) {
  return `${BARS}${DRAW_HOST}${EXTRACT_HOST}${EDITOR_HOST}
const edited = async (file, name, size, options) => {
  const opened = await openEditor(file, name, { size, frames: 4, ...options });
  try {
    for (const frame of [2, 1, 0]) await opened.seek(frame);
    return pixelsOf(opened.canvas, ...size);
  } finally {
    await opened.close();
  }
};
const routes = {
  drawn: (file, name, size) => drawFile(file, null, size),
  extracted: (file, name, size) => extractFrame(file, null, size),
  "editor page": (file, name, size) => edited(file, name, size, {}),
  "editor worker": (file, name, size) => edited(file, name, size, { simulated: ${JSON.stringify(simulations ?? [])} }),
  reversed: (file, name, size) => edited(file, name, size, { clip: { time_map: { type: "reverse" } } }),
};
const { drawn: _, ...withoutSubsampling } = routes;
const WHOLE = [128, 96];
const whole = await mediaFile("h264-bt709-copy.mp4");
const HIDDEN = { top: 8, left: 10 };
const clap = await mediaFile("h264-clap.mp4");
const withMatrixOf = async (file, other) => {
  const bytes = new Uint8Array(await file.arrayBuffer());
  const source = new Uint8Array(await other.arrayBuffer());
  const matrix = (of) => {
    const name = of.findIndex((_, at) => String.fromCharCode(...of.subarray(at, at + 4)) === "tkhd");
    return of.subarray(name + 44, name + 80);
  };
  matrix(bytes).set(matrix(source));
  return new Blob([bytes], { type: file.type });
};
const upright = (x, y) => [HIDDEN.left + x, HIDDEN.top + y];
const turnedLeft = (x, y) => [HIDDEN.left + 97 - y, HIDDEN.top + x];
// Firefox's software decoder shows the columns an H.264 stream hides at its left, as if they were visible.
const streamCrops = navigator.userAgent.includes("Firefox") ? [] : [
  ["h264-bt709-crop-left.mp4", await mediaFile("h264-bt709-crop-left.mp4"), [120, 96], (x, y) => [8 + x, y], routes],
];
const rows = [];
for (const [name, file, size, stored, pictures] of /** @type {[string, Blob, [number, number], (x: number, y: number) => number[], object][]} */ ([
  ["h264-clap.mp4", clap, [98, 72], upright, routes],
  ["h264-pixel-crop.mkv", await mediaFile("h264-pixel-crop.mkv"), [98, 72], upright, routes],
  ["h264-clap-quarter.mp4", await withMatrixOf(clap, await mediaFile("h264-clap-turned.mp4")), [72, 98], turnedLeft, withoutSubsampling],
  ...streamCrops,
])) {
  const points = [];
  for (let y = 4; y < size[1] - 4; y += 5)
    for (let x = 4; x < size[0] - 4; x += 5) points.push([x, y]);
  rows.push([name, false, 4, Object.fromEntries(Object.entries(pictures).map(([route, picture]) => [route, async () => {
    const wholeAt = await picture(whole, "h264-bt709-copy.mp4", WHOLE);
    const shownAt = await picture(file, name, size);
    return { picture: {
      got: points.map(([x, y]) => shownAt(x, y)),
      expected: points.map(([x, y]) => wholeAt(...stored(x, y))),
    } };
  }]))]);
}
const { found, ...answer } = await judgeRoutes(rows);
report({ ...answer, found: Object.fromEntries(Object.entries(found).map(([key, { off }]) => [key, off])) });
`;
}

export function transparentFramesKeepNoTrail() {
  return `${BARS}${DRAW_HOST}
const [W, H, FRAMES] = [128, 96, 5];
const rgba = (format, paint) => (at) => {
  const bytes = new Uint8Array(W * H * 4);
  for (let y = 0; y < H; y += 1)
    for (let x = 0; x < W; x += 1) {
      const [value, alpha] = paint(at, x, y);
      bytes.set([value, value, value, alpha], (y * W + x) * 4);
    }
  return new VideoFrame(bytes, { format, codedWidth: W, codedHeight: H, timestamp: at * 33333 });
};
const planar = (paint) => (at) => {
  const chroma = (W * H) / 4;
  const bytes = new Uint8Array(W * H * 2 + 2 * chroma).fill(128);
  for (let y = 0; y < H; y += 1)
    for (let x = 0; x < W; x += 1) {
      const [value, alpha] = paint(at, x, y);
      bytes[y * W + x] = Math.round(16 + (value * 219) / 255);
      bytes[W * H + 2 * chroma + y * W + x] = alpha;
    }
  return new VideoFrame(bytes, { format: "I420A", codedWidth: W, codedHeight: H, timestamp: at * 33333 });
};
const square = (at, x, y) => (y >= 40 && y < 56 && x >= 8 + at * 16 && x < 24 + at * 16 ? [255, 255] : [0, 0]);
const sheet = (alpha) => () => [255, alpha];
const MAKERS = { RGBA: (paint) => rgba("RGBA", paint), BGRA: (paint) => rgba("BGRA", paint), I420A: planar };
const span = (from, to) => ({ start: from * STEP, end: to * STEP });
const open = (clips, renderer) => createWasmRenderWorkerHost(FACTORY, JSON.stringify({
  schema_version: 1, id: "alpha", name: "Alpha", settings: settings(W, H),
  sources: clips.map(([id]) => ({ id, locator: "fixture://" + id, kind: "video" })),
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: clips.map(([id, from, to]) => (
    { id: "c-" + id, source_id: id, timeline_range: span(from, to), source_range: span(from, to) })) }] },
}), { renderer })(new OffscreenCanvas(W, H));
const drawn = async (host, index, supply) => {
  const ticks = BigInt(index * STEP);
  for (let attempt = 0; attempt < 4; attempt += 1) {
    const ticket = host.beginExport(ticks, "h264", ticks);
    if (ticket.kind === "rendered") {
      const frame = await ticket.readback;
      try { return await rgbOf(frame); } finally { frame.close(); }
    }
    for (const { sourceId, mediaTimeTicks } of ticket.missingFrames)
      await host.uploadVideoFrame({ sourceId, requestedTimeTicks: mediaTimeTicks, decodedTimeTicks: mediaTimeTicks,
        generation: 0, frame: supply[sourceId](Number(mediaTimeTicks) / STEP) });
  }
  throw new Error("the frame never had its sources");
};
const found = {};
const wrong = [];
for (const renderer of /** @type {any[]} */ ((await offersGpu()) ? ["gpu", "cpu"] : ["cpu"]))
  for (const [format, make] of Object.entries(MAKERS)) {
    const name = renderer + " " + format;
    const moving = await open([["square", 0, FRAMES]], renderer);
    const rows = [];
    for (let index = 0; index < FRAMES; index += 1) {
      const at = await drawn(moving, index, { square: make(square) });
      rows.push(Array.from({ length: FRAMES + 1 }, (_, place) => at(16 + place * 16, 48)[1]));
    }
    moving.dispose();
    const trails = rows.flatMap((row, index) => row.filter((value, place) => Math.abs(value - (place === index ? 255 : 0)) > 8)).length;
    const pair = await open([["opaque", 0, 1], ["half", 1, 2]], renderer);
    const supply = { opaque: make(sheet(255)), half: make(sheet(128)) };
    await drawn(pair, 0, supply);
    const [after] = (await drawn(pair, 1, supply))(64, 48);
    pair.dispose();
    const single = await open([["half", 0, 1]], renderer);
    const [alone] = (await drawn(single, 0, supply))(64, 48);
    single.dispose();
    found[name] = { rows, trails, after, alone };
    if (trails > 0) wrong.push(name + ": " + trails + " old places still show");
    if (Math.abs(after - alone) > 2) wrong.push(name + ": " + after + " after an opaque source, " + alone + " alone");
  }
if (wrong.length === 0) await skipWithoutGpu();
report({ ok: wrong.length === 0, wrong, found });
`;
}
