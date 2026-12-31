import {
  type BrowserAudioDecoder,
  type BrowserVideoDecoder,
  isRangeReader,
  type OptionalMediaAdapterFactory,
} from "../media.js";
import type { VideoHeaderBinding } from "../chroma-siting.js";
import { MediabunnyAudioDecoder } from "./audio-decoder.js";
import type { AudioDecoderBinding } from "./shared.js";
import { MediabunnyVideoDecoder } from "./video-decoder.js";

/** Kept in an optional subpath so core APIs never load mediabunny. */
export class MediabunnyAdapterFactory implements OptionalMediaAdapterFactory {
  readonly #binding: AudioDecoderBinding & VideoHeaderBinding;

  /** `binding` is the loaded `alpha2/wasm`. */
  constructor(binding: AudioDecoderBinding & VideoHeaderBinding) {
    this.#binding = binding;
  }

  /**
   * Rejects with `TypeError` for an unsupported input, and as {@link MediabunnyVideoDecoder.open}.
   */
  async openVideo(
    sourceId: string,
    input: unknown,
  ): Promise<BrowserVideoDecoder> {
    if (
      !(input instanceof Blob) &&
      !(input instanceof ArrayBuffer) &&
      !ArrayBuffer.isView(input) &&
      !isRangeReader(input)
    ) {
      throw new TypeError(
        "mediabunny input must be a Blob, ArrayBuffer view or range reader",
      );
    }
    return MediabunnyVideoDecoder.open(sourceId, input, this.#binding);
  }

  /**
   * Rejects with `TypeError` for an unsupported input, and as {@link MediabunnyAudioDecoder.open}.
   */
  async openAudio(
    sourceId: string,
    input: unknown,
  ): Promise<BrowserAudioDecoder> {
    if (
      !(input instanceof Blob) &&
      !(input instanceof ArrayBuffer) &&
      !ArrayBuffer.isView(input) &&
      !isRangeReader(input)
    )
      throw new TypeError(
        "mediabunny input must be a Blob, ArrayBuffer view or range reader",
      );
    return MediabunnyAudioDecoder.open(sourceId, input, this.#binding);
  }
}
