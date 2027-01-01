// The rules follow FFmpeg's demuxers and decoders.
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";
import {
  aacChannelConfiguration,
  aacSpeakers,
  ac3Speakers,
  chnlSpeakers,
  codecSpeakers,
  dtsSpeakers,
  movChanSpeakers,
  readAudioSpeakers,
  speakersOfMask,
  wavSpeakers,
} from "../dist/audio-layout.js";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const wasmBuilt = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
const skip =
  !wasmBuilt &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the packaged wasm is not built",
  );
let wasm = null;
if (wasmBuilt) {
  wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
}

const corpus = join(import.meta.dirname, "../../../../tests/corpus");

class BitWriter {
  bits = [];
  put(value, count) {
    for (let bit = count - 1; bit >= 0; bit -= 1)
      this.bits.push(Math.floor(value / 2 ** bit) % 2);
    return this;
  }
  align() {
    while (this.bits.length % 8) this.bits.push(0);
    return this;
  }
  bytes(length = 0) {
    this.align();
    const bytes = new Uint8Array(Math.max(length, this.bits.length / 8));
    for (let index = 0; index < this.bits.length; index += 1)
      bytes[index >> 3] |= this.bits[index] << (7 - (index & 7));
    return bytes;
  }
}

function audioSpecificConfig(objectType, frequency, configuration) {
  const bits = [];
  const put = (value, count) => {
    for (let bit = count - 1; bit >= 0; bit -= 1) bits.push((value >> bit) & 1);
  };
  if (objectType >= 31) {
    put(31, 5);
    put(objectType - 32, 6);
  } else put(objectType, 5);
  put(frequency, 4);
  if (frequency === 15) put(48_000, 24);
  put(configuration, 4);
  put(0, 3);
  while (bits.length % 8) bits.push(0);
  return Uint8Array.from({ length: bits.length / 8 }, (_, byte) =>
    bits.slice(byte * 8, byte * 8 + 8).reduce((value, bit) => value * 2 + bit),
  );
}

function opusHead(channels, family) {
  const head = new Uint8Array(family === 0 ? 19 : 21 + channels);
  head.set(new TextEncoder().encode("OpusHead"));
  head[8] = 1;
  head[9] = channels;
  head[18] = family;
  return head;
}

function chan(tag, bitmap = 0, labels = []) {
  const bytes = new Uint8Array(12 + labels.length * 20);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, tag);
  view.setUint32(4, bitmap);
  view.setUint32(8, labels.length);
  labels.forEach((label, index) => view.setUint32(12 + index * 20, label));
  return bytes;
}

function fmt(channels, mask, formatTag = 0xfffe) {
  const bytes = new Uint8Array(40);
  const view = new DataView(bytes.buffer);
  view.setUint16(0, formatTag, true);
  view.setUint16(2, channels, true);
  view.setUint16(16, 22, true);
  view.setUint32(20, mask, true);
  return bytes;
}

test("a channel mask names its speakers in bit order", { skip }, () => {
  assert.deepEqual(speakersOfMask(wasm, 0x7n), ["FL", "FR", "FC"]);
  assert.deepEqual(speakersOfMask(wasm, 0x33n), ["FL", "FR", "BL", "BR"]);
  // Past bit 31 are FFmpeg's extra speakers.
  assert.deepEqual(speakersOfMask(wasm, (1n << 20n) | (1n << 35n)), [
    "UNK",
    "LFE2",
  ]);
});

test(
  "a WAVE file declares a layout by an extensible format's channel mask of its channel count",
  { skip },
  () => {
    assert.deepEqual(wavSpeakers(wasm, fmt(3, 0x7), 3), ["FL", "FR", "FC"]);
    assert.deepEqual(wavSpeakers(wasm, fmt(4, 0x33), 4), [
      "FL",
      "FR",
      "BL",
      "BR",
    ]);
    // FFmpeg's RIFF demuxer ignores a mask of another count.
    assert.equal(wavSpeakers(wasm, fmt(4, 0x7), 4), null);
    assert.equal(wavSpeakers(wasm, fmt(2, 0), 2), null);
    assert.equal(wavSpeakers(wasm, fmt(2, 0x3, 1), 2), null);
  },
);

