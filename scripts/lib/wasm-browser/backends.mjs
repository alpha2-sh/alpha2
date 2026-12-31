// Without an OffscreenCanvas WebGL2 context the bitmap upload probe cannot run, so frames go to
// WebGL2 as CPU pixels and still render.
export function webgl2ProbeWithoutOffscreenWebgl() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const getContext = OffscreenCanvas.prototype.getContext;
OffscreenCanvas.prototype.getContext = function (type, ...rest) {
  return type === "webgl" || type === "webgl2" ? null : getContext.call(this, type, ...rest);
};
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const canvas = document.createElement("canvas");
canvas.width = 16;
canvas.height = 16;
const engine = await WebEffectRegistry.createForHtmlCanvas(canvas);
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "probe", name: "Probe",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const pixels = new Uint8Array(16 * 16 * 4).fill(255);
let uploaded;
try {
  engine.uploadPresentedVideoFrame("s", 0n, new VideoFrame(pixels, { format: "RGBA", codedWidth: 16, codedHeight: 16, timestamp: 0 }), 16, 16, 0, false);
  uploaded = true;
} catch (error) { uploaded = String(error?.message ?? error); }
let luma = null;
if (uploaded === true) {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  luma = rendered.kind === "rendered" ? rendered.pixels[rendered.layout[0].offset + 8 * rendered.layout[0].stride + 8] : rendered.kind;
}
const webgl2Uploads = JSON.parse(engine.diagnostics()).webgl2Uploads;
engine.free();
report({ ok: uploaded === true && luma > 230 && webgl2Uploads === "cpu-pixels", uploaded, luma, webgl2Uploads });
`;
}

// When canvas bitmap uploads fail (ANGLE on some Vulkan drivers gives GL_INVALID_VALUE and a black
// texture), frames and bitmaps fall back to CPU pixels.
export function webgl2UploadFallback() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
let failedUploads = 0;
let pendingError = 0;
const getError = WebGL2RenderingContext.prototype.getError;
WebGL2RenderingContext.prototype.getError = function () {
  if (pendingError !== 0) {
    const error = pendingError;
    pendingError = 0;
    return error;
  }
  return getError.call(this);
};
for (const name of ["texImage2D", "texSubImage2D"]) {
  const upload = WebGL2RenderingContext.prototype[name];
  WebGL2RenderingContext.prototype[name] = function (...args) {
    if (args.some((arg) => arg instanceof ImageBitmap)) {
      failedUploads += 1;
      pendingError = this.INVALID_VALUE;
      return;
    }
    return upload.apply(this, args);
  };
}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(32, 32));
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "fallback", name: "Fallback",
  settings: { width: 32, height: 32, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const luma = async () => {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  return rendered.kind === "rendered" ? rendered.pixels[rendered.layout[0].offset + 16 * rendered.layout[0].stride + 16] : rendered.kind;
};
const white = new Uint8Array(32 * 32 * 4).fill(255);
engine.uploadPresentedVideoFrame("s", 0n, new VideoFrame(white, { format: "RGBA", codedWidth: 32, codedHeight: 32, timestamp: 0 }), 32, 32, 0, false);
const frameLuma = await luma();
const bitmap = await createImageBitmap(new ImageData(new Uint8ClampedArray(white), 32, 32), { premultiplyAlpha: "none" });
engine.uploadPresentedImageBitmap("s", 0n, bitmap, 32, 32, 0, false);
const bitmapLuma = await luma();
const diagnostics = JSON.parse(engine.diagnostics());
const features = JSON.parse(engine.capabilityReport()).features ?? {};
engine.free();
report({
  ok: diagnostics.webgl2Uploads === "cpu-pixels" && frameLuma > 230 && bitmapLuma > 230 && failedUploads > 0,
  webgl2Uploads: diagnostics.webgl2Uploads, frameLuma, bitmapLuma, failedUploads,
  feature: features["uploads.webgl2-bitmap"],
});
`;
}

// Premultiply exactly once before filtering. `rejectVideoFrame` makes WebGPU refuse VideoFrame
// sources as Firefox does; the engine copies frames from a canvas, so it never sends one.
export function transparentEdges(webgl, rejectVideoFrame = false) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const copies = { videoFrame: 0, canvas: 0 };
${
  webgl
    ? ""
    : `const copyExternalImage = GPUQueue.prototype.copyExternalImageToTexture;
GPUQueue.prototype.copyExternalImageToTexture = function (source, ...rest) {
  if (source.source instanceof VideoFrame) {
    copies.videoFrame += 1;
    ${rejectVideoFrame ? `throw new TypeError("GPUQueue.copyExternalImageToTexture: 'source' member of GPUCopyExternalImageSourceInfo is not an object of one of ImageBitmap, HTMLImageElement, HTMLCanvasElement, OffscreenCanvas.");` : ""}
  }
  if (source.source instanceof OffscreenCanvas) {
    copies.canvas += 1;
    if (copies.failCanvas) throw new DOMException("the canvas copy failed", "OperationError");
  }
  return copyExternalImage.call(this, source, ...rest);
};`
}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
// Separate source IDs, since the engine keeps the video upload across a reload.
const load = (id, kind) => engine.loadProject(JSON.stringify({
  schema_version: 1, id: "edges", name: "Edges",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id, locator: "fixture://" + id, kind }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "clip", source_id: id,
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const exported = async () => {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const { offset, stride } = rendered.layout[0];
  return Array.from({ length: 48 }, (_, row) =>
    Array.from(rendered.pixels.subarray(offset + row * stride, offset + row * stride + 64))).flat();
};
const frame = (texel) => {
  const pixels = new Uint8Array(16 * 12 * 4);
  for (let y = 0; y < 12; y++) for (let x = 0; x < 16; x++) pixels.set(texel(x, y), (y * 16 + x) * 4);
  return new VideoFrame(pixels, { format: "RGBA", codedWidth: 16, codedHeight: 12, timestamp: 0 });
};
const worstDifference = (a, b) => Math.max(...a.map((value, index) => Math.abs(value - b[index])));
load("video", "video");
const square = async (hidden) => {
  await duringVideoImport(engine, () =>
    engine.uploadPresentedVideoFrame("video", 0n, frame((x, y) =>
      x >= 4 && x < 12 && y >= 3 && y < 9 ? [255, 255, 255, 255] : [hidden, hidden, hidden, 0]), 64, 48, 0, false));
  return exported();
};
const overBlack = await square(0);
const overWhite = await square(255);
const edges = overBlack.filter((value) => value > 20 && value < 230).length;
await duringVideoImport(engine, () =>
  engine.uploadPresentedVideoFrame("video", 0n, frame(() => [255, 255, 255, 128]), 64, 48, 0, false));
const halfFrame = await exported();
load("still", "image");
engine.uploadRgbaImage("still", 64, 48, new Uint8Array(64 * 48 * 4).fill(128));
const halfImage = await exported();
const edgeWorst = worstDifference(overBlack, overWhite);
const alphaWorst = worstDifference(halfFrame, halfImage);
let fellBack = true;
if (!${webgl}) {
  fellBack = copies.videoFrame === 0 && copies.canvas === 3;
  copies.failCanvas = true;
  const kept = engine.uploadedFrameCount;
  const refused = frame(() => [0, 0, 0, 255]);
  let failure;
  try {
    engine.uploadPresentedVideoFrame("video", 1n, refused, 64, 48, 0, false);
  } catch (error) {
    failure = error;
  }
  copies.failCanvas = false;
  copies.failure = failure && { code: failure.code, fatal: failure.fatal };
  fellBack &&= failure?.code === "INVALID_INPUT" && failure.fatal === false &&
    refused.format === null && engine.uploadedFrameCount === kept;
  await duringVideoImport(engine, () => engine.uploadPresentedVideoFrame("video", 1n, frame(() => [0, 0, 0, 255]), 64, 48, 0, false));
  fellBack &&= engine.uploadedFrameCount === kept + 1 && copies.videoFrame === 0;
}
report({
  adapter,
  ok: edgeWorst <= 1 && edges > 0 && alphaWorst <= 2 && fellBack && !engine.deviceLost,
  edgeWorst, edges, alphaWorst, halfLuma: [halfFrame[0], halfImage[0]], copies,
  ...(${webgl} ? { webgl2Uploads: JSON.parse(engine.diagnostics()).webgl2Uploads } : {}),
});
`;
}

// A bitmap upload renders as the frame upload does. `rejectVideoFrame` refuses VideoFrame copies
// as Firefox does.
export function bitmapUploads(webgl, rejectVideoFrame = false) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
${
  rejectVideoFrame
    ? `const copyExternalImage = GPUQueue.prototype.copyExternalImageToTexture;
GPUQueue.prototype.copyExternalImageToTexture = function (source, ...rest) {
  if (source.source instanceof VideoFrame)
    throw new TypeError("GPUQueue.copyExternalImageToTexture: 'source' member of GPUCopyExternalImageSourceInfo is not an object of one of ImageBitmap, HTMLImageElement, HTMLCanvasElement, OffscreenCanvas.");
  return copyExternalImage.call(this, source, ...rest);
};`
    : ""
}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "bitmaps", name: "Bitmaps",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", locator: "fixture://video", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "clip", source_id: "video",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const exported = async () => {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const { offset, stride } = rendered.layout[0];
  return Array.from({ length: 48 }, (_, row) =>
    Array.from(rendered.pixels.subarray(offset + row * stride, offset + row * stride + 64))).flat();
};
const frame = (texel) => {
  const pixels = new Uint8Array(16 * 12 * 4);
  for (let y = 0; y < 12; y++) for (let x = 0; x < 16; x++) pixels.set(texel(x, y), (y * 16 + x) * 4);
  return new VideoFrame(pixels, { format: "RGBA", codedWidth: 16, codedHeight: 12, timestamp: 0 });
};
const pictures = {
  edges: (x, y) => (x >= 4 && x < 12 && y >= 3 && y < 9 ? [255, 255, 255, 255] : [0, 0, 0, 0]),
  half: () => [255, 255, 255, 128],
  corner: (x, y) => (x < 4 && y < 3 ? [255, 255, 255, 255] : [40, 40, 40, 255]),
};
const worst = {};
for (const [name, texel] of Object.entries(pictures)) {
  const rotation = name === "corner" ? 90 : 0;
  await duringVideoImport(engine, () =>
    engine.uploadPresentedVideoFrame("video", 0n, frame(texel), 64, 48, rotation, false));
  const sent = await exported();
  const bitmap = await createImageBitmap(frame(texel), { premultiplyAlpha: "none", resizeWidth: 16, resizeHeight: 12 });
  await duringVideoImport(engine, () =>
    engine.uploadPresentedImageBitmap("video", 0n, bitmap, 64, 48, rotation, false));
  const drawn = await exported();
  worst[name] = Math.max(...sent.map((value, index) => Math.abs(value - drawn[index])));
}
report({
  adapter,
  ok: Object.values(worst).every((value) => value <= ${webgl ? 2 : 1}) && !engine.deviceLost,
  worst,
  ...(${webgl} ? { webgl2Uploads: JSON.parse(engine.diagnostics()).webgl2Uploads } : {}),
});
`;
}

// The only case that reaches the second composite layer and the bounded-layer region copy.
export function layers(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
const COLORS = { a: [40, 90, 200], b: [230, 60, 30], c: [60, 220, 90] };
const visual = (x, y, scale) => ({
  position: { mode: "constant", value: { x, y } },
  anchor: { x: 0.5, y: 0.5 },
  scale: { mode: "constant", value: { x: scale, y: scale } },
  rotation_degrees: { mode: "constant", value: 0 },
  opacity: { mode: "constant", value: 1 },
});
const track = (id, visual) => ({ id, name: id, kind: "video", clips: [{
  id: "clip-" + id, source_id: id, ...(visual ? { visual } : {}),
  timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
}] });
const load = (tracks) => {
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "layers", name: "Layers",
    settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: Object.keys(COLORS).map((id) => ({ id, locator: "fixture://" + id, kind: "image" })),
    timeline: { tracks },
  }));
  for (const [id, color] of Object.entries(COLORS)) {
    engine.uploadRgbaImage(id, 64, 48, new Uint8Array(64 * 48 * 4).map((_, index) => index % 4 === 3 ? 255 : color[index % 4]));
  }
};
const exported = async () => {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  return (x, y) => rendered.layout.map(({ offset, stride }, plane) =>
    plane === 0 ? rendered.pixels[offset + y * stride + x] : rendered.pixels[offset + (y >> 1) * stride + (x >> 1)]);
};
const alone = {};
for (const id of Object.keys(COLORS)) {
  load([track(id)]);
  alone[id] = (await exported())(32, 24);
}
// B draws as the second layer over both targets; C copies B's region across before drawing.
load([track("a"), track("b", visual(0.25, 0.25, 0.25)), track("c", visual(0.75, 0.7, 0.25))]);
const at = await exported();
const points = { "a corner": [60, 4, "a"], "a middle": [32, 24, "a"], "b": [16, 12, "b"], "c": [48, 34, "c"], "a beside b": [28, 12, "a"], "a below c": [48, 46, "a"] };
const worst = {};
for (const [name, [x, y, id]] of Object.entries(points)) {
  worst[name] = Math.max(...at(x, y).map((value, plane) => Math.abs(value - alone[id][plane])));
}
const distinct = Math.min(...[["a", "b"], ["a", "c"], ["b", "c"]].map(([p, q]) => Math.max(...alone[p].map((value, plane) => Math.abs(value - alone[q][plane])))));
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: Object.values(worst).every((value) => value <= 1) && distinct > 20 && uncaptured.length === 0 && !engine.deviceLost,
  worst, alone, distinct,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// countOneBits passes naga but its GLSL bitCount is not in GLSL ES 3.00: registration must fail
