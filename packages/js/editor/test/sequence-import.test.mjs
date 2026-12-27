import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import * as runtime from "../dist/browser/runtime/extension-import.js";

const corpus = join(
  resolve(import.meta.dirname, "..", "..", "..", ".."),
  "tests/corpus/extensions",
);
const png = (name) =>
  new File([readFileSync(join(corpus, "sequence_0007.png"))], name, {
    type: "image/png",
  });

test("a sequence's numbering is read from names, without walking it", () => {
  const { sequenceNumbering } = runtime;
  assert.equal(typeof sequenceNumbering, "function");
  assert.deepEqual(
    sequenceNumbering(["a_0003.png", "a_0001.png", "a_0007.png"]),
    {
      ok: true,
      first: 1,
      last: 7,
      frames: 7,
      missing: 4,
      gaps: [2, 4, 5, 6],
    },
  );
  // Nanosecond timestamps exceed exact number precision, so two names would be one frame.
  assert.match(
    sequenceNumbering(["1403636579763555584.png"]).message,
    /larger than 9007199254740991/,
  );
  assert.equal(
    sequenceNumbering(["f_9007199254740992.png", "f_9007199254740993.png"])
      .code,
    "sequence_numbering",
  );
  const wide = sequenceNumbering([
    "cap_1705312200000.png",
    "cap_1705398600000.png",
  ]);
  assert.equal(wide.code, "sequence_range");
  assert.match(wide.message, /86400001 frames; a sequence has at most 100000/);
  assert.equal(
    sequenceNumbering(["a_1.png", "b_1.png"]).code,
    "sequence_numbering",
  );
  assert.equal(sequenceNumbering(["a.png"]).code, "sequence_numbering");
  assert.equal(sequenceNumbering([]).code, "sequence_empty");
  assert.equal(sequenceNumbering(["a_1.png", "a_100000.png"]).frames, 100_000);
});

test("staging refuses what the numbering refuses, whatever it does with gaps", async () => {
  const stage = (names, missing) =>
    runtime.stageSequence(names.map(png), {
      frameRate: { num: 10, den: 1 },
      missing,
      id: "s",
    });
  await assert.rejects(stage(["a_1.png", "a_200000.png"], "hold"), {
    code: "sequence_range",
  });
  await assert.rejects(stage(["a_7.png", "a_9.png", "a_12.png"], "reject"), {
    code: "sequence_gap",
    message: /Frames 8, 10, 11 are missing/,
  });
});

test("an SVG is probed whatever prolog comes before its root", () => {
  const { mayBeExtension } = runtime;
  const head = (text) => new TextEncoder().encode(text).subarray(0, 4096);
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"/>';
  // Illustrator's doctype declares entities before the root; a comment may run past the head.
  const entities = Array.from(
    { length: 20 },
    (_, index) => `<!ENTITY ns_${index} "http://ns.adobe.com/${index}/">`,
  ).join("\n");
  for (const text of [
    svg,
    `<?xml version="1.0"?>\n<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "svg11.dtd" [\n${entities}\n]>\n${svg}`,
    `\ufeff<?xml version="1.0"?><!-- ${"x".repeat(8_192)} -->${svg}`,
  ])
    assert.equal(mayBeExtension(head(text)), true, text.slice(0, 60));
  assert.equal(mayBeExtension(head("plain text, not XML")), false);
});

/**
 * An OpenEXR header: magic and version, then each attribute's name, type, size (int32, `sizeOf`
 * overrides it) and value; a zero byte ends the list.
 */
function exrHeader(attributes) {
  const parts = [new Uint8Array([0x76, 0x2f, 0x31, 0x01, 0x02, 0, 0, 0])];
  const ascii = (text) => new TextEncoder().encode(`${text}\0`);
  for (const { name, type, value, size = value.byteLength } of attributes) {
    const length = new Uint8Array(4);
    new DataView(length.buffer).setInt32(0, size, true);
    parts.push(ascii(name), ascii(type), length, value);
  }
  parts.push(new Uint8Array([0]));
  return new Blob(parts);
}
const box2i = (...values) => {
  const bytes = new Uint8Array(16);
  values.forEach((value, index) =>
    new DataView(bytes.buffer).setInt32(index * 4, value, true),
  );
  return bytes;
};