test(
  "a QuickTime chan box declares a layout as FFmpeg's mov_chan reads it",
  { skip },
  () => {
    // kAudioChannelLayoutTag_MPEG_3_0_B
    assert.deepEqual(movChanSpeakers(wasm, chan((114 << 16) | 3), 3), [
      "FC",
      "FL",
      "FR",
    ]);
    assert.deepEqual(movChanSpeakers(wasm, chan((108 << 16) | 4), 4), [
      "FL",
      "FR",
      "BL",
      "BR",
    ]);
    assert.equal(movChanSpeakers(wasm, chan((114 << 16) | 3), 4), null);
    assert.equal(movChanSpeakers(wasm, chan((147 << 16) | 0), 2), null);
    assert.equal(movChanSpeakers(wasm, chan((190 << 16) | 2), 2), null);
    assert.equal(movChanSpeakers(wasm, chan((107 << 16) | 4), 4), null);
    assert.deepEqual(movChanSpeakers(wasm, chan(0x10000, 0x7), 3), [
      "FL",
      "FR",
      "FC",
    ]);
    assert.equal(movChanSpeakers(wasm, chan(0x10000, 0x7), 2), null);
    assert.deepEqual(movChanSpeakers(wasm, chan(0, 0, [3, 1, 2]), 3), [
      "FC",
      "FL",
      "FR",
    ]);
    assert.deepEqual(movChanSpeakers(wasm, chan(0, 0, [35, 36, 37, 99]), 4), [
      "WL",
      "WR",
      "LFE2",
      "UNK",
    ]);
    assert.equal(movChanSpeakers(wasm, chan(0, 0, [3, 1]), 3), null, "too few");
  },
);

test(
  "a codec's own header lays its planes out as FFmpeg's decoder delivers them",
  { skip },
  () => {
    for (const [configuration, channels, speakers] of [
      [1, 1, ["FC"]],
      [3, 3, ["FL", "FR", "FC"]],
      [4, 4, ["FL", "FR", "FC", "BC"]],
      [6, 6, ["FL", "FR", "FC", "LFE", "BL", "BR"]],
      // FFmpeg decodes configuration 7 as 7.1, not the specification's 7.1(wide).
      [7, 8, ["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"]],
      [11, 7, ["FL", "FR", "FC", "LFE", "BL", "BR", "BC"]],
      [12, 8, ["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"]],
      [
        13,
        24,
        "FL FR FC LFE BL BR FLC FRC BC SL SR TC TFL TFC TFR TBL TBC TBR LFE2 TSL TSR BFC BFL BFR".split(
          " ",
        ),
      ],
      [14, 8, ["FL", "FR", "FC", "LFE", "BL", "BR", "TFL", "TFR"]],
    ]) {
      const config = audioSpecificConfig(2, 3, configuration);
      assert.equal(aacChannelConfiguration(wasm, config), configuration);
      assert.deepEqual(codecSpeakers(wasm, "aac", config, channels), speakers);
    }
    assert.equal(
      aacChannelConfiguration(wasm, audioSpecificConfig(42, 15, 5)),
      5,
    );
    assert.equal(
      codecSpeakers(wasm, "aac", audioSpecificConfig(2, 3, 0), 6),
      null,
    );
    assert.deepEqual(
      codecSpeakers(wasm, "aac", audioSpecificConfig(2, 3, 0), 2),
      ["FL", "FR"],
    );
    assert.deepEqual(codecSpeakers(wasm, "aac", null, 3), ["FL", "FR", "FC"]);
    assert.deepEqual(codecSpeakers(wasm, "aac", null, 8), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "BL",
      "BR",
      "SL",
      "SR",
    ]);
    assert.equal(codecSpeakers(wasm, "aac", null, 7), null);
    assert.deepEqual(codecSpeakers(wasm, "opus", opusHead(3, 1), 3), [
      "FL",
      "FR",
      "FC",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "opus", opusHead(6, 1), 6), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "BL",
      "BR",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "opus", opusHead(2, 0), 2), [
      "FL",
      "FR",
    ]);
    assert.equal(codecSpeakers(wasm, "opus", opusHead(4, 2), 4), null);
    assert.equal(codecSpeakers(wasm, "opus", opusHead(4, 0), 4), null);
    assert.deepEqual(codecSpeakers(wasm, "vorbis", null, 7), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "BC",
      "SL",
      "SR",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "flac", null, 5), [
      "FL",
      "FR",
      "FC",
      "SL",
      "SR",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "flac", null, 4), [
      "FL",
      "FR",
      "BL",
      "BR",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "mp3", null, 1), ["FC"]);
    assert.equal(codecSpeakers(wasm, "ac3", null, 6), null);
    assert.equal(codecSpeakers(wasm, "vorbis", null, 9), null);
  },
);