// with the compiler's diagnostic, and a plain effect beside it still registers.
export function webgl2EffectBackendCompile() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
const effect = (id, body) => JSON.stringify({ id, version: 1, kind: "effect", params: [], wgslBody: body });
const attempt = async (definition) => {
  try { return { registered: engine.registerCompiledEffect(await engine.compileEffect(definition)) }; } catch (error) {
    return { code: error?.code ?? null, message: String(error?.message ?? error) };
  }
};
const bits = await attempt(effect("test.bits", "fn effect(uv: vec2f, src: vec4f) -> vec4f { let n = countOneBits(u32(uv.x * 255.0)); return vec4f(src.rgb, f32(n) / 8.0); }"));
const plain = await attempt(effect("test.plain", "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }"));
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  ok: bits.code === "EFFECT_ERROR" && bits.registered === undefined && plain.registered === "test.plain@1" && uncaptured.length === 0,
  bits, plain,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// naga recurses once per arm of an else-if chain, and the WebGL2 module has a 1 MiB stack: a
// 900-arm chain must fail its registration with a diagnostic, not trap the module.
export function webgl2ElseIfChain() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
const effect = (id, body) => JSON.stringify({ id, version: 1, kind: "effect", params: [], wgslBody: body });
const chain = (arms) => "fn effect(uv: vec2f, src: vec4f) -> vec4f { let b = src.a > 2.0; var x = src.r; if b { x += 1.0; }" +
  "else if b { x += 1.0; }".repeat(arms - 1) + " return vec4f(x); }";
const attempt = async (definition) => {
  try { return { registered: engine.registerCompiledEffect(await engine.compileEffect(definition)) }; } catch (error) {
    return { name: error?.name ?? null, code: error?.code ?? null, message: String(error?.message ?? error).slice(0, 300) };
  }
};
const long = await attempt(effect("test.long", chain(900)));
const short = await attempt(effect("test.short", chain(40)));
report({
  ok: long.code === "EFFECT_ERROR" && long.message.includes("switch") && short.registered === "test.short@1",
  long, short,
});
`;
}

// Without EXT_color_buffer_float, uploads must not ask for RENDER_ATTACHMENT on RGBA16F or
// R16F/RG16F textures, which invalidates them.
export function webgl2WithoutFloatColorBuffers() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const hidden = new Set(["EXT_color_buffer_float", "EXT_color_buffer_half_float", "EXT_texture_norm16"]);
const supported = WebGL2RenderingContext.prototype.getSupportedExtensions;
WebGL2RenderingContext.prototype.getSupportedExtensions = function () { return (supported.call(this) ?? []).filter((name) => !hidden.has(name)); };
const extension = WebGL2RenderingContext.prototype.getExtension;
WebGL2RenderingContext.prototype.getExtension = function (name) { return hidden.has(name) ? null : extension.call(this, name); };
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
const load = (kind) => engine.loadProject(JSON.stringify({
  schema_version: 1, id: "uploads", name: "Uploads",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
}));
const luma = async () => { try {
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  return rendered.pixels[rendered.layout[0].offset + 8 * rendered.layout[0].stride + 8];
} catch (error) { return String(error?.message ?? error); } };
// 0.5 linear is about 188 encoded, luma about 177 in limited range.
const half = 0x3800, one = 0x3c00;
load("image");
engine.uploadPresentedLinearImage("s", 16, 16, new Uint16Array(16 * 16 * 4).map((_, index) => index % 4 === 3 ? one : half), 16, 16);
const linear = await luma();
const linearErrors = JSON.parse(engine.diagnostics()).gpu.events.filter((event) => event.event === "uncaptured-error").length;
load("video");
const sdr = JSON.stringify({ primaries: "bt709", transfer: "bt709", matrix: "bt709", range: "limited", dynamic_range: "sdr" });
const planes = new Uint16Array(16 * 16 + 2 * 8 * 8);
planes.fill(502, 0, 256);
planes.fill(512, 256);
engine.uploadYuvFrame("s", 0n, "I420P10", 16, 16, new Uint8Array(planes.buffer),
  Uint32Array.from([0, 32, 512, 16, 640, 16]), Uint32Array.from([0, 0, 16, 16]),
  16, 16, sdr, "left", 16, 16, 0, false);
const ten = await luma();
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  ok: Math.abs(linear - 177) <= 4 && Math.abs(ten - 126) <= 3 && uncaptured.length === 0 && !engine.deviceLost,
  linear, ten, linearErrors,
  ...(uncaptured.length ? { uncaptured: uncaptured.slice(0, 2).map((event) => event.message.slice(0, 300)) } : {}),
});
`;
}

// Firefox unconfigures an OffscreenCanvas's WebGPU context on transferToImageBitmap; the next
// frame must configure it again, not report a lost device.
export function webgpuUnconfiguredSurface() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const probe = new OffscreenCanvas(64, 48).getContext("2d");
const control = await presentationControl(async (surface, device) => {
  await device.queue.onSubmittedWorkDone();
  const bitmap = surface.transferToImageBitmap();
  probe.clearRect(0, 0, 64, 48);
  probe.drawImage(bitmap, 0, 0);
  bitmap.close();
  return probe.getImageData(32, 24, 1, 1).data;
}, 64, 48);
const canvas = new OffscreenCanvas(64, 48);
const engine = await WebEffectRegistry.createForCanvas(canvas);
const adapter = webgpuAdapter(engine);
const project = await fetch("/tests/cases/host-parity-project.json").then((response) => response.json());
engine.loadProject(JSON.stringify(project));
const COLOR = [230, 120, 40];
const image = new Uint8Array(64 * 48 * 4);
for (let index = 0; index < image.length; index += 4) image.set([...COLOR, 255], index);
const frames = [];
for (const step of ["first", "after-transfer", "after-unconfigure"]) {
  if (step === "after-unconfigure") canvas.getContext("webgpu").unconfigure();
  const entry = { step };
  try {
    // Upload again so the still is redrawn rather than found unchanged.
    engine.uploadRgbaImage("image-source", 64, 48, image);
    engine.renderAt(0n);
    // Safari's capture of a WebGPU canvas does not wait for the GPU.
    await engine.submittedWorkDone();
    const bitmap = canvas.transferToImageBitmap();
    probe.clearRect(0, 0, 64, 48);
    probe.drawImage(bitmap, 0, 0);
    bitmap.close();
    entry.pixel = [...probe.getImageData(32, 24, 1, 1).data];
  } catch (error) {
    entry.error = String(error?.message ?? error);
  }
  entry.deviceLost = engine.deviceLost;
  frames.push(entry);
}
const running = frames.every((entry) => !entry.error && !entry.deviceLost);
const shown = frames.every((entry) =>
  entry.pixel?.[3] === 255 && entry.pixel.slice(0, 3).every((value, channel) => Math.abs(value - COLOR[channel]) <= 3));
