import assert from "node:assert/strict";
import test from "node:test";

import { Alpha2Player } from "../dist/player.js";
import { GpuRecoveryLadder } from "../dist/gpu-recovery.js";

/** Per-test loss count so tests do not share a ladder. */
function losses() {
  let count = 0;
  return { count: () => count, add: () => void (count += 1) };
}

const ladder = () => new GpuRecoveryLadder({ losses: losses() });

class FakeBackend {
  constructor() {
    this.calls = [];
    this.uploads = [];
    this.deviceLost = false;
    this.missingSources = [];
    // Source time is never the timeline time.
    this.sourceOffset = 1_000n;
    this.disposed = false;
  }

  async initialize(canvas) {
    this.calls.push(["initialize", canvas]);
  }

  async uploadVideoFrame(frame) {
    this.calls.push(["uploadVideoFrame", frame.sourceId]);
    this.uploads.push(frame);
  }

  async present(timeTicks) {
    this.calls.push(["present", timeTicks]);
    return {
      requestedTimeTicks: timeTicks,
      presentedTimeTicks: timeTicks,
      missingSources: this.missingSources,
      missingFrames: this.missingSources.map((sourceId) => ({
        clipId: `${sourceId}-clip`,
        sourceId,
        mediaTimeTicks: timeTicks + this.sourceOffset,
      })),
      repeated: false,
    };
  }

  async reset() {
    this.calls.push(["reset"]);
  }

  isDeviceLost() {
    return this.deviceLost;
  }

  lossReport() {
    return this.report;
  }

  async probeSurface() {
    return this.surface ?? { kind: "webgpu", webgpuAdapter: true };
  }

  async recover(step, canvas) {
    this.calls.push(["recover", step, canvas]);
    this.deviceLost = false;
    return {
      renderer: step.renderer,
      rendererReason: null,
      backend: "webgpu",
      adapter: null,
    };
  }

  dispose() {
    this.calls.push(["dispose"]);
    this.disposed = true;
  }
}

function frame(sourceId, generation) {
  return {
    sourceId,
    requestedTimeTicks: 0n,
    decodedTimeTicks: 0n,
    frame: {
      closed: false,
      close() {
        this.closed = true;
      },
    },
    generation,
  };
}

test("the player refuses work before initialization", async () => {
  const player = new Alpha2Player(new FakeBackend());
  await assert.rejects(() => player.present(0n), /must be initialized/);
});

test("presentation forwards to the backend once initialized", async () => {
  const backend = new FakeBackend();
  const player = new Alpha2Player(backend);
  const canvas = { width: 2, height: 2 };
  await player.initialize(canvas);
  const presented = await player.present(120n);
  assert.equal(presented?.presentedTimeTicks, 120n);
  assert.deepEqual(backend.calls, [
    ["initialize", canvas],
    ["present", 120n],
  ]);
});

test("missing frames become refill requests at their source time, with the generation", async () => {
  const backend = new FakeBackend();
  backend.missingSources = ["clip-a"];
  const refills = [];
  const player = new Alpha2Player(backend, {
    onRefill: (requests) => {
      refills.push(...requests);
    },
  });
  await player.initialize({});
  await player.present(240n);
  assert.deepEqual(refills, [
    {
      sourceId: "clip-a",
      mediaTimeTicks: 1_240n,
      reason: "prefetch",
      generation: 0,
      consumerId: "clip-a-clip",
    },
  ]);

  refills.length = 0;
  await player.seek(480n);
  assert.deepEqual(refills, [
    {
      sourceId: "clip-a",
      mediaTimeTicks: 1_480n,
      reason: "seek",
      generation: 1,
      consumerId: "clip-a-clip",
    },
  ]);
});

test("a lost device is recovered before the frame is presented", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  backend.missingSources = ["clip-a"];
  const refills = [];
  const player = new Alpha2Player(backend, {
    onRefill: (requests) => {
      refills.push(...requests);
    },
    recovery: ladder(),
  });
  await player.initialize({});
  await player.present(0n);
  assert.deepEqual(
    backend.calls.map(([name]) => name),
    ["initialize", "recover", "present"],
  );
  assert.equal(backend.calls[1][1].renderer, "gpu");
  assert.equal(backend.calls[1][1].surface, "same");
  assert.equal(refills[0].reason, "device-recovery");
  assert.equal(refills[0].generation, 1);
});

