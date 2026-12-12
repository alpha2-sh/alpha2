export function slowedMix(renderer) {
  return `
${renderer === "webgl2" ? 'Object.defineProperty(Navigator.prototype, "gpu", { get: () => undefined });' : ""}
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
const { FrameSupply } = await import("/packages/js/alpha2/dist/frame-supply.js");
await init();
const width = 64, height = 16;
const cw = width / 2, ch = height / 2;
const layout = [{ offset: 0, stride: width }, { offset: width * height, stride: cw }, { offset: width * height + cw * ch, stride: cw }];
/** @type {VideoColorSpaceInit} */
const colorSpace = { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false };
const SPACING = 6000;
const LUMA = [60, 100, 140];
const project = (interpolation) => JSON.stringify({
  schema_version: 1, id: "slowed", name: "Slowed",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000, blend_space: "srgb_encoded" },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 72000 }, source_range: { start: 0, end: 18000 },
    ...(interpolation === null ? {} : { frame_interpolation: interpolation }),
  }] }] },
});
const frameOf = (index) => {
  const planes = new Uint8Array(width * height + 2 * cw * ch).fill(128);
  planes.fill(LUMA[index], 0, width * height);
  return {
    kind: /** @type {const} */ ("video-frame"),
    frame: new VideoFrame(planes, { format: "I420", codedWidth: width, codedHeight: height,
      timestamp: index * 50000, layout, colorSpace }),
    chromaSiting: /** @type {const} */ ("left"),
  };
};
const drawn = async (interpolation, timeTicks) => {
  const canvas = document.createElement("canvas");
  canvas.width = width; canvas.height = height;
  document.body.append(canvas);
  const engine = ${renderer === "cpu" ? "WebEffectRegistry.createCpu(undefined)" : "await WebEffectRegistry.createForHtmlCanvas(canvas)"};
  const backend = JSON.parse(engine.diagnostics()).adapter?.backend ?? "cpu";
  engine.loadProject(project(interpolation));
  const needs = JSON.parse(engine.frameNeeds(timeTicks)).map((need) => [need.mediaTimeTicks, need.following ?? false]);
  const asked = [];
  const rendered = await duringVideoImport(async () => {
    await new FrameSupply(engine).supply(timeTicks, {
      width, height,
      liveSourceIds: new Set(["s"]),
      getLayer: () => ({ id: "s", kind: "video" }),
      pixelsFor: async (_layer, seconds, options) => {
        const index = Math.min(LUMA.length - 1, Math.floor(Math.round(seconds * 120000) / SPACING));
        asked.push([index, options.following ?? false]);
        if (options.following !== true) return frameOf(index);
        return { ...frameOf(index), following: index + 1 < LUMA.length ? frameOf(index + 1) : null };
      },
      isCurrent: () => true,
    });
    const ticket = engine.beginExportAt(timeTicks, "h264");
    return ticket.kind === "rendered" && ticket.readback ? await ticket.readback : ticket;
  });
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + JSON.stringify(rendered));
  const luma = rendered.pixels[rendered.layout[0].offset + 8 * rendered.layout[0].stride + 32];
  engine.free();
  canvas.remove();
  return { backend, needs, asked, luma };
};
const near = (value, wanted) => Math.abs(value - wanted) <= 2;
const held = await drawn(null, 8000n);
const third = await drawn("mix", 8000n);
const twoThirds = await drawn("mix", 16000n);
const onFrame = await drawn("mix", 24000n);
const last = await drawn("mix", 52000n);
${renderer === "webgl2" ? 'if (third.backend !== "Gl") skip("webgl2", "the engine runs on " + third.backend + ", not WebGL2");' : ""}
${renderer === "webgpu" ? 'if (third.backend !== "BrowserWebGpu") skip("webgpu", "the engine runs on " + third.backend + ", not WebGPU");' : ""}
report({
  ok: JSON.stringify(held.needs) === JSON.stringify([["2000", false]])
    && JSON.stringify(held.asked) === JSON.stringify([[0, false]])
    && near(held.luma, 60)
    && JSON.stringify(third.needs) === JSON.stringify([["2000", true]])
    && JSON.stringify(third.asked) === JSON.stringify([[0, true]])
    && near(third.luma, 60 + 40 / 3)
    && near(twoThirds.luma, 60 + 80 / 3)
    && near(onFrame.luma, 100)
    && JSON.stringify(last.asked) === JSON.stringify([[2, true]])
    && near(last.luma, 140),
  held, third, twoThirds, onFrame, last,
});
`;
}
