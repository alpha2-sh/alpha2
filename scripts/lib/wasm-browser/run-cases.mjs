// Schedules browser cases across pooled, serial and isolated phases and stops early when the
// browser itself fails: one start error or two initial timeouts, not one per case.

import { availableParallelism } from "node:os";

import { BrowserStartError } from "../browser-errors.mjs";
import { inShard, parseShard } from "../gpu-export/shard.mjs";
import {
  cases,
  classifyCases,
  fastTierExcluded,
  fastTierShortAudioCases,
  perfCases,
} from "./cases.mjs";

const NEVER_REPORTED = /browser page timed out at pending/;
export const DEFAULT_RECYCLE_EVERY = 40;

/**
 * @param {string} pattern
 * @returns {RegExp}
 */
function parseFilter(pattern) {
  const slash = /^\/(.+)\/([a-z]*)$/.exec(pattern);
  return slash ? new RegExp(slash[1], slash[2]) : new RegExp(pattern);
}

/**
 * Parses CLI arguments for `scripts/test-wasm-browser.mjs`.
 *
 * @param {string[]} argv
 * @returns {{
 *   only: string | null,
 *   filter: RegExp | null,
 *   tier: "full" | "fast",
 *   shard: { index: number, count: number } | null,
 *   concurrency: number | null,
 *   skipBuild: boolean,
 *   noReuse: boolean,
 *   servePort: number | null,
 * }}
 */
export function parseWasmBrowserArgs(argv) {
  /** @type {string | null} */
  let only = null;
  /** @type {RegExp | null} */
  let filter = null;
  /** @type {"full" | "fast"} */
  let tier = "full";
  /** @type {{ index: number, count: number } | null} */
  let shard = null;
  /** @type {number | null} */
  let concurrency = null;
  let skipBuild = false;
  let noReuse = false;
  /** @type {number | null} */
  let servePort = null;

  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const valueOf = (/** @type {string} */ flag) => {
      if (arg === flag) return argv[(index += 1)];
      if (arg.startsWith(`${flag}=`)) return arg.slice(flag.length + 1);
      return undefined;
    };
    if (arg === "--skip-build") {
      skipBuild = true;
      continue;
    }
    if (arg === "--no-reuse") {
      noReuse = true;
      continue;
    }
    if (arg === "--serve" || arg.startsWith("--serve=")) {
      const raw = arg.includes("=") ? arg.split("=")[1] : "0";
      servePort = Number(raw);
      continue;
    }
    if (arg === "--browser") {
      index += 1;
      continue;
    }
    if (arg.startsWith("--browser=")) continue;
    const caseValue = valueOf("--case");
    if (caseValue !== undefined) {
      only = caseValue;
      continue;
    }
    const filterValue = valueOf("--filter");
    if (filterValue !== undefined) {
      if (!filterValue) throw new Error("--filter takes a pattern");
      filter = parseFilter(filterValue);
      continue;
    }
    const tierValue = valueOf("--tier");
    if (tierValue !== undefined) {
      if (tierValue !== "full" && tierValue !== "fast")
        throw new Error(
          `unknown --tier ${JSON.stringify(tierValue)}: expected full or fast`,
        );
      tier = tierValue;
      continue;
    }
    const shardValue = valueOf("--shard");
    if (shardValue !== undefined) {
      shard = parseShard(shardValue);
      continue;
    }
    const concurrencyValue = valueOf("--concurrency");
    if (concurrencyValue !== undefined) {
      const parsed = Number(concurrencyValue);
      if (!Number.isInteger(parsed) || parsed < 1)
        throw new Error(
          `--concurrency takes a positive integer, got ${JSON.stringify(concurrencyValue)}`,
        );
      concurrency = parsed;
      continue;
    }
    throw new Error(`unknown argument ${JSON.stringify(arg)}`);
  }

  return {
    only,
    filter,
    tier,
    shard,
    concurrency,
    skipBuild,
    noReuse,
    servePort,
  };
}

/**
 * Selects, classifies and shards cases according to parsed CLI options.
 *
 * @param {{
 *   only: string | null,
 *   filter: RegExp | null,
 *   tier: "full" | "fast",
 *   shard: { index: number, count: number } | null,
 * }} options
 * @returns {{
 *   buckets: { pooled: string[], serial: string[], isolated: string[] },
 *   names: string[],
 *   preShardCount: number,
 * }}
 */
