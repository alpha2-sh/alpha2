import test from "node:test";
import assert from "node:assert/strict";

import {
  BufferTarget,
  CustomVideoDecoder,
  EncodedPacket,
  EncodedPacketSink,
  EncodedVideoPacketSource,
  Mp4OutputFormat,
  Output,
  VideoSample,
  registerDecoder,
} from "mediabunny";

import {
  MediabunnyVideoDecoder,
  MediabunnyVideoInput,
} from "../dist/mediabunny.js";
import { noHeaders } from "./support/no-headers.mjs";

const FPS = 25;
const SECTION = 200;
const FRAMES = 2 * SECTION;
const TICKS_PER_FRAME = 120_000n / BigInt(FPS);
const SIZE = 16;
const FRAME_BYTES = SIZE * SIZE * 4;

const surfaces = { held: 0, readable: true, reading: null };
const decoders = {
  opened: 0,
  fed: [],
  broken: [],
  paced: false,
  afterFeeding: () => {},
};
const lookups = { keyframes: 0 };

const { getKeyPacket } = EncodedPacketSink.prototype;
EncodedPacketSink.prototype.getKeyPacket = function (seconds, options) {
  if (options?.metadataOnly === undefined) lookups.keyframes += 1;
  return getKeyPacket.call(this, seconds, options);
};

