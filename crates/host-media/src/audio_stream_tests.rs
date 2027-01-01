use std::collections::VecDeque;
use std::time::Duration;

use alpha2_container::{AudioTrack, DemuxError, TrackId, TrackKind};
use bytes::Bytes;

use super::*;

/// Stereo s16 PCM packets at 48 kHz: `(pts, samples, discard)`; sample `n` of the file is
/// `n % 1000` in both channels, and `(n + 500) % 1000` in the packets at the `hidden` indices.
struct Pcm {
    tracks: Vec<TrackInfo>,
    packets: Vec<(i64, usize, (u32, u32))>,
    hidden: Vec<usize>,
    next: usize,
}

fn pcm(packets: &[(i64, usize, (u32, u32))]) -> Box<dyn ContainerReader> {
    pcm_primed(packets, 0)
}

/// [`pcm`] of a track that declares `priming` samples of priming.
fn pcm_primed(packets: &[(i64, usize, (u32, u32))], priming: u32) -> Box<dyn ContainerReader> {
    pcm_with(packets, priming, &[])
}

fn pcm_with(
    packets: &[(i64, usize, (u32, u32))],
    priming: u32,
    hidden: &[usize],
) -> Box<dyn ContainerReader> {
    Box::new(pcm_at(48_000, packets, priming, hidden))
}

fn pcm_at(
    timescale: u32,
    packets: &[(i64, usize, (u32, u32))],
    priming: u32,
    hidden: &[usize],
) -> Pcm {
    Pcm {
        tracks: vec![TrackInfo {
            id: TrackId(1),
            kind: TrackKind::Audio,
            timescale,
            duration: None,
            language: Some("eng".into()),
            title: None,
            default: true,
            enabled: true,
            video: None,
            audio: Some(AudioTrack {
                codec: AudioCodec::Pcm(PcmFormat {
                    bits: 16,
                    float: false,
                    big_endian: false,
                    signed: true,
                }),
                codec_private: Bytes::new(),
                sample_rate: 48_000,
                channels: 2,
                speakers: None,
                bits_per_sample: Some(16),
                priming,
                seek_preroll: None,
            }),
        }],
        packets: packets.to_vec(),
        hidden: hidden.to_vec(),
        next: 0,
    }
}

impl Pcm {
    fn stated(&self, sample: i64) -> i64 {
        let timescale = i64::from(self.tracks[0].timescale);
        if timescale == 48_000 {
            return sample;
        }
        (2 * sample * timescale + 48_000).div_euclid(96_000)
    }
}

impl ContainerReader for Pcm {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn seek(
        &mut self,
        _track: alpha2_container::TrackId,
        pts: i64,
    ) -> Result<Option<i64>, DemuxError> {
        self.next = self
            .packets
            .iter()
            .rposition(|packet| self.stated(packet.0) <= pts)
            .unwrap_or(0);
        Ok(self
            .packets
            .get(self.next)
            .map(|packet| self.stated(packet.0)))
    }

    fn next_packet(
        &mut self,
        track: alpha2_container::TrackId,
    ) -> Result<Option<Packet>, DemuxError> {
        let Some(&(pts, samples, discard)) = self.packets.get(self.next) else {
            return Ok(None);
        };
        let hidden = self.hidden.contains(&self.next);
        self.next += 1;
        let mut data = Vec::with_capacity(samples * 4);
        for index in 0..samples {
            let value = i16::try_from(
                pts.wrapping_add(i64::try_from(index).expect("small"))
                    .wrapping_add(if hidden { 500 } else { 0 })
                    .rem_euclid(1000),
            )
            .expect("small");
            data.extend_from_slice(&value.to_le_bytes());
            data.extend_from_slice(&value.to_le_bytes());
        }
        let stated = self.stated(pts);
        Ok(Some(Packet {
            track,
            pts: stated,
            dts: stated,
            duration: self.stated(i64::try_from(samples).expect("small")),
            keyframe: true,
            data: Bytes::from(data),
            discard,
            hidden,
            description: 0,
        }))
    }
}

fn open(packets: &[(i64, usize, (u32, u32))], rate: u32) -> AudioStream {
    AudioStream::open(
        pcm(packets),
        0,
        Arc::new(WithPcm(PcmOnly)),
        rate,
        DecodePolicy::Strict,
    )
    .expect("open")
}

fn linear(stream: &mut AudioStream) -> (i64, Vec<f32>) {
    let cancel = CancelToken::default();
    let mut start = None;
    let mut samples = Vec::new();
    while let Some(block) = stream.next_block(&cancel).expect("block") {
        let first = *start.get_or_insert(block.start_sample);
        assert_eq!(
            block.start_sample,
            first + i64::try_from(samples.len()).expect("small"),
            "contiguous"
        );
        samples.extend_from_slice(&block.channels[0]);
    }
    (start.expect("audio"), samples)
}

fn value(sample: i64) -> f32 {
    f32::from(i16::try_from(sample.rem_euclid(1000)).expect("small")) / 32_768.0
}

fn packets(from: i64, count: i64) -> Vec<(i64, usize, (u32, u32))> {
    (0..count)
        .map(|index| (from + index * 1024, 1024, (0, 0)))
        .collect()
}

#[test]
fn samples_sit_at_their_packets_time_and_skip_samples_are_dropped() {
    let mut stream = open(&packets(4_944, 10), 48_000);
    let (start, samples) = linear(&mut stream);
    assert_eq!(start, 4_944);
    assert_eq!(samples.len(), 10_240);
    assert_eq!(samples[0], value(4_944));
    assert_eq!(stream.speakers(), SpeakerLayout::STEREO);
    // A priming packet before zero whose samples are all skipped, then the rest.
    let mut primed = packets(0, 4);
    primed.insert(0, (-1_024, 1_024, (1_024, 0)));
    primed[4].2 = (0, 24);
    let (start, samples) = linear(&mut open(&primed, 48_000));
    assert_eq!(start, 0);
    assert_eq!(samples.len(), 4_096 - 24);
    // Priming of two packets, skipped from the first: the rest goes on into the second.
    let mut primed = packets(0, 4);
    primed.insert(0, (-1_024, 1_024, (0, 0)));
    primed.insert(0, (-2_048, 1_024, (2_048, 0)));
    let (start, samples) = linear(&mut open(&primed, 48_000));
    assert_eq!(start, 0);
    assert_eq!(samples.len(), 4_096);
    assert_eq!(samples[0], value(0));
}

