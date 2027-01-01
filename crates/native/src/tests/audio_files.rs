//! Outputs that hold sound only: WAVE files, and one encoded stream alone in each container.

use alpha2_media::{Container, ExportAudioCodec, PcmSampleFormat, SpeakerLayout};

use super::*;
use crate::{AudioFileCodec, AudioFileConfig, NativeAudioFileSink};

#[expect(clippy::float_cmp, reason = "a tie is exactly half a step")]
fn round_half_even(value: f64) -> f64 {
    let floor = value.floor();
    let above = value - floor;
    if above > 0.5 || (above == 0.5 && floor.rem_euclid(2.0) != 0.0) {
        floor + 1.0
    } else {
        floor
    }
}

fn reference_integer(sample: f32, bits: u16) -> i32 {
    let full_scale = 2.0_f64.powi(i32::from(bits) - 1);
    let rounded = round_half_even(f64::from(sample) * full_scale);
    #[expect(clippy::cast_possible_truncation, reason = "clamped to the range")]
    let integer = rounded.clamp(-full_scale, full_scale - 1.0) as i32;
    integer
}

fn wav_of(label: &str, samples: PcmSampleFormat, speakers: SpeakerLayout) -> (PathBuf, Vec<u8>) {
    let path = output_path(label).with_extension("wav");
    let _ = fs::remove_file(&path);
    let cancel = CancelToken::default();
    let mut sink = NativeWavEncodeSink::create_with_format(&path, 44_100, speakers, samples)
        .expect("wav sink");
    let planes = (0..speakers.channels())
        .map(|plane| vec![0.25 * f32::from(u8::try_from(plane + 1).expect("small")); 7])
        .collect::<Vec<_>>();
    sink.write_audio(
        &AudioBlock {
            start_sample: 0,
            sample_rate: 44_100,
            speakers,
            channels: planes,
        },
        &cancel,
    )
    .expect("block");
    sink.finish_audio(&cancel).expect("finish");
    let bytes = fs::read(&path).expect("wav bytes");
    fs::remove_file(&path).expect("cleanup");
    (path, bytes)
}

#[test]
fn integer_wav_rounds_to_nearest_even_and_clips() {
    for (samples, bits) in [(PcmSampleFormat::S16, 16_u16), (PcmSampleFormat::S24, 24)] {
        let full_scale = 2.0_f64.powi(i32::from(bits) - 1);
        let mut left = vec![
            0.0_f32,
            1.0,
            -1.0,
            1.25,
            -1.25,
            f32::MAX,
            f32::MIN,
            0.999_999_94,
        ];
        for step in -3_i32..=3 {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "exact in f32 at these sizes"
            )]
            let half = ((f64::from(step) + 0.5) / full_scale) as f32;
            left.extend([half, 1.0 - half, half - 1.0]);
        }
        let right = left.iter().rev().copied().collect::<Vec<_>>();
        let path = output_path(&format!("wav-integer-{bits}")).with_extension("wav");
        let _ = fs::remove_file(&path);
        let cancel = CancelToken::default();
        let mut sink =
            NativeWavEncodeSink::create_with_format(&path, 48_000, SpeakerLayout::STEREO, samples)
                .expect("wav sink");
        sink.write_audio(
            &AudioBlock {
                start_sample: 0,
                sample_rate: 48_000,
                speakers: SpeakerLayout::STEREO,
                channels: vec![left.clone(), right.clone()],
            },
            &cancel,
        )
        .expect("block");
        sink.finish_audio(&cancel).expect("finish");
        let bytes = fs::read(&path).expect("wav bytes");
        fs::remove_file(&path).expect("cleanup");
        let width = usize::from(bits / 8);
        let data = &bytes[if bits == 16 { 44 } else { 68 }..];
        assert_eq!(data.len(), left.len() * 2 * width);
        for (frame, pair) in data.chunks_exact(width * 2).enumerate() {
            for (channel, plane) in [&left, &right].into_iter().enumerate() {
                let stored = &pair[channel * width..(channel + 1) * width];
                let mut wide = [if stored[width - 1] & 0x80 == 0 {
                    0
                } else {
                    0xff
                }; 4];
                wide[..width].copy_from_slice(stored);
                assert_eq!(
                    i32::from_le_bytes(wide),
                    reference_integer(plane[frame], bits),
                    "{bits} bits, frame {frame}, channel {channel}: {:e}",
                    plane[frame]
                );
            }
        }
    }
}