/** `front`, `side` and `back` are strings of `S` (SCE) and `C` (CPE). */
function pceConfig({
  front = "",
  side = "",
  back = "",
  lfe = 0,
  cc = 0,
  comment = "",
}) {
  const writer = new BitWriter().put(2, 5).put(3, 4).put(0, 4);
  writer.put(0, 3); // frame length, core coder, extension
  writer.put(0, 4).put(1, 2).put(3, 4); // element tag, object type, sampling index
  writer.put(front.length, 4).put(side.length, 4).put(back.length, 4);
  writer.put(lfe, 2).put(0, 3).put(cc, 4).put(0, 3);
  for (const elements of [front, side, back])
    elements
      .split("")
      .forEach((element, id) =>
        writer.put(element === "C" ? 1 : 0, 1).put(id, 4),
      );
  for (let id = 0; id < lfe; id += 1) writer.put(id, 4);
  for (let id = 0; id < cc; id += 1) writer.put(0, 1).put(id, 4);
  writer.align().put(comment.length, 8);
  for (const character of comment) writer.put(character.charCodeAt(0), 8);
  return writer.bytes();
}

test(
  "an AAC program config element lays its planes out as FFmpeg's decoder assigns them",
  { skip },
  () => {
    // FFmpeg's encoder writes quad this way.
    assert.deepEqual(aacSpeakers(wasm, pceConfig({ front: "C", back: "C" })), [
      "FL",
      "FR",
      "BL",
      "BR",
    ]);
    assert.deepEqual(
      aacSpeakers(wasm, pceConfig({ front: "SC", back: "C", lfe: 1 })),
      ["FL", "FR", "FC", "LFE", "BL", "BR"],
    );
    assert.deepEqual(
      aacSpeakers(wasm, pceConfig({ front: "SC", back: "CS" })),
      ["FL", "FR", "FC", "BL", "BR", "BC"],
    );
    assert.deepEqual(
      aacSpeakers(wasm, pceConfig({ front: "SC", back: "CC", lfe: 1 })),
      ["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"],
    );
    assert.deepEqual(
      aacSpeakers(wasm, pceConfig({ front: "SC", cc: 1, comment: "alpha2" })),
      ["FL", "FR", "FC"],
    );
    // FFmpeg cannot assign a front SCE after a pair, or side elements.
    assert.equal(aacSpeakers(wasm, pceConfig({ front: "CS", lfe: 1 })), null);
    assert.equal(
      aacSpeakers(wasm, pceConfig({ front: "SC", side: "C" })),
      null,
    );
    assert.equal(
      codecSpeakers(wasm, "aac", pceConfig({ front: "CS", lfe: 1 }), 4),
      null,
    );
    const truncated = pceConfig({ front: "SC", back: "C" }).subarray(0, 5);
    assert.equal(aacSpeakers(wasm, truncated), undefined);
    assert.equal(codecSpeakers(wasm, "aac", truncated, 5), null);
    const psConfig = new BitWriter()
      .put(29, 5)
      .put(6, 4)
      .put(1, 4)
      .put(3, 4)
      .put(2, 5)
      .put(0, 3)
      .bytes();
    assert.deepEqual(aacSpeakers(wasm, psConfig), ["FL", "FR"]);
    assert.deepEqual(codecSpeakers(wasm, "aac", psConfig, 2), ["FL", "FR"]);
  },
);