fn open_hidden(packets: &[(i64, usize, (u32, u32))], hidden: &[usize]) -> AudioStream {
    AudioStream::open(
        pcm_with(packets, 0, hidden),
        0,
        Arc::new(WithPcm(PcmOnly)),
        48_000,
        DecodePolicy::Strict,
    )
    .expect("open")
}

#[test]
fn a_hidden_chunk_sharing_the_time_of_a_shown_one_is_dropped() {
    let shared = [
        (0, 1_024, (0, 0)),
        (1_024, 1_024, (0, 0)),
        (1_024, 1_024, (0, 0)),
        (2_048, 1_024, (0, 0)),
    ];
    for hidden in [2, 1] {
        let mut stream = open_hidden(&shared, &[hidden]);
        let (start, samples) = linear(&mut stream);
        let diagnostics = &stream.recovery().diagnostics;
        assert_eq!(
            (
                start,
                samples.len(),
                diagnostics.audio_gaps.len(),
                diagnostics.audio_overlaps.len()
            ),
            (0, 3_072, 0, 0),
            "hidden packet {hidden}: start, samples, gaps, overlaps"
        );
        assert!(
            (0..3_072_i64)
                .zip(&samples)
                .all(|(at, sample)| sample.to_bits() == value(at).to_bits()),
            "hidden packet {hidden}"
        );
    }
}

#[test]
fn hidden_priming_chunks_carry_their_skip_samples_into_the_first_shown_one() {
    let mut primed = packets(2_688, 6);
    primed[0].2 = (2_112, 0);
    let mut stream = open_hidden(&primed, &[0, 1]);
    let (start, samples) = linear(&mut stream);
    assert_eq!(start, 4_800);
    assert_eq!(samples.len(), 6 * 1_024 - 2_112);
    assert_eq!(samples[0], value(4_800));
}

#[test]
fn skip_samples_longer_than_their_packet_continue_into_the_next() {
    // 2112 samples of priming over 1024-sample packets, all on the first one.
    let mut primed = packets(-2_112, 6);
    primed[0].2 = (2_112, 0);
    let (start, samples) = linear(&mut open(&primed, 48_000));
    assert_eq!(start, 0);
    assert_eq!(samples.len(), 6 * 1_024 - 2_112);
    assert_eq!(samples[0], value(0));
}

#[test]
fn a_timestamp_gap_is_silence_and_an_overlap_is_dropped() {
    let mut gapped = packets(0, 2);
    gapped.extend(packets(4_096, 2));
    gapped.push((6_000, 1_024, (0, 0)));
    gapped.push((5_120, 1_024, (0, 0)));
    let mut stream = open(&gapped, 48_000);
    let (start, samples) = linear(&mut stream);
    assert_eq!(start, 0);
    assert!(samples[2_048..4_096].iter().all(|sample| *sample == 0.0));
    assert_eq!(samples[4_096], value(4_096));
    assert_eq!(samples[6_144], value(6_000));
    assert_eq!(samples[6_644], value(6_500));
    assert_eq!(samples.len(), 7_168);
    let diagnostics = &stream.recovery().diagnostics;
    assert_eq!(diagnostics.audio_gaps.len(), 1);
    assert_eq!(diagnostics.audio_overlaps.len(), 1);
}

#[test]
fn a_chunk_a_sample_off_its_expected_start_continues_without_a_gap() {
    let jittered = [
        (0, 1_024, (0, 0)),
        (1_025, 1_024, (0, 0)),
        (2_048, 1_024, (0, 0)),
    ];
    let mut stream = open(&jittered, 48_000);
    let (start, samples) = linear(&mut stream);
    let diagnostics = &stream.recovery().diagnostics;
    assert_eq!(
        (
            start,
            samples.len(),
            samples[1_024].to_bits() == value(1_025).to_bits(),
            diagnostics.audio_gaps.len(),
            diagnostics.audio_overlaps.len()
        ),
        (0, 3_072, true, 0, 0),
        "start, samples, second chunk continuing at 1024, gaps, overlaps"
    );
}

#[test]
fn a_seek_starts_at_its_sample_with_the_samples_a_linear_decode_gives() {
    let cancel = CancelToken::default();
    let mut stream = open(&packets(0, 40), 48_000);
    let (_, samples) = linear(&mut stream);
    for sample in [0_i64, 9_600, 30_002] {
        let time = MediaTime::from_ticks(sample * TICKS_PER_SECOND / 48_000);
        let block = stream.seek(time, &cancel).expect("seek");
        assert_eq!(block.start_sample, sample);
        let from = usize::try_from(sample).expect("small");
        assert_eq!(block.channels[0], samples[from..from + block.frames()]);
    }
    let late = open(&packets(4_800, 4), 48_000)
        .seek(MediaTime::ZERO, &cancel)
        .expect("seek");
    assert_eq!(late.start_sample, 4_800);
}

#[test]
fn packets_of_uneven_length_at_exact_times_are_read_in_place() {
    let mut from = 0;
    let uneven = [24_576, 25_600, 25_600, 24_576, 25_600, 25_600].map(|length: usize| {
        let packet = (from, length, (0, 0));
        from += i64::try_from(length).expect("small");
        packet
    });
    let mut stream = open(&uneven, 48_000);
    let (start, samples) = linear(&mut stream);
    assert_eq!((start, samples[0]), (0, value(0)));
    assert_eq!(i64::try_from(samples.len()), Ok(from));
    let block = stream
        .seek(MediaTime::from_seconds(1), &CancelToken::default())
        .expect("seek");
    assert_eq!(
        (block.start_sample, block.channels[0][0]),
        (48_000, value(48_000))
    );
}

#[test]
fn packets_of_uneven_length_at_rounded_times_are_read_in_place() {
    for lengths in [
        &[1_114, 1_115, 1_114, 1_115, 1_114, 1_115, 1_115][..],
        &[128, 576, 1_024, 1_024, 576],
    ] {
        let mut from = 0;
        let uneven = lengths.iter().cycle().map_while(|&length: &usize| {
            let packet = (from, length, (0, 0));
            from += i64::try_from(length).expect("small");
            (packet.0 < 20 * 48_000).then_some(packet)
        });
        let reader = pcm_at(1_000, &uneven.collect::<Vec<_>>(), 0, &[]);
        let backends = Arc::new(WithPcm(PcmOnly));
        let mut stream =
            AudioStream::open(Box::new(reader), 0, backends, 48_000, DecodePolicy::Strict)
                .expect("open");
        for start in 0..20 {
            let target = 1_237 + start * 46_021;
            let time = MediaTime::from_ticks(target * TICKS_PER_SECOND / 48_000);
            let block = stream.seek(time, &CancelToken::default()).expect("seek");
            assert_eq!(
                block.channels[0][0],
                value(block.start_sample),
                "{lengths:?} from {target}"
            );
        }
    }
}

