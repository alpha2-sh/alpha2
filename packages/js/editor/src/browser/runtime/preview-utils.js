import { activeTimeout } from "alpha2/active-clock";
import { PRESENTATION_SLACK_TICKS } from "alpha2/media";
import { TICKS_PER_SECOND } from "alpha2/project";

// Keep the source's display aspect ratio; transparent padding belongs to the clip and takes part in
// its transform and transition.
/**
 * @param {number} sourceWidth
 * @param {number} sourceHeight
 * @param {number} width
 * @param {number} height
 * @returns {[number, number, number, number]}
 */
export function containRect(sourceWidth, sourceHeight, width, height) {
  const scale = Math.min(width / sourceWidth, height / sourceHeight);
  const drawWidth = sourceWidth * scale;
  const drawHeight = sourceHeight * scale;
  return [
    (width - drawWidth) / 2,
    (height - drawHeight) / 2,
    drawWidth,
    drawHeight,
  ];
}

/** Active time a media element may take to load its first frame. */
const MEDIA_LOAD_TIMEOUT_MS = 10_000;

/** @type {WeakMap<HTMLVideoElement, Promise<VideoFrameCallbackMetadata>>} */
const firstFrames = new WeakMap();

/**
 * Loads `video` and resolves once its first frame is available. Rejects with the element's error,
 * with a timeout after `timeoutMs` of active time (a frozen page does not count), or with
 * `signal`'s reason once it aborts. Its listeners are removed on every path.
 * @param {HTMLVideoElement} video
 * @param {{ signal?: AbortSignal, timeoutMs?: number }} [options]
 * @returns {Promise<void>}
 */
export function loadedOrFailed(
  video,
  { signal, timeoutMs = MEDIA_LOAD_TIMEOUT_MS } = {},
) {
  return new Promise((resolve, reject) => {
    const timer = new AbortController();
    const cleanup = () => {
      timer.abort();
      video.removeEventListener("loadeddata", ready);
      video.removeEventListener("error", failed);
      signal?.removeEventListener("abort", aborted);
    };
    const ready = () => {
      cleanup();
      resolve();
    };
    const failed = () => {
      cleanup();
      reject(video.error ?? new Error("video load failed"));
    };
    const aborted = () => {
      cleanup();
      reject(signal.reason);
    };
    if (signal?.aborted) return reject(signal.reason);
    void activeTimeout(timeoutMs, timer.signal).then(() => {
      cleanup();
      reject(new Error("video load timed out"));
    });
    video.addEventListener("loadeddata", ready, { once: true });
    video.addEventListener("error", failed, { once: true });
    signal?.addEventListener("abort", aborted, { once: true });
    if (typeof video.requestVideoFrameCallback === "function")
      firstFrames.set(
        video,
        new Promise((shown) => {
          video.requestVideoFrameCallback((_now, metadata) => {
            missedCallbacks = 0;
            shown(metadata);
          });
        }),
      );
    video.load();
  });
}

/** Releases a media element's media. */
export function unloadVideo(video) {
  video.removeAttribute("src");
  video.load();
}

const SEEK_TIMEOUT_MS = 10_000;
const FIRST_FRAME_WAIT_MS = 500;
const SHOWN_FRAME_CALLBACK_WAIT_MS = 1_500;
const MISSED_CALLBACKS_BEFORE_GIVING_UP = 2;
const SEEK_SLACK_SECONDS = Number(PRESENTATION_SLACK_TICKS) / TICKS_PER_SECOND;

/** @typedef {"no-callbacks" | "first-frame" | "stalled"} MissMeans */
/** @typedef {{ asked: number, rests: number | null, shown: number, missMeans: MissMeans }} SeekState */
/** @type {WeakMap<HTMLVideoElement, SeekState>} */
const seeks = new WeakMap();
let missedCallbacks = 0;
const gaveUpOnCallbacks = () =>
  missedCallbacks >= MISSED_CALLBACKS_BEFORE_GIVING_UP;

/**
 * Error of a media element that did not show the frame of `source` at `seconds`.
 * @param {string} source
 * @param {number} seconds
 * @param {string} what
 * @param {unknown} [cause]
 */
export function elementFrameError(source, seconds, what, cause) {
  const said = /** @type {{ message?: string } | undefined} */ (cause)?.message;
  return Object.assign(
    new Error(
      `The media element of ${source} ${what} at ${seconds.toFixed(3)} s${said ? `: ${said}` : ""}`,
      cause === undefined ? undefined : { cause },
    ),
    { code: "FRAME_SUPPLY_FAILED" },
  );
}

/** A `seekVideoFrame` rejection that a newly loaded element may not repeat. */
export class ElementStalledError extends Error {
  /**
   * @param {string} source
   * @param {number} seconds
   */
  constructor(source, seconds) {
    super(elementFrameError(source, seconds, "stopped showing frames").message);
    this.name = "ElementStalledError";
    this.code = "FRAME_SUPPLY_FAILED";
  }
}

