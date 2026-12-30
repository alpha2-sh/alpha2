// Simulates Safari's WebCodecs and VideoFrame quirks in Chrome, so the engine's feature-detected
// branches run where Safari cannot be driven. Install before importing the binding.

export const SIMULATIONS = Object.freeze([
  // An H.264 VideoEncoder in `latencyMode: "quality"` puts out nothing and its flush resolves.
  "quality-silent",
  // An AAC encoder configured above 48 kHz reports half the rate in its decoder configuration.
  "aac-rate",
  // An AAC encoder drops the first frame (1024 samples) of its input.
  "aac-first-frame-drop",
  // An AAC encoder puts 2112 frames of priming before the audio.
  "aac-priming-2112",
  // The VideoFrame buffer constructor ignores `layout` and reads the planes packed from 0.
  "frame-layout-ignored",
  // A VideoDecoder puts out H.264 frames in decode order, not presentation order.
  "decode-order",
  // A VideoDecoder puts H.264 and HEVC out as full-range NV12 labeled BT.709 with an sRGB
  // transfer, whatever the stream says. The matrix of the stream stays in the planes.
  "full-range-decoder",
  // A VideoDecoder ignores displayAspectWidth and displayAspectHeight of its configuration.
  "display-aspect-ignored",
  // A VideoFrame with alpha is drawn source-over whatever the canvas operation is.
  "alpha-draws-over",
  // A capture of a WebGPU canvas does not wait for the GPU: it holds what the last one held.
  "capture-before-gpu",
  // A media element shows its first frame still after a seek made before it had shown that one, and
  // one that has shown frames goes on showing the last once the page is hidden (at the 45th seek).
  "element-seeks-lost",
]);

const AAC_FRAME = 1024;
const AAC_PRIMING = 2112;

export function installSimulations(names) {
  for (const name of names)
    if (!SIMULATIONS.includes(name))
      throw new Error(
        `unknown simulation ${JSON.stringify(name)}: expected one of ${SIMULATIONS.join(", ")}`,
      );
  const on = new Set(names);
  if (on.has("quality-silent")) qualitySilent();
  if (
    on.has("aac-rate") ||
    on.has("aac-first-frame-drop") ||
    on.has("aac-priming-2112")
  )
    aacEncoder({
      rate: on.has("aac-rate"),
      dropFirst: on.has("aac-first-frame-drop"),
      priming: on.has("aac-priming-2112"),
    });
  if (on.has("frame-layout-ignored")) frameLayoutIgnored();
  if (on.has("decode-order")) decodeOrder();
  if (on.has("full-range-decoder")) {
    const formatOf = decodedFormat();
    convertDecoded((frame, codec) =>
      fullRangeNv12(frame, codec, formatOf(frame)),
    );
  }
  if (on.has("display-aspect-ignored")) convertDecoded(squarePixels);
  if (on.has("alpha-draws-over")) alphaDrawsOver();
  if (on.has("capture-before-gpu")) captureBeforeGpu();
  if (on.has("element-seeks-lost")) elementSeeksLost();
}

// Keeps `instanceof` and static methods working.
function wrapConstructor(name, adapt) {
  const Original = globalThis[name];
  globalThis[name] = new Proxy(Original, {
    construct(target, args) {
      return adapt(target, args);
    },
  });
}

function qualitySilent() {
  wrapConstructor("VideoEncoder", (Encoder, [init]) => {
    let quality = false;
    const encoder = new Encoder({
      ...init,
      output: (...args) => {
        if (!quality) init.output(...args);
      },
    });
    const configure = encoder.configure.bind(encoder);
    encoder.configure = (config) => {
      quality =
        /^(avc1|avc3)/.test(config.codec) &&
        (config.latencyMode ?? "quality") === "quality";
      configure(config);
    };
    return encoder;
  });
}

