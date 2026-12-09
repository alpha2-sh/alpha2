import { spawn } from "node:child_process";

import { hostCommand } from "../host-command.mjs";
import { encodeFrame, frameReader } from "../host-frames.mjs";

/**
 * @typedef {object} ServeAnswer
 * @property {any} answer The request's final `{ ok, result | error }` frame.
 * @property {any[]} progress The request's progress frames.
 * @property {string} stderr What the host wrote to stderr while the request ran.
 * @property {number} ms
 */

/**
 * @typedef {object} ServeExit
 * @property {number | null} code
 * @property {NodeJS.Signals | null} signal
 * @property {string} stderr What the host wrote to stderr after its last answer.
 * @property {string} allStderr
 */

/**
 * One `alpha2-host serve` process that answers requests one at a time. A request that does not
 * finish within `timeoutMs` kills the host; later requests then fail at once.
 *
 * @param {string} host
 * @param {{ env?: NodeJS.ProcessEnv, timeoutMs: number }} options
 */
export function openServeClient(host, { env = {}, timeoutMs }) {
  const [command, args] = hostCommand(host, ["serve"]);
  const child = spawn(command, args, {
    env: { ...process.env, ...env },
    stdio: ["pipe", "pipe", "pipe"],
  });
  let stderr = "";
  let answeredAt = 0;
  let ready = false;
  let nextId = 1;
  /** @type {{ requestId: string, progress: any[], settle: (answer: any) => void } | null} */
  let pending = null;
  /** @type {string | null} */
  let ended = null;
  /** @type {Promise<{ code: number | null, signal: NodeJS.Signals | null }>} */
  const exited = new Promise((resolve) => {
    child.on("close", (code, signal) => {
      ended = `exited ${code ?? signal}`;
      resolve({ code, signal });
      pending?.settle(null);
    });
  });
  child.on("error", (error) => {
    ended = `could not start: ${error.message}`;
    pending?.settle(null);
  });
  child.stdin.on("error", () => {});
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const reader = frameReader((header) => {
    if (header.type === "state" && header.state === "ready") ready = true;
    if (pending === null || header.requestId !== pending.requestId) return;
    if (header.type === "progress") pending.progress.push(header);
    else if ("ok" in header) pending.settle(header);
  });
  child.stdout.on("data", (chunk) => reader.push(chunk));

  return {
    host,
    get stderr() {
      return stderr;
    },
    /**
     * Sends `body` with a fresh `requestId` and waits for its answer. Stderr written before the
     * answer is the request's; stdout and stderr are separate pipes, so the answer is held until
     * the event loop has delivered what both pipes held.
     *
     * @param {Record<string, any>} body
     * @returns {Promise<ServeAnswer>}
     */
    async request(body) {
      if (pending !== null) throw new Error("serve requests run one at a time");
      const operation = body.operation;
      if (ended !== null) {
        throw new Error(
          `the ${operation} request was not sent: the serve process ${ended}: ${stderr.slice(-1000)}`,
        );
      }
      const requestId = `${body.requestId ?? operation}-${nextId++}`;
      const from = stderr.length;
      const started = performance.now();
      /** @type {ReturnType<typeof setTimeout> | undefined} */
      let timer;
      const progress = [];
      const answer = await new Promise((resolve) => {
        pending = { requestId, progress, settle: resolve };
        timer = setTimeout(() => {
          ended = `was killed after ${timeoutMs / 1000} s`;
          child.kill("SIGKILL");
          resolve(undefined);
        }, timeoutMs);
        child.stdin.write(encodeFrame({ ...body, requestId }));
      });
      clearTimeout(timer);
      pending = null;
      await drained();
      answeredAt = stderr.length;
      const ms = performance.now() - started;
      const window = stderr.slice(from);
      if (answer === undefined) {
        throw new Error(
          `the ${operation} request to ${host} did not finish within ${timeoutMs / 1000} s and was killed: ${window.slice(-1000)}`,
        );
      }
      if (answer === null) {
        throw new Error(
          `the serve process ${ended} before it answered the ${operation} request: ${window.slice(-1000)}`,
        );
      }
      if (!ready) {
        throw new Error(
          `the serve process answered the ${operation} request before its ready state`,
        );
      }
      return { answer, progress, stderr: window, ms };
    },
    /**
     * Ends stdin and waits for the host to exit, killing it after `timeoutMs`.
     *
     * @returns {Promise<ServeExit>}
     */
    async close() {
      child.stdin.end();
      const timer = setTimeout(() => child.kill("SIGKILL"), timeoutMs);
      const { code, signal } = await exited;
      clearTimeout(timer);
      return {
        code,
        signal,
        stderr: stderr.slice(answeredAt),
        allStderr: stderr,
      };
    },
  };
}

function drained() {
  return new Promise((resolve) => setImmediate(() => setImmediate(resolve)));
}
