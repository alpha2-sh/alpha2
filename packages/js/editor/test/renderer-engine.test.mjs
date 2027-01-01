import test from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";

register("./support/registry-hook.mjs", import.meta.url);
globalThis.VideoFrame ??= class VideoFrame {};
globalThis.OffscreenCanvas ??= class OffscreenCanvas {
  constructor(width, height) {
    Object.assign(this, { width, height });
  }
};

const { Engine } = await import("../dist/browser/runtime/engine.js");

async function started(width, height, library = new Map()) {
  const engine = new Engine(
    new globalThis.OffscreenCanvas(width, height),
    { release: async () => {} },
    { get: (id) => library.get(id) ?? null },
  );
  await engine.start();
  return { engine, registry: globalThis.fakeRegistry.registries.at(-1) };
}

test("the preview's result cache is sized again when the canvas is", async () => {
  const { engine, registry } = await started(1920, 1080);
  const sixFrames = (width, height) => 6 * width * height * 8;
  assert.deepEqual(registry.budgets, [sixFrames(1920, 1080)]);
  engine.resize(3840, 2160);
  assert.equal(registry.budgets.at(-1), sixFrames(3840, 2160));
  engine.resize(1280, 720);
  assert.equal(registry.budgets.at(-1), sixFrames(1280, 720));
  const count = registry.budgets.length;
  engine.resize(1280, 720);
  assert.equal(registry.budgets.length, count);
});

test("a renderer that lost its device takes a new canvas size and leaves recovery to the next render", async () => {
  const { engine, registry } = await started(640, 360);
  registry.resizeSurface = () => {
    throw Object.assign(new Error("the GPU device was lost"), {
      code: "GPU_DEVICE_LOST",
      fatal: true,
    });
  };
  engine.resize(1280, 720);
  assert.deepEqual([engine.canvas.width, engine.canvas.height], [1280, 720]);
  registry.resizeSurface = () => {
    throw Object.assign(new Error("texture too large"), {
      code: "INVALID_INPUT",
    });
  };
  assert.throws(() => engine.resize(99_999, 720), { code: "INVALID_INPUT" });
});

test("a renderer moved to the cpu tells the reason it was given, any other its own", async (t) => {
  const { registry } = await started(64, 36);
  const Registry = registry.constructor;
  Registry.createCpu = (canvas) => new Registry(canvas);
  t.after(() => delete Registry.createCpu);
  const reason = async (options) => {
    const engine = new Engine(
      new globalThis.OffscreenCanvas(64, 36),
      {},
      { get: () => null },
      {},
      options,
    );
    await engine.start();
    return engine.rendererChoice.rendererReason;
  };
  const cpuReason = "the GPU was lost: it hung";
  assert.equal(await reason({ renderer: "cpu", cpuReason }), cpuReason);
  assert.match(await reason({ renderer: "cpu" }), /was asked for/);
  assert.equal(await reason({ renderer: "gpu", cpuReason }), null);
});

const withLuts = (resources, drawn) => ({
  settings: { width: 64, height: 36 },
  sources: [],
  effect_resources: resources.map((id) => ({
    id,
    kind: "lut3d",
    locator: `${id}.cube`,
  })),
  timeline: {
    tracks: [
      {
        id: "t",
        clips: [],
        transitions: drawn.map((id) => ({
          effect: { id: "alpha2.effect.lut-3d", resources: { lut: id } },
        })),
      },
    ],
  },
});
const lut = (id, text = `LUT ${id}`) => [
  id,
  { id, kind: "lut3d", name: `${id}.cube`, text },
];

test("a LUT nothing drawn uses is neither required nor registered, and one drawn but missing names itself", async () => {
  const { engine, registry } = await started(64, 36, new Map([lut("used")]));
  engine.loadProject(withLuts(["used", "spare"], ["used"]));
  assert.deepEqual(
    registry.calls.filter(([call]) => call === "registerLut3d"),
    [["registerLut3d", "used"]],
  );
  assert.throws(
    () => engine.loadProject(withLuts(["used", "spare"], ["used", "spare"])),
    (error) =>
      error.name === "EditorError" &&
      error.code === "missing_asset" &&
      error.entityId === "spare",
  );
});

