/**
 * Recovery decisions for a browser render host after a GPU loss.
 *
 * Browsers withdraw GPU access from a page after repeated GPU process resets: after the second,
 * Chrome withholds WebGPU and page-canvas WebGL2 (`OffscreenCanvas` WebGL2 stays), and after the
 * third nothing GPU-backed works. A loss caused by the page's own work recurs on the GPU. So the
 * GPU is retried only for a first external loss; otherwise recovery moves to the CPU renderer on a
 * fresh surface. Each rung is tried once per loss.
 */

/** GPU loss details, read before the lost renderer is freed. */
export interface GpuLossReport {
  /**
   * A recent submission was seen running for at least half the GPU watchdog, or submissions
   * completed together were and ran more than twice their predicted time, so the loss was most
   * likely caused by this work and would recur. The other fields describe that submission, else the
   * longest.
   */
  readonly hung: boolean;
  /** Export frame index of the submission, the first one's for several, when known. */
  readonly frameIndex: number | null;
  /** Timeline time of that frame, when known. */
  readonly timeTicks: bigint | null;
  /**
   * GPU time of the submission, or of all `submissions` together; an upper bound unless
   * `measured`.
   */
  readonly gpuMs: number | null;
  /** Whether `gpuMs` was measured: its start and its end were each seen as they happened. */
  readonly measured: boolean;
  /** Submissions whose completions were seen together, so only their total is known. */
  readonly submissions: number | null;
  /**
   * When the device was lost, in milliseconds since the epoch, or `null` when nobody saw it. Hosts
   * that lose the GPU to one reset report nearly the same time.
   */
  readonly lostAt: number | null;
  /** One-line message for the user. */
  readonly message: string;
}

/** Renderer and surface to use after a loss. */
export interface RecoveryStep {
  /** `gpu` uses WebGPU, else WebGL2, as the browser now offers. */
  readonly renderer: "gpu" | "cpu";
  /**
   * `"same"` reuses the lost renderer's canvas, possible only for a WebGPU canvas while an adapter
   * is still offered. `"fresh"` needs a new canvas, since a canvas keeps its first context kind.
   */
  readonly surface: "same" | "fresh";
  /** Diagnostic reason. */
  readonly reason: string;
}

/** State of the lost renderer's surface after the loss. */
export interface SurfaceProbe {
  /** Context kind the surface is bound to; `"none"` when no renderer held it. */
  readonly kind: "webgpu" | "webgl2" | "cpu" | "none";
  /** Whether `navigator.gpu.requestAdapter()` now returns an adapter in the host's context. */
  readonly webgpuAdapter: boolean;
}

/** See {@link pageGpuLosses}. */
export interface PageGpuLosses {
  /** Losses counted in this JavaScript realm so far. */
  count(): number;
  /**
   * Counts a loss at `lostAt` ({@link GpuLossReport.lostAt}), now when absent or `null`. A loss
   * within a second of a counted one is the same reset and is not counted again.
   */
  add(lostAt?: number | null): void;
}

const LOSS_TIMES = Symbol.for("alpha2.pageGpuLossTimes");
const ONE_RESET_MS = 1000;

/**
 * GPU losses in this JavaScript realm, stored on `globalThis` so duplicate copies of the package
 * share it. {@link GpuRecoveryLadder.onLoss} counts its own losses; code that handles a loss
 * outside a ladder should call `add(report.lostAt)` and pass `count()` as the retry policy's
 * `pageGpuLosses`.
 * Losses in other tabs or realms are not counted.
 */
export const pageGpuLosses: PageGpuLosses = Object.freeze({
  count(): number {
    const holder = globalThis as { [LOSS_TIMES]?: readonly number[] };
    return holder[LOSS_TIMES]?.length ?? 0;
  },
  add(lostAt?: number | null): void {
    const holder = globalThis as { [LOSS_TIMES]?: readonly number[] };
    const counted = holder[LOSS_TIMES] ?? [];
    const time = lostAt ?? Date.now();
    if (counted.some((other) => Math.abs(other - time) < ONE_RESET_MS)) return;
    holder[LOSS_TIMES] = [...counted, time];
  },
});

type EmptiedListener = (since: number) => void;
const emptiedListeners = new Set<{ readonly listener: EmptiedListener }>();
let emptiedWatch: HTMLCanvasElement | undefined;

