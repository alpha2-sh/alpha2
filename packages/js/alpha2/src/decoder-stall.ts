// Stall limits shared by the video and audio decoder adapters.
import { activeTimeout } from "./active-clock.js";
import { coded } from "./coded-error.js";

/** A `DECODE_STALLED` error, classed as a GPU timeout in the decode phase. */
export function decoderStalled(message: string, stage: string): Error {
  return Object.assign(coded("DECODE_STALLED", message), {
    failure: {
      code: "GPU_TIMEOUT",
      phase: "decode",
      stage,
      resource: "unknown",
    },
  });
}

/** A read that an abort left waiting for its sample. */
export interface SamplePlace<T> {
  pending?: Promise<IteratorResult<T>>;
}

/** Closes the sample of a read that is not taken up again. */
export function dropPending<T extends { close(): void }>(
  place: SamplePlace<T>,
): void {
  const { pending } = place;
  place.pending = undefined;
  void pending?.then(
    (late) => {
      if (!late.done) late.value.close();
    },
    () => {},
  );
}

/**
 * The iterator's next sample, raced against `stallMs` of active time (a frozen page does not
 * count) and `signal`. On a stall (`DECODE_STALLED`) or an abort (the signal's reason) the
 * iterator is ended and a sample that arrives late is closed. With a `place`, an abort leaves the
 * iterator open and the read in `place`, where the next call takes it up.
 */
export async function nextSampleOrStall<T extends { close(): void }>(
  iterator: AsyncIterator<T>,
  {
    stallMs,
    signal,
    sourceId,
    kind,
    place,
  }: {
    readonly stallMs: number;
    readonly signal?: AbortSignal | undefined;
    readonly sourceId: string;
    readonly kind: "video" | "audio";
    readonly place?: SamplePlace<T> | undefined;
  },
): Promise<IteratorResult<T>> {
  const read = place ?? {};
  const pending = (read.pending ??= iterator.next());
  const settled = new AbortController();
  let abort: (() => void) | undefined;
  let left = false;
  const interrupted = new Promise<never>((_, reject) => {
    void activeTimeout(stallMs, settled.signal).then(() =>
      reject(
        decoderStalled(
          `${kind} decoder ${sourceId} stalled: no ${kind === "video" ? "frame" : "samples"} for ${stallMs} ms`,
          `${kind}-decoder-stalled`,
        ),
      ),
    );
    if (signal === undefined) return;
    abort = () => {
      left = place !== undefined;
      reject(
        signal.reason instanceof Error
          ? signal.reason
          : new DOMException("Aborted", "AbortError"),
      );
    };
    if (signal.aborted) abort();
    else signal.addEventListener("abort", abort, { once: true });
  });
  try {
    const next = await Promise.race([pending, interrupted]);
    read.pending = undefined;
    return next;
  } catch (error) {
    if (left) throw error;
    dropPending(read);
    void iterator.return?.()?.catch(() => {});
    throw error;
  } finally {
    settled.abort();
    if (abort !== undefined) signal?.removeEventListener("abort", abort);
  }
}