function aacEncoder({ rate, dropFirst, priming }) {
  wrapConstructor("AudioEncoder", (Encoder, [init]) => {
    let config = null;
    let first = true;
    const isAac = () => config?.codec?.startsWith("mp4a") === true;
    const encoder = new Encoder({
      ...init,
      output: (chunk, metadata) => {
        const decoderConfig = metadata?.decoderConfig;
        if (rate && isAac() && decoderConfig && config.sampleRate > 48_000)
          metadata = {
            ...metadata,
            decoderConfig: {
              ...decoderConfig,
              sampleRate: decoderConfig.sampleRate / 2,
            },
          };
        init.output(chunk, metadata);
      },
    });
    const configure = encoder.configure.bind(encoder);
    encoder.configure = (next) => {
      config = next;
      first = true;
      configure(next);
    };
    const encode = encoder.encode.bind(encoder);
    encoder.encode = (data) => {
      if (!isAac() || !first || !(dropFirst || priming)) return encode(data);
      first = false;
      const channels = data.numberOfChannels;
      const frames = data.numberOfFrames;
      const kept = dropFirst ? Math.max(0, frames - AAC_FRAME) : frames;
      const lead = priming ? AAC_PRIMING : 0;
      const planar = new Float32Array((lead + kept) * channels);
      const plane = new Float32Array(frames);
      for (let channel = 0; channel < channels; channel += 1) {
        data.copyTo(plane, { planeIndex: channel, format: "f32-planar" });
        planar.set(
          plane.subarray(frames - kept),
          channel * (lead + kept) + lead,
        );
      }
      const changed = new AudioData({
        format: "f32-planar",
        sampleRate: data.sampleRate,
        numberOfFrames: lead + kept,
        numberOfChannels: channels,
        timestamp: data.timestamp,
        data: planar,
      });
      try {
        encode(changed);
      } finally {
        changed.close();
      }
    };
    return encoder;
  });
}

function frameLayoutIgnored() {
  wrapConstructor("VideoFrame", (Frame, args) => {
    const [data, init] = args;
    const buffer =
      data instanceof ArrayBuffer ||
      ArrayBuffer.isView(data) ||
      (typeof SharedArrayBuffer !== "undefined" &&
        data instanceof SharedArrayBuffer);
    if (!buffer || init?.layout === undefined) return new Frame(...args);
    const { layout: _, ...rest } = init;
    return new Frame(data, rest);
  });
}

function decodeOrder() {
  wrapConstructor("VideoDecoder", (Decoder, [init]) => {
    let h264 = false;
    const order = [];
    const held = new Map();
    // Counted so a case can tell the simulation changed the order.
    let latest = -Infinity;
    const release = () => {
      while (order.length > 0 && held.has(order[0])) {
        const timestamp = order.shift();
        const frame = held.get(timestamp);
        held.delete(timestamp);
        if (timestamp < latest)
          globalThis.decodeOrderOutputs =
            (globalThis.decodeOrderOutputs ?? 0) + 1;
        latest = Math.max(latest, timestamp);
        init.output(frame);
      }
    };
    const decoder = new Decoder({
      ...init,
      output: (frame) => {
        if (!h264 || !order.includes(frame.timestamp)) {
          init.output(frame);
          return;
        }
        held.set(frame.timestamp, frame);
        release();
      },
    });
    const configure = decoder.configure.bind(decoder);
    decoder.configure = (config) => {
      h264 = /^(avc1|avc3)/.test(config.codec);
      configure(config);
    };
    const decode = decoder.decode.bind(decoder);
    decoder.decode = (chunk) => {
      if (h264) order.push(chunk.timestamp);
      decode(chunk);
    };
    const flush = decoder.flush.bind(decoder);
    decoder.flush = async () => {
      await flush();
      for (const timestamp of [...order]) {
        const frame = held.get(timestamp);
        if (frame !== undefined) init.output(frame);
      }
      order.length = 0;
      held.clear();
    };
    const reset = decoder.reset.bind(decoder);
    decoder.reset = () => {
      for (const frame of held.values()) frame.close();
      order.length = 0;
      held.clear();
      reset();
    };
    const close = decoder.close.bind(decoder);
    decoder.close = () => {
      for (const frame of held.values()) frame.close();
      held.clear();
      close();
    };
    return decoder;
  });
}

/**
 * @param {(frame: VideoFrame, codec: string) => VideoFrame | Promise<VideoFrame>} convert
 *   returns the frame itself or closes it.
 */
function convertDecoded(convert) {
  wrapConstructor("VideoDecoder", (Decoder, [init]) => {
    let codec = "";
    let generation = 0;
    let outputs = Promise.resolve();
    const decoder = new Decoder({
      ...init,
      output: (frame) => {
        const started = generation;
        const converting = Promise.resolve(convert(frame, codec));
        outputs = outputs
          .then(async () => {
            const converted = await converting;
            if (started === generation) init.output(converted);
            else converted.close();
          })
          .catch(init.error);
      },
    });
    const configure = decoder.configure.bind(decoder);
    decoder.configure = (config) => {
      codec = config.codec;
      configure(config);
    };
    const flush = decoder.flush.bind(decoder);
    decoder.flush = async () => {
      await flush();
      await outputs;
    };
    for (const end of ["reset", "close"]) {
      const original = decoder[end].bind(decoder);
      decoder[end] = () => {
        generation += 1;
        original();
      };
    }
    return decoder;
  });
}

