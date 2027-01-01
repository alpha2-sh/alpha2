import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  ALL_FORMATS,
  BufferSource,
  EncodedPacketSink,
  Input,
} from "mediabunny";

import { INPUT_FORMATS } from "../dist/mediabunny.js";

const corpus = new URL("../../../../tests/corpus/", import.meta.url);
const CLOCK = 90_000;
const FILES_APART = 400 * CLOCK;

async function packets(name, kind, seconds) {
  const input = new Input({
    source: new BufferSource(readFileSync(new URL(name, corpus))),
    formats: INPUT_FORMATS,
  });
  try {
    const track =
      kind === "video"
        ? await input.getPrimaryVideoTrack()
        : await input.getPrimaryAudioTrack();
    const sink = new EncodedPacketSink(track);
    const times = [];
    const first =
      seconds === undefined
        ? await sink.getFirstPacket()
        : await sink.getPacket(seconds);
    for await (const packet of sink.packets(first))
      times.push(Math.round(packet.timestamp * CLOCK));
    return times;
  } finally {
    input.dispose();
  }
}

for (const kind of ["video", "audio"])
  test(`the ${kind} of a transport stream is counted on past its clock's wrap`, async () => {
    const wrapping = await packets("clock-wraps.ts", kind);
    const other = await packets("clock-before-wrap.ts", kind);
    const wrap = 2 ** 33;
    assert.ok(wrapping[0] < wrap && wrapping.at(-1) > wrap, `${wrapping}`);
    assert.deepEqual(
      wrapping,
      other.map((time) => time + FILES_APART),
    );
    for (const at of [0.5, 1.5]) {
      const seconds = wrapping[0] / CLOCK + at;
      assert.deepEqual(
        await packets("clock-wraps.ts", kind, seconds),
        (await packets("clock-before-wrap.ts", kind, seconds - 400)).map(
          (time) => time + FILES_APART,
        ),
      );
    }
  });

test("every format mediabunny knows is read", () => {
  assert.deepEqual(
    INPUT_FORMATS.map((format) => format.name),
    ALL_FORMATS.map((format) => format.name),
  );
});
