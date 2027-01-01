import { readFileSync } from "node:fs";

import {
  ALL_FORMATS,
  BufferSource,
  EncodedPacketSink,
  Input,
} from "mediabunny";

const STEP = 2 ** -20;
const nameOf = (bytes) =>
  bytes.reduce((hash, byte) => (hash * 31 + byte) % 1_000_003, 7);
const inputOf = (bytes) =>
  new Input({ source: new BufferSource(bytes), formats: ALL_FORMATS });

export const corpusSound = (file) =>
  readFileSync(new URL(`../../../../../tests/corpus/${file}`, import.meta.url));

/**
 * An `AudioDecoder` that gives, for the packets of the audio file `bytes`, samples that count on
 * from the first packet's first. It leaves `trimmed` samples out of what it gives first, and with
 * `gathered` gives that many samples at a time, at times counted on from its first output.
 */
export async function installNamingDecoder(
  bytes,
  { rate, frame, trimmed = 0, first = frame, gathered },
) {
  const input = inputOf(bytes);
  const packets = new Map();
  try {
    const track = await input.getPrimaryAudioTrack();
    for await (const packet of new EncodedPacketSink(track).packets())
      packets.set(nameOf(packet.data), packets.size);
  } finally {
    input.dispose();
  }
  class Audio {
    constructor(init) {
      Object.assign(this, init);
    }
    copyTo(target, { frameOffset = 0, frameCount } = {}) {
      const end =
        frameCount === undefined ? undefined : frameOffset + frameCount;
      const part = this.data.slice(frameOffset, end);
      target.set(
        target instanceof Uint8Array ? new Uint8Array(part.buffer) : part,
      );
    }
    clone() {
      return new Audio(this);
    }
    close() {}
  }
  class Chunk {
    constructor(init) {
      Object.assign(this, init);
    }
  }
  class Decoder extends EventTarget {
    state = "unconfigured";
    decodeQueueSize = 0;
    static isConfigSupported(config) {
      return Promise.resolve({ supported: true, config });
    }
    constructor({ output }) {
      super();
      this.output = output;
    }
    configure({ numberOfChannels }) {
      this.numberOfChannels = numberOfChannels;
      this.state = "configured";
    }
    #put(timestamp, from, frames) {
      this.output(
        new Audio({
          format: "f32-planar",
          sampleRate: rate,
          numberOfChannels: this.numberOfChannels,
          numberOfFrames: frames,
          timestamp,
          data: Float32Array.from(
            { length: frames },
            (_, index) => (from + index + 1) * STEP,
          ),
        }),
      );
    }
    #gather(timestamp, from, frames) {
      this.waiting ??= {
        timestamp,
        from,
        frames: 0,
        next: gathered + frames - frame,
      };
      this.waiting.frames += frames;
      while (this.waiting.frames >= this.waiting.next)
        this.#give(this.waiting.next);
    }
    #give(frames) {
      const { waiting } = this;
      this.#put(waiting.timestamp, waiting.from, frames);
      waiting.timestamp += (frames / rate) * 1e6;
      waiting.from += frames;
      waiting.frames -= frames;
      waiting.next = gathered;
    }
    decode({ timestamp, duration, data }) {
      const start = packets.get(nameOf(new Uint8Array(data))) * frame;
      const missing = this.last === undefined ? trimmed + frame - first : 0;
      const put = gathered === undefined ? this.#put : this.#gather;
      put.call(this, timestamp, start + missing, frame - missing);
      this.last = { timestamp: timestamp + duration, start: start + frame };
    }
    flush() {
      if (this.waiting?.frames > 0) this.#give(this.waiting.frames);
      this.waiting = undefined;
      if (trimmed > 0) this.#put(this.last.timestamp, this.last.start, trimmed);
      this.last = undefined;
      return Promise.resolve();
    }
    close() {
      this.state = "closed";
    }
  }
  Object.assign(globalThis, {
    AudioData: Audio,
    AudioDecoder: Decoder,
    EncodedAudioChunk: Chunk,
  });
}

/** Time, length and first sample of what `Sink` gives for the audio file `bytes`. */
export async function namedOutputs(Sink, bytes, start) {
  const input = inputOf(bytes);
  try {
    const found = [];
    const track = await input.getPrimaryAudioTrack();
    for await (const sample of new Sink(track).samples(start)) {
      const plane = new Float32Array(sample.numberOfFrames);
      sample.copyTo(plane, { planeIndex: 0, format: "f32-planar" });
      found.push({
        at: Math.round(sample.timestamp * sample.sampleRate),
        frames: sample.numberOfFrames,
        names: Math.round(plane[0] / STEP) - 1,
      });
      sample.close();
    }
    return found;
  } finally {
    input.dispose();
  }
}
