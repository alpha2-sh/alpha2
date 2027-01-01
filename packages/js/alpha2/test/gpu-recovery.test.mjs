import assert from "node:assert/strict";
import test from "node:test";

import {
  GpuRecoveryLadder,
  lossReportFromJson,
  onCanvasesEmptied,
  pageGpuLosses,
  restored2dCanvas,
} from "../dist/gpu-recovery.js";

/** Per-test loss count so tests do not share a ladder. */
function losses() {
  let count = 0;
  return { count: () => count, add: () => void (count += 1) };
}

const external = (timeTicks = null) => ({
  hung: false,
  frameIndex: null,
  timeTicks,
  gpuMs: 12,
  measured: true,
  submissions: 1,
  lostAt: null,
  message: "the GPU device was lost",
});
const webgpu = { kind: "webgpu", webgpuAdapter: true };
const rung = (step) => `${step.renderer}/${step.surface}`;

test("a hung loss goes to the cpu at once", () => {
  const ladder = new GpuRecoveryLadder({ losses: losses() });
  const step = ladder.onLoss(
    { ...external(4_000n), hung: true, gpuMs: 1900 },
    webgpu,
  );
  assert.equal(rung(step), "cpu/fresh");
  assert.match(step.reason, /one submission ran 1900 ms/);
  assert.equal(ladder.renderer, "cpu");
  const together = new GpuRecoveryLadder({ losses: losses() }).onLoss(
    { ...external(4_000n), hung: true, gpuMs: 2600, submissions: 40 },
    webgpu,
  );
  assert.match(together.reason, /40 submissions completed together in 2600 ms/);
  const bound = new GpuRecoveryLadder({ losses: losses() }).onLoss(
    { ...external(4_000n), hung: true, gpuMs: 1900, measured: false },
    webgpu,
  );
  assert.match(bound.reason, /one submission ran up to 1900 ms/);
});

test("a first external loss retries the gpu on the same webgpu surface", () => {
  const ladder = new GpuRecoveryLadder({ losses: losses() });
  assert.equal(rung(ladder.onLoss(external(), webgpu)), "gpu/same");
  assert.equal(ladder.renderer, "gpu");
  for (const surface of [
    { kind: "webgpu", webgpuAdapter: false },
    { kind: "webgl2", webgpuAdapter: true },
    { kind: "none", webgpuAdapter: true },
  ]) {
    const fresh = new GpuRecoveryLadder({ losses: losses() });
    assert.equal(rung(fresh.onLoss(external(), surface)), "gpu/fresh");
  }
});

test("a loss again at the same time goes to the cpu", () => {
  const ladder = new GpuRecoveryLadder({
    losses: losses(),
    maxGpuLosses: 5,
  });
  assert.equal(rung(ladder.onLoss(external(8_000n), webgpu)), "gpu/same");
  assert.equal(rung(ladder.onLoss(external(8_000n), webgpu)), "cpu/fresh");
});

test("a second page loss goes to the cpu even from another host", () => {
  const page = losses();
  const first = new GpuRecoveryLadder({ losses: page });
  const second = new GpuRecoveryLadder({ losses: page });
  assert.equal(rung(first.onLoss(external(1n), webgpu)), "gpu/same");
  const step = second.onLoss(external(2n), webgpu);
  assert.equal(rung(step), "cpu/fresh");
  assert.match(step.reason, /lost the GPU 2 times/);
  assert.equal(page.count(), 2);
});

function freshPage() {
  delete globalThis[Symbol.for("alpha2.pageGpuLossTimes")];
}

test("one reset that two hosts report costs neither of them the gpu", () => {
  freshPage();
  const preview = new GpuRecoveryLadder();
  const thumbnail = new GpuRecoveryLadder();
  const steps = [
    [preview, 5_000],
    [thumbnail, 5_040],
  ].map(([host, lostAt]) => host.onLoss({ ...external(), lostAt }, webgpu));
  assert.deepEqual(
    [
      ...steps.map((step) => `${rung(step)}: ${step.reason}`),
      pageGpuLosses.count(),
    ],
    [
      "gpu/same: a first GPU loss: the WebGPU canvas takes a new device",
      "gpu/same: a first GPU loss: the WebGPU canvas takes a new device",
      1,
    ],
  );
});

test("two losses 1500 ms apart are two resets", () => {
  freshPage();
  for (const lostAt of [5_000, 6_500]) pageGpuLosses.add(lostAt);
  assert.equal(pageGpuLosses.count(), 2);
});

test("a loss noticed late counts at the time it happened", () => {
  freshPage();
  const now = Date.now();
  pageGpuLosses.add(now - 30_000);
  pageGpuLosses.add(now - 29_900);
  assert.equal(pageGpuLosses.count(), 1);
  pageGpuLosses.add(null);
  pageGpuLosses.add();
  assert.equal(pageGpuLosses.count(), 2);
});