test("a seek invalidates frames decoded for the previous generation", async () => {
  const backend = new FakeBackend();
  const player = new Alpha2Player(backend);
  await player.initialize({});
  const stale = frame("clip-a", 0);
  await player.seek(0n);
  await player.uploadVideoFrame(stale);
  assert.equal(stale.frame.closed, true);
  assert.deepEqual(backend.uploads, []);

  const current = frame("clip-a", 1);
  await player.uploadVideoFrame(current);
  assert.equal(current.frame.closed, false);
  assert.deepEqual(backend.uploads, [current]);
});

test("disposal releases the backend and locks the player", async () => {
  const backend = new FakeBackend();
  const player = new Alpha2Player(backend);
  await player.initialize({});
  player.dispose();
  assert.equal(backend.disposed, true);
  await assert.rejects(() => player.present(0n), /must be initialized/);
});

/**
 * Like the engine, finds a source frame only under its exact (source, media time) and holds the
 * last complete presentation.
 */
class ExactFrameBackend {
  constructor(sources) {
    this.sources = sources;
    this.uploaded = new Set();
    this.presents = [];
    this.shown = undefined;
  }
  async initialize() {}
  async uploadVideoFrame(frame) {
    this.uploaded.add(`${frame.sourceId}@${frame.requestedTimeTicks}`);
  }
  async present(timeTicks) {
    this.presents.push(timeTicks);
    const missingFrames = this.sources
      .map((sourceId) => ({
        clipId: `${sourceId}-clip`,
        sourceId,
        mediaTimeTicks: timeTicks,
      }))
      .filter(({ sourceId }) => !this.uploaded.has(`${sourceId}@${timeTicks}`));
    const repeated = missingFrames.length > 0;
    if (!repeated) this.shown = timeTicks;
    return {
      requestedTimeTicks: timeTicks,
      presentedTimeTicks: this.shown,
      missingSources: [...new Set(missingFrames.map((f) => f.sourceId))],
      missingFrames,
      repeated: repeated && this.shown !== undefined,
    };
  }
  async reset() {
    this.shown = undefined;
  }
  isDeviceLost() {
    return false;
  }
  async recover() {}
  dispose() {}
}

function refillingPlayer(backend, offline = new Set()) {
  const asked = [];
  const player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      asked.push(requests.map((request) => request.sourceId));
      for (const request of requests) {
        if (offline.has(request.sourceId)) continue;
        await player.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
          decodedTimeTicks: request.mediaTimeTicks,
        });
      }
    },
  });
  return { player, asked };
}

test("a missing frame of a clip that mixes is asked for with the frame after it", async () => {
  const backend = new ExactFrameBackend(["cam", "mix"]);
  const present = backend.present.bind(backend);
  backend.present = async (timeTicks) => {
    const result = await present(timeTicks);
    return {
      ...result,
      missingFrames: result.missingFrames.flatMap((missing) =>
        missing.sourceId === "mix"
          ? [missing, { ...missing, clipId: "other", following: true }]
          : [missing],
      ),
    };
  };
  const asked = [];
  const stale = { closed: 0, close: () => void (stale.closed += 1) };
  const player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      asked.push(
        requests.map((request) => [
          request.sourceId,
          Object.hasOwn(request, "following") ? request.following : "absent",
        ]),
      );
      for (const request of requests)
        await player.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
          decodedTimeTicks: request.mediaTimeTicks,
        });
    },
  });
  await player.initialize({});
  await player.present(0n);
  assert.deepEqual(asked, [
    [
      ["cam", "absent"],
      ["mix", true],
    ],
  ]);
  await player.uploadVideoFrame({
    ...frame("mix", -1),
    requestedTimeTicks: 0n,
    decodedTimeTicks: 0n,
    following: { frame: stale, decodedTimeTicks: 4_000n },
  });
  assert.equal(stale.closed, 1, "a stale answer closes both of its frames");
});

test("a presentation shows its own time once the frames it asked for arrive", async () => {
  const backend = new ExactFrameBackend(["cam"]);
  const { player } = refillingPlayer(backend);
  await player.initialize({});
  for (const time of [0n, 2_001n, 4_002n]) {
    const presented = await player.present(time);
    assert.equal(presented?.presentedTimeTicks, time);
    assert.equal(presented?.repeated, false);
    assert.deepEqual(presented?.missingFrames, []);
  }
});