test("a LUT the engine cannot parse fails the load naming it, and what was registered stays known", async () => {
  globalThis.fakeRegistry.refuseLut = (_id, text) =>
    text.includes("1D")
      ? "one-dimensional .cube tables are not supported"
      : undefined;
  try {
    const library = new Map([
      lut("a"),
      lut("curve", "LUT_1D_SIZE 1D"),
      lut("b"),
    ]);
    const { engine, registry } = await started(64, 36, library);
    const registered = () =>
      registry.calls
        .filter(([call]) => call === "registerLut3d")
        .map(([, id]) => id);
    assert.throws(
      () =>
        engine.loadProject(withLuts(["a", "curve", "b"], ["a", "curve", "b"])),
      (error) =>
        error.code === "invalid_effect_resource" &&
        error.entityId === "curve" &&
        /curve\.cube is not a 3D LUT the engine reads: one-dimensional/.test(
          error.message,
        ),
    );
    assert.deepEqual(registered(), ["a"]);
    engine.loadProject(withLuts(["a", "b"], ["a", "b"]));
    assert.deepEqual(registered(), ["a", "b"]);
    engine.loadProject(withLuts(["a", "b"], ["b"]));
    assert.ok(
      registry.calls.some(
        ([call, id]) => call === "unregisterEffectResource" && id === "a",
      ),
    );
  } finally {
    globalThis.fakeRegistry.refuseLut = () => undefined;
  }
});

const effect = (id, version = 1) => ({ id, version, kind: "effect" });

test("runtime effects register all or none, and one held already is not compiled again", async () => {
  globalThis.fakeRegistry.refuseEffect = (definition) =>
    definition.id === "broken" ? "shader error: unknown identifier" : undefined;
  try {
    const { engine, registry } = await started(64, 36);
    await assert.rejects(
      engine.registerEffects([
        effect("blur"),
        effect("broken"),
        effect("glow"),
      ]),
      (error) =>
        error.name === "EditorError" &&
        error.code === "invalid_effect" &&
        error.entityId === "broken@1" &&
        /broken@1 is not one the engine runs: shader error/.test(error.message),
    );
    assert.deepEqual([...registry.effects], []);
    assert.deepEqual(
      registry.compiled.filter((c) => c.key !== "broken@1").map((c) => c.freed),
      [true, true],
      "what compiled is freed",
    );
    await engine.registerEffects([effect("blur"), effect("glow")]);
    assert.deepEqual([...registry.effects], ["blur@1", "glow@1"]);
    const compiles = registry.compiled.length;
    await engine.registerEffects([effect("blur"), effect("blur", 2)]);
    assert.equal(registry.compiled.length, compiles + 1, "blur@1 is held");
    assert.deepEqual([...registry.effects], ["blur@1", "glow@1", "blur@2"]);
  } finally {
    globalThis.fakeRegistry.refuseEffect = () => undefined;
  }
});

test("a runtime effect refused before compiling, or by a full registry, leaves none of its call registered", async () => {
  globalThis.fakeRegistry.refuseEffect = (definition) =>
    definition.id === "malformed" ? "before" : undefined;
  try {
    const { engine, registry } = await started(64, 36);
    await assert.rejects(
      engine.registerEffects([effect("blur"), effect("malformed")], "export"),
      (error) =>
        error.code === "invalid_effect" &&
        error.operation === "export" &&
        error.entityId === "malformed@1",
    );
    registry.effectLimit = 2;
    await assert.rejects(
      engine.registerEffects([effect("a"), effect("b"), effect("c")]),
      (error) => error.code === "invalid_effect" && error.entityId === "c@1",
    );
    assert.deepEqual([...registry.effects], [], "a and b are taken back");
    registry.effectLimit = undefined;
    await engine.registerEffects([effect("a"), effect("b")]);
    assert.deepEqual([...registry.effects], ["a@1", "b@1"]);
  } finally {
    globalThis.fakeRegistry.refuseEffect = () => undefined;
  }
});

