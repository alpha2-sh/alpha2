// WebKit behavior: Safari before 26 has no AudioEncoder, and Safari 26's storage estimate never
// drops after a delete, so `quota - usage` can be near zero on a mostly empty disk.
import test from "node:test";
import assert from "node:assert/strict";

import { isRetryableFailure } from "alpha2/export-retry";
import { wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);

const { openExportOutput, sweepStaleExports } =
  await import("../dist/browser/runtime/output.js");
import { FakeLocks } from "./support/fake-locks.mjs";
const { chooseAudioCodec, exportTimeline } = skip
  ? {}
  : await import("../dist/browser/runtime/exporter.js");

const GB = 1e9;

/** In-memory OPFS; `createWritable` swaps the file in on close, as browsers do. */
function memoryDirectory({ refuseWrites = false } = {}) {
  const files = new Map();
  const handle = (name) => ({
    kind: "file",
    name,
    async getFile() {
      return new File([files.get(name) ?? new Uint8Array()], name);
    },
    async createWritable() {
      let aside = new Uint8Array();
      return {
        async write(chunk) {
          if (refuseWrites)
            throw new DOMException(
              "The quota has been exceeded.",
              "QuotaExceededError",
            );
          const end = chunk.position + chunk.data.byteLength;
          if (end > aside.byteLength) {
            const grown = new Uint8Array(end);
            grown.set(aside);
            aside = grown;
          }
          aside.set(chunk.data, chunk.position);
        },
        async close() {
          files.set(name, aside);
        },
        async abort() {},
      };
    },
  });
  return {
    files,
    async getFileHandle(name, { create = false } = {}) {
      if (!files.has(name)) {
        if (!create)
          throw new DOMException(`${name} not found`, "NotFoundError");
        files.set(name, new Uint8Array());
      }
      return handle(name);
    },
    async removeEntry(name) {
      if (!files.delete(name))
        throw new DOMException(`${name} not found`, "NotFoundError");
    },
    async *entries() {
      for (const name of [...files.keys()]) yield [name, handle(name)];
    },
  };
}

function page(exports, estimate, locks) {
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      ...(locks ? { locks } : {}),
      storage: {
        async estimate() {
          return estimate;
        },
        async getDirectory() {
          return {
            async getDirectoryHandle(name) {
              assert.equal(name, "alpha2-exports");
              return exports;
            },
          };
        },
      },
    },
  });
}

const LONG_EXPORT = {
  jobId: "job",
  name: "Project.mp4",
  durationSeconds: 600,
  videoBitrate: 20_000_000,
  audioBitrate: 0,
};

/**
 * WebKit after some writes: 60 % of a 256 GB disk, with usage counting writes since the last scan.
 */
const WEBKIT_INFLATED = { quota: 150 * GB, usage: 149 * GB };

test("a storage estimate that says the origin is nearly full does not refuse an export", async () => {
  const exports = memoryDirectory();
  page(exports, WEBKIT_INFLATED);
  const output = await openExportOutput(LONG_EXPORT);
  assert.equal(output.mode, "opfs");
  assert.deepEqual(output.storageEstimate, {
    quotaBytes: WEBKIT_INFLATED.quota,
    usageBytes: WEBKIT_INFLATED.usage,
    neededBytes: Math.ceil(output.estimatedBytes * 1.5),
    belowEstimate: true,
  });
  const writer = output.destination.writable.getWriter();
  await writer.write({
    type: "write",
    position: 0,
    data: new Uint8Array([1, 2, 3]),
  });
  await writer.close();
  const artifact = await output.finish({ kind: "stream", bytes: 3 });
  assert.equal(artifact.kind, "file");
  assert.equal(artifact.file.size, 3);
  await artifact.release();
  assert.equal(exports.files.size, 0);
});

