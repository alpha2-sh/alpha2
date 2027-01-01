// OPFS is a directory on disk here, so memory measured while a proxy is made is the store's own.
// Fake coders: the decoder makes a blank picture per packet, the encoder a large packet each.
import assert from "node:assert/strict";
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openAsBlob,
  openSync,
  readdirSync,
  renameSync,
  rmSync,
  unlinkSync,
  writeSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import v8 from "node:v8";
import vm from "node:vm";
import {
  BufferTarget,
  CustomAudioDecoder,
  CustomAudioEncoder,
  CustomVideoDecoder,
  CustomVideoEncoder,
  EncodedAudioPacketSource,
  EncodedPacket,
  EncodedVideoPacketSource,
  Mp4OutputFormat,
  Output,
  VideoSample,
  registerDecoder,
  registerEncoder,
  registerVideoSampleTransformer,
} from "mediabunny";
import { FakeLocks } from "./fake-locks.mjs";

v8.setFlagsFromString("--expose-gc");
export const gc = vm.runInNewContext("gc");

export const MiB = 1024 * 1024;
export const WIDTH = 64;
export const HEIGHT = 36;
export const FRAMES = 480;
/** 480 of these make a 120 MiB proxy. */
export const PACKET_BYTES = 256 * 1024;
const VP9 = { codec: "vp09.00.31.08", codedWidth: WIDTH, codedHeight: HEIGHT };

export const encoder = {
  encoded: 0,
  peak: 0,
  base: 0,
  onEncode: () => {},
  hang: () => false,
};
export const measure = () => {
  gc();
  encoder.peak = Math.max(
    encoder.peak,
    process.memoryUsage().arrayBuffers - encoder.base,
  );
};

class BlankDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp9";
  }
  init() {}
  decode(packet) {
    this.onSample(
      new VideoSample(new Uint8Array(WIDTH * HEIGHT * 4), {
        format: "RGBX",
        codedWidth: WIDTH,
        codedHeight: HEIGHT,
        timestamp: packet.timestamp,
        duration: packet.duration,
      }),
    );
  }
  flush() {}
  close() {}
}
class LargeEncoder extends CustomVideoEncoder {
  static supports(codec) {
    return codec === "vp9";
  }
  init() {
    this.first = true;
  }
  encode(sample, { keyFrame }) {
    encoder.encoded++;
    // Stands in for a browser encoder that stops emitting chunks without an error.
    if (encoder.hang()) return new Promise(() => {});
    if (encoder.encoded % 16 === 0) measure();
    const paused = encoder.onEncode();
    this.onPacket(
      new EncodedPacket(
        new Uint8Array(PACKET_BYTES).fill(encoder.encoded & 255),
        keyFrame ? "key" : "delta",
        sample.timestamp,
        sample.duration,
      ),
      this.first
        ? {
            decoderConfig: {
              ...VP9,
              codedWidth: this.config.width,
              codedHeight: this.config.height,
            },
          }
        : undefined,
    );
    this.first = false;
    return paused;
  }
  flush() {}
  close() {}
}
registerDecoder(BlankDecoder);
class FailingSoundDecoder extends CustomAudioDecoder {
  static supports(codec) {
    return codec === "mp3";
  }
  init() {}
  decode() {
    throw new Error("damaged sound");
  }
  flush() {}
  close() {}
}
registerDecoder(FailingSoundDecoder);
registerEncoder(LargeEncoder);

/** An AAC encoder as macOS has one: `delay` samples come before the sound, silence fills the end. */
export const aacEncoder = { present: false, delay: 2_112 };
class DelayingAacEncoder extends CustomAudioEncoder {
  static supports(codec) {
    return codec === "aac" && aacEncoder.present;
  }
  init() {
    this.held = aacEncoder.delay;
    this.at = -aacEncoder.delay;
  }
  encode(sample) {
    this.held += sample.numberOfFrames;
    while (this.held >= 1_024) this.#put();
  }
  #put() {
    const { sampleRate } = this.config;
    this.onPacket(
      new EncodedPacket(
        new Uint8Array(8),
        "key",
        this.at / sampleRate,
        1_024 / sampleRate,
      ),
      { decoderConfig: SOUNDS.aac },
    );
    this.held -= 1_024;
    this.at += 1_024;
  }
  flush() {
    while (this.held > 0) this.#put();
  }
  close() {}
}
registerEncoder(DelayingAacEncoder);
registerVideoSampleTransformer(
  (sample, { width, height }) =>
    new VideoSample(new Uint8Array(width * height * 4), {
      format: "RGBX",
      codedWidth: width,
      codedHeight: height,
      timestamp: sample.timestamp,
      duration: sample.duration,
    }),
);

const SOUND_SHAPE = { numberOfChannels: 2, sampleRate: 48_000 };
const SOUNDS = {
  aac: {
    ...SOUND_SHAPE,
    codec: "mp4a.40.2",
    description: new Uint8Array([0x11, 0x90]),
  },
  mp3: { ...SOUND_SHAPE, codec: "mp3" },
  opus: { ...SOUND_SHAPE, codec: "opus" },
  "pcm-s16": { ...SOUND_SHAPE, codec: "pcm-s16" },
};