#[test]
fn audio_is_resampled_to_the_project_rate() {
    let (start, samples) = linear(&mut open(&packets(48_000, 47), 44_100));
    assert_eq!(start, 44_100);
    let expected = 47 * 1024 * 44_100 / 48_000;
    assert!(
        samples.len().abs_diff(expected) <= 1,
        "{} of {expected}",
        samples.len()
    );
}

#[test]
fn codecs_without_a_session_are_refused() {
    let mut reader = pcm(&packets(0, 1));
    let tracks = reader.tracks().to_vec();
    let _ = reader.seek(tracks[0].id, 0);
    let error = PcmOnly.open(&TrackInfo {
        audio: Some(AudioTrack {
            codec: AudioCodec::Aac,
            ..tracks[0].audio.clone().expect("audio")
        }),
        ..tracks[0].clone()
    });
    assert!(matches!(error, Err(BackendError::Unsupported(_))));
}

#[test]
fn the_stream_takes_its_speakers_from_planes_in_another_layout() {
    let vorbis = alpha2_container::vorbis_order(6).expect("5.1");
    let native = SpeakerLayout::default_for(6).expect("5.1");
    let values = |planes: &[Vec<f32>]| planes.iter().map(|plane| plane[0]).collect::<Vec<_>>();
    // Vorbis 5.1 is FL FC FR BL BR LFE; native is FL FR FC LFE BL BR.
    let planes = (0_u8..6)
        .map(|plane| vec![f32::from(plane)])
        .collect::<Vec<_>>();
    assert_eq!(
        values(&select(planes.clone(), vorbis, native)),
        [0.0, 2.0, 1.0, 5.0, 3.0, 4.0]
    );
    // A 5.0 with side speakers from a decoder's 5.1 with back ones: the LFE goes.
    let side = SpeakerLayout::new(&[
        Speaker::FrontLeft,
        Speaker::FrontRight,
        Speaker::FrontCenter,
        Speaker::SideLeft,
        Speaker::SideRight,
    ])
    .expect("5.0");
    assert_eq!(
        values(&select(planes.clone(), native, side)),
        [0.0, 1.0, 2.0, 4.0, 5.0]
    );
    // Layouts without the stream's speakers leave the planes alone.
    let quad = SpeakerLayout::default_for(4).expect("4.0");
    assert_eq!(select(planes[..4].to_vec(), quad, native), planes[..4]);
}

#[test]
fn a_seek_whose_pre_roll_starts_within_the_priming_drops_only_samples_before_zero() {
    // 2048 samples of priming, marked on the first packet only, as containers mark it.
    let mut primed = packets(0, 8);
    primed.insert(0, (-1_024, 1_024, (0, 0)));
    primed.insert(0, (-2_048, 1_024, (2_048, 0)));
    let open = || {
        AudioStream::open(
            pcm_primed(&primed, 2_048),
            0,
            Arc::new(WithPcm(PcmOnly)),
            48_000,
            DecodePolicy::Strict,
        )
        .expect("open")
    };
    let (start, samples) = linear(&mut open());
    assert_eq!((start, samples[0]), (0, value(0)));
    let cancel = CancelToken::default();
    let mut stream = open();
    // The pre-roll reaches back into the second priming packet, which carries no skip-samples.
    let block = stream.seek(MediaTime::ZERO, &cancel).expect("seek");
    assert_eq!(block.start_sample, 0);
    assert_eq!(block.channels[0], samples[..block.frames()]);
}

#[test]
fn the_seek_pre_roll_follows_the_codec() {
    let audio = |codec, codec_private: &[u8], sample_rate, seek_preroll| AudioTrack {
        codec,
        codec_private: Bytes::copy_from_slice(codec_private),
        sample_rate,
        channels: 2,
        speakers: None,
        bits_per_sample: None,
        priming: 0,
        seek_preroll,
    };
    let ticks = |time: MediaTime| time.ticks();
    // At 48 kHz an AAC frame (2560 ticks) is under the shared 100 ms floor (12000 ticks); one
    // 1/48000 timestamp unit follows. HE-AAC starts 46 core frames early.
    let lc = audio(AudioCodec::Aac, &[0x11, 0x90], 48_000, None);
    assert_eq!(ticks(seek_preroll(&lc, 48_000, 48_000)), 12_000 + 3);
    let he = audio(AudioCodec::Aac, &[0x2b, 0x11, 0x88], 48_000, None);
    assert_eq!(ticks(seek_preroll(&he, 48_000, 48_000)), 46 * 5_120 + 3);
    // At 8 kHz one AAC-LC frame (1024 samples, 15360 ticks) is longer than the floor.
    let ruled_out = [0x15, 0x90, 0x56, 0xe5, 0x00];
    let low = audio(AudioCodec::Aac, &ruled_out, 8_000, None);
    assert_eq!(ticks(seek_preroll(&low, 8_000, 8_000)), 15_360 + 15);
    // Without the extension that rules SBR out, the stream may be HE-AAC.
    let low = audio(AudioCodec::Aac, &ruled_out[..2], 8_000, None);
    assert_eq!(ticks(seek_preroll(&low, 8_000, 8_000)), 46 * 15_360 + 15);
    // Opus: the container's pre-roll or 80 ms, at least 400 ms; a millisecond timestamp unit.
    let opus = audio(AudioCodec::Opus, &[], 48_000, Some(3_840));
    assert_eq!(ticks(seek_preroll(&opus, 1_000, 48_000)), 48_000 + 120);
    let opus = audio(AudioCodec::Opus, &[], 48_000, None);
    assert_eq!(ticks(seek_preroll(&opus, 1_000, 48_000)), 48_000 + 120);
    let opus = audio(AudioCodec::Opus, &[], 48_000, Some(24_000));
    assert_eq!(ticks(seek_preroll(&opus, 1_000, 48_000)), 60_000 + 120);
    // PCM needs nothing of its own, so the floor; resampling to 44.1 kHz reaches 18 source
    // samples back.
    let pcm = audio(
        AudioCodec::Pcm(PcmFormat {
            bits: 16,
            float: false,
            big_endian: false,
            signed: true,
        }),
        &[],
        48_000,
        None,
    );
    assert_eq!(ticks(seek_preroll(&pcm, 48_000, 48_000)), 12_000 + 3);
    assert_eq!(ticks(seek_preroll(&pcm, 48_000, 44_100)), 12_000 + 3 + 45);
}

