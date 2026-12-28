import test from "node:test";
import assert from "node:assert/strict";
import {
  BufferTarget,
  EncodedAudioPacketSource,
  EncodedPacket,
  EncodedVideoPacketSource,
  MovOutputFormat,
  Output as MediaOutput,
} from "mediabunny";
import {
  SECOND,
  preview,
  seconds,
  settle,
  skip,
} from "./support/real-time-output.mjs";

function wav(length, value) {
  const frames = length * 48_000;
  const bytes = new DataView(new ArrayBuffer(44 + frames * 2));
  const text = (at, letters) =>
    [...letters].forEach((c, i) => bytes.setUint8(at + i, c.charCodeAt(0)));
  text(0, "RIFF");
  bytes.setUint32(4, 36 + frames * 2, true);
  text(8, "WAVEfmt ");
  bytes.setUint32(16, 16, true);
  bytes.setUint16(20, 1, true);
  bytes.setUint16(22, 1, true);
  bytes.setUint32(24, 48_000, true);
  bytes.setUint32(28, 96_000, true);
  bytes.setUint16(32, 2, true);
  bytes.setUint16(34, 16, true);
  text(36, "data");
  bytes.setUint32(40, frames * 2, true);
  for (let i = 0; i < frames; i += 1)
    bytes.setInt16(44 + i * 2, value * 0x7fff, true);
  return bytes.buffer;
}

async function film() {
  const output = new MediaOutput({
    format: new MovOutputFormat(),
    target: new BufferTarget(),
  });
  const video = new EncodedVideoPacketSource("avc");
  const audio = new EncodedAudioPacketSource("pcm-s16");
  output.addVideoTrack(video, { frameRate: 30 });
  output.addAudioTrack(audio);
  await output.start();
  const picture = new Uint8Array(25e6 / 8 / 30);
  const sound = new Uint8Array(1600 * 2 * 2).fill(8);
  for (let index = 0; index < 12 * 30; index += 1) {
    await video.add(
      new EncodedPacket(picture, "key", index / 30, 1 / 30),
      index === 0
        ? {
            decoderConfig: {
              codec: "avc1.64001e",
              codedWidth: 1920,
              codedHeight: 1080,
              description: new Uint8Array([
                1, 0x64, 0, 0x1e, 0xff, 0xe1, 0, 4, 0x67, 0x64, 0, 0x1e, 1, 0,
                2, 0x68, 0xce,
              ]),
            },
          }
        : undefined,
    );
    await audio.add(
      new EncodedPacket(sound, "key", index / 30, 1 / 30),
      index === 0
        ? {
            decoderConfig: {
              codec: "pcm-s16",
              numberOfChannels: 2,
              sampleRate: 48_000,
            },
          }
        : undefined,
    );
  }
  await output.finalize();
  return new Uint8Array(output.target.buffer);
}

const server = { served: null, latency: 0, mbit: 0, onRequest: () => {} };
const FILM_URL = "https://media.test/film.mov";
const engineFetch = globalThis.fetch;
globalThis.fetch = async (url, init) => {
  if (String(url) !== FILM_URL) return engineFetch(url, init);
  const { served, latency, mbit } = server;
  const [, first, last] = /^bytes=(\d+)-(\d+)$/.exec(init.headers.range);
  server.onRequest();
  await settle(latency);
  let at = Number(first);
  const end = Number(last) + 1;
  return new Response(
    new ReadableStream({
      async pull(controller) {
        const part = served.subarray(at, Math.min(end, at + 65_536));
        await settle((part.length * 8) / (mbit * 1000));
        controller.enqueue(part);
        at += part.length;
        if (at === end) controller.close();
      },
    }),
    {
      status: 206,
      headers: { "content-range": `bytes ${first}-${last}/${served.length}` },
    },
  );
};

async function playsInto(latency, mbit) {
  const { RangeFile, dropRangeBlocks } =
    await import("../dist/browser/runtime/range-file.js");
  const { MediabunnyAudioDecoder } = await import("alpha2/mediabunny");
  server.served ??= await film();
  Object.assign(server, { latency: 0, mbit: 10_000 });
  const files = {
    first: new File([wav(8, 0.25)], "first.wav", { type: "audio/wav" }),
    film: new RangeFile({
      url: FILM_URL,
      name: "film.mov",
      size: server.served.length,
      type: "video/quicktime",
    }),
  };
  const { bridge, editor, messages, end } = await preview({
    waveforms: false,
    mediaAdapter: {
      stage: async ({ id, fingerprint }) => ({
        runtime: {
          id,
          kind: "audio",
          file: files[id],
          hasAudio: true,
          audioDecodable: true,
          audioStreams: [{ channels: id === "film" ? 2 : 1, default: true }],
        },
        description: {},
        fingerprint,
        dispose() {},
      }),
    },
  });
  try {
    await bridge.importFiles(
      Object.keys(files).map((id, n) => ({
        id,
        name: id,
        fingerprint: {
          content_sha256: String(n + 1).repeat(64),
          byte_length: 10,
        },
      })),
    );
    (
      await MediabunnyAudioDecoder.open(
        "film",
        files.film,
        await import("alpha2/wasm"),
      )
    ).close();
    const clip = (id, start, stop, from) => ({
      id: `c-${id}`,
      source_id: id,
      timeline_range: { start, end: stop },
      source_range: { start: from, end: from + stop - start },
    });
    const placed = editor.dispatch({
      type: "track.add",
      track: {
        id: "a",
        kind: "audio",
        name: "A",
        clips: [
          clip("first", 0, SECOND, 0),
          clip("film", SECOND, 7 * SECOND, 5 * SECOND),
        ],
      },
    });
    assert.ok(placed.ok, placed.error?.message);
    await settle(100);
    Object.assign(server, { latency, mbit });
    const asked = [];
    server.onRequest = () => asked.push(bridge.tick);
    await bridge.play();
    let last = bridge.tick;
    const back = [];
    const until = performance.now() + 4000;
    while (performance.now() < until) {
      await settle(5);
      const { tick } = bridge;
      if (tick < last) back.push(`${seconds(last)} s to ${seconds(tick)} s`);
      last = tick;
    }
    assert.deepEqual(messages(), []);
    return { back, asked };
  } finally {
    await end();
    dropRangeBlocks(files.film);
  }
}

test(
  "the picture does not go back at a cut to a film read at once",
  { skip },
  async () => {
    assert.deepEqual((await playsInto(0, 10_000)).back, []);
  },
);

for (const [latency, mbit] of [
  [30, 200],
  [80, 100],
  [150, 50],
  [300, 50],
])
  test(
    `the picture does not go back at a cut to a film on a server of ${latency} ms and ${mbit} Mbit/s, whose sound is read ahead`,
    { skip },
    async () => {
      const { back, asked } = await playsInto(latency, mbit);
      assert.deepEqual(back, []);
      assert.ok(asked[0] < SECOND / 4, `the film is asked for at ${asked[0]}`);
    },
  );
