// Node cannot fetch the packaged provider module, so the test hands it over.
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(
  resolve(import.meta.dirname, "..", ".."),
  "alpha2",
  "wasm",
);
const packaged = existsSync(join(wasmDirectory, "alpha2_extensions_bg.wasm"));
// Skips without the packaged wasm (before `npm run build`); ALPHA2_REQUIRE=wasm fails instead.
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the extension wasm package is not built",
  );
const { SourcePixels } = skip
  ? {}
  : await import("../dist/browser/runtime/sources.js");

const svg = (color) =>
  new TextEncoder().encode(
    `<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="${color}"/></svg>`,
  );

function file(bytes, failures = 0) {
  let reads = 0;
  return {
    async arrayBuffer() {
      reads += 1;
      if (reads <= failures) throw new Error("the file could not be read");
      return bytes.slice().buffer;
    },
  };
}

test(
  "an extension source that failed to load opens on the next frame, and one the module restart left behind opens again",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    const pixels = new SourcePixels(null, {
      extensionWasmUrls: { core: new URL("file:///alpha2/missing.wasm") },
    });
    pixels.setOutputSize(8, 8);
    const red = {
      id: "red",
      provider: { format: "svg" },
      file: file(svg("#f00"), 1),
    };

    await assert.rejects(pixels.pixelsFor(red, 0));
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    await assert.rejects(pixels.pixelsFor(red, 0), /could not be read/);
    const frame = await pixels.pixelsFor(red, 0);
    assert.deepEqual([...frame.pixels.subarray(0, 4)], [255, 0, 0, 255]);

    const blue = {
      id: "blue",
      provider: { format: "svg" },
      file: file(svg("#00f")),
    };
    await pixels.pixelsFor(blue, 0);
    pixels.setOutputSize(16, 16);
    // The next registry call reads past the instance's memory while holding the registry borrowed,
    // as a panic inside a provider leaves it.
    const render = glue.ExtensionRegistry.prototype.render;
    glue.ExtensionRegistry.prototype.render = function (...args) {
      glue.ExtensionRegistry.prototype.render = render;
      glue
        .initSync()
        .extensionregistry_open(this.__wbg_ptr, 0xffffff00, 200, 0, 0);
      return render.apply(this, args);
    };
    try {
      await assert.rejects(pixels.pixelsFor(red, 0), {
        name: "ExtensionModuleError",
      });
    } finally {
      glue.ExtensionRegistry.prototype.render = render;
    }
    const again = await pixels.pixelsFor(blue, 0);
    assert.deepEqual([...again.pixels.subarray(0, 4)], [0, 0, 255, 255]);
    await assert.rejects(pixels.pixelsFor(red, 0), {
      name: "ExtensionModuleError",
    });
  },
);

test(
  "an image sequence reads the frame it shows, and leaves nothing registered",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const { loadExtensions } = await import("alpha2/extensions");
    const extensions = await loadExtensions();
    const corpus = join(
      resolve(import.meta.dirname, "..", "..", "..", ".."),
      "tests/corpus/extensions",
    );
    const reads = [];
    const frameFile = (locator, number) => ({
      async arrayBuffer() {
        reads.push(locator);
        return Uint8Array.from(
          readFileSync(
            join(corpus, `sequence_${String(number).padStart(4, "0")}.png`),
          ),
        ).buffer;
      },
    });
    const locators = [7, 8, 9, 10].map(
      (number) => `browser://s/frame/${number}`,
    );
    const asset = {
      id: "sequence",
      provider: {
        format: "image_sequence",
        frames: locators,
        frame_rate: { num: 10, den: 1 },
        start_number: 7,
        missing: "reject",
      },
      frameFiles: new Map(
        locators.map((locator, index) => [
          locator,
          frameFile(locator, index + 7),
        ]),
      ),
    };
    const preview = new SourcePixels(null);
    const exporting = new SourcePixels(null);
    preview.setOutputSize(48, 32);
    exporting.setOutputSize(48, 32);
    const frame = await preview.pixelsFor(asset, 0.25);
    assert.equal(frame.width, 48);
    assert.deepEqual(reads.splice(0), [locators[0], locators[2]]);
    assert.equal(extensions.resourceBytes, 0);
    await exporting.pixelsFor(asset, 0.35);
    assert.deepEqual(reads.splice(0), [locators[0], locators[3]]);
    assert.equal(extensions.resourceBytes, 0);
    const again = await preview.pixelsFor(asset, 0.25);
    assert.deepEqual(reads, [], "the frame shown is kept decoded");
    assert.deepEqual(again.pixels, frame.pixels);
    await preview.dispose();
    await exporting.dispose();
    assert.equal(extensions.resourceBytes, 0);
  },
);

