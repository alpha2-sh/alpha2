import { register } from "node:module";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createEditor, createEmptyDocument } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

register("./support/worklet-hook.mjs", import.meta.url);
const skip = wasmSkip(import.meta.url);
const WASM_URL = "https://example.test/alpha2_wasm_bg.wasm";
const SECOND = 120_000;

globalThis.crossOriginIsolated = true;
class Canvas {
  constructor(width = 64, height = 36) {
    Object.assign(this, { width, height });
  }
  getContext(kind) {
    if (kind === "2d")
      return {
        canvas: this,
        putImageData() {},
        clearRect() {},
        drawImage() {},
      };
    if (kind === "bitmaprenderer") return { transferFromImageBitmap() {} };
    return null;
  }
}
globalThis.OffscreenCanvas = Canvas;
globalThis.VideoFrame ??= class VideoFrame {};
globalThis.VideoDecoder ??= class VideoDecoder {};
globalThis.VideoEncoder ??= class VideoEncoder {};
globalThis.ImageData ??= class ImageData {
  constructor(data, width, height) {
    Object.assign(this, { data, width, height });
  }
};
globalThis.createImageBitmap = async () => ({ close() {} });
globalThis.requestAnimationFrame = (fn) =>
  setTimeout(() => fn(performance.now()), 8);
globalThis.cancelAnimationFrame = (id) => clearTimeout(id);
globalThis.fetch = async (url) => {
  assert.equal(String(url), WASM_URL);
  return new Response(
    readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    { headers: { "content-type": "application/wasm" } },
  );
};

const { AudioRingBuffer } = await import("alpha2/audio-timeline");

class Output extends EventTarget {
  static latest = null;
  state = "running";
  destination = {};
  baseLatency = 0;
  outputLatency = 0;
  resumes = 0;
  heard = 0;
  resuming = "waits";
  #waiting = [];
  #at = performance.now();
  constructor({ sampleRate }) {
    super();
    this.sampleRate = sampleRate;
    Output.latest = this;
    this.timer = setInterval(() => this.#play(), 10);
  }
  #play() {
    const now = performance.now();
    const frames = Math.floor(((now - this.#at) / 1000) * this.sampleRate);
    this.#at = now;
    const transfer = globalThis.stubWorklet.ring;
    if (this.state !== "running" || !transfer) return;
    const ring = AudioRingBuffer.attach(transfer);
    const count = Math.min(frames, ring.available);
    if (count === 0) return;
    this.heard += ring.read(
      [new Float32Array(count), new Float32Array(count)],
      count,
    );
  }
  async resume() {
    this.resumes += 1;
    if (this.state === "running") return;
    if (this.resuming === "refuses")
      throw new DOMException(
        "Cannot resume an interrupted AudioContext.",
        "InvalidStateError",
      );
    await new Promise((resolve) => this.#waiting.push(resolve));
  }
  become(state) {
    this.state = state;
    this.dispatchEvent(new Event("statechange"));
    if (state === "running") for (const go of this.#waiting.splice(0)) go();
  }
  async close() {
    clearInterval(this.timer);
  }
}
globalThis.AudioContext = Output;

const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");
const settle = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const seconds = (tick) => Number((tick / SECOND).toFixed(2));

async function preview(options = {}) {
  const reported = [];
  const editor = createEditor({
    document: createEmptyDocument({ width: 64, height: 36 }),
  });
  const span = { start: 0, end: 60 * SECOND };
  const placed = editor.dispatch({
    type: "transaction",
    commands: [
      {
        type: "asset.put",
        asset: {
          id: "s",
          kind: "generated",
          name: "Color",
          contentRevision: 0,
        },
        source: {
          id: "s",
          kind: "generated",
          generator: {
            type: "fill",
            paint: {
              type: "solid",
              color: { red: 0.8, green: 0.3, blue: 0.2, alpha: 1 },
            },
          },
        },
      },
      {
        type: "track.add",
        track: { id: "v", kind: "video", name: "V", clips: [] },
      },
      {
        type: "clip.insert",
        trackId: "v",
        clip: {
          id: "c",
          source_id: "s",
          timeline_range: span,
          source_range: span,
          time_map: { type: "forward" },
        },
      },
    ],
  });
  assert.ok(placed.ok, placed.error?.message);
  const bridge = createBrowserBridge({
    editor,
    renderer: "cpu",
    runtimeAssets: { wasmUrl: WASM_URL },
    onError: (error) => reported.push(error),
    ...options,
  });
  await bridge.bindPreview(new Canvas());
  assert.equal(await bridge.seek(0), true);
  return {
    bridge,
    editor,
    messages: () => reported.map(({ code, message }) => `${code}: ${message}`),
    async end() {
      bridge.pause();
      await bridge.dispose();
      editor.dispose();
      clearInterval(Output.latest?.timer);
    },
  };
}

async function playAfter(state, resuming) {
  const session = await preview();
  const { bridge, messages } = session;
  await bridge.play();
  await settle(300);
  const output = Output.latest;
  assert.ok(output.heard > 0, "the output plays before");
  bridge.pause();
  await settle(30);
  output.resuming = resuming;
  output.become(state);
  assert.deepEqual(messages(), [], "a change while paused is not reported");
  const before = { heard: output.heard, tick: bridge.tick };
  const asked = output.resumes;
  await bridge.play();
  await settle(600);
  const found = {
    resumes: output.resumes - asked,
    heard: output.heard - before.heard,
    playing: bridge.playing,
    moved: seconds(bridge.tick - before.tick),
    messages: messages(),
  };
  return { ...session, output, found };
}

for (const [state, resuming, message] of [
  ["suspended", "waits", /did not start within 3 s; playing without sound/],
  ["interrupted", "waits", /did not start within 3 s; playing without sound/],
  ["interrupted", "refuses", /could not start \(Cannot resume/],
])
  test(
    `Play over an output that is ${state}, whose resume() ${resuming}, says that there is no sound`,
    { skip },
    async () => {
      const { found, bridge, end } = await playAfter(state, resuming);
      try {
        assert.equal(bridge.playing, true);
        assert.ok(found.moved > 0.3, "the picture plays");
        assert.equal(found.heard, 0);
        assert.equal(found.resumes, 1, "the output is asked to run");
        assert.equal(found.messages.length, 1);
        assert.match(found.messages[0], message);
      } finally {
        await end();
      }
    },
  );

test(
  "Play again after an interruption stopped playback says that there is no sound",
  { skip },
  async () => {
    const { bridge, messages, end } = await preview();
    try {
      await bridge.play();
      await settle(200);
      const output = Output.latest;
      output.become("interrupted");
      assert.equal(bridge.playing, false);
      const known = messages().length;
      for (let n = 0; n < 2; n += 1) {
        await bridge.play();
        assert.equal(bridge.playing, true);
        bridge.pause();
      }
      assert.equal(messages().length, known + 1);
      assert.ok(output.resumes > 0, "the output is asked to run");
    } finally {
      await end();
    }
  },
);

test(
  "the picture does not go back when the interruption ends under playback",
  { skip },
  async () => {
    const { bridge, output, end } = await playAfter("interrupted", "waits");
    try {
      await settle(1500);
      const before = bridge.tick;
      output.become("running");
      await settle(120);
      const after = bridge.tick;
      assert.ok(after >= before);
    } finally {
      await end();
    }
  },
);
