import { raceAbort } from "./abort.js";
import { coded } from "./coded-error.js";
import type { Extractor, Processor } from "./extractor.js";
import type { LoadedPlugin } from "./plugins.js";

export function isLoadedPlugin(
  target: Extractor | Processor | LoadedPlugin,
): target is LoadedPlugin {
  return "manifestSha256" in target;
}

function codeOf(cause: unknown): unknown {
  return cause instanceof Error
    ? (cause as { readonly code?: unknown }).code
    : undefined;
}

export async function step<T>(
  what: "extractor" | "processor",
  call: () => T | Promise<T>,
): Promise<T> {
  try {
    return await call();
  } catch (cause) {
    if (typeof codeOf(cause) === "string") throw cause;
    const message = cause instanceof Error ? cause.message : String(cause);
    throw coded("EXTRACTOR_FAILED", `the ${what} failed: ${message}`, cause);
  }
}

export async function beginStep<C>(
  what: "extractor" | "processor",
  run: {
    begin?(
      context: C,
      options: { readonly signal?: AbortSignal },
    ): void | Promise<void>;
  },
  context: C,
  signal: AbortSignal | undefined,
): Promise<void> {
  const options = signal === undefined ? {} : { signal };
  await raceAbort(
    step(what, () => run.begin?.(context, options)),
    signal,
  );
}

/** Runs `run`; whatever it fails with once `signal` has aborted becomes `ABORTED`. */
export async function endingAborted<T>(
  signal: AbortSignal | undefined,
  message: string,
  run: () => Promise<T>,
): Promise<T> {
  try {
    return await run();
  } catch (cause) {
    if (signal?.aborted !== true || codeOf(cause) === "ABORTED") throw cause;
    throw coded("ABORTED", message, cause);
  }
}