/**
 * Calls `listener` each time the browser has dropped what the page's canvases show and gives them
 * back to draw on, as it does when its GPU process restarts. Until its host draws again, a canvas
 * may be blank, also one a CPU renderer drew. A GPU renderer that was made again after a loss at
 * `since` (milliseconds since the epoch) or later has drawn on a live canvas and need not draw again.
 * Returns what ends the calls. Without a `document`, as in a worker, nothing is reported.
 */
export function onCanvasesEmptied(
  listener: (since: number) => void,
): () => void {
  const entry = { listener };
  emptiedListeners.add(entry);
  emptiedWatch ??= watchCanvases();
  return () => {
    emptiedListeners.delete(entry);
    if (emptiedListeners.size === 0) emptiedWatch = undefined;
  };
}

// HTML: a "bitmaprenderer" canvas goes blank without an event, and a 2D one reports the loss.
function watchCanvases(): HTMLCanvasElement | undefined {
  const canvas = globalThis.document?.createElement?.("canvas");
  const context = canvas?.getContext?.("2d");
  if (!canvas || !context) return undefined;
  canvas.width = 1;
  canvas.height = 1;
  // Chrome reports the loss only to a context that was drawn on.
  const draw = (): void => context.fillRect(0, 0, 1, 1);
  draw();
  let since = 0;
  canvas.addEventListener("contextlost", () => {
    since = Date.now() - ONE_RESET_MS;
  });
  canvas.addEventListener("contextrestored", () => {
    if (canvas !== emptiedWatch) return;
    draw();
    for (const { listener } of [...emptiedListeners]) listener(since);
  });
  return canvas;
}

const RESTORE_WAIT_MS = 2000;

/**
 * Resolves once the 2D context of `canvas` can be drawn on: at once, or when the browser restores
 * a lost one, at most two seconds later. What is drawn on a lost context is dropped without an
 * error, and a canvas made while the GPU process restarts begins lost. `canvas` must hold a 2D
 * context.
 */
export async function restored2dCanvas(
  canvas: HTMLCanvasElement | OffscreenCanvas,
): Promise<void> {
  const context = canvas.getContext("2d");
  if (context?.isContextLost?.() !== true) return;
  await new Promise<void>((resolve) => {
    const restored = (): void => {
      clearTimeout(timer);
      canvas.removeEventListener("contextrestored", restored);
      resolve();
    };
    const timer = setTimeout(restored, RESTORE_WAIT_MS);
    canvas.addEventListener("contextrestored", restored);
  });
}

/** Recovery rungs in order; recovery never moves back up. */
const RUNGS: readonly RecoveryStep["renderer"][] = ["gpu", "gpu", "cpu"];
const RUNG_SURFACES: readonly RecoveryStep["surface"][] = [
  "same",
  "fresh",
  "fresh",
];

/**
 * Decides recovery after each GPU loss of one host. Once it moves to the CPU it stays there, as
 * reported by {@link GpuRecoveryLadder.renderer}.
 */
export class GpuRecoveryLadder {
  readonly #maxGpuLosses: number;
  readonly #losses: PageGpuLosses;
  /** Indices into `RUNGS` tried since the last loss. */
  #tried = new Set<number>();
  #lastLossTicks: bigint | null = null;
  #renderer: "gpu" | "cpu" = "gpu";

  /**
   * @param options.maxGpuLosses Page losses after which the GPU is not tried again. Default 2,
   *   since the browser withdraws GPU access at the next reset.
   * @param options.losses Loss counter to use. Default {@link pageGpuLosses}.
   * @throws RangeError When `maxGpuLosses` is not a positive integer.
   */
  constructor(
    options: {
      readonly maxGpuLosses?: number;
      readonly losses?: PageGpuLosses;
    } = {},
  ) {
    const max = options.maxGpuLosses ?? 2;
    if (!Number.isSafeInteger(max) || max < 1)
      throw new RangeError("maxGpuLosses must be a positive integer");
    this.#maxGpuLosses = max;
    this.#losses = options.losses ?? pageGpuLosses;
  }

  /** Current renderer; `"cpu"` is permanent once reached. */
  get renderer(): "gpu" | "cpu" {
    return this.#renderer;
  }