test("a seek shows its target once the frames it asked for arrive", async () => {
  const backend = new ExactFrameBackend(["cam"]);
  const { player } = refillingPlayer(backend);
  await player.initialize({});
  const presented = await player.seek(90_000n);
  assert.equal(presented?.presentedTimeTicks, 90_000n);
  assert.deepEqual(presented?.missingSources, []);
});

test("a source that never arrives is asked for once and the presentation ends", async () => {
  const backend = new ExactFrameBackend(["cam", "offline"]);
  const { player, asked } = refillingPlayer(backend, new Set(["offline"]));
  await player.initialize({});
  const presented = await player.present(500n);
  assert.deepEqual(presented?.missingSources, ["offline"]);
  assert.deepEqual(asked, [["cam", "offline"], ["offline"]]);
  assert.deepEqual(backend.presents, [500n, 500n]);

  const alone = new ExactFrameBackend(["offline"]);
  const nothing = refillingPlayer(alone, new Set(["offline"]));
  await nothing.player.initialize({});
  await nothing.player.present(0n);
  assert.deepEqual(alone.presents, [0n], "no upload, no second presentation");
});

test("a presentation superseded while its frames decode shows them once, then the later time", async () => {
  const backend = new ExactFrameBackend(["cam"]);
  let later;
  const player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      later ??= player.present(9_000n);
      for (const request of requests)
        await player.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
        });
    },
  });
  await player.initialize({});
  assert.equal(await player.present(1_000n), undefined);
  assert.equal((await later)?.presentedTimeTicks, 9_000n);
  assert.deepEqual(backend.presents, [1_000n, 1_000n, 9_000n, 9_000n]);
});

test("presentations that overlap a device recovery share it, and the generation moves once", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  backend.missingSources = ["clip-a"];
  let finish;
  let recoveries = 0;
  backend.recover = () => {
    recoveries += 1;
    backend.calls.push(["recover"]);
    return new Promise((resolve) => {
      finish = () => {
        backend.deviceLost = false;
        resolve();
      };
    });
  };
  const refills = [];
  const player = new Alpha2Player(backend, {
    onRefill: (requests) => {
      refills.push(...requests);
    },
    recovery: ladder(),
  });
  await player.initialize({});
  const presented = [0n, 4_000n, 8_000n, 12_000n].map((time) =>
    player.present(time),
  );
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(recoveries, 1);
  finish();
  const results = await Promise.all(presented);
  assert.equal(recoveries, 1);
  assert.deepEqual(
    results.map((result) => result?.requestedTimeTicks),
    [undefined, undefined, undefined, 12_000n],
  );
  assert.deepEqual(
    refills.map(({ reason, generation }) => [reason, generation]),
    [["device-recovery", 1]],
  );
});

test("a failed recovery rejects the presentations that waited for it, and later ones without trying again", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  let attempts = 0;
  backend.recover = async () => {
    attempts += 1;
    await new Promise((resolve) => setTimeout(resolve, 5));
    throw new Error("context not restored");
  };
  const player = new Alpha2Player(backend, { recovery: ladder() });
  await player.initialize({});
  const results = await Promise.allSettled([
    player.present(0n),
    player.present(4_000n),
    player.present(8_000n),
  ]);
  assert.equal(attempts, 1);
  assert.deepEqual(results[1], { status: "fulfilled", value: undefined });
  for (const result of [results[0], results[2]]) {
    assert.equal(result.reason.code, "GPU_DEVICE_LOST");
    assert.equal(result.reason.fatal, true);
    assert.match(result.reason.message, /replaceSurface/);
  }
  await assert.rejects(player.present(12_000n), { code: "GPU_DEVICE_LOST" });
  assert.equal(attempts, 1);
});

test("a fresh surface step asks replaceSurface once", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  // A WebGL2 canvas keeps its lost context, so recovery needs a fresh one.
  backend.surface = { kind: "webgl2", webgpuAdapter: false };
  const surfaces = [];
  const changes = [];
  const player = new Alpha2Player(backend, {
    recovery: ladder(),
    replaceSurface: async () => {
      const canvas = { fresh: surfaces.length + 1 };
      surfaces.push(canvas);
      return canvas;
    },
    onRendererChange: (choice) => changes.push(choice.renderer),
  });
  await player.initialize({});
  await Promise.all([player.present(0n), player.present(1_000n)]);
  assert.equal(surfaces.length, 1);
  const recovers = backend.calls.filter(([name]) => name === "recover");
  assert.equal(recovers.length, 1);
  assert.equal(recovers[0][1].renderer, "gpu");
  assert.equal(recovers[0][1].surface, "fresh");
  assert.equal(recovers[0][2], surfaces[0]);
  assert.deepEqual(changes, ["gpu"]);
});

