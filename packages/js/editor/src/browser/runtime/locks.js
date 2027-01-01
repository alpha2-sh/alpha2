// Web Locks marking OPFS entries in use: users hold the lock shared, removers take it exclusively
// only if unheld. Closed pages and ended workers release their locks; without Web Locks nothing is
// held.

const locks = () => globalThis.navigator?.locks ?? null;

/**
 * Holds the shared lock `name` until `release()`. Resolves once held; without Web Locks, or if
 * refused, at once and holding nothing. `release()` settles when the lock is let go.
 * @param {string} name
 * @returns {Promise<{ release(): Promise<void> }>}
 */
export async function holdShared(name) {
  const manager = locks();
  if (!manager) return { release: async () => {} };
  let letGo;
  const done = new Promise((resolve) => (letGo = resolve));
  let held;
  const acquired = new Promise((resolve) => (held = resolve));
  const request = manager
    .request(name, { mode: "shared" }, () => {
      held();
      return done;
    })
    .catch(() => held());
  await acquired;
  let released = null;
  return {
    release() {
      if (!released) {
        letGo();
        released = request;
      }
      return released;
    },
  };
}

/**
 * Runs `remove` holding the lock `name` exclusively, only if no page holds it, and resolves to
 * whether it ran. Without Web Locks, or if refused, it runs.
 * @param {string} name
 * @param {() => Promise<void>} remove
 * @returns {Promise<boolean>}
 */
export async function whenUnheld(name, remove) {
  const manager = locks();
  if (!manager) {
    await remove();
    return true;
  }
  let answered = false;
  try {
    return await manager.request(
      name,
      { mode: "exclusive", ifAvailable: true },
      async (lock) => {
        answered = true;
        if (!lock) return false;
        await remove();
        return true;
      },
    );
  } catch (error) {
    if (answered) throw error;
    await remove();
    return true;
  }
}

/**
 * Runs `body` holding lock `name` exclusively, waiting for any holder, and resolves to its result.
 * `body` is told whether it holds the lock; without Web Locks, or if refused, it runs at once
 * holding nothing. Rejects with `signal.reason` if `signal` aborts while waiting.
 * @template T
 * @param {string} name
 * @param {{ signal?: AbortSignal }} options
 * @param {(held: boolean) => Promise<T>} body
 * @returns {Promise<T>}
 */
export async function withExclusive(name, { signal } = {}, body) {
  signal?.throwIfAborted();
  const manager = locks();
  if (!manager) return body(false);
  let started = false;
  try {
    return await manager.request(
      name,
      signal ? { mode: "exclusive", signal } : { mode: "exclusive" },
      () => {
        started = true;
        return body(true);
      },
    );
  } catch (error) {
    if (started) throw error;
    signal?.throwIfAborted();
    return body(false);
  }
}

/**
 * @param {string} name
 * @returns {Promise<boolean>}
 */
export function holdLife(name) {
  const manager = locks();
  if (!manager) return Promise.resolve(false);
  return new Promise((resolve) => {
    manager
      .request(name, () => {
        resolve(true);
        return new Promise(() => {});
      })
      .catch(() => resolve(false));
  });
}

/**
 * @param {string} name
 * @param {AbortSignal} signal
 * @returns {Promise<void>}
 */
export function whenGone(name, signal) {
  return new Promise((resolve) => {
    locks()
      ?.request(name, { signal }, () => resolve())
      .catch(() => {});
  });
}