export function selectCases({ only, filter, tier, shard }) {
  let selected =
    only === null
      ? Object.keys(cases)
      : [...Object.keys(cases), ...Object.keys(perfCases)].filter(
          (name) => name === only,
        );
  if (only !== null && selected.length === 0)
    throw new Error(`no case named ${only}`);
  if (tier === "fast" && only === null)
    selected = selected.filter((name) => !fastTierExcluded.has(name));
  if (filter !== null) selected = selected.filter((name) => filter.test(name));
  const preShardCount = selected.length;
  const buckets = shardBuckets(classifyCases(selected), shard);
  return {
    buckets,
    names: [...buckets.pooled, ...buckets.serial, ...buckets.isolated],
    preShardCount,
  };
}

/**
 * Query string for a case URL, applying the `--tier fast` 3-second clock duration when not already
 * overridden by `ALPHA2_CASE_QUERY`.
 *
 * @param {string} name
 * @param {"full" | "fast"} tier
 * @param {string} [envQuery]
 * @returns {string}
 */
export function caseQuery(name, tier, envQuery = "") {
  if (
    tier === "fast" &&
    fastTierShortAudioCases.has(name) &&
    !/(?:^|[?&])seconds=/.test(envQuery)
  ) {
    return envQuery ? `${envQuery}&seconds=3` : "?seconds=3";
  }
  return envQuery;
}

/**
 * Effective pooled concurrency: 1 under `--no-reuse` or Safari, `requested` when given, else up to
 * 4 on Chrome/Edge and 1 on Firefox.
 *
 * @param {{ kind: "chrome" | "webdriver", name: string }} browser
 * @param {number | null} requested
 * @param {boolean} noReuse
 * @param {number} [parallelism]
 * @returns {number}
 */
export function resolveConcurrency(
  browser,
  requested,
  noReuse,
  parallelism = availableParallelism(),
) {
  if (noReuse || browser.name === "safari") return 1;
  if (requested !== null) return requested;
  if (browser.kind === "chrome") return Math.max(1, Math.min(4, parallelism));
  return 1;
}

/**
 * Applies deterministic round-robin sharding independently within each scheduling tier so every
 * shard receives a balanced mix of pooled, serial and isolated cases.
 *
 * @param {{ pooled: string[], serial: string[], isolated: string[] }} buckets
 * @param {{ index: number, count: number } | null} shard
 * @returns {{ pooled: string[], serial: string[], isolated: string[] }}
 */
export function shardBuckets(buckets, shard) {
  if (shard === null) return buckets;
  return {
    pooled: inShard(buckets.pooled, shard),
    serial: inShard(buckets.serial, shard),
    isolated: inShard(buckets.isolated, shard),
  };
}

/**
 * @typedef {{
 *   pooled?: string[],
 *   serial?: string[],
 *   isolated?: string[],
 *   concurrency?: number,
 *   recycleEvery?: number,
 * }} SchedulePlan
 *
 * @typedef {{
 *   runPooled?: (name: string) => Promise<object>,
 *   runSerial?: (name: string) => Promise<object>,
 *   runIsolated?: (name: string) => Promise<object>,
 *   recycle?: () => Promise<void>,
 *   closeShared?: () => Promise<void>,
 *   isTainted?: () => boolean,
 *   report: (name: string, result: object) => void,
 * }} ScheduleCallbacks
 */

/**
 * Runs `pooled` cases up to `concurrency` at a time (recycling the shared browser every
 * `recycleEvery` cases or when `isTainted()` becomes true), then `serial` cases one at a time on a
 * clean shared session, then `isolated` cases one at a time after `closeShared()`. Preserves the
 * two early-stop invariants: a `BrowserStartError` stops immediately, and two timeouts at
 * `pending` before any case reports stop remaining cases.
 *
 * @param {SchedulePlan} plan
 * @param {ScheduleCallbacks} callbacks
 * @returns {Promise<string[]>} Stop lines to print (empty when the run was not cut short).
 */
