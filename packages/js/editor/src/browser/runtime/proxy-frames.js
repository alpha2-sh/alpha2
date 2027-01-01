import {
  ALL_FORMATS,
  BlobSource,
  BufferTarget,
  Input,
  Mp4OutputFormat,
  Output,
  Quality,
  VideoSample,
  VideoSampleSink,
  VideoSampleSource,
} from "mediabunny";

// Rec. ITU-R BT.709.
const KR = 0.2126;
const KG = 0.7152;
const KB = 0.0722;

const LIMITED_BT709 = {
  primaries: "bt709",
  transfer: "bt709",
  matrix: "bt709",
  fullRange: false,
};

/** @typedef {import("./media-end.js").EngineWasm} EngineWasm */
/** @typedef {(sample: VideoSample) => Promise<VideoSample>} ColorConversion */

/**
 * @param {EngineWasm} engine
 * @param {{ readonly blue: number, readonly red: number }} gain
 * @returns {ColorConversion}
 */
function intoI420(engine, gain) {
  /** @type {{ rgb: Uint8Array, planes: Uint8Array<ArrayBuffer> } | null} */
  let spare = null;
  return async (sample) => {
    if (!/^(RGB|BGR)/.test(sample.format ?? "")) return sample;
    const { timestamp, duration } = sample;
    const frame = sample.toVideoFrame();
    try {
      const { format, codedWidth, codedHeight } = frame;
      const size = frame.allocationSize();
      const buffers =
        spare?.rgb.length === size
          ? spare
          : {
              rgb: new Uint8Array(size),
              planes: new Uint8Array((codedWidth * codedHeight * 3) / 2),
            };
      spare = null;
      const { rgb, planes } = buffers;
      await frame.copyTo(rgb);
      engine.rgbToI420(
        rgb,
        planes,
        /** @type {string} */ (format).startsWith("BGR"),
        codedWidth,
        codedHeight,
        gain.blue,
        gain.red,
      );
      const converted = new VideoFrame(planes, {
        format: "I420",
        codedWidth,
        codedHeight,
        timestamp: Math.trunc(timestamp * 1e6),
        colorSpace: LIMITED_BT709,
      });
      spare = buffers;
      return new VideoSample(converted, { timestamp, duration });
    } finally {
      frame.close();
    }
  };
}

const PROBE_WIDTH = 192;
const PROBE_HEIGHT = 128;
const PROBE_COLORS = [
  [200, 40, 40],
  [40, 200, 40],
  [40, 40, 200],
  [40, 200, 200],
  [200, 40, 200],
  [200, 200, 40],
];
const PROBE_COLUMN = PROBE_WIDTH / PROBE_COLORS.length;
const PROBE_EDGE = 8;
const OFF_WITH_BT601_FOR_BT709 = 10;
const MOST_GAIN = 1.1;

/**
 * Encodes a picture of RGBX and gives it as the browser shows it.
 * @typedef {(rgb: Uint8ClampedArray<ArrayBuffer>, width: number, height: number) => Promise<Uint8ClampedArray>} RoundTrip
 */

// Rec. ITU-R BT.601, which Firefox converts with.
const KR_601 = 0.299;
const KG_601 = 0.587;
const KB_601 = 0.114;

/**
 * What to put pictures through before this browser encodes them, or `null` where it gives RGB the
 * colors that the file then says it has. Firefox converts with BT.601, and its software drawing
 * weakens blue, which reading a picture back from a canvas would weaken twice.
 * @param {() => Promise<EngineWasm>} engine
 * @param {RoundTrip} [roundTrip]
 * @returns {Promise<ColorConversion | null>}
 */
export async function colorConversion(engine, roundTrip = throughEncoder) {
  const colorAt = (at) =>
    PROBE_COLORS[Math.floor(((at / 4) % PROBE_WIDTH) / PROBE_COLUMN)];
  const rgb = new Uint8ClampedArray(PROBE_WIDTH * PROBE_HEIGHT * 4).fill(255);
  for (let at = 0; at < rgb.length; at += 4) rgb.set(colorAt(at), at);
  try {
    const shown = await roundTrip(rgb, PROBE_WIDTH, PROBE_HEIGHT);
    let pixels = 0;
    let off = 0;
    const given = { blue: 0, red: 0 };
    const left = { blue: 0, red: 0 };
    for (let at = 0; at < shown.length; at += 4) {
      const column = ((at / 4) % PROBE_WIDTH) % PROBE_COLUMN;
      if (column < PROBE_EDGE || column >= PROBE_COLUMN - PROBE_EDGE) continue;
      const [red, green, blue] = colorAt(at);
      const [shownRed, shownGreen, shownBlue] = shown.subarray(at, at + 3);
      pixels += 1;
      off +=
        (Math.abs(shownRed - red) +
          Math.abs(shownGreen - green) +
          Math.abs(shownBlue - blue)) /
        3;
      const luma = KR_601 * red + KG_601 * green + KB_601 * blue;
      given.blue += (Math.abs(blue - luma) * (1 - KB)) / (1 - KB_601);
      given.red += (Math.abs(red - luma) * (1 - KR)) / (1 - KR_601);
      const shownLuma = KR * shownRed + KG * shownGreen + KB * shownBlue;
      left.blue += Math.abs(shownBlue - shownLuma);
      left.red += Math.abs(shownRed - shownLuma);
    }
    if (off / pixels <= OFF_WITH_BT601_FOR_BT709 / 2) return null;
    const gainOf = (channel) =>
      Math.min(MOST_GAIN, Math.max(1, given[channel] / left[channel]));
    return intoI420(await engine(), {
      blue: gainOf("blue"),
      red: gainOf("red"),
    });
  } catch {
    return null;
  }
}

/** @type {RoundTrip} */
async function throughEncoder(rgb, width, height) {
  const canvas = new OffscreenCanvas(width, height);
  const context = canvas.getContext("2d");
  if (context === null) throw new Error("no 2D canvas");
  context.putImageData(new ImageData(rgb, width, height), 0, 0);
  const target = new BufferTarget();
  const output = new Output({ format: new Mp4OutputFormat(), target });
  const source = new VideoSampleSource({
    codec: "avc",
    quality: new Quality("high"),
  });
  output.addVideoTrack(source);
  await output.start();
  const sample = new VideoSample(canvas, { timestamp: 0, duration: 1 / 30 });
  await source.add(sample);
  sample.close();
  await output.finalize();
  const input = new Input({
    source: new BlobSource(
      new Blob([/** @type {ArrayBuffer} */ (target.buffer)]),
    ),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    const shown = track && (await new VideoSampleSink(track).getSample(0));
    if (!shown) throw new Error("no picture");
    shown.draw(context, 0, 0, width, height);
    shown.close();
    return context.getImageData(0, 0, width, height).data;
  } finally {
    input.dispose();
  }
}
