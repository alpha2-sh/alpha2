import {
  ALL_FORMATS,
  type Input,
  type InputFormat,
  MPEG_TS,
  MpegTsInputFormat,
} from "mediabunny";

// ISO/IEC 13818-1, 2.4.3.7: a presentation time has 33 bits and counts 90 kHz.
const WRAP = 2 ** 33;
// mediabunny counts a stream that starts in the last minute before its clock wraps from below zero.
const COUNTED_BELOW_ZERO = WRAP - 60 * 90_000;

interface TimedDemuxer {
  normalizeTimestamp(timestamp: number): number;
}

interface DemuxerSource {
  _createDemuxer(input: Input): TimedDemuxer;
}

class WrappingTransportStream extends MpegTsInputFormat {
  // mediabunny makes a format's demuxer through this method, which its typings leave out.
  _createDemuxer(input: Input): TimedDemuxer {
    const base = MpegTsInputFormat.prototype as unknown as DemuxerSource;
    const demuxer = base._createDemuxer.call(this, input);
    const counted = demuxer.normalizeTimestamp.bind(demuxer);
    let first: number | undefined;
    demuxer.normalizeTimestamp = (timestamp) => {
      first ??= timestamp;
      return counted(timestamp) + (first >= COUNTED_BELOW_ZERO ? WRAP : 0);
    };
    return demuxer;
  }
}

/**
 * Every format mediabunny reads, for an `Input` whose times are those of the other alpha2 hosts: a
 * transport stream whose clock wraps keeps the times it states, counted on past the wrap.
 */
export const INPUT_FORMATS: InputFormat[] = ALL_FORMATS.map((format) =>
  format === MPEG_TS ? new WrappingTransportStream() : format,
);