fn samples_named(codec: &str) -> PcmSampleFormat {
    match codec {
        "pcm-s16" => PcmSampleFormat::S16,
        "pcm-s24" => PcmSampleFormat::S24,
        "pcm-f32" => PcmSampleFormat::F32,
        other => panic!("{other}"),
    }
}

#[test]
fn a_wav_has_the_header_every_writer_shares_and_every_reader_finds_its_frames() {
    crate::require_pinned_ffmpeg_for_tests();
    let cases: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/wav-headers.json"))
            .expect("cases"),
    )
    .expect("json");
    let number = |case: &serde_json::Value, key: &str| {
        usize::try_from(case[key].as_u64().expect("a number")).expect("small")
    };
    let mut written = 0;
    for case in cases["cases"].as_array().expect("cases") {
        let (channels, frames) = (number(case, "channels"), number(case, "frames"));
        let speakers = SpeakerLayout::default_for(channels).expect("layout");
        let mask = usize::try_from(alpha2_container::derived_wave_layout(&speakers).0);
        if mask != Ok(number(case, "channelMask")) {
            continue;
        }
        written += 1;
        let samples = samples_named(case["codec"].as_str().expect("codec"));
        let rate = u32::try_from(number(case, "sampleRate")).expect("small");
        let path =
            output_path(&format!("wav-shared-{}-{channels}", samples.bits())).with_extension("wav");
        let _ = fs::remove_file(&path);
        let cancel = CancelToken::default();
        let mut sink = NativeWavEncodeSink::create_with_format(&path, rate, speakers, samples)
            .expect("wav sink");
        sink.write_audio(
            &AudioBlock {
                start_sample: 0,
                sample_rate: rate,
                speakers,
                channels: vec![vec![0.25; frames]; channels],
            },
            &cancel,
        )
        .expect("block");
        sink.finish_audio(&cancel).expect("finish");
        let bytes = fs::read(&path).expect("wav bytes");
        let header = case["header"].as_str().expect("hex");
        let header_bytes = header.len() / 2;
        let hex = bytes[..header_bytes]
            .iter()
            .fold(String::new(), |hex, byte| format!("{hex}{byte:02x}"));
        assert_eq!(hex, header, "{case}");
        let data = frames * channels * samples.bytes();
        let pad = number(case, "padBytes");
        assert_eq!(bytes.len(), header_bytes + data + pad, "{case}");
        assert!(bytes[header_bytes + data..].iter().all(|byte| *byte == 0));

        let mut ours = alpha2_container::open(&path).expect("our reader");
        let track = ours.tracks()[0].clone();
        let audio = track.audio.expect("audio");
        assert_eq!(audio.speakers.unwrap_or(speakers), speakers, "{case}");
        let mut read = 0;
        while let Some(packet) = ours.next_packet(track.id).expect("packet") {
            read += packet.data.len();
        }
        assert_eq!(read, data, "{case}");

        let mut decoder = NativeAudioDecoder::open(&path, rate).expect("open");
        let mut heard = 0;
        while let DecodeEvent::Audio(block) = decoder.decode_next(&cancel).expect("decode") {
            assert_eq!(block.channels.len(), channels, "{case}");
            assert_eq!(block.speakers, speakers, "{case}");
            heard += block.channels[0].len();
        }
        assert_eq!(heard, frames, "{case}");
        drop(decoder);
        fs::remove_file(&path).expect("cleanup");
    }
    assert!(written >= 9, "{written}");
}