function chnl(configuration, rest) {
  return Uint8Array.of(1, configuration, ...rest);
}

test(
  "an ISO chnl box declares a layout as FFmpeg's ff_mov_read_chnl reads it",
  { skip },
  () => {
    assert.deepEqual(chnlSpeakers(wasm, chnl(3, [0, 0, 0, 0, 0, 0, 0, 0]), 3), [
      "FC",
      "FL",
      "FR",
    ]);
    assert.deepEqual(chnlSpeakers(wasm, chnl(6, [0, 0, 0, 0, 0, 0, 0, 0]), 6), [
      "FC",
      "FL",
      "FR",
      "SL",
      "SR",
      "LFE",
    ]);
    // Bit n is the configuration's channel n.
    assert.deepEqual(
      chnlSpeakers(wasm, chnl(6, [0, 0, 0, 0, 0, 0, 0, 0b100000]), 5),
      ["FC", "FL", "FR", "SL", "SR"],
    );
    assert.equal(
      chnlSpeakers(wasm, chnl(3, [0, 0, 0, 0, 0, 0, 0, 0]), 4),
      null,
    );
    assert.equal(
      chnlSpeakers(wasm, chnl(8, [0, 0, 0, 0, 0, 0, 0, 0]), 2),
      null,
    );
    assert.equal(
      chnlSpeakers(wasm, chnl(3, [0, 0, 0, 0, 0, 0, 0, 0b1000]), 2),
      null,
    );
    // Position 126 is explicit and names no speaker.
    assert.deepEqual(chnlSpeakers(wasm, chnl(0, [0, 1, 8, 9]), 4), [
      "FL",
      "FR",
      "BL",
      "BR",
    ]);
    assert.deepEqual(chnlSpeakers(wasm, chnl(0, [126, 0, 0, 0, 2, 50]), 3), [
      "UNK",
      "FC",
      "UNK",
    ]);
    assert.equal(chnlSpeakers(wasm, chnl(0, [0, 1]), 3), null, "truncated");
    assert.equal(
      chnlSpeakers(wasm, chnl(0, [127, 127]), 2),
      null,
      "no named speaker",
    );
    assert.equal(chnlSpeakers(wasm, Uint8Array.of(2, 0, 0, 1), 2), null);
  },
);

function eac3Frame({
  dependent = false,
  mode,
  lfe = false,
  channelMap = null,
  blocks = 3,
  size = 64,
}) {
  const writer = new BitWriter()
    .put(0x0b77, 16)
    .put(dependent ? 1 : 0, 2)
    .put(0, 3);
  writer
    .put(size / 2 - 1, 11)
    .put(0, 2)
    .put(blocks, 2)
    .put(mode, 3)
    .put(lfe ? 1 : 0, 1);
  writer.put(16, 5).put(27, 5).put(0, 1); // bsid, dialnorm, no compression
  if (mode === 0) writer.put(27, 5).put(0, 1);
  if (dependent) {
    writer.put(channelMap === null ? 0 : 1, 1);
    if (channelMap !== null) writer.put(channelMap, 16);
  }
  return writer.bytes(size);
}

function ac3Frame(mode, lfe) {
  const writer = new BitWriter()
    .put(0x0b77, 16)
    .put(0, 16)
    .put(0, 2)
    .put(10, 6);
  writer.put(8, 5).put(0, 3).put(mode, 3);
  if (mode === 2) writer.put(0, 2);
  else {
    if (mode & 1 && mode !== 1) writer.put(0, 2);
    if (mode & 4) writer.put(0, 2);
  }
  return writer.put(lfe ? 1 : 0, 1).bytes(32);
}

