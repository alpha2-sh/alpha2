import { execFileSync } from "node:child_process";
import { appendFileSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

/**
 * @typedef {{
 *   isDraft: boolean,
 *   assets: string[],
 *   commit: string | null,
 *   checksums: string | null,
 * }} Release
 * @typedef {{ commit: string, checksums: string, names: string[] }} Local
 * @typedef {(args: string[]) => string} Gh
 */

export const COMMIT_FILE = "commit.txt";
export const CHECKSUMS_FILE = "checksums.sha256";

const VERIFY_ATTEMPTS = 3;
const VERIFY_RETRY_MS = 10_000;

/**
 * Names of every asset a complete release of this build holds: the two marker files and each
 * file `checksums.sha256` lists.
 *
 * @param {string} checksums
 * @returns {string[]}
 */
export function expectedNames(checksums) {
  const listed = checksums
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "")
    .map((line) => {
      const match = line.match(/^[0-9a-f]{64} [ *](.+)$/);
      if (!match) throw new Error(`${CHECKSUMS_FILE}: unexpected line ${line}`);
      return match[1];
    });
  return [COMMIT_FILE, CHECKSUMS_FILE, ...listed];
}

/**
 * Decides whether this build uploads to the release of `tag`. Throws, with the remedy, when the
 * release belongs to another build or was not made by this workflow.
 *
 * @param {string} tag
 * @param {Release | null} release
 * @param {Local} local
 * @returns {{ publish: boolean, reason: string }}
 */
export function decide(tag, release, local) {
  if (release === null) {
    return { publish: true, reason: `release ${tag} does not exist` };
  }
  if (release.assets.length === 0) {
    return { publish: true, reason: `release ${tag} has no assets` };
  }
  const remedy = release.isDraft
    ? `release ${tag} is a draft: delete the draft (gh release delete ${tag}, which keeps the tag) and re-run`
    : `re-run the failed jobs of the first run, or bump the version`;
  if (release.commit === null) {
    throw new Error(
      `release ${tag} has assets but no ${COMMIT_FILE}, so this workflow did not make it: ${remedy}`,
    );
  }
  for (const [name, theirs, ours] of [
    [COMMIT_FILE, release.commit, local.commit],
    [CHECKSUMS_FILE, release.checksums, local.checksums],
  ]) {
    if (theirs !== null && theirs !== ours) {
      throw new Error(
        `release ${tag} has another ${name} than this run: ${remedy}`,
      );
    }
  }
  if (release.isDraft) {
    return {
      publish: true,
      reason: `release ${tag} is a draft of this build; resuming`,
    };
  }
  const missing = missingNames(release, local);
  if (release.checksums === null || missing.length > 0) {
    return {
      publish: true,
      reason: `release ${tag} is a partial upload of this build; resuming`,
    };
  }
  return {
    publish: false,
    reason: `release ${tag} is published from this build; skipped`,
  };
}

/**
 * Lists every way the release of `tag` falls short of a public release of this build holding
 * every expected asset. An empty list means the release is complete.
 *
 * @param {string} tag
 * @param {Release | null} release
 * @param {Local} local
 * @returns {string[]}
 */
export function verify(tag, release, local) {
  if (release === null) return [`release ${tag} not found`];
  const problems = [];
  if (release.isDraft) problems.push(`release ${tag} is a draft`);
  for (const [name, theirs, ours] of [
    [COMMIT_FILE, release.commit, local.commit],
    [CHECKSUMS_FILE, release.checksums, local.checksums],
  ]) {
    if (theirs === null) {
      problems.push(`release ${tag} has no ${name}`);
    } else if (theirs !== ours) {
      problems.push(`release ${tag} has another ${name} than this run`);
    }
  }
  for (const name of missingNames(release, local)) {
    if (name === COMMIT_FILE || name === CHECKSUMS_FILE) continue;
    problems.push(`release ${tag} lacks ${name}`);
  }
  return problems;
}

/**
 * @param {Release} release
 * @param {Local} local
 */
function missingNames(release, local) {
  const present = new Set(release.assets);
  return local.names.filter((name) => !present.has(name));
}

/** @param {string[]} args */
function runGh(args) {
  return execFileSync("gh", args, {
    encoding: "utf8",
    maxBuffer: 64 << 20,
    stdio: ["ignore", "pipe", "pipe"],
  });
}

/**
 * Reads the release of `tag` through `gh`, or `null` when it does not exist.
 *
 * @param {{ tag: string, repo?: string, gh?: Gh }} options
 * @returns {Release | null}
 */