test("the temporary file and the artifact are named and typed for the export's container", async () => {
  const exports = memoryDirectory();
  page(exports, {});
  const output = await openExportOutput({
    ...LONG_EXPORT,
    name: "Project.webm",
    container: "webm",
  });
  const [temporary] = [...exports.files.keys()];
  assert.match(temporary, /^\d+-job\.webm$/);
  const artifact = await finished(output);
  assert.equal(artifact.name, "Project.webm");
  assert.equal(artifact.file.type, "video/webm");
  await artifact.release();

  const memory = await openExportOutput({
    jobId: "small",
    name: "Project.mov",
    container: "mov",
    target: { kind: "memory" },
    durationSeconds: 1,
    videoBitrate: 1_000_000,
    audioBitrate: 0,
  });
  const blob = await memory.finish({
    kind: "memory",
    buffer: new ArrayBuffer(3),
  });
  assert.equal(blob.blob.type, "video/quicktime");

  for (const [container, extension, type] of [
    ["mp4", "m4a", "audio/mp4"],
    ["wav", "wav", "audio/wav"],
    ["webm", "webm", "audio/webm"],
  ]) {
    const sound = await openExportOutput({
      ...LONG_EXPORT,
      jobId: `sound-${container}`,
      name: `Project.${extension}`,
      container,
      audioOnly: true,
    });
    assert.ok(
      [...exports.files.keys()].some((name) =>
        name.endsWith(`-sound-${container}.${extension}`),
      ),
      container,
    );
    const written = await finished(sound);
    assert.equal(written.name, `Project.${extension}`);
    assert.equal(written.file.type, type);
    await written.release();
  }
  const plain = await openExportOutput({
    ...LONG_EXPORT,
    target: { kind: "memory" },
    durationSeconds: 1,
  });
  assert.equal(
    (await plain.finish({ kind: "memory", buffer: new ArrayBuffer(1) })).blob
      .type,
    "video/mp4",
  );
});

test("an estimate with room is reported as such, and a page without one reports none", async () => {
  page(memoryDirectory(), { quota: 150 * GB, usage: 1 * GB });
  const roomy = await openExportOutput(LONG_EXPORT);
  assert.equal(roomy.storageEstimate.belowEstimate, false);
  await roomy.abort(new Error("done"));

  page(memoryDirectory(), {});
  const unknown = await openExportOutput(LONG_EXPORT);
  assert.equal(unknown.mode, "opfs");
  assert.equal(unknown.storageEstimate, null);
  await unknown.abort(new Error("done"));
});

test("a write the storage refuses fails the export as STORAGE_QUOTA_EXCEEDED, and its file is removed", async () => {
  const exports = memoryDirectory({ refuseWrites: true });
  page(exports, WEBKIT_INFLATED);
  const output = await openExportOutput(LONG_EXPORT);
  assert.equal(exports.files.size, 1);
  const writer = output.destination.writable.getWriter();
  const refused = await writer
    .write({ type: "write", position: 0, data: new Uint8Array(16) })
    .then(
      () => null,
      (error) => error,
    );
  assert.equal(refused?.failure?.code, "STORAGE_QUOTA_EXCEEDED");
  assert.equal(refused.failure.phase, "publish");
  assert.equal(isRetryableFailure(refused.failure), false);
  await output.abort(refused);
  assert.equal(exports.files.size, 0);
});

function audioEncoder(codecs) {
  if (codecs === null) {
    delete globalThis.AudioEncoder;
    return;
  }
  globalThis.AudioEncoder = class {
    static async isConfigSupported(config) {
      return {
        supported: codecs.some((entry) => {
          const [codec, rates] = Array.isArray(entry) ? entry : [entry];
          return (
            config.codec.startsWith(codec) &&
            (rates === undefined || rates.includes(config.sampleRate))
          );
        }),
        config,
      };
    }
    close() {}
  };
}

// mediabunny caches each support answer by configuration, bitrate included, so each call asks at a
// bitrate of its own.
let nextBitrate = 128_000;
const freshBitrate = () => ({ bitrate: nextBitrate++ });

test(
  "AAC is chosen where the browser encodes it, Opus where it encodes only Opus",
  { skip },
  async () => {
    try {
      audioEncoder(["mp4a", "opus"]);
      assert.deepEqual(await chooseAudioCodec(48_000, freshBitrate()), {
        codec: "aac",
        sampleRate: 48_000,
      });
      audioEncoder(["opus"]);
      assert.deepEqual(await chooseAudioCodec(44_100, freshBitrate()), {
        codec: "opus",
        sampleRate: 48_000,
      });
    } finally {
      audioEncoder(null);
    }
  },
);

test(
  "the audio codec is chosen among the container's, or is the one asked for",
  { skip },
  async () => {
    try {
      audioEncoder(["mp4a", "opus"]);
      for (const [container, codec] of [
        ["mp4", "aac"],
        ["mkv", "aac"],
        ["mov", "aac"],
        ["webm", "opus"],
      ])
        assert.equal(
          (await chooseAudioCodec(48_000, freshBitrate(), { container })).codec,
          codec,
          container,
        );
      assert.equal(
        (
          await chooseAudioCodec(48_000, freshBitrate(), {
            container: "mp4",
            codec: "opus",
          })
        ).codec,
        "opus",
      );
      // Firefox on Linux has no AAC encoder. MKV falls back to Opus; MOV has no alternative, and an
      // AAC requested by name is not swapped for another codec.
      audioEncoder(["opus"]);
      assert.equal(
        (await chooseAudioCodec(48_000, freshBitrate(), { container: "mkv" }))
          .codec,
        "opus",
      );
      for (const request of [
        { container: "mov" },
        { container: "mp4", codec: "aac" },
      ])
        await assert.rejects(
          chooseAudioCodec(48_000, freshBitrate(), request),
          (error) =>
            error.failure?.code === "INVALID_INPUT" &&
            error.failure.phase === "prepare" &&
            new RegExp(
              `cannot encode audio for ${request.container} \\(AAC,`,
            ).test(error.failure.message),
        );
    } finally {
      audioEncoder(null);
    }
  },
);

