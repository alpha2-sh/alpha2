use alpha2_host_media::DEFAULT_TRUE_PEAK_CEILING_DBTP;
use alpha2_media::AudioBlock;
use alpha2_time::MediaTime;

use super::*;
use crate::audio_windows::{WindowedAudioDecoder, WindowedAudioSources};

#[derive(Default)]
pub(crate) struct CollectSink {
    pub(crate) samples: Vec<f32>,
    pub(crate) starts: Vec<i64>,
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

pub(crate) fn audio_project(gain: f32) -> EngineProject {
    audio_project_with(gain, |_| {})
}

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

pub(crate) fn decoded(value: f32, frames: usize) -> DecodedAudioSources {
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
        ProjectAudioError::MissingSources(sources) => {
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0].as_str(), "tone");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(!sink.finished, "an incomplete mix must not be committed");
}

#[test]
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
            Err(ProjectAudioError::InvalidInput)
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
        Err(ProjectAudioError::Sink(EncodeError::Cancelled))
    ));
    assert!(!sink.finished);
}

#[test]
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
            Err(ProjectAudioError::InvalidInput)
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
        Err(ProjectAudioError::Engine(_))
    ));
}

const TONE_SECONDS: usize = 3;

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

fn tone_request(taps: &[alpha2_engine::AudioTap]) -> ProjectAudioRequest<'_> {
    ProjectAudioRequest {
        channels: 2,
        start_sample: 0,
        total_frames: TONE_SECONDS * 48_000,
        block_sizes: &[4_096],
        taps,
    }
}

fn normalized(
    amplitude: f32,
    target: LoudnessTarget,
) -> (Result<LoudnessOutcome, ProjectAudioError>, CollectSink) {
    let mut sink = CollectSink::default();
    let mut measured = Vec::new();
    let outcome = render_project_audio_normalized(
        &tone_project(),
        &tone_request(&[]),
        (target, Box::new(tone(amplitude))),
        &mut tone(amplitude),
        (&mut sink, &mut []),
        &CancelToken::default(),
        |done| {
            measured.push(done);
            Ok(())
        },
    );
    if outcome.is_ok() {
        assert_eq!(measured.first(), Some(&0));
        assert_eq!(measured.last(), Some(&(TONE_SECONDS * 48_000)));
        assert!(measured.is_sorted());
    }
    (outcome, sink)
}

#[test]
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
        (target, Box::new(tone(0.5))),
        &mut tone(0.5),
        (&mut mix, &mut [&mut stem]),
        &CancelToken::default(),
        |_| Ok(()),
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

struct CancelOnPrepare(DecodedAudioSources, CancelToken);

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
fn a_cancel_in_the_first_pass_writes_nothing() {
    let cancel = CancelToken::default();
    let metering = CancelOnPrepare(tone(0.5), cancel.clone());
    let mut sink = CollectSink::default();
    let outcome = render_project_audio_normalized(
        &tone_project(),
        &tone_request(&[]),
        (
            LoudnessTarget::new(-23.0, -1.0).expect("target"),
            Box::new(metering),
        ),
        &mut tone(0.5),
        (&mut sink, &mut []),
        &cancel,
        |_| Ok(()),
    );
    assert!(matches!(
        outcome,
        Err(ProjectAudioError::Sink(EncodeError::Cancelled))
    ));
    assert!(sink.starts.is_empty() && !sink.finished);

    let mut sink = CollectSink::default();
    let outcome = render_project_audio_normalized(
        &tone_project(),
        &tone_request(&[]),
        (
            LoudnessTarget::new(-23.0, -1.0).expect("target"),
            Box::new(DecodedAudioSources::new()),
        ),
        &mut tone(0.5),
        (&mut sink, &mut []),
        &CancelToken::default(),
        |_| Ok(()),
    );
    assert!(matches!(outcome, Err(ProjectAudioError::MissingSources(_))));
    assert!(sink.starts.is_empty() && !sink.finished);
}

