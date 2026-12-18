import test from "node:test";
import assert from "node:assert/strict";
import {
  ALL_FORMATS,
  BufferTarget,
  EncodedPacket,
  EncodedPacketSink,
  EncodedVideoPacketSource,
  Input,
  Mp4OutputFormat,
  Output,
} from "mediabunny";

import { mediaSource } from "../dist/media-source.js";

const PACKET_BYTES = 16 * 1024;
const PACKETS = 150;

/** A fast-start MP4 of large packets, so reading them is many reads past its header. */
async function largePackets() {
  const output = new Output({
    format: new Mp4OutputFormat({ fastStart: "in-memory" }),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("avc");
  output.addVideoTrack(source, { frameRate: 25 });
  await output.start();
  for (let index = 0; index < 200; index += 1)
    await source.add(
      new EncodedPacket(
        new Uint8Array(PACKET_BYTES),
        index % 50 === 0 ? "key" : "delta",
        index / 25,
        1 / 25,
      ),
      index === 0
        ? {
            decoderConfig: {
              codec: "avc1.42001f",
              codedWidth: 16,
              codedHeight: 16,
              description: new Uint8Array([1, 0x42, 0, 0x1f, 0xff, 0xe0, 0]),
            },
          }
        : undefined,
    );
  await output.finalize();
  return new Uint8Array(output.target.buffer);
}

/** Bytes a reader is asked for while its header and the first `PACKETS` packets are read. */
async function asked(bytes, keepsBytes) {
  let total = 0;
  const input = new Input({
    source: mediaSource({
      size: bytes.length,
      keepsBytes,
      async read(start, end) {
        total += end - start;
        return bytes.slice(start, end);
      },
    }),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    let read = 0;
    for await (const packet of new EncodedPacketSink(track).packets()) {
      assert.equal(packet.data.byteLength, PACKET_BYTES);
      if (++read >= PACKETS) break;
    }
    return total;
  } finally {
    input.dispose();
  }
}

test("a reader that keeps its bytes is asked for what is read and little more; another is read ahead of", async () => {
  const bytes = await largePackets();
  const keeping = await asked(bytes, true);
  const plain = await asked(bytes, undefined);
  const report = JSON.stringify({ keeping, plain, size: bytes.length });
  // The packets read and some padding around each read (64 KiB) beyond them.
  assert.ok(keeping <= PACKETS * PACKET_BYTES + 256 * 1024, report);
  // Without it, sequential reads grow into requests past what is read.
  assert.ok(plain > keeping, report);
});