test(
  "a long image sequence is not serialized again for each frame it shows, and a new provider setting still opens it again",
  { skip },
  async () => {
    // Reads must not serialize the provider settings (6 MB per frame for 100,000 frames).
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const corpus = join(
      resolve(import.meta.dirname, "..", "..", "..", ".."),
      "tests/corpus/extensions",
    );
    const png = readFileSync(join(corpus, "sequence_0007.png"));
    let reads = 0;
    const frameFile = {
      async arrayBuffer() {
        reads += 1;
        return Uint8Array.from(png).buffer;
      },
    };
    const frames = Array.from(
      { length: 100_000 },
      (_, i) => `browser://0f5e1c7a-5b3e-4c39-9d0e-2b6f0f7e1a11/frame/${i + 1}`,
    );
    const asset = {
      id: "long",
      kind: "video",
      provider: {
        format: "image_sequence",
        frames,
        frame_rate: { num: 30, den: 1 },
        start_number: 1,
        missing: "reject",
      },
      frameFiles: new Map(frames.map((locator) => [locator, frameFile])),
    };
    const pixels = new SourcePixels(null);
    pixels.setOutputSize(48, 32);
    await pixels.pixelsFor(asset, 0);
    const stringify = JSON.stringify;
    let large = 0;
    JSON.stringify = function (...args) {
      const text = stringify.apply(this, args);
      if (text?.length > 100_000) large += 1;
      return text;
    };
    try {
      for (let frame = 1; frame <= 60; frame++)
        await pixels.pixelsFor(asset, frame / 30);
    } finally {
      JSON.stringify = stringify;
    }
    assert.equal(large, 0);

    const at = 60 / 30;
    reads = 0;
    await pixels.pixelsFor(asset, at);
    assert.equal(reads, 0);
    asset.provider = { ...asset.provider };
    await pixels.pixelsFor(asset, at);
    assert.equal(reads, 0);
    asset.provider = { ...asset.provider, missing: "hold" };
    await pixels.pixelsFor(asset, at);
    assert.ok(reads > 0);
    await pixels.dispose();
  },
);

async function startEngine(renderer, library) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const { Engine } = await import("../dist/browser/runtime/engine.js");
  const restore = [];
  for (const [name, value] of [
    ["OffscreenCanvas", class OffscreenCanvas {}],
    ["VideoFrame", class VideoFrame {}],
  ]) {
    if (!(name in globalThis)) {
      globalThis[name] = value;
      restore.push(() => delete globalThis[name]);
    }
  }
  const create = wasm.WebEffectRegistry.createForCanvas;
  wasm.WebEffectRegistry.createForCanvas = async () => renderer;
  try {
    const engine = new Engine(
      new globalThis.OffscreenCanvas(),
      new SourcePixels(library),
      library,
    );
    await engine.start();
    return { engine, restore };
  } finally {
    wasm.WebEffectRegistry.createForCanvas = create;
  }
}