/**
 * A small MP4 of `frames` tiny VP9 packets at 30 fps from `start` seconds; its sound has a
 * track of each of `sounds`, the first played by default. No decoder here reads Opus, and the one
 * of MP3 fails.
 */
export async function original(
  frames = FRAMES,
  name = "clip.mp4",
  start = 0,
  { sounds = [], packetBytes = 16 } = {},
) {
  const target = new BufferTarget();
  const output = new Output({
    format: new Mp4OutputFormat({ fastStart: "in-memory" }),
    target,
  });
  const source = new EncodedVideoPacketSource("vp9");
  output.addVideoTrack(source, { frameRate: 30 });
  const tracks = sounds.map((codec, at) => {
    const track = new EncodedAudioPacketSource(codec);
    output.addAudioTrack(track, {
      name: `${codec} ${at}`,
      disposition: { default: at === 0 },
    });
    return { track, decoderConfig: SOUNDS[codec] };
  });
  await output.start();
  for (const { track, decoderConfig } of tracks)
    for (let i = 0; i < frames / 30 / 0.02; i++)
      await track.add(
        new EncodedPacket(
          new Uint8Array(decoderConfig.codec === "pcm-s16" ? 3_840 : 8),
          "key",
          start + i * 0.02,
          0.02,
        ),
        i === 0 ? { decoderConfig } : undefined,
      );
  for (let i = 0; i < frames; i++)
    await source.add(
      new EncodedPacket(
        new Uint8Array(packetBytes).fill(i & 255),
        i % 30 === 0 ? "key" : "delta",
        start + i / 30,
        1 / 30,
      ),
      i === 0 ? { decoderConfig: VP9 } : undefined,
    );
  await output.finalize();
  return new File([target.buffer], name, { type: "video/mp4" });
}

export const diskFiles = new WeakSet();
export const writes = [];

let swaps = 0;

/**
 * OPFS on disk; `createWritable` writes aside and swaps the file in on close, as browsers do. With
 * `move`, file handles can move within the directory, as in Chrome and Firefox. `refuse(name, step)`
 * may throw to refuse a file's `"write"` or `"close"`.
 */
function diskDirectory(path, { writable = true, move = true, refuse } = {}) {
  const fileHandle = (name) => {
    let file = join(path, name);
    const handle = {
      kind: "file",
      name,
      async getFile() {
        const read = new File([await openAsBlob(file)], name);
        diskFiles.add(read);
        return read;
      },
    };
    if (writable)
      handle.createWritable = async () => {
        const aside = `${file}.${++swaps}.crswap`;
        const fd = openSync(aside, "w");
        let open = true;
        const finish = () => {
          if (open) closeSync(fd);
          open = false;
        };
        return {
          async write(chunk) {
            refuse?.(name, "write");
            let data;
            let position = null;
            if (typeof chunk === "string") data = Buffer.from(chunk);
            else if (chunk?.type === "write") {
              data = chunk.data;
              position = chunk.position;
            } else if (chunk instanceof Blob)
              data = new Uint8Array(await chunk.arrayBuffer());
            else data = chunk;
            writes.push({
              name,
              bytes: data.byteLength,
              encoded: encoder.encoded,
            });
            writeSync(fd, data, 0, data.byteLength, position);
          },
          async close() {
            refuse?.(name, "close");
            finish();
            renameSync(aside, file);
          },
          async abort() {
            finish();
            unlinkSync(aside);
          },
        };
      };
    if (typeof move === "function") handle.move = move;
    else if (move)
      handle.move = async (_directory, to) => {
        renameSync(file, join(path, to));
        file = join(path, to);
      };
    return handle;
  };
  return {
    kind: "directory",
    async getFileHandle(name, { create = false } = {}) {
      const file = join(path, name);
      if (!existsSync(file)) {
        if (!create)
          throw Object.assign(Error(`${name} not found`), {
            name: "NotFoundError",
          });
        closeSync(openSync(file, "w"));
      }
      return fileHandle(name);
    },
    async removeEntry(name) {
      const file = join(path, name);
      if (!existsSync(file))
        throw Object.assign(Error(`${name} not found`), {
          name: "NotFoundError",
        });
      unlinkSync(file);
    },
    async *entries() {
      for (const name of readdirSync(path))
        if (!name.endsWith(".crswap")) yield [name, fileHandle(name)];
    },
  };
}

export function origin(options) {
  const path = mkdtempSync(join(tmpdir(), "alpha2-opfs-"));
  const proxies = join(path, "alpha2-proxies");
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      locks: new FakeLocks(),
      storage: {
        async getDirectory() {
          return {
            async getDirectoryHandle(name, { create = false } = {}) {
              assert.equal(name, "alpha2-proxies");
              if (!existsSync(proxies)) {
                if (!create)
                  throw Object.assign(Error("no directory"), {
                    name: "NotFoundError",
                  });
                mkdirSync(proxies);
              }
              return diskDirectory(proxies, options);
            },
          };
        },
      },
    },
  });
  return {
    proxies,
    files: () => (existsSync(proxies) ? readdirSync(proxies).sort() : []),
    close: () => rmSync(path, { recursive: true, force: true }),
  };
}

export const hashA = "a".repeat(64);
export const hashB = "b".repeat(64);
export const made_from = (hash) => ({ content_sha256: hash, byte_length: 10 });
