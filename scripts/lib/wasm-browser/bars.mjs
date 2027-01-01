export const BARS = `
const T = 120000;
const FPS = 30;
const STEP = T / FPS;
const GRAY = [0, 36, 73, 109, 146, 182, 219, 255];
const BARS = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [0, 255, 255], [255, 0, 255], [255, 255, 0], [200, 120, 40], [40, 120, 200]];
const NATIVE_HLG_BARS = [[195, 38, 63], [1, 184, 51], [53, 67, 168], [184, 180, 47], [0, 184, 178], [196, 36, 168], [219, 116, 90], [57, 135, 204]];
const mediaFile = async (name) => {
  const response = await fetch("/tests/corpus/" + name);
  if (!response.ok) throw new Error(name + " answered " + response.status);
  return response.blob();
};
const refused = (error) => ["DECODE_UNAVAILABLE", "PLANAR_DECODE_UNAVAILABLE", "unsupported_media"]
  .some((code) => [error?.code, error?.cause?.code].includes(code));
const worst = (got, expected) => Math.max(...got.flat().map((value, index) => Math.abs(value - expected.flat()[index])));
const settings = (width, height) => ({
  width, height, frame_rate: { num: FPS, den: 1 }, sample_rate: 48000,
  color: { hdr: "tone_map", hdr_peak_nits: 1000 },
});
const pixelsOf = (source, width, height) => {
  const copy = new OffscreenCanvas(width, height).getContext("2d");
  copy.drawImage(source, 0, 0, width, height);
  const { data } = copy.getImageData(0, 0, width, height);
  return (x, y) => Array.from(data.subarray((y * width + x) * 4, (y * width + x) * 4 + 3));
};
const judgeRoutes = async (rows) => {
  const found = {};
  const wrong = [];
  const refusals = [];
  let compared = 0;
  /** @type {{ skipped: string, capability: string } | null} */
  let missing = null;
  for (const [name, optional, limit, routes] of rows)
    for (const [route, draw] of Object.entries(routes)) {
      const key = name + " " + route;
      try {
        for (const [part, { got, expected }] of Object.entries(await draw())) {
          const off = worst(got, expected);
          found[key + " " + part] = { got, off };
          compared += 1;
          if (off > limit) wrong.push(key + " " + part + " off by " + off + ", over " + limit);
        }
      } catch (error) {
        const lacks = optional && refused(error) ? null : await missingCapability(error);
        missing ??= lacks;
        if (lacks !== null || (optional && refused(error))) refusals.push(key + ": " + error.message);
        else wrong.push(key + ": " + described(error));
      }
    }
  if (missing !== null && wrong.length === 0) skip(missing.capability, missing.skipped);
  return { ok: compared > 0 && wrong.length === 0, compared, wrong, refusals, found };
};
`;

export const DRAW_HOST = `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const { MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const { createWasmRenderWorkerHost } = await import("/packages/js/alpha2/dist/worker.js");
const { DecoderRefillCoordinator } = await import("/packages/js/alpha2/dist/media.js");
const { Alpha2Exporter, exportToSink } = await import("/packages/js/alpha2/dist/exporter.js");
const FACTORY = /** @type {any} */ (WebEffectRegistry);
const rgbOf = async (frame) => {
  if (frame.format !== "I420") throw new Error("the export gave " + frame.format);
  const bytes = new Uint8Array(frame.allocationSize());
  const planes = await frame.copyTo(bytes);
  const at = (plane, x, row) => bytes[planes[plane].offset + row * planes[plane].stride + x];
  return (x, row) => {
    const luma = (at(0, x, row) - 16) / 219;
    const blue = (at(1, x >> 1, row >> 1) - 128) / 224;
    const red = (at(2, x >> 1, row >> 1) - 128) / 224;
    return [luma + 1.5748 * red, luma - 0.1873 * blue - 0.4681 * red, luma + 1.8556 * blue]
      .map((value) => Math.max(0, Math.min(255, Math.round(255 * value))));
  };
};
const drawFile = async (file, color, [width, height], renderer = /** @type {any} */ ("gpu")) => {
  const span = { start: 0, end: STEP };
  const project = JSON.stringify({
    schema_version: 1, id: "bars", name: "Bars", settings: settings(width, height),
    sources: [{ id: "s", locator: "fixture://s", kind: "video", ...(color ? { color_metadata: color } : {}) }],
    timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "s", timeline_range: span, source_range: span }] }] },
  });
  const host = await createWasmRenderWorkerHost(FACTORY, project, { renderer })(new OffscreenCanvas(width, height));
  const coordinator = new DecoderRefillCoordinator(
    (sourceId, { decode }) => MediabunnyVideoDecoder.open(sourceId, file, headers,
      decode === "software" ? { hardwareAcceleration: "prefer-software" } : {}),
    async (decoded) => host.uploadVideoFrame(decoded),
  );
  let drawn;
  try {
    const exporter = new Alpha2Exporter(
      { begin: async (ticks, outputTicks) => host.beginExport(ticks, "h264", outputTicks), isDeviceLost: () => host.isDeviceLost(), abort() {} },
      { num: BigInt(FPS), den: 1n }, 0n, BigInt(STEP),
    );
    await exportToSink(exporter, {
      async writeVideo({ frame }) {
        try { drawn = await rgbOf(frame); } finally { frame.close(); }
      },
      async finish() {},
      abort() {},
    }, async (waiting) => {
      for (const missing of waiting.missingFrames)
        await coordinator.refill({
          sourceId: missing.sourceId, mediaTimeTicks: missing.mediaTimeTicks, reason: "prefetch", generation: 0,
          consumerId: missing.clipId, ...(missing.decode === undefined ? {} : { decode: missing.decode }),
        });
    });
    return drawn;
  } finally {
    coordinator.close();
    host.dispose();
  }
};
`;

