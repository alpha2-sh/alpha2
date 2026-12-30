import assert from "node:assert/strict";
import test from "node:test";

import { PictureCursor } from "../dist/picture-cursor.js";

const SECOND = 120_000n;
const EVERY_KEYFRAME = 30;

function reader(times, { slack = 0n, bytes = 1 } = {}) {
  const counts = { opened: 0, decoded: 0, open: 0, mostOpen: 0 };
  const cursor = new PictureCursor({
    slack,
    async open(from, end) {
      counts.opened += 1;
      const shown = Math.max(
        0,
        times.findLastIndex((time) => time <= from),
      );
      counts.decoded += shown % EVERY_KEYFRAME;
      let at = shown;
      return {
        async next() {
          const time = times[at];
          if (time === undefined || (end !== undefined && time >= end))
            return null;
          at += 1;
          counts.decoded += 1;
          counts.open += 1;
          counts.mostOpen = Math.max(counts.mostOpen, counts.open);
          return {
            time,
            close() {
              counts.open -= 1;
            },
          };
        },
        async close() {},
      };
    },
    timeOf: (decoded) => decoded.time,
    async copy(decoded) {
      decoded.close();
      return decoded.time;
    },
    bytesOf: () => bytes,
  });
  return { cursor, counts };
}

const steady = (count, step = SECOND / 30n) =>
  Array.from({ length: count }, (_, index) => BigInt(index) * step);

const shownAt = (times, time) => times.findLast((each) => each <= time);

async function grid(cursor, times, asked, forward) {
  for (const time of asked)
    assert.equal(
      await cursor.frame("start", time, forward),
      shownAt(times, time),
      `the picture at ${time}`,
    );
}

const tenASecond = (seconds) =>
  Array.from({ length: seconds * 10 }, (_, index) => BigInt(index * 12_000));

test("a forward pass over every picture opens the stream once", async () => {
  const times = steady(90);
  const { cursor, counts } = reader(times);
  let shown = await cursor.frame("start", 0n, true);
  const seen = [];
  while (shown !== null) {
    seen.push(shown);
    shown = await cursor.frame("after", shown, true);
  }
  assert.deepEqual(seen, times);
  assert.deepEqual(counts, { opened: 1, decoded: 90, open: 0, mostOpen: 1 });
});

test("a forward grid opens the stream once and holds at most one picture between requests", async () => {
  const times = steady(300);
  const { cursor, counts } = reader(times);
  for (const time of tenASecond(10)) {
    await grid(cursor, times, [time], true);
    assert.ok(counts.open <= 1);
  }
  assert.equal(counts.opened, 1);
  assert.ok(counts.decoded <= times.length);
  assert.ok(counts.mostOpen <= 2);
});

test("a picture held for a minute is read once", async () => {
  const times = [
    ...steady(30),
    ...steady(30).map((time) => time + 61n * SECOND),
  ];
  const { cursor, counts } = reader(times);
  await grid(cursor, times, tenASecond(62), true);
  assert.equal(counts.opened, 1);
  assert.ok(counts.decoded <= times.length);
});

test("times past the last picture read nothing more", async () => {
  const times = steady(30);
  const { cursor, counts } = reader(times);
  await grid(cursor, times, tenASecond(20), true);
  assert.deepEqual([counts.opened, counts.decoded], [1, 30]);
});

test("a step of more than two seconds past the picture read ahead opens the stream there", async () => {
  const times = steady(3000);
  const { cursor, counts } = reader(times);
  await grid(cursor, times, [0n, 60n * SECOND], true);
  assert.equal(counts.opened, 2);
  assert.ok(counts.decoded < 40, `${counts.decoded} decoded`);
});

test("a pass that starts earlier than the last picture opens the stream again", async () => {
  const times = steady(90);
  const { cursor, counts } = reader(times);
  await grid(cursor, times, [2n * SECOND, 0n], true);
  assert.equal(counts.opened, 2);
});

test("a picture stamped within the slack after a time is the one shown at it", async () => {
  const times = [0n, 4_030n, 8_030n, 12_000n];
  for (const forward of [true, false]) {
    const asked = [0n, 4_000n, 8_000n];
    if (!forward) asked.reverse();
    const { cursor } = reader(times, { slack: 61n });
    for (const time of asked)
      assert.equal(
        await cursor.frame("start", time, forward),
        shownAt(times, time + 61n),
      );
  }
});

test("a backward pass decodes each stretch once", async () => {
  const times = steady(300);
  const { cursor, counts } = reader(times);
  let shown = await cursor.frame("start", 10n * SECOND, false);
  const seen = [];
  while (shown !== null) {
    seen.push(shown);
    shown = await cursor.frame("after", shown, false);
  }
  assert.deepEqual(seen, times.toReversed());
  assert.ok(counts.opened <= 11, `${counts.opened} opened`);
  assert.ok(counts.decoded <= 2 * times.length, `${counts.decoded} decoded`);
  assert.equal(counts.open, 0);
});

test("a backward grid decodes each stretch once", async () => {
  const times = steady(300);
  const { cursor, counts } = reader(times);
  await grid(cursor, times, tenASecond(10).reverse(), false);
  assert.ok(counts.opened <= 11, `${counts.opened} opened`);
  assert.ok(counts.decoded <= 2 * times.length, `${counts.decoded} decoded`);
});

test("a backward grid looks further back over a held picture and answers it again", async () => {
  const times = [0n, ...steady(30).map((time) => time + 60n * SECOND)];
  const { cursor, counts } = reader(times);
  await grid(cursor, times, tenASecond(60).reverse(), false);
  assert.ok(counts.opened <= 7, `${counts.opened} opened`);
});

test("pictures over the byte limit are decoded again when the pass reaches them", async () => {
  const times = steady(30);
  const { cursor, counts } = reader(times, { bytes: 32 * 1024 * 1024 });
  let shown = await cursor.frame("start", SECOND, false);
  const seen = [];
  while (shown !== null) {
    seen.push(shown);
    shown = await cursor.frame("after", shown, false);
  }
  assert.deepEqual(seen, times.toReversed());
  assert.ok(counts.opened > 5 && counts.opened < 12, `${counts.opened} opened`);
});

test("a later backward pass is not answered from what an earlier one left", async () => {
  const times = steady(90);
  const { cursor } = reader(times);
  await grid(cursor, times, [SECOND, 3n * SECOND, 2n * SECOND], false);
});

test("times before the first picture show the first one without opening the stream for each", async () => {
  for (const forward of [true, false]) {
    const { cursor, counts } = reader([80_000n, 84_000n]);
    const asked = [0n, 12_000n, 24_000n, 36_000n, 84_000n];
    for (const time of forward ? asked : asked.reverse())
      assert.equal(
        await cursor.frame("start", time, forward),
        time < 84_000n ? 80_000n : 84_000n,
      );
    assert.ok(counts.opened <= 2, `${counts.opened} opened`);
    assert.equal(await cursor.frame("after", 80_000n, false), null);
  }
});

test("a change of direction keeps no picture open", async () => {
  const times = steady(90);
  const { cursor, counts } = reader(times);
  await grid(cursor, times, [0n, 12_000n], true);
  assert.equal(counts.open, 1);
  await grid(cursor, times, [12_000n], false);
  assert.equal(counts.open, 0);
  await grid(cursor, times, [0n, 12_000n], true);
  await cursor.close();
  assert.equal(counts.open, 0);
});