function stillRenderer(sourceId) {
  let generation = 0;
  const held = new Map();
  const renderer = {
    uploads: [],
    captionFonts: [],
    deviceLost: false,
    supportsExternalVideoFrame: false,
    builtinCatalog: () =>
      JSON.stringify({ effects: [], transitions: [], generators: [] }),
    setResultCacheBudget() {},
    loadProject() {},
    syncProject() {},
    resetPlayer() {},
    clearFonts() {
      renderer.captionFonts = [];
    },
    addFont(name) {
      renderer.captionFonts.push(name);
    },
    holdFrame(ticks) {
      return this.frameNeeds(ticks);
    },
    frameNeeds: () =>
      JSON.stringify([{ clipId: sourceId, sourceId, mediaTimeTicks: "0" }]),
    uploadPresentedRgbaImage(id, width, height, pixels) {
      generation += 1;
      held.set(id, generation);
      renderer.uploads.push({ id, width, height, pixels: pixels.slice() });
      return { generation: BigInt(generation), retainedBytes: pixels.length };
    },
    holdsImage: (id, held_) => held.get(id) === Number(held_),
    releaseSourceFrames(id) {
      held.delete(id);
    },
    releaseFrameGeneration() {},
    renderAt: () =>
      JSON.stringify({
        requestedTimeTicks: 0,
        presentedTimeTicks: 0,
        missingSources: [],
        repeated: false,
      }),
  };
  return renderer;
}

const covered = (pixels) => {
  let count = 0;
  for (let index = 3; index < pixels.length; index += 4)
    if (pixels[index] > 0) count += 1;
  return count;
};

test(
  "an SVG's text draws with the fonts the engine draws captions with, and again when they change",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const font = {
      name: "DejaVu Sans",
      bytes: new Uint8Array(
        readFileSync(
          join(
            resolve(import.meta.dirname, "..", "..", "..", ".."),
            "tests/fonts/Alpha2Fixture.ttf",
          ),
        ),
      ),
      faceIndex: 0,
    };
    const label = {
      id: "label",
      kind: "image",
      provider: { format: "svg" },
      file: file(
        new TextEncoder().encode(
          '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><text x="2" y="26" font-family="DejaVu Sans" font-size="26" fill="#000">Ag</text></svg>',
        ),
      ),
    };
    const library = new Map([["label", label]]);
    const renderer = stillRenderer("label");
    const { engine, restore } = await startEngine(renderer, library);
    try {
      const context = {
        width: 64,
        height: 32,
        liveSourceIds: new Set(["label"]),
        getLayer: (id) => library.get(id),
      };
      engine.loadProject({ effect_resources: [] });
      engine.setCaptionFonts([font]);
      assert.equal((await engine.render(0, { context })).rendered, true);
      assert.equal(renderer.uploads.length, 1);
      const drawn = covered(renderer.uploads[0].pixels);
      assert.ok(drawn > 50, `the text is drawn: ${drawn} pixels`);

      engine.setCaptionFonts([]);
      assert.equal((await engine.render(0, { context })).rendered, true);
      assert.equal(renderer.uploads.length, 2, "drawn again");
      assert.equal(covered(renderer.uploads[1].pixels), 0);

      engine.setCaptionFonts([font]);
      assert.equal((await engine.render(0, { context })).rendered, true);
      assert.equal(renderer.uploads.length, 3);
      assert.deepEqual(renderer.uploads[2].pixels, renderer.uploads[0].pixels);
      const content = engine.sources.contentOf(label);
      engine.setCaptionFonts([font]);
      assert.equal(engine.sources.contentOf(label), content);
      engine.setCaptionFonts([]);
      assert.notEqual(engine.sources.contentOf(label), content);
      const video = { id: "video", kind: "video" };
      assert.equal(
        engine.sources.contentOf(video),
        video,
        "fonts draw no video",
      );
    } finally {
      await engine.sources.dispose();
      for (const undo of restore) undo();
    }
  },
);