report({ ok: running && shown, adapter, frames, control });
`;
}

export function webgpuDeviceFailureTriesWebgl2() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
if (!new OffscreenCanvas(1, 1).getContext("webgl2")) skip("webgl2", "this browser offers no WebGL2");
GPUAdapter.prototype.requestDevice = () =>
  Promise.reject(new DOMException("the GPU process restarted", "OperationError"));
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
let backend = null;
let refusal = null;
try {
  const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
  backend = JSON.parse(engine.diagnostics()).adapter?.backend ?? null;
} catch (error) {
  refusal = { code: error?.code ?? null, message: String(error?.message ?? error) };
}
report({ ok: refusal === null && backend !== null && backend !== "BrowserWebGpu", backend, refusal });
`;
}

export function webgpuDegradedFramesStayRefused() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const W = 64;
const H = 48;
const project = JSON.stringify({
  schema_version: 1, id: "d", name: "D",
  settings: { width: W, height: H, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] }] },
});
const opened = async () => {
  const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(W, H));
  webgpuAdapter(engine);
  engine.loadProject(project);
  const rgba = new Uint8Array(W * H * 4);
  for (let index = 0; index < rgba.length; index += 4) rgba.set([200, 40, 40, 255], index);
  await duringVideoImport(engine, () => engine.uploadDegradedVideoFrame("s", 0n,
    new VideoFrame(rgba, { format: "RGBA", codedWidth: W, codedHeight: H, timestamp: 0 }), W, H, 0, false));
  return { engine, rgba };
};
const exportAt = async (engine, ticks) => {
  let ticket;
  try {
    ticket = engine.beginExportAt(ticks, "h264");
  } catch (error) {
    return error?.code ?? String(error?.message ?? error);
  }
  try {
    if (ticket.kind === "rendered") await ticket.readback;
    return ticket.kind;
  } catch (error) {
    return "readback " + (error?.code ?? String(error?.message ?? error));
  }
};
const planar = await opened();
const before = await exportAt(planar.engine, 0n);
const i420 = new Uint8Array(W * H * 3 / 2).fill(128);
planar.engine.uploadYuvFrame("s", 4000n, "I420", W, H, i420,
  Uint32Array.of(0, W, W * H, W / 2, W * H + (W / 2) * (H / 2), W / 2), Uint32Array.of(0, 0, W, H), W, H,
  JSON.stringify({ dynamic_range: "sdr", matrix: "bt709", primaries: "bt709", range: "limited", transfer: "bt709" }),
  "left", W, H, 0, false);
const afterPlanar = await exportAt(planar.engine, 0n);
const rgbaEngine = await opened();
rgbaEngine.engine.uploadPresentedRgbaFrame("s", 0n, W, H, rgbaEngine.rgba, false, W, H);
const afterRgba = JSON.parse(rgbaEngine.engine.renderAt(0n)).degradedSources ?? null;
report({
  ok: before === "PLANAR_DECODE_UNAVAILABLE" && afterPlanar === "PLANAR_DECODE_UNAVAILABLE" &&
    Array.isArray(afterRgba) && afterRgba.length === 0,
  before, afterPlanar, afterRgba,
});
`;
}

// wgpu reduces `GPUAdapterInfo` to a name Chrome leaves empty, so diagnostics carry every field.
// Values may be empty (SwiftShader); keys may not be missing.
export function webgpuCapabilityAdapterName() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
webgpuAdapter(engine);
const named = JSON.parse(engine.diagnostics()).adapter.name;
const reported = JSON.parse(engine.capabilityReport()).gpu.adapter;
report({ ok: reported === named, reported, named });
`;
}

export function webgpuAdapterInfo() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
webgpuAdapter(engine);
const adapter = JSON.parse(engine.diagnostics()).adapter;
const info = /** @type {Partial<GPUAdapterInfo>} */ ((await navigator.gpu.requestAdapter())?.info ?? {});
const texts = ["vendor", "architecture", "device", "description"];
const keys = texts.every((key) => typeof adapter[key] === "string") &&
  typeof adapter.isFallbackAdapter === "boolean";
const same = texts.every((key) => adapter[key] === (info[key] ?? ""));
const named = adapter.name !== "" || (info.vendor ?? "") === "" && (info.architecture ?? "") === "";
report({ ok: keys && same && named, adapter, info: Object.fromEntries(texts.map((key) => [key, info[key]])) });
`;
}

// Headless Chrome and SwiftShader can lose WebGPU on shared-image presentation.
export function smoke(webgl) {
  return `
