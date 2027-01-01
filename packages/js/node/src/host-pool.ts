import { AsyncLocalStorage } from "node:async_hooks";
import { type ChildProcess, spawn } from "node:child_process";
import { constants } from "node:fs";
import { access } from "node:fs/promises";
import { resolve } from "node:path";

import type { ExportPhase } from "alpha2/export-failure";

import {
  Alpha2AbortError,
  Alpha2HostError,
  STDERR_TAIL_BYTES,
  errorFromHost,
  exitError,
} from "./errors.js";
import type { ExtractProgress, StepAck } from "./extract.js";
import {
  hostProtocolMismatchMessage,
  hostStartTimeoutMessage,
  hostVersionMismatchMessage,
  oomKillCount,
  spawnRefusal,
} from "./host-start.js";
import {
  type Attachment,
  type Frame,
  HostWire,
  encodeMessage,
} from "./host-wire.js";
import { openH264InstallGeneration, packageVersion } from "./install.js";
import {
  type ExtractStepMessage,
  type HostDegradation,
  type HostMessage,
  type ProgressMessage,
  type ProgressPhase,
  type ResponseMessage,
  PROTOCOL_VERSION,
  createRequest,
} from "./protocol.js";
import { quarantineCheck } from "./quarantine.js";
import type {
  ExportProgressCallback,
  ProcessProgress,
  RendererMode,
  VideoDecodeMode,
} from "./types.js";

/** Modes a request sets over its client's environment. */
export interface HostModes {
  readonly videoDecode?: VideoDecodeMode | undefined;
  readonly renderer?: RendererMode | undefined;
}

/**
 * A copy of this process's environment, with `ALPHA2_HOST_CACHE_DIR` absolute and naming
 * `cacheDirectory` when given.
 */
export function clientEnvironment(cacheDirectory?: string): NodeJS.ProcessEnv {
  const cache = cacheDirectory ?? process.env.ALPHA2_HOST_CACHE_DIR;
  return {
    ...process.env,
    ...(cache?.trim() ? { ALPHA2_HOST_CACHE_DIR: resolve(cache) } : {}),
  };
}

function hostEnvironment(
  base: NodeJS.ProcessEnv,
  modes: HostModes,
): NodeJS.ProcessEnv {
  return {
    ...base,
    ...(modes.videoDecode === undefined
      ? {}
      : { ALPHA2_VIDEO_DECODE: modes.videoDecode }),
    ...(modes.renderer === undefined
      ? {}
      : { ALPHA2_RENDERER: modes.renderer }),
  };
}

function hostKey(environment: NodeJS.ProcessEnv): string {
  return JSON.stringify([
    environment.ALPHA2_VIDEO_DECODE ?? null,
    environment.ALPHA2_RENDERER ?? null,
    openH264InstallGeneration(),
  ]);
}

/**
 * Times a request answered `HOST_RETIRING`, or whose host exited before it was written in full, is
 * sent to another host before it fails.
 */
const MAX_RESENDS = 3;

/** The release a host must name in its `ready` state; undefined if package.json is unreadable. */
const CLIENT_VERSION = packageVersion();

/** How long a failed answer waits for stderr, which arrives on its own pipe. */
const STDERR_SETTLE_MS = 50;

interface Caller {
  readonly outer: Caller | undefined;
}

const callers = new AsyncLocalStorage<Caller | undefined>();

export function outsideSteps<T>(run: () => T): T {
  return callers.run(undefined, run);
}

function* chainOf(caller: Caller | undefined): Generator<Caller> {
  for (let at = caller; at !== undefined; at = at.outer) yield at;
}

interface HostWaiter {
  readonly key: string;
  readonly environment: NodeJS.ProcessEnv;
  /** Runs the request on the host at once, so nothing the host writes comes in between. */
  readonly grant: (host: Host) => void;
  readonly refuse: (error: Error) => void;
}

export interface HostAnswer {
  readonly result: unknown;
  readonly attachments: readonly Attachment[];
}

/**
 * `unsent` means the host exited before the request was written in full, so it never ran. Its
 * `error` is what the exit says, for when the resends run out.
 */
type RunOutcome =
  | { readonly kind: "result"; readonly answer: HostAnswer }
  | { readonly kind: "unsent"; readonly error?: Error }
  | { readonly kind: "retiring"; readonly error: Alpha2HostError };

type HostErrorDetails = Readonly<Record<string, unknown>>;

type StopError = (details: HostErrorDetails | undefined) => Error;

/** Builds a request's error once the host's stderr for it is complete. */
type FailureBuilder = (stderr: string, phase: ExportPhase) => Error;

/** How a request with a client-side extractor takes its steps and reports its passes. */
export interface Extraction {
  readonly step: (
    message: ExtractStepMessage,
    attachments: readonly Attachment[],
  ) => Promise<StepAck>;
  readonly progress: (progress: ExtractProgress) => void | Promise<void>;
}

