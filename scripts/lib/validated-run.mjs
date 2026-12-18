import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

/** @typedef {{ name?: string, conclusion: string | null }} Job */
/** @typedef {{ id: number, event: string }} Run */
/** @typedef {(path: string) => any} Api */

const PAGE_SIZE = 100;
const API_ATTEMPTS = 4;
const API_BACKOFF_MS = 5_000;

const MERGE_REF_EVENTS = new Set(["pull_request", "pull_request_target"]);

/**
 * True when the run has jobs and every one of them concluded `success`.
 *
 * @param {Job[]} jobs
 */
export function passedEveryJob(jobs) {
  return jobs.length > 0 && jobs.every((job) => job.conclusion === "success");
}

/**
 * @param {Api} api
 * @param {string} path
 * @param {string} key
 * @returns {any[]}
 */
function readAllPages(api, path, key) {
  const items = [];
  for (let page = 1; ; page += 1) {
    const separator = path.includes("?") ? "&" : "?";
    const body = api(`${path}${separator}per_page=${PAGE_SIZE}&page=${page}`);
    const batch = body?.[key];
    if (!Array.isArray(batch)) {
      throw new Error(`${path}: response has no ${key} list`);
    }
    items.push(...batch);
    if (batch.length < PAGE_SIZE) return items;
  }
}

/**
 * Finds the first successful run of `workflow`, at one of `shas` and not from a pull request,
 * in which every job concluded `success`. API errors propagate.
 *
 * @param {{
 *   repo: string,
 *   workflow: string,
 *   shas: string[],
 *   api?: Api,
 *   log?: (line: string) => void,
 * }} options
 * @returns {{ run: Run, sha: string, jobs: Job[] } | null}
 */
export function findValidatedRun({
  repo,
  workflow,
  shas,
  api = ghApi,
  log = () => {},
}) {
  for (const sha of shas) {
    /** @type {Run[]} */
    const runs = readAllPages(
      api,
      `repos/${repo}/actions/workflows/${workflow}/runs?head_sha=${sha}&status=success`,
      "workflow_runs",
    );
    for (const run of runs) {
      if (MERGE_REF_EVENTS.has(run.event)) {
        log(`${workflow} run ${run.id} at ${sha} is a ${run.event} run`);
        continue;
      }
      /** @type {Job[]} */
      const jobs = readAllPages(
        api,
        `repos/${repo}/actions/runs/${run.id}/jobs`,
        "jobs",
      );
      if (passedEveryJob(jobs)) return { run, sha, jobs };
      const passed = jobs.filter((job) => job.conclusion === "success").length;
      log(
        `${workflow} run ${run.id} at ${sha}: ${passed} of ${jobs.length} jobs succeeded`,
      );
    }
  }
  return null;
}

/** @param {string} path */
function ghApi(path) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return JSON.parse(
        execFileSync("gh", ["api", path], {
          encoding: "utf8",
          maxBuffer: 64 << 20,
          stdio: ["ignore", "pipe", "pipe"],
        }),
      );
    } catch (error) {
      const stderr = String(
        /** @type {{ stderr?: unknown }} */ (error).stderr ?? "",
      );
      if (attempt === API_ATTEMPTS || !/HTTP 5\d\d/.test(stderr)) throw error;
      Atomics.wait(
        new Int32Array(new SharedArrayBuffer(4)),
        0,
        0,
        API_BACKOFF_MS * attempt,
      );
    }
  }
}

export const EXIT_VALIDATED = 0;
export const EXIT_NOT_VALIDATED = 1;
export const EXIT_ERROR = 2;

/**
 * @param {string[]} argv
 * @param {Api} [api]
 * @returns {number}
 */
export function main(argv, api = ghApi) {
  let parsed;
  try {
    parsed = parseArgs({
      args: argv,
      allowPositionals: true,
      options: {
        repo: { type: "string" },
        workflow: { type: "string" },
      },
    });
  } catch (error) {
    console.error(String(error instanceof Error ? error.message : error));
    return EXIT_ERROR;
  }
  const { repo, workflow } = parsed.values;
  const shas = parsed.positionals;
  if (!repo || !workflow || shas.length === 0) {
    console.error(
      "usage: validated-run.mjs --repo <owner/name> --workflow <file> <sha>...",
    );
    return EXIT_ERROR;
  }
  let found;
  try {
    found = findValidatedRun({
      repo,
      workflow,
      shas,
      api,
      log: (line) => console.log(line),
    });
  } catch (error) {
    const stderr = /** @type {{ stderr?: unknown }} */ (error).stderr;
    console.error(
      `${workflow}: GitHub API error: ${String(stderr || (error instanceof Error ? error.message : error)).trim()}`,
    );
    return EXIT_ERROR;
  }
  if (found === null) {
    console.log(
      `${workflow}: no run outside pull requests passed every job at ${shas.join(" ")}`,
    );
    return EXIT_NOT_VALIDATED;
  }
  console.log(
    `${workflow} passed every job (${found.jobs.length}) at ${found.sha} in run ${found.run.id}`,
  );
  return EXIT_VALIDATED;
}

const isMain =
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(process.argv[1]).href;

if (isMain) {
  process.exitCode = main(process.argv.slice(2));
}