#[test]
fn an_integer_wav_reads_back_within_half_a_step() {
    crate::require_pinned_ffmpeg_for_tests();
    for (samples, step) in [
        (PcmSampleFormat::S16, 1.0 / 32_768.0),
        (PcmSampleFormat::S24, 1.0 / 8_388_608.0),
    ] {
        let path = output_path(&format!("wav-read-back-{}", samples.bits())).with_extension("wav");
        let _ = fs::remove_file(&path);
        let cancel = CancelToken::default();
        let mut sink =
            NativeWavEncodeSink::create_with_format(&path, 48_000, SpeakerLayout::STEREO, samples)
                .expect("wav sink");
        let written = tone_block(0, 4_800, 48_000);
        sink.write_audio(&written, &cancel).expect("block");
        sink.finish_audio(&cancel).expect("finish");
        let mut decoder = NativeAudioDecoder::open(&path, 48_000).expect("open");
        let mut read = Vec::new();
        while let DecodeEvent::Audio(block) = decoder.decode_next(&cancel).expect("decode") {
            read.extend_from_slice(&block.channels[0]);
        }
        drop(decoder);
        fs::remove_file(&path).expect("cleanup");
        assert_eq!(read.len(), 4_800);
        for (index, (read, written)) in read.iter().zip(&written.channels[0]).enumerate() {
            assert!(
                (read - written).abs() <= step / 2.0 + f32::EPSILON,
                "{} bits, sample {index}: {read} for {written}",
                samples.bits()
            );
        }
    }
}

fn first_bytes(path: &Path, count: usize) -> Vec<u8> {
    let mut bytes = fs::read(path).expect("output");
    bytes.truncate(count);
    bytes
}

fn one_audio_stream_ends_at(path: &Path) -> i64 {
    let probed = probe(path).expect("probe");
    assert_eq!(probed.streams.len(), 1, "{}", path.display());
    assert_eq!(probed.streams[0].kind, StreamKind::Audio);
    assert_eq!(probed.selected_video, None);
    assert_eq!(probed.streams[0].channels, Some(2));
    let cancel = CancelToken::default();
    let mut decoder = NativeAudioDecoder::open(path, 48_000).expect("open");
    let mut end = 0_i64;
    while let DecodeEvent::Audio(block) = decoder.decode_next(&cancel).expect("decode") {
        end = end.max(block.start_sample + i64::try_from(block.channels[0].len()).expect("small"));
    }
    end
}

#[test]
fn audio_only_mp4_and_webm_have_one_audio_stream_and_no_video() {
    crate::require_pinned_ffmpeg_for_tests();
    let capabilities = crate::audio_encoder_capabilities();
    let mut written = Vec::new();
    for container in Container::ALL {
        let mut extensions = container.extensions()[..1].to_vec();
        extensions.extend(container.audio_only_extensions());
        for (codec, extension) in container
            .audio_codecs()
            .iter()
            .flat_map(|codec| extensions.iter().map(move |extension| (*codec, *extension)))
        {
            let file_codec = match (codec.pcm(), codec.encoded()) {
                (Some(samples), _) => AudioFileCodec::Pcm(samples),
                (None, Some(encoded)) => {
                    let native = crate::NativeAudioCodec::from_model(encoded);
                    if !capabilities.iter().any(|entry| entry.codec == native) {
                        continue;
                    }
                    AudioFileCodec::Encoded {
                        codec: native,
                        bit_rate: 128_000,
                    }
                }
                (None, None) => unreachable!("a codec is PCM or encoded"),
            };
            let path =
                output_path(&format!("audio-only-{container}-{codec}")).with_extension(extension);
            let _ = fs::remove_file(&path);
            let cancel = CancelToken::default();
            let mut sink = NativeAudioFileSink::create(
                &path,
                AudioFileConfig {
                    container,
                    codec: file_codec,
                    sample_rate: 48_000,
                    speakers: SpeakerLayout::STEREO,
                },
            )
            .unwrap_or_else(|error| panic!("{container} {codec}: {error}"));
            assert_eq!(sink.encoder_name().is_some(), codec.encoded().is_some());
            let samples = 48_000_usize;
            let mut first = 0;
            while first < samples {
                let count = (samples - first).min(4_096);
                sink.write_audio(
                    &tone_block(i64::try_from(first).expect("small"), count, 48_000),
                    &cancel,
                )
                .expect("block");
                first += count;
            }
            assert_eq!(sink.frames_written(), 48_000);
            sink.seal(&CancelToken::default()).expect("seal");
            assert!(!path.exists(), "a sealed output is not in place yet");
            assert!(partial_beside(&path).exists());
            sink.publish(&cancel).expect("publish");
            assert!(path.exists() && !partial_beside(&path).exists());

            let decoded = one_audio_stream_ends_at(&path);
            // One encoder frame: 1 024 samples of AAC, 960 of Opus; PCM is exact.
            let slack = if codec.pcm().is_some() { 0 } else { 1_024 };
            assert!(
                (decoded - 48_000).abs() <= slack,
                "{container} {codec}: {decoded} samples decoded"
            );
            if extension == "m4a" {
                assert_eq!(&first_bytes(&path, 12)[4..12], b"ftypM4A ");
            }
            if (container, extension) == (Container::Mp4, "mp4") {
                assert_ne!(&first_bytes(&path, 12)[8..12], b"M4A ");
            }
            fs::remove_file(&path).expect("cleanup");
            written.push(format!("{container}.{extension} {codec}"));
        }
    }
    for expected in ["wav.wav pcm-f32", "wav.wav pcm-s24", "wav.wav pcm-s16"] {
        assert!(written.iter().any(|entry| entry == expected), "{expected}");
    }
    if crate::ffmpeg_runtime_identity()
        .pinned_sdk_mismatch()
        .is_none()
    {
        for expected in [
            "mp4.mp4 aac",
            "mp4.m4a aac",
            "mp4.m4a opus",
            "mov.mov aac",
            "mkv.mkv aac",
            "mkv.mkv opus",
            "webm.webm opus",
        ] {
            assert!(written.iter().any(|entry| entry == expected), "{expected}");
        }
    }
    eprintln!("verified audio-only outputs: {}", written.join(", "));
}

