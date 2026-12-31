// Node has no media element; a stand-in reports what Chrome reports, and the container is read as
// the browser's import reads it.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import {
  ALL_FORMATS,
  BufferSource,
  CustomVideoDecoder,
  Input,
  VideoSample,
  registerDecoder,
} from "mediabunny";

import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const audioTest = testUnless(skip);
if (!skip) {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
}

const corpus = new URL("../../../../tests/corpus/", import.meta.url);

let element = { duration: Infinity, videoWidth: 0, videoHeight: 0 };

/**
 * Fires what Chrome fires once loading starts: `loadeddata` for playable media, sound alone
 * included, `error` for media its pipeline refuses, and nothing for an element that never loads
 * (`silent`). `clone` is what `cloneNode` gives, `"error"` by default.
 */
class FakeVideo extends EventTarget {
  constructor(props = element) {
    super();
    const { clone = "error", ...rest } = props;
    Object.assign(this, rest);
    this.cloneBehaviour = clone;
    this.loads = 0;
    this.fetches = 0;
    made.push(this);
  }
  #fire() {
    this.fetches += 1;
    setTimeout(() => {
      if (this.silent) return;
      const type = this.error ? "error" : "loadeddata";
      (type === "error" ? this.onerror : this.onloadeddata)?.();
      this.dispatchEvent(new Event(type));
    }, 0);
  }
  set src(value) {
    this._src = value;
    if (this.preload !== "none") this.#fire();
  }
  get src() {
    return this._src;
  }
  set currentTime(_seconds) {
    setTimeout(() => this.dispatchEvent(new Event("seeked")), 0);
  }
  cloneNode() {
    const behaviour = this.cloneBehaviour;
    const clone = new FakeVideo({
      ...element,
      clone: "error",
      silent: behaviour === "silent",
      error: behaviour === "error" ? { code: 4, message: "refused" } : null,
    });
    clone._src = this._src;
    return clone;
  }
  removeAttribute(name) {
    if (name === "src") this._src = undefined;
  }
  pause() {}
  load() {
    this.loads += 1;
    if (this._src !== undefined) this.#fire();
  }
}
const made = [];
globalThis.document = {
  createElement: (kind) =>
    kind === "video"
      ? new FakeVideo()
      : {
          getContext: () => ({
            drawImage: (image) => drawn.push(image),
            translate() {},
            rotate() {},
            scale() {},
          }),
          toDataURL: () => "data:",
        },
};
const drawn = [];

const { AssetLibrary } = await import("../dist/browser/runtime/assets.js");

const file = async (name, as, type) =>
  new File([await readFile(new URL(name, corpus))], as, { type });

audioTest(
  "a video whose element reports no end records the container's length",
  async () => {
    // A WebM written in chunks by MediaRecorder has no Duration, so Chrome reports +Infinity.
    element = { duration: Infinity, videoWidth: 64, videoHeight: 36 };
    const library = new AssetLibrary();
    const asset = await library.importFile(
      await file("h264-bt709-copy.mp4", "recording.mp4", "video/mp4"),
    );
    assert.equal(asset.kind, "video");
    assert.ok(
      Number.isFinite(asset.duration) && asset.duration > 0.5,
      `duration ${asset.duration}`,
    );
    library.dispose();
  },
);

audioTest("sound alone in a video container imports as audio", async () => {
  // The browser types by extension: an AAC voice-over saved as .mp4 is `video/mp4`.
  element = { duration: 1, videoWidth: 0, videoHeight: 0 };
  const library = new AssetLibrary();
  const asset = await library.importFile(
    await file("audio-only-aac-priming.m4a", "voiceover.mp4", "video/mp4"),
  );
  assert.equal(asset.kind, "audio");
  assert.equal(asset.hasAudio, true);
  assert.equal(asset.width, undefined, "no picture size is made up");
  assert.ok(asset.duration > 0, `duration ${asset.duration}`);
  library.dispose();
});

