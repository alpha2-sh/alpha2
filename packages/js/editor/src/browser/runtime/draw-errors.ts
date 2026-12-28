import { wasmTrapCode } from "alpha2/worker-error";

/**
 * What a failed preview draw says:
 *
 * - `composition`: the project cannot draw its output yet.
 * - `gpu`: the GPU was lost, hung on its work or refused it.
 * - `engine`: the wasm module trapped and cannot be used again.
 * - `worker`: the worker failed where the page's renderer may not.
 * - `source`: something the frame draws failed, and would on every renderer.
 */
export type DrawErrorClass =
  "composition" | "gpu" | "engine" | "worker" | "source";

const ENGINE_CODES: ReadonlySet<unknown> = new Set([
  "WASM_TRAP",
  "WASM_TRAPPED",
  "WASM_COMPILE_ERROR",
  "WASM_LINK_ERROR",
]);

/** `worker` says that a preview worker threw `error`; `deviceLost` what the renderer says of its GPU. */
export function classifyDrawError(
  error: unknown,
  {
    worker,
    deviceLost = false,
  }: { readonly worker: boolean; readonly deviceLost?: boolean },
): DrawErrorClass {
  const { code, fatal } = (
    typeof error === "object" && error !== null ? error : {}
  ) as { readonly code?: unknown; readonly fatal?: unknown };
  if (wasmTrapCode(error) !== undefined || ENGINE_CODES.has(code))
    return "engine";
  if (deviceLost || (typeof code === "string" && code.startsWith("GPU_")))
    return "gpu";
  if (code === "INCOMPLETE_COMPOSITION") return "composition";
  if (
    worker &&
    (fatal === true ||
      typeof code !== "string" ||
      code === "worker_error" ||
      code === "unsupported_codec")
  )
    return "worker";
  return "source";
}

/** Whether `error` says the GPU was lost or hung on its work. */
export function isGpuLoss(error: unknown): boolean {
  const code = (error as { readonly code?: unknown } | null | undefined)?.code;
  return code === "GPU_DEVICE_LOST" || code === "GPU_DEVICE_HUNG";
}