interface ActiveRun {
  readonly progress: (message: ProgressMessage) => void;
  readonly step: (
    message: ExtractStepMessage,
    attachments: readonly Attachment[],
  ) => void;
  readonly answer: (
    message: ResponseMessage,
    attachments: readonly Attachment[],
  ) => void;
  /** The host is ending; the request settles with this error when it exits. */
  readonly fail: (error: FailureBuilder) => void;
  /** The process ended; its output may still be open. */
  readonly ended: (code: number | null, signal: string | null) => void;
  readonly exited: (code: number | null, signal: string | null) => void;
  readonly phase: () => ExportPhase;
}

/**
 * The hosts of one client, kept between requests and sent one request at a time, as the host
 * protocol's "Keeping hosts" describes.
 */
export class HostPool {
  readonly binary: string;
  readonly startTimeoutMs: number;
  /** Flags after `serve`, the same for every host of the pool. */
  readonly serveFlags: readonly string[];
  readonly environment: NodeJS.ProcessEnv;
  readonly #limit: number;
  /** Every host until its process exits, which is what the limit counts. */
  readonly #hosts = new Set<Host>();
  readonly #waiting: HostWaiter[] = [];
  #started = 0;
  readonly #startedWhenLost = new Map<string, number>();
  #dropped = false;
  readonly #blocked = new Set<{ readonly caller: Caller }>();

  constructor(
    binary: string,
    limit: number,
    startTimeoutMs: number,
    serveFlags: readonly string[],
    environment: NodeJS.ProcessEnv,
  ) {
    this.binary = binary;
    this.#limit = limit;
    this.startTimeoutMs = startTimeoutMs;
    this.serveFlags = serveFlags;
    this.environment = environment;
  }

  keyFor(modes: HostModes): string {
    return hostKey(hostEnvironment(this.environment, modes));
  }

