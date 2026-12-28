import test from "node:test";
import assert from "node:assert/strict";
import {
  Output,
  preview,
  seconds,
  settle,
  skip,
} from "./support/real-time-output.mjs";

async function playAfter(state, resuming) {
  const session = await preview();
  const { bridge, messages } = session;
  await bridge.play();
  await settle(300);
  const output = Output.latest;
  assert.ok(output.heard > 0, "the output plays before");
  bridge.pause();
  await settle(30);
  output.resuming = resuming;
  output.become(state);
  assert.deepEqual(messages(), [], "a change while paused is not reported");
  const before = { heard: output.heard, tick: bridge.tick };
  const asked = output.resumes;
  await bridge.play();
  await settle(600);
  const found = {
    resumes: output.resumes - asked,
    heard: output.heard - before.heard,
    playing: bridge.playing,
    moved: seconds(bridge.tick - before.tick),
    messages: messages(),
  };
  return { ...session, output, found };
}

for (const [state, resuming, message] of [
  ["suspended", "waits", /did not start within 3 s; playing without sound/],
  ["interrupted", "waits", /did not start within 3 s; playing without sound/],
  ["interrupted", "refuses", /could not start \(Cannot resume/],
])
  test(
    `Play over an output that is ${state}, whose resume() ${resuming}, says that there is no sound`,
    { skip },
    async () => {
      const { found, bridge, end } = await playAfter(state, resuming);
      try {
        assert.equal(bridge.playing, true);
        assert.ok(found.moved > 0.3, "the picture plays");
        assert.equal(found.heard, 0);
        assert.equal(found.resumes, 1, "the output is asked to run");
        assert.equal(found.messages.length, 1);
        assert.match(found.messages[0], message);
      } finally {
        await end();
      }
    },
  );

test(
  "Play again after an interruption stopped playback says that there is no sound",
  { skip },
  async () => {
    const { bridge, messages, end } = await preview();
    try {
      await bridge.play();
      await settle(200);
      const output = Output.latest;
      output.become("interrupted");
      assert.equal(bridge.playing, false);
      const known = messages().length;
      for (let n = 0; n < 2; n += 1) {
        await bridge.play();
        assert.equal(bridge.playing, true);
        bridge.pause();
      }
      assert.equal(messages().length, known + 1);
      assert.ok(output.resumes > 0, "the output is asked to run");
    } finally {
      await end();
    }
  },
);

test(
  "the picture does not go back when the interruption ends under playback",
  { skip },
  async () => {
    const { bridge, output, end } = await playAfter("interrupted", "waits");
    try {
      await settle(1500);
      const before = bridge.tick;
      output.become("running");
      await settle(120);
      const after = bridge.tick;
      assert.ok(after >= before);
    } finally {
      await end();
    }
  },
);
