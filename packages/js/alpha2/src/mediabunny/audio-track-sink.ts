import {
  type AudioSample,
  AudioSampleSink,
  type InputAudioTrack,
} from "mediabunny";

interface SampleDecoder {
  flush(): Promise<void>;
  close(): void;
}

type OnSample = (sample: AudioSample) => unknown;

interface DecoderSource {
  _createDecoder(
    onSample: OnSample,
    onError: (error: unknown) => unknown,
  ): Promise<SampleDecoder>;
}

// Opus is not among them: its header declares what the first output lacks, and mediabunny adds that.
const UNDECLARED_DELAY: ReadonlySet<string> = new Set(["aac", "mp3"]);

// WebKit's decoders leave their own delay out of the first output after a start and keep the
// packet's time on it, and mediabunny counts every later time on from there.
class FirstOutputAtItsPacketEnd {
  readonly #onSample: OnSample;
  #first: AudioSample | undefined;
  #started = false;
  #missing = 0;
  #end = 0;

  constructor(onSample: OnSample) {
    this.#onSample = onSample;
  }

  take(sample: AudioSample): void {
    if (!this.#started) {
      this.#started = true;
      this.#first = sample;
      return;
    }
    const first = this.#first;
    if (first !== undefined) {
      this.#missing = Math.max(0, sample.duration - first.duration);
      this.#end = first.timestamp;
      this.#first = undefined;
      this.#pass(first);
    }
    this.#pass(sample);
  }

  #pass(sample: AudioSample): void {
    const { timestamp, duration } = sample;
    if (Math.abs(timestamp - this.#end) > 1.5 / sample.sampleRate)
      this.#missing = 0;
    this.#end = timestamp + duration;
    if (this.#missing > 0) sample.setTimestamp(timestamp + this.#missing);
    this.#onSample(sample);
  }

  flushed(): void {
    const first = this.#first;
    this.#first = undefined;
    this.#started = false;
    this.#missing = 0;
    if (first !== undefined) this.#onSample(first);
  }

  closed(): void {
    this.#first?.close();
    this.#first = undefined;
  }
}

/**
 * mediabunny's `AudioSampleSink`, with every sample at the time its packet declares, also where the
 * browser's decoder leaves its own delay out of what it gives first.
 */
export class AudioTrackSink extends AudioSampleSink {
  readonly #track: InputAudioTrack;

  /** Reads the samples of `track`. */
  constructor(track: InputAudioTrack) {
    super(track);
    this.#track = track;
  }

  // mediabunny's sinks make their decoder through this method, which its typings leave out.
  async _createDecoder(
    onSample: OnSample,
    onError: (error: unknown) => unknown,
  ): Promise<SampleDecoder> {
    const base = AudioSampleSink.prototype as unknown as DecoderSource;
    const codec = await this.#track.getCodec();
    if (codec === null || !UNDECLARED_DELAY.has(codec))
      return base._createDecoder.call(this, onSample, onError);
    const outputs = new FirstOutputAtItsPacketEnd(onSample);
    const decoder = await base._createDecoder.call(
      this,
      (sample) => outputs.take(sample),
      onError,
    );
    const flush = decoder.flush.bind(decoder);
    const close = decoder.close.bind(decoder);
    decoder.flush = async () => {
      await flush();
      outputs.flushed();
    };
    decoder.close = () => {
      outputs.closed();
      close();
    };
    return decoder;
  }
}
