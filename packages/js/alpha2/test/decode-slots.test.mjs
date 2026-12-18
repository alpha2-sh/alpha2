import assert from "node:assert/strict";
import test from "node:test";

import { DecodeSlots } from "../dist/decode-slots.js";

const settle = async () => {
  for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
};

test("a released decode slot passes to the oldest waiter before a newcomer", async () => {
  const slots = new DecodeSlots(1);
  const order = [];
  await slots.acquire();
  const first = slots.acquire().then(() => order.push("first"));
  const second = slots.acquire().then(() => order.push("second"));
  await settle();
  slots.release();
  const newcomer = slots.acquire().then(() => order.push("newcomer"));
  await settle();
  assert.deepEqual(order, ["first"]);
  assert.equal(slots.held, 1);
  slots.release();
  await settle();
  slots.release();
  await Promise.all([first, second, newcomer]);
  assert.deepEqual(order, ["first", "second", "newcomer"]);
  slots.release();
  assert.equal(slots.held, 0);
});

test("closing decode slots resumes every waiter, and their releases return the count to zero", async () => {
  const slots = new DecodeSlots(2);
  await slots.acquire();
  await slots.acquire();
  const waiters = [slots.acquire(), slots.acquire(), slots.acquire()];
  await settle();
  assert.equal(slots.held, 2);
  slots.close();
  await Promise.all(waiters);
  assert.equal(slots.held, 5);
  await slots.acquire();
  assert.equal(slots.held, 6);
  for (let index = 0; index < 6; index += 1) slots.release();
  assert.equal(slots.held, 0);
});
