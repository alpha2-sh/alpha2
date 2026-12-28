// Shared decoder failure policy: retry once with another decoder, and report a track that never
// produced a frame as undecodable rather than as a retryable failure.

import { activeTimeout } from "./active-clock.js";
import {
  DecodeUnavailableError,
  decodeRefusalMessage,
  type TrackDecodeFacts,
} from "./hdr-frames.js";

export function isDataFailure(error: unknown): boolean {
  return error instanceof DOMException && error.name === "EncodingError";
}

/** Whether `error` is a WebCodecs decoder failure (not an abort, stall or end of stream). */
export function isDecoderFailure(error: unknown): boolean {
  return (
    error instanceof DOMException &&
    ["EncodingError", "NotSupportedError", "OperationError"].includes(
      error.name,
    )
  );
}

/**
 * Runs `decodeOnce`; on a decoder failure, if `reopen` is given, it opens another decoder and
 * `decodeOnce` runs once more. When that attempt fails in its decoder too, `restore` runs before
 * the rejection, so the next request starts from the original choice.
 */
export async function withDecoderFallback<T>(
  decodeOnce: () => Promise<T>,
  reopen: ((cause: DOMException) => Promise<void>) | undefined,
  restore?: () => Promise<void>,
): Promise<T> {
  try {
    return await decodeOnce();
  } catch (error) {
    if (reopen === undefined || !isDecoderFailure(error)) throw error;
    await reopen(error as DOMException);
    try {
      return await decodeOnce();
    } catch (retry) {
      if (restore !== undefined && isDecoderFailure(retry)) await restore();
      throw retry;
    }
  }
}

/**
 * Turns a decoder failure into {@link DecodeUnavailableError} when no frame of the track was ever
 * decoded. Other errors are returned unchanged.
 */
export function decodeFailureOf(
  error: unknown,
  name: string,
  facts: TrackDecodeFacts,
  decodedAny: boolean,
): unknown {
  if (decodedAny || !isDecoderFailure(error)) return error;
  const refused = {
    ...facts,
    browserError: `${(error as DOMException).name}: ${(error as DOMException).message}`,
  };
  return new DecodeUnavailableError(
    decodeRefusalMessage(name, refused),
    refused,
    {
      cause: error,
    },
  );
}

// Firefox 162 gives none of the frames queued before a damaged chunk, so a codec it decodes can
// fail without a frame.
export function decodesKeyChunkAlone(
  config: VideoDecoderConfig,
  chunk: () => EncodedVideoChunk,
  timeoutMs: number,
): Promise<boolean> {
  if (typeof VideoDecoder === "undefined") return Promise.resolve(false);
  return new Promise((resolve) => {
    const settled = new AbortController();
    const decoder = new VideoDecoder({
      output: (frame) => {
        frame.close();
        settle(true);
      },
      error: () => settle(false),
    });
    const settle = (decoded: boolean): void => {
      settled.abort();
      if (decoder.state !== "closed") decoder.close();
      resolve(decoded);
    };
    void activeTimeout(timeoutMs, settled.signal).then(() => settle(false));
    try {
      decoder.configure(config);
      decoder.decode(chunk());
      decoder.flush().then(
        () => settle(false),
        () => settle(false),
      );
    } catch {
      settle(false);
    }
  });
}