class TestVideoFrame {
  constructor(source, init = {}) {
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.format =
      "format" in init
        ? init.format
        : "format" in source
          ? source.format
          : "I420";
    this.codedWidth = this.displayWidth = source.codedWidth ?? 64;
    this.codedHeight = this.displayHeight = source.codedHeight ?? 36;
    this.colorSpace = {};
    this.closed = false;
  }
  allocationSize() {
    if (this.format === null)
      throw new DOMException("opaque frame", "NotSupportedError");
    return this.codedWidth * this.codedHeight * 1.5;
  }
  clone() {
    return new TestVideoFrame(this);
  }
  close() {
    this.closed = true;
  }
}
globalThis.VideoFrame = TestVideoFrame;

/**
 * The stand-in H.264 decoder: `"decodes"` every packet, `"opaque"` gives frames with no format,
 * `"fails"` on the first packet though that packet alone decodes, `"claims"` a config it decodes no
 * packet of, or `"unsupported"` refuses the config.
 */
const webCodecs = { mode: "unsupported" };

const decodes = { count: 0 };

class StandInDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return webCodecs.mode !== "unsupported" && codec === "avc";
  }
  init() {}
  decode(packet) {
    decodes.count += 1;
    if (webCodecs.mode === "fails" || webCodecs.mode === "claims") {
      this.onError(new DOMException("Decoding error.", "EncodingError"));
      return;
    }
    this.onSample(
      new VideoSample(
        new TestVideoFrame(
          {},
          {
            timestamp: Math.round(packet.timestamp * 1e6),
            duration: Math.round(packet.duration * 1e6),
            ...(webCodecs.mode === "opaque" ? { format: null } : {}),
          },
        ),
      ),
    );
  }
  flush() {}
  close() {}
}
registerDecoder(StandInDecoder);

async function withVideoDecoder(mode, body) {
  webCodecs.mode = mode;
  globalThis.EncodedVideoChunk = class {};
  globalThis.VideoDecoder = class {
    static isConfigSupported = async (config) => ({ supported: false, config });
    #callbacks;
    constructor(callbacks) {
      this.#callbacks = callbacks;
    }
    configure() {}
    decode() {
      if (mode === "claims")
        this.#callbacks.error(new DOMException("Failed", "EncodingError"));
      else this.#callbacks.output({ close() {} });
    }
    flush() {
      return Promise.resolve();
    }
    close() {}
  };
  try {
    return await body();
  } finally {
    webCodecs.mode = "unsupported";
    delete globalThis.EncodedVideoChunk;
    delete globalThis.VideoDecoder;
  }
}

const pipelineError = {
  code: 3,
  message: "PipelineStatus::PIPELINE_ERROR_DECODE: VDA Error 4",
};

audioTest(
  "a video WebCodecs decodes imports without its media element fetching it",
  async () => {
    element = {
      duration: NaN,
      videoWidth: 0,
      videoHeight: 0,
      error: pipelineError,
    };
    const bytes = await readFile(new URL("h264-bt709-copy.mp4", corpus));
    const input = new Input({
      source: new BufferSource(bytes),
      formats: ALL_FORMATS,
    });
    const track = await input.getPrimaryVideoTrack();
    const expected = {
      width: track.displayWidth,
      height: track.displayHeight,
      duration: await input.computeDuration(),
    };
    input.dispose();
    const library = new AssetLibrary();
    drawn.length = 0;
    made.length = 0;
    const asset = await withVideoDecoder("decodes", async () =>
      library.importFile(
        new File([bytes], "trimmed.mp4", { type: "video/mp4" }),
      ),
    );
    assert.equal(asset.kind, "video");
    assert.equal(made.length, 1);
    assert.equal(asset.video, made[0], "kept for a later element seek");
    assert.equal(asset.video.preload, "none");
    assert.equal(asset.video.fetches, 0);
    assert.equal(drawn.length, 1, "a thumbnail of the decoded picture");
    assert.ok(drawn[0] instanceof TestVideoFrame && drawn[0].closed);
    assert.deepEqual(
      { width: asset.width, height: asset.height, duration: asset.duration },
      expected,
    );
    library.dispose();
  },
);