test("the realm's loss count is shared by every ladder that does not bring its own", () => {
  freshPage();
  new GpuRecoveryLadder().onLoss({ ...external(), lostAt: 5_000 }, webgpu);
  assert.equal(pageGpuLosses.count(), 1);
  pageGpuLosses.add(9_000);
  assert.equal(pageGpuLosses.count(), 2);
});

test("a failed gpu recovery moves down, never repeats", () => {
  const ladder = new GpuRecoveryLadder({ losses: losses() });
  let step = ladder.onLoss(external(), webgpu);
  const tried = [rung(step)];
  for (;;) {
    const next = ladder.onRecoveryFailed(step, new Error("no"));
    if (next === "terminal") break;
    tried.push(rung(next));
    step = next;
  }
  assert.deepEqual(tried, ["gpu/same", "gpu/fresh", "cpu/fresh"]);
  const fresh = new GpuRecoveryLadder({ losses: losses() });
  const first = fresh.onLoss(external(), {
    kind: "webgl2",
    webgpuAdapter: false,
  });
  const next = fresh.onRecoveryFailed(first, new Error("no WebGL2"));
  assert.equal(rung(next), "cpu/fresh");
  assert.match(next.reason, /no WebGL2/);
});

test("the cpu rung failing is terminal", () => {
  const ladder = new GpuRecoveryLadder({ losses: losses() });
  const step = ladder.onLoss({ ...external(), hung: true }, webgpu);
  assert.equal(ladder.onRecoveryFailed(step, new Error("no 2d")), "terminal");
});

test("maxGpuLosses must be a positive integer", () => {
  assert.throws(() => new GpuRecoveryLadder({ maxGpuLosses: 0 }), RangeError);
  assert.throws(() => new GpuRecoveryLadder({ maxGpuLosses: 1.5 }), RangeError);
});

test("a wasm loss report becomes a typed report", () => {
  const report = lossReportFromJson(
    JSON.stringify({
      hung: true,
      gpuMs: 1450.5,
      measured: true,
      lostAt: 1_700_000_000_000,
      watchdogMs: 2000,
      timeTicks: "36000",
      frameIndex: 9,
      effects: ["user.heavy@1"],
    }),
  );
  assert.deepEqual(report, {
    hung: true,
    frameIndex: 9,
    timeTicks: 36_000n,
    gpuMs: 1450.5,
    measured: true,
    submissions: null,
    lostAt: 1_700_000_000_000,
    message:
      "the GPU device hung: one submission ran 1450.5 ms against a 2000 ms watchdog",
  });
  assert.equal(
    lossReportFromJson(
      JSON.stringify({
        hung: true,
        gpuMs: 2619.3,
        measured: false,
        submissions: 40,
        watchdogMs: 2000,
        timeTicks: "4000",
        frameIndex: 1,
        effects: [],
      }),
    ).message,
    "the GPU device hung: 40 submissions completed together within 2619.3 ms against a 2000 ms watchdog",
  );
  assert.deepEqual(lossReportFromJson(undefined, "lost"), {
    hung: false,
    frameIndex: null,
    timeTicks: null,
    gpuMs: null,
    measured: false,
    submissions: null,
    lostAt: null,
    message: "lost",
  });
});

class Canvas2d extends EventTarget {
  lost = false;
  drawn = 0;
  getContext(kind) {
    return kind === "2d"
      ? { isContextLost: () => this.lost, fillRect: () => (this.drawn += 1) }
      : null;
  }
  restore() {
    this.lost = false;
    this.dispatchEvent(new Event("contextrestored"));
  }
}

test("every listener hears of emptied canvases until it stops listening", () => {
  const made = [];
  globalThis.document = {
    createElement: () => made[made.push(new Canvas2d()) - 1],
  };
  try {
    const heard = [];
    const stopFirst = onCanvasesEmptied(() => heard.push("first"));
    const stopSecond = onCanvasesEmptied(() => heard.push("second"));
    assert.equal(made.length, 1);
    assert.equal(made[0].drawn, 1);
    made[0].restore();
    assert.deepEqual(heard, ["first", "second"]);
    assert.equal(made[0].drawn, 2);
    stopFirst();
    made[0].restore();
    assert.deepEqual(heard, ["first", "second", "second"]);
    stopSecond();
    made[0].restore();
    assert.equal(heard.length, 3);
    onCanvasesEmptied(() => heard.push("third"))();
    assert.equal(made.length, 2);
  } finally {
    delete globalThis.document;
  }
});

test("without a document nothing is watched", () => {
  onCanvasesEmptied(() => assert.fail())();
});

test("a lost 2D canvas is waited for, and a usable one is not", async () => {
  const canvas = new Canvas2d();
  await restored2dCanvas(canvas);
  canvas.lost = true;
  let waited = false;
  const waiting = restored2dCanvas(canvas).then(() => (waited = true));
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(waited, false);
  canvas.restore();
  await waiting;
});