#[test]
fn an_audio_only_sink_refuses_what_its_container_does_not_hold() {
    let path = output_path("audio-only-refused").with_extension("wav");
    let _ = fs::remove_file(&path);
    let config = |container, codec| AudioFileConfig {
        container,
        codec,
        sample_rate: 48_000,
        speakers: SpeakerLayout::STEREO,
    };
    let encoded = AudioFileCodec::Encoded {
        codec: crate::NativeAudioCodec::Aac,
        bit_rate: 128_000,
    };
    for (container, codec, expected) in [
        (
            Container::Wav,
            encoded,
            "wav does not offer audio codec aac",
        ),
        (
            Container::Mp4,
            AudioFileCodec::Pcm(PcmSampleFormat::S16),
            "mp4 does not hold PCM",
        ),
        (
            Container::Webm,
            encoded,
            "webm does not offer audio codec aac",
        ),
    ] {
        let error = NativeAudioFileSink::create(&path, config(container, codec))
            .err()
            .expect("refused")
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!path.exists() && !partial_beside(&path).exists());
    }
    assert!(Container::Wav.offers_audio(ExportAudioCodec::PcmS24));
}

#[test]
fn an_aborted_or_dropped_audio_only_output_leaves_no_file() {
    crate::require_pinned_ffmpeg_for_tests();
    let cancel = CancelToken::default();
    for (label, sealed) in [("aborted", false), ("sealed", true)] {
        for (extension, container, codec) in [
            (
                "wav",
                Container::Wav,
                AudioFileCodec::Pcm(PcmSampleFormat::S24),
            ),
            (
                "m4a",
                Container::Mp4,
                AudioFileCodec::Encoded {
                    codec: crate::NativeAudioCodec::Aac,
                    bit_rate: 96_000,
                },
            ),
        ] {
            let path =
                output_path(&format!("audio-only-{label}-{extension}")).with_extension(extension);
            let _ = fs::remove_file(&path);
            let mut sink = NativeAudioFileSink::create(
                &path,
                AudioFileConfig {
                    container,
                    codec,
                    sample_rate: 48_000,
                    speakers: SpeakerLayout::STEREO,
                },
            )
            .expect("sink");
            sink.write_audio(&tone_block(0, 4_096, 48_000), &cancel)
                .expect("block");
            if sealed {
                sink.seal(&CancelToken::default()).expect("seal");
                drop(sink);
            } else {
                sink.abort_audio().expect("abort");
            }
            assert!(!path.exists(), "{label} {extension}");
            assert!(!partial_beside(&path).exists(), "{label} {extension}");
        }
    }
}