test("a hung loss recovers on the cpu on a fresh surface", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  backend.report = {
    hung: true,
    frameIndex: 3,
    timeTicks: 12_000n,
    gpuMs: 1800,
    measured: true,
    submissions: 1,
    message: "hung",
  };
  const player = new Alpha2Player(backend, {
    recovery: ladder(),
    replaceSurface: async () => ({ fresh: true }),
  });
  await player.initialize({});
  await player.present(0n);
  const [recover] = backend.calls.filter(([name]) => name === "recover");
  assert.equal(recover[1].renderer, "cpu");
  assert.deepEqual(recover[2], { fresh: true });
});

test("without replaceSurface a fresh step rejects with a typed fatal loss", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  backend.surface = { kind: "webgl2", webgpuAdapter: false };
  const player = new Alpha2Player(backend, { recovery: ladder() });
  await player.initialize({});
  await assert.rejects(player.present(0n), (error) => {
    assert.equal(error.code, "GPU_DEVICE_LOST");
    assert.equal(error.fatal, true);
    assert.match(
      error.message,
      /the canvas cannot take another renderer: give Alpha2Player a replaceSurface option/,
    );
    return true;
  });
  assert.equal(backend.calls.filter(([name]) => name === "recover").length, 0);
});

test("a terminal ladder stops calling recover", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  const steps = [];
  backend.recover = async (step) => {
    steps.push(`${step.renderer}/${step.surface}`);
    throw new Error(`${step.renderer} unavailable`);
  };
  let replaced = 0;
  const player = new Alpha2Player(backend, {
    recovery: ladder(),
    replaceSurface: async () => ({ fresh: ++replaced }),
  });
  await player.initialize({});
  await assert.rejects(player.present(0n), (error) => {
    assert.equal(error.code, "GPU_DEVICE_LOST");
    assert.match(
      error.message,
      /no renderer could be made again \(cpu unavailable\)/,
    );
    assert.equal(error.cause.message, "cpu unavailable");
    return true;
  });
  assert.deepEqual(steps, ["gpu/fresh", "cpu/fresh"]);
  assert.equal(replaced, 2);
  await assert.rejects(player.present(1_000n), { code: "GPU_DEVICE_LOST" });
  assert.equal(steps.length, 2);
});

test("a frame delivered to a player that is not initialized, or was disposed, is closed", async () => {
  const early = frame("clip-a", 0);
  const player = new Alpha2Player(new FakeBackend());
  await assert.rejects(player.uploadVideoFrame(early), /must be initialized/);
  assert.equal(early.frame.closed, true);

  await player.initialize({});
  player.dispose();
  const late = frame("clip-a", 0);
  await assert.rejects(player.uploadVideoFrame(late), /must be initialized/);
  assert.equal(late.frame.closed, true);
});

class SlowBackend extends FakeBackend {
  async present(timeTicks) {
    await new Promise((resolve) => setTimeout(resolve, 3));
    return super.present(timeTicks);
  }

  async reset() {
    await new Promise((resolve) => setTimeout(resolve, 3));
    return super.reset();
  }
}

test("only the latest of overlapping seeks and presentations asks for frames", async () => {
  const backend = new SlowBackend();
  backend.missingSources = ["clip-a"];
  backend.sourceOffset = 0n;
  const refills = [];
  const player = new Alpha2Player(backend, {
    onRefill: (requests) => {
      refills.push(
        ...requests.map(({ reason, mediaTimeTicks, generation }) => [
          reason,
          mediaTimeTicks,
          generation,
        ]),
      );
    },
  });
  await player.initialize({});
  await Promise.all([
    player.seek(1_000n),
    player.seek(2_000n),
    player.seek(3_000n),
  ]);
  assert.deepEqual(refills, [["seek", 3_000n, 3]]);
  refills.length = 0;
  await Promise.all([player.present(500n), player.seek(9_000n)]);
  assert.deepEqual(refills, [["seek", 9_000n, 4]]);
});

class SoftwareBackend extends FakeBackend {
  constructor(reason) {
    super();
    this.reason = reason;
    this.held = new Set();
  }