test(
  "an AC-3 or E-AC-3 frame lays its planes out as FFmpeg's decoder does",
  { skip },
  () => {
    assert.deepEqual(ac3Speakers(wasm, ac3Frame(7, true)), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "SL",
      "SR",
    ]);
    assert.deepEqual(ac3Speakers(wasm, ac3Frame(4, false)), ["FL", "FR", "BC"]);
    assert.deepEqual(
      ac3Speakers(wasm, ac3Frame(0, false)),
      ["FL", "FR"],
      "dual mono",
    );
    assert.deepEqual(codecSpeakers(wasm, "ac3", null, 6, ac3Frame(7, true)), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "SL",
      "SR",
    ]);
    // The dependent frame's map adds the back pair (bit 6 from the most significant).
    const independent = eac3Frame({ mode: 7, lfe: true });
    const backPair = eac3Frame({
      dependent: true,
      mode: 2,
      channelMap: 1 << 9,
    });
    const packet = Uint8Array.of(...independent, ...backPair);
    assert.deepEqual(ac3Speakers(wasm, packet), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "BL",
      "BR",
      "SL",
      "SR",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "eac3", null, 8, packet), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "BL",
      "BR",
      "SL",
      "SR",
    ]);
    const otherBlocks = eac3Frame({
      dependent: true,
      mode: 2,
      channelMap: 1 << 9,
      blocks: 2,
    });
    assert.deepEqual(
      ac3Speakers(wasm, Uint8Array.of(...independent, ...otherBlocks)),
      ["FL", "FR", "FC", "LFE", "SL", "SR"],
    );
    const unmapped = eac3Frame({ dependent: true, mode: 2 });
    assert.equal(
      ac3Speakers(wasm, Uint8Array.of(...independent, ...unmapped)).length,
      6,
    );
    assert.equal(ac3Speakers(wasm, backPair), undefined);
    assert.equal(codecSpeakers(wasm, "eac3", null, 2, backPair), null);
    assert.equal(codecSpeakers(wasm, "ac3", null, 5, ac3Frame(7, true)), null);
  },
);

function dtsFrame({ mode = 9, lfe = 1, extension = null } = {}) {
  const writer = new BitWriter()
    .put(0x7ffe8001, 32)
    .put(1, 1)
    .put(31, 5)
    .put(0, 1);
  writer.put(15, 7).put(1023, 14).put(mode, 6).put(13, 4).put(15, 5).put(0, 1);
  writer
    .put(0, 4)
    .put(extension ?? 0, 3)
    .put(extension === null ? 0 : 1, 1)
    .put(0, 1)
    .put(lfe, 2);
  return writer.bytes(1024);
}

test(
  "a DTS core lays its planes out as FFmpeg's decoder does",
  { skip },
  () => {
    assert.deepEqual(dtsSpeakers(wasm, dtsFrame()), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "SL",
      "SR",
    ]);
    assert.deepEqual(dtsSpeakers(wasm, dtsFrame({ mode: 7, lfe: 0 })), [
      "FL",
      "FR",
      "FC",
      "BC",
    ]);
    assert.deepEqual(dtsSpeakers(wasm, dtsFrame({ extension: 2 })), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "SL",
      "SR",
    ]);
    const swapped = dtsFrame().map((_, at, frame) => frame[at ^ 1]);
    assert.deepEqual(dtsSpeakers(wasm, swapped), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "SL",
      "SR",
    ]);
    assert.deepEqual(codecSpeakers(wasm, "dts", null, 6, dtsFrame()), [
      "FL",
      "FR",
      "FC",
      "LFE",
      "SL",
      "SR",
    ]);
    assert.equal(dtsSpeakers(wasm, dtsFrame({ extension: 0 })), null);
    assert.equal(dtsSpeakers(wasm, dtsFrame({ extension: 6 })), null);
    const substream = Uint8Array.of(
      ...dtsFrame(),
      0x64,
      0x58,
      0x20,
      0x25,
      0,
      0,
      0,
      0,
    );
    assert.equal(dtsSpeakers(wasm, substream), null);
    assert.equal(dtsSpeakers(wasm, dtsFrame({ lfe: 3 })), null);
    assert.equal(
      dtsSpeakers(
        wasm,
        Uint8Array.of(0x64, 0x58, 0x20, 0x25, ...new Uint8Array(60)),
      ),
      null,
    );
  },
);

