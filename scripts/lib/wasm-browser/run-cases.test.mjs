import assert from "node:assert/strict";
import test from "node:test";

import { BrowserStartError } from "../browser-errors.mjs";
import { gpuProcessRecord, runWithGpuProcessRerun } from "../chrome-cdp.mjs";
import {
  cases,
  classifyCases,
  fastTierExcluded,
  isolatedCases,
  serialCases,
} from "./cases.mjs";
import {
  caseQuery,
  parseWasmBrowserArgs,
  resolveConcurrency,
  runCases,
  runScheduledCases,
  selectCases,
  shardBuckets,
} from "./run-cases.mjs";

const timeout = () =>
  Promise.reject(new Error("browser page timed out at pending after 60 s"));

async function run(pages) {
  const reported = [];
  const ran = [];
  const stop = await runCases(
    Object.keys(pages),
    (name) => {
      ran.push(name);
      return pages[name]();
    },
    (name, result) => reported.push([name, result]),
  );
  return { reported, ran, stop };
}

test("a start error ends the run after the first case", async () => {
  const { ran, reported, stop } = await run({
    a: () => Promise.reject(new BrowserStartError("Chrome exited 3")),
    b: () => Promise.resolve({ ok: true }),
    c: () => Promise.resolve({ ok: true }),
  });
  assert.deepEqual(ran, ["a"]);
  assert.match(
    reported[0][1].error,
    /browser could not start: Chrome exited 3/,
  );
  assert.deepEqual(stop, [
    "FAIL 2 remaining case(s) not run: the browser could not start",
  ]);
});

test("two page timeouts before any report end the run", async () => {
  const { ran, stop } = await run({
    a: timeout,
    b: timeout,
    c: () => Promise.resolve({ ok: true }),
  });
  assert.deepEqual(ran, ["a", "b"]);
  assert.match(stop[0], /never ran a page/);
  assert.equal(stop[1], "FAIL 1 remaining case(s) not run");
});

test("a timeout after a reported page does not end the run", async () => {
  const { ran, stop } = await run({
    a: () => Promise.resolve({ ok: true }),
    b: timeout,
    c: timeout,
    d: () => Promise.resolve({ ok: true }),
  });
  assert.deepEqual(ran, ["a", "b", "c", "d"]);
  assert.deepEqual(stop, []);
});

test("default cases classify into the isolated and serial lists, the rest pooled including all safari-sim cases", () => {
  const all = Object.keys(cases);
  for (const name of [...isolatedCases, ...serialCases, ...fastTierExcluded])
    assert.ok(Object.hasOwn(cases, name), name);
  for (const name of isolatedCases)
    assert.equal(serialCases.has(name), false, name);

  const buckets = classifyCases(all);
  assert.deepEqual([...buckets.isolated].sort(), [...isolatedCases].sort());
  assert.deepEqual([...buckets.serial].sort(), [...serialCases].sort());
  assert.deepEqual(
    [...buckets.pooled].sort(),
    all
      .filter((name) => !isolatedCases.has(name) && !serialCases.has(name))
      .sort(),
  );
  for (const name of all.filter((entry) => entry.startsWith("safari-sim-")))
    assert.ok(buckets.pooled.includes(name), name);
});

test("--shard 1/3 + 2/3 + 3/3 and 1/2 + 2/2 partition all cases with zero overlap", () => {
  const all = Object.keys(cases);
  const buckets = classifyCases(all);
  for (const count of [2, 3]) {
    const seen = [];
    for (let index = 1; index <= count; index += 1) {
      const part = shardBuckets(buckets, { index, count });
      assert.ok(part.pooled.length > 0);
      assert.ok(part.serial.length > 0);
      assert.ok(part.isolated.length > 0);
      seen.push(...part.pooled, ...part.serial, ...part.isolated);
    }
    assert.equal(seen.length, all.length);
    assert.equal(new Set(seen).size, all.length);
    assert.deepEqual([...seen].sort(), [...all].sort());
  }
});

test("CLI parsing, tier selection, query overrides and concurrency resolution", () => {
  const defaults = parseWasmBrowserArgs([]);
  assert.equal(defaults.tier, "full");
  assert.equal(defaults.shard, null);
  assert.equal(defaults.concurrency, null);
  assert.equal(defaults.noReuse, false);
  assert.equal(defaults.skipBuild, false);

  const parsed = parseWasmBrowserArgs([
    "--browser",
    "chrome",
    "--concurrency",
    "3",
    "--shard=2/3",
    "--filter",
    "^audio-",
    "--tier=fast",
    "--skip-build",
    "--no-reuse",
  ]);
  assert.equal(parsed.concurrency, 3);
  assert.deepEqual(parsed.shard, { index: 2, count: 3 });
  assert.equal(parsed.tier, "fast");
  assert.equal(parsed.skipBuild, true);
  assert.equal(parsed.noReuse, true);

  const fast = selectCases(parseWasmBrowserArgs(["--tier", "fast"]));
  assert.equal(
    fast.names.length,
    Object.keys(cases).length - fastTierExcluded.size,
  );
  for (const excluded of fastTierExcluded)
    assert.equal(fast.names.includes(excluded), false, excluded);

  assert.equal(caseQuery("audio-clock-tracking", "full", ""), "");
  assert.equal(caseQuery("audio-clock-tracking", "fast", ""), "?seconds=3");
  assert.equal(
    caseQuery("audio-clock-tracking-other-rate", "fast", "?foo=1"),
    "?foo=1&seconds=3",
  );
  assert.equal(
    caseQuery("audio-clock-tracking", "fast", "?seconds=5"),
    "?seconds=5",
  );
  assert.equal(caseQuery("webgpu-smoke", "fast", ""), "");

  assert.equal(
    resolveConcurrency({ kind: "chrome", name: "chrome" }, null, false, 8),
    4,
  );
  assert.equal(
    resolveConcurrency({ kind: "chrome", name: "edge" }, null, false, 2),
    2,
  );
  assert.equal(
    resolveConcurrency({ kind: "chrome", name: "chrome" }, 6, false, 2),
    6,
  );
  assert.equal(
    resolveConcurrency({ kind: "chrome", name: "chrome" }, 4, true, 8),
    1,
  );
  assert.equal(
    resolveConcurrency({ kind: "webdriver", name: "firefox" }, null, false, 8),
    1,
  );
  assert.equal(
    resolveConcurrency({ kind: "webdriver", name: "firefox" }, 2, false, 8),
    2,
  );
  assert.equal(
    resolveConcurrency({ kind: "webdriver", name: "safari" }, 4, false, 8),
    1,
  );
});

