import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { harnessTiming } from "../test-report.mjs";
import { root } from "./fixtures.mjs";

/**
 * Runs one parity subcheck and emits a timed `ok` or `FAIL` line for `test-report.mjs`.
 *
 * @template T
 * @param {string} name
 * @param {() => Promise<T>} fn
 * @returns {Promise<T>}
 */
export async function runSubcheck(name, fn) {
  const started = performance.now();
  try {
    const value = await fn();
    process.stdout.write(
      `ok ${name}${harnessTiming(performance.now() - started)}\n`,
    );
    return value;
  } catch (error) {
    const reason = String(error?.message ?? error).split("\n")[0];
    process.stdout.write(
      `FAIL ${name}: ${reason}${harnessTiming(performance.now() - started)}\n`,
    );
    throw error;
  }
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