${webgl ? '// Hide WebGPU so the engine takes its WebGL2 backend.\nObject.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
// Capture in the presenting task (the next may find the buffer cleared), then read after the
// browser has had time to clear it.
const capture = async (surface) => {
  const shot = new VideoFrame(surface, { timestamp: 0 });
  await new Promise((resolve) => setTimeout(resolve, 500));
  const probe = new OffscreenCanvas(64, 48).getContext("2d");
  probe.drawImage(shot, 0, 0);
  shot.close();
  return probe.getImageData(32, 24, 1, 1).data;
};
const control = await presentationControl(capture, 64, 48, ${webgl} ? "webgl2" : "webgpu");
const canvas = new OffscreenCanvas(64, 48);
const engine = await WebEffectRegistry.createForCanvas(canvas);
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
const project = await fetch("/tests/cases/host-parity-project.json").then((response) => response.json());
engine.loadProject(JSON.stringify(project));
// A flat colour tells the presented canvas from a cleared one; exposure is 0 at frame 0.
const COLOR = [230, 120, 40];
const image = new Uint8Array(64 * 48 * 4);
for (let index = 0; index < image.length; index += 4) image.set([...COLOR, 255], index);
engine.uploadRgbaImage("image-source", 64, 48, image);
engine.beginExport(0n, 4000n, 30, 1, "h264");
const frame = await engine.exportFrame();
// Planes are padded per \`layout\`; a VideoFrame rejects a layout that does not fit its bytes.
let tight = 0;
if (frame.kind === "rendered") {
  const video = new VideoFrame(frame.pixels, {
    format: "I420", codedWidth: 64, codedHeight: 48, timestamp: 0, layout: frame.layout,
  });
  tight = video.allocationSize();
  video.close();
}
const audio = engine.renderAudio(0n, 1024, true);
engine.renderAt(0n);
let pixel = null;
let shot;
try {
  pixel = [...(await capture(canvas))];
} catch (error) {
  shot = String(error?.message ?? error);
}
// Browser WebGPU validates asynchronously, so any uncaptured error the engine logs fails.
const diagnostics = JSON.parse(engine.diagnostics());
const gpu = diagnostics.gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
// WebGL2 (Tier B) caps filter samples at 16 and reports the reduction; WebGPU applies the budget.
const degradations = diagnostics.degradations;
const filterSamplesOk = ${webgl}
  ? diagnostics.maxFilterSamples === 16 &&
    degradations.length === 1 &&
    degradations[0].kind === "filterSamplesReduced" &&
    degradations[0].applied === 16 &&
    degradations[0].requested > 16
  : diagnostics.maxFilterSamples > 16 && degradations.length === 0;
const presentedColor = pixel !== null && pixel[3] === 255 && pixel.slice(0, 3).every((value, channel) => Math.abs(value - COLOR[channel]) <= 3);
const presented = presentedColor || { pixel, shot, deviceLost: engine.deviceLost };
const details = {
  ...(filterSamplesOk ? {} : { maxFilterSamples: diagnostics.maxFilterSamples, degradations }),
  frame: frame.kind,
  audioSamples: audio.length,
  presented,
  control,
  ...(adapter ? { adapter } : {}),
  ...(uncaptured.length ? { uncaptured } : {}),
};
const rest = frame.kind === "rendered" && tight === (64 * 48 * 3) / 2 && frame.layout.length === 3 && audio.length === 2 * 1024 &&
  uncaptured.length === 0 && filterSamplesOk;
// A device lost on presenting (headless Chrome and SwiftShader) is the browser's fault, but a blank
// capture fails because the control proved capture works.
if (!${webgl} && rest && presented !== true && engine.deviceLost)
  skip("webgpu-present", "the device was lost presenting to the canvas", details);
report({ ok: rest && presented === true, ...details });
`;
}

// WebGL loss must flag device loss and reject readback; a new binding waits for a restore, and
// without one fails as GPU_DEVICE_LOST instead of trapping inside glow.
export function webglContextLoss() {
  return `
// Hide WebGPU so the engine takes its WebGL2 backend.
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const pageErrors = [];
addEventListener("error", (event) => pageErrors.push(String(event.message)));
addEventListener("unhandledrejection", (event) => pageErrors.push(String(event.reason?.message ?? event.reason)));
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const canvas = document.createElement("canvas");
canvas.width = 64;
canvas.height = 48;
document.body.append(canvas);
const project = await fetch("/tests/cases/host-parity-project.json").then((response) => response.json());
const prepare = (engine) => {
  engine.loadProject(JSON.stringify(project));
  engine.uploadRgbaImage("image-source", 64, 48, new Uint8Array(64 * 48 * 4).fill(255));
};
const panics = [];
const consoleError = console.error;
console.error = (...args) => {
  if (args.some((arg) => /Alpha2Panic|panicked/.test(String(arg?.name ?? "") + String(arg?.message ?? arg)))) panics.push(String(args[0]));
  consoleError.apply(console, args);
};
/** @type {{ name: string | null, code: string | null, fatal: boolean | null } | null} */
let rejection = null;
const exportFrame = async (engine) => {
  try {
    const ticket = engine.beginExportAt(0n, "h264");
    if (ticket.kind === "rendered") await ticket.readback;
    return ticket.kind;
  } catch (error) {
    rejection = { name: error?.name ?? null, code: error?.code ?? null, fatal: error?.fatal ?? null };
    return "rejected: " + String(error?.message ?? error);
  }
};
// Which WebGL calls return null on a lost context, per browser; wgpu's GL backend unwraps them.
const nullProbe = (gl) => ({
  createTexture: gl.createTexture() === null,
  createShader: gl.createShader(gl.VERTEX_SHADER) === null,
  createProgram: gl.createProgram() === null,
  createRenderbuffer: gl.createRenderbuffer() === null,
  createSampler: gl.createSampler() === null,
});
const settle = (promise, ms) => Promise.race([
  promise.then((value) => ({ value }), (error) => ({ error })),
  new Promise((resolve) => setTimeout(() => resolve({ unsettled: true }), ms)),
]);
const engine = await WebEffectRegistry.createForHtmlCanvas(canvas);
prepare(engine);
const before = engine.deviceLost;
const gl = canvas.getContext("webgl2");
const lose = gl?.getExtension("WEBGL_lose_context");
if (!lose) throw new Error("this browser offers no WEBGL_lose_context");
lose.loseContext();
await new Promise((resolve) => setTimeout(resolve, 50));
const after = engine.deviceLost;
const nulls = nullProbe(gl);
const exported = await exportFrame(engine);
engine.free();
// The browser restores a context only when its loss was cancelled.
setTimeout(() => lose.restoreContext(), 200);
const again = await settle(WebEffectRegistry.createForHtmlCanvas(canvas), 15000);
let recreated = again.unsettled ? "unsettled" : again.error ? "rejected: " + String(again.error?.message ?? again.error) : "resolved";
let reexported = null;
let lostAgain = null;
let unrestored = null;
if (again.value) {
  prepare(again.value);
  reexported = await exportFrame(again.value);
  lostAgain = again.value.deviceLost;
  lose.loseContext();
  await new Promise((resolve) => setTimeout(resolve, 50));
  again.value.free();
  const started = performance.now();
  const third = await settle(WebEffectRegistry.createForHtmlCanvas(canvas), 15000);
  unrestored = third.unsettled
    ? { settled: false }
    : { settled: true, code: third.error?.code ?? null, fatal: third.error?.fatal ?? null, resolved: third.value !== undefined, ms: Math.round(performance.now() - started) };
}
report({
  ok: before === false && after === true && exported.startsWith("rejected") &&
    rejection?.code === "GPU_DEVICE_LOST" && rejection.fatal === true &&
    recreated === "resolved" && reexported === "rendered" && lostAgain === false &&
    unrestored?.settled === true && unrestored.code === "GPU_DEVICE_LOST" && !unrestored.resolved &&
    pageErrors.length === 0 && panics.length === 0,
  before,
  after,
  exported,
  rejection,
  nulls,
  panics,
  recreated,
  reexported,
  lostAgain,
  unrestored,
  pageErrors,
});
`;
}

// A context lost inside the render worker is reported, and recover() rebinds once it is restored.
export function webglWorkerRecovery() {
  return `
const origin = location.origin;
const source = \`
Object.defineProperty(WorkerNavigator.prototype, "gpu", { get: () => undefined });
const { installRenderWorker, createWasmRenderWorkerHost } = await import("\${origin}/packages/js/alpha2/dist/worker.js");
const wasm = await import("\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const project = await fetch("\${origin}/tests/cases/host-parity-project.json").then((response) => response.text());
let canvas;
let lose;
const create = createWasmRenderWorkerHost(wasm.WebEffectRegistry, project, { renderer: "gpu" });
const scope = {
  onmessage: null,
  postMessage: (message, transfer) => self.postMessage(message, transfer ?? []),
};
self.onmessage = (event) => {
  if (event.data?.type === "test-lose") {
    lose = canvas.getContext("webgl2").getExtension("WEBGL_lose_context");
    lose.loseContext();
    setTimeout(() => lose.restoreContext(), 300);
    self.postMessage({ type: "test-lost" });
    return;
  }
  if (event.data?.type === "initialize") canvas = event.data.canvas;
  scope.onmessage(event);
};
installRenderWorker(scope, create);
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
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const backend = new WorkerRenderBackend(worker);
const canvas = document.createElement("canvas");
canvas.width = 64;
canvas.height = 48;
const initialized = await backend.initialize(canvas.transferControlToOffscreen()).then(
  () => null,
  (error) => error,
);
if (initialized !== null) {
  backend.dispose();
  if (initialized.code === "GPU_INIT_FAILED" || initialized.code === "INVALID_INPUT")
    skip("webgl2", "no WebGL2 in the worker", { error: initialized.message });
  throw initialized;
}
const settle = (promise, ms) => Promise.race([
  promise.then((value) => ({ value }), (error) => ({ error: String(error?.message ?? error), code: error?.code ?? null })),
  new Promise((resolve) => setTimeout(() => resolve({ unsettled: true }), ms)),
]);
// The worker hides WebGPU, so the GPU renderer is WebGL2.
const choice = backend.rendererChoice;
if (choice?.backend !== "webgl2") {
  backend.dispose();
  skip("webgl2", "no WebGL2 in the worker", { rendererChoice: choice });
}
const first = await settle(backend.present(0n), 10000);
const describe = (outcome) => (outcome.unsettled ? "unsettled" : outcome.error ?? "presented");
await new Promise((resolve, reject) => {
  const onError = (event) => {
    worker.removeEventListener("message", lost);
    reject(new Error("the worker could not lose its context (first present: " + describe(first) + "): " + event.message));
  };
  function lost(event) {
    if (event.data?.type !== "test-lost") return;
    worker.removeEventListener("message", lost);
    worker.removeEventListener("error", onError);
    resolve();
  }
  worker.addEventListener("message", lost);
  worker.addEventListener("error", onError, { once: true });
  worker.postMessage({ type: "test-lose" });
});
await new Promise((resolve) => setTimeout(resolve, 50));
// Another time than the last, so the lost renderer must draw rather than answer "unchanged".
const duringLoss = await settle(backend.present(24000n), 10000);
const lostBeforeRecover = backend.isDeviceLost();
const recovered = await settle(backend.recover({ renderer: "gpu", surface: "same", reason: "restored" }), 15000);
const lostAfterRecover = backend.isDeviceLost();
const afterRecover = await settle(backend.present(0n), 10000);
backend.dispose();
report({
  ok: first.value !== undefined && !duringLoss.unsettled && lostBeforeRecover === true &&
    !recovered.unsettled && recovered.error === undefined && lostAfterRecover === false &&
    afterRecover.value !== undefined && workerErrors.length === 0,
  first: describe(first),
  duringLoss: describe(duringLoss),
  lostBeforeRecover,
  recovered: recovered.unsettled ? "unsettled" : recovered.error ?? "recovered",
  lostAfterRecover,
  afterRecover: afterRecover.unsettled ? "unsettled" : afterRecover.error ?? "presented",
  workerErrors,
});
`;
}