function flacHead(comments) {
  const encoder = new TextEncoder();
  const streamInfo = new Uint8Array(34);
  streamInfo[12] = 0b0000_0110; // four channels
  const vendor = encoder.encode("alpha2");
  const entries = comments.map((comment) => encoder.encode(comment));
  const block = new Uint8Array(
    8 +
      vendor.length +
      entries.reduce((total, entry) => total + 4 + entry.length, 0),
  );
  const view = new DataView(block.buffer);
  view.setUint32(0, vendor.length, true);
  block.set(vendor, 4);
  let at = 4 + vendor.length;
  view.setUint32(at, entries.length, true);
  at += 4;
  for (const entry of entries) {
    view.setUint32(at, entry.length, true);
    block.set(entry, at + 4);
    at += 4 + entry.length;
  }
  const header = (type, last, length) =>
    Uint8Array.of(
      (last ? 0x80 : 0) | type,
      length >> 16,
      (length >> 8) & 0xff,
      length & 0xff,
    );
  return Uint8Array.of(
    ...encoder.encode("fLaC"),
    ...header(0, false, 34),
    ...streamInfo,
    ...header(4, true, block.length),
    ...block,
  );
}

const reader = (bytes) => async (offset, length) =>
  bytes.subarray(offset, offset + length);

function flacSpeakers(file, description = null, channels = 4) {
  return readAudioSpeakers(
    wasm,
    reader(file),
    file.length,
    { number: 1, codec: "flac", numberOfChannels: channels },
    description,
  );
}

test(
  "a FLAC channel-mask comment declares a layout where FFmpeg's demuxers read one",
  { skip },
  async () => {
    const fourZero = ["FL", "FR", "FC", "BC"];
    const quad = ["FL", "FR", "BL", "BR"];
    assert.deepEqual(
      await flacSpeakers(flacHead(["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107"])),
      fourZero,
    );
    // strtol bases, case-insensitive keys, leading space and trailing text.
    for (const value of [
      "263",
      "0407",
      "0X107",
      " +0x107;0x33",
      "263 speakers",
    ])
      assert.deepEqual(
        await flacSpeakers(
          flacHead(["TITLE=x", `waveformatextensible_channel_mask=${value}`]),
        ),
        fourZero,
        value,
      );
    assert.deepEqual(
      await flacSpeakers(
        flacHead([
          "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107",
          "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x33",
        ]),
      ),
      fourZero,
    );
    // A mask FFmpeg refuses leaves FLAC's own four-channel order.
    for (const value of ["0", "0x40000", "-263", "0x7", "speakers"])
      assert.deepEqual(
        await flacSpeakers(
          flacHead([`WAVEFORMATEXTENSIBLE_CHANNEL_MASK=${value}`]),
        ),
        quad,
        value,
      );
    const id3 = Uint8Array.of(
      0x49,
      0x44,
      0x33,
      4,
      0,
      0,
      0,
      0,
      0,
      5,
      1,
      2,
      3,
      4,
      5,
    );
    assert.deepEqual(
      await flacSpeakers(
        Uint8Array.of(
          ...id3,
          ...flacHead(["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107"]),
        ),
      ),
      fourZero,
    );
    // An MP4 description has no EBML head and is not read.
    const blocks = flacHead(["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107"]);
    const matroska = Uint8Array.of(0x1a, 0x45, 0xdf, 0xa3, 0, 0, 0, 0);
    assert.deepEqual(await flacSpeakers(matroska, blocks), fourZero);
    assert.deepEqual(await flacSpeakers(new Uint8Array(16), blocks), quad);
  },
);

