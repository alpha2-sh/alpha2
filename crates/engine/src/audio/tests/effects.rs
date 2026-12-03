//! The effect set: each effect of the model is the processor it names, wherever it is placed.

use super::*;

use alpha2_audio::{
    Biquad, BiquadKind, Compressor, CompressorSettings, Delay, Detector, DetectorFilter, Expander,
    ExpanderSettings, Matrix,
};
use alpha2_model::{AudioBus, BusId, EqBand, EqBandKind};

const FRAMES: usize = 6_000;

fn noise() -> Vec<f32> {
    let mut state = 77_u32;
    (0..RATE as usize)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f32::from(u16::try_from(state >> 16).expect("16 bits")) / 65_536.0 - 0.5
        })
        .collect()
}

fn source() -> Plane {
    let plane = noise();
    Plane(AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::STEREO,
        channels: vec![plane.clone(), plane],
    })
}

type Reference = fn() -> Box<dyn Processor>;

fn band(kind: EqBandKind) -> AudioEffect {
    AudioEffect::Eq {
        bands: vec![EqBand {
            kind,
            frequency_hz: 1_200.0.into(),
            q: 0.9.into(),
            gain_db: 5.0.into(),
        }],
    }
}

fn new_effects() -> Vec<(&'static str, AudioEffect, Reference)> {
    vec![
        ("a low shelf", band(EqBandKind::LowShelf), || {
            Box::new(Biquad::new(BiquadKind::LowShelf, 1_200.0, 0.9, 5.0))
        }),
        ("a high shelf", band(EqBandKind::HighShelf), || {
            Box::new(Biquad::new(BiquadKind::HighShelf, 1_200.0, 0.9, 5.0))
        }),
        ("a notch", band(EqBandKind::Notch), || {
            Box::new(Biquad::new(BiquadKind::Notch, 1_200.0, 0.9, 5.0))
        }),
        ("a band pass", band(EqBandKind::BandPass), || {
            Box::new(Biquad::new(BiquadKind::BandPass, 1_200.0, 0.9, 5.0))
        }),
        ("an all pass", band(EqBandKind::AllPass), || {
            Box::new(Biquad::new(BiquadKind::AllPass, 1_200.0, 0.9, 5.0))
        }),
        (
            "a soft-knee RMS compressor with makeup and a detector filter",
            AudioEffect::Compressor {
                threshold_db: (-30.0).into(),
                ratio: 4.0.into(),
                knee_db: 6.0.into(),
                makeup_db: 3.0.into(),
                attack_ms: 2.0,
                release_ms: 40.0,
                lookahead_ms: 0.0,
                detector: alpha2_model::Detector::Rms,
                detector_filter: Some(alpha2_model::DetectorFilter {
                    kind: EqBandKind::HighPass,
                    frequency_hz: 2_000.0,
                    q: 0.7,
                }),
                sidechain: None,
            },
            || {
                Box::new(Compressor::new(CompressorSettings {
                    knee_db: 6.0,
                    makeup_db: 3.0,
                    detector: Detector::Rms,
                    detector_filter: Some(DetectorFilter {
                        kind: BiquadKind::HighPass,
                        frequency_hz: 2_000.0,
                        q: 0.7,
                    }),
                    ..CompressorSettings::new(-30.0, 4.0, 2.0, 40.0)
                }))
            },
        ),
        (
            "an expander",
            AudioEffect::Expander {
                threshold_db: (-14.0).into(),
                ratio: 3.0.into(),
                range_db: 30.0.into(),
                attack_ms: 1.0,
                hold_ms: 2.0,
                release_ms: 30.0,
                lookahead_ms: 0.0,
                detector_filter: None,
                sidechain: None,
            },
            || {
                Box::new(Expander::new(ExpanderSettings {
                    range_db: 30.0,
                    hold_ms: 2.0,
                    ..ExpanderSettings::new(-14.0, 3.0, 1.0, 30.0)
                }))
            },
        ),
        (
            "a delay",
            AudioEffect::Delay {
                time_ms: 7.0,
                feedback: 0.5.into(),
                mix: 0.4.into(),
            },
            || Box::new(Delay::new(7.0, 0.5, 0.4)),
        ),
        (
            "a matrix",
            AudioEffect::Matrix {
                left: [0.75.into(), (-0.25).into()],
                right: [0.5.into(), 1.5.into()],
            },
            || Box::new(Matrix::new([0.75, -0.25], [0.5, 1.5])),
        ),
    ]
}

fn through(reference: Reference) -> [Vec<f32>; 2] {
    let mut processor = reference();
    processor.prepare(RATE, FRAMES);
    let plane = noise();
    let mut output = [vec![0.0; FRAMES], vec![0.0; FRAMES]];
    let (left, right) = output.split_at_mut(1);
    processor.process(
        &ProcessCtx {
            position: MediaTime::ZERO,
            sample_position: 0,
            sample_rate: RATE,
            transport: TransportState::Playing,
        },
        &[&plane[..FRAMES], &plane[..FRAMES]],
        &mut [&mut left[0], &mut right[0]],
    );
    output
}

fn mixed(project: Project) -> [Vec<f32>; 2] {
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let provider = source();
    let mut output = [Vec::new(), Vec::new()];
    for start in (0..FRAMES).step_by(500) {
        let frames = 500.min(FRAMES - start);
        let status = renderer
            .render(
                &snapshot,
                i64::try_from(start).expect("small"),
                frames,
                &provider,
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete());
        for (channel, plane) in output.iter_mut().enumerate() {
            plane.extend_from_slice(&renderer.channel(channel)[..frames]);
        }
    }
    output
}