  async uploadVideoFrame(frame) {
    this.calls.push([
      "uploadVideoFrame",
      frame.sourceId,
      frame.decode ?? "default",
    ]);
    if (frame.decode !== "software") {
      frame.frame.close();
      throw Object.assign(new Error("decode it again in software"), {
        code: "SOFTWARE_DECODE_REQUIRED",
        failure: {
          code: "UNKNOWN",
          diagnostics: {
            sourceId: frame.sourceId,
            mediaTimeTicks: String(frame.requestedTimeTicks),
            reason: this.reason,
          },
        },
      });
    }
    this.held.add(frame.sourceId);
  }

  async present(timeTicks) {
    this.missingSources = ["hdr"].filter((source) => !this.held.has(source));
    return super.present(timeTicks);
  }

  async reset() {
    this.held.clear();
    return super.reset();
  }
}

test("software decode required reissues the refill in software once", async () => {
  for (const reason of ["non-planar", "unreadable"]) {
    const backend = new SoftwareBackend(reason);
    backend.sourceOffset = 0n;
    const asked = [];
    let player;
    player = new Alpha2Player(backend, {
      onRefill: async (requests) => {
        for (const request of requests) {
          asked.push([request.mediaTimeTicks, request.decode ?? "default"]);
          await player.uploadVideoFrame({
            ...frame(request.sourceId, request.generation),
            requestedTimeTicks: request.mediaTimeTicks,
            ...(request.decode === "software" ? { decode: "software" } : {}),
          });
        }
      },
    });
    await player.initialize({});
    const shown = await player.seek(0n);
    assert.deepEqual(shown.missingSources, [], reason);
    assert.deepEqual(asked, [
      [0n, "default"],
      [0n, "software"],
    ]);
    asked.length = 0;
    backend.held.clear();
    await player.seek(4_000n);
    assert.deepEqual(
      asked,
      reason === "non-planar"
        ? [[4_000n, "software"]]
        : [
            [4_000n, "default"],
            [4_000n, "software"],
          ],
    );
  }
});

test("a frame sent back for a software decode twice fails the refill", async () => {
  const backend = new SoftwareBackend("unreadable");
  backend.sourceOffset = 0n;
  let player;
  player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      for (const request of requests)
        await player.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
        });
    },
  });
  await player.initialize({});
  await assert.rejects(player.seek(0n), { code: "SOFTWARE_DECODE_REQUIRED" });
});

