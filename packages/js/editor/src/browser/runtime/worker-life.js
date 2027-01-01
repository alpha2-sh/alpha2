import { ActiveStopwatch } from "alpha2/active-clock";
import { whenGone } from "./locks.js";

const WORKER_START_MS = 30_000;

/**
 * @param {{ onNoStart(): void, onGone(): void }} options
 */
export function watchWorker({ onNoStart, onGone }) {
  const lifeLock = crypto.randomUUID();
  const ended = new AbortController();
  const waited = new ActiveStopwatch();
  waited.onTick(() => {
    if (waited.elapsed() < WORKER_START_MS) return;
    waited.dispose();
    onNoStart();
  });
  return {
    lifeLock,
    /** @param {boolean} held */
    started(held) {
      waited.dispose();
      if (held) void whenGone(lifeLock, ended.signal).then(onGone);
    },
    end() {
      waited.dispose();
      ended.abort();
    },
  };
}