test(
  "a FLAC comment block with an impossible length has no speakers",
  { skip },
  () => {
    for (const vendor of [
      0, 1, 0x7fffffff, 0xfffffff7, 0xfffffff8, 0xfffffffb, 0xfffffffc,
      0xffffffff,
    ]) {
      const block = new Uint8Array(8);
      new DataView(block.buffer).setUint32(0, vendor, true);
      const description = flacHead([]).slice(0, 42);
      const whole = Uint8Array.of(
        ...description,
        ...[0x84, 0, 0, block.length],
        ...block,
      );
      assert.equal(wasm.flacCommentAudioSpeakers(block, 4), undefined);
      assert.equal(wasm.flacDescriptionAudioSpeakers(whole, 4), undefined);
    }
    const masked = flacHead(["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107"]);
    assert.deepEqual(wasm.flacDescriptionAudioSpeakers(masked, 4), [
      "FL",
      "FR",
      "FC",
      "BC",
    ]);
  },
);

test(
  "a codec whose decoder sets the layout is not laid out by its container",
  { skip },
  async () => {
    const wav = new Uint8Array(12 + 8 + 40);
    wav.set(new TextEncoder().encode("RIFF\0\0\0\0WAVEfmt "));
    new DataView(wav.buffer).setUint32(16, 40, true);
    wav.set(fmt(4, 0x107), 20);
    const track = (codec) => ({ number: 1, codec, numberOfChannels: 4 });
    assert.deepEqual(
      await readAudioSpeakers(
        wasm,
        reader(wav),
        wav.length,
        track("pcm-s16"),
        null,
      ),
      ["FL", "FR", "FC", "BC"],
    );
    assert.equal(
      await readAudioSpeakers(
        wasm,
        reader(wav),
        wav.length,
        track("aac"),
        pceConfig({ front: "CS", lfe: 1 }),
      ),
      null,
    );
    let asked = 0;
    const packet = async () => {
      asked += 1;
      return ac3Frame(6, false);
    };
    assert.deepEqual(
      await readAudioSpeakers(
        wasm,
        reader(wav),
        wav.length,
        track("ac3"),
        null,
        packet,
      ),
      ["FL", "FR", "SL", "SR"],
    );
    assert.equal(asked, 1);
    await readAudioSpeakers(
      wasm,
      reader(wav),
      wav.length,
      track("pcm-s16"),
      null,
      packet,
    );
    assert.equal(asked, 1, "a PCM track reads no packet");
  },
);

function box(type, ...parts) {
  const length = 8 + parts.reduce((sum, part) => sum + part.length, 0);
  const bytes = new Uint8Array(length);
  new DataView(bytes.buffer).setUint32(0, length);
  bytes.set(new TextEncoder().encode(type), 4);
  let at = 8;
  for (const part of parts) {
    bytes.set(part, at);
    at += part.length;
  }
  return bytes;
}

// A Blob hands out exact-size buffers, so a read past a box's end throws instead of reading on.
const blobReader = (bytes) => {
  const blob = new Blob([bytes]);
  return async (offset, length) =>
    new Uint8Array(await blob.slice(offset, offset + length).arrayBuffer());
};

test(
  "a moov ending in a truncated sample description or track header resolves without throwing",
  { skip },
  async () => {
    const pcm = { number: 1, codec: "pcm-s16", numberOfChannels: 3 };
    const tkhd = box("tkhd", new Uint8Array(84));
    new DataView(tkhd.buffer).setUint32(8 + 12, 1);
    // Full-box header and one entry, then an 8-byte entry with no sound description.
    const stsdHeader = Uint8Array.from([0, 0, 0, 0, 0, 0, 0, 1]);
    const shortEntry = box("lpcm");
    const truncatedEntry = box(
      "moov",
      box(
        "trak",
        tkhd,
        box(
          "mdia",
          box("minf", box("stbl", box("stsd", stsdHeader, shortEntry))),
        ),
      ),
    );
    assert.equal(
      await readAudioSpeakers(
        wasm,
        blobReader(truncatedEntry),
        truncatedEntry.length,
        pcm,
        null,
      ),
      null,
    );
    const shortHeader = box(
      "moov",
      box(
        "trak",
        box("tkhd", new Uint8Array(4)),
        box("chan", new Uint8Array(4), chan((114 << 16) | 3)),
      ),
    );
    assert.deepEqual(
      await readAudioSpeakers(
        wasm,
        blobReader(shortHeader),
        shortHeader.length,
        pcm,
        null,
      ),
      movChanSpeakers(wasm, chan((114 << 16) | 3), 3),
    );
  },
);