test("presenting on every tick keeps one backend presentation in flight and shows the last time", async () => {
  const backend = new FakeBackend();
  let inFlight = 0;
  let mostInFlight = 0;
  let tick = 0;
  // Counted in the caller's ticks, not wall time: timers are coarse on some systems.
  const held = [];
  const release = (all) => {
    for (const entry of held.splice(0))
      if (all || entry.until <= tick) entry.resolve();
      else held.push(entry);
  };
  const present = backend.present.bind(backend);
  backend.present = async (timeTicks) => {
    inFlight += 1;
    mostInFlight = Math.max(mostInFlight, inFlight);
    try {
      await new Promise((resolve) => held.push({ resolve, until: tick + 3 }));
      return await present(timeTicks);
    } finally {
      inFlight -= 1;
    }
  };
  const player = new Alpha2Player(backend);
  await player.initialize({});
  const results = [];
  for (tick = 0; tick < 30; tick += 1) {
    results.push(player.present(BigInt(tick) * 4_000n));
    await new Promise((resolve) => setTimeout(resolve, 0));
    release(false);
  }
  let done = false;
  const all = Promise.all(results).finally(() => {
    done = true;
  });
  while (!done) {
    release(true);
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  const settled = await all;
  const posted = backend.calls.filter(([name]) => name === "present");
  assert.equal(mostInFlight, 1);
  assert.ok(posted.length <= 16, `${posted.length} presentations posted`);
  assert.equal(posted.at(-1)[1], 29n * 4_000n);
  assert.equal(settled.at(-1)?.presentedTimeTicks, 29n * 4_000n);
  assert.equal(
    settled.filter((result) => result !== undefined).length >= 1,
    true,
  );
});

test("disposing resolves the presentation in flight and the one waiting with undefined", async () => {
  const backend = new FakeBackend();
  const rejectors = [];
  backend.present = () => new Promise((_, reject) => rejectors.push(reject));
  backend.dispose = () => {
    for (const reject of rejectors.splice(0))
      reject(new Error("render worker disposed"));
  };
  const player = new Alpha2Player(backend);
  await player.initialize({});
  const running = player.present(0n);
  const waiting = player.present(4_000n);
  await new Promise((resolve) => setTimeout(resolve, 0));
  player.dispose();
  assert.deepEqual(await Promise.all([running, waiting]), [
    undefined,
    undefined,
  ]);
});

test("a seek recovers a lost device before it resets and presents", async () => {
  const backend = new FakeBackend();
  backend.deviceLost = true;
  backend.missingSources = ["clip-a"];
  const refills = [];
  const player = new Alpha2Player(backend, {
    onRefill: (requests) => {
      refills.push(...requests);
    },
    recovery: ladder(),
  });
  await player.initialize({});
  await player.seek(8_000n);
  assert.deepEqual(
    backend.calls.map(([name]) => name),
    ["initialize", "recover", "reset", "present"],
  );
  assert.deepEqual(
    refills.map(({ reason, generation }) => [reason, generation]),
    [["seek", 2]],
  );
});

test("a caller presenting faster than frames arrive still sees refilled frames drawn", async () => {
  const backend = new ExactFrameBackend(["cam"]);
  const drawn = [];
  const present = backend.present.bind(backend);
  backend.present = async (timeTicks) => {
    await new Promise((resolve) => setTimeout(resolve, 4));
    const result = await present(timeTicks);
    if (result.missingFrames.length === 0) drawn.push(timeTicks);
    return result;
  };
  const player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      await new Promise((resolve) => setTimeout(resolve, 12));
      for (const request of requests)
        await player.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
        });
    },
  });
  await player.initialize({});
  const results = [];
  for (let tick = 0; tick < 20; tick += 1) {
    results.push(player.present(BigInt(tick) * 4_000n));
    await new Promise((resolve) => setTimeout(resolve, 4));
  }
  const drawnWhilePresenting = drawn.length;
  await Promise.all(results);
  assert.ok(drawnWhilePresenting >= 2, `${drawnWhilePresenting} drawn`);
  assert.equal(drawn.at(-1), 19n * 4_000n);
});

test("a presentation the renderer refuses because the device was just lost recovers and presents", async () => {
  const backend = new FakeBackend();
  const present = backend.present.bind(backend);
  let refusals = 0;
  backend.present = async (timeTicks) => {
    if (refusals === 0) {
      refusals += 1;
      backend.deviceLost = true;
      throw Object.assign(new Error("the GPU device was lost"), {
        code: "GPU_DEVICE_LOST",
        fatal: true,
      });
    }
    return present(timeTicks);
  };
  const player = new Alpha2Player(backend, { recovery: ladder() });
  await player.initialize({});
  const result = await player.present(4_000n);
  assert.equal(result?.presentedTimeTicks, 4_000n);
  assert.deepEqual(
    backend.calls.map(([name]) => name),
    ["initialize", "recover", "present"],
  );
});

class UpcomingBackend extends ExactFrameBackend {
  constructor(starts) {
    super(["cam"]);
    this.starts = starts;
    this.ahead = [];
  }
  async present(timeTicks, { aheadTicks = 0n } = {}) {
    this.ahead.push(aheadTicks);
    const upcomingFrames = this.starts
      .filter((at) => at > timeTicks && at <= timeTicks + aheadTicks)
      .map((at) => ({
        clipId: `next-${at}`,
        sourceId: "next",
        mediaTimeTicks: at,
        atTicks: at,
      }));
    return { ...(await super.present(timeTicks)), upcomingFrames };
  }
}

test("upcoming frames are asked for once, before their time", async () => {
  const backend = new UpcomingBackend([100_000n, 130_000n]);
  let arrive;
  const arrived = new Promise((resolve) => (arrive = resolve));
  const asked = [];
  const player = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      asked.push(...requests.filter(({ sourceId }) => sourceId === "next"));
      for (const request of requests) {
        if (request.sourceId === "next") await arrived;
        await player.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
          decodedTimeTicks: request.mediaTimeTicks,
        });
      }
    },
  });
  await player.initialize({});
  for (let ticks = 0n; ticks < 40_000n; ticks += 4_000n) {
    const presented = await player.present(ticks);
    assert.equal(presented?.presentedTimeTicks, ticks, "no wait for the cut");
  }
  assert.deepEqual(asked, [
    {
      sourceId: "next",
      mediaTimeTicks: 100_000n,
      reason: "prefetch",
      generation: 0,
      consumerId: "next-100000",
    },
    {
      sourceId: "next",
      mediaTimeTicks: 130_000n,
      reason: "prefetch",
      generation: 0,
      consumerId: "next-130000",
    },
  ]);
  arrive();
  await new Promise(setImmediate);
  assert.ok(backend.uploaded.has("next@100000"));
  assert.equal(backend.ahead[0], 120_000n);
});