struct Hum {
    next: i64,
    speakers: alpha2_media::SpeakerLayout,
}

impl Hum {
    fn block(&mut self) -> alpha2_media::DecodeEvent {
        let start_sample = self.next;
        self.next += 1_024;
        #[expect(clippy::cast_precision_loss, reason = "the test reads one minute")]
        let samples = (start_sample..self.next)
            .map(|sample| (sample as f32 * 0.0131).sin() * 0.4)
            .collect::<Vec<_>>();
        alpha2_media::DecodeEvent::Audio(AudioBlock {
            start_sample,
            sample_rate: 48_000,
            speakers: self.speakers,
            channels: vec![samples; self.speakers.channels()],
        })
    }
}

impl alpha2_media::Decoder for Hum {
    fn streams(&self) -> &[alpha2_media::StreamInfo] {
        &[]
    }

    fn flush(&mut self) -> Result<(), alpha2_media::DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: alpha2_media::DecodeRequest,
        _cancel: &CancelToken,
    ) -> Result<alpha2_media::DecodeResult, alpha2_media::DecodeError> {
        self.next = crate::audio_windows::ticks_to_samples(request.time.ticks(), 48_000);
        let event = self.block();
        Ok(alpha2_media::DecodeResult { request, event })
    }

    fn decode_next(
        &mut self,
        _cancel: &CancelToken,
    ) -> Result<alpha2_media::DecodeEvent, alpha2_media::DecodeError> {
        Ok(self.block())
    }
}

impl WindowedAudioDecoder for Hum {
    fn channels(&self) -> usize {
        self.speakers.channels()
    }

    fn speakers(&self) -> alpha2_media::SpeakerLayout {
        self.speakers
    }
}

const HUMMING_TRACKS: u64 = 8;

fn humming_tracks_under_a_slow_compressor() -> EngineProject {
    use alpha2_model::{AudioEffect, ClipId, TrackId};
    use alpha2_time::TimeRange;
    audio_project_with(0.2, |project| {
        let minute = TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(60)).expect("range");
        let (track, source) = (
            project.timeline.tracks[0].clone(),
            project.sources[0].clone(),
        );
        project.timeline.tracks.clear();
        project.sources.clear();
        for index in 0..HUMMING_TRACKS {
            let (mut track, mut source) = (track.clone(), source.clone());
            source.id = SourceId::new(format!("hum{index}")).expect("id");
            track.id = TrackId::new(format!("a{index}")).expect("id");
            let clip = &mut track.clips[0];
            clip.id = ClipId::new(format!("c{index}")).expect("id");
            clip.source_id = source.id.clone();
            clip.timeline_range = minute;
            clip.source_range = minute;
            project.timeline.tracks.push(track);
            project.sources.push(source);
        }
        project.audio.effects = vec![AudioEffect::Compressor {
            threshold_db: (-30.0).into(),
            ratio: 4.0.into(),
            knee_db: 0.0.into(),
            makeup_db: 0.0.into(),
            attack_ms: 5.0,
            release_ms: 1_000.0,
            lookahead_ms: 0.0,
            detector: alpha2_model::Detector::Peak,
            detector_filter: None,
            sidechain: None,
        }];
    })
}

fn humming(byte_budget: u64, speakers: alpha2_media::SpeakerLayout) -> WindowedAudioSources<Hum> {
    WindowedAudioSources::new(
        48_000,
        byte_budget,
        std::sync::Arc::new(move |_, _| Ok(Hum { next: 0, speakers })),
    )
}