test(
  "every truncation of a file that declares its layout in a moov resolves without throwing",
  { skip },
  async () => {
    for (const [name, channels] of [
      ["audio-lcr.mov", 3],
      ["audio-ambisonic.mov", 4],
    ]) {
      const bytes = readFileSync(join(corpus, name));
      const view = new DataView(
        bytes.buffer,
        bytes.byteOffset,
        bytes.byteLength,
      );
      let moovAt = 0;
      while (
        String.fromCharCode(...bytes.subarray(moovAt + 4, moovAt + 8)) !==
        "moov"
      )
        moovAt += view.getUint32(moovAt);
      const track = { number: 1, codec: "pcm-s16", numberOfChannels: channels };
      for (
        let length = 0;
        length <= bytes.length;
        length += length < moovAt ? 997 : 1
      ) {
        const prefix = bytes.slice(0, length);
        await readAudioSpeakers(
          wasm,
          blobReader(prefix),
          prefix.length,
          track,
          null,
        );
      }
    }
  },
);

test("an MP4 top-level walk for moov stops after a bounded number of boxes", async () => {
  const boxes = 100_000;
  const bytes = new Uint8Array(boxes * 8 + 8);
  const view = new DataView(bytes.buffer);
  for (let index = 0; index < boxes; index += 1) {
    view.setUint32(index * 8, 8);
    bytes.set([0x66, 0x72, 0x65, 0x65], index * 8 + 4);
  }
  view.setUint32(boxes * 8, 8);
  bytes.set([0x6d, 0x6f, 0x6f, 0x76], boxes * 8 + 4);
  let reads = 0;
  const counted = async (offset, length) => {
    reads += 1;
    return bytes.subarray(offset, offset + length);
  };
  await readAudioSpeakers(
    wasm,
    counted,
    bytes.length,
    { number: 1, codec: "pcm-s16", numberOfChannels: 2 },
    null,
  );
  assert.ok(reads < 10_000, `${reads} reads`);
});

test(
  "a track without a layout box declares nothing although another has one",
  { skip },
  async () => {
    const mpeg51D = (124 << 16) | 6;
    const filmOrder = chan(mpeg51D);
    const hdlr = Buffer.concat([Buffer.alloc(8), Buffer.from("soun")]);
    const trak = (...layout) => {
      const entry = box("sowt", new Uint8Array(28), ...layout);
      const stsdHeader = Uint8Array.from([0, 0, 0, 0, 0, 0, 0, 1]);
      return box(
        "trak",
        box("tkhd", new Uint8Array(84)),
        box(
          "mdia",
          box("mdhd", new Uint8Array(24)),
          box("hdlr", hdlr),
          box("minf", box("stbl", box("stsd", stsdHeader, entry))),
        ),
      );
    };
    const file = box(
      "moov",
      trak(box("chan", new Uint8Array(4), filmOrder)),
      trak(),
    );
    const speakers = (number) =>
      readAudioSpeakers(
        wasm,
        blobReader(file),
        file.length,
        { number, codec: "pcm-s16", numberOfChannels: 6 },
        null,
      );
    assert.deepEqual(
      await speakers(1),
      movChanSpeakers(wasm, filmOrder, 6),
      "the declared track",
    );
    assert.equal(await speakers(2), null, "the undeclared track");
  },
);