/**
 * Stages `files` in a worker thread so a walk that never ends fails instead of hanging: resolves
 * to the thrown error code (or "staged"), or "hung" after `ms`.
 */
async function stageInWorker(files, ms = 5_000) {
  const { Worker } = await import("node:worker_threads");
  const moduleUrl = new URL(
    "../dist/browser/runtime/extension-import.js",
    import.meta.url,
  ).href;
  const worker = new Worker(
    `const { parentPort, workerData } = require("node:worker_threads");
     import(workerData.moduleUrl).then(async ({ stageSequence }) => {
       const files = workerData.files.map(({ name, bytes }) => new File([bytes], name));
       try {
         await stageSequence(files, { frameRate: { num: 24, den: 1 }, openExr: async () => ({}), id: "s" });
         parentPort.postMessage("staged");
       } catch (error) {
         parentPort.postMessage(error.code ?? String(error));
       }
     });`,
    {
      eval: true,
      workerData: {
        moduleUrl,
        files: await Promise.all(
          files.map(async ({ name, blob }) => ({
            name,
            bytes: new Uint8Array(await blob.arrayBuffer()),
          })),
        ),
      },
    },
  );
  try {
    return await new Promise((resolve, reject) => {
      const timer = setTimeout(() => resolve("hung"), ms);
      worker.once("message", (message) => {
        clearTimeout(timer);
        resolve(message);
      });
      worker.once("error", reject);
    });
  } finally {
    await worker.terminate();
  }
}

test("an OpenEXR header whose attribute size points back ends the walk instead of repeating it", async () => {
  const window = {
    name: "displayWindow",
    type: "box2i",
    value: box2i(0, 0, 1919, 1079),
  };
  // A size of -8 sends the walk from the end of "b"'s size back to the start of "a" forever.
  const back = exrHeader([
    { name: "a", type: "b", value: new Uint8Array(), size: -8 },
    window,
  ]);
  const negative = exrHeader([
    { name: "comments", type: "string", value: new Uint8Array(4), size: -1 },
    window,
  ]);
  for (const blob of [back, negative])
    assert.equal(
      await stageInWorker([{ name: "plate_0001.exr", blob }]),
      "unsupported_media",
    );
  const valid = exrHeader([
    { name: "comments", type: "string", value: new Uint8Array(5) },
    window,
  ]);
  assert.notEqual(
    await stageInWorker([{ name: "plate_0001.exr", blob: valid }]),
    "hung",
  );
  assert.notEqual(
    await stageInWorker([{ name: "plate_0001.exr", blob: valid }]),
    "unsupported_media",
  );
});

test("a PDF is probed by its header within 1024 bytes and keeps its page on relink", () => {
  const { mayBeExtension, providerDocumentLimit, keepProviderChoices } =
    runtime;
  const file = new Uint8Array(readFileSync(join(corpus, "pages.pdf")));
  const after = (count) => {
    const shifted = new Uint8Array(count + file.length);
    shifted.fill(0x20, 0, count);
    shifted.set(file, count);
    return shifted.subarray(0, 4096);
  };
  assert.equal(mayBeExtension(after(0)), true);
  assert.equal(mayBeExtension(after(1019)), true);
  assert.equal(mayBeExtension(after(1020)), false);
  assert.deepEqual(providerDocumentLimit(after(0)), {
    limit: 256 * 1024 * 1024,
    what: "PDF document",
  });
  const staged = { format: "pdf", page: 1 };
  const recorded = { format: "pdf", page: 2 };
  assert.deepEqual(
    keepProviderChoices(recorded, staged, { items: ["1", "2"] }),
    recorded,
  );
  assert.deepEqual(
    keepProviderChoices(recorded, staged, { items: ["1"] }),
    staged,
  );
});

