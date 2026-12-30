import assert from "node:assert/strict";
import test from "node:test";

import { installSimulations } from "./safari-sim.mjs";

async function simulated(names, globals, run) {
  const saved = new Map();
  for (const [name, value] of Object.entries(globals)) {
    saved.set(name, Object.getOwnPropertyDescriptor(globalThis, name));
    Object.defineProperty(globalThis, name, {
      value,
      configurable: true,
      writable: true,
    });
  }
  try {
    installSimulations(names);
    return await run();
  } finally {
    for (const [name, descriptor] of saved)
      if (descriptor === undefined) delete globalThis[name];
      else Object.defineProperty(globalThis, name, descriptor);
  }
}

class FakeFrame {
  closed = false;
  bytes = new Uint8Array();
  layout = [];
  constructor(source, init) {
    const from = source instanceof FakeFrame ? source : {};
    Object.assign(this, {
      ...from,
      closed: false,
      visibleRect: from.visibleRect ?? {
        width: init.codedWidth,
        height: init.codedHeight,
      },
      ...init,
      bytes: source instanceof FakeFrame ? source.bytes : source,
    });
  }
  allocationSize() {
    return this.bytes.length;
  }
  async copyTo(target) {
    target.set(this.bytes);
    return this.layout;
  }
  close() {
    this.closed = true;
  }
}

class FakeDecoder {
  constructor({ output }) {
    this.output = output;
  }
  configure() {}
  decode(frame) {
    this.output(frame);
  }
  async flush() {}
  reset() {}
  close() {}
}

const DECODER = { VideoFrame: FakeFrame, VideoDecoder: FakeDecoder };

const i420 = (luma, chroma) =>
  new FakeFrame(
    Uint8Array.of(luma, luma, luma, luma, chroma, 128),
    /** @type {any} */ ({
      format: "I420",
      codedWidth: 2,
      codedHeight: 2,
      displayWidth: 4,
      displayHeight: 2,
      timestamp: 7,
      colorSpace: { matrix: "smpte170m", fullRange: false },
      layout: [
        { offset: 0, stride: 2 },
        { offset: 4, stride: 1 },
        { offset: 5, stride: 1 },
      ],
    }),
  );

async function decoded(codec, frames) {
  const outputs = [];
  const decoder = new globalThis.VideoDecoder({
    output: (frame) => outputs.push(frame),
    error: (error) => {
      throw error;
    },
  });
  decoder.configure({ codec });
  for (const frame of frames) decoder.decode(/** @type {any} */ (frame));
  await decoder.flush();
  return outputs;
}

test("the full-range decoder expands H.264 planes and labels them BT.709", async () => {
  await simulated(["full-range-decoder"], DECODER, async () => {
    const source = i420(235, 240);
    const [frame] = await decoded("avc1.64001f", [source]);
    assert.equal(frame.format, "NV12");
    assert.deepEqual([...frame.bytes], [255, 255, 255, 255, 255, 128]);
    assert.deepEqual(frame.colorSpace, {
      primaries: "bt709",
      transfer: "iec61966-2-1",
      matrix: "bt709",
      fullRange: true,
    });
    assert.equal(source.closed, true);
    const vp9 = i420(235, 240);
    assert.equal((await decoded("vp09.00.10.08", [vp9]))[0], vp9);
  });
});

test("the display-aspect simulation gives square pixels for every codec", async () => {
  await simulated(["display-aspect-ignored"], DECODER, async () => {
    const [frame] = await decoded("vp09.00.10.08", [i420(16, 128)]);
    assert.deepEqual([frame.displayWidth, frame.displayHeight], [2, 2]);
  });
});

test("frames converted after a reset are closed, not given out", async () => {
  await simulated(["full-range-decoder"], DECODER, async () => {
    const outputs = [];
    const decoder = new globalThis.VideoDecoder({
      output: (frame) => outputs.push(frame),
      error: () => {},
    });
    decoder.configure({ codec: "avc1.64001f" });
    decoder.decode(/** @type {any} */ (i420(16, 128)));
    decoder.reset();
    await decoder.flush();
    assert.deepEqual(outputs, []);
  });
});

test("frames with alpha are drawn over the canvas, others keep the operation", async () => {
  const drawn = [];
  class Context {
    globalCompositeOperation = "copy";
    /** @param {unknown} _image */
    drawImage(_image) {
      drawn.push(this.globalCompositeOperation);
    }
  }
  const globals = {
    VideoFrame: FakeFrame,
    OffscreenCanvasRenderingContext2D: Context,
  };
  await simulated(["alpha-draws-over"], globals, () => {
    const context = new Context();
    for (const format of ["I420A", "RGBA", "I420"])
      context.drawImage(new FakeFrame([], /** @type {any} */ ({ format })));
    assert.equal(context.globalCompositeOperation, "copy");
  });
  assert.deepEqual(drawn, ["source-over", "source-over", "copy"]);
});

test("a capture before the GPU is done holds the picture of the last finished one", async () => {
  class Canvas {
    picture = "blank";
    getContext() {
      return {
        drawImage: (/** @type {any} */ image) => (this.picture = image.picture),
      };
    }
    transferToImageBitmap() {
      return { picture: this.picture, close() {} };
    }
  }
  class Queue {
    submit() {}
    async onSubmittedWorkDone() {}
  }
  class CanvasContext {
    constructor(canvas) {
      this.canvas = canvas;
    }
    /** @param {unknown} _configuration */
    configure(_configuration) {}
  }
  const globals = {
    OffscreenCanvas: Canvas,
    GPUQueue: Queue,
    GPUCanvasContext: CanvasContext,
    createImageBitmap: async (source) => ({
      picture: source.picture,
      close() {},
    }),
  };
  await simulated(["capture-before-gpu"], globals, async () => {
    const queue = new Queue();
    const canvas = new Canvas();
    new CanvasContext(canvas).configure({ device: { queue } });
    const render = (picture) => {
      canvas.picture = picture;
      queue.submit();
    };
    render("first");
    assert.equal(canvas.transferToImageBitmap().picture, "blank");
    await queue.onSubmittedWorkDone();
    assert.equal(canvas.transferToImageBitmap().picture, "first");
    render("second");
    const late = await globalThis.createImageBitmap(
      /** @type {any} */ (canvas),
    );
    assert.equal(/** @type {any} */ (late).picture, "first");
    const waiting = queue.onSubmittedWorkDone();
    render("third");
    await waiting;
    assert.equal(canvas.transferToImageBitmap().picture, "first");
  });
});