fn a_later_part(byte_budget: u64) -> Result<(Vec<u32>, u64), ProjectAudioError> {
    let mut sources = humming(byte_budget, alpha2_media::SpeakerLayout::MONO);
    let mut sink = CollectSink::default();
    render_project_audio(
        &humming_tracks_under_a_slow_compressor(),
        &ProjectAudioRequest {
            channels: 2,
            start_sample: 40 * 48_000,
            total_frames: 9_000,
            block_sizes: &[4_096],
            taps: &[],
        },
        &mut sources,
        &mut sink,
        &CancelToken::default(),
    )?;
    let bits = sink.samples.iter().map(|value| value.to_bits()).collect();
    Ok((bits, sources.peak_bytes()))
}

#[test]
fn an_export_from_a_later_part_settles_within_the_budget() {
    let two_seconds_of_each_track = HUMMING_TRACKS * 2 * 48_000 * 4;
    let (samples, _) = a_later_part(two_seconds_of_each_track).expect("fits");
    let (unbounded, peak) = a_later_part(1 << 30).expect("fits");
    assert_eq!(samples, unbounded);
    assert!(peak < two_seconds_of_each_track, "{peak} bytes held");
}

#[test]
fn a_fast_stretched_clip_fits_the_window_budget() {
    use alpha2_model::TimeMap;
    use alpha2_time::TimeRange;
    let phone_preview_budget = 64 << 20;
    for speed in [16, 20, 60, 200] {
        for time_map in [TimeMap::Forward, TimeMap::Reverse] {
            let snapshot = audio_project_with(1.0, |project| {
                let clip = &mut project.timeline.tracks[0].clips[0];
                clip.timeline_range =
                    TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(5)).expect("range");
                clip.source_range =
                    TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(5 * speed))
                        .expect("range");
                clip.time_map = time_map.clone();
                clip.audio.preserve_pitch = true;
            });
            let surround = alpha2_media::SpeakerLayout::default_for(6).expect("5.1");
            let mut sink = CollectSink::default();
            render_project_audio(
                &snapshot,
                &ProjectAudioRequest {
                    channels: 2,
                    start_sample: 0,
                    total_frames: 5 * 48_000,
                    block_sizes: &[4_096],
                    taps: &[],
                },
                &mut humming(phone_preview_budget, surround),
                &mut sink,
                &CancelToken::default(),
            )
            .unwrap_or_else(|error| panic!("{speed}x {time_map:?}: {error}"));
            assert!(sink.samples.iter().any(|sample| sample.abs() > 0.2));
        }
    }
}

fn far_raised_clip(start_sample: i64, block_size: usize) -> Vec<u32> {
    use alpha2_model::AudioEffect;
    use alpha2_time::TimeRange;
    const MOST_STEPS: u32 = 400;
    let snapshot = audio_project_with(0.5, |project| {
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.timeline_range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(6)).expect("range");
        clip.source_range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(24)).expect("range");
        clip.audio.preserve_pitch = false;
        clip.audio.pitch_cents = 2_400.0;
        project.audio.effects = vec![AudioEffect::Reverb {
            room_size: 0.1,
            damping: 0.4,
            mix: 0.2.into(),
        }];
    });
    let mut sources = humming(1 << 30, alpha2_media::SpeakerLayout::MONO);
    let mut renderer = AudioRenderer::new(&snapshot, 2, block_size).expect("renderer");
    let mut steps = 0;
    settle_project_audio(
        &mut renderer,
        &snapshot,
        &mut sources,
        start_sample,
        &CancelToken::default(),
        || {
            steps += 1;
            assert!(steps < MOST_STEPS, "no end from {start_sample}");
            Ok::<(), ProjectAudioError>(())
        },
    )
    .expect("settles");
    let needs = renderer
        .audio_needs(&snapshot, start_sample, block_size)
        .expect("needs");
    sources
        .prepare(&needs, &CancelToken::default())
        .expect("fits");
    renderer
        .render(
            &snapshot,
            start_sample,
            block_size,
            &sources,
            TransportState::Playing,
        )
        .expect("renders");
    let mixed = &renderer.channel(0)[..block_size];
    mixed.iter().map(|sample| sample.to_bits()).collect()
}

