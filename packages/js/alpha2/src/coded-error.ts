import type { KnownErrorCode } from "./export-failure.js";

/** An error with one of the codes every surface knows, `cause` being what led to it. */
export function coded(
  code: KnownErrorCode,
  message: string,
  cause?: unknown,
): Error & { readonly code: KnownErrorCode } {
  return Object.assign(new Error(message, { cause }), { code });
}