audioTest(
  "media error text is not shown to the user, and a video this browser cannot decode is unsupported with DECODE_UNAVAILABLE",
  async () => {
    element = {
      duration: NaN,
      videoWidth: 0,
      videoHeight: 0,
      error: pipelineError,
    };
    const library = new AssetLibrary();
    const imported = await file(
      "h264-bt709-copy.mp4",
      "broken.mp4",
      "video/mp4",
    );
    await withVideoDecoder("unsupported", () =>
      assert.rejects(library.importFile(imported), (error) => {
        assert.equal(error.code, "unsupported_media");
        assert.match(
          error.message,
          /^Cannot read broken\.mp4 as video: this browser cannot decode H\.264 video/,
        );
        assert.doesNotMatch(error.message, /PIPELINE|VDA/);
        assert.equal(error.cause.code, "DECODE_UNAVAILABLE");
        assert.equal(error.cause.facts.kind, "video");
        assert.match(error.cause.facts.codec, /^avc1\./);
        assert.equal(error.cause.cause, pipelineError);
        return true;
      }),
    );
    library.dispose();
  },
);

test("hdr source without planes is refused at import with a typed cause", async () => {
  // Chrome on a Mac decodes some HLG streams only to opaque hardware frames with no software
  // decoder, so the file is refused by name at import.
  element = { duration: 0.2, videoWidth: 64, videoHeight: 48 };
  const library = new AssetLibrary();
  const imported = await file("hdr-hlg.mp4", "clip.mp4", "video/mp4");
  await withVideoDecoder("opaque", () =>
    assert.rejects(library.importFile(imported), (error) => {
      assert.equal(error.code, "unsupported_media");
      assert.equal(error.cause?.code, "PLANAR_DECODE_UNAVAILABLE");
      assert.equal(error.cause.facts.transfer, "hlg");
      assert.equal(error.cause.facts.softwareDecoder, "none");
      assert.match(
        error.message,
        /^clip\.mp4 is HDR video \(H\.264, 10-bit, HLG\)/,
      );
      assert.equal(error.failureCode, "INVALID_INPUT");
      return true;
    }),
  );
  const asset = await withVideoDecoder("decodes", () =>
    library.importFile(imported),
  );
  assert.equal(asset.kind, "video");
  library.dispose();
});

test("an hdr source without planes imports for a degraded preview when the library takes one", async () => {
  element = { duration: 0.2, videoWidth: 64, videoHeight: 48 };
  const library = new AssetLibrary({ hdrWithoutPlanes: "preview-degraded" });
  const imported = await file("hdr-hlg.mp4", "clip.mp4", "video/mp4");
  const asset = await withVideoDecoder("opaque", () =>
    library.importFile(imported),
  );
  assert.equal(asset.kind, "video");
  assert.equal(asset.planarDecode, "unavailable");
  await withVideoDecoder("unsupported", () =>
    assert.rejects(library.importFile(imported), { code: "unsupported_media" }),
  );
  assert.throws(
    () => new AssetLibrary({ hdrWithoutPlanes: "export" }),
    RangeError,
  );
  library.dispose();
});

audioTest(
  "a video the media element refuses and WebCodecs claims but cannot decode is refused naming both",
  async () => {
    element = {
      duration: NaN,
      videoWidth: 0,
      videoHeight: 0,
      error: pipelineError,
    };
    const library = new AssetLibrary();
    const imported = await file(
      "h264-bt709-copy.mp4",
      "damaged.mp4",
      "video/mp4",
    );
    await withVideoDecoder("fails", () =>
      assert.rejects(
        library.importFile(imported),
        (error) =>
          error.code === "unreadable_media" &&
          !/PIPELINE_ERROR_DECODE/.test(error.message) &&
          /WebCodecs failed too/.test(error.message),
      ),
    );
    library.dispose();
  },
);

audioTest(
  "a video WebCodecs claims but cannot decode, and the media element does not support, is unsupported",
  async () => {
    element = {
      duration: NaN,
      videoWidth: 0,
      videoHeight: 0,
      error: { code: 4, message: "DEMUXER_ERROR_NO_SUPPORTED_STREAMS" },
    };
    const library = new AssetLibrary();
    const imported = await file(
      "h264-bt709-copy.mp4",
      "claimed.mp4",
      "video/mp4",
    );
    await withVideoDecoder("claims", () =>
      assert.rejects(library.importFile(imported), (error) => {
        assert.equal(error.code, "unsupported_media");
        assert.match(error.message, /^claimed\.mp4 is video \(H\.264, 8-bit\)/);
        assert.equal(error.cause.code, "DECODE_UNAVAILABLE");
        assert.match(error.cause.facts.codec, /^avc1\./);
        return true;
      }),
    );
    library.dispose();
  },
);