export function webglWorkerLossAfterPause(pauseMs) {
  const project = JSON.stringify({
    schema_version: 1,
    id: "paused-loss",
    name: "Paused loss",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 24, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      {
        id: "square",
        kind: "generated",
        generator: {
          type: "shapes",
          items: [
            {
              type: "rectangle",
              center: {
                mode: "keyframes",
                keyframes: [
                  {
                    time: 0,
                    value: { x: 0.25, y: 0.5 },
                    interpolation: { type: "linear" },
                  },
                  {
                    time: 240000,
                    value: { x: 0.75, y: 0.5 },
                    interpolation: { type: "hold" },
                  },
                ],
              },
              size: { mode: "constant", value: { x: 0.25, y: 0.5 } },
            },
            {
              type: "fill",
              paint: {
                mode: "constant",
                value: {
                  type: "solid",
                  color: { red: 1, green: 1, blue: 1, alpha: 1 },
                },
              },
            },
          ],
        },
      },
    ],
    timeline: {
      tracks: [
        {
          id: "v",
          name: "V",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "square",
              timeline_range: { start: 0, end: 240000 },
              source_range: { start: 0, end: 240000 },
            },
          ],
        },
      ],
    },
  });
  return `
if (new OffscreenCanvas(1, 1).getContext("webgl2") === null) skip("webgl2", "this browser offers no WebGL2");
const origin = location.origin;
const source = \`
Object.defineProperty(WorkerNavigator.prototype, "gpu", { get: () => undefined });
const { installRenderWorker, createWasmRenderWorkerHost } = await import("\${origin}/packages/js/alpha2/dist/worker.js");
const wasm = await import("\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
let canvas;
const create = createWasmRenderWorkerHost(wasm.WebEffectRegistry, \${JSON.stringify(${JSON.stringify(project)})}, { renderer: "gpu" });
const scope = {
  onmessage: null,
  postMessage: (message, transfer) => self.postMessage(message, transfer ?? []),
};
self.onmessage = (event) => {
  if (event.data?.type === "test-lose") {
    canvas.getContext("webgl2").getExtension("WEBGL_lose_context").loseContext();
    self.postMessage({ type: "test-lost" });
    return;
  }
  if (event.data?.type === "initialize") canvas = event.data.canvas;
  scope.onmessage(event);
};
installRenderWorker(scope, create);
self.postMessage({ type: "test-ready" });
\`;
const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
const workerErrors = [];
worker.addEventListener("error", (event) => workerErrors.push(String(event.message)));
const heard = (type) => new Promise((resolve) => {
  worker.addEventListener("message", function listen(event) {
    if (event.data?.type !== type) return;
    worker.removeEventListener("message", listen);
    resolve();
  });
});
await heard("test-ready");
const { WorkerRenderBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Player } = await import("/packages/js/alpha2/dist/player.js");
const { GpuRecoveryLadder } = await import("/packages/js/alpha2/dist/gpu-recovery.js");
const fresh = () => {
  const element = document.createElement("canvas");
  element.width = 64;
  element.height = 48;
  return element.transferControlToOffscreen();
};
const backend = new WorkerRenderBackend(worker);
const steps = [];
const recover = backend.recover.bind(backend);
let seen = /** @type {ReturnType<typeof backend.lossReport>} */ (null);
backend.recover = (step, canvas) => {
  seen ??= backend.lossReport() ?? null;
  steps.push({ renderer: step.renderer, surface: step.surface, reason: step.reason });
  return recover(step, canvas);
};
const player = new Alpha2Player(backend, { replaceSurface: async () => fresh() });
await player.initialize(fresh());
const initial = backend.rendererChoice;
if (initial?.backend !== "webgl2") {
  player.dispose();
  skip("webgl2", "no WebGL2 in the worker", { rendererChoice: initial });
}
const drawn = async (ticks) => {
  const started = performance.now();
  const result = await player.present(ticks);
  return { presented: result?.presentedTimeTicks === ticks, ms: Math.round(performance.now() - started) };
};
const before = [await drawn(0n), await drawn(5000n), await drawn(10000n)];
await new Promise((resolve) => setTimeout(resolve, ${pauseMs}));
const lost = heard("test-lost");
worker.postMessage({ type: "test-lose" });
await lost;
await new Promise((resolve) => setTimeout(resolve, 50));
const after = await drawn(24000n);
const final = backend.rendererChoice;
player.dispose();
report({
  ok: before.every(({ presented }) => presented) && after.presented && seen !== null &&
    seen.hung === false && steps.length === 1 && steps[0].renderer === "gpu" && final?.renderer === "gpu" &&
    workerErrors.length === 0,
  pauseMs: ${pauseMs},
  before,
  lossReport: seen && { ...seen, timeTicks: String(seen.timeTicks) },
  steps,
  after,
  initial: initial.renderer + "/" + initial.backend,
  final: final?.renderer + "/" + final?.backend,
  workerErrors,
});
`;
}

// Work the browser drops (as Metal does after GPU hangs) must surface as device loss, not a
// "map-failed" readback.
export function webgpuDroppedWork() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry, setGpuWatchdogMs } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
// A slow first frame (a virtual machine's) must not read as hung: this case is about the canary.
setGpuWatchdogMs(600_000);
const engine = await gpuEngine(WebEffectRegistry);
const project = await fetch("/tests/cases/host-parity-project.json").then((response) => response.json());
engine.loadProject(JSON.stringify(project));
engine.uploadRgbaImage("image-source", 64, 48, new Uint8Array(64 * 48 * 4).fill(255));
const exportFrame = async () => {
  try {
    const ticket = engine.beginExportAt(0n, "h264");
    if (ticket.kind === "rendered") await ticket.readback;
    return { kind: ticket.kind };
  } catch (error) {
    return { rejected: String(error?.message ?? error), code: error?.code ?? null, failure: error?.failure ? { code: error.failure.code, stage: error.failure.stage } : null };
  }
};
const first = await exportFrame();
const submit = GPUQueue.prototype.submit;
GPUQueue.prototype.submit = function () { return undefined; };
const dropped = await exportFrame();
GPUQueue.prototype.submit = submit;
const lost = engine.deviceLost;
const later = await exportFrame();
engine.free();
report({
  ok: first.kind === "rendered" && dropped.failure?.code === "DEVICE_LOST" && dropped.failure?.stage === "canary" &&
    lost === true && later.code === "GPU_DEVICE_LOST",
  first,
  dropped,
  lost,
  later,
});
`;
}

// A frame rejected for a validation error fails with that error, and the binding renders on.
export function webgpuRejectedFrame(lateMs = 0) {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
if (${lateMs} > 0) {
  const own = Object.getOwnPropertyDescriptor(GPUDevice.prototype, "onuncapturederror");
  Object.defineProperty(GPUDevice.prototype, "onuncapturederror", {
    ...own,
    set(handler) {
      own.set.call(this, handler && ((event) => setTimeout(() => handler.call(this, event), ${lateMs})));
    },
  });
}
const requestDevice = GPUAdapter.prototype.requestDevice;
/** @type {GPUDevice | null} */
let device = null;
GPUAdapter.prototype.requestDevice = async function (...args) {
  device = await requestDevice.apply(this, args);
  return device;
};
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
GPUAdapter.prototype.requestDevice = requestDevice;
if (device === null) throw new Error("the binding's device was not seen");
const project = await fetch("/tests/cases/host-parity-project.json").then((response) => response.json());
engine.loadProject(JSON.stringify(project));
engine.uploadRgbaImage("image-source", 64, 48, new Uint8Array(64 * 48 * 4).fill(255));
const exportFrame = async () => {
  try {
    const ticket = engine.beginExportAt(0n, "h264");
    if (ticket.kind === "rendered") await ticket.readback;
    return { kind: ticket.kind };
  } catch (error) {
    return { rejected: String(error?.message ?? error), code: error?.code ?? null, fatal: error?.fatal ?? null, failure: error?.failure ? { code: error.failure.code, stage: error.failure.stage, resource: error.failure.resource } : null };
  }
};
const first = await exportFrame();
const spent = device.createCommandEncoder().finish();
device.queue.submit([spent]);
const submit = GPUQueue.prototype.submit;
GPUQueue.prototype.submit = function (buffers) {
  return submit.call(this, [spent, ...buffers]);
};
const rejected = await exportFrame();
GPUQueue.prototype.submit = submit;
const lost = engine.deviceLost;
const later = await exportFrame();
const cache = JSON.parse(engine.diagnostics());
engine.free();
report({
  ok: first.kind === "rendered" && rejected.failure?.code === "VALIDATION_FAILED" && rejected.failure?.stage === "rejected" &&
    rejected.fatal === false && lost === false && later.kind === "rendered",
  first,
  rejected,
  lost,
  later,
  gpu: cache.gpu,
});
`;
}

// Bloom as a group of three effect nodes, the last reading the blurred bright parts by name.
export function namedInputs(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
const float = (name, value, max) => ({ name, type: "float", default: value, min: 0, max, unit: "normalized" });
for (const definition of [
  { id: "test.bright-pass", version: 1, kind: "effect", params: [float("threshold", 0.7, 1)],
    wgslBody: "fn effect(_uv: vec2f, src: vec4f) -> vec4f { let luma = dot(src.rgb, vec3f(0.2126, 0.7152, 0.0722)); return select(vec4f(0.0), src, luma >= params.threshold); }" },
  { id: "test.add-glow", version: 1, kind: "effect", inputs: [{ name: "glow" }], params: [float("intensity", 1, 4)],
    wgslBody: "fn effect(uv: vec2f, src: vec4f) -> vec4f { return min(src + sample_glow(uv) * params.intensity, vec4f(1.0)); }" },
]) engine.registerCompiledEffect(await engine.compileEffect(JSON.stringify(definition)));
const constant = (value) => ({ mode: "constant", value: { type: "float", value } });
const passes = (source, radius, intensity) => [
  { id: "bright", op: { type: "effect", input: source, effect: { id: "test.bright-pass", version: 1 } } },
  { id: "blur", op: { type: "effect", input: "bright", effect: { id: "alpha2.effect.gaussian-blur", version: 1, params: { radius: constant(radius) } } } },
  { id: "combine", op: { type: "effect", input: source, inputs: { glow: "blur" }, effect: { id: "test.add-glow", version: 1, params: { intensity: constant(intensity) } } } },
];
const bloom = { id: "bloom", inputs: ["Source"],
  controls: [{ name: "radius", node: "blur", param: "radius" }, { name: "intensity", node: "combine", param: "intensity" }],
  nodes: [{ id: "source", op: { type: "group_input", index: 0 } }, ...passes("source", 0.012, 1)], output: "combine" };
const looks = {
  inline: (intensity) => [{ id: "look", nodes: [{ id: "clip", op: { type: "clip" } }, ...passes("clip", 0.25, intensity)], output: "combine" }],
  grouped: (intensity) => [bloom, { id: "look", nodes: [{ id: "clip", op: { type: "clip" } },
    { id: "glow", op: { type: "group", composition: "bloom", inputs: ["clip"], controls: { radius: constant(0.25), intensity: constant(intensity) } } }], output: "glow" }],
};
const left = new Uint8Array(64 * 48 * 4).map((_, index) => ((index >> 2) % 64 < 32 ? 255 : 0));
const draw = async (compositions) => {
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "bloom", name: "Bloom",
    settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "left", locator: "fixture://left", kind: "image" }],
    compositions,
    timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "left",
      timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 }, composition: { id: "look" } }] }] },
  }));
  engine.uploadRgbaImage("left", 64, 48, left);
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const [{ offset, stride }] = rendered.layout;
  return { pixels: Array.from(rendered.pixels), luma: (x, y) => rendered.pixels[offset + y * stride + x] };
};
const inline = await draw(looks.inline(2));
const grouped = await draw(looks.grouped(2));
const plain = await draw(looks.grouped(0));
const differing = inline.pixels.filter((value, index) => value !== grouped.pixels[index]).length;
const glow = { right: grouped.luma(40, 24), plainRight: plain.luma(40, 24), left: grouped.luma(8, 24) };
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: differing === 0 && glow.right > glow.plainRight + 8 && glow.left > 200 && uncaptured.length === 0 && !engine.deviceLost,
  differing, glow,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

