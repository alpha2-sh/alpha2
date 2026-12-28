import assert from "node:assert/strict";
import test from "node:test";

import { SourceAudio, windowLength } from "../dist/source-audio.js";

const RATE = 48_000;
const WINDOW = 4 * RATE;

function sound({ frames = 10 * RATE, channelCount = 2, speakers } = {}) {
  const refills = [];
  const at = (sample, channel) =>
    sample < 0 || sample >= frames ? 0 : sample + channel / 4 + 1;
  const decoder = {
    channelCount,
    async refill({ startMediaTimeTicks, endMediaTimeTicks }, rate) {
      const ticks = 120_000n;
      const first = Math.max(
        0,
        Number((startMediaTimeTicks * BigInt(rate)) / ticks) - 2,
      );
      const last =
        Number((endMediaTimeTicks * BigInt(rate) + ticks - 1n) / ticks) + 2;
      refills.push([first, last]);
      return {
        startSample: BigInt(first),
        ...(speakers === undefined ? {} : { speakers }),
        channels: Array.from({ length: channelCount }, (_, channel) =>
          Float32Array.from({ length: last - first }, (_, index) =>
            at(first + index, channel),
          ),
        ),
      };
    },
    close() {},
  };
  const source = new SourceAudio("a", decoder);
  const check = async (first, length, rate = RATE) => {
    const block = await source.block(first, length, rate);
    assert.equal(block.channels, channelCount);
    const expected = Float32Array.from(
      { length: length * channelCount },
      (_, index) => at(first + (index % length), Math.floor(index / length)),
    );
    assert.deepEqual(block.samples, expected);
    return block;
  };
  return { refills, check };
}

test("blocks inside a window share one decode", async () => {
  const { refills, check } = sound();
  for (let first = 0; first < WINDOW; first += WINDOW / 8)
    await check(first, WINDOW / 8);
  assert.equal(refills.length, 1);
});

test("a window starts at a multiple of its length wherever the first block starts", async () => {
  const { refills, check } = sound();
  await check(WINDOW + 12_345, 100);
  assert.deepEqual(refills, [[WINDOW - 2, 2 * WINDOW + 3]]);
});

test("a block over a window boundary is whole and each window is decoded once in either direction", async () => {
  const firsts = [WINDOW - 1500, WINDOW - 500, WINDOW + 500];
  for (const order of [firsts, firsts.toReversed()]) {
    const { refills, check } = sound();
    for (const first of order) await check(first, 1000);
    assert.equal(refills.length, 2);
  }
});

test("a block longer than a window is put together from several", async () => {
  const { refills, check } = sound();
  await check(100, 2 * WINDOW);
  assert.equal(refills.length, 3);
});

test("a block outside the stream is silent", async () => {
  const { check } = sound({ frames: 1000 });
  await check(900, 200);
  await check(-100, 200);
});

test("a rate the window was not decoded at decodes it again", async () => {
  const { refills, check } = sound();
  await check(0, 100);
  await check(0, 100, 16_000);
  assert.equal(refills.length, 2);
});

test("windows of many channels at a high rate are shorter", () => {
  assert.equal(windowLength(RATE, 2), WINDOW);
  assert.equal(windowLength(44_100, 1), 4 * 44_100);
  const length = windowLength(192_000, 24);
  assert.ok(length * 24 <= 2 ** 22 && length * 48 > 2 ** 22, `${length}`);
});

test("a block carries the speakers its decoder names", async () => {
  const { check } = sound({ speakers: ["FL", "FR"] });
  assert.deepEqual((await check(0, 10)).speakers, ["FL", "FR"]);
});