export function readRelease({ tag, repo, gh = runGh }) {
  const repoArgs = repo ? ["--repo", repo] : [];
  let view;
  try {
    view = JSON.parse(
      gh(["release", "view", tag, ...repoArgs, "--json", "isDraft,assets"]),
    );
  } catch (error) {
    const stderr = String(
      /** @type {{ stderr?: unknown }} */ (error).stderr ?? "",
    );
    if (/release not found/.test(stderr)) return null;
    throw error;
  }
  /** @type {string[]} */
  const assets = view.assets.map((/** @type {{ name: string }} */ asset) =>
    String(asset.name),
  );
  const dir = mkdtempSync(join(tmpdir(), "release-identity-"));
  try {
    /** @param {string} name */
    const download = (name) => {
      if (!assets.includes(name)) return null;
      gh([
        "release",
        "download",
        tag,
        ...repoArgs,
        "--pattern",
        name,
        "--dir",
        dir,
      ]);
      return readFileSync(join(dir, name), "utf8");
    };
    return {
      isDraft: Boolean(view.isDraft),
      assets,
      commit: download(COMMIT_FILE),
      checksums: download(CHECKSUMS_FILE),
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/**
 * @param {string} dir
 * @returns {Local}
 */
export function readLocal(dir) {
  const commit = readFileSync(join(dir, COMMIT_FILE), "utf8");
  const checksums = readFileSync(join(dir, CHECKSUMS_FILE), "utf8");
  return { commit, checksums, names: expectedNames(checksums) };
}

/** @param {unknown} error */
function describeError(error) {
  const stderr = String(
    /** @type {{ stderr?: unknown }} */ (error)?.stderr ?? "",
  ).trim();
  if (stderr !== "") return stderr;
  return error instanceof Error ? error.message : String(error);
}

/** @param {number} ms */
function sleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

/**
 * @param {string[]} argv
 * @param {{
 *   gh?: Gh,
 *   env?: NodeJS.ProcessEnv,
 *   out?: (line: string) => void,
 *   err?: (line: string) => void,
 *   wait?: (ms: number) => void,
 * }} [io]
 * @returns {number}
 */
export function main(argv, io = {}) {
  const {
    gh = runGh,
    env = process.env,
    out = (line) => console.log(line),
    err = (line) => console.error(line),
    wait = sleep,
  } = io;
  const usage =
    "usage: release-identity.mjs decide|verify --tag <tag> --dir <dir> [--repo <owner/name>]";
  let parsed;
  try {
    parsed = parseArgs({
      args: argv,
      allowPositionals: true,
      options: {
        tag: { type: "string" },
        dir: { type: "string" },
        repo: { type: "string" },
      },
    });
  } catch (error) {
    err(`${error instanceof Error ? error.message : error}\n${usage}`);
    return 2;
  }
  const [mode, ...extra] = parsed.positionals;
  const { tag, dir } = parsed.values;
  const repo = parsed.values.repo ?? (env.GITHUB_REPOSITORY || undefined);
  if (
    (mode !== "decide" && mode !== "verify") ||
    extra.length > 0 ||
    !tag ||
    !dir
  ) {
    err(usage);
    return 2;
  }
  const annotate = env.GITHUB_ACTIONS ? "::error::" : "";
  const local = readLocal(dir);

  if (mode === "decide") {
    let result;
    try {
      result = decide(tag, readRelease({ tag, repo, gh }), local);
    } catch (error) {
      err(`${annotate}${describeError(error)}`);
      return 1;
    }
    out(result.reason);
    out(`publish=${result.publish}`);
    if (env.GITHUB_OUTPUT) {
      appendFileSync(env.GITHUB_OUTPUT, `publish=${result.publish}\n`);
    }
    return 0;
  }

  /** @type {string[]} */
  let problems = [];
  for (let attempt = 1; attempt <= VERIFY_ATTEMPTS; attempt += 1) {
    if (attempt > 1) wait(VERIFY_RETRY_MS);
    try {
      problems = verify(tag, readRelease({ tag, repo, gh }), local);
    } catch (error) {
      problems = [describeError(error)];
    }
    if (problems.length === 0) {
      out(
        `release ${tag} is public and holds all ${local.names.length} assets of this build`,
      );
      return 0;
    }
  }
  for (const problem of problems) err(`${annotate}${problem}`);
  return 1;
}

const isMain =
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(process.argv[1]).href;

if (isMain) {
  process.exitCode = main(process.argv.slice(2));
}