function sdrFrame() {
  const frame = {
    format: "I420",
    codedWidth: 4,
    codedHeight: 2,
    displayWidth: 4,
    displayHeight: 2,
    timestamp: 0,
    duration: 40_000,
    visibleRect: { x: 0, y: 0, width: 4, height: 2 },
    colorSpace: {
      primaries: "bt709",
      transfer: "bt709",
      matrix: "bt709",
      fullRange: false,
    },
    closed: false,
    allocationSize: () => 12,
    async copyTo() {
      return [
        { offset: 0, stride: 4 },
        { offset: 8, stride: 2 },
        { offset: 10, stride: 2 },
      ];
    },
    close() {
      frame.closed = true;
    },
  };
  return frame;
}

test("the renderer leaves SDR frames to the browser when told to", async () => {
  const uploads = async (options) => {
    const frame = sdrFrame();
    const sources = {
      release: async () => {},
      pixelsFor: async () => ({
        kind: "video-frame",
        frame,
        chromaSiting: "left",
      }),
    };
    const engine = new Engine(
      new globalThis.OffscreenCanvas(4, 2),
      sources,
      { get: () => null },
      {},
      options,
    );
    await engine.start();
    const registry = globalThis.fakeRegistry.registries.at(-1);
    registry.needs = [{ clipId: "a", sourceId: "v", mediaTimeTicks: "0" }];
    await engine.supply(0, {
      context: {
        width: 4,
        height: 2,
        liveSourceIds: new Set(["v"]),
        getLayer: () => ({ id: "v", kind: "video" }),
      },
    });
    return registry.calls
      .filter(([call]) => call.startsWith("upload"))
      .map(([call]) => call);
  };
  assert.deepEqual(await uploads({ videoConversion: "browser" }), [
    "uploadPresentedVideoFrame",
  ]);
  assert.deepEqual(await uploads(), ["uploadYuvFrame"]);
  assert.deepEqual(await uploads({ videoConversion: "engine" }), [
    "uploadYuvFrame",
  ]);
});

test("frames played forward prepare the clips that start within a second, once each until a seek", async () => {
  const prepared = [];
  const sources = {
    release: async () => {},
    prepare: async (_layer, seconds, { consumerId, sourceId }) => {
      prepared.push([consumerId, sourceId, seconds]);
    },
  };
  const engine = new Engine(new globalThis.OffscreenCanvas(4, 2), sources, {
    get: () => null,
  });
  await engine.start();
  const registry = globalThis.fakeRegistry.registries.at(-1);
  registry.renderAt = () => JSON.stringify({ missingSources: [] });
  registry.frameNeeds = (ticks) => {
    const needs = [
      { clipId: "next", from: 180_000n, sourceId: "v" },
      { clipId: "sound", from: 180_000n, sourceId: "gone" },
    ];
    return JSON.stringify(
      needs
        .filter(({ from }) => ticks >= from)
        .map(({ clipId, sourceId, from }) => ({
          clipId,
          sourceId,
          mediaTimeTicks: String(ticks - from + 60_000n),
        })),
    );
  };
  const context = {
    width: 4,
    height: 2,
    liveSourceIds: new Set(["v", "gone"]),
    getLayer: (id) => (id === "v" ? { id, kind: "audio" } : null),
  };
  const render = (seconds) => engine.render(seconds, { context });
  await render(1);
  await render(1);
  assert.deepEqual(prepared, [], "a still preview prepares nothing");
  for (let frame = 1; frame < 15; frame += 1) await render(1 + frame / 30);
  assert.deepEqual(prepared, [["next", "v", 0.5]]);
  await render(0);
  await render(1);
  assert.equal(prepared.length, 1);
  await render(1 + 1 / 30);
  assert.equal(prepared.length, 2, "a seek back prepares the clip again");
  engine.free();
});