#[test]
fn the_container_wave_writer_writes_the_desktops_files() {
    use alpha2_container::{AudioCodec, AudioTrack, ContainerWriter, PcmFormat, TrackInfo};
    use alpha2_media::Speaker::{FrontLeft, FrontRight, LowFrequency, SideLeft};

    let layouts = [
        SpeakerLayout::STEREO,
        SpeakerLayout::default_for(6).expect("5.1"),
        SpeakerLayout::new(&[FrontRight, FrontLeft, LowFrequency]).expect("masked"),
        SpeakerLayout::new(&[SideLeft, FrontLeft]).expect("masked"),
    ];
    for speakers in layouts {
        for samples in [
            PcmSampleFormat::F32,
            PcmSampleFormat::S24,
            PcmSampleFormat::S16,
        ] {
            let label = format!("container-wav-{}-{samples:?}", speakers.channels());
            let (_, desktop) = wav_of(&label, samples, speakers);

            let (_, order) = alpha2_container::wave_channel_layout(&speakers).expect("layout");
            let planes = (0..speakers.channels())
                .map(|plane| vec![0.25 * f32::from(u8::try_from(plane + 1).expect("small")); 7])
                .collect::<Vec<_>>();
            let planes = planes.iter().map(Vec::as_slice).collect::<Vec<_>>();
            let mut data = Vec::new();
            samples.interleave(&planes, &order, 7, &mut data);
            let path = output_path(&format!("{label}-container")).with_extension("wav");
            let mut writer: Box<dyn ContainerWriter> = Box::new(
                alpha2_container::WavWriter::create(fs::File::create(&path).expect("file")),
            );
            let track = writer
                .add_track(&TrackInfo {
                    id: alpha2_container::TrackId(0),
                    kind: alpha2_container::TrackKind::Audio,
                    timescale: 44_100,
                    duration: None,
                    language: None,
                    title: None,
                    default: true,
                    enabled: true,
                    video: None,
                    audio: Some(AudioTrack {
                        codec: AudioCodec::Pcm(PcmFormat {
                            bits: samples.bits(),
                            float: samples == PcmSampleFormat::F32,
                            big_endian: false,
                            signed: true,
                        }),
                        codec_private: bytes::Bytes::new(),
                        sample_rate: 44_100,
                        channels: u32::try_from(speakers.channels()).expect("channels"),
                        speakers: Some(speakers),
                        bits_per_sample: Some(samples.bits()),
                        priming: 0,
                        seek_preroll: None,
                    }),
                })
                .expect("track");
            writer
                .write(alpha2_container::Packet {
                    track,
                    pts: 0,
                    dts: 0,
                    duration: 7,
                    keyframe: true,
                    data: data.into(),
                    discard: (0, 0),
                    hidden: false,
                    description: 0,
                })
                .expect("packet");
            writer.finish().expect("finish");
            let written = fs::read(&path).expect("container wav");
            fs::remove_file(&path).expect("cleanup");
            assert_eq!(written, desktop, "{label}");
        }
    }
}

#[test]
fn an_encoded_audio_file_keeps_its_speaker_layout() {
    use alpha2_media::Speaker;
    let speakers = [
        Speaker::FrontLeft,
        Speaker::FrontRight,
        Speaker::FrontCenter,
    ];
    let layout = SpeakerLayout::new(&speakers).expect("layout");
    let path = output_path("encoded-speakers").with_extension("m4a");
    let _ = fs::remove_file(&path);
    let cancel = CancelToken::default();
    let mut sink = NativeAudioFileSink::create(
        &path,
        AudioFileConfig {
            container: Container::Mp4,
            codec: AudioFileCodec::Encoded {
                codec: crate::NativeAudioCodec::Aac,
                bit_rate: 192_000,
            },
            sample_rate: 48_000,
            speakers: layout,
        },
    )
    .expect("sink");
    let mut block = tone_block(0, 4_096, 48_000);
    block.speakers = layout;
    block.channels.push(block.channels[0].clone());
    sink.write_audio(&block, &cancel).expect("block");
    sink.seal(&CancelToken::default()).expect("seal");
    sink.publish(&cancel).expect("publish");
    let name = std::ffi::CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let input = rsmpeg::avformat::AVFormatContextInput::open(&name).expect("input");
    let written = input
        .streams()
        .iter()
        .find(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_AUDIO)
        .map(|stream| crate::decode::layout_speakers(&stream.codecpar().ch_layout()))
        .expect("an audio stream");
    drop(input);
    fs::remove_file(&path).expect("cleanup");
    assert_eq!(written, speakers);
}