export async function runScheduledCases(
  {
    pooled = [],
    serial = [],
    isolated = [],
    concurrency = 1,
    recycleEvery = DEFAULT_RECYCLE_EVERY,
  },
  {
    runPooled,
    runSerial,
    runIsolated,
    recycle,
    closeShared,
    isTainted,
    report,
  },
) {
  const total = pooled.length + serial.length + isolated.length;
  let startedCount = 0;
  let reported = false;
  let silentTimeouts = 0;
  /** @type {"start" | "hang" | null} */
  let stopReason = null;

  const stopLines = () => {
    const remaining = total - startedCount;
    if (stopReason === "start") {
      return remaining > 0
        ? [
            `FAIL ${remaining} remaining case(s) not run: the browser could not start`,
          ]
        : [];
    }
    if (stopReason === "hang") {
      return [
        "FAIL the browser never ran a page (two cases timed out before any reported); on Linux this is the Xvfb + Mesa Vulkan hang: use a DRI3 display",
        ...(remaining > 0
          ? [`FAIL ${remaining} remaining case(s) not run`]
          : []),
      ];
    }
    return [];
  };

  /**
   * @param {string} name
   * @param {(name: string) => Promise<object>} runner
   */
  const executeOne = async (name, runner) => {
    let result;
    try {
      result = await runner(name);
      reported = true;
      silentTimeouts = 0;
    } catch (error) {
      if (error instanceof BrowserStartError) {
        report(name, {
          error: `browser could not start: ${error.message}`,
        });
        stopReason ??= "start";
        return;
      }
      result = { error: error.message };
      silentTimeouts =
        !reported && NEVER_REPORTED.test(error.message)
          ? silentTimeouts + 1
          : 0;
    }
    report(name, result);
    if (silentTimeouts >= 2) stopReason ??= "hang";
  };

  /**
   * @param {string[]} list
   * @param {(name: string) => Promise<object>} runner
   * @param {number} limit
   * @param {boolean} canRecycle
   */
  const runPhase = async (list, runner, limit, canRecycle) => {
    let cursor = 0;
    let sinceRecycle = 0;
    const width = Math.max(1, limit);
    while (cursor < list.length && stopReason === null) {
      if (
        canRecycle &&
        recycle &&
        ((recycleEvery > 0 && sinceRecycle >= recycleEvery) || isTainted?.())
      ) {
        await recycle();
        sinceRecycle = 0;
      }
      const batch = [];
      let draining = false;
      const worker = async () => {
        while (stopReason === null && !draining && cursor < list.length) {
          if (
            canRecycle &&
            recycle &&
            ((recycleEvery > 0 && sinceRecycle >= recycleEvery) ||
              isTainted?.())
          ) {
            draining = true;
            return;
          }
          const name = list[cursor];
          cursor += 1;
          startedCount += 1;
          sinceRecycle += 1;
          await executeOne(name, runner);
          if (
            canRecycle &&
            recycle &&
            ((recycleEvery > 0 && sinceRecycle >= recycleEvery) ||
              isTainted?.())
          ) {
            draining = true;
            return;
          }
        }
      };
      const recycleBudget =
        canRecycle && recycle && recycleEvery > 0
          ? Math.max(1, recycleEvery - sinceRecycle)
          : Infinity;
      const workers = Math.min(width, list.length - cursor, recycleBudget);
      for (let i = 0; i < workers; i += 1) batch.push(worker());
      await Promise.all(batch);
    }
  };

  if (pooled.length > 0 && runPooled) {
    await runPhase(pooled, runPooled, concurrency, true);
  }
  if (stopReason === null && serial.length > 0) {
    if (pooled.length > 0 && recycle) await recycle();
    const runner = runSerial ?? runPooled;
    if (runner) await runPhase(serial, runner, 1, true);
  }
  if (closeShared) await closeShared();
  if (stopReason === null && isolated.length > 0) {
    const runner = runIsolated ?? runSerial ?? runPooled;
    if (runner) await runPhase(isolated, runner, 1, false);
  }
  return stopLines();
}

/**
 * Stops after a `BrowserStartError`, or when the first two cases time out (a browser that never
 * runs a page, as Chrome under Xvfb on Mesa Vulkan). Returns the lines to print for the stop.
 *
 * @param {string[]} names
 * @param {(name: string) => Promise<object>} runPage
 * @param {(name: string, result: object) => void} report
 * @returns {Promise<string[]>}
 */
export async function runCases(names, runPage, report) {
  return runScheduledCases(
    { serial: names, concurrency: 1, recycleEvery: 0 },
    { runSerial: runPage, report },
  );
}