function squarePixels(frame) {
  const { width, height } = frame.visibleRect;
  if (frame.displayWidth === width && frame.displayHeight === height)
    return frame;
  const square = new VideoFrame(frame, {
    displayWidth: width,
    displayHeight: height,
  });
  frame.close();
  globalThis.squaredFrames = (globalThis.squaredFrames ?? 0) + 1;
  return square;
}

const byte = (value) => Math.max(0, Math.min(255, Math.round(value)));

/** Reads a frame's format past a getter that a case puts on `VideoFrame` later. */
function decodedFormat() {
  const getter = Object.getOwnPropertyDescriptor(
    globalThis.VideoFrame?.prototype ?? {},
    "format",
  )?.get;
  return (frame) => (getter === undefined ? frame.format : getter.call(frame));
}

async function fullRangeNv12(frame, codec, format) {
  const { timestamp, duration, visibleRect } = frame;
  if (!/^(avc|hev|hvc)/.test(codec) || frame.colorSpace.fullRange === true)
    return frame;
  if (!/^(I420|NV12|I420P10)$/.test(format ?? "")) {
    globalThis.framesWithoutPlanes = (globalThis.framesWithoutPlanes ?? 0) + 1;
    return frame;
  }
  const bytes = new Uint8Array(frame.allocationSize());
  const planes = await frame.copyTo(bytes);
  const wide = format === "I420P10";
  const read = (plane, x, y) => {
    const { offset, stride } = planes[plane];
    const at = offset + y * stride + x * (wide ? 2 : 1);
    return wide ? (bytes[at] + 256 * bytes[at + 1]) / 4 : bytes[at];
  };
  const { width, height } = visibleRect;
  const columns = Math.ceil(width / 2);
  const rows = Math.ceil(height / 2);
  const out = new Uint8Array(width * height + columns * rows * 2);
  for (let y = 0; y < height; y += 1)
    for (let x = 0; x < width; x += 1)
      out[y * width + x] = byte(((read(0, x, y) - 16) * 255) / 219);
  for (let y = 0; y < rows; y += 1)
    for (let x = 0; x < columns; x += 1)
      for (const c of [0, 1]) {
        const value =
          format === "NV12" ? read(1, 2 * x + c, y) : read(1 + c, x, y);
        out[width * height + (y * columns + x) * 2 + c] = byte(
          ((value - 128) * 255) / 224 + 128,
        );
      }
  const { displayWidth, displayHeight } = frame;
  frame.close();
  globalThis.fullRangeFrames = (globalThis.fullRangeFrames ?? 0) + 1;
  return new VideoFrame(out, {
    format: "NV12",
    codedWidth: width,
    codedHeight: height,
    displayWidth,
    displayHeight,
    timestamp,
    duration: duration ?? undefined,
    colorSpace: {
      primaries: "bt709",
      transfer: "iec61966-2-1",
      matrix: "bt709",
      fullRange: true,
    },
  });
}

function alphaDrawsOver() {
  for (const Context of [
    globalThis.OffscreenCanvasRenderingContext2D,
    globalThis.CanvasRenderingContext2D,
  ]) {
    if (Context === undefined) continue;
    const draw = /** @type {(...args: any[]) => void} */ (
      Context.prototype.drawImage
    );
    Context.prototype.drawImage = function (image, ...rest) {
      const { globalCompositeOperation } = this;
      if (
        !(image instanceof VideoFrame) ||
        !/^(I4..A|RGBA|BGRA)/.test(image.format ?? "") ||
        globalCompositeOperation !== "copy"
      )
        return draw.call(this, image, ...rest);
      this.globalCompositeOperation = "source-over";
      globalThis.framesDrawnOver = (globalThis.framesDrawnOver ?? 0) + 1;
      try {
        return draw.call(this, image, ...rest);
      } finally {
        this.globalCompositeOperation = globalCompositeOperation;
      }
    };
  }
}