test(
  "a provider frame answers every time it covers as the same pixels, until the size changes",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const pixels = new SourcePixels(null);
    pixels.setOutputSize(8, 8);
    const red = {
      id: "red-still",
      provider: { format: "svg" },
      file: file(svg("#f00")),
    };
    let renders = 0;
    const render = glue.ExtensionRegistry.prototype.render;
    glue.ExtensionRegistry.prototype.render = function (...args) {
      renders += 1;
      return render.apply(this, args);
    };
    try {
      const first = await pixels.pixelsFor(red, 0);
      const later = await pixels.pixelsFor(red, 12.5);
      assert.equal(later.pixels, first.pixels, "the same pixels");
      assert.equal(renders, 1);
      pixels.setOutputSize(16, 16);
      const larger = await pixels.pixelsFor(red, 12.5);
      assert.equal(renders, 2);
      assert.equal(larger.width, 16);
    } finally {
      glue.ExtensionRegistry.prototype.render = render;
    }
  },
);

test(
  "open extension sources are held to a byte budget: the least recently shown close, and open again when shown",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    let opens = 0;
    let releases = 0;
    const { open, release } = glue.ExtensionRegistry.prototype;
    glue.ExtensionRegistry.prototype.open = function (...args) {
      opens += 1;
      return open.apply(this, args);
    };
    glue.ExtensionRegistry.prototype.release = function (...args) {
      releases += 1;
      return release.apply(this, args);
    };
    try {
      const asset = (id, color) => ({
        id,
        provider: { format: "svg" },
        file: file(svg(color)),
      });
      const sources = [
        asset("a", "#f00"),
        asset("b", "#0f0"),
        asset("c", "#00f"),
      ];
      const live = new Set(sources.map((s) => s.id));
      // Two 32x32 sources fit (raster in the module plus last frame here); three do not.
      const pixels = new SourcePixels(null, { providerSourceBytes: 20_000 });
      pixels.setOutputSize(32, 32);
      const show = async (source) => {
        await pixels.release(live);
        return pixels.pixelsFor(source, 0);
      };
      for (const source of sources) await show(source);
      assert.equal(opens, 3);
      assert.equal(pixels.diagnostics.openProviderSources, 2);
      assert.ok(pixels.diagnostics.providerSourceBytes <= 20_000);
      await new Promise((resolve) => setTimeout(resolve, 0));
      assert.equal(releases, 1);
      const again = await show(sources[0]);
      assert.deepEqual([...again.pixels.subarray(0, 4)], [255, 0, 0, 255]);
      assert.equal(opens, 4);
      assert.equal(pixels.diagnostics.providerReopens, 1);
      const tight = new SourcePixels(null, { providerSourceBytes: 1 });
      tight.setOutputSize(32, 32);
      await tight.release(live);
      for (const source of sources) await tight.pixelsFor(source, 0);
      assert.equal(tight.diagnostics.openProviderSources, 3);
    } finally {
      glue.ExtensionRegistry.prototype.open = open;
      glue.ExtensionRegistry.prototype.release = release;
    }
  },
);