export function generatorEffects(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
const registered = engine.registerCompiledEffect(await engine.compileEffect(JSON.stringify({
  id: "test.halves", version: 1, kind: "generator",
  params: [{ name: "edge", type: "float", default: 0.5, min: 0, max: 1, unit: "normalized" }],
  wgslBody: "fn generate(uv: vec2f) -> vec4f { let lit = step(uv.x, params.edge); return vec4f(lit, lit, lit, 1.0); }",
})));
let withInputs = null;
try {
  await engine.compileEffect(JSON.stringify({ id: "test.fed", version: 1, kind: "generator", inputs: [{ name: "map" }],
    wgslBody: "fn generate(uv: vec2f) -> vec4f { return sample_map(uv); }" }));
} catch (error) {
  withInputs = { code: error.code, message: error.message };
}
const constant = (type, value) => ({ mode: "constant", value: { type, value } });
const draw = async (effect) => {
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "generated", name: "Generated",
    settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "made", kind: "generated", generator: { type: "effect", effect } }],
    timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "made",
      timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 } }] }] },
  }));
  const runtime = engine.projectRuntimeEffects();
  const ticket = engine.beginExportAt(0n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const [{ offset, stride }] = rendered.layout;
  return { runtime, luma: (x, y) => rendered.pixels[offset + y * stride + x] };
};
const host = await draw({ id: "test.halves", version: 1, params: { edge: constant("float", 0.25) } });
const builtin = await draw({ id: "alpha2.generator.checkerboard", version: 1, params: { size: constant("float", 0.5) } });
const halves = { lit: host.luma(8, 24), dark: host.luma(40, 24) };
const squares = { white: builtin.luma(40, 30), black: builtin.luma(24, 30) };
const catalog = JSON.parse(engine.builtinCatalog()).generators.map((entry) => entry.id);
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: registered === "test.halves@1" && withInputs?.code === "EFFECT_ERROR" &&
    host.runtime.join() === "test.halves@1" && builtin.runtime.length === 0 &&
    halves.lit > 200 && halves.dark < 40 && squares.white > 200 && squares.black < 40 &&
    catalog.length === 5 && catalog.includes("alpha2.generator.checkerboard") &&
    uncaptured.length === 0 && !engine.deviceLost,
  registered, withInputs, runtime: host.runtime, halves, squares, catalog,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// A WebGL2 stage samples at most 16 textures: source pair, six LUTs and eight named inputs fit; one
// more LUT is refused before the device is asked.
export function webgl2EffectTextureBudget() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
const range = (count) => Array.from({ length: count }, (_, index) => index);
const definition = (id, luts) => JSON.stringify({
  id, version: 1, kind: "effect",
  inputs: range(8).map((index) => ({ name: "in" + index })),
  resources: range(luts).map((index) => ({ name: "lut" + index, kind: "lut3d" })),
  // Read every texture so no compiler drops a counted sampler.
  wgslBody: "fn effect(uv: vec2f, src: vec4f) -> vec4f { var sum = src; "
    + range(8).map((index) => "sum += sample_in" + index + "(uv); ").join("")
    + range(luts).map((index) => "sum += vec4f(sample_lut" + index + "(src.rgb), 0.0); ").join("")
    + "return sum / 16.0; }",
});
const attempt = async (json) => {
  try { return { registered: engine.registerCompiledEffect(await engine.compileEffect(json)) }; } catch (error) {
    return { code: error?.code ?? null, message: String(error?.message ?? error) };
  }
};
const full = await attempt(definition("test.sixteen", 6));
const over = await attempt(definition("test.seventeen", 7));
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  ok: full.registered === "test.sixteen@1" && over.code === "EFFECT_ERROR" && /17 textures/.test(over.message)
    && uncaptured.length === 0 && !engine.deviceLost,
  full, over,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// The vector pass: an animated shapes source with an even-odd hole and a moving square, and a path
// mask, read back as export luma.
export function shapes(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
const constant = (value) => ({ mode: "constant", value });
const white = { type: "solid", color: { red: 1, green: 1, blue: 1, alpha: 1 } };
const square = (x0, y0, x1, y1) => ({ closed: true, vertices: [
  { point: { x: x0, y: y0 } }, { point: { x: x1, y: y0 } }, { point: { x: x1, y: y1 } }, { point: { x: x0, y: y1 } } ] });
const ring = { subpaths: [square(0.0, 0.0, 0.5, 1.0), square(0.125, 0.25, 0.375, 0.75)] };
const shapes = { type: "shapes", items: [
  { type: "rectangle",
    center: { mode: "keyframes", keyframes: [
      { time: 0, value: { x: 0.625, y: 0.25 }, interpolation: { type: "linear" } },
      { time: 120000, value: { x: 0.875, y: 0.25 }, interpolation: { type: "hold" } } ] },
    size: constant({ x: 0.125, y: 0.25 }) },
  { type: "fill", paint: constant(white) },
  { type: "path", path: constant(ring) },
  { type: "fill", rule: "evenodd", paint: constant(white) },
] };
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "shapes", name: "Shapes",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [
    { id: "shapes", kind: "generated", generator: shapes },
    { id: "white", kind: "generated", generator: { type: "fill", paint: white } },
  ],
  timeline: { tracks: [
    { id: "masked", name: "Masked", kind: "video", clips: [{ id: "m", source_id: "white",
      timeline_range: { start: 0, end: 240000 }, source_range: { start: 0, end: 240000 },
      masks: [{ shape: { type: "path", path: constant({ subpaths: [square(0.5, 0.5, 1.0, 1.0)] }) },
        feather: constant(0.02) }] }] },
    { id: "shapes", name: "Shapes", kind: "video", clips: [{ id: "s", source_id: "shapes",
      timeline_range: { start: 0, end: 240000 }, source_range: { start: 0, end: 240000 } }] },
  ] },
}));
const draw = async (time) => {
  const ticket = engine.beginExportAt(BigInt(time), "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const [{ offset, stride }] = rendered.layout;
  return (x, y) => rendered.pixels[offset + y * stride + x];
};
const first = await draw(0);
const later = await draw(120000);
const luma = {
  ring: first(4, 24), hole: first(16, 24), masked: first(56, 40), unmasked: first(56, 8),
  squareThen: first(40, 12), squareLater: later(40, 12), squareMoved: later(56, 12),
};
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: luma.ring > 200 && luma.hole < 40 && luma.masked > 200 && luma.unmasked < 40
    && luma.squareThen > 200 && luma.squareLater < 40 && luma.squareMoved > 200
    && uncaptured.length === 0 && !engine.deviceLost,
  luma,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

export function motionBlur(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
const constant = (value) => ({ mode: "constant", value });
const white = { type: "solid", color: { red: 1, green: 1, blue: 1, alpha: 1 } };
const crossing = { mode: "keyframes", keyframes: [
  { time: 0, value: { x: -1, y: 0.5 }, interpolation: { type: "linear" } },
  { time: 24000, value: { x: 2, y: 0.5 }, interpolation: { type: "hold" } } ] };
const load = (position, opacity, motion_blur) => engine.loadProject(JSON.stringify({
  schema_version: 1, id: "motion-blur", name: "Motion blur",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000,
    shutter: { angle_degrees: 360, phase_degrees: -180, samples: 32 } },
  sources: [{ id: "white", kind: "generated", generator: { type: "fill", paint: white } }],
  timeline: { tracks: [{ id: "bar", name: "Bar", kind: "video", clips: [{ id: "b", source_id: "white",
    timeline_range: { start: 0, end: 24000 }, source_range: { start: 0, end: 24000 }, motion_blur,
    visual: { position, anchor: { x: 0.5, y: 0.5 }, scale: constant({ x: 0.125, y: 0.5 }),
      rotation_degrees: constant(0), opacity: constant(opacity) } }] }] },
}));
const draw = async () => {
  const ticket = engine.beginExportAt(12000n, "h264");
  const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
  const [{ offset, stride }] = rendered.layout;
  return (x, y) => rendered.pixels[offset + y * stride + x];
};
load(crossing, 1, false);
const sharp = await draw();
load(constant({ x: 0.5, y: 0.5 }), 0.25, false);
const quarter = await draw();
load(crossing, 1, true);
const blurred = await draw();
const luma = {
  sharpBar: sharp(32, 24), sharpBeside: sharp(22, 24), quarter: quarter(32, 24),
  trail: [22, 27, 32, 37, 42].map((x) => blurred(x, 24)),
  before: blurred(6, 24), after: blurred(58, 24), above: blurred(32, 6),
};
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: luma.sharpBar > 200 && luma.sharpBeside < 40 && luma.quarter > 60 && luma.quarter < 200
    && luma.trail.every((value) => Math.abs(value - luma.quarter) <= 2)
    && luma.before < 40 && luma.after < 40 && luma.above < 40
    && uncaptured.length === 0 && !engine.deviceLost,
  luma,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// A layout generator with flexbox boxes, a group faded as one, a clipped child, and text.
export function layout(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(160, 90));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
engine.addFont("Alpha2 Fixture", new Uint8Array(await (await fetch("/tests/fonts/Alpha2Fixture.ttf")).arrayBuffer()), 0);
const constant = (value) => ({ mode: "constant", value });
const white = constant({ type: "solid", color: { red: 1, green: 1, blue: 1, alpha: 1 } });
const length = constant;
const at = (left, top, side, extra = {}) => ({ position: "absolute",
  inset: { left: length(left), top: length(top) }, width: length(side), height: length(side), ...extra });
const root = { children: [
  // A white square: pixels 9..27 on both axes (0.1 and 0.3 of the 90 px shorter side).
  at(0.1, 0.1, 0.2, { background: white }),
  // Two squares faded as one group (45..72 and 58..85): the overlap is no brighter.
  { position: "absolute", inset: { left: length(0.5), top: length(0.1) }, width: length(0.6), height: length(0.3),
    opacity: constant(0.5), children: [at(0, 0, 0.3, { background: white }), at(0.15, 0, 0.3, { background: white })] },
  // A box that clips a white child twice its size.
  { position: "absolute", inset: { left: length(0.1), top: length(0.5) }, width: length(0.3), height: length(0.3),
    overflow: "hidden", children: [{ width: length(0.6), height: length(0.6), flex_shrink: constant(0), background: white }] },
  // Text right of the clipped box, from (54, 49).
  { position: "absolute", inset: { left: length(0.6), top: length(0.55) },
    children: [{ text: constant("Hi"), font_size: constant(0.3) }] },
] };
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "layout", name: "Layout",
  settings: { width: 160, height: 90, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "layout", kind: "generated", generator: { type: "layout", root } }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [{ id: "c", source_id: "layout",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 } }] }] },
}));
const ticket = engine.beginExportAt(0n, "h264");
const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
const [{ offset, stride }] = rendered.layout;
const y = (x, row) => rendered.pixels[offset + row * stride + x];
let text = 0;
for (let row = 45; row < 88; row++) for (let x = 54; x < 110; x++) text = Math.max(text, y(x, row));
const luma = {
  square: y(18, 18), outside: y(4, 4), faded: y(50, 18), overlap: y(65, 18),
  clipped: y(18, 54), pastClip: y(40, 54), text,
};
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: luma.square > 200 && luma.outside < 40 && luma.faded > 100 && luma.faded < 210
    && Math.abs(luma.overlap - luma.faded) <= 3 && luma.clipped > 200 && luma.pastClip < 40
    && luma.text > 200 && uncaptured.length === 0 && !engine.deviceLost,
  luma,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// A grid layout in authoring forms: `fr` tracks, px gaps, a row span, hex colors, inherited text.
