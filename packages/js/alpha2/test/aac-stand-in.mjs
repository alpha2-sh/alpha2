import {
  ALL_FORMATS,
  BufferSource,
  EncodedPacketSink,
  Input,
} from "mediabunny";

const FRAME = 1_024;
const RATE = 48_000;

export function installAacStandIn({ delay, dropsFirstFrame = false }) {
  class Chunk {
    type = "key";
    constructor({ timestamp, duration, data }) {
      Object.assign(this, { timestamp, duration, data });
      this.byteLength = data.byteLength;
    }
    copyTo(target) {
      target.set(new Uint8Array(this.data.buffer, 0, this.byteLength));
    }
  }
  class Audio {
    constructor(init) {
      Object.assign(this, init);
      const bytes = ArrayBuffer.isView(init.data)
        ? init.data
        : new Uint8Array(init.data);
      this.plane = new Float32Array(
        bytes.buffer.slice(
          bytes.byteOffset,
          bytes.byteOffset + init.numberOfFrames * 4,
        ),
      );
    }
    copyTo(target) {
      target.set(this.plane);
    }
    close() {}
  }
  class Codec extends EventTarget {
    state = "unconfigured";
    encodeQueueSize = 0;
    decodeQueueSize = 0;
    static isConfigSupported(config) {
      return Promise.resolve({ supported: true, config });
    }
    constructor({ output }) {
      super();
      this.output = output;
    }
    configure(config) {
      this.config = config;
      this.state = "configured";
    }
    close() {
      this.state = "closed";
    }
  }
  class Encoder extends Codec {
    held = [];
    encode(audio) {
      const plane = Array.from(audio.plane);
      if (this.start === undefined) {
        this.start = audio.timestamp;
        if (dropsFirstFrame) plane.fill(0, 0, FRAME);
        this.held.push(...new Array(delay).fill(0));
      }
      this.held.push(...plane);
      while (this.held.length >= FRAME) this.#put();
    }
    #put() {
      const { sampleRate } = this.config;
      const index = (this.index ??= 0);
      const data = Float32Array.from(this.held.splice(0, FRAME));
      this.index += 1;
      const outputs = [
        new Chunk({
          timestamp: Math.round(
            this.start + (index * FRAME * 1e6) / sampleRate,
          ),
          duration: Math.round((FRAME * 1e6) / sampleRate),
          data,
        }),
        index > 0
          ? undefined
          : {
              decoderConfig: {
                codec: this.config.codec,
                sampleRate,
                numberOfChannels: this.config.numberOfChannels,
                description: Uint8Array.of(0x11, 0x90),
              },
            },
      ];
      setTimeout(() => this.output(...outputs));
    }
    flush() {
      if (this.held.length > 0) {
        this.held.push(...new Array(FRAME - this.held.length).fill(0));
        this.#put();
      }
      return new Promise((resolve) => setTimeout(resolve));
    }
  }
  class Decoder extends Codec {
    decode(chunk) {
      this.output(
        new Audio({
          format: "f32-planar",
          sampleRate: this.config.sampleRate,
          numberOfChannels: 1,
          numberOfFrames: FRAME,
          timestamp: chunk.timestamp,
          data: chunk.data,
        }),
      );
    }
    flush() {
      return Promise.resolve();
    }
  }
  Object.assign(globalThis, {
    AudioData: Audio,
    AudioEncoder: Encoder,
    AudioDecoder: Decoder,
    EncodedAudioChunk: Chunk,
    EncodedVideoChunk: class {},
  });
}

/** The first sample above zero and where the last packet ends, of one second of sound. */
export async function soundingSamples(MediabunnySink, container) {
  const sink = new MediabunnySink({
    container,
    durationSeconds: 2,
    audioCodec: "aac",
    audioBitrate: 128_000,
    destination: { kind: "memory", maxBytes: 1 << 24 },
  });
  const level = new Float32Array(FRAME).fill(0.25);
  for (let start = 0; start < RATE; start += FRAME)
    await sink.writeAudio({
      sourceId: "mix",
      startSample: BigInt(start),
      generation: 0,
      sampleRate: RATE,
      channels: [level, level],
    });
  await sink.finish();
  const input = new Input({
    source: new BufferSource(sink.output.buffer),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryAudioTrack();
    let first;
    let end = 0;
    for await (const packet of new EncodedPacketSink(track).packets()) {
      const start = Math.round(packet.timestamp * RATE);
      const plane = new Float32Array(packet.data.slice().buffer);
      const at = plane.findIndex((sample) => sample !== 0);
      if (at >= 0) first ??= start + at;
      end = Math.max(end, start + Math.round(packet.duration * RATE));
    }
    return { first, end };
  } finally {
    input.dispose();
  }
}
