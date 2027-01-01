import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { ALL_FORMATS, BufferSource, Input } from "mediabunny";

import { readAudioSpeakers } from "../dist/audio-layout.js";
import { decodeRefusalMessage } from "../dist/hdr-frames.js";
import {
  audioSettingsChange,
  readVideoOrientation,
  videoSettingsChange,
} from "../dist/media.js";
import { withOneByteTrackNumbers } from "./matroska-tracks.mjs";

const corpus = (name) =>
  readFileSync(join(import.meta.dirname, "../../../../tests/corpus", name));
const wasmDirectory = join(import.meta.dirname, "../wasm");
const built = existsSync(join(wasmDirectory, "alpha2_wasm.js"));
const skip = !built && "the wasm package is not built";
const wasm = built
  ? await import(pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href)
  : null;
await wasm?.default({
  module_or_path: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
});

function* boxes(bytes, start, end) {
  for (let at = start; at + 8 <= end;) {
    const size = bytes.readUInt32BE(at);
    yield { at, size, type: bytes.toString("latin1", at + 4, at + 8) };
    at += size;
  }
}
const inside = (bytes, box, type) =>
  [...boxes(bytes, box.at + 8, box.at + box.size)].filter(
    (child) => child.type === type,
  );
const moovOf = (bytes) =>
  [...boxes(bytes, 0, bytes.length)].find((box) => box.type === "moov");

function withTrackIds(file, ids) {
  const bytes = Buffer.from(file);
  const traks = inside(bytes, moovOf(bytes), "trak");
  assert.equal(traks.length, ids.length);
  for (const [index, trak] of traks.entries()) {
    const [tkhd] = inside(bytes, trak, "tkhd");
    assert.equal(bytes[tkhd.at + 8], 0);
    bytes.writeUInt32BE(ids[index], tkhd.at + 20);
  }
  return bytes;
}

function withTrackLackingSampleTableFirst(file) {
  const moov = moovOf(file);
  assert.equal(moov.at + moov.size, file.length);
  const [trak] = inside(file, moov, "trak");
  const copy = Buffer.from(file.subarray(trak.at, trak.at + trak.size));
  const [tkhd] = inside(copy, { at: 0, size: copy.length }, "tkhd");
  copy.writeUInt32BE(99, tkhd.at + 20);
  for (const [index, value] of [
    65536,
    0,
    0,
    0,
    65536,
    0,
    0,
    0,
    2 ** 30,
  ].entries())
    copy.writeInt32BE(value, tkhd.at + 48 + 4 * index);
  copy.write("free", copy.indexOf("stbl"), "latin1");
  const bytes = Buffer.concat([
    file.subarray(0, trak.at),
    copy,
    file.subarray(trak.at),
  ]);
  bytes.writeUInt32BE(moov.size + copy.length, moov.at);
  return bytes;
}

async function withTracks(bytes, use) {
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    return await use(input);
  } finally {
    input.dispose();
  }
}

const orientation = (bytes) =>
  withTracks(bytes, async (input) => {
    const track = await input.getPrimaryVideoTrack();
    return await readVideoOrientation(bytes, track);
  });
const settingsChange = (bytes) =>
  withTracks(bytes, async (input) => {
    const track = await input.getPrimaryVideoTrack();
    return await videoSettingsChange(bytes, track.number);
  });
const speakers = (bytes) =>
  withTracks(bytes, async (input) => {
    const read = (offset, length) =>
      Promise.resolve(bytes.subarray(offset, offset + length));
    return await Promise.all(
      (await input.getAudioTracks()).map((track) =>
        readAudioSpeakers(wasm, read, bytes.length, track, null),
      ),
    );
  });

const mirrored = corpus("h264-bt709-hflip.mp4");
const turned = corpus("h264-bt709-transverse.mkv");
const joined = corpus("h264-joined-profiles.mp4");
const twoAudios = corpus("audio-two-streams.mov");

test("a track is read by its place, whatever ID the container gives it", async () => {
  const seven = withTrackIds(mirrored, [7, 3]);
  assert.deepEqual(await orientation(seven), {
    rotationDegrees: 0,
    mirror: true,
  });
  assert.equal(await settingsChange(withTrackIds(joined, [7])), true);
  const matroska = withOneByteTrackNumbers(turned, (number) => number + 4);
  assert.deepEqual(await orientation(matroska), {
    rotationDegrees: 90,
    mirror: true,
  });
});

test(
  "each audio track of an MP4 with its own IDs keeps its speakers",
  { skip },
  async () => {
    const declared = await speakers(twoAudios);
    assert.deepEqual(
      declared.map((layout) => layout?.length),
      [2, 4],
    );
    assert.deepEqual(await speakers(withTrackIds(twoAudios, [7, 3])), declared);
  },
);

test("a track without a sample table does not take the place of the next one", async () => {
  assert.deepEqual(
    await orientation(withTrackLackingSampleTableFirst(mirrored)),
    {
      rotationDegrees: 0,
      mirror: true,
    },
  );
  assert.equal(
    await settingsChange(withTrackLackingSampleTableFirst(joined)),
    true,
  );
});

test(
  "an audio track without a sample table does not take the speakers of the next one",
  { skip },
  async () => {
    assert.deepEqual(
      await speakers(withTrackLackingSampleTableFirst(twoAudios)),
      await speakers(twoAudios),
    );
  },
);

test(
  "sound joined from parts of other settings changes them, of equal ones not",
  { skip },
  async () => {
    for (const [name, changes] of [
      ["aac-joined.m4a", true],
      ["joined-aac-alac.m4a", true],
      ["joined-aac-mono-stereo.m4a", true],
      ["joined-alac-depths.m4a", true],
      ["joined-alac-rates.m4a", true],
      ["joined-alac-stereo-mono.m4a", true],
      ["joined-flac-depths.mp4", true],
      ["joined-aac-equal.m4a", false],
      ["aac-joined-first.m4a", false],
      ["h264-bt709-copy.mp4", false],
      ["audio-flac.ogg", false],
      ["audio-opus-pages.ogg", false],
      ["audio-chained.oga", true],
    ])
      assert.equal(
        await audioSettingsChange(corpus(name), 1, wasm),
        changes,
        name,
      );
    assert.equal(
      await audioSettingsChange(corpus("aac-joined.m4a"), 2, wasm),
      false,
    );
  },
);

test("the refusal of joined sound says what changes and what to do", () => {
  assert.equal(
    decodeRefusalMessage("take.m4a", {
      kind: "audio",
      codec: "mp4a.40.2",
      channels: 2,
      changesSettings: true,
    }),
    "take.m4a is AAC audio with 2 channels: its coding settings change partway, which browsers' decoders cannot follow. Convert it, or export with the native host.",
  );
});