fn encoded_speakers_sink(
    label: &str,
    codec: crate::NativeAudioCodec,
    speakers: SpeakerLayout,
) -> (
    PathBuf,
    Result<NativeAudioFileSink, alpha2_media::EncodeError>,
) {
    let path = output_path(label).with_extension("mkv");
    let _ = fs::remove_file(&path);
    let sink = NativeAudioFileSink::create(
        &path,
        AudioFileConfig {
            container: Container::Mkv,
            codec: AudioFileCodec::Encoded {
                codec,
                bit_rate: 128_000,
            },
            sample_rate: 48_000,
            speakers,
        },
    );
    (path, sink)
}

#[test]
fn a_stereo_encoded_audio_file_reads_back_front_left_and_right() {
    use alpha2_media::Speaker;
    let cancel = CancelToken::default();
    let (path, sink) = encoded_speakers_sink(
        "encoded-stereo",
        crate::NativeAudioCodec::Aac,
        SpeakerLayout::STEREO,
    );
    let mut sink = sink.expect("sink");
    sink.write_audio(&tone_block(0, 4_096, 48_000), &cancel)
        .expect("block");
    sink.seal(&CancelToken::default()).expect("seal");
    sink.publish(&cancel).expect("publish");
    let name = std::ffi::CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let input = rsmpeg::avformat::AVFormatContextInput::open(&name).expect("input");
    let written = crate::decode::layout_speakers(&input.streams()[0].codecpar().ch_layout());
    drop(input);
    fs::remove_file(&path).expect("cleanup");
    assert_eq!(written, [Speaker::FrontLeft, Speaker::FrontRight]);
}

#[test]
fn an_encoder_refuses_speakers_it_does_not_take_and_leaves_no_file() {
    use alpha2_media::Speaker;
    let reversed = SpeakerLayout::new(&[Speaker::FrontRight, Speaker::FrontLeft]).expect("layout");
    let two_one = SpeakerLayout::new(&[
        Speaker::FrontLeft,
        Speaker::FrontRight,
        Speaker::LowFrequency,
    ])
    .expect("layout");
    for (label, codec, speakers, expected) in [
        (
            "refused-aac",
            crate::NativeAudioCodec::Aac,
            reversed,
            "the aac encoder does not take speakers FR+FL",
        ),
        (
            "refused-opus",
            crate::NativeAudioCodec::Opus,
            two_one,
            "the opus encoder does not take speakers FL+FR+LFE",
        ),
    ] {
        let (path, sink) = encoded_speakers_sink(label, codec, speakers);
        let error = sink.err().expect("refused").to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!path.exists() && !partial_beside(&path).exists(), "{label}");
    }
}

#[test]
fn an_encoded_audio_sink_refuses_a_block_of_other_speakers() {
    use alpha2_media::Speaker;
    let cancel = CancelToken::default();
    let (path, sink) = encoded_speakers_sink(
        "encoded-speakers-changed",
        crate::NativeAudioCodec::Aac,
        SpeakerLayout::STEREO,
    );
    let mut sink = sink.expect("sink");
    let mut block = tone_block(0, 4_096, 48_000);
    block.speakers =
        SpeakerLayout::new(&[Speaker::FrontLeft, Speaker::FrontCenter]).expect("layout");
    let error = sink
        .write_audio(&block, &cancel)
        .expect_err("refused")
        .to_string();
    sink.abort_audio().expect("abort");
    assert!(!path.exists());
    assert!(error.contains("audio block speakers changed"), "{error}");
}