audioTest(
  "an import whose decode is aborted rejects with the abort's reason",
  async () => {
    element = {
      duration: NaN,
      videoWidth: 0,
      videoHeight: 0,
      error: pipelineError,
    };
    const library = new AssetLibrary();
    const imported = await file(
      "h264-bt709-copy.mp4",
      "trimmed.mp4",
      "video/mp4",
    );
    const reason = new Error("import cancelled");
    await withVideoDecoder("decodes", () =>
      assert.rejects(
        library.importFile(imported, { signal: AbortSignal.abort(reason) }),
        (error) => error === reason,
      ),
    );
    library.dispose();
  },
);

const within = (promise, ms) =>
  Promise.race([
    promise.then(
      (value) => ({ state: "resolved", value }),
      (error) => ({ state: "rejected", error }),
    ),
    new Promise((resolve) =>
      setTimeout(() => resolve({ state: "pending" }), ms),
    ),
  ]);

audioTest(
  "an import whose media element never loads is cancelled at once by its signal",
  async () => {
    element = { duration: 1, videoWidth: 64, videoHeight: 36, silent: true };
    const library = new AssetLibrary();
    const imported = await file(
      "h264-bt709-copy.mp4",
      "stuck.mp4",
      "video/mp4",
    );
    const controller = new AbortController();
    const reason = new Error("import cancelled");
    const importing = withVideoDecoder("unsupported", () =>
      library.importFile(imported, { signal: controller.signal }),
    );
    await new Promise((resolve) => setTimeout(resolve, 50));
    controller.abort(reason);
    const outcome = await within(importing, 1000);
    assert.equal(outcome.state, "rejected");
    assert.equal(outcome.error, reason);
    library.dispose();
  },
);

audioTest(
  "a video WebCodecs decodes does not wait for a media element that never loads",
  async () => {
    element = { duration: 1, videoWidth: 64, videoHeight: 36, silent: true };
    made.length = 0;
    const library = new AssetLibrary();
    const imported = await file(
      "h264-bt709-copy.mp4",
      "stuck.mp4",
      "video/mp4",
    );
    const outcome = await within(
      withVideoDecoder("decodes", () => library.importFile(imported)),
      1000,
    );
    assert.equal(outcome.state, "resolved");
    assert.equal(outcome.value.kind, "video");
    assert.equal(outcome.value.video, made[0]);
    assert.deepEqual([made[0].preload, made[0].fetches], ["none", 0]);
    library.dispose();
  },
);

audioTest(
  "a video WebCodecs decodes imports without a thumbnail from its probe alone",
  async () => {
    element = { duration: 1, videoWidth: 64, videoHeight: 36, silent: true };
    made.length = 0;
    drawn.length = 0;
    const library = new AssetLibrary();
    const imported = await file("h264-bt709-copy.mp4", "clip.mp4", "video/mp4");
    decodes.count = 0;
    const asset = await withVideoDecoder("decodes", () =>
      library.importFile(imported, { thumbnail: false }),
    );
    assert.equal(asset.thumbnail, null);
    assert.equal(decodes.count, 0);
    assert.equal(drawn.length, 0);
    assert.deepEqual([made.length, made[0].fetches], [1, 0]);
    library.dispose();
  },
);

audioTest(
  "a thumbnail WebCodecs fails to decode comes from the media element, loaded for it",
  async () => {
    element = {
      duration: 1,
      videoWidth: 64,
      videoHeight: 36,
      readyState: 4,
      clone: "loads",
    };
    made.length = 0;
    drawn.length = 0;
    const library = new AssetLibrary();
    const imported = await file("h264-bt709-copy.mp4", "clip.mp4", "video/mp4");
    const asset = await withVideoDecoder("fails", () =>
      library.importFile(imported),
    );
    assert.equal(asset.video, made[0]);
    assert.deepEqual([made[0].preload, made[0].fetches], ["auto", 1]);
    assert.ok(asset.thumbnail);
    assert.ok(drawn[0] instanceof FakeVideo);
    library.dispose();
  },
);