test(
  "each clip reading an animated image has a source of its own, which it reads forward; other providers' sources are shared by their asset",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const corpus = join(
      resolve(import.meta.dirname, "..", "..", "..", ".."),
      "tests/corpus/extensions",
    );
    const opened = [];
    const renders = new Map();
    const released = [];
    const { open, render, release } = glue.ExtensionRegistry.prototype;
    glue.ExtensionRegistry.prototype.open = function (...args) {
      const handle = open.apply(this, args);
      opened.push({ handle, format: JSON.parse(args[0]).format });
      return handle;
    };
    glue.ExtensionRegistry.prototype.render = function (
      handle,
      ticks,
      ...rest
    ) {
      if (!renders.has(handle)) renders.set(handle, []);
      renders.get(handle).push(Number(ticks));
      return render.call(this, handle, ticks, ...rest);
    };
    glue.ExtensionRegistry.prototype.release = function (handle) {
      released.push(handle);
      return release.call(this, handle);
    };
    try {
      const gif = {
        id: "gif",
        kind: "video",
        provider: { format: "animated_image" },
        file: file(new Uint8Array(readFileSync(join(corpus, "animation.gif")))),
      };
      const label = {
        id: "label",
        kind: "image",
        provider: { format: "svg" },
        file: file(svg("#f00")),
      };
      const live = new Set(["gif", "label"]);
      const pixels = new SourcePixels(null);
      pixels.setOutputSize(48, 32);
      // Two clips of the GIF, the second 0.2 s ahead (frames of 100, 50, 200 and 100 ms), both over
      // the same SVG.
      for (let step = 0; step < 5; step += 1) {
        await pixels.release(live);
        const time = step * 0.05;
        await pixels.pixelsFor(gif, time, { consumerId: "clipA" });
        await pixels.pixelsFor(gif, time + 0.2, { consumerId: "clipB" });
        await pixels.pixelsFor(label, time, { consumerId: "clipA" });
        await pixels.pixelsFor(label, time, { consumerId: "clipB" });
      }
      assert.equal(
        opened.filter(({ format }) => format === "svg").length,
        1,
        "one SVG source for both clips",
      );
      const svgHandle = opened.find(({ format }) => format === "svg").handle;
      const gifHandles = [...renders.keys()].filter(
        (handle) => handle !== svgHandle,
      );
      assert.equal(gifHandles.length, 2, "each GIF clip draws from its own");
      for (const handle of gifHandles) {
        const ticks = renders.get(handle);
        assert.deepEqual(
          ticks,
          [...ticks].sort((a, b) => a - b),
          `source ${handle} is read forward: ${ticks}`,
        );
      }
      assert.equal(pixels.diagnostics.openProviderSources, 3);
      await pixels.release(new Set(["label"]));
      await new Promise((resolve) => setTimeout(resolve, 0));
      for (const handle of gifHandles)
        assert.ok(released.includes(handle), `source ${handle} is released`);
      assert.ok(!released.includes(svgHandle));
      assert.equal(pixels.diagnostics.openProviderSources, 1);
      await pixels.dispose();
    } finally {
      Object.assign(glue.ExtensionRegistry.prototype, {
        open,
        render,
        release,
      });
    }
  },
);

test(
  "the readers of one animated image share what opening it decoded: the file opens once and its kept frames count once",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const corpus = join(
      resolve(import.meta.dirname, "..", "..", "..", ".."),
      "tests/corpus/extensions",
    );
    let opens = 0;
    const renders = new Map();
    const released = [];
    const { open, render, release } = glue.ExtensionRegistry.prototype;
    glue.ExtensionRegistry.prototype.open = function (...args) {
      opens += 1;
      return open.apply(this, args);
    };
    glue.ExtensionRegistry.prototype.render = function (
      handle,
      ticks,
      ...rest
    ) {
      if (!renders.has(handle)) renders.set(handle, []);
      renders.get(handle).push(Number(ticks));
      return render.call(this, handle, ticks, ...rest);
    };
    glue.ExtensionRegistry.prototype.release = function (handle) {
      released.push(handle);
      return release.call(this, handle);
    };
    try {
      const bytes = new Uint8Array(readFileSync(join(corpus, "animation.gif")));
      const gif = {
        id: "gif",
        kind: "video",
        provider: { format: "animated_image" },
        file: file(bytes),
      };
      const live = new Set(["gif"]);
      const one = new SourcePixels(null);
      one.setOutputSize(48, 32);
      await one.release(live);
      await one.pixelsFor(gif, 0, { consumerId: "clipA" });
      const alone = one.diagnostics.providerSourceBytes;
      await one.dispose();
      opens = 0;
      renders.clear();
      released.length = 0;

      const pixels = new SourcePixels(null);
      pixels.setOutputSize(48, 32);
      const clips = ["clipA", "clipB", "clipC"];
      for (let step = 0; step < 4; step += 1) {
        await pixels.release(live);
        for (const [index, clip] of clips.entries())
          await pixels.pixelsFor(gif, step * 0.05 + index * 0.2, {
            consumerId: clip,
          });
      }
      assert.equal(opens, 1, "the file opens once for every reader");
      assert.equal(renders.size, 3, "each clip draws from a reader of its own");
      for (const [handle, ticks] of renders)
        assert.deepEqual(
          ticks,
          [...ticks].sort((a, b) => a - b),
          `reader ${handle} is read forward: ${ticks}`,
        );
      assert.equal(pixels.diagnostics.openProviderSources, 3);
      const held = pixels.diagnostics.providerSourceBytes;
      assert.ok(
        held < 2 * alone,
        `three readers hold ${held} bytes, one source ${alone}`,
      );
      await pixels.release(new Set());
      await new Promise((resolve) => setTimeout(resolve, 0));
      for (const handle of renders.keys())
        assert.ok(released.includes(handle), `reader ${handle} is released`);
      assert.equal(released.length, 4, "three readers and what made them");
      assert.equal(pixels.diagnostics.openProviderSources, 0);
    } finally {
      Object.assign(glue.ExtensionRegistry.prototype, {
        open,
        render,
        release,
      });
    }
  },
);