test("a sought frame superseded after its keyframe stops decoding and is not rendered", async () => {
  const reads = [];
  const sources = {
    release: async () => {},
    pixelsFor: (_layer, _seconds, options) =>
      new Promise((resolve, reject) => {
        reads.push({ ...options, resolve });
        options.signal?.addEventListener("abort", () =>
          reject(options.signal.reason),
        );
      }),
  };
  const engine = new Engine(new globalThis.OffscreenCanvas(4, 2), sources, {
    get: () => null,
  });
  await engine.start();
  const registry = globalThis.fakeRegistry.registries.at(-1);
  registry.needs = [{ clipId: "a", sourceId: "v", mediaTimeTicks: "0" }];
  registry.renderAt = () => JSON.stringify({ missingSources: [] });
  registry.uploadRgbaFrame = () => ({ generation: 1n, retainedBytes: 32 });
  registry.releaseFrameGeneration = () => {};
  const context = {
    width: 4,
    height: 2,
    liveSourceIds: new Set(["v"]),
    getLayer: (id) => ({ id, kind: "video" }),
  };
  const render = (options) =>
    engine.render(0, { context, generation: engine.generation, ...options });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  let shown = 0;
  const superseded = render({ onProvisional: () => (shown += 1) });
  await settle();
  reads[0].onNearest({
    kind: "rgba-frame",
    pixels: new Uint8Array(32),
    physicalTimeMicroseconds: 0,
    sourceWidth: 4,
    sourceHeight: 2,
  });
  await settle();
  assert.equal(shown, 1);
  engine.invalidate();
  assert.deepEqual(await superseded, { rendered: false, unchanged: false });

  const played = render();
  await settle();
  assert.equal(reads[1].onNearest, undefined);
  reads[1].resolve({
    kind: "rgba-frame",
    pixels: new Uint8Array(32),
    physicalTimeMicroseconds: 0,
    sourceWidth: 4,
    sourceHeight: 2,
  });
  assert.equal((await played).rendered, true);
  engine.free();
});

test("only the end of the renderer gives up a read, and a frame that comes after it is closed", async () => {
  const reads = [];
  const sources = {
    release: async () => {},
    pixelsFor: (_layer, _seconds, { signal }) =>
      new Promise((resolve) => reads.push({ signal, resolve })),
  };
  const engine = new Engine(new globalThis.OffscreenCanvas(4, 2), sources, {
    get: () => null,
  });
  await engine.start();
  const registry = globalThis.fakeRegistry.registries.at(-1);
  registry.needs = [{ clipId: "a", sourceId: "v", mediaTimeTicks: "0" }];
  const context = {
    width: 4,
    height: 2,
    liveSourceIds: new Set(["v"]),
    getLayer: (id) => ({ id, kind: "video" }),
  };
  const render = () =>
    engine.render(0, { context, generation: engine.generation });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  const waiting = render();
  await settle();
  engine.invalidate();
  const next = render();
  await settle();
  assert.equal(reads.length, 1);
  assert.equal(reads[0].signal.aborted, false);
  await engine.dispose();
  const nothing = { rendered: false, unchanged: false };
  assert.deepEqual(await Promise.all([waiting, next]), [nothing, nothing]);
  assert.equal(reads[0].signal.aborted, true);
  const closed = [];
  const frame = (name) => ({ close: () => closed.push(name) });
  reads[0].resolve({
    kind: "video-frame",
    frame: frame("shown"),
    following: { frame: frame("following") },
  });
  await settle();
  assert.deepEqual(closed, ["shown", "following"]);
});