#[test]
fn a_timestamp_beyond_the_audio_range_is_corruption() {
    let beyond = ((1_i64 << 31) + 1) * 48_000;
    for (pts, discard) in [
        (i64::MIN + 10, (0, 0)),
        (i64::MAX - 1, (512, 0)),
        (beyond, (0, 0)),
        (-beyond, (0, 0)),
    ] {
        let mut stream = open(&[(0, 1_024, (0, 0)), (pts, 1_024, discard)], 48_000);
        let cancel = CancelToken::default();
        let failed = loop {
            match stream.next_block(&cancel) {
                Ok(Some(_)) => {}
                Ok(None) => break false,
                Err(_) => break true,
            }
        };
        assert!(failed, "{pts}");
        let corrupt = &stream.recovery().diagnostics.corrupt_packets;
        assert_eq!(corrupt.len(), 1, "{pts}");
        assert_eq!(corrupt[0].pts, Some(pts));

        let mut tolerant = AudioStream::open(
            pcm(&[
                (0, 1_024, (0, 0)),
                (pts, 1_024, discard),
                (1_024, 1_024, (0, 0)),
            ]),
            0,
            Arc::new(WithPcm(PcmOnly)),
            48_000,
            DecodePolicy::Tolerant,
        )
        .expect("open");
        let (start, samples) = linear(&mut tolerant);
        assert_eq!((start, samples.len()), (0, 2_048), "{pts}");
    }
}

#[test]
fn matroska_audio_timestamps_no_sample_index_holds_are_corruption() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    let cancel = CancelToken::default();
    for name in ["audio-pts-ahead.mkv", "audio-pts-behind.mkv"] {
        let mut strict = AudioStream::open_file(
            &corpus.join(name),
            Arc::new(WithPcm(PcmOnly)),
            44_100,
            None,
            DecodePolicy::Strict,
        )
        .expect("open");
        let error = loop {
            match strict.next_block(&cancel) {
                Ok(Some(_)) => {}
                Ok(None) => panic!("{name}: strict decoding took every timestamp"),
                Err(error) => break error,
            }
        };
        assert!(
            error.to_string().contains("audio timestamp"),
            "{name}: {error}"
        );
    }
    // Tolerant decoding drops the ten blocks 3e17 ms before zero and plays the twenty from zero.
    let mut tolerant = AudioStream::open_file(
        &corpus.join("audio-pts-behind.mkv"),
        Arc::new(WithPcm(PcmOnly)),
        44_100,
        None,
        DecodePolicy::Tolerant,
    )
    .expect("open");
    let (start, samples) = linear(&mut tolerant);
    assert_eq!((start, samples.len()), (0, 20 * 1_024));
    assert_eq!(tolerant.recovery().diagnostics.corrupt_packets.len(), 10);
}

#[test]
fn a_flushed_stream_continues_after_the_last_block_returned() {
    let cancel = CancelToken::default();
    let mut stream = open(&packets(0, 8), 48_000);
    let mut end = 0;
    for _ in 0..2 {
        let block = stream.next_block(&cancel).expect("block").expect("audio");
        end = block.start_sample + i64::try_from(block.channels[0].len()).expect("small");
    }
    Decoder::flush(&mut stream).expect("flush");
    let next = match Decoder::decode_next(&mut stream, &cancel).expect("decode") {
        DecodeEvent::Audio(block) => Some(block.start_sample),
        _ => None,
    };
    assert_eq!(next, Some(end), "first block after a flush");
}

#[test]
fn flushing_twice_continues_at_the_same_sample() {
    let cancel = CancelToken::default();
    let mut stream = open(&packets(0, 8), 48_000);
    let block = stream.next_block(&cancel).expect("block").expect("audio");
    let end = block.start_sample + i64::try_from(block.channels[0].len()).expect("small");
    Decoder::flush(&mut stream).expect("flush");
    Decoder::flush(&mut stream).expect("second flush");
    let block = stream.next_block(&cancel).expect("block").expect("audio");
    assert_eq!(block.start_sample, end);
    assert_eq!(block.channels[0][0], value(end));
}

#[test]
fn a_flush_before_any_block_starts_from_the_first_sample() {
    let mut stream = open(&packets(0, 4), 48_000);
    Decoder::flush(&mut stream).expect("flush");
    let (start, samples) = linear(&mut stream);
    assert_eq!((start, samples.len()), (0, 4_096));
}

fn flac_track(codec_private: Vec<u8>, channels: u32) -> AudioTrack {
    AudioTrack {
        codec: AudioCodec::Flac,
        codec_private: Bytes::from(codec_private),
        sample_rate: 48_000,
        channels,
        speakers: None,
        bits_per_sample: Some(16),
        priming: 0,
        seek_preroll: None,
    }
}

fn speaker_names(layout: Option<SpeakerLayout>) -> Vec<&'static str> {
    layout.map_or_else(Vec::new, |layout| {
        layout
            .speakers()
            .iter()
            .map(|speaker| speaker.name())
            .collect()
    })
}

#[test]
fn flac_without_a_mask_names_side_speakers_for_five_and_six_channels() {
    assert_eq!(
        [5, 6].map(|channels| speaker_names(decoded_speakers(
            &flac_track(Vec::new(), channels),
            channels as usize
        ))),
        [
            vec!["FL", "FR", "FC", "SL", "SR"],
            vec!["FL", "FR", "FC", "LFE", "SL", "SR"]
        ]
    );
}

#[test]
fn flac_takes_the_speakers_of_its_channel_mask_comment() {
    let comment = b"WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x37";
    let mut body = 0_u32.to_le_bytes().to_vec();
    body.extend(1_u32.to_le_bytes());
    body.extend(u32::try_from(comment.len()).expect("short").to_le_bytes());
    body.extend(comment);
    let mut private = b"fLaC".to_vec();
    private.extend([0x00, 0, 0, 34]);
    private.extend([0; 34]);
    private.extend([0x84, 0, 0, u8::try_from(body.len()).expect("short")]);
    private.extend(body);
    assert_eq!(
        speaker_names(decoded_speakers(&flac_track(private, 5), 5)),
        ["FL", "FR", "FC", "BL", "BR"]
    );
}

struct MonoCoreAac {
    tracks: Vec<TrackInfo>,
    next: i64,
}

