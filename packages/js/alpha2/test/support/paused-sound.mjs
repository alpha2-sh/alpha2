import {
  ALL_FORMATS,
  BufferSource,
  BufferTarget,
  EncodedAudioPacketSource,
  EncodedPacketSink,
  Input,
  MkvOutputFormat,
  Mp4OutputFormat,
  Output,
  WebMOutputFormat,
} from "mediabunny";

const FORMATS = {
  mkv: MkvOutputFormat,
  mp4: Mp4OutputFormat,
  webm: WebMOutputFormat,
};

/**
 * The sound of `bytes` packed anew as `container`, with the packets from the middle one on
 * `pauseSeconds` later. `cutSeconds` is where the packets before it end.
 */
export async function pausedSound(bytes, container, pauseSeconds) {
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryAudioTrack();
    const packets = [];
    for await (const packet of new EncodedPacketSink(track).packets())
      packets.push(packet);
    const middle = Math.floor(packets.length / 2);
    const output = new Output({
      format: new FORMATS[container](),
      target: new BufferTarget(),
    });
    const source = new EncodedAudioPacketSource(await track.getCodec());
    output.addAudioTrack(source);
    await output.start();
    const decoderConfig = await track.getDecoderConfig();
    for (const [index, packet] of packets.entries())
      await source.add(
        index < middle
          ? packet
          : packet.clone({ timestamp: packet.timestamp + pauseSeconds }),
        { decoderConfig },
      );
    await output.finalize();
    return {
      file: output.target.buffer,
      packetsBefore: middle,
      cutSeconds: packets[middle].timestamp,
      endSeconds: packets.at(-1).timestamp,
    };
  } finally {
    input.dispose();
  }
}
