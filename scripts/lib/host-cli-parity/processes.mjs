import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { harnessTiming } from "../test-report.mjs";
import { root } from "./fixtures.mjs";

/** @typedef {ReturnType<typeof parityChecks>} ParityChecks */

/** Runs cases that each emit a timed `ok`, `FAIL` or `skip` line for `test-report.mjs`. */
export function parityChecks() {
  /** @type {Map<string, "ok" | "FAIL" | "skip">} */
  const outcomes = new Map();
  return {
    /** @returns {string[]} */
    get failed() {
      return [...outcomes.keys()].filter(
        (name) => outcomes.get(name) === "FAIL",
      );
    },

    /**
     * @param {string} name
     * @param {() => Promise<unknown>} fn
     * @param {string[]} [needs] The cases whose output this one reads.
     */
    async run(name, fn, needs = []) {
      const unknown = needs.find((need) => !outcomes.has(need));
      if (unknown !== undefined)
        throw new Error(`${name} needs ${unknown}, which has not run`);
      const missing = needs.find((need) => outcomes.get(need) !== "ok");
      const started = performance.now();
      /** @param {"ok" | "FAIL" | "skip"} outcome @param {string} [reason] */
      const end = (outcome, reason) => {
        outcomes.set(name, outcome);
        process.stdout.write(
          `${outcome} ${name}${reason === undefined ? "" : `: ${reason}`}${harnessTiming(performance.now() - started)}\n`,
        );
      };
      if (missing !== undefined) {
        end("skip", `needs ${missing}`);
        return;
      }
      try {
        await fn();
        end("ok");
      } catch (error) {
        end("FAIL", String(error?.message ?? error).split("\n")[0]);
        process.stderr.write(`${error?.stack ?? error}\n`);
      }
    },
  };
}

/** @returns {Promise<void>} */
export function run(command, args, environment = {}) {
  return new Promise((resolveRun, reject) => {
    const child = spawn(command, args, {
      cwd: root,
      env: { ...process.env, ...environment },
      stdio: ["ignore", "ignore", "inherit"],
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) resolveRun();
      else reject(new Error(`${command} exited ${code}`));
    });
  });
}

export async function packagedWasm() {
  const directory = join(root, "packages", "js", "alpha2", "wasm");
  if (!existsSync(join(directory, "alpha2_wasm_bg.wasm"))) {
    throw new Error("the packaged wasm is missing; run `npm run build` first");
  }
  const binding = await import(
    pathToFileURL(join(directory, "alpha2_wasm.js")).href
  );
  binding.initSync({
    module: await readFile(join(directory, "alpha2_wasm_bg.wasm")),
  });
  return binding;
}

export function runJson(command, args, environment = {}) {
  return new Promise((resolveRun, reject) => {
    const child = spawn(command, args, {
      cwd: root,
      env: { ...process.env, ...environment },
      stdio: ["ignore", "pipe", "inherit"],
    });
    let stdout = "";
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code !== 0) reject(new Error(`${command} exited ${code}`));
      else resolveRun(JSON.parse(stdout));
    });
  });
}
