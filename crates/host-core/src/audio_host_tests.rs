use alpha2_audio::Gain;

use super::*;

#[derive(Default)]
struct CollectSink {
    samples: Vec<f32>,
    starts: Vec<i64>,
    finished: bool,
}

impl AudioBlockSink for CollectSink {
    fn write_audio(
        &mut self,
        block: &AudioBlock,
        _cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        self.starts.push(block.start_sample);
        self.samples.extend_from_slice(&block.channels[0]);
        Ok(())
    }
    fn finish_audio(&mut self, _cancel: &CancelToken) -> Result<(), EncodeError> {
        self.finished = true;
        Ok(())
    }
    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }
}

#[test]
fn offline_loop_uses_irregular_blocks_and_public_sink() {
    let mut graph = AudioGraph::new(ChannelLayout::Mono, 1);
    graph
        .clip_chain_mut(0)
        .expect("clip chain")
        .push(Gain::new(0.5))
        .expect("one input");
    let input = vec![vec![1.0; 1_001]];
    let mut sink = CollectSink::default();
    render_offline(
        &mut graph,
        48_000,
        &input,
        &[32, 127, 511],
        &mut sink,
        &CancelToken::default(),
    )
    .expect("offline render");
    assert!(sink.finished);
    assert_eq!(sink.samples, vec![0.5; 1_001]);
    assert_eq!(sink.starts[0], 0);
}

/// A mono ramp whose every sample differs, so misplaced or reordered samples show.
fn ramp(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|index| {
            let index = f32::from(u16::try_from(index).expect("short ramp"));
            (index * 0.013).sin() * 0.9
        })
        .collect()
}

fn offline_with_a_filter(block_sizes: &[usize]) -> CollectSink {
    let mut graph = AudioGraph::new(ChannelLayout::Mono, 1);
    let chain = graph.clip_chain_mut(0).expect("clip chain");
    chain.push(Gain::new(0.5)).expect("one input");
    chain
        .push(alpha2_audio::Biquad::new(
            alpha2_audio::BiquadKind::LowPass,
            2_000.0,
            0.7,
            0.0,
        ))
        .expect("one input");
    let mut sink = CollectSink::default();
    render_offline(
        &mut graph,
        48_000,
        &[ramp(1_001)],
        block_sizes,
        &mut sink,
        &CancelToken::default(),
    )
    .expect("offline render");
    assert!(sink.finished);
    sink
}

#[test]
fn offline_audio_is_the_same_bits_in_any_block_schedule() {
    let irregular = offline_with_a_filter(&[32, 127, 511]);
    let whole = offline_with_a_filter(&[1_001]);
    assert_eq!(irregular.starts, [0, 32, 159, 670, 702, 829]);
    assert_eq!(whole.starts, [0]);
    assert_eq!(
        irregular
            .samples
            .iter()
            .map(|value| value.to_bits())
            .collect::<Vec<_>>(),
        whole
            .samples
            .iter()
            .map(|value| value.to_bits())
            .collect::<Vec<_>>()
    );
    assert!(whole.samples.iter().any(|value| value.abs() > 0.1));
}

#[test]
fn offline_inputs_must_be_exactly_the_graphs_buses() {
    let plane = || vec![0.25_f32; 64];
    for (name, layout, buses, planes) in [
        (
            "one stereo bus for a two-bus graph",
            ChannelLayout::Stereo,
            2,
            2,
        ),
        (
            "two stereo buses for a one-bus graph",
            ChannelLayout::Stereo,
            1,
            4,
        ),
        ("a stereo bus for a mono graph", ChannelLayout::Mono, 1, 2),
    ] {
        let mut graph = AudioGraph::new(layout, buses);
        let inputs = (0..planes).map(|_| plane()).collect::<Vec<_>>();
        let mut sink = CollectSink::default();
        assert!(
            matches!(
                render_offline(
                    &mut graph,
                    48_000,
                    &inputs,
                    &[64],
                    &mut sink,
                    &CancelToken::default(),
                ),
                Err(OfflineAudioError::InvalidInput)
            ),
            "{name}"
        );
        assert!(!sink.finished, "{name}: nothing is committed");
    }
    let mut graph = AudioGraph::new(ChannelLayout::Stereo, 2);
    let mut sink = CollectSink::default();
    render_offline(
        &mut graph,
        48_000,
        &(0..4).map(|_| plane()).collect::<Vec<_>>(),
        &[64],
        &mut sink,
        &CancelToken::default(),
    )
    .expect("matching buses render");
    assert!(sink.finished);
    assert!(
        sink.samples
            .iter()
            .all(|value| (value - 0.5).abs() < 1.0e-6)
    );
}