test("runScheduledCases runs pooled concurrently, recycles on budget and taint, then runs serial and isolated", async () => {
  const events = [];
  let inFlight = 0;
  let maxPooledInFlight = 0;
  let maxSerialInFlight = 0;
  let tainted = false;
  let recycles = 0;
  let closedShared = 0;

  const stop = await runScheduledCases(
    {
      pooled: ["p1", "p2", "p3", "p4", "p5"],
      serial: ["s1", "s2"],
      isolated: ["i1"],
      concurrency: 2,
      recycleEvery: 2,
    },
    {
      async runPooled(name) {
        inFlight += 1;
        maxPooledInFlight = Math.max(maxPooledInFlight, inFlight);
        events.push(`start:${name}`);
        await new Promise((resolve) => setTimeout(resolve, 15));
        if (name === "p3") tainted = true;
        inFlight -= 1;
        return { ok: true };
      },
      async runSerial(name) {
        inFlight += 1;
        maxSerialInFlight = Math.max(maxSerialInFlight, inFlight);
        events.push(`serial:${name}`);
        await new Promise((resolve) => setTimeout(resolve, 5));
        inFlight -= 1;
        return { ok: true };
      },
      async runIsolated(name) {
        assert.equal(closedShared, 1);
        events.push(`isolated:${name}`);
        return { ok: true };
      },
      async recycle() {
        assert.equal(inFlight, 0);
        recycles += 1;
        tainted = false;
        events.push("recycle");
      },
      async closeShared() {
        assert.equal(inFlight, 0);
        closedShared += 1;
        events.push("closeShared");
      },
      isTainted: () => tainted,
      report: () => {},
    },
  );

  assert.deepEqual(stop, []);
  assert.equal(maxPooledInFlight, 2);
  assert.equal(maxSerialInFlight, 1);
  assert.equal(closedShared, 1);
  assert.ok(recycles >= 3);
  assert.ok(events.indexOf("closeShared") < events.indexOf("isolated:i1"));
  assert.ok(events.indexOf("serial:s1") < events.indexOf("closeShared"));
});

test("a pooled GPU-exit failure reruns once in an isolated browser and triggers recycle", async () => {
  let tainted = false;
  let recycles = 0;
  const attempts = [];
  const reported = [];
  const restart = gpuProcessRecord({ startPid: 10, endPid: 20, exits: 1 });
  const clean = gpuProcessRecord({ startPid: 30, endPid: 30, exits: 0 });

  const stop = await runScheduledCases(
    { pooled: ["a", "b"], concurrency: 1, recycleEvery: 40 },
    {
      runPooled(name) {
        let count = 0;
        return runWithGpuProcessRerun(async () => {
          count += 1;
          if (count === 1 && name === "a") {
            attempts.push(`shared:${name}`);
            tainted = true;
            return { result: { error: "device lost" }, gpuProcess: restart };
          }
          if (count > 1) {
            attempts.push(`isolated:${name}`);
            return { result: { ok: true }, gpuProcess: clean };
          }
          attempts.push(`shared:${name}`);
          return { result: { ok: true }, gpuProcess: clean };
        });
      },
      async recycle() {
        recycles += 1;
        tainted = false;
      },
      isTainted: () => tainted,
      report: (name, result) => reported.push([name, result]),
    },
  );

  assert.deepEqual(stop, []);
  assert.deepEqual(attempts, ["shared:a", "isolated:a", "shared:b"]);
  assert.equal(recycles, 1);
  assert.equal(reported[0][1].ok, true);
  assert.ok(reported[0][1].firstAttempt);
  assert.equal(reported[1][1].ok, true);
});

test("runScheduledCases stops remaining phases after BrowserStartError or two initial pending timeouts", async () => {
  const ranStart = [];
  const startStop = await runScheduledCases(
    { pooled: ["a", "b"], serial: ["c"], isolated: ["d"], concurrency: 1 },
    {
      runPooled(name) {
        ranStart.push(name);
        return Promise.reject(new BrowserStartError("Chrome exited 3"));
      },
      report: () => {},
    },
  );
  assert.deepEqual(ranStart, ["a"]);
  assert.deepEqual(startStop, [
    "FAIL 3 remaining case(s) not run: the browser could not start",
  ]);

  const ranHang = [];
  const hangStop = await runScheduledCases(
    { pooled: ["a", "b", "c"], serial: ["d"], concurrency: 2 },
    {
      runPooled(name) {
        ranHang.push(name);
        return timeout();
      },
      report: () => {},
    },
  );
  assert.deepEqual(ranHang, ["a", "b"]);
  assert.match(hangStop[0], /never ran a page/);
  assert.equal(hangStop[1], "FAIL 2 remaining case(s) not run");
});