test("a player asks as far ahead as told, and refuses a distance that is none", async () => {
  const backend = new UpcomingBackend([20_000n]);
  const player = new Alpha2Player(backend, { lookAheadTicks: 0 });
  await player.initialize({});
  await player.present(0n);
  assert.deepEqual(backend.ahead, [0n]);
  for (const lookAheadTicks of [-1, 0.5, Number.NaN])
    assert.throws(() => new Alpha2Player(backend, { lookAheadTicks }), {
      name: "RangeError",
    });
});

test("a failed prefetch does not fail the presentation", async () => {
  const backend = new UpcomingBackend([20_000n]);
  const failing = new Alpha2Player(backend, {
    onRefill: async (requests) => {
      if (requests.some(({ sourceId }) => sourceId === "next"))
        throw new Error("no decoder for the next file");
      for (const request of requests)
        await failing.uploadVideoFrame({
          ...frame(request.sourceId, request.generation),
          requestedTimeTicks: request.mediaTimeTicks,
          decodedTimeTicks: request.mediaTimeTicks,
        });
    },
  });
  await failing.initialize({});
  assert.equal((await failing.present(0n))?.presentedTimeTicks, 0n);
  await new Promise(setImmediate);
  assert.equal((await failing.present(4_000n))?.presentedTimeTicks, 4_000n);
});

test("a seek forgets what was asked ahead, and so does a jump", async () => {
  const backend = new UpcomingBackend([100_000n]);
  const { player, asked } = refillingPlayer(backend);
  const ahead = () => asked.flat().filter((id) => id === "next").length;
  await player.initialize({});
  await player.present(0n);
  await player.present(4_000n);
  assert.equal(ahead(), 1);
  await player.seek(0n);
  assert.equal(ahead(), 2);
  await player.present(4_000n);
  assert.equal(ahead(), 2);
  await player.present(60_000n);
  assert.equal(ahead(), 3);
  await player.present(0n);
  assert.equal(ahead(), 4);
});

test("the presented time is drawn again once when the browser empties its canvases", async () => {
  const watch = Object.assign(new EventTarget(), {
    getContext: () => ({ fillRect() {} }),
  });
  globalThis.document = { createElement: () => watch };
  const lose = () => watch.dispatchEvent(new Event("contextlost"));
  const restore = () => watch.dispatchEvent(new Event("contextrestored"));
  const empty = () => {
    lose();
    restore();
  };
  const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
  try {
    const backend = new FakeBackend();
    const fresh = {};
    const player = new Alpha2Player(backend, {
      recovery: ladder(),
      replaceSurface: async () => fresh,
    });
    await player.initialize({});
    empty();
    await settle();
    assert.deepEqual(backend.calls.splice(0), [["initialize", {}]]);

    await player.present(4_000n);
    backend.calls.length = 0;
    empty();
    await settle();
    assert.deepEqual(backend.calls.splice(0), [["reset"], ["present", 4_000n]]);

    const presented = player.present(8_000n);
    empty();
    assert.equal((await presented).presentedTimeTicks, 8_000n);
    await settle();
    assert.deepEqual(backend.calls.splice(0), [
      ["present", 8_000n],
      ["reset"],
      ["present", 8_000n],
    ]);

    for (const [renderer, redrawn] of [
      ["gpu", []],
      ["cpu", [["reset"], ["present", 12_000n]]],
    ]) {
      lose();
      await settle();
      backend.deviceLost = true;
      await player.present(12_000n);
      const [, step, canvas] = backend.calls[0];
      assert.equal(step.renderer, renderer);
      assert.equal(step.surface, "fresh");
      assert.equal(canvas, fresh);
      backend.calls.length = 0;
      restore();
      await settle();
      assert.deepEqual(backend.calls.splice(0), redrawn);
    }

    player.dispose();
    backend.calls.length = 0;
    empty();
    await settle();
    assert.deepEqual(backend.calls, []);
  } finally {
    delete globalThis.document;
  }
});
