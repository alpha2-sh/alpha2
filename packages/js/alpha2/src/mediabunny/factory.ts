import {
  type BrowserAudioDecoder,
  type BrowserVideoDecoder,
  isRangeReader,
  type OptionalMediaAdapterFactory,
} from "../media.js";
import { MediabunnyAudioDecoder } from "./audio-decoder.js";
import type { AudioDecoderBinding } from "./shared.js";
import { MediabunnyVideoDecoder } from "./video-decoder.js";

/** Kept in an optional subpath so core APIs never load mediabunny. */
export class MediabunnyAdapterFactory implements OptionalMediaAdapterFactory {
  readonly #audioBinding?: AudioDecoderBinding;

  constructor(audioBinding?: AudioDecoderBinding) {
    this.#audioBinding = audioBinding;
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
    return MediabunnyVideoDecoder.open(sourceId, input);
  }

  /**
   * Rejects with `TypeError` for an unsupported input or a missing resampler binding, and as
   * {@link MediabunnyAudioDecoder.open}.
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
    if (this.#audioBinding === undefined)
      throw new TypeError(
        "mediabunny audio needs alpha2/wasm: pass it to the MediabunnyAdapterFactory",
      );
    return MediabunnyAudioDecoder.open(sourceId, input, this.#audioBinding);
  }
}