function apngOf(frames, side) {
  const word = (value) => {
    const bytes = Buffer.alloc(4);
    bytes.writeUInt32BE(value);
    return bytes;
  };
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    return Buffer.concat([word(data.length), body, word(crc32(body))]);
  };
  const size = [word(side), word(side)];
  const chunks = [
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", Buffer.concat([...size, Buffer.from([8, 6, 0, 0, 0])])),
    chunk("acTL", Buffer.concat([word(frames), word(0)])),
  ];
  let sequence = 0;
  for (let frame = 0; frame < frames; frame += 1) {
    const row = Buffer.alloc(1 + side * 4, 255);
    row[0] = 0;
    for (let x = 0; x < side; x += 1) row[1 + x * 4] = frame;
    const data = deflateSync(Buffer.concat(Array(side).fill(row)));
    const [tenthOfASecond, offset] = [Buffer.from([0, 1, 0, 10]), word(0)];
    chunks.push(
      chunk(
        "fcTL",
        Buffer.concat([
          word(sequence++),
          ...size,
          offset,
          offset,
          tenthOfASecond,
          Buffer.from([0, 0]),
        ]),
      ),
      frame === 0
        ? chunk("IDAT", data)
        : chunk("fdAT", Buffer.concat([word(sequence++), data])),
    );
  }
  return new Uint8Array(
    Buffer.concat([...chunks, chunk("IEND", word(0).subarray(4))]),
  );
}

test(
  "animated images shown together share providerSourceBytes",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const [frames, side] = [64, 64];
    const frameBytes = side * side * 4;
    const bytes = apngOf(frames, side);
    const ids = ["a", "b", "c", "d"];
    const assets = ids.map((id) => ({
      id,
      kind: "video",
      provider: { format: "animated_image" },
      file: file(bytes),
    }));
    const play = async (pixels, shown, from, to) => {
      for (let frame = from; frame < to; frame += 1) {
        await pixels.release(new Set(ids));
        const drawn = await Promise.all(
          shown.map((asset) => pixels.pixelsFor(asset, frame / 10 + 0.05)),
        );
        for (const { pixels: rgba } of drawn)
          assert.deepEqual([...rgba.subarray(0, 4)], [frame, 255, 255, 255]);
      }
      return pixels.diagnostics.providerSourceBytes;
    };
    const decoderAndShownCopy = 2 * frameBytes;

    const alone = new SourcePixels(null);
    alone.setOutputSize(side, side);
    const whole = await play(alone, assets.slice(0, 1), 0, 2);
    assert.ok(whole >= frames * frameBytes, `one keeps every frame: ${whole}`);
    await alone.dispose();

    const budget = 16 * frameBytes;
    const pixels = new SourcePixels(null, { providerSourceBytes: budget });
    pixels.setOutputSize(side, side);
    const together = await play(pixels, assets, 0, 8);
    assert.equal(pixels.diagnostics.openProviderSources, 4);
    const most = budget + 4 * (bytes.length + decoderAndShownCopy);
    assert.ok(together <= most, `four hold ${together} bytes, past ${most}`);

    const one = await play(pixels, assets.slice(0, 1), 8, 40);
    assert.ok(
      one > budget / 2 && one <= budget + bytes.length + decoderAndShownCopy,
      `one left on screen takes the budget again: ${one}`,
    );
    await pixels.dispose();
  },
);

