use alpha2_time::TICKS_PER_SECOND;

use super::layout::{SpectralBandReplication, aac_config, aac_spectral_band_replication};
use crate::AudioCodec;

/// How much sound an audio decoder decodes before a seek target, as [`audio_seek_preroll`] says.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SeekPreroll {
    /// Samples per channel.
    pub samples: u32,
    /// The rate they are counted at.
    pub rate: u32,
}

impl SeekPreroll {
    /// The time it covers, rounded up, in ticks.
    #[must_use]
    pub fn ticks(self) -> i64 {
        let ticks = u128::from(self.samples) * u128::from(TICKS_PER_SECOND.unsigned_abs());
        i64::try_from(ticks.div_ceil(u128::from(self.rate.max(1)))).unwrap_or(i64::MAX)
    }
}

/// How far before a seek target a decoder starts so that the samples from the target on are the
/// ones of a straight decode. `config` is the codec's `AudioSpecificConfig` and `rate` the coded
/// sample rate, which a config names itself.
///
/// It is never under 100 ms: a decoder resumed one frame early still differs from a straight decode
/// by up to about 1e-4 for the next frames.
#[must_use]
pub fn audio_seek_preroll(codec: &AudioCodec, config: Option<&[u8]>, rate: u32) -> SeekPreroll {
    let rate = rate.max(1);
    let (samples, rate) = match codec {
        AudioCodec::Aac => aac(config, rate),
        // A frame's 36 subband steps overlap less than one frame of the 512-sample window
        // (ISO/IEC 11172-3 2.4.3.2).
        AudioCodec::Mp2 => (1_152, rate),
        AudioCodec::Mp3 => (mp3(rate), rate),
        // RFC 7845 section 4.6 asks for at least 80 ms, but the decoder converges slowly: the
        // target's samples are still 2e-2 off from 100 ms, 1e-4 from 250 ms and under 1e-6 from
        // 400 ms.
        AudioCodec::Opus => (19_200, 48_000),
        // A packet's window overlaps the previous packet's, and blocks reach 8192 samples
        // (Vorbis I specification 4.2.2).
        AudioCodec::Vorbis => (8_192, rate),
        // Each block's MDCT overlaps the previous block's; a frame is 1536 samples (ATSC A/52).
        AudioCodec::Ac3 | AudioCodec::Eac3 => (1_536, rate),
        // The core's QMF history spans less than one frame of at most 4096 samples
        // (ETSI TS 102 114).
        AudioCodec::Dts => (4_096, rate),
        AudioCodec::Pcm(_) | AudioCodec::Flac | AudioCodec::Alac | AudioCodec::Other(_) => {
            (0, rate)
        }
    };
    SeekPreroll {
        samples: samples.max(rate.div_ceil(10)),
        rate,
    }
}

fn aac(config: Option<&[u8]>, rate: u32) -> (u32, u32) {
    let (core_frame, core_rate) = config.and_then(aac_config).map_or((1_024, rate), |config| {
        (config.core_frame, config.core_rate)
    });
    let frames = match aac_spectral_band_replication(config) {
        // Each frame's IMDCT output is overlap-added with the previous frame's (ISO/IEC 14496-3
        // 4.6.11).
        SpectralBandReplication::Absent => 1,
        // The treble and the stereo picture start at a header that encoders repeat: Apple's every
        // 23 frames, the one of parametric stereo a frame before the one of SBR. Two rounds of it.
        SpectralBandReplication::Signalled | SpectralBandReplication::Possible => 46,
    };
    (frames * core_frame, core_rate)
}

/// `main_data_begin` reaches back up to 511 bytes in MPEG-1 and 255 in MPEG-2 and 2.5 (ISO/IEC
/// 11172-3 2.4.2.7, 13818-3 2.4.1.7), counted over main data only: a frame of the lowest bit rate
/// without its header, checksum and side information, which is 38 bytes in MPEG-1 stereo and 15 in
/// MPEG-2 mono, the only MPEG-2 frame of that rate with room for main data. Two frames more give the
/// first main data a frame of filterbank overlap.
fn mp3(rate: u32) -> u32 {
    let (reservoir, lowest_frame, overhead, samples) = if rate >= 32_000 {
        (511_u32, 144 * 32_000 / rate, 38, 1_152)
    } else {
        (255, 72 * 8_000 / rate, 15, 576)
    };
    let main_data = lowest_frame.saturating_sub(overhead).max(1);
    (reservoir.div_ceil(main_data) + 2) * samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mp3_starts_before_the_bit_reservoir_at_the_lowest_bit_rate() {
        for (rate, samples) in [
            (48_000, 11 * 1_152),
            (44_100, 10 * 1_152),
            (32_000, 7 * 1_152),
            (24_000, 31 * 576),
            (22_050, 26 * 576),
            (16_000, 15 * 576),
            (12_000, 10 * 576),
            (11_025, 9 * 576),
            (8_000, 7 * 576),
        ] {
            assert_eq!(
                audio_seek_preroll(&AudioCodec::Mp3, None, rate),
                SeekPreroll { samples, rate },
                "{rate} Hz"
            );
        }
    }

    #[test]
    fn aac_starts_a_frame_early_or_two_rounds_of_headers_where_sbr_is_not_ruled_out() {
        let aac = |config, rate| audio_seek_preroll(&AudioCodec::Aac, config, rate);
        let preroll = |samples, rate| SeekPreroll { samples, rate };
        assert_eq!(aac(Some(&[0x11, 0x90]), 48_000), preroll(4_800, 48_000));
        let long = preroll(46 * 1_024, 24_000);
        assert_eq!(aac(Some(&[0x2b, 0x11, 0x88]), 48_000), long);
        assert_eq!(aac(Some(&[0x13, 0x10]), 24_000), long);
        assert_eq!(aac(None, 24_000), long);
        assert_eq!(aac(None, 44_100), preroll(46 * 1_024, 44_100));
        let ruled_out = [0x13, 0x10, 0x56, 0xe5, 0x00];
        assert_eq!(aac(Some(&ruled_out), 24_000), preroll(2_400, 24_000));
        let ruled_out = [0x15, 0x90, 0x56, 0xe5, 0x00];
        assert_eq!(aac(Some(&ruled_out), 8_000), preroll(1_024, 8_000));
        let short = [0x2b, 0x11, 0x8a, 0x00];
        assert_eq!(aac(Some(&short), 48_000), preroll(46 * 960, 24_000));
    }

    #[test]
    fn every_codec_starts_at_least_a_tenth_of_a_second_early() {
        let codecs = [
            AudioCodec::Aac,
            AudioCodec::Mp2,
            AudioCodec::Mp3,
            AudioCodec::Opus,
            AudioCodec::Vorbis,
            AudioCodec::Flac,
            AudioCodec::Alac,
            AudioCodec::Ac3,
            AudioCodec::Eac3,
            AudioCodec::Dts,
        ];
        for codec in codecs {
            for rate in [0, 1, 8_000, 11_025, 44_100, 48_000, 192_000, u32::MAX] {
                let preroll = audio_seek_preroll(&codec, None, rate);
                assert!(preroll.ticks() >= TICKS_PER_SECOND / 10, "{codec:?} {rate}");
            }
        }
        let vorbis = audio_seek_preroll(&AudioCodec::Vorbis, None, 48_000);
        assert_eq!((vorbis.samples, vorbis.ticks()), (8_192, 20_480));
        assert_eq!(
            audio_seek_preroll(&AudioCodec::Opus, None, 48_000).ticks(),
            48_000
        );
    }
}