function captureBeforeGpu() {
  const { GPUQueue, GPUCanvasContext } = /** @type {any} */ (globalThis);
  if (GPUQueue === undefined) return;
  const submitted = new WeakMap();
  const finished = new WeakMap();
  const queues = new WeakMap();
  const captured = new WeakMap();
  const { submit, onSubmittedWorkDone } = GPUQueue.prototype;
  GPUQueue.prototype.submit = function (...args) {
    submitted.set(this, (submitted.get(this) ?? 0) + 1);
    return submit.apply(this, args);
  };
  GPUQueue.prototype.onSubmittedWorkDone = async function () {
    const waitedFor = submitted.get(this) ?? 0;
    await onSubmittedWorkDone.call(this);
    finished.set(this, Math.max(waitedFor, finished.get(this) ?? 0));
  };
  const { configure } = GPUCanvasContext.prototype;
  GPUCanvasContext.prototype.configure = function (configuration) {
    queues.set(this.canvas, configuration.device.queue);
    return configure.call(this, configuration);
  };
  const working = (canvas) => {
    const queue = queues.get(canvas);
    return (
      queue !== undefined &&
      (submitted.get(queue) ?? 0) > (finished.get(queue) ?? 0)
    );
  };
  const copyOf = (canvas, bitmap) => {
    const copy = new OffscreenCanvas(canvas.width, canvas.height);
    const context = /** @type {OffscreenCanvasRenderingContext2D} */ (
      copy.getContext("2d")
    );
    if (bitmap !== undefined) context.drawImage(bitmap, 0, 0);
    return copy;
  };
  const stale = (canvas) => {
    globalThis.staleCaptures = (globalThis.staleCaptures ?? 0) + 1;
    return copyOf(canvas, captured.get(canvas));
  };
  const captures = new BroadcastChannel("finished-captures");
  const countCapture = () => {
    globalThis.finishedCaptures = (globalThis.finishedCaptures ?? 0) + 1;
  };
  captures.onmessage = countCapture;
  if ("unref" in captures && typeof captures.unref === "function")
    captures.unref();
  const keep = (canvas, bitmap) => {
    countCapture();
    captures.postMessage(null);
    captured.set(canvas, copyOf(canvas, bitmap));
  };
  const { transferToImageBitmap } = OffscreenCanvas.prototype;
  OffscreenCanvas.prototype.transferToImageBitmap = function () {
    if (!queues.has(this)) return transferToImageBitmap.call(this);
    const late = working(this);
    const bitmap = transferToImageBitmap.call(this);
    if (!late) {
      keep(this, bitmap);
      return bitmap;
    }
    bitmap.close();
    return transferToImageBitmap.call(stale(this));
  };
  const create = globalThis.createImageBitmap;
  globalThis.createImageBitmap = async (source, ...rest) => {
    if (!queues.has(source)) return create(source, ...rest);
    if (working(source)) return create(stale(source), ...rest);
    const whole = await create(source);
    keep(source, whole);
    whole.close();
    return create(captured.get(source), ...rest);
  };
}

function elementSeeksLost() {
  const HIDDEN_AT_SEEK = 45;
  const { load } = HTMLMediaElement.prototype;
  const position = /** @type {Required<PropertyDescriptor>} */ (
    Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "currentTime")
  );
  const { requestVideoFrameCallback } = HTMLVideoElement.prototype;
  /** @type {WeakSet<HTMLMediaElement>} */
  const shown = new WeakSet();
  /** @type {WeakSet<HTMLMediaElement>} */
  let showing = new WeakSet();
  /** @type {WeakSet<HTMLMediaElement>} */
  let stuck = new WeakSet();
  let seeks = 0;
  const count = (/** @type {string} */ name) => {
    globalThis[name] = (globalThis[name] ?? 0) + 1;
  };
  HTMLVideoElement.prototype.requestVideoFrameCallback = function (callback) {
    return requestVideoFrameCallback.call(this, (now, metadata) => {
      shown.add(this);
      callback(now, metadata);
    });
  };
  HTMLMediaElement.prototype.load = function () {
    if (this instanceof HTMLVideoElement)
      this.requestVideoFrameCallback(() => {});
    load.call(this);
  };
  Object.defineProperty(HTMLMediaElement.prototype, "currentTime", {
    configurable: true,
    get: position.get,
    set(seconds) {
      seeks += 1;
      if (seeks === HIDDEN_AT_SEEK) {
        stuck = showing;
        showing = new WeakSet();
      }
      if (stuck.has(this)) {
        count("seeksAfterHiding");
        setTimeout(() => this.dispatchEvent(new Event("seeked")));
        return;
      }
      showing.add(this);
      if (!shown.has(this)) count("seeksBeforeFirstFrame");
      position.set.call(this, shown.has(this) ? seconds : 0);
    },
  });
}