test("every file a provider reads has a limit by its start, a still picture none", () => {
  const { mayBeExtension, providerDocumentLimit } = runtime;
  const limit = 256 * 1024 * 1024;
  for (const [name, what] of [
    ["animation.gif", "animated image"],
    ["animation.webp", "animated image"],
    ["animation.png", "animated image"],
    ["half.exr", "OpenEXR file"],
    ["shapes.svg", "SVG document"],
  ]) {
    const file = readFileSync(join(corpus, name));
    const head = new Uint8Array(file.subarray(0, 4096));
    assert.equal(mayBeExtension(head), true, name);
    assert.equal(providerDocumentLimit(head)?.what, what, name);
    if (what !== "SVG document")
      assert.equal(providerDocumentLimit(head).limit, limit, name);
  }
  const still = new Uint8Array(33);
  still.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  still.set(new TextEncoder().encode("IDAT"), 12);
  assert.equal(mayBeExtension(still), false);
  assert.equal(providerDocumentLimit(still), null);
});

test("each provider module's wasm URL is sent by name, the core one from extensionsWasmUrl", () => {
  const { extensionWasmUrls } = runtime;
  assert.deepEqual(
    extensionWasmUrls({
      extensionsWasmUrl: new URL("https://cdn.test/core.wasm"),
      extensionModuleUrls: { pdf: "/pdf.wasm" },
    }),
    { core: "https://cdn.test/core.wasm", pdf: "/pdf.wasm" },
  );
  assert.deepEqual(
    extensionWasmUrls({ extensionModuleUrls: { core: "/c.wasm" } }),
    { core: "/c.wasm" },
  );
  assert.deepEqual(extensionWasmUrls(undefined), {});
});

function pngHeader(name, width, height) {
  const bytes = new Uint8Array(24);
  bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const view = new DataView(bytes.buffer);
  view.setUint32(16, width);
  view.setUint32(20, height);
  return new File([bytes], name, { type: "image/png" });
}

test("a PNG sequence's thumbnail is its first frame, at most as wide as asked and never enlarged", async () => {
  const opened = [];
  const stubs = {
    createImageBitmap: async () => {
      opened.push(1);
      return { close() {} };
    },
    OffscreenCanvas: class {
      constructor(width, height) {
        Object.assign(this, { width, height });
      }
      getContext() {
        return { drawImage() {} };
      }
      async convertToBlob() {
        return new Blob(["png"]);
      }
    },
    FileReader: class {
      readAsDataURL() {
        queueMicrotask(() => {
          this.result = "data:image/png;,";
          this.onload();
        });
      }
    },
  };
  const before = Object.fromEntries(
    Object.keys(stubs).map((name) => [name, globalThis[name]]),
  );
  Object.assign(globalThis, stubs);
  try {
    const thumbnail = async (width, height, option) => {
      const { runtime: staged } = await runtime.stageSequence(
        [pngHeader("a_1.png", width, height)],
        { frameRate: { num: 10, den: 1 }, thumbnail: option },
      );
      return (
        staged.thumbnail && [staged.thumbnail.width, staged.thumbnail.height]
      );
    };
    assert.deepEqual(await thumbnail(48, 32), [48, 32]);
    assert.deepEqual(await thumbnail(1920, 1080), [160, 90]);
    assert.deepEqual(await thumbnail(1920, 1080, { width: 240 }), [240, 135]);
    opened.length = 0;
    assert.equal(await thumbnail(1920, 1080, false), null);
    assert.deepEqual(opened, [], "no frame is decoded");
    await assert.rejects(thumbnail(48, 32, { width: 0 }), {
      code: "invalid_thumbnail",
    });
  } finally {
    Object.assign(globalThis, before);
  }
});
