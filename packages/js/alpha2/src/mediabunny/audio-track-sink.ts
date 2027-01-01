import {
  type AudioSample,
  AudioSampleSink,
  type EncodedPacket,
  type InputAudioTrack,
  type PacketRetrievalOptions,
} from "mediabunny";
import type { AudioPacketBinding } from "../audio-binding.js";
import { chainedRuns } from "./chained-runs.js";
import { bufferBytes } from "./shared.js";
import { cutToEdit, type SoundEdit } from "./sound-edits.js";

interface SampleDecoder {
  decode(packet: EncodedPacket): void;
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

// mediabunny decodes these itself and gives each packet's samples at the packet's time.
const PCM = /^(?:pcm-|ulaw$|alaw$)/;

// Opus is not among them: its header declares what the first output lacks, and mediabunny adds that.
const UNDECLARED_DELAY: ReadonlySet<string> = new Set(["aac", "mp3"]);

const SHORTEST_JUMP_SECONDS = 1 / 500;

interface Jump {
  readonly atCountedSeconds: number;
  readonly shiftSeconds: number;
}

type PacketSeconds = (
  packet: EncodedPacket,
  previous: EncodedPacket | undefined,
) => number;

class PacketJumps {
  readonly #secondsOf: PacketSeconds;
  #jumps: Jump[] = [];
  readonly #everyPacket: boolean;
  #previous: EncodedPacket | undefined;
  #endSeconds: number | undefined;
  #shiftSeconds = 0;

  constructor(secondsOf: PacketSeconds, everyPacket: boolean) {
    this.#secondsOf = secondsOf;
    this.#everyPacket = everyPacket;
  }

  add(packet: EncodedPacket): void {
    const { timestamp } = packet;
    const previous = this.#previous;
    const seconds = this.#secondsOf(packet, previous);
    this.#previous = packet;
    if (seconds === 0) return;
    const end = this.#endSeconds ?? timestamp;
    const ahead = timestamp - end;
    // mediabunny gives every frame of a laced Matroska block the block's time.
    const isTimed = timestamp !== previous?.timestamp;
    if (
      !isTimed ||
      ahead === 0 ||
      (!this.#everyPacket &&
        Math.abs(ahead) < Math.max(seconds, SHORTEST_JUMP_SECONDS))
    ) {
      this.#endSeconds = end + seconds;
      return;
    }
    const atCountedSeconds = end - this.#shiftSeconds;
    this.#shiftSeconds += ahead;
    this.#jumps.push({ atCountedSeconds, shiftSeconds: this.#shiftSeconds });
    this.#endSeconds = timestamp + seconds;
  }

  next(): Jump | undefined {
    return this.#jumps[0];
  }

  pass(): void {
    this.#jumps.shift();
  }

  restart(): void {
    this.#jumps = [];
    this.#previous = undefined;
    this.#endSeconds = undefined;
    this.#shiftSeconds = 0;
  }
}

// Vorbis I, 4.3.1 and 4.3.8: a packet adds a quarter of its own block and of the one before, and
// only a long block says how long that one is.
function vorbisPacketSeconds(
  afterAnEqual: (packet: EncodedPacket) => number,
  headers: Uint8Array,
  sampleRate: number,
): PacketSeconds {
  const comment = headers.subarray(2);
  const identification = 3 + comment.findIndex((size) => size < 255);
  const exponents = headers[identification + 28] ?? 0;
  const [short, long] = [exponents & 15, exponents >> 4].map(
    (exponent) => 2 ** exponent / sampleRate,
  );
  const isLong = (packet: EncodedPacket): boolean =>
    afterAnEqual(packet) > (short * 3) / 4;
  return (packet, previous) => {
    if (previous === undefined) return 0;
    return isLong(previous) && !isLong(packet)
      ? (short + long) / 4
      : afterAnEqual(packet);
  };
}

// Chrome counts the times of its outputs on from the first packet, across a pause in the packets'
// times.
class SoundAtItsPackets {
  readonly #jumps: PacketJumps;
  readonly #leavesOutDelay: boolean;
  readonly #onSample: OnSample;
  #first: AudioSample | undefined;
  #endSeconds: number | undefined;
  #shiftSeconds = 0;

  constructor(jumps: PacketJumps, leavesOutDelay: boolean, onSample: OnSample) {
    this.#jumps = jumps;
    this.#leavesOutDelay = leavesOutDelay;
    this.#onSample = onSample;
  }

  take(sample: AudioSample): void {
    if (this.#endSeconds !== undefined) {
      this.#place(sample);
      return;
    }
    const first = this.#first;
    if (first === undefined && this.#leavesOutDelay) {
      this.#first = sample;
      return;
    }
    this.#first = undefined;
    if (first === undefined) {
      this.#endSeconds = sample.timestamp;
    } else {
      // WebKit's decoders leave their own delay out of the first output after a start and keep the
      // packet's time on it.
      this.#endSeconds =
        first.timestamp + Math.max(0, sample.duration - first.duration);
      this.#place(first);
    }
    this.#place(sample);
  }