  /**
   * Counts the loss and decides the first step. Moves to the CPU when the loss was `hung`, recurred
   * at the previous loss's time, or the page reached `maxGpuLosses`. Otherwise retries the GPU, on
   * the same surface when it is WebGPU-bound and an adapter is still offered.
   */
  onLoss(report: GpuLossReport, surface: SurfaceProbe): RecoveryStep {
    this.#losses.add(report.lostAt);
    this.#tried = new Set();
    const recurred =
      report.timeTicks !== null && report.timeTicks === this.#lastLossTicks;
    this.#lastLossTicks = report.timeTicks;
    if (this.#renderer === "cpu")
      return this.#take(2, "recovery already moved to the CPU renderer");
    if (report.hung)
      return this.#take(
        2,
        `the GPU was lost after ${ranFor(report)}; the same work on the GPU would stop it again`,
      );
    if (recurred)
      return this.#take(2, "the GPU was lost again at the same frame");
    if (this.#losses.count() >= this.#maxGpuLosses)
      return this.#take(
        2,
        `the page has lost the GPU ${this.#losses.count()} times; the browser withdraws GPU access after another reset`,
      );
    if (surface.kind === "webgpu" && surface.webgpuAdapter)
      return this.#take(
        0,
        "a first GPU loss: the WebGPU canvas takes a new device",
      );
    return this.#take(
      1,
      surface.kind === "webgpu"
        ? "a first GPU loss, and the browser gives no WebGPU adapter now: a fresh canvas takes WebGL2"
        : "a first GPU loss: a fresh canvas takes the GPU",
    );
  }

  /**
   * Next step after `step` failed: GPU on the same surface, GPU on a fresh one, then CPU on a fresh
   * one, skipping rungs already tried for this loss. `"terminal"` after the CPU.
   */
  onRecoveryFailed(
    step: RecoveryStep,
    error: unknown,
  ): RecoveryStep | "terminal" {
    const failed = RUNGS.findIndex(
      (renderer, index) =>
        renderer === step.renderer && RUNG_SURFACES[index] === step.surface,
    );
    const message = error instanceof Error ? error.message : String(error);
    for (let next = failed + 1; next < RUNGS.length; next += 1) {
      if (this.#tried.has(next)) continue;
      return this.#take(
        next,
        `the ${step.renderer} renderer on the ${step.surface} surface failed (${message})`,
      );
    }
    return "terminal";
  }

  #take(index: number, reason: string): RecoveryStep {
    this.#tried.add(index);
    for (let below = 0; below < index; below += 1) this.#tried.add(below);
    const renderer = RUNGS[index];
    if (renderer === "cpu") this.#renderer = "cpu";
    return Object.freeze({ renderer, surface: RUNG_SURFACES[index], reason });
  }
}

/** The `rendererReason` of a CPU renderer made after a GPU loss, `reason` a step's or a failure's. */
export function cpuAfterLoss(reason: string): string {
  return `the GPU was lost: ${reason}`;
}

function ranFor(
  report: Pick<GpuLossReport, "gpuMs" | "measured" | "submissions">,
): string {
  const ms = report.gpuMs ?? "?";
  return report.submissions !== null && report.submissions > 1
    ? `${report.submissions} submissions completed together ${report.measured ? "in" : "within"} ${ms} ms`
    : `one submission ran ${report.measured ? "" : "up to "}${ms} ms`;
}

/**
 * Parses a wasm renderer's `lossReport` JSON, or returns a plain lost-device report with
 * `fallbackMessage` when there is none.
 */
export function lossReportFromJson(
  json: string | undefined,
  fallbackMessage = "the GPU device was lost",
): GpuLossReport {
  if (json === undefined)
    return {
      hung: false,
      frameIndex: null,
      timeTicks: null,
      gpuMs: null,
      measured: false,
      submissions: null,
      lostAt: null,
      message: fallbackMessage,
    };
  const value = JSON.parse(json) as {
    hung?: boolean;
    gpuMs?: number | null;
    measured?: boolean;
    submissions?: number | null;
    lostAt?: number | null;
    watchdogMs?: number;
    timeTicks?: string | null;
    frameIndex?: number | null;
  };
  const report = {
    hung: value.hung === true,
    frameIndex: typeof value.frameIndex === "number" ? value.frameIndex : null,
    timeTicks:
      typeof value.timeTicks === "string" ? BigInt(value.timeTicks) : null,
    gpuMs: typeof value.gpuMs === "number" ? value.gpuMs : null,
    measured: value.measured === true,
    submissions:
      typeof value.submissions === "number" ? value.submissions : null,
    lostAt: typeof value.lostAt === "number" ? value.lostAt : null,
  };
  return {
    ...report,
    message: report.hung
      ? `the GPU device hung: ${ranFor(report)} against a ${value.watchdogMs} ms watchdog`
      : fallbackMessage,
  };
}