/**
 * Resolves with the first frame a newly loaded `video` showed, or null once that takes too long or
 * was asked before.
 * @param {HTMLVideoElement} video
 * @returns {Promise<VideoFrameCallbackMetadata | null>}
 */
async function firstFrameShown(video) {
  const first = firstFrames.get(video);
  if (first === undefined || gaveUpOnCallbacks()) return null;
  const timer = new AbortController();
  const shown = await Promise.race([
    first,
    activeTimeout(FIRST_FRAME_WAIT_MS, timer.signal).then(() => null),
  ]);
  timer.abort();
  firstFrames.delete(video);
  if (shown === null) missedCallbacks += 1;
  return shown;
}

/**
 * Moves `video` to the frame `source` shows at `seconds` and resolves with the start of that frame
 * in seconds, or with `seconds` where the browser does not tell it. Rejects with
 * `FRAME_SUPPLY_FAILED` (an {@link ElementStalledError} where `video` showed the frames of earlier
 * seeks), or with `signal`'s reason once it aborts.
 * @param {HTMLVideoElement} video
 * @param {number} seconds
 * @param {{ source: string, signal?: AbortSignal }} options
 * @returns {Promise<number>}
 */
export async function seekVideoFrame(video, seconds, { source, signal }) {
  signal?.throwIfAborted();
  // Safari never shows the frame of a seek made before the element has shown its first one.
  const first = await firstFrameShown(video);
  signal?.throwIfAborted();
  const last = Number.isFinite(video.duration)
    ? Math.max(0, video.duration - 1e-3)
    : Infinity;
  const target = Math.min(Math.max(0, seconds) + SEEK_SLACK_SECONDS, last);
  const showsTarget =
    first !== null && target <= first.mediaTime + SEEK_SLACK_SECONDS;
  /** @type {SeekState} */
  const state = seeks.get(video) ?? {
    asked: showsTarget ? target : Number.NaN,
    rests: showsTarget ? target : null,
    shown: first?.mediaTime ?? 0,
    missMeans: first === null ? "no-callbacks" : "first-frame",
  };
  seeks.set(video, state);
  if (state.rests === target && !video.seeking && video.readyState >= 2)
    return state.shown;
  const underway = video.seeking && state.asked === target;
  state.asked = target;
  state.rests = null;
  /** @type {number | null} */
  let shown = null;
  let sameFrame = false;
  const started = performance.now();
  await new Promise((resolve, reject) => {
    const timers = new AbortController();
    let waited = false;
    let sought = false;
    const cleanup = () => {
      timers.abort();
      for (const event of ["seeked", "loadeddata", "canplay"])
        video.removeEventListener(event, settle);
      video.removeEventListener("error", failed);
      signal?.removeEventListener("abort", aborted);
    };
    const settle = () => {
      if (video.seeking || video.readyState < 2) return;
      const calls = typeof video.requestVideoFrameCallback === "function";
      if (shown === null && calls && !gaveUpOnCallbacks()) {
        if (!sought) {
          sought = true;
          void activeTimeout(SHOWN_FRAME_CALLBACK_WAIT_MS, timers.signal).then(
            () => {
              waited = true;
              settle();
            },
          );
        }
        if (!waited) return;
        if (state.missMeans === "stalled") {
          cleanup();
          reject(new ElementStalledError(source, seconds));
          return;
        }
      }
      if (shown === null) {
        if (waited && state.missMeans === "first-frame") {
          state.missMeans = "stalled";
          sameFrame = true;
        } else missedCallbacks += 1;
      }
      cleanup();
      resolve(undefined);
    };
    const failed = () => {
      cleanup();
      reject(
        elementFrameError(source, seconds, "failed", video.error ?? undefined),
      );
    };
    const aborted = () => {
      cleanup();
      reject(signal?.reason);
    };
    const listen = () => {
      video.requestVideoFrameCallback?.((_now, metadata) => {
        missedCallbacks = 0;
        if (timers.signal.aborted) return;
        if (!(metadata.presentationTime < started)) {
          shown = metadata.mediaTime;
          state.missMeans = "stalled";
        }
        listen();
        settle();
      });
    };
    void activeTimeout(SEEK_TIMEOUT_MS, timers.signal).then(() => {
      cleanup();
      reject(
        state.missMeans === "stalled"
          ? new ElementStalledError(source, seconds)
          : elementFrameError(source, seconds, "showed no frame in time"),
      );
    });
    for (const event of ["seeked", "loadeddata", "canplay"])
      video.addEventListener(event, settle);
    video.addEventListener("error", failed);
    signal?.addEventListener("abort", aborted, { once: true });
    listen();
    if (!underway) video.currentTime = target;
  });
  const at = shown ?? seconds;
  const trusted = shown !== null || sameFrame || gaveUpOnCallbacks();
  if (state.asked === target && trusted) {
    state.rests = target;
    state.shown = at;
  }
  return at;
}