#[cfg(feature = "engine")]
fn audio_project(gain: f32) -> EngineProject {
    audio_project_with(gain, |_| {})
}

#[cfg(feature = "engine")]
fn audio_project_with(gain: f32, edit: impl FnOnce(&mut alpha2_model::Project)) -> EngineProject {
    use alpha2_model::{
        Animated, AudioProperties, Clip, ClipId, MediaKind, MediaSource, Project, ProjectId,
        ProjectSettings, Timeline, Track, TrackId, TrackKind,
    };
    use alpha2_time::{FrameRate, TimeRange};

    let second = MediaTime::from_seconds(1);
    let source_id = SourceId::new(String::from("tone")).expect("id");
    let mut clip = Clip::new(
        ClipId::new(String::from("c1")).expect("id"),
        source_id.clone(),
        TimeRange::new(MediaTime::ZERO, second).expect("range"),
        TimeRange::new(MediaTime::ZERO, second).expect("range"),
    );
    clip.audio = AudioProperties {
        gain: Animated::Constant { value: gain },
        ..AudioProperties::default()
    };
    let mut track = Track::new(
        TrackId::new(String::from("a1")).expect("id"),
        "audio",
        TrackKind::Audio,
    );
    track.clips.push(clip);
    let project = Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: ProjectId::new(String::from("native-audio")).expect("id"),
        name: "native".into(),
        settings: ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), 48_000)
            .expect("settings"),
        sources: vec![MediaSource::new(
            source_id,
            "asset://tone",
            MediaKind::Audio,
        )],
        effect_resources: Vec::new(),
        compositions: Vec::new(),
        timeline: Timeline {
            tracks: vec![track],
        },
        audio: alpha2_model::MasterAudio {
            limiter: None,
            ..alpha2_model::MasterAudio::default()
        },
    };
    let mut project = project;
    edit(&mut project);
    EngineProject::new(project).expect("valid project")
}

#[cfg(feature = "engine")]
fn decoded(value: f32, frames: usize) -> DecodedAudioSources {
    let mut sources = DecodedAudioSources::new();
    sources.insert(
        SourceId::new(String::from("tone")).expect("id"),
        AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            channels: vec![vec![value; frames], vec![value; frames]],
        },
    );
    sources
}

#[test]
#[cfg(feature = "engine")]
fn project_audio_renders_through_irregular_blocks_into_a_public_sink() {
    let snapshot = audio_project(0.5);
    let mut sources = decoded(1.0, 48_000);
    let mut sink = CollectSink::default();
    render_project_audio(
        &snapshot,
        &ProjectAudioRequest {
            channels: 2,
            start_sample: 0,
            total_frames: 1_001,
            block_sizes: &[32, 127, 511],
            taps: &[],
        },
        &mut sources,
        &mut sink,
        &CancelToken::default(),
    )
    .expect("project audio render");

    assert!(sink.finished);
    assert_eq!(sink.samples.len(), 1_001);
    assert_eq!(sink.starts[0], 0);
    assert!(
        sink.samples
            .iter()
            .all(|value| (value - 0.5).abs() < 1.0e-5)
    );
}

#[cfg(feature = "engine")]
fn decoded_ramp(frames: usize) -> DecodedAudioSources {
    let mut sources = DecodedAudioSources::new();
    let channel = (0..frames)
        .map(|index| {
            let index = f32::from(u16::try_from(index % 60_000).expect("short ramp"));
            (index * 0.011).sin() * 0.8
        })
        .collect::<Vec<_>>();
    sources.insert(
        SourceId::new(String::from("tone")).expect("id"),
        AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            channels: vec![channel.clone(), channel],
        },
    );
    sources
}

#[cfg(feature = "engine")]
fn project_range(start_sample: i64, block_sizes: &[usize]) -> CollectSink {
    let mut sink = CollectSink::default();
    render_project_audio(
        &audio_project(0.5),
        &ProjectAudioRequest {
            channels: 2,
            start_sample,
            total_frames: 1_001,
            block_sizes,
            taps: &[],
        },
        &mut decoded_ramp(48_000),
        &mut sink,
        &CancelToken::default(),
    )
    .expect("project audio render");
    assert!(sink.finished);
    sink
}