fn placed(place: &str, effect: AudioEffect) -> Project {
    let mut track = track("a1", vec![audio_clip("c1", "tone", 0, ms_ticks(1_000))]);
    let mut buses = Vec::new();
    let mut master = Vec::new();
    match place {
        "clip" => track.clips[0].audio.effects = vec![effect],
        "track" => track.audio.effects = vec![effect],
        "bus" => {
            let id = BusId::new("group".to_owned()).expect("id");
            track.audio.output = Some(id.clone());
            buses.push(AudioBus {
                effects: vec![effect],
                ..AudioBus::new(id)
            });
        }
        _ => master.push(effect),
    }
    let mut placed = project(vec![track], vec!["tone"]);
    placed.audio.buses = buses;
    placed.audio.effects = master;
    placed
}

fn ms_ticks(value: i64) -> i64 {
    value * TICKS_PER_SECOND / 1_000
}

#[test]
fn each_new_effect_runs_on_a_clip_a_track_a_bus_and_the_master() {
    for (name, effect, reference) in new_effects() {
        let expected = through(reference);
        assert!(
            expected[0]
                .iter()
                .zip(&noise())
                .any(|(processed, dry)| processed.to_bits() != dry.to_bits()),
            "{name} changes the signal"
        );
        for place in ["clip", "track", "bus", "master"] {
            let output = mixed(placed(place, effect.clone()));
            for channel in 0..2 {
                let differs = output[channel]
                    .iter()
                    .zip(&expected[channel])
                    .position(|(mixed, expected)| mixed.to_bits() != expected.to_bits());
                assert_eq!(
                    differs, None,
                    "{name} on the {place}, channel {channel}: the first sample that differs"
                );
            }
        }
    }
}

#[test]
fn an_expander_with_a_lookahead_stays_aligned_and_takes_a_key() {
    let gate = |sidechain: Option<AudioNodeRef>| AudioEffect::Expander {
        threshold_db: (-20.0).into(),
        ratio: 100.0.into(),
        range_db: 96.0.into(),
        attack_ms: 1.0,
        hold_ms: 0.0,
        release_ms: 10.0,
        lookahead_ms: 10.0,
        detector_filter: None,
        sidechain,
    };
    let mut gated = track("a1", vec![audio_clip("c1", "tone", 0, ms_ticks(1_000))]);
    gated.audio.effects = vec![gate(None)];
    let snapshot = EngineProject::new(project(vec![gated], vec!["tone"])).expect("valid project");
    let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    assert_eq!(renderer.required_lookahead_samples(), 480);
    let output = render_all(&snapshot, &impulse_at(2_000, RATE as usize), 4_000, 512);
    let loudest = output
        .iter()
        .enumerate()
        .max_by(|left, right| left.1.abs().total_cmp(&right.1.abs()))
        .map(|(index, _)| index);
    assert_eq!(
        loudest,
        Some(2_000),
        "the gated impulse stays on its sample"
    );

    let mut voice = track("voice", vec![audio_clip("c2", "voice", 0, ms_ticks(100))]);
    voice.audio.gain = Animated::Constant { value: 0.0 };
    let mut music = track("music", vec![audio_clip("c1", "music", 0, ms_ticks(1_000))]);
    music.audio.effects = vec![gate(Some(AudioNodeRef::Track(
        TrackId::new("voice".to_owned()).expect("id"),
    )))];
    let keyed = project(vec![music, voice], vec!["music", "voice"]);
    let fixture = Fixture::new(vec![("music", 0.5, 2), ("voice", 0.5, 2)]);
    let snapshot = EngineProject::new(keyed).expect("valid project");
    let output = render_all(&snapshot, &fixture, 24_000, 512);
    assert!(
        output[2_400] > 0.49,
        "open while the key sounds: {}",
        output[2_400]
    );
    assert!(
        output[23_999].abs() < 1.0e-3,
        "closed after the key ends: {}",
        output[23_999]
    );
}

#[test]
fn a_delay_and_an_expander_settle_after_a_seek() {
    let mut track = track("a1", vec![audio_clip("c1", "tone", 0, ms_ticks(1_000))]);
    track.audio.effects = vec![
        AudioEffect::Delay {
            time_ms: 20.0,
            feedback: 0.3.into(),
            mix: 0.5.into(),
        },
        AudioEffect::Expander {
            threshold_db: (-12.0).into(),
            ratio: 2.0.into(),
            range_db: 24.0.into(),
            attack_ms: 1.0,
            hold_ms: 5.0,
            release_ms: 20.0,
            lookahead_ms: 2.0,
            detector_filter: None,
            sidechain: None,
        },
    ];
    let snapshot = EngineProject::new(project(vec![track], vec!["tone"])).expect("valid project");
    let provider = source();
    let whole = render_all(&snapshot, &provider, 40_000, 512);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    renderer
        .render(&snapshot, 39_000, 512, &provider, TransportState::Playing)
        .expect("render");
    let after_a_seek = &renderer.channel(0)[..512];
    let worst = after_a_seek
        .iter()
        .zip(&whole[39_000..39_512])
        .map(|(seek, played)| (seek - played).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        worst <= 1.0e-6,
        "a seek differs from uninterrupted playback by {worst}"
    );
}