export const EDITOR_HOST = `
const { createEditor } = await import("/packages/js/editor/dist/index.js");
const { createBrowserBridge } = await import("/packages/js/editor/dist/browser/index.js");
/** @param {any} options */
const openEditor = async (blob, name, options) => {
  const { size: [width, height], frames, rate = { num: FPS, den: 1 }, simulated, renderer = "auto", clip = {} } = options;
  const step = (T * rate.den) / rate.num;
  const errors = [];
  const editor = createEditor();
  const bridge = createBrowserBridge({ editor, audio: false, previewScale: 1, renderer, onError: (error) => errors.push(described(error)),
    runtimeAssets: { wasmUrl: "/packages/js/alpha2/wasm/alpha2_wasm_bg.wasm",
      ...(simulated === undefined ? {} : { workerFactory: () => simulatedWorker(simulated) }) } });
  const type = { webm: "video/webm", mov: "video/quicktime", mp4: "video/mp4" }[name.split(".").pop()];
  const canvas = document.createElement("canvas");
  document.body.append(canvas);
  const close = async () => { await bridge.dispose(); canvas.remove(); };
  try {
    const { assetIds: [id] } = await bridge.importFiles([new File([blob], name, { type })]);
    const span = { start: 0, end: frames * step };
    const placed = editor.dispatch({ type: "transaction", commands: [
      { type: "project.update", patch: { settings: { ...editor.document.project.settings, width, height, frame_rate: rate } } },
      { type: "track.add", track: { id: "v", kind: "video", name: "V", clips: [
        { id: "c", source_id: id, timeline_range: span, source_range: span, ...clip }] } },
    ] });
    if (placed.ok === false) throw placed.error;
    await bridge.bindPreview(canvas);
    return { bridge, editor, canvas, errors, close, seek: (frame) => bridge.seek(frame * step) };
  } catch (error) {
    await close().catch(() => {});
    throw error;
  }
};
`;

export const EXTRACT_HOST = `
const { runExtractor } = await import("/packages/js/alpha2/dist/extract.js");
const extractFrame = async (file, color, [width, height]) => {
  /** @type {any} */
  let seen;
  await runExtractor({
    binding: await import("/packages/js/alpha2/wasm/alpha2_wasm.js"), media: { s: file },
    project: /** @type {any} */ ({ schema_version: 1, id: "bars", name: "Bars", settings: settings(width, height),
      sources: [{ id: "s", locator: "fixture://s", kind: "video", ...(color ? { color_metadata: color } : {}) }], timeline: { tracks: [] } }),
    request: { extractor: "alpha2.test.frame", version: 1,
      input: { from: "source", source_id: "s", range: { start: 0, end: STEP }, size: Math.max(width, height) }, outputs: { one: "frames" } },
  }, {
    describe: () => ({ id: "alpha2.test.frame", version: 1,
      input: { media: "video", from: ["source"], format: "rgba8", max_size: 960 }, params_schema: { type: "object" },
      outputs: [{ name: "one", kind: "scalars", channels: ["one"], interpolation: "hold" }] }),
    video(frame, out) {
      seen ??= { width: frame.width, height: frame.height, data: frame.data.slice() };
      out.sample("one", frame.time, [0]);
    },
  });
  if (seen.width !== width || seen.height !== height)
    throw new Error("the extracted frame is " + seen.width + "x" + seen.height);
  return (x, y) => Array.from(seen.data.subarray((y * width + x) * 4, (y * width + x) * 4 + 3));
};
`;

export const FRAME_COUNT = `
const numberShown = (picture) => {
  const at = pixelsOf(picture, 160, 96);
  const blocks = [0, 1, 2, 3, 4].map((block) => at(block * 32 + 16, 24)[1]);
  return blocks.reduce((sum, value, bit) => sum + (value > 128 ? 1 << bit : 0), 0);
};
`;
