import assert from "node:assert/strict";
import test from "node:test";

import {
  ALL_FORMATS,
  BufferSource,
  CustomAudioEncoder,
  EncodedPacket,
  EncodedPacketSink,
  Input,
  registerEncoder,
} from "mediabunny";

import { MediabunnySink } from "../dist/mediabunny.js";

const RATE = 48_000;
const PACKET = 960;
const PRE_SKIP = 312;
const CELT_20_MS = 0xfc;

const opusHead = () => {
  const head = new Uint8Array(19);
  const view = new DataView(head.buffer);
  head.set(new TextEncoder().encode("OpusHead"));
  view.setUint8(8, 1);
  view.setUint8(9, 2);
  view.setUint16(10, PRE_SKIP, true);
  view.setUint32(12, RATE, true);
  return head;
};

class OpusEncoder extends CustomAudioEncoder {
  static packetsBehind = 0;
  #taken = PRE_SKIP;
  #given = 0;
  static supports(codec) {
    return codec === "opus";
  }
  init() {}
  encode(sample) {
    this.#taken += sample.numberOfFrames;
    while (this.#taken >= (this.#given + 1) * PACKET) this.#give();
  }
  flush() {
    while (this.#given * PACKET < this.#taken) this.#give();
    for (let more = 0; more < OpusEncoder.packetsBehind; more += 1)
      this.#give();
  }
  #give() {
    const index = this.#given++;
    this.onPacket(
      new EncodedPacket(
        new Uint8Array([CELT_20_MS, index, index, index]),
        "key",
        (index * PACKET - PRE_SKIP) / RATE,
        PACKET / RATE,
      ),
      index > 0
        ? undefined
        : {
            decoderConfig: {
              codec: "opus",
              numberOfChannels: 2,
              sampleRate: RATE,
              description: opusHead(),
            },
          },
    );
  }
  close() {}
}
registerEncoder(OpusEncoder);

async function exported(container, frames) {
  const sink = new MediabunnySink({
    container,
    durationSeconds: 10,
    audioCodec: "opus",
    audioBitrate: 128_000,
    destination: { kind: "memory", maxBytes: 1 << 24 },
  });
  for (let at = 0; at < frames; at += 4_800) {
    const length = Math.min(4_800, frames - at);
    await sink.audioTrack.writeAudio({
      sourceId: "mix",
      startSample: BigInt(at),
      generation: 0,
      sampleRate: RATE,
      channels: [new Float32Array(length), new Float32Array(length)],
    });
  }
  await sink.audioTrack.finish();
  return new Uint8Array(sink.output.buffer);
}

async function packetsOf(file) {
  const input = new Input({
    source: new BufferSource(file),
    formats: ALL_FORMATS,
  });
  try {
    const found = [];
    const track = await input.getPrimaryAudioTrack();
    for await (const packet of new EncodedPacketSink(track).packets())
      found.push(packet);
    return found;
  } finally {
    input.dispose();
  }
}

function paddings(file) {
  const view = new DataView(file.buffer, file.byteOffset, file.byteLength);
  const found = [];
  for (let at = 0; at + 11 <= file.length; at += 1)
    if (view.getUint16(at) === 0x75a2 && file[at + 2] === 0x88)
      found.push(Number(view.getBigInt64(at + 3)));
  return found;
}

const nanoseconds = (samples) => Math.round((samples / RATE) * 1e9);

const PICTURES = 75;
const FRAMES = (PICTURES * RATE * 1_001) / 30_000;
const PACKETS = Math.ceil((FRAMES + PRE_SKIP) / PACKET);
const PADDING = PACKETS * PACKET - PRE_SKIP - FRAMES;

for (const behind of [0, 1])
  for (const container of ["mp4", "webm", "mkv"])
    test(`${container}: Opus ends where the sound does${behind > 0 ? " when the encoder gives a packet more" : ""}`, async () => {
      OpusEncoder.packetsBehind = behind;
      const file = await exported(container, FRAMES);
      const packets = await packetsOf(file);
      assert.equal(packets.length, PACKETS + behind);
      assert.ok(packets.every(({ type }) => type === "key"));
      const isMatroska = container === "webm" || container === "mkv";
      const last = packets[PACKETS - 1];
      const end = (last.timestamp + last.duration) * RATE;
      assert.ok(
        Math.abs(end - FRAMES) <= (isMatroska ? RATE / 1_000 : 0.01),
        `${end}`,
      );
      if (behind > 0)
        assert.ok(packets.at(-1).timestamp * RATE <= FRAMES + 0.01);
      assert.deepEqual(
        paddings(file),
        isMatroska
          ? [PADDING, ...Array(behind).fill(PACKET)].map(nanoseconds)
          : [],
      );
    });

test("sound of whole packets has no padding", async () => {
  OpusEncoder.packetsBehind = 0;
  const file = await exported("webm", 100 * PACKET - PRE_SKIP);
  assert.equal((await packetsOf(file)).length, 100);
  assert.deepEqual(paddings(file), []);
});