impl ContainerReader for MonoCoreAac {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn seek(&mut self, _track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        self.next = (pts.clamp(0, 8 * 2048) / 2048) * 2048;
        Ok(Some(self.next))
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        if self.next >= 8 * 2048 {
            return Ok(None);
        }
        let pts = self.next;
        self.next += 2048;
        Ok(Some(Packet {
            track,
            pts,
            dts: pts,
            duration: 2048,
            keyframe: true,
            data: Bytes::from_static(&[0x21, 0x10]),
            discard: (0, 0),
            hidden: false,
            description: 0,
        }))
    }
}

struct ParametricStereo;

struct ParametricStereoSession(std::collections::VecDeque<PcmChunk>, bool);

impl AudioBackends for ParametricStereo {
    fn open(&self, _track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        Ok(Box::new(ParametricStereoSession(
            std::collections::VecDeque::new(),
            false,
        )))
    }
}

impl AudioDecodeBackend for ParametricStereoSession {
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.0.push_back(PcmChunk {
            pts: packet.pts,
            sample_rate: 48_000,
            planes: vec![vec![0.25; 2048], vec![-0.25; 2048]],
            speakers: Some(SpeakerLayout::STEREO),
        });
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<AudioPoll, BackendError> {
        Ok(match self.0.pop_front() {
            Some(chunk) => AudioPoll::Chunk(chunk),
            None if self.1 => AudioPoll::Drained,
            None => AudioPoll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.1 = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.clear();
        self.1 = false;
        Ok(())
    }
}

#[test]
fn parametric_stereo_from_a_mono_core_track_decodes() {
    let config = [0xeb, 0x09, 0x88, 0x00];
    assert_eq!(
        alpha2_container::aac_channel_configuration(&config),
        Some(1)
    );
    let reader = MonoCoreAac {
        tracks: vec![TrackInfo {
            id: TrackId(1),
            kind: TrackKind::Audio,
            timescale: 48_000,
            duration: None,
            language: None,
            title: None,
            default: true,
            enabled: true,
            video: None,
            audio: Some(AudioTrack {
                codec: AudioCodec::Aac,
                codec_private: Bytes::from_static(&[0xeb, 0x09, 0x88, 0x00]),
                sample_rate: 48_000,
                channels: 1,
                speakers: None,
                bits_per_sample: None,
                priming: 0,
                seek_preroll: None,
            }),
        }],
        next: 0,
    };
    let mut stream = AudioStream::open(
        Box::new(reader),
        0,
        Arc::new(ParametricStereo),
        48_000,
        DecodePolicy::Strict,
    )
    .expect("open");
    let cancel = CancelToken::default();
    let mut frames = 0;
    let outcome = loop {
        match stream.next_block(&cancel) {
            Ok(Some(block)) => frames += block.frames(),
            Ok(None) => break Ok(frames),
            Err(error) => break Err(error.to_string()),
        }
    };
    assert_eq!(outcome, Ok(8 * 2048));
}

fn aac_track(config: &'static [u8], channels: u32) -> MonoCoreAac {
    compressed_track(AudioCodec::Aac, config, channels)
}

fn compressed_track(codec: AudioCodec, config: &'static [u8], channels: u32) -> MonoCoreAac {
    MonoCoreAac {
        tracks: vec![TrackInfo {
            id: TrackId(1),
            kind: TrackKind::Audio,
            timescale: 48_000,
            duration: None,
            language: None,
            title: None,
            default: true,
            enabled: true,
            video: None,
            audio: Some(AudioTrack {
                codec,
                codec_private: Bytes::from_static(config),
                sample_rate: 48_000,
                channels,
                speakers: None,
                bits_per_sample: None,
                priming: 0,
                seek_preroll: None,
            }),
        }],
        next: 0,
    }
}

#[derive(Clone, Copy, Default)]
struct TrialDecoder {
    planes: usize,
    busy: bool,
    after_finish: bool,
    refuses_from: Option<(i64, i64)>,
    refuses_on_receive: bool,
}

struct TrialSession {
    decoder: TrialDecoder,
    out: std::collections::VecDeque<Result<PcmChunk, BackendError>>,
    finished: bool,
    refused: bool,
}

impl AudioBackends for TrialDecoder {
    fn open(&self, _track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        Ok(Box::new(TrialSession {
            decoder: *self,
            out: std::collections::VecDeque::new(),
            finished: false,
            refused: false,
        }))
    }
}

impl AudioDecodeBackend for TrialSession {
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        if self.decoder.busy {
            self.refused = !self.refused;
            if self.refused {
                return Ok(Submit::Busy);
            }
        }
        if self
            .decoder
            .refuses_from
            .is_some_and(|(from, to)| (from..to).contains(&packet.pts))
        {
            let refusal = BackendError::Corrupt("bad data".into());
            if self.decoder.refuses_on_receive {
                self.out.push_back(Err(refusal));
                return Ok(Submit::Accepted);
            }
            return Err(refusal);
        }
        self.out.push_back(Ok(PcmChunk {
            pts: packet.pts,
            sample_rate: 48_000,
            planes: vec![vec![0.25; 2048]; self.decoder.planes],
            speakers: None,
        }));
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, wait: bool) -> Result<AudioPoll, BackendError> {
        if (self.decoder.busy && !wait) || (self.decoder.after_finish && !self.finished) {
            return Ok(AudioPoll::Pending);
        }
        Ok(match self.out.pop_front() {
            Some(chunk) => AudioPoll::Chunk(chunk?),
            None if self.finished => AudioPoll::Drained,
            None => AudioPoll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.finished = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.out.clear();
        self.finished = false;
        Ok(())
    }
}

fn decode_trial(
    config: &'static [u8],
    channels: u32,
    decoder: TrialDecoder,
) -> Result<(usize, Option<u32>, Option<i64>, usize), String> {
    decode_from(aac_track(config, channels), decoder)
}

fn decode_from(
    reader: MonoCoreAac,
    decoder: TrialDecoder,
) -> Result<(usize, Option<u32>, Option<i64>, usize), String> {
    let mut stream = AudioStream::open(
        Box::new(reader),
        0,
        Arc::new(decoder),
        48_000,
        DecodePolicy::Strict,
    )
    .map_err(|error| error.to_string())?;
    let speakers = stream.speakers().channels();
    let listed = stream.streams()[0].channels;
    let cancel = CancelToken::default();
    let mut first = None;
    let mut frames = 0;
    loop {
        match stream.next_block(&cancel) {
            Ok(Some(block)) => {
                first.get_or_insert(block.start_sample);
                frames += block.frames();
            }
            Ok(None) => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok((speakers, listed, first, frames))
}

#[test]
fn a_mono_lc_track_whose_decoder_gives_a_pair_opens_as_stereo_from_its_first_packet() {
    let pair = TrialDecoder {
        planes: 2,
        ..TrialDecoder::default()
    };
    assert_eq!(
        decode_trial(&[0x11, 0x88], 1, pair),
        Ok((2, Some(2), Some(0), 8 * 2048))
    );
}

#[test]
fn a_mono_lc_track_whose_decoder_gives_one_plane_stays_mono() {
    let mono = TrialDecoder {
        planes: 1,
        ..TrialDecoder::default()
    };
    assert_eq!(
        decode_trial(&[0x11, 0x88], 1, mono),
        Ok((1, Some(1), Some(0), 8 * 2048))
    );
}

#[test]
fn mono_dolby_sound_a_decoder_gives_as_a_pair_stays_mono() {
    let pair = TrialDecoder {
        planes: 2,
        ..TrialDecoder::default()
    };
    for codec in [AudioCodec::Ac3, AudioCodec::Eac3] {
        assert_eq!(
            decode_from(compressed_track(codec, &[], 1), pair),
            Ok((1, Some(1), Some(0), 8 * 2048)),
            "{codec:?}"
        );
    }
    assert!(decode_from(compressed_track(AudioCodec::Mp3, &[], 1), pair).is_err());
}

#[test]
fn a_busy_decoder_that_answers_only_when_waited_on_still_reveals_its_pair() {
    let busy = TrialDecoder {
        planes: 2,
        busy: true,
        ..TrialDecoder::default()
    };
    assert_eq!(
        decode_trial(&[0x11, 0x88], 1, busy),
        Ok((2, Some(2), Some(0), 8 * 2048))
    );
}

#[test]
fn a_decoder_that_answers_only_after_the_input_ends_still_reveals_its_pair() {
    let late = TrialDecoder {
        planes: 2,
        after_finish: true,
        ..TrialDecoder::default()
    };
    assert_eq!(
        decode_trial(&[0x11, 0x88], 1, late),
        Ok((2, Some(2), Some(0), 8 * 2048))
    );
}

fn sounding_packets_and_record(
    refuses_from: (i64, i64),
    refuses_on_receive: bool,
    policy: DecodePolicy,
) -> Result<(Vec<bool>, crate::recovery::DecodeDiagnostics), DecodeError> {
    let decoder = TrialDecoder {
        planes: 2,
        refuses_from: Some(refuses_from),
        refuses_on_receive,
        ..TrialDecoder::default()
    };
    let mut stream = AudioStream::open(
        Box::new(aac_track(&[0x11, 0x90], 2)),
        0,
        Arc::new(decoder),
        48_000,
        policy,
    )?;
    let cancel = CancelToken::default();
    let mut left = Vec::new();
    while let Some(block) = stream.next_block(&cancel)? {
        assert_eq!(
            block.start_sample,
            i64::try_from(left.len()).expect("short")
        );
        left.extend_from_slice(&block.channels[0]);
    }
    let sounding = left
        .chunks(2048)
        .map(|packet| {
            let sounds = packet[0] > 0.0;
            assert!(packet.iter().all(|sample| (*sample > 0.0) == sounds));
            sounds
        })
        .collect();
    Ok((sounding, stream.recovery.diagnostics.clone()))
}

#[test]
fn a_packet_the_decoder_calls_corrupt_is_damage_and_the_rest_keeps_its_time() {
    let third = (2 * 2048, 3 * 2048);
    for (on_receive, stage, pts) in [
        (false, "audio send", Some(2 * 2048)),
        (true, "audio receive", None),
    ] {
        let decoded = |policy| sounding_packets_and_record(third, on_receive, policy);
        let strict = decoded(DecodePolicy::Strict).map(|_| ());
        assert!(matches!(strict, Err(DecodeError::Damaged(_))), "{strict:?}");

        let (sounding, recorded) = decoded(DecodePolicy::Tolerant).expect("tolerant");
        assert_eq!(sounding, [true, true, false, true, true, true, true, true]);
        let [packet] = &recorded.corrupt_packets[..] else {
            panic!("{recorded:?}");
        };
        assert_eq!(
            (packet.stage, packet.pts, packet.detail.as_deref()),
            (stage, pts, Some("bad data"))
        );
        let [gap] = &recorded.audio_gaps[..] else {
            panic!("{recorded:?}");
        };
        assert_eq!(
            (gap.start_sample, gap.end_sample, gap.reason),
            (2 * 2048, 3 * 2048, "corrupt input")
        );
    }
}

#[test]
fn damaged_sound_to_the_end_ends_at_the_last_sound_and_damage_alone_fails() {
    let tail = (6 * 2048, i64::MAX);
    let (sounding, recorded) =
        sounding_packets_and_record(tail, false, DecodePolicy::Tolerant).expect("tail");
    assert_eq!(sounding, [true; 6]);
    assert_eq!(recorded.corrupt_packets.len(), 2);

    let all = sounding_packets_and_record((0, i64::MAX), false, DecodePolicy::Tolerant).map(|_| ());
    assert!(matches!(all, Err(DecodeError::Damaged(_))), "{all:?}");
}

#[test]
fn a_stereo_track_decoded_to_six_planes_is_still_refused() {
    let six = TrialDecoder {
        planes: 6,
        ..TrialDecoder::default()
    };
    let outcome = decode_trial(&[0x11, 0x90], 2, six);
    assert!(
        outcome
            .as_ref()
            .is_err_and(|error| error.contains("the decoder gave 6 channels of a 2-channel track")),
        "{outcome:?}"
    );
}

const PART: i64 = 9_600;

struct Joined {
    parts: Vec<(TrackInfo, f32)>,
    unread: Option<usize>,
    tail: i64,
    next: i64,
}

impl Joined {
    fn new(parts: &[(u32, u32, f32)]) -> Self {
        let track = pcm(&[]).tracks()[0].clone();
        let parts = parts
            .iter()
            .map(|&(sample_rate, channels, level)| {
                let audio = AudioTrack {
                    sample_rate,
                    channels,
                    ..track.audio.clone().expect("audio")
                };
                let track = TrackInfo {
                    audio: Some(audio),
                    ..track.clone()
                };
                (track, level)
            })
            .collect();
        Self {
            parts,
            unread: None,
            tail: 0,
            next: 0,
        }
    }

    fn open(self) -> AudioStream {
        AudioStream::open(
            Box::new(self),
            0,
            Arc::new(WithPcm(PcmOnly)),
            48_000,
            DecodePolicy::Strict,
        )
        .expect("open")
    }
}

impl ContainerReader for Joined {
    fn tracks(&self) -> &[TrackInfo] {
        std::slice::from_ref(&self.parts[0].0)
    }

    fn description(&mut self, _track: TrackId, index: u32) -> Result<TrackInfo, DemuxError> {
        let index = usize::try_from(index).expect("small");
        if self.unread == Some(index) {
            return Err(DemuxError::Invalid("a broken description".into()));
        }
        Ok(self.parts[index].0.clone())
    }

    fn descriptions(&self, _track: TrackId) -> Vec<u32> {
        (0..u32::try_from(self.parts.len()).expect("small")).collect()
    }

    fn seek(&mut self, _track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        self.next = pts.max(0) / 960 * 960;
        Ok(Some(self.next))
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        let pts = self.next;
        let part = usize::try_from(pts / PART).expect("small");
        let Some((info, level)) = self.parts.get(part) else {
            return Ok(None);
        };
        self.next += 960;
        let audio = info.audio.as_ref().expect("audio");
        let tail = if self.next % PART == 0 { self.tail } else { 0 };
        let samples =
            (960 + tail) * i64::from(audio.sample_rate) / 48_000 * i64::from(audio.channels);
        #[allow(clippy::cast_possible_truncation)]
        let value = (level * 32_768.0) as i16;
        Ok(Some(Packet {
            track,
            pts,
            dts: pts,
            duration: 960,
            keyframe: true,
            data: (0..samples).flat_map(|_| value.to_le_bytes()).collect(),
            discard: (0, 0),
            hidden: false,
            description: u32::try_from(part).expect("small"),
        }))
    }
}

fn levels(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(9_600)
        .map(|part| part[part.len() / 2])
        .collect()
}

#[test]
fn a_join_of_another_rate_keeps_the_clock() {
    let parts = [(48_000, 2, 0.5), (24_000, 1, 0.25), (44_100, 2, 0.125)];
    let mut stream = Joined::new(&parts).open();
    let (start, samples) = linear(&mut stream);
    assert_eq!((start, samples.len()), (0, 28_800));
    for (level, expected) in levels(&samples).into_iter().zip([0.5, 0.25, 0.125]) {
        assert!(
            (level - expected).abs() < 1e-3,
            "{level} against {expected}"
        );
    }
    assert_eq!(stream.recovery().diagnostics.audio_gaps, []);
    assert_eq!(stream.recovery().diagnostics.audio_overlaps, []);

    let cancel = CancelToken::default();
    for sample in [14_400_i64, 24_000, 9_700, 2_400] {
        let time = MediaTime::from_ticks(sample * TICKS_PER_SECOND / 48_000);
        let block = stream.seek(time, &cancel).expect("seek");
        assert_eq!(block.start_sample, sample);
        let from = usize::try_from(sample).expect("small");
        for (channel, plane) in block.channels.iter().enumerate() {
            for (at, (given, expected)) in plane.iter().zip(&samples[from..]).enumerate() {
                assert!(
                    (given - expected).abs() < 1e-4,
                    "channel {channel}, {at} samples after {sample}: {given} against {expected}"
                );
            }
        }
    }
}

#[test]
fn a_part_of_more_channels_widens_the_stream() {
    let mut stream = Joined::new(&[(48_000, 1, 0.5), (48_000, 2, 0.25)]).open();
    assert_eq!(stream.channels(), 2);
    assert_eq!(stream.streams()[0].channels, Some(2));
    let block = stream.next_block(&CancelToken::default()).expect("decode");
    let block = block.expect("sound");
    assert_eq!(
        [block.channels[0][0], block.channels[1][0]].map(|level| (level * 1_000.0).round()),
        [500.0; 2]
    );
    let (_, samples) = linear(&mut stream);
    assert!((samples.last().expect("sound") - 0.25).abs() < 1e-3);
}

#[test]
fn samples_past_the_start_of_the_next_part_are_not_played() {
    let joined = Joined {
        tail: 400,
        ..Joined::new(&[(48_000, 2, 0.5), (48_000, 1, 0.25)])
    };
    let (_, samples) = linear(&mut joined.open());
    assert!(samples[..9_600].iter().all(|sample| *sample > 0.49));
    assert!(samples[9_600..].iter().all(|sample| *sample < 0.26));
    assert_eq!(samples.len(), 19_600);
}

#[test]
fn a_part_that_cannot_be_read_fails_after_the_samples_before_it() {
    for (joined, reason) in [
        (
            Joined {
                unread: Some(1),
                ..Joined::new(&[(48_000, 2, 0.5), (48_000, 1, 0.5)])
            },
            "a broken description",
        ),
        (
            Joined::new(&[(48_000, 2, 0.5), (48_000, 0, 0.5)]),
            "the sound from 0.200 s on: ",
        ),
    ] {
        let mut stream = joined.open();
        let cancel = CancelToken::default();
        let mut frames = 0;
        let first = loop {
            match stream.next_block(&cancel) {
                Ok(Some(block)) => frames += block.frames(),
                Ok(None) => panic!("the end hides the failure"),
                Err(error) => break error,
            }
        };
        assert_eq!(frames, 9_600);
        assert!(first.to_string().contains(reason), "{first}");
        assert_eq!(
            stream.next_block(&cancel).expect_err("again").to_string(),
            first.to_string()
        );
        let back = stream.seek(MediaTime::ZERO, &cancel).expect("seek back");
        assert_eq!(back.start_sample, 0);
    }
}

#[test]
fn descriptions_that_say_the_same_share_a_session() {
    struct Counted(std::sync::atomic::AtomicUsize);
    impl AudioBackends for Counted {
        fn open(&self, track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            WithPcm(PcmOnly).open(track)
        }
    }
    for (channels, sessions) in [(2, 1), (1, 2)] {
        let backends = Arc::new(Counted(std::sync::atomic::AtomicUsize::new(0)));
        let mut stream = AudioStream::open(
            Box::new(Joined::new(&[(48_000, 2, 0.5), (48_000, channels, 0.5)])),
            0,
            backends.clone(),
            48_000,
            DecodePolicy::Strict,
        )
        .expect("open");
        assert_eq!(linear(&mut stream).1.len(), 19_200);
        assert_eq!(
            backends.0.load(std::sync::atomic::Ordering::Relaxed),
            sessions
        );
    }
}

struct CutOff(Box<dyn ContainerReader>);

impl ContainerReader for CutOff {
    fn tracks(&self) -> &[TrackInfo] {
        self.0.tracks()
    }

    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        self.0.seek(track, pts)
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        self.0
            .next_packet(track)?
            .map(Some)
            .ok_or(DemuxError::Truncated {
                track: track.0,
                at: Some(2_000),
            })
    }
}

#[test]
fn a_cut_off_file_fails_a_strict_decode_and_ends_a_tolerant_one() {
    let open = |policy| {
        AudioStream::open(
            Box::new(CutOff(pcm(&[(0, 1_000, (0, 0)), (1_000, 1_000, (0, 0))]))),
            0,
            Arc::new(WithPcm(PcmOnly)),
            48_000,
            policy,
        )
        .expect("open")
    };
    let cancel = CancelToken::default();
    let mut strict = open(DecodePolicy::Strict);
    let mut held = 0;
    let error = loop {
        match strict.next_block(&cancel) {
            Ok(Some(block)) => held += block.frames(),
            Ok(None) => panic!("ended as if it were whole"),
            Err(error) => break error.to_string(),
        }
    };
    assert_eq!(held, 2_000);
    assert!(error.contains("end of file"), "{error}");
    assert!(strict.cut_end().is_some());

    let mut tolerant = open(DecodePolicy::Tolerant);
    let (start, samples) = linear(&mut tolerant);
    assert_eq!((start, samples.len()), (0, 2_000));
    let recorded = &tolerant.recovery.diagnostics.corrupt_packets;
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        (recorded[0].stage, recorded[0].pts),
        ("end of file", Some(2_000))
    );
}

#[derive(Clone, Copy, Debug)]
enum During {
    AnOutput,
    AnInput,
}

struct Freezes(During, Duration);

struct Freezing {
    during: During,
    by: Duration,
    out: VecDeque<PcmChunk>,
    calls: usize,
    finished: bool,
}

impl AudioBackends for Freezes {
    fn open(&self, _track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        Ok(Box::new(Freezing {
            during: self.0,
            by: self.1,
            out: VecDeque::new(),
            calls: 0,
            finished: false,
        }))
    }
}

impl Freezing {
    fn call(&mut self) {
        self.calls += 1;
        if self.calls == 5 {
            crate::recovery::VIRTUAL_CLOCK
                .with(|clock| clock.set(clock.get().map(|now| now + self.by)));
        }
    }
}

impl AudioDecodeBackend for Freezing {
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        if matches!(self.during, During::AnInput) {
            self.call();
        }
        self.out.push_back(PcmChunk {
            pts: packet.pts,
            sample_rate: 48_000,
            planes: vec![vec![0.25; 1024]; 2],
            speakers: None,
        });
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<AudioPoll, BackendError> {
        Ok(match self.out.pop_front() {
            Some(chunk) => {
                if matches!(self.during, During::AnOutput) {
                    self.call();
                }
                AudioPoll::Chunk(chunk)
            }
            None if self.finished => AudioPoll::Drained,
            None => AudioPoll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.finished = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}

fn read_frozen(during: During, by: Duration) -> Result<usize, String> {
    let packets = (0..20)
        .map(|packet| (packet * 1024, 1024, (0, 0)))
        .collect::<Vec<_>>();
    let mut stream = AudioStream::open(
        pcm(&packets),
        0,
        Arc::new(Freezes(during, by)),
        48_000,
        DecodePolicy::default(),
    )
    .map_err(|error| error.to_string())?;
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
    let cancel = CancelToken::default();
    let mut frames = 0;
    let outcome = loop {
        match stream.next_block(&cancel) {
            Ok(Some(block)) => frames += block.frames(),
            Ok(None) => break Ok(frames),
            Err(error) => break Err(error.to_string()),
        }
    };
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(None));
    outcome
}

#[test]
fn a_decode_goes_on_after_the_app_was_frozen_for_eleven_seconds() {
    for during in [During::AnInput, During::AnOutput] {
        for seconds in [9, 11, 60] {
            let outcome = read_frozen(during, Duration::from_secs(seconds));
            assert_eq!(outcome, Ok(20 * 1024), "{seconds} s during {during:?}");
        }
    }
}

struct Restated {
    inner: Pcm,
    stated: fn(i64) -> i64,
}

impl ContainerReader for Restated {
    fn tracks(&self) -> &[TrackInfo] {
        self.inner.tracks()
    }

    fn seek(
        &mut self,
        _track: alpha2_container::TrackId,
        pts: i64,
    ) -> Result<Option<i64>, DemuxError> {
        let packets = &self.inner.packets;
        let stated = |index: usize| packets.get(index).map(|packet| (self.stated)(packet.0));
        self.inner.next = (0..packets.len())
            .rev()
            .find(|index| stated(*index) <= Some(pts))
            .unwrap_or(0);
        Ok(stated(self.inner.next))
    }

    fn next_packet(
        &mut self,
        track: alpha2_container::TrackId,
    ) -> Result<Option<Packet>, DemuxError> {
        Ok(self.inner.next_packet(track)?.map(|mut packet| {
            packet.pts = (self.stated)(packet.pts);
            packet.dts = packet.pts;
            packet
        }))
    }
}

#[test]
fn a_seek_in_uneven_times_gives_the_samples_of_a_straight_decode() {
    let jittering = |at: i64| (at + (at / 1_024 * 7_919) % 385 - 192).max(0);
    let slow = |at: i64| at * 1_004 / 1_000;
    for stated in [jittering as fn(i64) -> i64, slow] {
        let open = || {
            let inner = pcm_at(48_000, &packets(0, 470), 0, &[]);
            AudioStream::open(
                Box::new(Restated { inner, stated }),
                0,
                Arc::new(WithPcm(PcmOnly)),
                48_000,
                DecodePolicy::Strict,
            )
            .expect("open")
        };
        let (start, whole) = linear(&mut open());
        for target in [4_000, 48_000, 95_998, 96_002, 200_002, 432_000] {
            let mut stream = open();
            let time = MediaTime::from_ticks(target * TICKS_PER_SECOND / 48_000);
            let block = stream.seek(time, &CancelToken::default()).expect("seek");
            assert_eq!(block.start_sample, target);
            let mut sound = block.channels[0].clone();
            sound.extend(linear(&mut stream).1);
            let from = usize::try_from(target - start).expect("covered");
            assert!(sound[..] == whole[from..], "from {target}");
        }
    }
}