#[test]
#[cfg(feature = "engine")]
fn project_audio_is_the_same_bits_in_any_block_schedule() {
    for start in [0, 12_345] {
        let irregular = project_range(start, &[32, 127, 511]);
        let whole = project_range(start, &[1_001]);
        assert_eq!(
            irregular.starts,
            [0, 32, 159, 670, 702, 829],
            "from {start}"
        );
        assert_eq!(
            irregular
                .samples
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            whole
                .samples
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            "from {start}"
        );
        assert!(whole.samples.iter().any(|value| value.abs() > 0.1));
    }
    let from_zero = project_range(0, &[1_001]);
    let later = project_range(500, &[1_001]);
    assert_eq!(later.samples[..501], from_zero.samples[500..]);
}

/// A 62 s clip through an EQ band and a track compressor into a master reverb and limiter:
/// recursive stages with different leads.
#[cfg(feature = "engine")]
fn effects_project() -> EngineProject {
    use alpha2_model::{AudioEffect, EqBand, EqBandKind, MasterAudio};
    use alpha2_time::TimeRange;
    audio_project_with(1.0, |project| {
        let range = TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(62)).expect("range");
        let track = &mut project.timeline.tracks[0];
        let clip = &mut track.clips[0];
        clip.timeline_range = range;
        clip.source_range = range;
        clip.audio.effects = vec![AudioEffect::Eq {
            bands: vec![EqBand {
                kind: EqBandKind::Peaking,
                frequency_hz: 1_000.0.into(),
                q: 0.7.into(),
                gain_db: 3.0.into(),
            }],
        }];
        track.audio.effects = vec![AudioEffect::Compressor {
            threshold_db: (-30.0).into(),
            ratio: 4.0.into(),
            knee_db: 0.0.into(),
            makeup_db: 0.0.into(),
            attack_ms: 5.0,
            release_ms: 80.0,
            lookahead_ms: 0.0,
            detector: alpha2_model::Detector::Peak,
            detector_filter: None,
            sidechain: None,
        }];
        project.audio = MasterAudio::default();
        project.audio.effects = vec![AudioEffect::Reverb {
            room_size: 0.6,
            damping: 0.4,
            mix: 0.2.into(),
        }];
    })
}

#[test]
#[cfg(feature = "engine")]
fn project_audio_with_effects_is_the_same_bits_in_any_block_schedule() {
    // After every stage's lead, so each stage replays from its own sample
    // rather than timeline zero.
    let start = 60 * 48_000 + 123;
    // A quiet 440 Hz sine, under the compressor's threshold after the clip gain.
    let plane = (0..62 * 48_000)
        .map(|index| {
            let phase = std::f64::consts::TAU * 440.0 * f64::from(index) / 48_000.0;
            #[allow(clippy::cast_possible_truncation)]
            let sample = (phase.sin() * 0.1) as f32;
            sample
        })
        .collect::<Vec<_>>();
    let mut sources = DecodedAudioSources::new();
    sources.insert(
        SourceId::new(String::from("tone")).expect("id"),
        AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            channels: vec![plane.clone(), plane],
        },
    );
    let mut render = |block_sizes: &[usize]| {
        let mut sink = CollectSink::default();
        render_project_audio(
            &effects_project(),
            &ProjectAudioRequest {
                channels: 2,
                start_sample: start,
                total_frames: 4_096,
                block_sizes,
                taps: &[],
            },
            &mut sources,
            &mut sink,
            &CancelToken::default(),
        )
        .expect("project audio render");
        sink.samples
            .iter()
            .map(|value| value.to_bits())
            .collect::<Vec<_>>()
    };
    let whole = render(&[4_096]);
    assert!(whole.iter().any(|&bits| f32::from_bits(bits).abs() > 0.01));
    for schedule in [&[32, 127, 511][..], &[1_001], &[512]] {
        let other = render(schedule);
        let differ = whole.iter().zip(&other).filter(|(a, b)| a != b).count();
        assert_eq!(
            differ,
            0,
            "{schedule:?}: {differ} of {} samples differ",
            whole.len()
        );
    }
}

