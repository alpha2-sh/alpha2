import test from "node:test";
import assert from "node:assert/strict";
import { createDocument } from "../dist/index.js";
import {
  Canvas,
  FRAME,
  clip,
  cpuPreview,
  fill,
  settings,
  skip,
} from "./support/cpu-preview.mjs";

globalThis.document = {
  hidden: false,
  createElement: () => new Canvas(),
  addEventListener() {},
  removeEventListener() {},
};

const still = () =>
  createDocument({
    schema_version: 1,
    id: "p",
    name: "P",
    settings,
    sources: [{ id: "red", kind: "generated", generator: fill(0.9) }],
    timeline: {
      tracks: [
        {
          id: "v",
          name: "V",
          kind: "video",
          clips: [clip("c", "red", 0, 30)],
        },
      ],
    },
  });

const until = async (done) => {
  for (let waited = 0; !done() && waited < 2000; waited += 5)
    await new Promise((resolve) => setTimeout(resolve, 5));
  assert.ok(done(), "the preview did not get there in time");
};

for (const [where, options] of [
  ["on the page", {}],
  ["in a worker", { requests: [] }],
]) {
  test(
    `a paused preview drawn ${where} is drawn again once after the browser empties its canvas`,
    { skip },
    async () => {
      const { bridge, canvas, reported, close } = await cpuPreview(
        still(),
        options,
      );
      try {
        const shown = canvas.pixels;
        assert.ok(shown);
        Canvas.loseGpuProcess();
        assert.equal(canvas.pixels, null);
        const copies = canvas.copies;
        Canvas.restoreContexts();
        await until(() => canvas.pixels !== null);
        assert.deepEqual(canvas.pixels, shown);
        assert.equal(canvas.copies, copies + 1);
        await bridge.seek(0);
        await bridge.seek(0);
        assert.equal(canvas.copies, copies + 1);
        assert.deepEqual(reported, []);
      } finally {
        await close();
      }
    },
  );

  test(
    `a frame asked for while the browser restores its canvases is shown ${where}`,
    { skip },
    async () => {
      const { bridge, canvas, close } = await cpuPreview(still(), options);
      try {
        const shown = canvas.pixels;
        Canvas.loseGpuProcess();
        await bridge.setPreviewScale(1);
        setTimeout(() => Canvas.restoreContexts(), 60);
        assert.equal(await bridge.seek(0), true);
        await until(() => canvas.pixels !== null);
        assert.equal(canvas.pixels.length, 64 * 36 * 4);
        assert.notDeepEqual(canvas.pixels, shown);
      } finally {
        await close();
      }
    },
  );
}

test(
  "a cpu preview made while the browser's contexts are lost shows its picture",
  { skip },
  async () => {
    Canvas.loseGpuProcess();
    setTimeout(() => Canvas.restoreContexts(), 60);
    const { canvas, close } = await cpuPreview(still());
    try {
      await until(() => canvas.pixels !== null);
    } finally {
      await close();
    }
  },
);

test(
  "a disposed preview does not draw when canvases are restored",
  { skip },
  async () => {
    const { canvas, close } = await cpuPreview(still());
    await close();
    const copies = canvas.copies;
    Canvas.loseGpuProcess();
    Canvas.restoreContexts();
    await new Promise((resolve) => setTimeout(resolve, 30));
    assert.equal(canvas.copies, copies);
  },
);

test("playing draws an emptied canvas again once", { skip }, async () => {
  const { bridge, canvas, close } = await cpuPreview(still());
  try {
    await bridge.play();
    await until(() => bridge.tick > FRAME);
    const copies = canvas.copies;
    Canvas.loseGpuProcess();
    Canvas.restoreContexts();
    await until(() => canvas.pixels !== null);
    const at = bridge.tick;
    await until(() => bridge.tick > at + 4 * FRAME);
    assert.equal(canvas.copies, copies + 1);
  } finally {
    await close();
  }
});
