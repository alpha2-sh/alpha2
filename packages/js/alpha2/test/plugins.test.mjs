import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import {
  DEFAULT_MAX_AUDIO_CHANNELS,
  DEFAULT_PLUGIN_MEMORY_BYTES,
  decodeRecords,
  loadPlugin,
} from "../dist/plugins.js";
import { EmitCollector } from "../dist/plugin-emits.js";
import { runExtractor } from "../dist/extract.js";
import {
  missingCapability,
  recordSkip,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";
import { prepackedPlugin } from "../../../../scripts/lib/prepacked-plugins.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

let loaded;
async function binding() {
  if (loaded !== undefined) return loaded;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  loaded = wasm;
  return wasm;
}

/** One record: an 8-byte header and `body`. */
function record(tag, output, body) {
  const header = new DataView(new ArrayBuffer(8));
  header.setUint8(0, tag);
  header.setUint16(2, output, true);
  header.setUint32(4, body.byteLength, true);
  return [...new Uint8Array(header.buffer), ...body];
}

function fields(write) {
  const parts = [];
  const add = (size, set) => {
    const view = new DataView(new ArrayBuffer(size));
    set(view);
    parts.push(...new Uint8Array(view.buffer));
  };
  write({
    i64: (value) => add(8, (view) => view.setBigInt64(0, BigInt(value), true)),
    u32: (value) => add(4, (view) => view.setUint32(0, value, true)),
    f32: (value) => add(4, (view) => view.setFloat32(0, value, true)),
    text: (value) => parts.push(...new TextEncoder().encode(value)),
  });
  return new Uint8Array(parts);
}

test("emit records read as docs/plugin-abi.md lays them out", () => {
  const sample = fields((w) => {
    w.i64(7);
    w.u32(2);
    w.u32(0b10);
    w.f32(1);
    w.f32(0);
  });
  const word = fields((w) => {
    w.i64(100);
    w.i64(200);
    w.u32(1);
    w.u32(0xffffffff);
    w.text("a");
  });
  const interval = fields((w) => {
    w.i64(0);
    w.i64(8000);
    w.u32(1);
    w.f32(0.5);
    w.u32(7);
    w.text("silence");
  });
  const batch = new Uint8Array([
    ...record(1, 2, sample),
    ...record(2, 0, word),
    ...record(3, 1, interval),
  ]);
  assert.deepEqual(decodeRecords(batch), [
    { kind: "sample", output: 2, time: 7, values: [1, null] },
    { kind: "word", output: 0, start: 100, end: 200, text: "a" },
    {
      kind: "interval",
      output: 1,
      start: 0,
      end: 8000,
      label: "silence",
      score: 0.5,
    },
  ]);
  assert.throws(
    () => decodeRecords(new Uint8Array([...record(9, 0, new Uint8Array())])),
    { code: "INVALID_EMIT", message: "record 0: unknown record tag" },
  );
  assert.throws(() => decodeRecords(batch.subarray(0, 5)), {
    message: "record 0: the header ends early",
  });
});

test("audio blocks take as many channels as the engine does", () => {
  const block = (channels) =>
    new Uint8Array(
      record(
        4,
        0,
        fields((w) => {
          w.i64(0);
          w.u32(2);
          w.u32(48_000);
          w.u32(channels);
          for (let sample = 0; sample < 2 * channels; sample += 1) w.f32(0.5);
        }),
      ),
    );
  assert.equal(DEFAULT_MAX_AUDIO_CHANNELS, 24);
  const [twelve] = decodeRecords(block(12));
  assert.equal(twelve.kind, "audio_block");
  assert.equal(twelve.channels, 12);
  assert.throws(() => decodeRecords(block(25)), {
    code: "INVALID_EMIT",
    message: /more channels/,
  });
});

const DESCRIPTOR = {
  id: "alpha2.test.bounds",
  version: 1,
  input: { media: "video", from: ["source"], format: "rgba8", max_size: 64 },
  params_schema: { type: "object" },
  outputs: [{ name: "levels", kind: "scalars", channels: ["a"] }],
};
const PROCESSOR_DESCRIPTOR = {
  ...DESCRIPTOR,
  outputs: [
    {
      name: "audio",
      kind: "audio",
      format: "f32",
      sample_rate: 48_000,
      channels: "mono",
    },
  ],
};

/**
 * A plugin whose module is the ABI's exports with WAT bodies for `begin`, `video`, `end` (each
 * `(result i32)`), `alloc` and `describe`, the descriptor at offset 0 and 8 MiB of zeroed memory.
 */
async function hostedPlugin({
  begin = "i32.const 0",
  video = "i32.const 0",
  end = "i32.const 0",
  alloc = "i32.const 65536",
  describe = null,
  resources = undefined,
  about = undefined,
  serve = (body) => new Response(body),
  options = {},
  fields = "",
  memory = "128",
  features = 0,
  abi = '(func (export "alpha2_abi") (result i32) i32.const 1)',
  emit = "(func $emit (param i32 i32) (result i32))",
  videoExport = "alpha2_video",
  kind = "extractor",
} = {}) {
  const binaryen = (await import("binaryen")).default;
  const descriptor = kind === "processor" ? PROCESSOR_DESCRIPTOR : DESCRIPTOR;
  const json = JSON.stringify(descriptor);
  const packed = (BigInt(json.length) << 32n).toString();
  const module = binaryen.parseText(`(module
    (import "alpha2" "fail" (func $fail (param i32 i32)))
    (import "alpha2" "log" (func $log (param i32 i32 i32)))
    (import "alpha2" "emit" ${emit})
    (import "alpha2" "resource_size" (func $size (param i32 i32) (result i64)))
    (import "alpha2" "resource_read" (func $read (param i32 i32 i32 i32) (result i32)))
    (memory (export "memory") ${memory})
    ${fields}
    (data (${memory.startsWith("i64") ? "i64" : "i32"}.const 0) "${json.replaceAll('"', "\\22")}")
    ${abi}
    (func (export "alpha2_describe") (result i64) ${describe ?? `i64.const ${packed}`})
    (func (export "alpha2_alloc") (param i32 i32) (result i32) ${alloc})
    (func (export "alpha2_free") (param i32 i32 i32))
    (func (export "alpha2_begin") (param i32 i32) (result i32) (local $i i32) ${begin})
    (func (export "alpha2_pass") (param i32 i32) (result i32) i32.const 0)
    (func (export "${videoExport}") (param i64 i32 i32 i32 i32 i32) (result i32) (local $i i32) ${video})
    (func (export "alpha2_audio") (param i64 i64 i32 i32 i32 i32 i32) (result i32) i32.const 0)
    (func (export "alpha2_end") (result i32) (local $i i32) (local $at i32) ${end}))`);
  module.setFeatures(
    binaryen.Features.Default |
      binaryen.Features.SIMD128 |
      binaryen.Features.RelaxedSIMD |
      binaryen.Features.MultiMemory |
      binaryen.Features.Memory64 |
      binaryen.Features.ReferenceTypes |
      features,
  );
  const wasm = module.emitBinary();
  module.dispose();
  const hex = async (bytes) =>
    Buffer.from(await crypto.subtle.digest("SHA-256", bytes)).toString("hex");
  const manifest = new TextEncoder().encode(
    JSON.stringify({
      id: DESCRIPTOR.id,
      version: "0.1.0",
      abi: "alpha2-plugin/1",
      kind,
      artifacts: [
        {
          target: "wasm32",
          type: "wasm",
          url: "m.wasm",
          sha256: await hex(wasm),
          bytes: wasm.byteLength,
        },
      ],
      resources,
      about,
      descriptor,
    }),
  );
  const files = { "manifest.json": manifest, "m.wasm": wasm };
  const fetch = async (url) => {
    const name = new URL(url).pathname.slice(1);
    return name === "manifest.json"
      ? new Response(files[name])
      : serve(files[name]);
  };
  const plugin = await loadPlugin(
    await binding(),
    "https://plugins.test/manifest.json",
    await hex(manifest),
    { fetch, ...options },
  );
  assert.equal(plugin.manifestSha256, await hex(manifest));
  return plugin;
}

const CONTEXT = {
  range: { start: 0, end: 1 },
  passes: [],
  from: "source",
  video: null,
  audio: null,
};
const FRAME = {
  time: 0,
  width: 1,
  height: 1,
  format: "rgba8",
  data: new Uint8Array(4),
};

test(
  "a plugin's log lines stop at the run's budget with one notice",
  { skip },
  async (t) => {
    const warned = t.mock.method(console, "warn", () => {});
    const plugin = await hostedPlugin({
      begin: `(loop $l
      (call $log (i32.const 1) (i32.const 65536) (i32.const 100))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $l (i32.lt_u (local.get $i) (i32.const 100000))))
      i32.const 0`,
    });
    await plugin.extractor().begin(CONTEXT);
    const lines = warned.mock.calls.map((call) => String(call.arguments[0]));
    const text = lines.reduce(
      (sum, line) => sum + line.length - "plugin: ".length,
      0,
    );
    assert.ok(
      text <= 64 * 1024 + 100,
      `${text} characters in ${lines.length} lines`,
    );
    assert.equal(
      lines.filter((line) => line.includes("further lines are dropped")).length,
      1,
    );
    assert.match(lines.at(-1), /further lines are dropped/);
  },
);

test(
  "a plugin's fail message is cut to 4096 bytes before it is decoded",
  { skip },
  async () => {
    const plugin = await hostedPlugin({
      video: "(call $fail (i32.const 65536) (i32.const 1048576)) i32.const 1",
    });
    const extractor = plugin.extractor();
    await extractor.begin(CONTEXT);
    assert.throws(
      () => extractor.video(FRAME, {}),
      (error) =>
        error.code === "EXTRACTOR_FAILED" && error.message.length === 4096,
    );
  },
);

test(
  "a batch of 150,000 samples is taken whole, past the engine's argument limit",
  { skip },
  async () => {
    const count = 150_000;
    // Each record: tag 1, output 0, a 20-byte body of time (i64), one channel, no nulls, value.
    const plugin = await hostedPlugin({
      end: `(loop $l
      (local.set $at (i32.add (i32.const 65536) (i32.mul (local.get $i) (i32.const 28))))
      (i32.store (local.get $at) (i32.const 1))
      (i32.store (i32.add (local.get $at) (i32.const 4)) (i32.const 20))
      (i64.store (i32.add (local.get $at) (i32.const 8)) (i64.extend_i32_u (local.get $i)))
      (i32.store (i32.add (local.get $at) (i32.const 16)) (i32.const 1))
      (i32.store (i32.add (local.get $at) (i32.const 20)) (i32.const 0))
      (f32.store (i32.add (local.get $at) (i32.const 24)) (f32.const 0.5))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $l (i32.lt_u (local.get $i) (i32.const ${count}))))
      (drop (call $emit (i32.const 65536) (i32.const ${count * 28})))
      i32.const 0`,
    });
    const extractor = plugin.extractor();
    await extractor.begin(CONTEXT);
    let samples = 0;
    extractor.end({
      sample: () => {
        samples += 1;
      },
    });
    assert.equal(samples, count);
  },
);

test(
  "a describe outside its memory is a descriptor mismatch",
  { skip },
  async () => {
    const end = BigInt(128 * 65536);
    await assert.rejects(
      hostedPlugin({
        describe: `i64.const ${((16n << 32n) | end).toString()}`,
      }),
      (error) => error.code === "PLUGIN_DESCRIPTOR_MISMATCH",
    );
    await hostedPlugin();
  },
);

test("a describe cannot grow memory past memoryBytes", { skip }, async () => {
  const memoryBytes = 16 * 1024 * 1024;
  const json = JSON.stringify(DESCRIPTOR);
  const packed = (BigInt(json.length) << 32n).toString();
  const grow = "(drop (memory.grow (i32.const 1000)))";
  await assert.rejects(
    hostedPlugin({ describe: `${grow} unreachable`, options: { memoryBytes } }),
    (error) => error.code === "PLUGIN_LIMIT",
  );
  await hostedPlugin({
    describe: `${grow} i64.const ${packed}`,
    options: { memoryBytes },
  });
});

test(
  "a trap in describe or in the allocation is a PluginError",
  { skip },
  async () => {
    await assert.rejects(
      hostedPlugin({ describe: "unreachable" }),
      (error) =>
        error.code === "PLUGIN_TRAPPED" &&
        /describe failed: the plugin trapped/.test(error.message),
    );
    const trapping = await hostedPlugin({ alloc: "unreachable" });
    const extractor = trapping.extractor();
    await assert.rejects(
      extractor.begin(CONTEXT),
      (error) =>
        error.code === "PLUGIN_TRAPPED" && /trapped/.test(error.message),
    );
    const outside = await hostedPlugin({ alloc: "i32.const -16" });
    await assert.rejects(
      outside.extractor().begin(CONTEXT),
      (error) => error.code === "PLUGIN_TRAPPED",
    );
  },
);

const SLOTS = [
  { name: "model", supplied: { shape: "file", max_bytes: 8 } },
  { name: "vocab", supplied: { shape: "directory", required: false } },
];

/** A plugin whose `begin` fails with its context and whose `video` reads resource `name`. */
function readingPlugin(name, supplied, resources = SLOTS) {
  const bytes = new TextEncoder().encode(name);
  return hostedPlugin({
    resources,
    options: { supplied },
    fields: `(data (i32.const 60000) "${name}")`,
    begin: "local.get 0 local.get 1 call $fail i32.const 1",
    video: `(i32.wrap_i64 (call $size (i32.const 60000) (i32.const ${bytes.length})))
      local.set $i
      (call $read (i32.const 60000) (i32.const ${bytes.length}) (i32.const 131072) (local.get $i))`,
  });
}

const picked = (path, text) =>
  Object.defineProperty(
    new File([text], path.split("/").at(-1)),
    "webkitRelativePath",
    {
      value: path,
    },
  );

async function contextOf(plugin) {
  const error = await plugin
    .extractor()
    .begin(CONTEXT)
    .then(
      () => assert.fail("begin fails with its context"),
      (caught) => caught,
    );
  return JSON.parse(error.message);
}

test(
  "supplied files fill a plugin's slots as the native loaders fill them",
  { skip },
  async () => {
    const sha = (text) => createHash("sha256").update(text).digest("hex");
    const model = new File(["weights"], "model.onnx");
    const plugin = await readingPlugin("model", {
      model,
      vocab: [
        picked("pick/b.txt", "bb"),
        picked("pick/sub/a.txt", "a"),
        picked("pick/.hidden/c.txt", "c"),
        picked("pick/.d.txt", "d"),
      ],
    });
    assert.deepEqual((await contextOf(plugin)).supplied, {
      model: { shape: "file", files: [{ name: "model", bytes: 7 }] },
      vocab: {
        shape: "directory",
        files: [
          { name: "vocab/b.txt", bytes: 2 },
          { name: "vocab/sub/a.txt", bytes: 1 },
        ],
      },
    });
    const reads = await readingPlugin("vocab/sub/a.txt", {
      model,
      vocab: [picked("pick/sub/a.txt", "a")],
    });
    const extractor = reads.extractor();
    await extractor.begin(CONTEXT).catch(() => {});
    extractor.video(FRAME, {});
    assert.deepEqual(extractor.madeByPlugin().supplied, [
      { name: "vocab/sub/a.txt", sha256: sha("a"), bytes: 1 },
    ]);
    assert.equal(
      extractor.madeByPlugin().manifest_sha256,
      reads.manifestSha256,
    );
  },
);

test("a file is fetched from https or under the manifest, whatever the manifest's check says", async () => {
  const fetched = async (url) => {
    const manifest = {
      id: DESCRIPTOR.id,
      version: "0.1.0",
      abi: "alpha2-plugin/1",
      kind: "extractor",
      artifacts: [
        {
          target: "wasm32",
          type: "wasm",
          url,
          sha256: "0".repeat(64),
          bytes: 1,
        },
      ],
      descriptor: DESCRIPTOR,
    };
    const bytes = new TextEncoder().encode(JSON.stringify(manifest));
    const asked = [];
    const code = await loadPlugin(
      { parsePluginManifest: (text) => text },
      "http://localhost:8080/silence/1.0.0/manifest.json?v=1",
      createHash("sha256").update(bytes).digest("hex"),
      {
        fetch: async (address) => {
          asked.push(String(address));
          return asked.length === 1
            ? new Response(bytes)
            : new Response(null, { status: 404 });
        },
      },
    ).then(
      () => assert.fail("nothing loads"),
      (error) => error.code,
    );
    return [code, ...asked.slice(1)];
  };
  for (const url of [
    " http://other.example/a.wasm",
    "ht\ntp://other.example/a.wasm",
    "//other.example/a.wasm",
    "%2e%2e/a.wasm",
    ".%2E/a.wasm",
    "/a.wasm",
    "data:application/wasm,a",
  ])
    assert.deepEqual(await fetched(url), ["PLUGIN_LOAD_FAILED"], url);
  const directory = "http://localhost:8080/silence/1.0.0/";
  for (const [url, address] of [
    ["a.wasm", `${directory}a.wasm`],
    ["sub/../a%20b.wasm", `${directory}a%20b.wasm`],
    ["https://other.example/a%2eb.wasm", "https://other.example/a%2eb.wasm"],
  ])
    assert.deepEqual(await fetched(url), ["PLUGIN_FETCH_FAILED", address]);
});

test(
  "a second run of one object records only the files it read",
  { skip },
  async () => {
    const [vocab, model] = ["vocab/first.txt", "model"];
    for (const kind of ["extractor", "processor"]) {
      const plugin = await hostedPlugin({
        kind,
        resources: SLOTS,
        options: {
          supplied: {
            model: new File(["weights"], "model.onnx"),
            vocab: [picked("pick/first.txt", "one")],
          },
        },
        fields: `(data (i32.const 60000) "${vocab}${model}")`,
        video: `(if (result i32) (i64.eqz (local.get 0))
          (then (call $read (i32.const 60000) (i32.const ${vocab.length}) (i32.const 131072) (i32.const 3)))
          (else (call $read (i32.const ${60000 + vocab.length}) (i32.const ${model.length}) (i32.const 131072) (i32.const 7))))`,
      });
      const session = plugin[kind]();
      assert.deepEqual(session.madeByPlugin().supplied, []);
      const files = () =>
        session.madeByPlugin().supplied.map(({ name }) => name);
      await session.begin(CONTEXT);
      session.video(FRAME, {});
      session.end({});
      assert.deepEqual(files(), [vocab], kind);
      await session.begin(CONTEXT);
      assert.deepEqual(files(), [], kind);
      session.video({ ...FRAME, time: 1 }, {});
      session.end({});
      assert.deepEqual(files(), [model], kind);
    }
  },
);

test(
  "a directory handle fills a directory slot, walked in name order",
  { skip },
  async () => {
    const file = (text) => ({
      kind: "file",
      getFile: async () => new File([text], "f"),
    });
    const directory = (entries) => ({
      kind: "directory",
      async *entries() {
        yield* Object.entries(entries);
      },
    });
    const plugin = await readingPlugin("model", {
      model: new File(["w"], "m"),
      vocab: directory({
        z: file("zz"),
        a: directory({ b: file("b") }),
        ".git": file("x"),
      }),
    });
    assert.deepEqual((await contextOf(plugin)).supplied.vocab.files, [
      { name: "vocab/a/b", bytes: 1 },
      { name: "vocab/z", bytes: 2 },
    ]);
  },
);

test(
  "supplied files that do not fit a slot are refused with the native loaders' reasons",
  { skip },
  async () => {
    const model = new File(["weights"], "model.onnx");
    const refused = async (supplied, reason, slot = "model") =>
      assert.rejects(readingPlugin("model", supplied), (error) => {
        assert.equal(error.code, "PLUGIN_RESOURCE_INVALID", error.message);
        assert.deepEqual(error.details, { slot, reason });
        return true;
      });
    await refused({}, "missing");
    await refused({ model, other: model }, "unknown_slot", "other");
    await refused({ model: [picked("pick/a", "a")] }, "shape");
    await refused({ model, vocab: model }, "shape", "vocab");
    await refused({ model: new File(["123456789"], "m") }, "too_large");
    const deep = `pick/${"d/".repeat(9)}f`;
    await refused({ model, vocab: [picked(deep, "x")] }, "too_deep", "vocab");
    const long = `pick/${"n".repeat(512)}`;
    await refused(
      { model, vocab: [picked(long, "x")] },
      "name_too_long",
      "vocab",
    );
    const many = Array.from({ length: 1025 }, (_, index) =>
      picked(`pick/${index}`, ""),
    );
    await refused({ model, vocab: many }, "too_many_files", "vocab");
  },
);

test(
  "a supplied file past its slot's max_bytes or unreadable fails the call that reads it",
  { skip },
  async () => {
    const slots = [
      { name: "vocab", supplied: { shape: "directory", max_bytes: 2 } },
    ];
    const plugin = await readingPlugin(
      "vocab/big",
      { vocab: [picked("pick/big", "big")] },
      slots,
    );
    const extractor = plugin.extractor();
    await extractor.begin(CONTEXT).catch(() => {});
    assert.throws(
      () => extractor.video(FRAME, {}),
      (error) => {
        assert.equal(error.code, "PLUGIN_RESOURCE_INVALID");
        assert.deepEqual(error.details, { slot: "vocab", reason: "too_large" });
        return true;
      },
    );
    const unreadable = new File(["x"], "m");
    unreadable.arrayBuffer = async () => {
      throw new DOMException("the file changed", "NotReadableError");
    };
    const failing = await readingPlugin("model", { model: unreadable });
    await assert.rejects(failing.extractor().begin(CONTEXT), {
      code: "PLUGIN_FETCH_FAILED",
    });
  },
);

test(
  "a size query past a directory slot's max_bytes or the wasm read cap fails the call",
  { skip },
  async () => {
    const huge = picked("pick/huge", "x");
    Object.defineProperty(huge, "size", { value: 2 ** 31 + 1 });
    for (const [max_bytes, file, name] of [
      [2, picked("pick/big", "big"), "vocab/big"],
      [undefined, huge, "vocab/huge"],
    ]) {
      const length = new TextEncoder().encode(name).length;
      const plugin = await hostedPlugin({
        resources: [
          { name: "vocab", supplied: { shape: "directory", max_bytes } },
        ],
        options: { supplied: { vocab: [file] } },
        fields: `(data (i32.const 60000) "${name}")`,
        video: `(drop (call $size (i32.const 60000) (i32.const ${length}))) i32.const 0`,
      });
      const extractor = plugin.extractor();
      await extractor.begin(CONTEXT);
      assert.throws(
        () => extractor.video(FRAME, {}),
        (error) => {
          assert.equal(error.code, "PLUGIN_RESOURCE_INVALID", name);
          assert.deepEqual(error.details, {
            slot: "vocab",
            reason: "too_large",
          });
          return true;
        },
        name,
      );
    }
  },
);

test(
  "an oversized file of a directory slot is not read ahead and fails only the call that asks for it",
  { skip },
  async () => {
    const huge = picked("pick/huge", "x");
    let reads = 0;
    Object.defineProperties(huge, {
      size: { value: 2 ** 31 + 1 },
      arrayBuffer: {
        value: async () => {
          reads += 1;
          return new ArrayBuffer(1);
        },
      },
    });
    const plugin = await hostedPlugin({
      resources: [{ name: "vocab", supplied: { shape: "directory" } }],
      options: { supplied: { vocab: [huge, picked("pick/small", "ok")] } },
    });
    const extractor = plugin.extractor();
    await extractor.begin(CONTEXT);
    extractor.video(FRAME, {});
    assert.equal(reads, 0);
  },
);

test(
  "loadPlugin reports each pinned file as it arrives and gives the manifest's about",
  { skip },
  async () => {
    const progress = [];
    const chunked = (body) =>
      new Response(
        new ReadableStream({
          start(controller) {
            for (let at = 0; at < body.byteLength; at += 64)
              controller.enqueue(body.slice(at, at + 64));
            controller.close();
          },
        }),
      );
    const plugin = await hostedPlugin({
      about: { name: "Bounds", license: "MIT" },
      serve: chunked,
      options: { onProgress: (report) => progress.push(report) },
    });
    assert.deepEqual(plugin.about, { name: "Bounds", license: "MIT" });
    assert.ok(progress.length > 1, `${progress.length} reports`);
    assert.ok(
      progress.every(
        (report) => report.phase === "load" && report.file === "m.wasm",
      ),
    );
    const last = progress.at(-1);
    assert.equal(last.loaded, last.total);
    assert.ok(
      progress.every(
        (report, index) =>
          index === 0 || report.loaded > progress[index - 1].loaded,
      ),
    );
  },
);

test(
  "loadPlugin refuses a file once more bytes arrive than the manifest pins",
  { skip },
  async () => {
    let sent = 0;
    const endless = () =>
      new Response(
        new ReadableStream({
          pull(controller) {
            sent += 1024;
            controller.enqueue(new Uint8Array(1024));
          },
        }),
      );
    await assert.rejects(hostedPlugin({ serve: endless }), {
      code: "PLUGIN_HASH_MISMATCH",
      message: /m\.wasm is \d+ bytes or more/,
    });
    assert.ok(sent < 1024 * 1024, `${sent} bytes sent`);
  },
);

test(
  "aborting loadPlugin ends a download that waits and tells its source to stop",
  { skip },
  async () => {
    const reason = new Error("stopped");
    const stop = new AbortController();
    const told = [];
    await assert.rejects(
      hostedPlugin({
        serve: () =>
          new Response(
            new ReadableStream({
              pull() {
                setTimeout(() => stop.abort(reason));
                return new Promise(() => {});
              },
              cancel: (why) => void told.push(why),
            }),
          ),
        options: { signal: stop.signal },
      }),
      (error) => error.code === "PLUGIN_FETCH_FAILED" && error.cause === reason,
    );
    assert.deepEqual(told, [reason]);
  },
);

test(
  "loadPlugin checks the manifest before it fetches a file",
  { skip },
  async () => {
    let fetched = 0;
    await assert.rejects(
      hostedPlugin({
        about: { name: "Bounds\u0007" },
        serve: (body) => {
          fetched += 1;
          return new Response(body);
        },
      }),
      { code: "PLUGIN_LOAD_FAILED", message: /about\.name/ },
    );
    assert.equal(fetched, 0);
  },
);

test(
  "an artifact whose descriptor does not parse is refused as the native loaders refuse it",
  { skip },
  async () => {
    const cut = BigInt(JSON.stringify(DESCRIPTOR).length - 1) << 32n;
    await assert.rejects(hostedPlugin({ describe: `i64.const ${cut}` }), {
      name: "PluginError",
      code: "PLUGIN_DESCRIPTOR_MISMATCH",
      message: /^the artifact's descriptor does not parse: /,
    });
  },
);

test(
  "loadPlugin refuses the wasm features the native loader disables",
  { skip },
  async () => {
    const modules = {
      "relaxed SIMD": {
        fields: `(func (export "relaxed") (param v128 v128 v128) (result v128)
        (f32x4.relaxed_madd (local.get 0) (local.get 1) (local.get 2)))`,
      },
      "a second memory": { fields: "(memory $second 1)" },
      "64-bit memory": { memory: "i64 128" },
      "a table past 1,048,576 elements": { fields: "(table 1048577 funcref)" },
    };
    const refused = {};
    for (const [name, module] of Object.entries(modules)) {
      try {
        await hostedPlugin(module);
        refused[name] = "loaded";
      } catch (error) {
        refused[name] = error.code;
      }
    }
    assert.deepEqual(refused, {
      "relaxed SIMD": "PLUGIN_UNSUPPORTED_FEATURE",
      "a second memory": "PLUGIN_UNSUPPORTED_FEATURE",
      "64-bit memory": "PLUGIN_UNSUPPORTED_FEATURE",
      "a table past 1,048,576 elements": "PLUGIN_LIMIT",
    });
  },
);

test(
  "loadPlugin refuses atomics on a plain memory, exceptions and GC as the native loader does",
  { skip },
  async () => {
    const binaryen = (await import("binaryen")).default;
    const modules = {
      atomics: {
        features: binaryen.Features.Atomics,
        fields: `(func (export "atomic") (result i32) (i32.atomic.load (i32.const 0)))`,
      },
      exceptions: {
        features: binaryen.Features.ExceptionHandling,
        fields: `(func (export "caught") (block $out (try_table (catch_all $out) (nop))))`,
      },
      GC: {
        features: binaryen.Features.GC | binaryen.Features.ReferenceTypes,
        fields: `(func (export "gc") (drop (ref.null any)))`,
      },
    };
    for (const [name, module] of Object.entries(modules))
      await assert.rejects(
        hostedPlugin(module),
        {
          name: "PluginError",
          code: "PLUGIN_UNSUPPORTED_FEATURE",
          message: /plugins may not use/,
        },
        name,
      );
  },
);

test(
  "loadPlugin loads a module using SIMD128, bulk memory and reference types",
  { skip },
  async () => {
    const binaryen = (await import("binaryen")).default;
    const plugin = await hostedPlugin({
      features: binaryen.Features.BulkMemory | binaryen.Features.ReferenceTypes,
      fields: `(table 1 funcref)
      (func (export "simd") (result v128) (v128.const i32x4 0 0 0 0))
      (func (export "fill") (memory.fill (i32.const 60000) (i32.const 0) (i32.const 8)))
      (func (export "none") (result funcref) (ref.null func))`,
    });
    const extractor = plugin.extractor();
    await extractor.begin(CONTEXT);
    extractor.video(FRAME, {});
  },
);

test(
  "a memory that starts past memoryBytes fails the load with PLUGIN_LIMIT",
  { skip },
  async () => {
    const memoryBytes = 16 * 1024 * 1024;
    await assert.rejects(
      hostedPlugin({ memory: "257", options: { memoryBytes } }),
      {
        name: "PluginError",
        code: "PLUGIN_LIMIT",
        message: `the plugin needed more than ${memoryBytes} bytes of memory`,
      },
    );
    await hostedPlugin({ memory: "256", options: { memoryBytes } });
  },
);

test("a module's own smaller memory maximum is kept", { skip }, async (t) => {
  const warned = t.mock.method(console, "warn", () => {});
  const plugin = await hostedPlugin({
    memory: "128 130",
    options: { memoryBytes: 16 * 1024 * 1024 },
    fields: `(data (i32.const 60000) "two") (data (i32.const 60004) "three")`,
    video: `(if (i32.ne (memory.grow (i32.const 2)) (i32.const -1))
      (then (call $log (i32.const 1) (i32.const 60000) (i32.const 3))))
      (if (i32.ne (memory.grow (i32.const 1)) (i32.const -1))
      (then (call $log (i32.const 1) (i32.const 60004) (i32.const 5))))
      i32.const 0`,
  });
  const extractor = plugin.extractor();
  await extractor.begin(CONTEXT);
  extractor.video(FRAME, {});
  const lines = warned.mock.calls.map((call) => String(call.arguments[0]));
  assert.deepEqual(lines, ["plugin: two"]);
});

test("a call cannot grow memory past memoryBytes", { skip }, async (t) => {
  const warned = t.mock.method(console, "warn", () => {});
  const memoryBytes = 16 * 1024 * 1024;
  const plugin = await hostedPlugin({
    options: { memoryBytes },
    fields: `(data (i32.const 60000) "grown")`,
    video: `(if (i32.ne (memory.grow (i32.const 512)) (i32.const -1))
      (then (call $log (i32.const 1) (i32.const 60000) (i32.const 5))))
      i32.const 0`,
  });
  const extractor = plugin.extractor();
  await extractor.begin(CONTEXT);
  let outcome = "returned";
  try {
    extractor.video(FRAME, {});
  } catch (error) {
    outcome = error.code;
  }
  const grown = warned.mock.calls.some((call) =>
    String(call.arguments[0]).includes("grown"),
  );
  assert.equal(
    grown,
    false,
    `the call grew memory past ${memoryBytes} bytes, then ${outcome}`,
  );
});

test(
  "every packed wasm plugin passes the module check and compiles with its caps",
  { skip },
  async (t) => {
    const dir = process.env.ALPHA2_PLUGINS_DIR;
    if (!dir || !existsSync(join(dir, "first-party")))
      return t.skip(
        recordSkip({
          suite: suiteOf(import.meta.url),
          test: t.name,
          capability: "packed-plugins",
          reason: "ALPHA2_PLUGINS_DIR names no packed plugins",
        }),
      );
    const wasm = await binding();
    const checked = [];
    for (const group of ["first-party", "fixtures"]) {
      if (!existsSync(join(dir, group))) continue;
      for (const name of readdirSync(join(dir, group)).sort()) {
        const packed = prepackedPlugin(`${group}/${name}`, { native: false });
        if (packed === undefined) continue;
        const bytes = readFileSync(packed.artifact("wasm"));
        const module = await WebAssembly.compile(
          wasm.preparePluginModule(bytes, DEFAULT_PLUGIN_MEMORY_BYTES),
        );
        const exported = WebAssembly.Module.exports(module).map(
          (entry) => entry.name,
        );
        assert.ok(exported.includes("alpha2_abi"), `${group}/${name}`);
        checked.push(`${group}/${name}`);
      }
    }
    assert.ok(
      checked.some((name) => name.startsWith("first-party/")),
      checked.join(", "),
    );
  },
);

async function twoVideoCalls(video, fields = "") {
  const extractor = (await hostedPlugin({ video, fields })).extractor();
  await extractor.begin(CONTEXT);
  const taken = [];
  const out = { sample: (...args) => taken.push(args) };
  const outcomes = [];
  for (let time = 0; time < 2; time += 1) {
    try {
      extractor.video({ ...FRAME, time }, out);
      outcomes.push("ok");
    } catch (error) {
      outcomes.push(`${error.code}: ${error.message}`);
    }
  }
  return { taken, outcomes };
}

const watBytes = (bytes) =>
  [...bytes].map((byte) => `\\${byte.toString(16).padStart(2, "0")}`).join("");

const sampleRecord = (output, value) =>
  record(
    1,
    output,
    fields((w) => {
      w.i64(0);
      w.u32(1);
      w.u32(0);
      w.f32(value);
    }),
  );

const REFUSED = "(call $emit (i32.const 80000) (i32.const 8))";

test(
  "a refused batch fails the call whatever the plugin returns",
  { skip },
  async () => {
    const good = sampleRecord(0, 0.5);
    const control = await twoVideoCalls(
      `(call $emit (i32.const 90000) (i32.const ${good.length}))`,
      `(data (i32.const 90000) "${watBytes(good)}")`,
    );
    assert.deepEqual(control, {
      taken: [
        ["levels", 0, [0.5]],
        ["levels", 0, [0.5]],
      ],
      outcomes: ["ok", "ok"],
    });
    const unknown = "INVALID_EMIT: record 0: unknown record tag";
    for (const video of [`(drop ${REFUSED}) i32.const 0`, REFUSED])
      assert.deepEqual(await twoVideoCalls(video), {
        taken: [],
        outcomes: [unknown, unknown],
      });
    assert.deepEqual(
      (await twoVideoCalls("(call $emit (i32.const -8) (i32.const 8))"))
        .outcomes,
      Array(2).fill(
        "INVALID_EMIT: the records lie outside the module's memory",
      ),
    );
  },
);

test(
  "an emit after a refused one traps and ends with INVALID_EMIT",
  { skip },
  async () => {
    const { outcomes } = await twoVideoCalls(
      `(drop ${REFUSED}) (loop $l (drop ${REFUSED}) (br $l)) unreachable`,
    );
    assert.equal(outcomes[0], "INVALID_EMIT: record 0: unknown record tag");
  },
);

test(
  "a call is not blamed for the refused emit or the message of the call before",
  { skip },
  async () => {
    const { outcomes } = await twoVideoCalls(
      `(if (i64.eqz (local.get 0))
         (then
           (i32.store8 (i32.const 90000) (i32.const 120))
           (call $fail (i32.const 90000) (i32.const 1))
           (drop ${REFUSED})
           (return (i32.const 0))))
       i32.const 1`,
    );
    assert.deepEqual(outcomes, [
      "INVALID_EMIT: record 0: unknown record tag",
      "EXTRACTOR_FAILED: the plugin failed without saying why",
    ]);
  },
);

const wordRecord = (text) =>
  record(
    2,
    1,
    fields((w) => {
      w.i64(0);
      w.i64(1);
      w.u32(text.length);
      w.u32(0xffffffff);
      w.text(text);
    }),
  );

const samplesRecord = (values, lost = []) =>
  record(
    1,
    0,
    fields((w) => {
      w.i64(0);
      w.u32(values.length);
      for (let at = 0; at < Math.ceil(values.length / 32); at += 1)
        w.u32(lost[at] ?? 0);
      for (const value of values) w.f32(value);
    }),
  );

const scoredRecord = (score) =>
  record(
    3,
    2,
    fields((w) => {
      w.i64(0);
      w.i64(1);
      w.u32(1);
      w.f32(score);
      w.u32(0xffffffff);
    }),
  );

test("a call's emits are held to its outputs, their kinds and their caps", () => {
  const caps = [
    { name: "at", items: 3, kind: "sample" },
    { name: "said", items: 3, kind: "word" },
    { name: "quiet", items: 3, kind: "interval" },
  ];
  const outcome = (...batches) => {
    const collector = new EmitCollector(caps, 2000);
    const statuses = batches.map((batch) =>
      collector.emit(new Uint8Array(batch)),
    );
    const { records, refusal } = collector.take();
    assert.equal(refusal?.code, refusal && "INVALID_EMIT");
    return [statuses, records.length, refusal?.message];
  };
  const good = samplesRecord([1]);
  assert.deepEqual(outcome(good, [...good, ...good]), [[0, 0], 3, undefined]);
  assert.deepEqual(outcome(samplesRecord([Number.NaN], [1]))[0], [0]);
  assert.deepEqual(outcome(samplesRecord(Array(256).fill(0)))[0], [0]);
  assert.deepEqual(outcome(wordRecord("a".repeat(256)))[0], [0]);
  for (const [batch, reason] of [
    [
      sampleRecord(3, 0),
      "the plugin emitted to output 3, which it does not declare",
    ],
    [
      sampleRecord(1, 0),
      "the plugin emitted an incompatible record to word output said",
    ],
    [
      [...good, ...good, ...good],
      "the plugin emitted more than 3 items to output at in one call",
    ],
    [
      samplesRecord(Array(257).fill(0)),
      "record 0: a sample has more values than the host takes",
    ],
    [
      wordRecord("a".repeat(257)),
      "record 0: a text is longer than the host takes",
    ],
    [
      samplesRecord([1], [2]),
      "record 0: a lost mask marks a value past the count",
    ],
    [samplesRecord([Number.NaN]), "record 0: value 0 is not finite"],
    [
      scoredRecord(Number.POSITIVE_INFINITY),
      "record 0: the score is not finite",
    ],
    [
      record(1, 0, new Uint8Array(2001)),
      "the plugin emitted more than 2000 bytes in one call",
    ],
  ])
    assert.deepEqual(outcome(good, batch, good), [[0, 1, 1], 1, reason]);
});

test("a call after a refused one starts with nothing counted", () => {
  const collector = new EmitCollector([
    { name: "at", items: 1, kind: "sample" },
  ]);
  const good = new Uint8Array(samplesRecord([1]));
  assert.deepEqual([collector.emit(good), collector.emit(good)], [0, 1]);
  collector.take();
  assert.equal(collector.emit(good), 0);
  assert.equal(collector.take().refusal, undefined);
});

const codeOf = (run) =>
  run.then(
    () => "ok",
    (error) => `${error.code}: ${error.message.split("\n")[0]}`,
  );

test(
  "a module that fails while it is instantiated rejects with PLUGIN_LOAD_FAILED",
  { skip },
  async () => {
    const started = (body) => `(func $f ${body}) (start $f)`;
    assert.equal(await codeOf(hostedPlugin({ fields: started("") })), "ok");
    const failed =
      "PLUGIN_LOAD_FAILED: the module did not start: RuntimeError: unreachable";
    assert.equal(
      await codeOf(hostedPlugin({ fields: started("unreachable") })),
      failed,
    );
    assert.equal(
      await codeOf(
        hostedPlugin({
          abi: '(func (export "alpha2_abi") (result i32) unreachable)',
        }),
      ),
      failed,
    );
  },
);

test(
  "a module that is not one of the plugin ABI is refused when it is loaded",
  { skip },
  async () => {
    for (const [change, refusal] of [
      [
        { abi: '(func (export "alpha2_abi") (result i32) i32.const 2)' },
        "PLUGIN_ABI_UNSUPPORTED: the module implements alpha2-plugin/2",
      ],
      [
        { abi: '(global (export "alpha2_abi") i32 (i32.const 1))' },
        "PLUGIN_LOAD_FAILED: the module does not export the function alpha2_abi",
      ],
      [
        { videoExport: "other" },
        "PLUGIN_LOAD_FAILED: the module does not export the function alpha2_video",
      ],
      [
        { emit: "(func $emit (param i32) (result i32))" },
        "PLUGIN_LOAD_FAILED: the module's import emit has another type than alpha2-plugin/1",
      ],
      [
        { emit: "(global $emit i32)" },
        "PLUGIN_UNSUPPORTED_FEATURE: the module imports alpha2.emit; plugins import only the alpha2 host functions",
      ],
    ])
      assert.equal(await codeOf(hostedPlugin(change)), refusal);
  },
);

async function videoCodes(video, change = {}) {
  const extractor = (await hostedPlugin({ video, ...change })).extractor();
  await extractor.begin(CONTEXT);
  const codes = [];
  for (let time = 0; time < 2; time += 1)
    codes.push(
      await codeOf((async () => extractor.video({ ...FRAME, time }, {}))()),
    );
  return codes.map((code) => code.split(":")[0]);
}

const orTrap = (grow) =>
  `(if (i32.eq ${grow} (i32.const -1)) (then unreachable)) i32.const 0`;
const growMemory = (pages) => `(memory.grow (i32.const ${pages}))`;
const growTable = (elements) =>
  `(table.grow $t (ref.null func) (i32.const ${elements}))`;

test(
  "a trap after a growth the caps refused ends with PLUGIN_LIMIT, any other with PLUGIN_TRAPPED",
  { skip },
  async () => {
    const options = { memoryBytes: 16 * 1024 * 1024 };
    const table = {
      fields: "(table $t 1 funcref) (table $u 1000000 funcref)",
    };
    for (const [name, video, change, codes] of [
      ["a trap", "unreachable", {}, ["PLUGIN_TRAPPED", "PLUGIN_TRAPPED"]],
      ["growth that fits", orTrap(growMemory(16)), { options }, ["ok", "ok"]],
      [
        "growth past the cap",
        orTrap(growMemory(200)),
        { options },
        ["PLUGIN_LIMIT", "PLUGIN_LIMIT"],
      ],
      [
        "growth past the module's own maximum",
        orTrap(growMemory(2)),
        { options, memory: "128 129" },
        ["PLUGIN_TRAPPED", "PLUGIN_TRAPPED"],
      ],
      ["elements that fit", orTrap(growTable(10)), table, ["ok", "ok"]],
      [
        "elements past the bound of all tables",
        orTrap(growTable(48_600)),
        table,
        ["PLUGIN_LIMIT", "PLUGIN_LIMIT"],
      ],
      [
        "a trap in the call after a refused growth",
        `(if (i64.eqz (local.get 0))
           (then (drop ${growMemory(200)}) (return (i32.const 0))))
         unreachable`,
        { options },
        ["ok", "PLUGIN_TRAPPED"],
      ],
    ])
      assert.deepEqual(await videoCodes(video, change), codes, name);
  },
);

test(
  "an ABI export that traps after a refused growth ends with PLUGIN_LIMIT",
  { skip },
  async () => {
    const code = await codeOf(
      hostedPlugin({
        options: { memoryBytes: 16 * 1024 * 1024 },
        abi: `(func (export "alpha2_abi") (result i32) ${orTrap(growMemory(200))})`,
      }),
    );
    assert.equal(
      code,
      "PLUGIN_LIMIT: the plugin needed more than 16777216 bytes of memory",
    );
  },
);

test(
  "an extractor made with other params than the request's is refused",
  { skip },
  async () => {
    const plugin = await hostedPlugin();
    const extractor = plugin.extractor({ level: 1 });
    await assert.rejects(extractor.begin({ ...CONTEXT, params: {} }), {
      code: "INVALID_INPUT",
      message: "the plugin was made with other params than the request's",
    });
    await extractor.begin({ ...CONTEXT, params: { level: 1 } });
    await plugin.extractor().begin({ ...CONTEXT, params: { level: 2 } });
  },
);

async function abortedInDownload(options) {
  const controller = new AbortController();
  const plugin = await hostedPlugin({
    resources: [
      {
        name: "model",
        url: "model.bin",
        sha256: "0".repeat(64),
        bytes: 4,
        lazy: true,
      },
    ],
    serve: (body) => {
      if (body !== undefined) return new Response(body);
      setImmediate(() => controller.abort(new Error("closed")));
      return new Promise(() => {});
    },
  });
  return codeOf(
    runExtractor(
      {
        binding: await binding(),
        project: {
          schema_version: 1,
          id: "p",
          name: "P",
          settings: {
            width: 64,
            height: 36,
            frame_rate: { num: 30, den: 1 },
            sample_rate: 48_000,
          },
          sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
          timeline: { tracks: [] },
        },
        media: { v: new Blob([]) },
        signal: controller.signal,
        request: {
          extractor: DESCRIPTOR.id,
          version: 1,
          input: {
            from: "source",
            source_id: "v",
            range: { start: 0, end: 8_000 },
          },
          outputs: { levels: "d" },
        },
      },
      plugin.extractor({}, options?.(controller.signal)),
    ),
  );
}

test(
  "an abort during a lazy download ends runExtractor with ABORTED",
  { skip },
  async () => {
    const cancelled = "ABORTED: the extraction was cancelled";
    assert.equal(await abortedInDownload(), cancelled);
    assert.equal(await abortedInDownload((signal) => ({ signal })), cancelled);
  },
);