  async request(
    frame: Frame,
    requestId: string,
    modes: HostModes,
    signal?: AbortSignal,
    onProgress?: ExportProgressCallback,
    extraction?: Extraction,
    onProcessProgress?: (progress: ProcessProgress) => void | Promise<void>,
  ): Promise<HostAnswer> {
    const caller: Caller = { outer: callers.getStore() };
    for (let resends = 0; ;) {
      const outcome = await this.#acquire(modes, signal, (host) =>
        host.run(
          caller,
          frame,
          requestId,
          signal,
          onProgress,
          extraction,
          onProcessProgress,
        ),
      );
      if (outcome.kind === "result") return outcome.answer;
      if (outcome.error !== undefined) {
        if (resends === MAX_RESENDS) throw outcome.error;
        resends += 1;
      }
    }
  }

  block(): () => void {
    const caller = callers.getStore();
    if (caller === undefined) return () => {};
    const entry = { caller };
    this.#blocked.add(entry);
    if (this.#waitsForItself(caller)) {
      this.#blocked.delete(entry);
      throw new Alpha2HostError(
        "INVALID_INPUT",
        "no host can ever take this call: it was made from an extractor step, and every host of the client waits for such a call; use another client or a higher concurrency",
      );
    }
    return () => this.#blocked.delete(entry);
  }

  #waitsForItself(caller: Caller): boolean {
    const blocked = new Set<Caller | undefined>();
    for (const entry of this.#blocked)
      for (const link of chainOf(entry.caller)) blocked.add(link);
    const holders = [...this.#hosts].map((host) => host.caller);
    return (
      holders.length >= this.#limit &&
      [...chainOf(caller)].some((link) => holders.includes(link)) &&
      holders.every((holder) => blocked.has(holder))
    );
  }

  nextStart(): number {
    this.#started += 1;
    return this.#started;
  }

  mayRegain(
    degradations: readonly HostDegradation[] | undefined,
    start: number,
  ): boolean {
    let regain = false;
    for (const { kind, name, on } of degradations ?? []) {
      const loss = JSON.stringify([kind, name, on]);
      const startedThen = this.#startedWhenLost.get(loss);
      if (startedThen === undefined)
        this.#startedWhenLost.set(loss, this.#started);
      if (startedThen === undefined || start <= startedThen) regain = true;
    }
    return regain;
  }

  async close(): Promise<void> {
    const hosts = [...this.#hosts];
    for (const host of hosts) host.retire();
    await Promise.all(hosts.map((host) => host.exited));
  }

  drop(): void {
    const open = [...this.#hosts].some((host) => !host.leaving);
    this.#dropped = true;
    this.dispatch();
    if (open)
      process.emitWarning(
        "an Alpha2NodeClient was dropped without close(); its alpha2-host processes are ended",
        "ResourceWarning",
      );
  }

  /**
   * Serves waiting requests strictly in order. The oldest gets an idle host of its modes, else a
   * new host while there is room, else one idle host of other modes is ended for it, unless a
   * host is leaving already.
   */
  dispatch(): void {
    for (;;) {
      const waiter = this.#waiting[0];
      if (waiter === undefined) {
        if (this.#dropped)
          for (const host of this.#hosts) if (host.idle) host.retire();
        return;
      }
      let idle: Host | undefined;
      let match: Host | undefined;
      for (const host of this.#hosts) {
        if (!host.idle) continue;
        idle ??= host;
        if (host.key === waiter.key) {
          match = host;
          break;
        }
      }
      if (match !== undefined) {
        this.#waiting.shift();
        match.lease();
        waiter.grant(match);
        continue;
      }
      if (this.#hosts.size < this.#limit) {
        this.#waiting.shift();
        const host = new Host(this, waiter);
        this.#hosts.add(host);
        outsideSteps(() => void host.start());
        continue;
      }
      if (![...this.#hosts].some((host) => host.leaving)) idle?.retire();
      return;
    }
  }

  removed(host: Host): void {
    this.#hosts.delete(host);
    this.dispatch();
  }

  /** Puts back a request whose host started draining before it was ready. */
  requeue(waiter: HostWaiter): void {
    this.#waiting.unshift(waiter);
    this.dispatch();
  }

  #acquire(
    modes: HostModes,
    signal: AbortSignal | undefined,
    run: (host: Host) => Promise<RunOutcome>,
  ): Promise<RunOutcome> {
    if (signal?.aborted) return Promise.reject(new Alpha2AbortError());
    return new Promise((resolveRun, rejectRun) => {
      let settled = false;
      let unblock = (): void => {};
      const leave = (): boolean => {
        if (settled) return false;
        settled = true;
        unblock();
        signal?.removeEventListener("abort", abort);
        return true;
      };
      const environment = hostEnvironment(this.environment, modes);
      const waiter: HostWaiter = {
        key: hostKey(environment),
        environment,
        grant: (host) => {
          if (leave()) resolveRun(run(host));
          else host.release();
        },
        refuse: (error) => {
          if (leave()) rejectRun(error);
        },
      };
      const abort = (): void => {
        this.#dequeue(waiter);
        for (const host of this.#hosts) host.withdraw(waiter);
        waiter.refuse(new Alpha2AbortError());
        // The request behind it may be able to go now.
        this.dispatch();
      };
      signal?.addEventListener("abort", abort, { once: true });
      this.#waiting.push(waiter);
      this.dispatch();
      if (settled) return;
      try {
        unblock = this.block();
      } catch (error) {
        this.#dequeue(waiter);
        waiter.refuse(error as Error);
      }
    });
  }

  #dequeue(waiter: HostWaiter): boolean {
    const index = this.#waiting.indexOf(waiter);
    if (index < 0) return false;
    this.#waiting.splice(index, 1);
    return true;
  }
}

/** One `alpha2-host serve` process. */
class Host {
  readonly key: string;
  /** Resolves once the process has exited, or failed to start. */
  readonly exited: Promise<void>;
  readonly #pool: HostPool;
  readonly #environment: NodeJS.ProcessEnv;
  readonly #start: number;
  /** The request that started this host, until it is ready. */
  #waiter: HostWaiter | undefined;
  #markExited: () => void = () => {};
  #child: ChildProcess | undefined;
  #wire: HostWire | undefined;
  #ready = false;
  /** Sent no more requests: draining, failed, ending or exited. */
  #retired = false;
  #leased = false;
  #inputClosed = false;
  #gone = false;
  #held = true;
  #run: ActiveRun | undefined;
  #caller: Caller | undefined;
  #startError: FailureBuilder | undefined;
  #startTimedOut = false;
  #startTimer: NodeJS.Timeout | undefined;
  #terminateTimer: NodeJS.Timeout | undefined;
  #killTimer: NodeJS.Timeout | undefined;
  #drainTimer: NodeJS.Timeout | undefined;
  #oomKillsAtStart: number | undefined;
  /** The last bytes of stderr, and how many were written in all. */
  #stderr = Buffer.alloc(0);
  #stderrTotal = 0;

  constructor(pool: HostPool, waiter: HostWaiter) {
    this.#pool = pool;
    this.#start = pool.nextStart();
    this.#waiter = waiter;
    this.key = waiter.key;
    this.#environment = waiter.environment;
    this.exited = new Promise((resolveExit) => {
      this.#markExited = resolveExit;
    });
  }

  get caller(): Caller | undefined {
    return this.#caller;
  }

  get idle(): boolean {
    return this.#ready && !this.#leased && !this.#retired;
  }

  /** Will exit without running another request. */
  get leaving(): boolean {
    return (
      !this.#gone && (this.#inputClosed || (this.#retired && !this.#leased))
    );
  }

  lease(): void {
    this.#leased = true;
    this.#updateRef();
  }

  withdraw(waiter: HostWaiter): void {
    if (this.#waiter === waiter) this.#waiter = undefined;
  }

  async start(): Promise<void> {
    const binary = this.#pool.binary;
    try {
      // Node on Windows runs batch files only through a shell, so the spawn would fail with EINVAL.
      if (process.platform === "win32" && /\.(bat|cmd)$/i.test(binary))
        throw new Alpha2HostError(
          "HOST_NOT_EXECUTABLE",
          `alpha2-host must be the executable, not a batch file: ${binary}`,
        );
      await access(
        binary,
        process.platform === "win32" ? constants.F_OK : constants.X_OK,
      ).catch((cause: unknown) => {
        throw new Alpha2HostError(
          "HOST_NOT_EXECUTABLE",
          `cannot execute alpha2-host: ${binary}`,
          { cause },
        );
      });
      // macOS would hold a quarantined host on an approval prompt nobody can answer.
      if (process.platform === "darwin") {
        const refusal = await quarantineCheck(
          binary,
          this.#environment.ALPHA2_OPENH264_LIBRARY,
        );
        if (refusal !== undefined)
          throw new Alpha2HostError("HOST_QUARANTINED", refusal);
      }
    } catch (error) {
      this.#startError = () => error as Error;
      this.#exit(null, null);
      return;
    }
    if (this.#retired) this.#exit(null, null);
    else this.#spawn();
  }

  /** Stops sending requests here, and closes stdin once no request runs. */
  retire(): void {
    if (this.#retired) return;
    this.#retired = true;
    const waiter = this.#waiter;
    if (!this.#ready && waiter !== undefined) {
      this.#waiter = undefined;
      this.#pool.requeue(waiter);
    }
    if (!this.#leased) this.#closeInput();
    this.#updateRef();
  }

  /** Writes the request and settles with its answer; the host must be leased. */
  run(
    caller: Caller,
    frame: Frame,
    requestId: string,
    signal: AbortSignal | undefined,
    onProgress: ExportProgressCallback | undefined,
    extraction?: Extraction,
    onProcessProgress?: (progress: ProcessProgress) => void | Promise<void>,
  ): Promise<RunOutcome> {
    const wire = this.#wire;
    if (this.#retired || wire === undefined) {
      this.release();
      return Promise.resolve({ kind: "unsent" });
    }
    if (signal?.aborted) {
      this.release();
      return Promise.reject(new Alpha2AbortError());
    }
    this.#caller = caller;
    return new Promise((resolveRun, rejectRun) => {
      const stderrMark = this.#stderrTotal;
      // Baseline for detecting an OOM kill while the request runs.
      const oomKillsBefore = oomKillCount();
      let lastPhase: ProgressPhase | undefined;
      let answer: ResponseMessage | undefined;
      let answerAttachments: readonly Attachment[] = [];
      let failure: FailureBuilder | undefined;
      let taken = false;
      let writeFailed = false;
      let settled = false;
      let cancelTimer: NodeJS.Timeout | undefined;
      let writeFailedTimer: NodeJS.Timeout | undefined;
      let settleTimer: NodeJS.Timeout | undefined;
      // Unsettled onProgress promises; the request settles only after them.
      const pendingCallbacks = new Set<Promise<void>>();
      let callbackFailure: StopError | undefined;
      let hostDetails: HostErrorDetails | undefined;
      let keepsFinished = true;
      const phase = (): ExportPhase =>
        lastPhase === "finalizing"
          ? "mux"
          : lastPhase === "frames"
            ? "render"
            : lastPhase === "samples"
              ? "encode"
              : "prepare";
      const stderrTail = (): string => this.#stderrSince(stderrMark);
      const settle = (decide: () => RunOutcome | Error): void => {
        if (settled) return;
        settled = true;
        signal?.removeEventListener("abort", abort);
        for (const timer of [cancelTimer, writeFailedTimer, settleTimer])
          clearTimeout(timer);
        this.#run = undefined;
        const decided = decide();
        if (!this.#gone) this.release();
        void Promise.allSettled([...pendingCallbacks]).then(() => {
          if (decided instanceof Error) rejectRun(decided);
          else if (callbackFailure !== undefined)
            rejectRun(callbackFailure(hostDetails));
          else resolveRun(decided);
        });
      };
      // A process the host started may keep its stdout open, so a frame that could not be written
      // settles as unsent when the process ends, not when its output does.
      const endedUnwritten = (
        code: number | null,
        exitSignal: string | null,
      ): void => {
        if (
          !writeFailed ||
          taken ||
          answer !== undefined ||
          failure !== undefined
        )
          return;
        settle(() => ({
          kind: "unsent",
          error: exitError(
            code,
            exitSignal,
            stderrTail(),
            oomKillsBefore,
            phase(),
            true,
          ),
        }));
      };
      const fromAnswer = (message: ResponseMessage): RunOutcome | Error => {
        if (message.ok) {
          hostDetails = finishedOutputs(message.result);
          return failure !== undefined && !keepsFinished
            ? failure(stderrTail(), phase())
            : {
                kind: "result",
                answer: {
                  result: message.result,
                  attachments: answerAttachments,
                },
              };
        }
        hostDetails = message.error.details as HostErrorDetails | undefined;
        if (failure !== undefined) return failure(stderrTail(), phase());
        const error = errorFromHost(message.error, stderrTail(), phase());
        return message.error.code === "HOST_RETIRING"
          ? { kind: "retiring", error }
          : error;
      };
      const cancel = (error: StopError, keepFinished: boolean): void => {
        if (settled || answer !== undefined || failure !== undefined) return;
        failure = () => error(hostDetails);
        keepsFinished = keepFinished;
        if (!taken || this.#inputClosed || !this.#alive()) {
          this.#kill();
          return;
        }
        wire.write(
          encodeMessage(
            createRequest("cancel", `${requestId}:cancel`, {
              target: requestId,
            }),
          ),
        );
        cancelTimer = setTimeout(() => this.#kill(), HOST_CANCEL_TIMEOUT_MS);
      };
      const abort = (): void =>
        cancel((details) => new Alpha2AbortError(details), true);
      const callbackFailed = (text: string, cause: unknown): void => {
        const failedIn = phase();
        callbackFailure ??= (details) =>
          new Alpha2HostError("PROGRESS_CALLBACK_FAILED", text, {
            cause,
            phase: failedIn,
            ...(details === undefined ? {} : { details }),
          });
        cancel(callbackFailure, false);
      };
      const track = (returned: unknown): void => {
        if (!isThenable(returned)) return;
        const pending = Promise.resolve(returned).then(
          () => undefined,
          (cause: unknown) =>
            callbackFailed("onProgress callback rejected", cause),
        );
        pendingCallbacks.add(pending);
        void pending.then(() => pendingCallbacks.delete(pending));
      };
      // Steps are taken one at a time in order; each answer is written when its step settles.
      let steps: Promise<void> = Promise.resolve();
      this.#run = {
        phase,
        progress: (message) => {
          if (message.requestId !== requestId) return;
          taken = true;
          if (message.phase === "extract") {
            if (extraction === undefined) return;
            try {
              track(
                extraction.progress({
                  phase: "extract",
                  stage: message.stage ?? "pass",
                  pass: message.pass ?? 0,
                  completed: message.completed,
                  total: message.total,
                  covered: message.covered ?? 0,
                  span: message.span ?? 0,
                }),
              );
            } catch (cause) {
              callbackFailed("onProgress callback threw", cause);
            }
            return;
          }
          if (message.phase === "process") {
            if (onProcessProgress === undefined) return;
            try {
              track(
                onProcessProgress({
                  phase: "process",
                  ...(message.stage === undefined
                    ? {}
                    : { stage: message.stage }),
                  ...(message.pass === undefined ? {} : { pass: message.pass }),
                  completed: message.completed,
                  total: message.total,
                  ...(message.covered === undefined
                    ? {}
                    : { covered: message.covered }),
                  ...(message.span === undefined ? {} : { span: message.span }),
                }),
              );
            } catch (cause) {
              callbackFailed("onProgress callback threw", cause);
            }
            return;
          }
          lastPhase = message.phase ?? "frames";
          notifyProgress(message, onProgress, callbackFailed, track);
        },
        step: (message, attachments) => {
          if (message.requestId !== requestId) return;
          taken = true;
          if (extraction === undefined) return;
          const unsendable = (cause: unknown): Alpha2HostError =>
            new Alpha2HostError(
              "EXTRACTOR_FAILED",
              `the step's emits cannot be sent: ${cause instanceof Error ? cause.message : String(cause)}`,
              { cause, phase: phase() },
            );
          steps = steps
            .then(async () => {
              const ack = await callers.run(caller, () =>
                extraction.step(message, attachments),
              );
              if (settled) return;
              const ackOf = (fields: StepAck): Frame =>
                encodeMessage(
                  createRequest("extract.ack", requestId, {
                    seq: message.seq,
                    ...fields,
                  }),
                );
              let encoded: Frame;
              try {
                encoded = ackOf(ack);
              } catch (cause) {
                encoded = ackOf({
                  error: { message: unsendable(cause).message },
                });
              }
              wire.write(encoded);
            })
            // The chain never stays rejected: a step that cannot be answered ends the request.
            .catch((cause: unknown) => {
              const error = unsendable(cause);
              cancel(() => error, false);
            });
        },
        answer: (message, attachments) => {
          // One request at a time, so an answer to an unreadable request is this request's answer.
          if (
            answer !== undefined ||
            (message.requestId !== requestId &&
              message.requestId !== UNREAD_REQUEST_ID)
          )
            return;
          answer = message;
          answerAttachments = attachments;
          if (message.hostState === "draining") this.retire();
          if (message.ok) settle(() => fromAnswer(message));
          else
            settleTimer = setTimeout(
              () => settle(() => fromAnswer(message)),
              STDERR_SETTLE_MS,
            );
        },
        fail: (error) => {
          failure ??= error;
        },
        ended: endedUnwritten,
        exited: (code, exitSignal) =>
          settle(() => {
            if (answer !== undefined) return fromAnswer(answer);
            const tail = stderrTail();
            if (failure !== undefined) return failure(tail, phase());
            const error = exitError(
              code,
              exitSignal,
              tail,
              oomKillsBefore,
              phase(),
              true,
            );
            return taken ? error : { kind: "unsent", error };
          }),
      };
      signal?.addEventListener("abort", abort, { once: true });
      // A host that has ended never reads the frame; its exit settles the request as unsent.
      if (this.#endedUnseen()) {
        writeFailed = true;
        return;
      }
      wire.write(frame, (error) => {
        if (!error) {
          taken = true;
          return;
        }
        writeFailed = true;
        const child = this.#child;
        if (child !== undefined && !this.#alive()) {
          endedUnwritten(child.exitCode, child.signalCode);
          return;
        }
        // Give the host's fatal message or exit time to name the cause first.
        writeFailedTimer = setTimeout(() => {
          failure ??= () =>
            new Alpha2HostError("HOST_WRITE_FAILED", error.message, {
              cause: error,
            });
          this.#kill();
        }, HOST_SHUTDOWN_TIMEOUT_MS);
      });
    });
  }

  #spawn(): void {
    const binary = this.#pool.binary;
    const startFailed = (cause: unknown): Alpha2HostError => {
      const refusal = spawnRefusal(binary, cause);
      return refusal === undefined
        ? new Alpha2HostError(
            "HOST_START_FAILED",
            `could not start alpha2-host: ${String(cause)}`,
            { cause },
          )
        : new Alpha2HostError(refusal.code, refusal.message, { cause });
    };
    this.#oomKillsAtStart = oomKillCount();
    let child: ChildProcess;
    try {
      child = spawn(binary, ["serve", ...this.#pool.serveFlags], {
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
        detached: process.platform !== "win32",
        env: this.#environment,
      });
    } catch (cause) {
      this.#startError = () => startFailed(cause);
      this.#exit(null, null);
      return;
    }
    this.#child = child;
    const { stdin, stdout, stderr } = child;
    const streamsMissing = !stdin || !stdout || !stderr;
    // A spawn without standard streams (EMFILE, ENFILE) may never emit close, so end it now.
    const failWithoutHost = (error: Alpha2HostError): void => {
      this.#startError ??= () => error;
      if (child.pid !== undefined) child.kill("SIGKILL");
      this.#exit(null, null);
    };
    // Register first: an unhandled spawn `error` event would crash this process.
    child.on("error", (cause) => {
      if (streamsMissing) failWithoutHost(startFailed(cause));
      else this.#fail(() => startFailed(cause));
    });
    child.on("exit", (code, exitSignal) => this.#ended(code, exitSignal));
    child.on("close", (code, exitSignal) => this.#exit(code, exitSignal));
    if (streamsMissing) {
      // Fallback in case Node does not report the cause on the next tick.
      setImmediate(() =>
        failWithoutHost(
          startFailed("its standard streams could not be created"),
        ),
      );
      return;
    }
    // Pipe errors when the host exits would crash this process if unhandled; the exit decides.
    const ignore = (): void => {};
    stdin.on("error", ignore);
    stdout.on("error", ignore);
    stderr.on("error", ignore);
    stderr.on("data", (chunk: Buffer) => this.#appendStderr(chunk));
    this.#wire = new HostWire(stdin, stdout, {
      message: (message, attachments) => this.#receive(message, attachments),
      invalid: (cause) =>
        this.#fail(
          (_stderr, phase) =>
            new Alpha2HostError(
              "INVALID_RESPONSE",
              `alpha2-host sent a message the client cannot read: ${cause.message}`,
              { cause, phase },
            ),
        ),
      diagnostic: (bytes) => this.#appendStderr(bytes),
      foreign: (hostProtocol) =>
        this.#fail(
          (stderr) =>
            new Alpha2HostError(
              "HOST_VERSION_MISMATCH",
              hostProtocolMismatchMessage(
                binary,
                hostProtocol,
                PROTOCOL_VERSION,
              ),
              { stderr },
            ),
        ),
    });
    // A host held before running (approval prompt, scan, stopped process) writes nothing.
    const timeoutMs = this.#pool.startTimeoutMs;
    if (timeoutMs <= MAX_TIMER_MS)
      this.#startTimer = setTimeout(() => {
        this.#startTimedOut = true;
        this.#startError ??= (stderr) =>
          new Alpha2HostError(
            "HOST_START_TIMEOUT",
            hostStartTimeoutMessage(binary, timeoutMs),
            { stderr },
          );
        this.#retired = true;
        child.kill("SIGKILL");
      }, timeoutMs);
  }

  #receive(message: HostMessage, attachments: readonly Attachment[]): void {
    if ("type" in message && message.type === "state") {
      if (message.state === "draining") this.retire();
      else if (!this.#ready && !this.#retired) {
        const hostVersion = message.details.hostVersion;
        if (CLIENT_VERSION !== undefined && hostVersion !== CLIENT_VERSION) {
          const binary = this.#pool.binary;
          this.#fail(
            (stderr) =>
              new Alpha2HostError(
                "HOST_VERSION_MISMATCH",
                hostVersionMismatchMessage(binary, hostVersion, CLIENT_VERSION),
                { stderr },
              ),
          );
          return;
        }
        this.#becomeReady();
      }
      if (
        this.#ready &&
        this.#pool.mayRegain(message.details.degradations, this.#start)
      )
        this.retire();
      return;
    }
    if ("type" in message && message.type === "fatal") {
      const error = message.error;
      const fatal: FailureBuilder = (stderr, phase) =>
        errorFromHost(error, stderr, phase);
      if (!this.#ready) this.#startError ??= fatal;
      else this.#run?.fail(fatal);
      // The host exits after a fatal message; nothing is left to cancel.
      this.#retired = true;
      this.#closeInput();
      this.#updateRef();
      return;
    }
    if (!this.#ready) {
      this.#fail(
        () =>
          new Alpha2HostError(
            "INVALID_RESPONSE",
            "alpha2-host wrote a message before its ready state",
          ),
      );
      return;
    }
    if ("type" in message && message.type === "extract.step")
      this.#run?.step(message, attachments);
    else if ("type" in message) this.#run?.progress(message);
    else this.#run?.answer(message, attachments);
  }

  #becomeReady(): void {
    this.#ready = true;
    clearTimeout(this.#startTimer);
    const waiter = this.#waiter;
    this.#waiter = undefined;
    if (waiter === undefined) {
      this.#updateRef();
      this.#pool.dispatch();
      return;
    }
    this.lease();
    waiter.grant(this);
  }

  /** A failure that ends the host; the request it starts or runs fails with it. */
  #fail(error: FailureBuilder): void {
    if (!this.#ready) this.#startError ??= error;
    else this.#run?.fail(error);
    this.#kill();
  }

  release(): void {
    this.#leased = false;
    this.#caller = undefined;
    this.#updateRef();
    if (this.#retired) this.#closeInput();
    else this.#pool.dispatch();
  }

  #closeInput(): void {
    if (this.#inputClosed || this.#gone) return;
    this.#inputClosed = true;
    this.#wire?.end();
    // A host that stays up once its input ends is terminated, then killed.
    this.#terminateTimer = setTimeout(
      () => this.#kill(),
      HOST_SHUTDOWN_TIMEOUT_MS,
    );
  }

  /** Closes stdin, then SIGTERM, then SIGKILL after the shutdown timeout. */
  #kill(): void {
    if (this.#gone) return;
    this.#retired = true;
    this.#closeInput();
    clearTimeout(this.#terminateTimer);
    if (this.#alive()) this.#child?.kill("SIGTERM");
    this.#killTimer ??= setTimeout(() => {
      if (this.#alive()) this.#child?.kill("SIGKILL");
    }, HOST_SHUTDOWN_TIMEOUT_MS);
    this.#updateRef();
  }

  #exit(code: number | null, exitSignal: string | null): void {
    if (this.#gone) return;
    this.#gone = true;
    this.#retired = true;
    for (const timer of [
      this.#startTimer,
      this.#terminateTimer,
      this.#killTimer,
      this.#drainTimer,
    ])
      clearTimeout(timer);
    this.#wire?.close();
    const waiter = this.#waiter;
    this.#waiter = undefined;
    const run = this.#run;
    this.#pool.removed(this);
    this.#markExited();
    if (run !== undefined) run.exited(code, exitSignal);
    else if (!this.#ready && waiter !== undefined)
      void this.#startFailure(code, exitSignal).then(waiter.refuse);
  }

  /**
   * The process ended. A process that inherited its stdout or stderr can keep them open, so the
   * last output is awaited for at most the shutdown timeout before the host leaves the pool.
   */
  #ended(code: number | null, exitSignal: string | null): void {
    if (this.#gone || this.#drainTimer !== undefined) return;
    this.#retired = true;
    this.#drainTimer = setTimeout(() => {
      this.#child?.stdout?.destroy();
      this.#child?.stderr?.destroy();
      this.#exit(code, exitSignal);
    }, HOST_SHUTDOWN_TIMEOUT_MS);
    this.#run?.ended(code, exitSignal);
  }

  async #startFailure(
    code: number | null,
    exitSignal: string | null,
  ): Promise<Error> {
    // A macOS host killed before it was ready (start timeout or dismissed approval prompt) is
    // checked for quarantine again.
    if (
      process.platform === "darwin" &&
      (this.#startTimedOut ||
        (this.#startError === undefined && exitSignal === "SIGKILL"))
    ) {
      const refusal = await quarantineCheck(
        this.#pool.binary,
        this.#environment.ALPHA2_OPENH264_LIBRARY,
        true,
      );
      if (refusal !== undefined)
        return new Alpha2HostError("HOST_QUARANTINED", refusal);
    }
    const tail = this.#stderrSince(0);
    return (
      this.#startError?.(tail, "prepare") ??
      exitError(
        code,
        exitSignal,
        tail,
        this.#oomKillsAtStart,
        "prepare",
        this.#ready,
      )
    );
  }

  #alive(): boolean {
    const child = this.#child;
    return (
      child !== undefined &&
      child.exitCode === null &&
      child.signalCode === null
    );
  }

  /**
   * Whether Windows reports the process ended before its exit event. Its pipe still takes writes
   * until its handles close, though nothing reads them.
   */
  #endedUnseen(): boolean {
    const pid = this.#child?.pid;
    if (process.platform !== "win32" || pid === undefined) return false;
    try {
      process.kill(pid, 0);
      return false;
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === "ESRCH";
    }
  }

  /** Only an idle host lets this process exit; the host exits when its stdin closes with it. */
  #updateRef(): void {
    const child = this.#child;
    const hold = !this.idle;
    if (child === undefined || hold === this.#held) return;
    this.#held = hold;
    for (const handle of [child, child.stdin, child.stdout, child.stderr]) {
      const counted = handle as { ref?: () => void; unref?: () => void } | null;
      if (hold) counted?.ref?.();
      else counted?.unref?.();
    }
  }

  #appendStderr(chunk: Buffer): void {
    this.#stderrTotal += chunk.length;
    this.#stderr = Buffer.concat([this.#stderr, chunk]);
    if (this.#stderr.length > STDERR_TAIL_BYTES)
      this.#stderr = this.#stderr.subarray(
        this.#stderr.length - STDERR_TAIL_BYTES,
      );
  }

  /** What the host wrote to stderr since `mark` bytes, at most {@link STDERR_TAIL_BYTES}. */
  #stderrSince(mark: number): string {
    const written = this.#stderrTotal - mark;
    return utf8Tail(
      this.#stderr.subarray(Math.max(0, this.#stderr.length - written)),
      STDERR_TAIL_BYTES,
    );
  }
}

function isThenable(value: unknown): value is PromiseLike<unknown> {
  return (
    (typeof value === "object" || typeof value === "function") &&
    value !== null &&
    typeof (value as { then?: unknown }).then === "function"
  );
}

function finishedOutputs(result: unknown): HostErrorDetails | undefined {
  const { output, stems, outputs } = (result ?? {}) as {
    readonly output?: unknown;
    readonly stems?: readonly { readonly output?: unknown }[];
    readonly outputs?: Readonly<Record<string, { readonly path?: unknown }>>;
  };
  const paths = [
    output,
    ...(stems ?? []).map((stem) => stem.output),
    ...Object.values(outputs ?? {}).map((written) => written.path),
  ].filter((path) => typeof path === "string");
  return paths.length === 0 ? undefined : { outputsInPlace: paths };
}

function notifyProgress(
  message: ProgressMessage,
  callback: ExportProgressCallback | undefined,
  fail: (text: string, cause: unknown) => void,
  track: (returned: unknown) => void,
): void {
  try {
    track(
      callback?.({
        phase: message.phase ?? "frames",
        completed: message.completed,
        total: message.total ?? message.completed,
        ...(message.restarted === true ? { restarted: true as const } : {}),
      }),
    );
  } catch (cause) {
    fail("onProgress callback threw", cause);
  }
}

/** The last at most `limit` bytes as text, starting at a whole character. */
function utf8Tail(bytes: Buffer, limit: number): string {
  let start = Math.max(0, bytes.length - limit);
  // Skip continuation bytes (10xxxxxx).
  while (start < bytes.length && ((bytes[start] ?? 0) & 0xc0) === 0x80)
    start += 1;
  const text = bytes.subarray(start).toString("utf8");
  // Invalid bytes decode as 3-byte U+FFFD, so trim from the front to fit again.
  let excess = Buffer.byteLength(text) - limit;
  let index = 0;
  while (excess > 0 && index < text.length) {
    const point = text.codePointAt(index) ?? 0;
    excess -= Buffer.byteLength(String.fromCodePoint(point));
    index += point > 0xffff ? 2 : 1;
  }
  return text.slice(index);
}

const HOST_SHUTDOWN_TIMEOUT_MS = 5_000;

const HOST_CANCEL_TIMEOUT_MS = 5_000;

/** Longest `setTimeout` delay; a longer start timeout means none. */
const MAX_TIMER_MS = 2 ** 31 - 1;

/** The `requestId` the host uses when it could not read the request's own. */
const UNREAD_REQUEST_ID = "unknown";