#[test]
fn an_export_of_a_far_raised_clip_settles_from_any_sample() {
    for start in [48_000, 55_919] {
        let whole = far_raised_clip(start, 4_096);
        assert_eq!(whole[..512], far_raised_clip(start, 512), "from {start}");
        assert!(whole.iter().any(|&bits| f32::from_bits(bits).abs() > 0.01));
    }
}

#[test]
fn six_fast_stretched_stereo_clips_fit_the_window_budget_from_their_middle() {
    use alpha2_model::{ClipId, TimeMap, TrackId};
    use alpha2_time::TimeRange;
    let phone_preview_budget = 64 << 20;
    let snapshot = audio_project_with(0.1, |project| {
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.timeline_range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(5)).expect("range");
        clip.source_range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(5 * 16)).expect("range");
        clip.time_map = TimeMap::Forward;
        clip.audio.preserve_pitch = true;
        let (source, track) = (
            project.sources[0].clone(),
            project.timeline.tracks[0].clone(),
        );
        for number in 1..6 {
            let id = SourceId::new(format!("tone {number}")).expect("id");
            let mut source = source.clone();
            source.id = id.clone();
            project.sources.push(source);
            let mut track = track.clone();
            track.id = TrackId::new(format!("track {number}")).expect("id");
            track.clips[0].id = ClipId::new(format!("clip {number}")).expect("id");
            track.clips[0].source_id = id;
            project.timeline.tracks.push(track);
        }
    });
    let stereo = alpha2_media::SpeakerLayout::default_for(2).expect("stereo");
    let segment_border = 3 * 64 * 960;
    let mut sink = CollectSink::default();
    render_project_audio(
        &snapshot,
        &ProjectAudioRequest {
            channels: 2,
            start_sample: segment_border - 700,
            total_frames: 48_000,
            block_sizes: &[1_024],
            taps: &[],
        },
        &mut humming(phone_preview_budget, stereo),
        &mut sink,
        &CancelToken::default(),
    )
    .expect("the windows fit");
    assert!(sink.samples.iter().any(|sample| sample.abs() > 0.1));
}

#[cfg(feature = "cpal-host")]
#[test]
fn an_edited_fast_clip_plays_and_loops_on_within_the_window_budget() {
    use crate::preview_audio::Mixer;
    use alpha2_model::TimeMap;
    use alpha2_time::TimeRange;
    let phone_preview_budget = 64 << 20;
    let reading_from = |second: i64| {
        audio_project_with(1.0, |project| {
            let clip = &mut project.timeline.tracks[0].clips[0];
            clip.timeline_range =
                TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(8)).expect("range");
            clip.source_range = TimeRange::new(
                MediaTime::from_seconds(second),
                MediaTime::from_seconds(second + 8 * 16),
            )
            .expect("range");
            clip.time_map = TimeMap::Forward;
            clip.audio.preserve_pitch = true;
        })
    };
    let mixer = |project| {
        let surround = alpha2_media::SpeakerLayout::default_for(6).expect("5.1");
        Mixer::new(project, humming(phone_preview_budget, surround)).expect("mix")
    };
    let block_at = |mixer: &mut Mixer<_>, at: i64| {
        let block = mixer.block(at, 1_024, &CancelToken::default());
        block
            .unwrap_or_else(|error| panic!("the block at {at}: {error}"))
            .channels
    };
    let segment_border = 3 * 64 * 960;
    let start = segment_border - 700;
    let mut playing = mixer(reading_from(0));
    playing.set_loop_start(Some(start));
    let before = block_at(&mut playing, start);
    playing
        .replace(reading_from(1), |_| {})
        .expect("the same audio graph");
    let mut fresh = mixer(reading_from(1));
    let first = block_at(&mut fresh, start);
    assert_ne!(before, first);
    let next = start + 1_024;
    assert_eq!(block_at(&mut playing, next), block_at(&mut fresh, next));
    assert_eq!(block_at(&mut playing, start), first);
}