test(
  "an animation stored smaller than the output is drawn at that size, and a drawing is not",
  { skip },
  async () => {
    const glue = await import("alpha2/extensions-wasm");
    glue.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
    });
    const corpus = join(
      resolve(import.meta.dirname, "..", "..", "..", ".."),
      "tests/corpus/extensions",
    );
    const sticker = {
      id: "sticker",
      kind: "video",
      provider: { format: "lottie" },
      file: file(new Uint8Array(readFileSync(join(corpus, "moving.json")))),
    };
    const logo = {
      id: "logo",
      kind: "image",
      provider: { format: "svg" },
      file: file(svg("#f00")),
    };
    const pixels = new SourcePixels(null);
    pixels.setOutputSize(1080, 1920);
    const width = async (asset, options) =>
      (await pixels.pixelsFor(asset, 0, options)).width;
    assert.equal(await width(sticker, { reduction: 4 }), 270);
    assert.equal(await width(sticker), 1080);
    assert.equal(await width(logo, { reduction: 4 }), 1080);
    pixels.setOutputSize(1082, 1922);
    assert.equal(await width(sticker, { reduction: 4 }), 271);
    await pixels.dispose();
  },
);

function solidPng([red, green, blue], size = 8) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const framed = Buffer.alloc(8);
    framed.writeUInt32BE(data.length, 0);
    framed.writeUInt32BE(crc32(body), 4);
    return Buffer.concat([framed.subarray(0, 4), body, framed.subarray(4)]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header.set([8, 2], 8);
  const row = [0, ...Array.from({ length: size }, () => [red, green, blue])];
  const rows = Buffer.from(Array.from({ length: size }, () => row).flat(2));
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const RED = [255, 0, 0];
const BLUE = [0, 0, 255];
const pngFile = (color, name = "a.png") =>
  new File([solidPng(color)], name, { type: "image/png" });
const svgNaming = (href, name = "logo.svg") =>
  new File(
    [
      `<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image href="${href}" width="8" height="8"/></svg>`,
    ],
    name,
    { type: "image/svg+xml" },
  );
const lottieNaming = (folder, picture) =>
  new File(
    [
      JSON.stringify({
        v: "5.7.0",
        fr: 30,
        ip: 0,
        op: 30,
        w: 8,
        h: 8,
        assets: [{ id: "i", w: 8, h: 8, u: folder, p: picture, e: 0 }],
        layers: [
          {
            ty: 2,
            refId: "i",
            ind: 1,
            ip: 0,
            op: 30,
            st: 0,
            ks: {
              o: { a: 0, k: 100 },
              r: { a: 0, k: 0 },
              p: { a: 0, k: [0, 0, 0] },
              a: { a: 0, k: [0, 0, 0] },
              s: { a: 0, k: [100, 100, 100] },
            },
          },
        ],
      }),
    ],
    "badge.json",
  );

async function importing() {
  const glue = await import("alpha2/extensions-wasm");
  glue.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
  });
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const { createEditor } = await import("../dist/index.js");
  const { createBrowserBridge } = await import("../dist/browser/index.js");
  const editor = createEditor();
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    waveforms: false,
    assetDecisions: wasm,
  });
  const pixels = new SourcePixels(null);
  pixels.setOutputSize(8, 8);
  return {
    editor,
    bridge,
    async drawn(id) {
      const asset = bridge.getAsset(id);
      const frame = await pixels.pixelsFor(asset, 0);
      return [...frame.pixels.slice(0, 4)];
    },
    async end() {
      await pixels.dispose();
      await bridge.dispose();
      editor.dispose();
    },
  };
}