#[test]
#[cfg(feature = "engine")]
fn project_audio_reports_missing_media_instead_of_committing_silence() {
    let snapshot = audio_project(1.0);
    let mut empty = DecodedAudioSources::new();
    let mut sink = CollectSink::default();
    let error = render_project_audio(
        &snapshot,
        &ProjectAudioRequest {
            channels: 2,
            start_sample: 0,
            total_frames: 256,
            block_sizes: &[128],
            taps: &[],
        },
        &mut empty,
        &mut sink,
        &CancelToken::default(),
    )
    .expect_err("missing media is reported");
    match error {
        OfflineAudioError::MissingSources(sources) => {
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0].as_str(), "tone");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(!sink.finished, "an incomplete mix must not be committed");
}

#[test]
#[cfg(feature = "engine")]
fn project_audio_rejects_empty_schedules_and_cancels_cleanly() {
    let snapshot = audio_project(1.0);
    let mut sources = decoded(1.0, 48_000);
    let mut sink = CollectSink::default();
    for (frames, blocks) in [(0_usize, &[128_usize][..]), (256, &[][..]), (256, &[0][..])] {
        assert!(matches!(
            render_project_audio(
                &snapshot,
                &ProjectAudioRequest {
                    channels: 2,
                    start_sample: 0,
                    total_frames: frames,
                    block_sizes: blocks,
                    taps: &[],
                },
                &mut sources,
                &mut sink,
                &CancelToken::default(),
            ),
            Err(OfflineAudioError::InvalidInput)
        ));
    }

    let cancel = CancelToken::default();
    cancel.cancel();
    assert!(matches!(
        render_project_audio(
            &snapshot,
            &ProjectAudioRequest {
                channels: 2,
                start_sample: 0,
                total_frames: 256,
                block_sizes: &[128],
                taps: &[],
            },
            &mut sources,
            &mut sink,
            &cancel,
        ),
        Err(OfflineAudioError::Sink(EncodeError::Cancelled))
    ));
    assert!(!sink.finished);
}

#[test]
fn a_device_that_lists_only_its_own_channel_count_is_opened_in_stereo() {
    let f32_at = |channels: u16| HostAudioConfig {
        channels,
        min_sample_rate: 44_100,
        max_sample_rate: 96_000,
        format: HostSampleFormat::F32,
    };
    // WASAPI lists only the mix format's channel count, `CoreAudio` the sum of stream channels.
    assert_eq!(
        negotiate_output_config(&[f32_at(6)], 48_000),
        Some(f32_at(6))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(8)], 48_000),
        Some(f32_at(8))
    );
    // ALSA lists every count: stereo, then the fewest above it, then mono.
    let every = (1..=8).map(f32_at).collect::<Vec<_>>();
    assert_eq!(negotiate_output_config(&every, 48_000), Some(f32_at(2)));
    assert_eq!(
        negotiate_output_config(&[f32_at(1), f32_at(8), f32_at(6)], 48_000),
        Some(f32_at(6))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(1)], 48_000),
        Some(f32_at(1))
    );
    assert_eq!(negotiate_output_config(&[f32_at(0)], 48_000), None);
}

#[cfg(feature = "cpal-host")]
#[derive(Default)]
struct Counting {
    renders: Vec<(i64, usize, usize)>,
}

#[cfg(feature = "cpal-host")]
impl RealtimeAudioSource for Counting {
    fn render(&mut self, ctx: &ProcessCtx, output: &mut [&mut [f32]]) {
        self.renders
            .push((ctx.sample_position, output.len(), output[0].len()));
        for (channel, plane) in output.iter_mut().enumerate() {
            for (offset, sample) in plane.iter_mut().enumerate() {
                let position = ctx.sample_position + i64::try_from(offset).expect("offset");
                *sample = f32::from(u16::try_from(position).expect("position"))
                    + f32::from(u8::try_from(channel).expect("channel")) * 0.5;
            }
        }
    }
}