test(
  "a project rate the browser's encoder does not take is exported at the rate a native host would pick",
  { skip },
  async () => {
    try {
      // Chrome on macOS: AAC at 44.1 and 48 kHz only. The mix converts to the next rate up, or to the
      // highest below.
      audioEncoder([["mp4a", [44_100, 48_000]]]);
      assert.deepEqual(await chooseAudioCodec(22_051, freshBitrate()), {
        codec: "aac",
        sampleRate: 44_100,
      });
      assert.deepEqual(await chooseAudioCodec(96_001, freshBitrate()), {
        codec: "aac",
        sampleRate: 48_000,
      });
      audioEncoder([["opus", [8_000, 12_000, 16_000, 24_000, 48_000]]]);
      assert.deepEqual(await chooseAudioCodec(22_052, freshBitrate()), {
        codec: "opus",
        sampleRate: 48_000,
      });
    } finally {
      audioEncoder(null);
    }
  },
);

test(
  "an export with audio is refused before it renders where the browser can encode no audio",
  { skip },
  async () => {
    for (const [encoder, sampleRate] of [
      [null, 32_000],
      [[], 24_000],
    ]) {
      audioEncoder(encoder);
      try {
        await assert.rejects(
          chooseAudioCodec(sampleRate, freshBitrate()),
          (error) =>
            error.failure?.code === "INVALID_INPUT" &&
            error.failure.phase === "prepare" &&
            !isRetryableFailure(error.failure) &&
            /cannot encode audio/.test(error.failure.message),
        );
        let opened = false;
        await assert.rejects(
          exportTimeline({
            engine: {},
            project: { sources: [{ id: "voice", kind: "audio" }] },
            doc: {
              settings: {
                width: 64,
                height: 36,
                fpsNum: 30,
                fpsDen: 1,
                sampleRate: sampleRate + 1,
              },
            },
            library: { get: () => ({ hasAudio: true }) },
            range: { start: 0, end: 1 },
            options: { includeAudio: true, audioQuality: freshBitrate() },
            openOutput: async () => {
              opened = true;
              throw new Error("opened the output");
            },
          }),
          (error) => error.failure?.code === "INVALID_INPUT",
        );
        assert.equal(opened, false);
      } finally {
        audioEncoder(null);
      }
    }
  },
);

async function finished(output) {
  const writer = output.destination.writable.getWriter();
  await writer.write({
    type: "write",
    position: 0,
    data: new Uint8Array([1, 2, 3]),
  });
  await writer.close();
  return output.finish({ kind: "stream", bytes: 3 });
}

const DAY = 24 * 60 * 60 * 1000;

test("a sweep removes only a temporary export no page holds, however old a held one is", async () => {
  const exports = memoryDirectory();
  const locks = new FakeLocks();
  page(exports, {}, locks);
  const kept = await finished(
    await openExportOutput({ ...LONG_EXPORT, jobId: "kept" }),
  );
  const [keptName] = [...exports.files.keys()];
  const closed = `${Date.now() - 3 * DAY}-closed.mp4`;
  exports.files.set(closed, new Uint8Array(4));
  exports.files.set("notes.txt", new Uint8Array(1));
  assert.deepEqual(await sweepStaleExports(Date.now() + 2 * DAY), [closed]);
  assert.deepEqual(
    [...exports.files.keys()].sort(),
    [keptName, "notes.txt"].sort(),
  );
  assert.equal((await kept.file.arrayBuffer()).byteLength, 3);
  await kept.release();
  assert.deepEqual([...exports.files.keys()], ["notes.txt"]);
  assert.deepEqual(await sweepStaleExports(Date.now() + 2 * DAY), []);
});

test("without Web Locks a sweep goes by age alone", async () => {
  const exports = memoryDirectory();
  page(exports, {});
  const old = `${Date.now() - 2 * DAY}-gone.mp4`;
  const recent = `${Date.now()}-recent.mp4`;
  exports.files.set(old, new Uint8Array(1));
  exports.files.set(recent, new Uint8Array(1));
  assert.deepEqual(await sweepStaleExports(), [old]);
  assert.deepEqual([...exports.files.keys()], [recent]);
});
