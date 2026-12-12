export function shiftedClipRead() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
const { FrameSupply } = await import("/packages/js/alpha2/dist/frame-supply.js");
await init();
const width = 64, height = 16;
const cw = width / 2, ch = height / 2;
const layout = [{ offset: 0, stride: width }, { offset: width * height, stride: cw }, { offset: width * height + cw * ch, stride: cw }];
/** @type {VideoColorSpaceInit} */
const colorSpace = { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false };
const lumaOf = (ticks) => 60 + 40 * Math.round(ticks / 4000);
const project = (output) => JSON.stringify({
  schema_version: 1, id: "shifted", name: "Shifted",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  compositions: [{ id: "look", output, nodes: [
    { id: "clip", op: { type: "clip" } },
    { id: "earlier", op: { type: "time_offset", input: "clip", offset: -4000 } },
    { id: "both", op: { type: "merge", layers: [{ input: "earlier" },
      { input: "clip", opacity: { mode: "constant", value: 0.5 } }] } },
  ] }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
    composition: { id: "look" },
  }] }] },
});
const drawn = async (output, timeTicks) => {
  const canvas = document.createElement("canvas");
  canvas.width = width; canvas.height = height;
  document.body.append(canvas);
  const engine = await WebEffectRegistry.createForHtmlCanvas(canvas);
  engine.loadProject(project(output));
  const needs = JSON.parse(engine.frameNeeds(timeTicks)).map((need) => [need.readerId ?? null, need.mediaTimeTicks]);
  const asked = [];
  const rendered = await duringVideoImport(async () => {
    await new FrameSupply(engine).supply(timeTicks, {
      width, height,
      liveSourceIds: new Set(["s"]),
      getLayer: () => ({ id: "s", kind: "video" }),
      pixelsFor: async (_layer, seconds, options) => {
        const ticks = Math.round(seconds * 120000);
        asked.push([options.consumerId, ticks]);
        const planes = new Uint8Array(width * height + 2 * cw * ch).fill(128);
        planes.fill(lumaOf(ticks), 0, width * height);
        return {
          kind: "video-frame",
          frame: new VideoFrame(planes, { format: "I420", codedWidth: width, codedHeight: height,
            timestamp: Math.round(seconds * 1e6), layout, colorSpace }),
          chromaSiting: "left",
        };
      },
      isCurrent: () => true,
    });
    const ticket = engine.beginExportAt(timeTicks, "h264");
    return ticket.kind === "rendered" ? await ticket.readback : ticket;
  });
  if (rendered.kind !== "rendered") throw new Error("the frame did not render: " + JSON.stringify(rendered));
  const luma = rendered.pixels[rendered.layout[0].offset + 8 * rendered.layout[0].stride + 32];
  engine.free();
  return { needs, asked, luma };
};
const shifted = await drawn("earlier", 8000n);
const both = await drawn("both", 8000n);
const before = await drawn("earlier", 0n);
const consumers = new Set(both.asked.map(([consumer]) => consumer));
report({
  ok: JSON.stringify(shifted.needs) === JSON.stringify([["earlier/clip", "4000"]])
    && shifted.asked.length === 1 && shifted.asked[0][1] === 4000
    && Math.abs(shifted.luma - lumaOf(4000)) <= 2
    && JSON.stringify(both.needs) === JSON.stringify([[null, "8000"], ["earlier/clip", "4000"]])
    && consumers.size === 2
    && both.luma > lumaOf(4000) + 4 && both.luma < lumaOf(8000) - 4
    && before.needs.length === 0 && before.asked.length === 0 && before.luma === 16,
  shifted, both, before,
});
`;
}