const imported = async (bridge, files, resources) =>
  (await bridge.importFiles(files, { thumbnail: false, resources })).assetIds;

test(
  "an SVG draws the files it was given, and its report names the ones it was not",
  { skip },
  async () => {
    const { bridge, drawn, end } = await importing();
    const [without] = await imported(bridge, [svgNaming("a.png")]);
    assert.deepEqual(await drawn(without), [0, 0, 0, 0]);
    assert.deepEqual(bridge.getAsset(without).report.diagnostics, [
      { kind: "missing_image", href: "a.png" },
    ]);
    const [red] = await imported(bridge, [svgNaming("a.png")], {
      "a.png": pngFile(RED),
    });
    const [blue] = await imported(bridge, [svgNaming("a.png")], {
      "a.png": pngFile(BLUE),
    });
    assert.deepEqual(await drawn(red), [...RED, 255]);
    assert.deepEqual(await drawn(blue), [...BLUE, 255]);
    assert.deepEqual(bridge.getAsset(red).report.diagnostics, []);
    const { loadExtensions } = await import("alpha2/extensions");
    assert.equal((await loadExtensions()).resourceBytes, 0);
    await end();
  },
);

test(
  "a Lottie document's image folder is found by its locators",
  { skip },
  async () => {
    const { bridge, drawn, end } = await importing();
    const [id] = await imported(bridge, [lottieNaming("images/", "i.png")], {
      "images/i.png": pngFile(BLUE, "i.png"),
    });
    assert.deepEqual(await drawn(id), [...BLUE, 255]);
    assert.deepEqual(bridge.getAsset(id).report.diagnostics, []);
    await end();
  },
);

test(
  "resources without a document that takes them are refused",
  { skip },
  async () => {
    const { editor, bridge, end } = await importing();
    const cube = new File(
      ["LUT_3D_SIZE 2\n" + "0 0 0\n".repeat(8)],
      "grade.cube",
    );
    await assert.rejects(
      imported(bridge, [cube], { "a.png": pngFile(RED) }),
      ({ code, message }) =>
        code === "invalid_resources" && message.includes("a.png"),
    );
    assert.deepEqual(editor.document.assets, {});
    const huge = {
      name: "a.png",
      size: 2 ** 28 + 1,
      slice: () => new Blob([]),
      arrayBuffer() {
        throw new Error("read");
      },
    };
    await assert.rejects(
      imported(bridge, [svgNaming("a.png")], { "a.png": huge }),
      { code: "too_large" },
    );
    await end();
  },
);

test(
  "a relink with resources draws them, and undo and redo keep each document's own",
  { skip },
  async () => {
    const { editor, bridge, drawn, end } = await importing();
    const [id] = await imported(bridge, [svgNaming("a.png")], {
      "a.png": pngFile(RED),
    });
    await bridge.relink(id, svgNaming("a.png"), {
      thumbnail: false,
      resources: { "a.png": pngFile(BLUE) },
    });
    assert.deepEqual(await drawn(id), [...BLUE, 255]);
    editor.undo();
    assert.deepEqual(await drawn(id), [...RED, 255]);
    editor.redo();
    assert.deepEqual(await drawn(id), [...BLUE, 255]);
    await end();
  },
);
