import {
  type EncodedPacket,
  EncodedPacketSink,
  type InputVideoTrack,
  type PacketRetrievalOptions,
  VideoSampleSink,
  type VideoSinkDecoderOptions,
} from "mediabunny";

// H.264 pictures shown before an open-GOP keyframe need pictures before it. Firefox drops them, and
// mediabunny, which hands packet times to samples in order, then stamps every later one too early.
class PacketsWithoutLeadingPictures extends EncodedPacketSink {
  override async *packets(
    start?: EncodedPacket,
    end?: EncodedPacket,
    options?: PacketRetrievalOptions,
  ): AsyncGenerator<EncodedPacket, void, unknown> {
    let shownFrom = start?.timestamp ?? -Infinity;
    for await (const packet of super.packets(start, end, options)) {
      if (packet.type === "key" && packet.timestamp > shownFrom)
        shownFrom = -Infinity;
      if (packet.timestamp >= shownFrom) yield packet;
    }
  }
}

export class PictureSink extends VideoSampleSink {
  readonly #track: InputVideoTrack;

  constructor(track: InputVideoTrack, options?: VideoSinkDecoderOptions) {
    super(track, options);
    this.#track = track;
  }

  // mediabunny's sinks read packets through this method, which its typings leave out.
  _createPacketSink(): EncodedPacketSink {
    return this.#track.codec === "avc"
      ? new PacketsWithoutLeadingPictures(this.#track)
      : new EncodedPacketSink(this.#track);
  }
}
