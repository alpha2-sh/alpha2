import type { ConformReport } from "alpha2/assets";
import type { ExportFailure, ExportPhase } from "alpha2/export-failure";
import { failureForCode } from "alpha2/export-failure";

import {
  glibcHint,
  hostBlockedMessage,
  oomKillCount,
  windowsStatus,
} from "./host-start.js";
import {
  type ProtocolError,
  describeExit,
  loaderRefused,
  windowsPolicyBlocked,
} from "./protocol.js";

/** What a host error carries besides its code and message. */
export interface Alpha2HostErrorOptions extends ErrorOptions {
  /** The host's failure report; without one, the code classifies it (`alpha2/export-failure`). */
  readonly failure?: ExportFailure;
  /** Export step for a failure classified here. Default `prepare`. */
  readonly phase?: ExportPhase;
  /** The last part of the host's standard error, at most {@link STDERR_TAIL_BYTES}. */
  readonly stderr?: string;
  /** How the host process ended, when it ended before answering. */
  readonly exitCode?: number | null;
  readonly signal?: string | null;
  /** As {@link Alpha2HostError.keptPath}. */
  readonly keptPath?: string;
  /** As {@link Alpha2HostError.path}. */
  readonly path?: string;
  /** As {@link Alpha2HostError.problem}. */
  readonly problem?: string;
  /** As {@link Alpha2HostError.refusal}. */
  readonly refusal?: string;
  /** As {@link Alpha2HostError.details}. */
  readonly details?: Readonly<Record<string, unknown>>;
}

/** Bytes of the host's standard error an error keeps. */
export const STDERR_TAIL_BYTES = 16_384;

/**
 * Base of every error this client rejects with. `failure` classifies it for a retry policy
 * (`alpha2/export-retry`): the host's report when sent, otherwise derived from `code` the same way
 * the host would.
 */
export class Alpha2HostError extends Error {
  /** A machine-readable code, such as `HOST_NOT_FOUND`, `INVALID_INPUT` or `DECODE_STALLED`. */
  readonly code: string;
  readonly failure: ExportFailure;
  readonly stderr?: string;
  readonly exitCode?: number | null;
  readonly signal?: string | null;
  /**
   * For `OUTPUT_PUBLISH_FAILED`: where the finished render was kept beside the output, if it was.
   * The caller owns the file.
   */
  readonly keptPath?: string;
  /** Where a compose refusal lies in the spec, template or data, such as `data.title`. */
  readonly path?: string;
  /** What is wrong where a compose refusal lies. */
  readonly problem?: string;
  /** Why an edit operation refused, such as `unknown_data` (`alpha2/apply-edit` `EditRefusal`). */
  readonly refusal?: string;
  /**
   * What the host sent besides the code, as it sent it: for `PLUGIN_RESOURCE_INVALID`
   * `{ slot, reason }`, for `PLUGIN_TRAPPED` `{ exit }`, `{ signal }` or `{ wire }`.
   */
  readonly details?: Readonly<Record<string, unknown>>;

  constructor(code: string, message: string, options?: Alpha2HostErrorOptions) {
    super(message, options);
    this.name = "Alpha2HostError";
    this.code = code;
    this.failure =
      options?.failure ??
      failureForCode(code, {
        message,
        origin: "node",
        backend: "native",
        phase: options?.phase ?? "prepare",
        ...(options?.stderr === undefined ? {} : { stderr: options.stderr }),
        ...(options?.exitCode === undefined
          ? {}
          : { exitCode: options.exitCode }),
        ...(options?.signal === undefined ? {} : { signal: options.signal }),
      });
    if (options?.stderr !== undefined) this.stderr = options.stderr;
    if (options?.exitCode !== undefined) this.exitCode = options.exitCode;
    if (options?.signal !== undefined) this.signal = options.signal;
    if (options?.keptPath !== undefined) this.keptPath = options.keptPath;
    if (options?.path !== undefined) this.path = options.path;
    if (options?.problem !== undefined) this.problem = options.problem;
    if (options?.refusal !== undefined) this.refusal = options.refusal;
    if (options?.details !== undefined) this.details = options.details;
  }
}

/** An export refused before it rendered: the project's media is not ready. */
export class Alpha2ConformError extends Alpha2HostError {
  /** What each source would read and what blocks it. */
  readonly report: ConformReport;

  constructor(
    message: string,
    report: ConformReport,
    options?: Alpha2HostErrorOptions,
  ) {
    super("CONFORM_FAILED", message, options);
    this.name = "Alpha2ConformError";
    this.report = report;
  }
}

/** The host could not create its GPU device (`GPU_INIT_FAILED`); only with `renderer: "gpu"`. */
export class Alpha2GpuInitializationError extends Alpha2HostError {
  constructor(message: string, options?: Alpha2HostErrorOptions) {
    super("GPU_INIT_FAILED", message, options);
    this.name = "Alpha2GpuInitializationError";
  }
}

/** The project failed validation before a host started (`INVALID_INPUT`); `problems` lists why. */
export class Alpha2ProjectValidationError extends Alpha2HostError {
  readonly problems: readonly string[];

  constructor(problems: readonly string[]) {
    super("INVALID_INPUT", `invalid alpha2 project:\n${problems.join("\n")}`);
    this.name = "Alpha2ProjectValidationError";
    this.problems = problems;
  }
}