#[test]
#[cfg(feature = "cpal-host")]
fn a_device_buffer_larger_than_the_callback_limit_is_rendered_in_pieces() {
    let mut source = Counting::default();
    let mut planar = [vec![0.0; 512], vec![0.0; 512]];
    let mut position = 0;
    // An ALSA or PipeWire period of 1 024 frames, then a WASAPI buffer's free space.
    for frames in [1_024, 700] {
        let mut data = vec![-1.0; frames * 2];
        assert!(fill_device_buffer(
            &mut source,
            &mut planar,
            &mut data,
            2,
            48_000,
            &mut position,
        ));
        let start = usize::try_from(position).expect("position") - frames;
        for (frame, pair) in data.as_chunks::<2>().0.iter().enumerate() {
            let expected = f32::from(u16::try_from(start + frame).expect("frame"));
            assert_eq!(pair.as_slice(), [expected, expected + 0.5]);
        }
    }
    assert_eq!(position, 1_724);
    assert_eq!(
        source.renders,
        [(0, 2, 512), (512, 2, 512), (1_024, 2, 512), (1_536, 2, 188)]
    );
}

#[test]
#[cfg(feature = "cpal-host")]
fn stereo_fills_a_wider_devices_first_two_channels_and_mono_a_mono_device() {
    let mut source = Counting::default();
    let mut planar = [vec![0.0; 4], vec![0.0; 4]];
    let mut position = 0;
    let mut data = vec![-1.0; 6 * 6];
    assert!(fill_device_buffer(
        &mut source,
        &mut planar,
        &mut data,
        6,
        48_000,
        &mut position
    ));
    for (frame, speakers) in data.as_chunks::<6>().0.iter().enumerate() {
        let expected = f32::from(u8::try_from(frame).expect("frame"));
        assert_eq!(
            speakers.as_slice(),
            [expected, expected + 0.5, 0.0, 0.0, 0.0, 0.0]
        );
    }
    let mut mono = vec![-1.0; 3];
    assert!(fill_device_buffer(
        &mut source,
        &mut planar,
        &mut mono,
        1,
        48_000,
        &mut position
    ));
    assert_eq!(mono, [6.0, 7.0, 8.0]);
    assert_eq!(source.renders, [(0, 2, 4), (4, 2, 2), (6, 1, 3)]);
    // A buffer that is not whole frames plays as silence and does not move the clock.
    let mut torn = vec![-1.0; 5];
    assert!(!fill_device_buffer(
        &mut source,
        &mut planar,
        &mut torn,
        2,
        48_000,
        &mut position
    ));
    assert_eq!(torn, [0.0; 5]);
    assert_eq!(position, 9);
}

#[test]
fn output_negotiation_is_deterministic_without_an_audio_device() {
    let configs = [
        HostAudioConfig {
            channels: 6,
            min_sample_rate: 48_000,
            max_sample_rate: 48_000,
            format: HostSampleFormat::F32,
        },
        HostAudioConfig {
            channels: 1,
            min_sample_rate: 44_100,
            max_sample_rate: 96_000,
            format: HostSampleFormat::F32,
        },
        HostAudioConfig {
            channels: 2,
            min_sample_rate: 48_000,
            max_sample_rate: 48_000,
            format: HostSampleFormat::F32,
        },
        HostAudioConfig {
            channels: 2,
            min_sample_rate: 44_100,
            max_sample_rate: 96_000,
            format: HostSampleFormat::I16,
        },
    ];
    assert_eq!(negotiate_output_config(&configs, 48_000), Some(configs[2]));
    assert_eq!(negotiate_output_config(&configs, 192_000), None);
}

#[test]
#[cfg(feature = "engine")]
fn a_tap_is_written_beside_the_mix_block_for_block() {
    use alpha2_engine::{AudioTap, TapPoint};
    use alpha2_model::{AudioNodeRef, TrackId};

    let snapshot = audio_project_with(0.5, |project| {
        project.audio.gain = alpha2_model::Animated::Constant { value: 0.25 };
    });
    let track = AudioNodeRef::Track(TrackId::new(String::from("a1")).expect("id"));
    let taps = [AudioTap {
        node: track,
        point: TapPoint::PostFader,
    }];
    let request = ProjectAudioRequest {
        channels: 2,
        start_sample: 4_800,
        total_frames: 1_001,
        block_sizes: &[32, 127, 511],
        taps: &taps,
    };
    let mut mix = CollectSink::default();
    let mut stem = CollectSink::default();
    render_project_audio_with_taps(
        &snapshot,
        &request,
        &mut decoded(1.0, 48_000),
        &mut mix,
        &mut [&mut stem],
        &CancelToken::default(),
    )
    .expect("project audio render");
    assert!(mix.finished && stem.finished);
    assert_eq!(stem.starts, mix.starts, "a tap block for each mix block");
    assert_eq!(stem.samples.len(), 1_001);
    assert!(
        stem.samples
            .iter()
            .zip(&mix.samples)
            .all(|(stem, mix)| (stem * 0.25).to_bits() == mix.to_bits() && *stem != 0.0),
        "the tap is read before the master's gain"
    );

    let mut unpaired = CollectSink::default();
    assert!(
        matches!(
            render_project_audio(
                &snapshot,
                &request,
                &mut decoded(1.0, 48_000),
                &mut unpaired,
                &CancelToken::default(),
            ),
            Err(OfflineAudioError::InvalidInput)
        ),
        "a tap without its sink"
    );
    let absent = [AudioTap {
        node: AudioNodeRef::Track(TrackId::new(String::from("absent")).expect("id")),
        point: TapPoint::PreFader,
    }];
    assert!(matches!(
        render_project_audio_with_taps(
            &snapshot,
            &ProjectAudioRequest {
                taps: &absent,
                ..request
            },
            &mut decoded(1.0, 48_000),
            &mut unpaired,
            &mut [&mut CollectSink::default()],
            &CancelToken::default(),
        ),
        Err(OfflineAudioError::Engine(_))
    ));
}