export function layoutGrid(webgl) {
  return `
${webgl ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : 'if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");'}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(160, 90));
const adapter = ${webgl} ? undefined : webgpuAdapter(engine);
engine.addFont("Alpha2 Fixture", new Uint8Array(await (await fetch("/tests/fonts/Alpha2Fixture.ttf")).arrayBuffer()), 0);
const constant = (value) => ({ mode: "constant", value });
// Content 140 by 70 px: columns 10..75 and 85..150, rows 10..40 and 50..80.
const root = {
  display: "grid", grid_template_columns: "1fr 1fr", grid_template_rows: "repeat(2, 1fr)",
  gap: constant("10px"), padding: constant("10px"), font_size: constant("27px"), fill: "#ffffff",
  children: [
    { background: constant("#fff") },
    { text: constant("Hi"), justify_self: "center" },
    { grid_column: "1 / -1", background: constant("#ffffffff") },
  ],
};
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "grid", name: "Grid",
  settings: { width: 160, height: 90, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "grid", kind: "generated", generator: { type: "layout", root } }],
  timeline: { tracks: [{ id: "t", name: "T", kind: "video", clips: [{ id: "c", source_id: "grid",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 } }] }] },
}));
const ticket = engine.beginExportAt(0n, "h264");
const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
const [{ offset, stride }] = rendered.layout;
const y = (x, row) => rendered.pixels[offset + row * stride + x];
let text = 0;
for (let row = 10; row < 40; row++) for (let x = 85; x < 150; x++) text = Math.max(text, y(x, row));
const luma = {
  cell: y(40, 25), padding: y(5, 5), columnGap: y(80, 25), rowGap: y(40, 45),
  spanLeft: y(40, 65), spanRight: y(120, 65), text,
};
const gpu = JSON.parse(engine.diagnostics()).gpu;
const uncaptured = gpu.events.filter((event) => event.event === "uncaptured-error");
report({
  adapter,
  ok: luma.cell > 200 && luma.padding < 40 && luma.columnGap < 40 && luma.rowGap < 40
    && luma.spanLeft > 200 && luma.spanRight > 200 && luma.text > 200
    && uncaptured.length === 0 && !engine.deviceLost,
  luma,
  ...(uncaptured.length ? { uncaptured } : {}),
});
`;
}

// Calls made right after a WebGL context is lost, before its event is dispatched, are refused
// with a coded fatal loss: an upload of a new size, a new effect and a draw of another time.
export function webglWorkerLostCalls() {
  return `
const origin = location.origin;
const source = \`
Object.defineProperty(WorkerNavigator.prototype, "gpu", { get: () => undefined });
const wasm = await import("\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const project = await fetch("\${origin}/tests/cases/host-parity-project.json").then((response) => response.text());
const outcome = (work) => {
  try {
    const value = work();
    return { ok: true, value: value instanceof Promise ? "promise" : typeof value };
  } catch (error) {
    return { name: error?.name ?? null, code: error?.code ?? null, fatal: error?.fatal ?? null, message: String(error?.message ?? error) };
  }
};
let result;
try {
  const canvas = new OffscreenCanvas(64, 48);
  const engine = await wasm.WebEffectRegistry.createForCanvas(canvas).catch((error) => {
    if (new OffscreenCanvas(1, 1).getContext("webgl2") === null) return null;
    throw error;
  });
  if (engine === null) result = { skipped: "no WebGL2 in the worker" };
  else if (engine.backend !== "webgl2") result = { skipped: "the worker renderer is " + engine.backend };
  else {
    engine.loadProject(project);
    engine.uploadRgbaImage("image-source", 64, 48, new Uint8Array(64 * 48 * 4).fill(255));
    const before = outcome(() => engine.renderAt(0n));
    const compiled = await engine.compileEffect(JSON.stringify({ id: "test.lost", version: 1, kind: "effect", params: [],
      wgslBody: "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }" }));
    canvas.getContext("webgl2").getExtension("WEBGL_lose_context").loseContext();
    // Synchronously after the loss: the context-lost event has not been dispatched yet.
    const lostFlag = engine.deviceLost;
    const upload = outcome(() => engine.uploadRgbaImage("image-source", 96, 72, new Uint8Array(96 * 72 * 4).fill(128)));
    const register = outcome(() => engine.registerCompiledEffect(compiled));
    const compile = outcome(() => engine.compileEffect(JSON.stringify({ id: "test.other", version: 1, kind: "effect", params: [],
      wgslBody: "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src.bgra; }" })));
    const render = outcome(() => engine.renderAt(24000n));
    const resize = outcome(() => engine.resizeSurface(96, 72));
    const exported = outcome(() => engine.beginExportAt(0n, "h264"));
    result = { before, lostFlag, upload, register, compile, render, resize, exported, deviceLost: engine.deviceLost };
  }
} catch (error) {
  result = { thrown: { name: error?.name ?? null, code: error?.code ?? null, message: String(error?.message ?? error) } };
}
self.postMessage({ type: "test-result", result });
\`;
const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })), { type: "module" });
const workerErrors = [];
const result = await new Promise((resolve) => {
  worker.addEventListener("message", (event) => {
    if (event.data?.type === "test-result") resolve(event.data.result);
  });
  worker.addEventListener("error", (event) => {
    workerErrors.push(String(event.message));
    resolve({ thrown: { message: String(event.message) } });
  });
});
worker.terminate();
if (result.skipped) skip("webgl2", result.skipped);
const refused = (entry) => entry?.code === "GPU_DEVICE_LOST" && entry.fatal === true;
const calls = ["upload", "register", "compile", "render", "resize", "exported"];
report({
  ok: result.before?.ok === true && calls.every((name) => refused(result[name])) && result.deviceLost === true
    && workerErrors.length === 0,
  ...result, workerErrors,
});
`;
}

// A browser exception at the binding's frame import (WebGL2) or readback copy-out comes back as a
// coded error, and the renderer keeps working after it.
export function bindingBrowserExceptions() {
  return `
Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const project = await fetch("/tests/cases/host-parity-project.json").then((response) => response.text());
const describe = (error) => ({ name: error?.name ?? null, code: error?.code ?? null, failure: error?.failure?.code ?? null,
  stage: error?.failure?.stage ?? null, message: String(error?.message ?? error) });
const attempt = async (work) => {
  try {
    await work();
    return { ok: true };
  } catch (error) {
    return describe(error);
  }
};
const frame = (value, width = 64, height = 48) => new VideoFrame(new Uint8Array(width * height * 4).fill(value),
  { format: "RGBA", codedWidth: width, codedHeight: height, timestamp: 0 });
const throwOnce = (target, name, error) => {
  const original = target[name];
  target[name] = function () {
    target[name] = original;
    throw error;
  };
  return () => (target[name] = original);
};
const exportOnce = async (engine) => {
  const ticket = engine.beginExportAt(0n, "h264");
  if (ticket.kind !== "rendered") throw new Error("the frame waits: " + ticket.kind);
  await ticket.readback;
};
const results = {};
const gpu = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
if (gpu.backend !== "webgl2") skip("webgl2", "the GPU renderer is " + gpu.backend);
gpu.loadProject(project);
results.firstUpload = await attempt(() => gpu.uploadVideoFrame("image-source", 0n, frame(200)));
let restore = throwOnce(OffscreenCanvasRenderingContext2D.prototype, "drawImage", new TypeError("injected drawImage failure"));
results.importThrows = await attempt(() => gpu.uploadVideoFrame("image-source", 0n, frame(100)));
restore();
results.importAfter = await attempt(() => gpu.uploadVideoFrame("image-source", 0n, frame(150)));
results.renderAfter = await attempt(() => gpu.renderAt(0n));
restore = throwOnce(Uint8Array.prototype, "slice", new RangeError("injected copy-out failure"));
results.copyOutThrows = await Promise.race([
  attempt(() => exportOnce(gpu)),
  new Promise((resolve) => setTimeout(() => resolve({ unsettled: true }), 10000)),
]);
restore();
results.exportAfter = await attempt(() => exportOnce(gpu));
gpu.free();
const cpu = WebEffectRegistry.createCpu(new OffscreenCanvas(64, 48));
cpu.loadProject(project);
cpu.uploadRgbaImage("image-source", 64, 48, new Uint8Array(64 * 48 * 4).fill(255));
restore = throwOnce(Uint8Array.prototype, "slice", new RangeError("injected copy-out failure"));
results.cpuCopyOutThrows = await attempt(() => exportOnce(cpu));
restore();
results.cpuExportAfter = await attempt(() => exportOnce(cpu));
cpu.free();
const coded = (entry, code) => entry?.code === code;
report({
  ok: results.firstUpload.ok && coded(results.importThrows, "INVALID_INPUT") && results.importAfter.ok && results.renderAfter.ok
    && results.copyOutThrows.failure === "OUT_OF_MEMORY" && results.copyOutThrows.stage === "copy-out" && results.exportAfter.ok
    && results.cpuCopyOutThrows.failure === "OUT_OF_MEMORY" && results.cpuExportAfter.ok,
  ...results,
});
`;
}