class Picture {
  #closed = false;
  constructor(source, init = {}) {
    const copied = source instanceof ArrayBuffer;
    this.surface = source.surface ?? { fromDecoder: !copied, refs: 0 };
    this.index = copied ? new Uint16Array(source)[0] : source.index;
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.format = "RGBA";
    this.codedWidth = this.displayWidth = SIZE;
    this.codedHeight = this.displayHeight = SIZE;
    this.visibleRect = { x: 0, y: 0, width: SIZE, height: SIZE };
    this.colorSpace = { toJSON: () => ({}) };
    this.surface.refs += 1;
    if (this.surface.fromDecoder && this.surface.refs === 1) surfaces.held += 1;
  }
  clone() {
    return new Picture(this);
  }
  allocationSize() {
    return FRAME_BYTES;
  }
  async copyTo(destination) {
    if (!surfaces.readable) throw new Error("the device is lost");
    await surfaces.reading;
    new Uint16Array(destination)[0] = this.index;
    return [{ offset: 0, stride: SIZE * 4 }];
  }
  close() {
    if (this.#closed) return;
    this.#closed = true;
    this.surface.refs -= 1;
    if (this.surface.fromDecoder && this.surface.refs === 0) surfaces.held -= 1;
  }
}
globalThis.VideoFrame = Picture;

class ReorderingDecoder extends CustomVideoDecoder {
  #decoded = new Set();
  #waiting = [];
  #closed = false;
  static supports(codec) {
    return codec === "avc";
  }
  init() {
    decoders.opened += 1;
  }
  async decode(packet) {
    if (decoders.paced) await new Promise((resolve) => setImmediate(resolve));
    if (this.#closed) return;
    const view = new DataView(packet.data.buffer, packet.data.byteOffset);
    const index = view.getUint16(5);
    const needs = [view.getUint16(7), view.getUint16(9)];
    if (packet.type === "key") this.#decoded.clear();
    else if (needs.some((need) => !this.#decoded.has(need)))
      decoders.broken.push(index);
    this.#decoded.add(index);
    decoders.fed.push(index);
    decoders.afterFeeding();
    this.#waiting.push({ index, packet });
    this.#output(3);
  }
  #output(depth) {
    this.#waiting.sort((left, right) => left.index - right.index);
    while (this.#waiting.length > depth) {
      const { index, packet } = this.#waiting.shift();
      this.onSample(
        new VideoSample(
          new Picture(
            { index },
            {
              timestamp: Math.round(packet.timestamp * 1e6),
              duration: Math.round(packet.duration * 1e6),
            },
          ),
        ),
      );
    }
  }
  flush() {
    this.#output(0);
  }
  close() {
    this.#closed = true;
  }
}
registerDecoder(ReorderingDecoder);

/** Rec. ITU-T H.264, 7.3.1: the header's bits 5 and 6 are `nal_ref_idc`, its low five the type. */
function picture(index, needs, type, refIdc) {
  const data = new Uint8Array(11);
  const view = new DataView(data.buffer);
  view.setUint32(0, 7);
  view.setUint8(4, (refIdc << 5) | type);
  view.setUint16(5, index);
  view.setUint16(7, needs[0] ?? index);
  view.setUint16(9, needs[1] ?? index);
  return new EncodedPacket(
    data,
    type === 5 ? "key" : "delta",
    index / FPS,
    1 / FPS,
  );
}

function* groupsOfFourInDecodingOrder() {
  for (let key = 0; key < FRAMES; key += SECTION) {
    yield picture(key, [], 5, 3);
    let from = key;
    while (from + 4 < key + SECTION) {
      yield picture(from + 4, [from, from], 1, 2);
      yield picture(from + 2, [from, from + 4], 1, 1);
      yield picture(from + 1, [from, from + 2], 1, 0);
      yield picture(from + 3, [from + 2, from + 4], 1, 0);
      from += 4;
    }
    for (let index = from + 1; index < key + SECTION; index += 1)
      yield picture(index, [index - 1, index - 1], 1, 2);
  }
}

function* groupsOfNineInDecodingOrder() {
  yield picture(0, [], 5, 3);
  for (let from = 0; from + 9 < 60; from += 9) {
    yield picture(from + 9, [from, from], 1, 2);
    for (let index = from + 1; index < from + 9; index += 1)
      yield picture(index, [from, from + 9], 1, 0);
  }
}

async function clip(packets) {
  const output = new Output({
    format: new Mp4OutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("avc");
  output.addVideoTrack(source, { frameRate: FPS });
  await output.start();
  let config = {
    decoderConfig: {
      codec: "avc1.64001f",
      codedWidth: SIZE,
      codedHeight: SIZE,
      description: new Uint8Array([1, 0x64, 0, 0x1f, 0xff, 0xe0, 0]),
    },
  };
  for (const packet of packets) {
    await source.add(packet, config);
    config = undefined;
  }
  await output.finalize();
  return new Blob([output.target.buffer], { type: "video/mp4" });
}

const blob = await clip(groupsOfFourInDecodingOrder());
const longRuns = await clip(groupsOfNineInDecodingOrder());

async function open(options, resource = blob) {
  const video = await MediabunnyVideoDecoder.open(
    "clip",
    resource,
    noHeaders,
    options,
  );
  decoders.opened = 0;
  decoders.fed.length = 0;
  decoders.broken.length = 0;
  lookups.keyframes = 0;
  return video;
}

async function show(video, frame, { scrubs = false, signal, onNearest } = {}) {
  const answer = await video.refill(
    {
      sourceId: "clip",
      mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
      reason: "prefetch",
      generation: 0,
    },
    signal,
    onNearest ?? (scrubs ? ({ frame }) => frame.close() : undefined),
  );
  assert.equal(
    answer.decodedTimeTicks,
    BigInt(answer.frame.index) * TICKS_PER_FRAME,
  );
  answer.frame.close();
  return answer.frame.index;
}

const work = () => ({ opened: decoders.opened, fed: decoders.fed.length });

async function settled() {
  let last;
  do {
    last = decoders.fed.length;
    await new Promise((resolve) => setTimeout(resolve, 5));
  } while (decoders.fed.length !== last);
}

async function abortAfterFeeding(video, frame, pictures, options = {}) {
  const stop = new AbortController();
  const reason = new Error("superseded");
  const until = decoders.fed.length + pictures;
  const watch = setInterval(() => {
    if (decoders.fed.length >= until) stop.abort(reason);
  });
  try {
    await assert.rejects(
      show(video, frame, { ...options, signal: stop.signal }),
      reason,
    );
  } finally {
    clearInterval(watch);
  }
}

test("a seek decodes no picture before its own that no other picture needs", async () => {
  const video = await open();
  try {
    assert.equal(await show(video, 161), 161);
    const unneeded = decoders.fed.filter(
      (index) => index < 160 && index % 2 === 1,
    );
    assert.deepEqual(unneeded, []);
    assert.ok(decoders.fed.includes(161));
    assert.deepEqual(decoders.broken, []);
    for (let frame = 162; frame < 180; frame += 1)
      assert.equal(await show(video, frame), frame);
    assert.equal(decoders.opened, 1);
  } finally {
    video.close();
  }
});

test("an aborted read leaves the decoder where it got to, and a later one goes on from there", async () => {
  const video = await open();
  decoders.paced = true;
  try {
    await abortAfterFeeding(video, 190, 40);
    await settled();
    assert.ok(decoders.fed.length < 60, `${decoders.fed.length} fed`);
    const opened = decoders.opened;
    assert.equal(await show(video, 150), 150);
    assert.equal(decoders.opened, opened);
    assert.equal(new Set(decoders.fed).size, decoders.fed.length);
  } finally {
    decoders.paced = false;
    video.close();
  }
});

test("a read before the place an aborted one left is decoded from the keyframe", async () => {
  const video = await open();
  decoders.paced = true;
  try {
    await abortAfterFeeding(video, 190, 60);
    for (const frame of [51, 7, 53])
      assert.equal(await show(video, frame), frame);
  } finally {
    decoders.paced = false;
    video.close();
  }
});

test("the read after an aborted one gives the frame the decoder got to, when that is nearer than the last given", async () => {
  const video = await open();
  decoders.paced = true;
  const given = [];
  const onNearest = ({ frame }) => {
    given.push(frame.index);
    frame.close();
  };
  try {
    await abortAfterFeeding(video, 190, 60, { onNearest });
    assert.deepEqual(given.splice(0), [0]);
    assert.equal(await show(video, 180, { onNearest }), 180);
    assert.equal(given.length, 1);
    assert.ok(given[0] > 30 && given[0] < 130, `frame ${given[0]}`);
  } finally {
    decoders.paced = false;
    video.close();
  }
});

for (const scrubs of [false, true])
  test(`an earlier target after an aborted read gets its own picture in a file with eight B-frames in a row${scrubs ? ", while scrubbing" : ""}`, async () => {
    const wrong = [];
    let aborted = 0;
    decoders.paced = true;
    try {
      for (const far of [38, 40, 45])
        for (let pictures = 1; pictures < far; pictures += 1)
          for (const back of [1, 3, 5, 8, 10, 12, 15]) {
            const video = await open({}, longRuns);
            try {
              const stop = new AbortController();
              const reason = new Error("superseded");
              decoders.afterFeeding = () => {
                if (decoders.fed.length >= pictures) stop.abort(reason);
              };
              await show(video, far, { scrubs, signal: stop.signal }).catch(
                (error) => {
                  assert.equal(error, reason);
                  aborted += 1;
                },
              );
              decoders.afterFeeding = () => {};
              const shown = await show(video, far - back, { scrubs });
              if (shown !== far - back)
                wrong.push(`${far} after ${pictures}, ${far - back}: ${shown}`);
            } finally {
              video.close();
            }
          }
    } finally {
      decoders.paced = false;
      decoders.afterFeeding = () => {};
    }
    assert.ok(aborted > 100, String(aborted));
    assert.deepEqual(wrong, []);
  });

test("small steps back after a scrub show copies and decode nothing", async () => {
  const video = await open();
  try {
    assert.equal(await show(video, 160, { scrubs: true }), 160);
    assert.equal(await show(video, 161), 161, "read ahead");
    assert.equal(await show(video, 162), 162, "read ahead");
    await settled();
    const before = work();
    for (const frame of [159, 158, 157, 156, 155])
      assert.equal(await show(video, frame, { scrubs: true }), frame);
    assert.equal(await show(video, 160, { scrubs: true }), 160);
    assert.deepEqual(work(), before);
    assert.equal(await show(video, 154, { scrubs: true }), 154);
    assert.ok(work().fed > before.fed);
  } finally {
    video.close();
  }
});

test("a read that is no scrub keeps no copies", async () => {
  const video = await open();
  try {
    await show(video, 160);
    assert.equal(video.cachedFrameBytes, 2 * FRAME_BYTES);
  } finally {
    video.close();
  }
});

test("the copies of a scrub stay within maxReverseFrameBytes", async () => {
  const video = await open({ maxReverseFrameBytes: 2 * FRAME_BYTES });
  try {
    await show(video, 160, { scrubs: true });
    assert.ok(video.cachedFrameBytes <= 4 * FRAME_BYTES);
    await show(video, 163);
    await settled();
    const before = work();
    for (const frame of [160, 159])
      assert.equal(await show(video, frame, { scrubs: true }), frame);
    assert.deepEqual(work(), before);
  } finally {
    video.close();
  }
});

test("a scrub is answered before its copies are made, and a step back waits for them", async () => {
  const video = await open();
  let read;
  surfaces.reading = new Promise((resolve) => (read = resolve));
  try {
    assert.equal(await show(video, 160, { scrubs: true }), 160);
    await show(video, 162);
    await settled();
    const before = work();
    let stepped;
    const back = show(video, 158, { scrubs: true }).then((frame) => {
      stepped = frame;
    });
    await settled();
    assert.equal(stepped, undefined);
    read();
    await back;
    assert.equal(stepped, 158);
    assert.deepEqual(work(), before);
  } finally {
    read();
    surfaces.reading = null;
    video.close();
  }
  await settled();
  assert.equal(surfaces.held, 0);
});

test("a scrub whose frames cannot be copied is answered, and a step back is decoded", async () => {
  const video = await open();
  surfaces.readable = false;
  try {
    assert.equal(await show(video, 160, { scrubs: true }), 160);
    assert.equal(await show(video, 150, { scrubs: true }), 150);
  } finally {
    surfaces.readable = true;
    video.close();
  }
  await settled();
  assert.equal(surfaces.held, 0);
});

test("a keyframe is looked up once for the times found to follow it, by all decoders of an input", async () => {
  const input = new MediabunnyVideoInput(blob);
  const video = await open({}, input);
  const other = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  try {
    await show(video, 190);
    await show(video, 390);
    assert.equal(lookups.keyframes, 2);
    for (const frame of [90, 20, 300, 130, 389]) await show(video, frame);
    await show(other, 40);
    assert.equal(lookups.keyframes, 2);
    await show(video, 195);
    assert.equal(lookups.keyframes, 3);
  } finally {
    video.close();
    other.close();
    input.dispose();
  }
});

test("reads in any order, given up at any time, are answered with their own frame", async () => {
  let state = 20_261;
  const random = (below) => {
    state = (Math.imul(state, 1_103_515_245) + 12_345) & 0x7fffffff;
    return (state >>> 8) % below;
  };
  decoders.paced = true;
  try {
    for (let run = 0; run < 30; run += 1) {
      const video = await open(
        run % 2 === 0 ? {} : { maxReverseFrameBytes: 3 * FRAME_BYTES },
      );
      const asked = [];
      let frame = random(FRAMES);
      for (let step = 0; step < 40; step += 1) {
        frame =
          random(3) > 0
            ? Math.max(0, Math.min(FRAMES - 1, frame + random(17) - 9))
            : random(FRAMES);
        const scrubs = random(3) > 0;
        const stop = new AbortController();
        const givenUp = random(3) === 0;
        asked.push(`${frame}${scrubs ? "s" : ""}${givenUp ? "!" : ""}`);
        const read = show(video, frame, { scrubs, signal: stop.signal });
        if (givenUp) {
          const turns = random(60);
          void (async () => {
            for (let turn = 0; turn < turns; turn += 1)
              await new Promise((resolve) => setImmediate(resolve));
            stop.abort(new Error("superseded"));
          })();
        }
        const shown = await read.catch((error) => {
          if (givenUp && error.message === "superseded") return frame;
          throw error;
        });
        assert.equal(shown, frame, `run ${run}: ${asked.join(", ")}`);
      }
      assert.deepEqual(decoders.broken, [], asked.join(", "));
      video.close();
    }
  } finally {
    decoders.paced = false;
  }
  await settled();
  assert.equal(surfaces.held, 0);
});