#[cfg(feature = "engine")]
const TONE_SECONDS: usize = 3;

#[cfg(feature = "engine")]
fn tone_project() -> EngineProject {
    audio_project_with(1.0, |project| {
        let range = alpha2_time::TimeRange::new(
            MediaTime::ZERO,
            MediaTime::from_seconds(i64::try_from(TONE_SECONDS).expect("seconds")),
        )
        .expect("range");
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.timeline_range = range;
        clip.source_range = range;
    })
}

#[cfg(feature = "engine")]
fn tone(amplitude: f32) -> DecodedAudioSources {
    let frames = TONE_SECONDS * 48_000;
    let channel = (0..frames)
        .map(|index| {
            let phase = f32::from(u16::try_from(index % 48).expect("phase")) / 48.0;
            amplitude * (phase * std::f32::consts::TAU).sin()
        })
        .collect::<Vec<_>>();
    let mut sources = DecodedAudioSources::new();
    sources.insert(
        SourceId::new(String::from("tone")).expect("id"),
        AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            channels: vec![channel.clone(), channel],
        },
    );
    sources
}

#[cfg(feature = "engine")]
fn tone_request(taps: &[alpha2_engine::AudioTap]) -> ProjectAudioRequest<'_> {
    ProjectAudioRequest {
        channels: 2,
        start_sample: 0,
        total_frames: TONE_SECONDS * 48_000,
        block_sizes: &[4_096],
        taps,
    }
}

#[cfg(feature = "engine")]
fn normalized(
    amplitude: f32,
    target: LoudnessTarget,
) -> (Result<LoudnessOutcome, OfflineAudioError>, CollectSink) {
    let mut sink = CollectSink::default();
    let outcome = render_project_audio_normalized(
        &tone_project(),
        &tone_request(&[]),
        target,
        &mut tone(amplitude),
        (&mut sink, &mut []),
        &CancelToken::default(),
    );
    (outcome, sink)
}

#[test]
#[cfg(feature = "engine")]
fn a_normalized_render_measures_at_its_target() {
    use alpha2_engine::{AudioTap, TapPoint};

    let target = LoudnessTarget::new(-23.0, DEFAULT_TRUE_PEAK_CEILING_DBTP).expect("target");
    for amplitude in [0.02, 0.5] {
        let (outcome, sink) = normalized(amplitude, target);
        let outcome = outcome.expect("normalized");
        assert!(sink.finished);
        assert_eq!(sink.samples.len(), TONE_SECONDS * 48_000);
        let plan = outcome.applied.expect("a plan");
        assert!(!plan.peak_limited, "{amplitude}: {plan:?}");
        let measured = outcome.measured.integrated_lufs.expect("measured");
        assert!((measured - -23.0).abs() > 3.0, "{amplitude}: {measured}");
        let output = outcome
            .output
            .and_then(|output| output.integrated_lufs)
            .expect("output");
        assert!((output - -23.0).abs() < 0.2, "{amplitude}: {output}");
        let json = outcome.to_json();
        assert_eq!(json["targetLufs"], -23.0);
        assert_eq!(json["applied"]["gainDb"], plan.gain_db);
    }

    let taps = [AudioTap {
        node: alpha2_model::AudioNodeRef::Track(
            alpha2_model::TrackId::new(String::from("a1")).expect("id"),
        ),
        point: TapPoint::PostFader,
    }];
    let (mut mix, mut stem) = (CollectSink::default(), CollectSink::default());
    render_project_audio_normalized(
        &tone_project(),
        &tone_request(&taps),
        target,
        &mut tone(0.5),
        (&mut mix, &mut [&mut stem]),
        &CancelToken::default(),
    )
    .expect("normalized with a tap");
    let peak = |samples: &[f32]| {
        samples
            .iter()
            .fold(0.0_f32, |peak, value| peak.max(value.abs()))
    };
    assert!(
        (peak(&stem.samples) - 0.5).abs() < 1.0e-3,
        "the tap has no gain"
    );
    assert!(peak(&mix.samples) < 0.2, "the mix has the gain");
}

