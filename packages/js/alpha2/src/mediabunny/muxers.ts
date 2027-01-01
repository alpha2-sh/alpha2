import { WavOutputFormat } from "mediabunny";
import { isPcmAudioCodec } from "../containers.js";
import {
  defaultChannelMask,
  type WavShape,
  wavHeader,
  wavPadBytes,
} from "../wav-header.js";

interface WaveMuxer {
  readonly mutex: { acquire(): Promise<() => void> };
  readonly writer: {
    seek(position: number): void;
    write(data: Uint8Array): void;
  };
  readonly dataSize: number;
  writeHeader(
    track: { readonly source: { readonly _codec: string } },
    config: { readonly numberOfChannels: number; readonly sampleRate: number },
  ): void;
  finalize(): Promise<void>;
}

interface WaveMuxerSource {
  _createMuxer(...output: unknown[]): WaveMuxer;
}

export function wavOutputFormat(): WavOutputFormat {
  const format = new WavOutputFormat();
  const source = format as unknown as WaveMuxerSource;
  const createMuxer = source._createMuxer.bind(format);
  source._createMuxer = (...output) => {
    const muxer = createMuxer(...output);
    let shape: WavShape | undefined;
    muxer.writeHeader = (
      { source: { _codec: codec } },
      { numberOfChannels: channels, sampleRate },
    ) => {
      if (!isPcmAudioCodec(codec))
        throw new TypeError(`a WAV export holds PCM, not ${codec}`);
      const channelMask = defaultChannelMask(channels);
      shape = { codec, sampleRate, channels, channelMask };
      muxer.writer.write(wavHeader(shape, 0));
    };
    muxer.finalize = async () => {
      const release = await muxer.mutex.acquire();
      try {
        if (shape === undefined)
          throw new Error("a WAV export got no audio to write");
        const pad = wavPadBytes(muxer.dataSize);
        if (pad > 0) muxer.writer.write(new Uint8Array(pad));
        muxer.writer.seek(0);
        muxer.writer.write(wavHeader(shape, muxer.dataSize));
      } finally {
        release();
      }
    };
    return muxer;
  };
  return format;
}