export function nativeRasterPlacement() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const [WIDTH, HEIGHT] = [64, 48];
const span = { start: 0, end: 120000 };
const project = JSON.stringify({
  schema_version: 1, id: "placed", name: "Placed",
  settings: { width: WIDTH, height: HEIGHT, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "image" }, { id: "under", locator: "fixture://under", kind: "image" }],
  timeline: { tracks: ["under", "s"].map((id) => ({ id: "track-" + id, name: id, kind: "video",
    clips: [{ id: "clip-" + id, source_id: id, timeline_range: span, source_range: span }] })) },
});
const picture = (width, height) => {
  const pixels = new Uint8Array(width * height * 4);
  for (let index = 0; index < width * height; index += 1) {
    const alpha = 55 + (index * 53) % 201;
    pixels.set([index * 7 % (alpha + 1), index * 31 % (alpha + 1), index * 101 % (alpha + 1), alpha], index * 4);
  }
  return pixels;
};
const laidOut = (width, height, pixels) => {
  const canvas = new Uint8Array(WIDTH * HEIGHT * 4);
  const [left, top] = [Math.round((WIDTH - width) / 2), Math.round((HEIGHT - height) / 2)];
  for (let y = Math.max(0, -top); y < Math.min(height, HEIGHT - top); y += 1)
    for (let x = Math.max(0, -left); x < Math.min(width, WIDTH - left); x += 1)
      canvas.set(pixels.subarray((y * width + x) * 4, (y * width + x) * 4 + 4), ((y + top) * WIDTH + x + left) * 4);
  return canvas;
};
const sizes = [[20, 10], [21, 11], [WIDTH, HEIGHT], [100, 80], [101, 81], [100, 10], [9, 81], [WIDTH, 11], [1, 1]];
/** @type {Record<string, any>} */
const seen = {};
for (const renderer of ["gpu", "cpu"]) {
  const engine = renderer === "gpu" ? await gpuEngine(WebEffectRegistry) : await WebEffectRegistry.createCpu(new OffscreenCanvas(WIDTH, HEIGHT));
  engine.loadProject(project);
  engine.uploadRgbaImage("under", WIDTH, HEIGHT, new Uint8Array(WIDTH * HEIGHT * 4).map((_, index) => [40, 160, 220, 255][index % 4]));
  const drawn = async () => {
    const ticket = engine.beginExportAt(0n, "h264");
    const rendered = ticket.kind === "rendered" ? await ticket.readback : ticket;
    if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + rendered.kind);
    return new Uint8Array(rendered.pixels);
  };
  const differing = (left, right) => left.reduce((count, value, index) => count + (value === right[index] ? 0 : 1), 0);
  const rows = [];
  for (const [width, height] of sizes) {
    const pixels = picture(width, height);
    engine.uploadRgbaImage("s", WIDTH, HEIGHT, laidOut(width, height, pixels));
    const expected = await drawn();
    engine.uploadRgbaImage("s", WIDTH, HEIGHT, new Uint8Array(WIDTH * HEIGHT * 4).fill(255));
    await drawn();
    engine.uploadPlacedRgba("s", undefined, width, height, pixels, WIDTH, HEIGHT);
    const placed = differing(expected, await drawn());
    engine.uploadPresentedRgbaImage("s", width, height, pixels, true, WIDTH, HEIGHT);
    rows.push({ size: width + "x" + height, bytes: expected.length, placed, contained: differing(expected, await drawn()) });
  }
  let refused = null;
  try { engine.uploadPlacedRgba("s", undefined, 4, 4, new Uint8Array(60), WIDTH, HEIGHT); } catch (error) { refused = error.code; }
  seen[renderer] = { rows, refused };
  engine.free();
}
report({
  ok: Object.values(seen).every(({ rows, refused }) => refused === "INVALID_INPUT"
    && rows.every(({ size, placed, contained }) => placed === 0 && (size === WIDTH + "x" + HEIGHT || contained > 0))),
  seen,
});
`;
}

export function firstEffectFrame() {
  return `
if (!navigator.gpu) skip("webgpu", "this browser offers no WebGPU");
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const catalog = await (await fetch("/schema/effects.v1.json")).json();
const W = 1920, H = 1080, F = 4000, LONG = 12, LAP = 8;
const picture = (seed) => { const p = new Uint8Array(W * H * 4); for (let i = 0, y = 0; y < H; y++) for (let x = 0; x < W; x++, i += 4) { p[i] = (x * seed + y) & 255; p[i + 1] = (x ^ y) & 255; p[i + 2] = (y * seed) & 255; p[i + 3] = 255; } return p; };
const constant = (value) => ({ mode: "constant", value });
const moving = (from, to) => ({ opacity: { mode: "keyframes", keyframes: [{ time: from * F, value: 0.6, interpolation: { type: "linear" } }, { time: to * F, value: 1, interpolation: { type: "linear" } }] } });
const settings = { width: W, height: H, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 };
const sources = ["a", "b"].map((id) => ({ id, locator: "fixture://" + id, kind: "image" }));
const effects = catalog.effects.filter((e) => e.resources.length === 0 && e.inputs.length === 0);
const effectProject = { schema_version: 1, id: "e", name: "e", settings, sources,
  compositions: effects.map((e, i) => ({ id: "k" + i, nodes: [{ id: "clip", op: { type: "clip" } }, { id: "fx", op: { type: "effect", input: "clip", effect: { id: e.id, version: e.version } } }], output: "fx" })),
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: effects.map((e, i) => ({ id: "c" + i, source_id: "a", composition: { id: "k" + i }, visual: moving(i * LONG, (i + 1) * LONG),
    timeline_range: { start: i * LONG * F, end: (i + 1) * LONG * F }, source_range: { start: 0, end: LONG * F } })) }] } };
const cuts = catalog.transitions.filter((e) => e.resources.length === 0 && e.inputs.length === 0);
const step = LONG + LAP;
const cutProject = { schema_version: 1, id: "t", name: "t", settings, sources,
  timeline: { tracks: [{ id: "v", name: "V", kind: "video",
    clips: Array.from({ length: cuts.length + 1 }, (_, i) => ({ id: "c" + i, source_id: i % 2 ? "b" : "a", timeline_range: { start: i * step * F, end: (i * step + step + LAP) * F }, source_range: { start: 0, end: (step + LAP) * F } })),
    transitions: cuts.map((e, i) => ({ from_clip: "c" + i, to_clip: "c" + (i + 1), timeline_range: { start: (i + 1) * step * F, end: ((i + 1) * step + LAP) * F }, easing: { type: "linear" }, effect: { id: e.id, version: e.version } })) }] } };
const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const pass = async (project, items, at, prepared) => {
  const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(W, H));
  engine.loadProject(JSON.stringify(project));
  for (const [i, id] of ["a", "b"].entries()) engine.uploadRgbaImage(id, W, H, picture(2 + i));
  const draw = async (frame) => { const from = performance.now(); const played = JSON.parse(engine.renderAt(BigInt(frame * F))); const called = performance.now(); await engine.submittedWorkDone(); const done = performance.now();
    if (played.missingSources?.length || played.presentedTimeTicks === null) throw new Error("not drawn at frame " + frame + ": " + JSON.stringify(played)); return { call: called - from, all: done - from }; };
  if (prepared) while (await engine.prepareNextEffect());
  if (project === cutProject) for (let f = 0; f < 6; f++) await draw(f);
  const rows = [];
  for (const [i, item] of items.entries()) {
    const first = await draw(at(i)); const later = []; for (let f = 1; f < 6; f++) later.push((await draw(at(i) + f)).all);
    rows.push({ id: item.id.replace("alpha2.", ""), first: first.all, call: first.call, later: middle(later) });
  }
  const adapter = JSON.parse(engine.diagnostics()).adapter; engine.free();
  return { rows, adapter };
};
const out = {};
for (const round of ["cold", "again", "prepared"]) for (const [name, project, items, at] of [["effects", effectProject, effects, (i) => i * LONG + 1], ["transitions", cutProject, cuts, (i) => (i + 1) * step + 1]]) {
  const { rows, adapter } = await pass(project, items, at, round === "prepared"); out.adapter = adapter;
  const extra = rows.map((r) => r.first - r.later).sort((a, b) => a - b), q = (p) => +extra[Math.min(extra.length - 1, Math.floor(p * extra.length))].toFixed(1);
  out[name + "-" + round] = { count: rows.length, extraMedian: q(0.5), extra90: q(0.9), extraWorst: q(1), over33: extra.filter((x) => x > 33.4).length, over100: extra.filter((x) => x > 100).length, laterMedian: +middle(rows.map((r) => r.later)).toFixed(1),
    worst: rows.sort((a, b) => b.first - b.later - (a.first - a.later)).slice(0, 8).map((r) => r.id + " " + r.first.toFixed(0) + "/" + r.later.toFixed(0)) };
}
report({ ok: true, ...out });
`;
}