#[test]
#[cfg(feature = "engine")]
fn the_ceiling_limits_a_render_that_would_pass_it() {
    let target = LoudnessTarget::new(0.0, -1.0).expect("target");
    let (outcome, _) = normalized(0.5, target);
    let outcome = outcome.expect("normalized");
    let plan = outcome.applied.expect("a plan");
    assert!(plan.peak_limited);
    let output = outcome.output.expect("output");
    assert!(output.integrated_lufs.expect("loudness") < -0.5);
    assert!(
        output.true_peak_dbtp.expect("peak") <= -1.0 + 0.05,
        "{output:?}"
    );
}

#[test]
#[cfg(feature = "engine")]
fn the_plan_is_the_one_the_browser_module_makes() {
    let target = LoudnessTarget::new(-16.0, -2.0).expect("target");
    let (outcome, _) = normalized(0.1, target);
    let outcome = outcome.expect("normalized");
    assert_eq!(
        outcome.applied,
        alpha2_audio::LoudnessNormalization::plan(
            &outcome.measured,
            target.target_lufs,
            target.true_peak_ceiling_dbtp,
            outcome.limiter_threshold,
        )
    );
}

#[cfg(feature = "engine")]
struct CancelOnPrepare(DecodedAudioSources, CancelToken);

#[cfg(feature = "engine")]
impl AudioBlockProvider for CancelOnPrepare {
    fn block(
        &self,
        source: &SourceId,
        stream: Option<u32>,
        start_sample: i64,
        frames: usize,
    ) -> Option<alpha2_media::AudioSpan<'_>> {
        self.0.block(source, stream, start_sample, frames)
    }
}

#[cfg(feature = "engine")]
impl ProjectAudioSources for CancelOnPrepare {
    fn prepare(
        &mut self,
        _needs: &[alpha2_engine::AudioNeed],
        _cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.1.cancel();
        Ok(())
    }
}

#[test]
#[cfg(feature = "engine")]
fn a_cancel_in_the_first_pass_writes_nothing() {
    let cancel = CancelToken::default();
    let mut sources = CancelOnPrepare(tone(0.5), cancel.clone());
    let mut sink = CollectSink::default();
    let outcome = render_project_audio_normalized(
        &tone_project(),
        &tone_request(&[]),
        LoudnessTarget::new(-23.0, -1.0).expect("target"),
        &mut sources,
        (&mut sink, &mut []),
        &cancel,
    );
    assert!(matches!(
        outcome,
        Err(OfflineAudioError::Sink(EncodeError::Cancelled))
    ));
    assert!(sink.starts.is_empty() && !sink.finished);

    let mut sink = CollectSink::default();
    let outcome = render_project_audio_normalized(
        &tone_project(),
        &tone_request(&[]),
        LoudnessTarget::new(-23.0, -1.0).expect("target"),
        &mut DecodedAudioSources::new(),
        (&mut sink, &mut []),
        &CancelToken::default(),
    );
    assert!(matches!(outcome, Err(OfflineAudioError::MissingSources(_))));
    assert!(sink.starts.is_empty() && !sink.finished);
}

#[test]
fn a_loudness_target_out_of_range_names_its_field() {
    assert!(
        LoudnessTarget::new(1.0, -1.0)
            .expect_err("loud")
            .starts_with("loudness.targetLufs")
    );
    assert!(
        LoudnessTarget::new(-14.0, -21.0)
            .expect_err("low ceiling")
            .starts_with("loudness.truePeakCeilingDbtp")
    );
}
