import {
  FakeCanvas,
  failingWorker,
  resetPageGpuLosses,
  workingWorker,
} from "./support/preview-stubs.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { lossReportFromJson } from "alpha2/gpu-recovery";
import { createEditor, createEmptyDocument } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");

let wasm = null;
async function engineWasm() {
  if (wasm) return wasm;
  wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

async function session(runtimeAssets = {}) {
  resetPageGpuLosses();
  const reported = [];
  const editor = createEditor({
    document: createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: await engineWasm(),
    runtimeAssets,
    onError: (error) => reported.push(error),
  });
  return { editor, bridge, reported };
}

function addColor(editor) {
  const id = crypto.randomUUID();
  const trackId = crypto.randomUUID();
  const result = editor.dispatch({
    type: "transaction",
    commands: [
      {
        type: "asset.put",
        asset: { id, kind: "generated", name: "Color", contentRevision: 0 },
        source: {
          id,
          kind: "generated",
          generator: {
            type: "fill",
            paint: {
              type: "solid",
              color: { red: 0.8, green: 0.3, blue: 0.2, alpha: 1 },
            },
          },
        },
      },
      {
        type: "track.add",
        track: { id: trackId, kind: "video", name: "V1", clips: [] },
      },
      {
        type: "clip.insert",
        trackId,
        clip: {
          id: crypto.randomUUID(),
          source_id: id,
          timeline_range: { start: 0, end: 120000 },
          source_range: { start: 0, end: 120000 },
          time_map: { type: "forward" },
        },
      },
    ],
  });
  assert.ok(result.ok, result.error?.message);
}

const latestEngine = () => globalThis.stubEngine.engines.at(-1);

const lostAtReport = (lostAt) => lossReportFromJson(JSON.stringify({ lostAt }));

function loseUnderNextFrame(engine, lostAt = Date.now()) {
  engine.report = lostAtReport(lostAt);
  engine.render = async () => {
    engine.deviceLost = true;
    throw Object.assign(new Error("the device was lost"), {
      code: "GPU_DEVICE_LOST",
    });
  };
}

test(
  "a lost gpu preview rebuilds on the cpu after two losses",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(0), true);
    assert.equal(latestEngine().options.renderer, "auto");
    assert.equal(bridge.capabilities.renderer.renderer, "gpu");
    assert.equal(bridge.capabilities.renderer.runtimeEffects, true);

    const first = latestEngine();
    loseUnderNextFrame(first, Date.now() - 5000);
    assert.equal(await bridge.seek(4000), true);
    assert.equal(bridge.previewRecoveries, 1);
    assert.notEqual(latestEngine(), first);
    assert.notEqual(latestEngine().canvas, first.canvas);
    assert.equal(latestEngine().options.renderer, "auto");

    loseUnderNextFrame(latestEngine());
    const copied = canvas.transferred;
    assert.equal(await bridge.seek(8000), true);
    assert.equal(bridge.previewRecoveries, 2);
    assert.equal(latestEngine().options.renderer, "cpu");
    assert.equal(bridge.capabilities.renderer.renderer, "cpu");
    assert.match(
      bridge.capabilities.renderer.rendererReason,
      /^the GPU was lost: the page has lost the GPU 2 times/,
    );
    assert.equal(bridge.capabilities.renderer.runtimeEffects, false);
    assert.ok(canvas.transferred > copied, "the CPU frame is copied");
    assert.deepEqual(reported, []);

    await bridge.registerEffects([{ id: "blur", version: 1 }]);
    await bridge.registerEffects([{ id: "blur", version: 1 }]);
    assert.deepEqual(latestEngine().effects, ["blur@1"]);
    assert.deepEqual(reported, [], "an effect the project does not draw");

    globalThis.stubEngine.drawnEffects = () => ["blur@1"];
    try {
      addColor(editor);
      assert.equal(await bridge.seek(0), true);
      addColor(editor);
      assert.equal(await bridge.seek(0), true);
    } finally {
      globalThis.stubEngine.drawnEffects = null;
    }
    assert.deepEqual(
      reported.map((error) => [error.code, error.entityId]),
      [["effect_unavailable", "blur@1"]],
    );
    assert.match(reported[0].message, /\(the GPU was lost: the page has lost/);

    await bridge.bindPreview(canvas);
    assert.equal(
      latestEngine().options.cpuReason,
      undefined,
      "a new binding starts over",
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a worker preview moved to the cpu by a GPU loss says so",
  { skip },
  async () => {
    let workers = 0;
    const { editor, bridge, reported } = await session({
      workerFactory: () => {
        workers += 1;
        return workers === 1
          ? failingWorker("seek", "GPU_DEVICE_HUNG", {
              lossReport: { ...lostAtReport(Date.now()), hung: true, gpuMs: 9 },
            })
          : workingWorker();
      },
    });
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(workers, 2);
    assert.equal(
      bridge.capabilities.renderer.rendererReason,
      "the GPU was lost: the GPU was lost after one submission ran up to 9 ms; the same work on the GPU would stop it again",
    );
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a GPU lost again under the recovered frame moves that frame to the cpu without an error",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    const engines = globalThis.stubEngine.engines.length;
    loseUnderNextFrame(latestEngine(), Date.now() - 5000);
    globalThis.stubEngine.start = async (engine) => {
      if (engine.options.renderer !== "cpu") loseUnderNextFrame(engine);
    };
    try {
      assert.equal(await bridge.seek(4000), true);
    } finally {
      globalThis.stubEngine.start = null;
    }
    assert.deepEqual(
      globalThis.stubEngine.engines
        .slice(engines)
        .map((engine) => engine.options.renderer),
      ["auto", "cpu"],
    );
    assert.equal(bridge.previewRecoveries, 2);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview whose every recovery rung fails is unavailable, reported once",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    loseUnderNextFrame(latestEngine());
    globalThis.stubEngine.start = async () => {
      throw Object.assign(new Error("no renderer"), {
        code: "GPU_INIT_FAILED",
      });
    };
    try {
      assert.equal(await bridge.seek(4000), false);
      assert.equal(await bridge.seek(8000), false);
      assert.deepEqual(
        reported.map((error) => error.code),
        ["preview_unavailable"],
      );
      assert.equal(reported[0].failureCode, "DEVICE_LOST");
    } finally {
      globalThis.stubEngine.start = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test("export retries on the cpu after device hung", { skip }, async () => {
  const { editor, bridge } = await session();
  addColor(editor);
  await bridge.conform("export_original");
  const engines = globalThis.stubEngine.engines.length;
  globalThis.stubEngine.start = async (engine) => {
    if (engine.options.renderer !== "cpu")
      throw Object.assign(new Error("the GPU device hung"), {
        code: "GPU_DEVICE_HUNG",
      });
  };
  try {
    const job = bridge.startExport({ output: { kind: "memory" } });
    await job.result.catch(() => {});
    const renderers = globalThis.stubEngine.engines
      .slice(engines)
      .map((engine) => engine.options.renderer);
    assert.deepEqual(renderers.slice(0, 2), ["auto", "cpu"]);
    assert.deepEqual(
      globalThis.stubEngine.engines
        .slice(engines)
        .slice(0, 2)
        .map((engine) => engine.options.cpuReason),
      [undefined, "the GPU was lost: the GPU device hung"],
    );
    const [first, second] = job.attempts;
    assert.equal(first.renderer, "gpu");
    assert.equal(first.failure.code, "DEVICE_HUNG");
    assert.equal(second.renderer, "cpu");
  } finally {
    globalThis.stubEngine.start = null;
  }
  await bridge.dispose();
  editor.dispose();
});

function resetUnderExport(preview) {
  let resets = 0;
  globalThis.stubEngine.start = async (engine) => {
    if (resets > 0 || engine.options.renderer === "cpu") return;
    resets += 1;
    engine.deviceLost = true;
    engine.report = lostAtReport(Date.now());
    loseUnderNextFrame(preview);
    throw Object.assign(new Error("the device was lost"), {
      code: "GPU_DEVICE_LOST",
    });
  };
}

for (const [name, drawsFirst] of [
  ["after the export noticed", false],
  ["before the export noticed", true],
])
  test(
    `one reset under an export leaves the preview and the export on the gpu, ${name}`,
    { skip },
    async (t) => {
      const { editor, bridge, reported } = await session();
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.equal(await bridge.seek(0), true);
      await bridge.conform("export_original");
      const preview = latestEngine();
      try {
        if (drawsFirst) {
          let first = true;
          globalThis.stubEngine.start = async (engine) => {
            if (!first || engine.options.renderer === "cpu") return;
            first = false;
            engine.deviceLost = true;
            loseUnderNextFrame(preview);
            assert.equal(await bridge.seek(4000), true);
            throw Object.assign(new Error("the device was lost"), {
              code: "GPU_DEVICE_LOST",
            });
          };
        } else resetUnderExport(preview);
        const job = bridge.startExport({ output: { kind: "memory" } });
        await job.result.catch(() => {});
        assert.equal(await bridge.seek(8000), true);
        const [first, second] = job.attempts;
        t.diagnostic(
          `export: ${first.renderer} ${first.failure.code}, then ${second?.renderer} (${first.decision.reason})`,
        );
        t.diagnostic(
          `preview: ${bridge.capabilities.renderer.renderer} after ${bridge.previewRecoveries} recovery, reported ${reported.length}`,
        );
        assert.deepEqual(
          [
            first.failure.code,
            second?.renderer,
            bridge.previewRecoveries,
            bridge.capabilities.renderer.renderer,
          ],
          ["DEVICE_LOST", "gpu", 1, "gpu"],
        );
      } finally {
        globalThis.stubEngine.start = null;
        await bridge.dispose();
        editor.dispose();
      }
    },
  );

test(
  "one reset under an export that draws a runtime effect does not end the export",
  { skip },
  async (t) => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.registerEffects([{ id: "blur", version: 1 }]);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    await bridge.conform("export_original");
    const preview = latestEngine();
    globalThis.stubEngine.drawnEffects = () => ["blur@1"];
    let reset = false;
    globalThis.stubEngine.start = async (engine) => {
      if (reset) return;
      reset = true;
      loseUnderNextFrame(preview);
      assert.equal(await bridge.seek(4000), true);
      engine.deviceLost = true;
      globalThis.stubEngine.setCaptionFonts = () => {
        globalThis.stubEngine.setCaptionFonts = null;
        throw Object.assign(new Error("the device was lost"), {
          code: "GPU_DEVICE_LOST",
        });
      };
    };
    try {
      const job = bridge.startExport({ output: { kind: "memory" } });
      await job.result.catch(() => {});
      t.diagnostic(
        `attempts ${job.attempts.length}: ${job.attempts[0].decision.reason}`,
      );
      assert.equal(job.attempts[1]?.renderer, "gpu");
    } finally {
      globalThis.stubEngine.start = null;
      globalThis.stubEngine.drawnEffects = null;
      globalThis.stubEngine.setCaptionFonts = null;
      await bridge.dispose();
      editor.dispose();
    }
  },
);

test(
  "control: one reset without an export leaves the preview on the gpu",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    loseUnderNextFrame(latestEngine());
    assert.equal(await bridge.seek(4000), true);
    assert.deepEqual(
      [bridge.previewRecoveries, bridge.capabilities.renderer.renderer],
      [1, "gpu"],
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an export with unused runtime effects moves to the cpu",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.registerEffects([{ id: "blur", version: 1 }]);
    await bridge.conform("export_original");
    globalThis.stubEngine.setCaptionFonts = () => {
      if (latestEngine().options.renderer !== "cpu")
        throw Object.assign(new Error("the GPU device hung"), {
          code: "GPU_DEVICE_HUNG",
        });
    };
    try {
      const job = bridge.startExport({ output: { kind: "memory" } });
      await job.result.catch(() => {});
      assert.equal(job.attempts[0].failure.code, "DEVICE_HUNG");
      assert.equal(job.attempts[1]?.renderer, "cpu");
    } finally {
      globalThis.stubEngine.setCaptionFonts = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an export that draws a runtime effect does not move to the cpu",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.registerEffects([{ id: "blur", version: 1 }]);
    await bridge.conform("export_original");
    globalThis.stubEngine.drawnEffects = () => ["blur@1"];
    globalThis.stubEngine.setCaptionFonts = () => {
      if (latestEngine().options.renderer !== "cpu")
        throw Object.assign(new Error("the GPU device hung"), {
          code: "GPU_DEVICE_HUNG",
        });
    };
    try {
      const job = bridge.startExport({ output: { kind: "memory" } });
      await job.result.catch(() => {});
      assert.equal(job.attempts.length, 1);
      assert.equal(
        job.failure?.code ?? job.attempts[0].failure.code,
        "DEVICE_HUNG",
      );
    } finally {
      globalThis.stubEngine.drawnEffects = null;
      globalThis.stubEngine.setCaptionFonts = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a worker factory that throws while the preview recovers from a lost GPU leaves it on the main thread",
  { skip },
  async () => {
    let workers = 0;
    const { editor, bridge, reported } = await session({
      workerFactory: () => {
        workers += 1;
        if (workers > 1)
          throw new DOMException("blocked worker script", "SecurityError");
        return failingWorker("seek", "GPU_DEVICE_LOST");
      },
    });
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.previewBackend, "main-thread");
    assert.equal(bridge.previewRecoveries, 1);
    assert.deepEqual(
      reported.map((e) => e.code),
      ["preview_worker_failed"],
    );
    assert.equal(reported[0].cause.name, "SecurityError");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview binding disposed while the GPU recovers stays unbound on the next seek",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    const binding = await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    let entered;
    const starting = new Promise((resolve) => (entered = resolve));
    let release;
    const held = new Promise((resolve) => (release = resolve));
    globalThis.stubEngine.start = async () => {
      globalThis.stubEngine.start = null;
      entered();
      await held;
    };
    loseUnderNextFrame(latestEngine());
    const recovering = bridge.seek(4000);
    await starting;
    const disposing = binding.dispose();
    release();
    await recovering;
    await disposing;
    assert.equal(bridge.previewBackend, "unbound");
    const engines = globalThis.stubEngine.engines.length;
    await bridge.seek(0);
    assert.equal(globalThis.stubEngine.engines.length, engines);
    assert.equal(bridge.previewBackend, "unbound");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview bound again after a binding disposed during recovery draws",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    const binding = await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    let entered;
    const starting = new Promise((resolve) => (entered = resolve));
    let release;
    const held = new Promise((resolve) => (release = resolve));
    globalThis.stubEngine.start = async () => {
      globalThis.stubEngine.start = null;
      entered();
      await held;
    };
    loseUnderNextFrame(latestEngine());
    const recovering = bridge.seek(4000);
    await starting;
    const disposing = binding.dispose();
    release();
    await recovering;
    await disposing;
    const canvas = new FakeCanvas(64, 36);
    const again = await bridge.bindPreview(canvas);
    assert.equal(again.canvas, canvas);
    assert.notEqual(bridge.previewBackend, "unbound");
    assert.equal(await bridge.seek(0), true);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a recovery whose renderer fails to start after the binding is disposed neither retries nor reports the preview unavailable",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    const binding = await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    let entered;
    const starting = new Promise((resolve) => (entered = resolve));
    let release;
    const held = new Promise((resolve) => (release = resolve));
    let starts = 0;
    globalThis.stubEngine.start = async () => {
      starts += 1;
      entered();
      await held;
      throw Object.assign(new Error("the device was lost"), {
        code: "GPU_DEVICE_LOST",
      });
    };
    try {
      loseUnderNextFrame(latestEngine());
      const recovering = bridge.seek(4000);
      await starting;
      const engines = globalThis.stubEngine.engines.length;
      const disposing = binding.dispose();
      release();
      await recovering.catch(() => {});
      await disposing;
      assert.equal(starts, 1);
      assert.equal(globalThis.stubEngine.engines.length, engines);
      assert.deepEqual(
        reported.filter((error) => error.code === "preview_unavailable"),
        [],
      );
      assert.equal(bridge.previewBackend, "unbound");
      await bridge.seek(0);
      assert.equal(starts, 1);
      assert.equal(bridge.previewBackend, "unbound");
    } finally {
      globalThis.stubEngine.start = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "bridge capabilities report memory as null before and after binding",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    assert.equal(bridge.capabilities.memory, null);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(bridge.capabilities.memory, null);
    await bridge.dispose();
    editor.dispose();
  },
);

for (const place of ["main thread", "worker"])
  for (const [control, throwing] of [
    ["(control: a listener that does not fail)", false],
    ["", true],
  ])
    test(
      `preview on the ${place}: leaving during an export lets the preview go when a listener of the job fails at "cancelling" ${control}`,
      { skip },
      async (t) => {
        const { queueMicrotask } = globalThis;
        t.mock.method(globalThis, "queueMicrotask", (task) =>
          queueMicrotask(() => {
            try {
              task();
            } catch (error) {
              if (error.message !== "listener") throw error;
            }
          }),
        );
        const worker = workingWorker();
        const { editor, bridge } = await session(
          place === "worker" ? { workerFactory: () => worker } : {},
        );
        addColor(editor);
        await bridge.bindPreview(new FakeCanvas(64, 36));
        assert.equal(await bridge.seek(0), true);
        const preview = latestEngine();
        let disposals = 0;
        if (place === "main thread") {
          const { dispose } = preview;
          preview.dispose = async function () {
            disposals += 1;
            return dispose.call(this);
          };
        }
        await bridge.conform("export_original");
        globalThis.stubEngine.start = () =>
          new Promise((resolve) => setTimeout(resolve, 40));
        let first;
        try {
          const exported = bridge.startExport({ output: { kind: "memory" } });
          exported.subscribe((p) => {
            if (throwing && p.phase === "cancelling")
              throw new Error("listener");
          });
          await new Promise((resolve) => setTimeout(resolve, 10));
          const outcome = () =>
            bridge.dispose().then(
              () => "resolves",
              (error) => `rejects with "${error.message}"`,
            );
          first = await outcome();
          await bridge.dispose();
          await exported.result.catch(() => {});
        } finally {
          globalThis.stubEngine.start = null;
        }
        const gone = place === "worker" ? worker.terminated : disposals === 1;
        await editor.dispose().catch(() => {});
        assert.equal(first, "resolves");
        assert.equal(gone, true);
      },
    );