  #place(sample: AudioSample): void {
    const { sampleRate, numberOfFrames } = sample;
    const start = this.#endSeconds ?? sample.timestamp;
    this.#endSeconds = start + numberOfFrames / sampleRate;
    const give = (part: AudioSample, from: number): void => {
      const seconds = start + from / sampleRate + this.#shiftSeconds;
      part.setTimestamp(Math.round(seconds * sampleRate) / sampleRate);
      this.#onSample(part);
    };
    let given = 0;
    for (;;) {
      const jump = this.#jumps.next();
      const cut =
        jump === undefined
          ? numberOfFrames
          : Math.round((jump.atCountedSeconds - start) * sampleRate);
      if (jump === undefined || cut >= numberOfFrames) break;
      if (cut > given) {
        give(sample.trim(given, cut), given);
        given = cut;
      }
      this.#shiftSeconds = jump.shiftSeconds;
      this.#jumps.pass();
    }
    if (given === 0) {
      give(sample, 0);
      return;
    }
    const rest = sample.trim(given);
    sample.close();
    give(rest, given);
  }

  flushed(): void {
    const first = this.#first;
    this.#first = undefined;
    if (first !== undefined) {
      this.#endSeconds = first.timestamp;
      this.#place(first);
    }
    this.#endSeconds = undefined;
    this.#shiftSeconds = 0;
    this.#jumps.restart();
  }

  closed(): void {
    this.#first?.close();
    this.#first = undefined;
  }
}

/**
 * mediabunny's `AudioSampleSink`, with every sample at the time its packet declares: also after a
 * pause in the packet times, and where the browser's decoder leaves its own delay out of what it
 * gives first. `samples` also plays every edit of a track with several.
 */
export class AudioTrackSink extends AudioSampleSink {
  readonly #track: InputAudioTrack;
  readonly #binding: AudioPacketBinding | undefined;
  readonly #edits: readonly SoundEdit[];
  readonly #everyPacket: boolean;

  /**
   * Reads the samples of `track`. `binding`, the `alpha2/wasm` module, tells how long a packet
   * lasts; without it, and for a codec it does not know, the container's durations do, which can
   * hide a pause. `edits` are what {@link readSoundEdits} gives for the track. With `everyPacket`
   * the samples of each packet are at its time, which may leave small gaps and overlaps between
   * them; without it, samples follow each other until a packet is further off than its own length.
   */
  constructor(
    track: InputAudioTrack,
    binding?: AudioPacketBinding,
    edits: readonly SoundEdit[] = [],
    everyPacket = false,
  ) {
    super(track);
    this.#track = track;
    this.#binding = binding;
    this.#edits = edits;
    this.#everyPacket = everyPacket;
  }

  override samples(
    startTimestamp = -Infinity,
    endTimestamp = Infinity,
    options?: PacketRetrievalOptions,
  ): AsyncGenerator<AudioSample, void, unknown> {
    if (this.#edits.length === 0)
      return super.samples(startTimestamp, endTimestamp, options);
    const left = this.#edits.filter(
      ({ startSeconds, endSeconds }) =>
        endSeconds > startTimestamp && startSeconds < endTimestamp,
    );
    return chainedRuns(async (index) => {
      const edit = left[index];
      if (edit === undefined) return null;
      const { startSeconds, endSeconds, laterSeconds } = edit;
      const from =
        startTimestamp > startSeconds
          ? startTimestamp
          : startSeconds - (await this.#prerollSeconds());
      return {
        samples: super.samples(
          from - laterSeconds,
          Math.min(endTimestamp, endSeconds) - laterSeconds,
          options,
        ),
        place: (sample) => cutToEdit(sample, edit),
      };
    });
  }

  async #prerollSeconds(): Promise<number> {
    const codec = await this.#track.getCodec();
    const config = await this.#track.getDecoderConfig();
    return (
      this.#binding?.audioSeekPreroll(
        codec ?? undefined,
        bufferBytes(config?.description) ?? undefined,
        this.#track.sampleRate,
      ) ?? 0
    );
  }

  // mediabunny's sinks make their decoder through this method, which its typings leave out.
  async _createDecoder(
    onSample: OnSample,
    onError: (error: unknown) => unknown,
  ): Promise<SampleDecoder> {
    const base = AudioSampleSink.prototype as unknown as DecoderSource;
    const codec = await this.#track.getCodec();
    if (codec === null || (PCM.test(codec) && !this.#everyPacket))
      return base._createDecoder.call(this, onSample, onError);
    const jumps = new PacketJumps(
      await this.#packetSeconds(codec),
      this.#everyPacket,
    );
    const outputs = new SoundAtItsPackets(
      jumps,
      UNDECLARED_DELAY.has(codec),
      onSample,
    );
    const decoder = await base._createDecoder.call(
      this,
      (sample) => outputs.take(sample),
      onError,
    );
    const decode = decoder.decode.bind(decoder);
    const flush = decoder.flush.bind(decoder);
    const close = decoder.close.bind(decoder);
    decoder.decode = (packet) => {
      jumps.add(packet);
      decode(packet);
    };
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

  async #packetSeconds(codec: string): Promise<PacketSeconds> {
    const binding = this.#binding;
    if (binding === undefined) return ({ duration }) => duration;
    const config = await this.#track.getDecoderConfig();
    const description = bufferBytes(config?.description) ?? new Uint8Array(0);
    const { sampleRate, numberOfChannels } = this.#track;
    const seconds = ({ data, duration }: EncodedPacket): number =>
      binding.audioPacketSeconds(
        codec,
        description,
        sampleRate,
        numberOfChannels,
        data,
      ) ?? duration;
    return codec === "vorbis"
      ? vorbisPacketSeconds(seconds, description, sampleRate)
      : seconds;
  }
}