/** The request's `signal` aborted it (`ABORTED`). */
export class Alpha2AbortError extends Alpha2HostError {
  constructor(details?: Readonly<Record<string, unknown>>) {
    super(
      "ABORTED",
      "alpha2 export was aborted",
      details === undefined ? undefined : { details },
    );
    this.name = "Alpha2AbortError";
  }
}

/**
 * Attaches the hardware stall to the software retry's error, as `cause` and as
 * `failure.diagnostics.decodeStall` (which survives serialization). The retry's failure class is
 * kept so retry policies judge the last run.
 */
export function recordDecodeStall(
  retryError: unknown,
  stall: Alpha2HostError,
): unknown {
  if (!(retryError instanceof Alpha2HostError)) return retryError;
  if (retryError.cause === undefined)
    Object.defineProperty(retryError, "cause", {
      value: stall,
      writable: true,
      configurable: true,
    });
  (retryError as { failure: ExportFailure }).failure = {
    ...retryError.failure,
    diagnostics: {
      ...retryError.failure.diagnostics,
      decodeStall: {
        hostCode: stall.code,
        code: stall.failure.code,
        phase: stall.failure.phase,
        message: stall.message,
        ...(stall.stderr === undefined ? {} : { stderr: stall.stderr }),
      },
    },
  };
  return retryError;
}

/** Classifies a host that exited before answering. */
export function exitError(
  code: number | null,
  exitSignal: string | null,
  tail: string,
  oomKillsBefore: number | undefined,
  phase: ExportPhase,
  wasReady: boolean,
): Alpha2HostError {
  const ended = describeExit(code, exitSignal);
  const detail = tail.trim() || ended;
  const exit = { stderr: tail, exitCode: code, signal: exitSignal };
  if (code === GPU_INIT_FAILED_EXIT_CODE)
    return new Alpha2GpuInitializationError(detail, exit);
  // A policy refused the executable or a library; retrying would fail the same way.
  if (code !== null && windowsPolicyBlocked(code))
    return new Alpha2HostError(
      "HOST_BLOCKED",
      hostBlockedMessage(windowsStatus(code)),
      exit,
    );
  // The loader refused the executable (missing or mismatched FFmpeg); not retryable.
  if (!wasReady && loaderRefused(code, tail))
    return new Alpha2HostError(
      "HOST_LOAD_FAILED",
      `alpha2-host could not be loaded: ${detail}${glibcHint(tail)}`,
      exit,
    );
  if (
    exitSignal === "SIGKILL" &&
    oomKillsBefore !== undefined &&
    (oomKillCount() ?? oomKillsBefore) > oomKillsBefore
  ) {
    // An OOM kill in this cgroup while the host ran; a smaller `memory.scale` may help.
    const failure: ExportFailure = {
      code: "OUT_OF_MEMORY",
      message: `the kernel's out-of-memory killer ended alpha2-host (${ended})`,
      origin: "node",
      operation: "export",
      backend: "native",
      phase,
      resource: "cpu",
      ...exit,
    };
    return new Alpha2HostError(
      "HOST_OOM_KILLED",
      `the kernel's out-of-memory killer ended alpha2-host: ${detail}`,
      { failure, ...exit },
    );
  }
  // No known cause; a SIGKILL without an OOM count rise may be an external kill.
  const failure: ExportFailure = {
    code: "HOST_EXITED",
    message: `alpha2-host exited before responding (${ended})`,
    origin: "node",
    operation: "export",
    backend: "native",
    phase,
    resource: "unknown",
    ...exit,
  };
  return new Alpha2HostError(
    "HOST_EXITED",
    `alpha2-host exited before responding: ${detail}`,
    { failure, ...exit },
  );
}

const GPU_INIT_FAILED_EXIT_CODE = 70;

export function errorFromHost(
  error: ProtocolError,
  stderr: string,
  phase: ExportPhase,
): Alpha2HostError {
  const failure =
    error.failure === undefined
      ? undefined
      : ({
          ...error.failure,
          message: error.message,
          stderr,
        } as unknown as ExportFailure);
  if (error.code === "GPU_INIT_FAILED")
    return new Alpha2GpuInitializationError(error.message, {
      failure,
      stderr,
      phase,
    });
  if (error.code === "CONFORM_FAILED" && error.details !== undefined)
    return new Alpha2ConformError(
      error.message,
      error.details as ConformReport,
      { failure, stderr, phase },
    );
  const details = error.details as
    | {
        keptPath?: unknown;
        path?: unknown;
        problem?: unknown;
        refusal?: unknown;
      }
    | undefined;
  const keptPath = details?.keptPath;
  return new Alpha2HostError(error.code, error.message, {
    failure,
    stderr,
    phase,
    ...(error.code === "OUTPUT_PUBLISH_FAILED" && typeof keptPath === "string"
      ? { keptPath }
      : {}),
    ...(typeof details?.path === "string" && typeof details.problem === "string"
      ? { path: details.path, problem: details.problem }
      : {}),
    ...(typeof details?.refusal === "string"
      ? { refusal: details.refusal }
      : {}),
    ...(error.details !== null &&
    typeof error.details === "object" &&
    !Array.isArray(error.details)
      ? { details: error.details as Record<string, unknown> }
      : {}),
  });
}