audioTest(
  "an import cancelled while its thumbnail's media element loads unloads the element",
  async () => {
    element = { duration: 1, videoWidth: 64, videoHeight: 36, silent: true };
    made.length = 0;
    const library = new AssetLibrary();
    const imported = await file("h264-bt709-copy.mp4", "clip.mp4", "video/mp4");
    const controller = new AbortController();
    const reason = new Error("import cancelled");
    const importing = withVideoDecoder("fails", () =>
      library.importFile(imported, { signal: controller.signal }),
    );
    importing.catch(() => {});
    while (!made[0]?.fetches)
      await new Promise((resolve) => setTimeout(resolve, 5));
    controller.abort(reason);
    const outcome = await within(importing, 1000);
    assert.equal(outcome.state, "rejected");
    assert.equal(outcome.error, reason);
    assert.equal(made[0].src, undefined);
    library.dispose();
  },
);

audioTest(
  "an import cancelled while its container is probed rejects at once and loads no media element",
  async () => {
    element = { duration: 1, videoWidth: 64, videoHeight: 36 };
    made.length = 0;
    const library = new AssetLibrary();
    const imported = await file("h264-bt709-copy.mp4", "clip.mp4", "video/mp4");
    const controller = new AbortController();
    const reason = new Error("import cancelled");
    let release;
    const answered = new Promise((resolve) => (release = resolve));
    let asked;
    const asking = new Promise((resolve) => (asked = resolve));
    const dispose = Input.prototype.dispose;
    let disposed = 0;
    let disposedWhileReading = 0;
    let reading = false;
    Input.prototype.dispose = function () {
      disposed += 1;
      if (reading) disposedWhileReading += 1;
      return dispose.call(this);
    };
    const warn = console.warn;
    const warnings = [];
    console.warn = (...args) => warnings.push(args);
    globalThis.VideoDecoder = {
      isConfigSupported: async (config) => {
        reading = true;
        asked();
        await answered;
        reading = false;
        return { supported: false, config };
      },
    };
    try {
      const importing = library.importFile(imported, {
        signal: controller.signal,
      });
      importing.catch(() => {});
      await asking;
      controller.abort(reason);
      const outcome = await within(importing, 1000);
      assert.equal(outcome.state, "rejected");
      assert.equal(outcome.error, reason);
      assert.equal(made.length, 0);
      assert.deepEqual(warnings, []);
      assert.equal(disposedWhileReading, 0);
      const before = disposed;
      release();
      while (disposed === before)
        await new Promise((resolve) => setTimeout(resolve, 5));
    } finally {
      release();
      Input.prototype.dispose = dispose;
      console.warn = warn;
      delete globalThis.VideoDecoder;
      library.dispose();
    }
  },
);

audioTest(
  "a thumbnail whose element never loads is left out after the load deadline",
  async () => {
    element = {
      duration: 1,
      videoWidth: 64,
      videoHeight: 36,
      clone: "silent",
    };
    const library = new AssetLibrary();
    const imported = await file("h264-bt709-copy.mp4", "clip.mp4", "video/mp4");
    const outcome = await within(
      withVideoDecoder("unsupported", () => library.importFile(imported)),
      15_000,
    );
    assert.equal(outcome.state, "resolved");
    assert.equal(outcome.value.thumbnail, null);
    assert.ok(outcome.value.video, "the element itself loaded");
    library.dispose();
  },
);

audioTest(
  "a video's thumbnail is at most 160 pixels wide or the width asked for, and none is decoded when none is wanted",
  async () => {
    element = {
      duration: NaN,
      videoWidth: 0,
      videoHeight: 0,
      error: pipelineError,
    };
    const library = new AssetLibrary();
    const imported = await file("h264-1080p.mp4", "clip.mp4", "video/mp4");
    const thumbnail = async (option) => {
      drawn.length = 0;
      const asset = await withVideoDecoder("decodes", () =>
        library.importFile(imported, { thumbnail: option }),
      );
      assert.deepEqual([asset.width, asset.height], [1920, 1080]);
      return asset.thumbnail && [asset.thumbnail.width, asset.thumbnail.height];
    };
    assert.deepEqual(await thumbnail(undefined), [160, 90]);
    assert.deepEqual(await thumbnail({ width: 320 }), [320, 180]);
    assert.deepEqual(await thumbnail({ width: 4000 }), [1920, 1080]);
    assert.equal(await thumbnail(false), null);
    assert.equal(drawn.length, 0, "no picture is drawn");
    library.dispose();
  },
);
