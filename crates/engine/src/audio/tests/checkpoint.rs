//! Going back to a kept state against settling again.

use super::routing::{bus, bus_id, latency, send};
use super::*;

use alpha2_model::{Detector, DetectorFilter, EqBand, EqBandKind, SendTap};

const SECONDS: i64 = 14;
const LOOP: i64 = 10;
const BLOCK: usize = 500;

fn moving(from: f32, to: f32) -> Animated<f32> {
    let second = TICKS_PER_SECOND;
    keyframed(
        &[0, second * 9, second * 10 + 777, second * 11],
        &[from, to],
        &Interpolation::Linear,
    )
}

fn every_effect(key: &str) -> Vec<AudioEffect> {
    let key = || AudioNodeRef::Track(TrackId::new(key.to_owned()).expect("id"));
    let filter = DetectorFilter {
        kind: EqBandKind::HighPass,
        frequency_hz: 120.0,
        q: 0.7,
    };
    vec![
        AudioEffect::Eq {
            bands: vec![EqBand {
                kind: EqBandKind::Peaking,
                frequency_hz: moving(300.0, 1_500.0),
                q: 1.0.into(),
                gain_db: moving(-6.0, 6.0),
            }],
        },
        AudioEffect::Compressor {
            threshold_db: moving(-30.0, -10.0),
            ratio: moving(2.0, 8.0),
            knee_db: 6.0.into(),
            makeup_db: moving(0.0, 3.0),
            attack_ms: 10.0,
            release_ms: 200.0,
            lookahead_ms: 4.0,
            detector: Detector::Rms,
            detector_filter: Some(filter),
            sidechain: Some(key()),
        },
        AudioEffect::Expander {
            threshold_db: moving(-30.0, -10.0),
            ratio: 3.0.into(),
            range_db: 40.0.into(),
            attack_ms: 5.0,
            hold_ms: 90.0,
            release_ms: 150.0,
            lookahead_ms: 3.0,
            detector_filter: Some(filter),
            sidechain: Some(key()),
        },
        AudioEffect::Delay {
            time_ms: 130.0,
            feedback: moving(0.2, 0.7),
            mix: moving(0.2, 0.8),
        },
        AudioEffect::Matrix {
            left: [moving(1.0, 0.5), 0.1.into()],
            right: [0.2.into(), moving(0.5, 1.0)],
        },
        AudioEffect::Ducker {
            sidechain: key(),
            threshold: moving(0.05, 0.2),
            depth_db: moving(-24.0, -6.0),
            attack_ms: 5.0,
            release_ms: 300.0,
        },
        AudioEffect::Reverb {
            room_size: 0.6,
            damping: 0.3,
            mix: moving(0.2, 0.6),
        },
    ]
}

fn without_key(mut effect: AudioEffect) -> Option<AudioEffect> {
    match &mut effect {
        AudioEffect::Ducker { .. } => return None,
        AudioEffect::Compressor { sidechain, .. } | AudioEffect::Expander { sidechain, .. } => {
            *sidechain = None;
        }
        _ => {}
    }
    Some(effect)
}

#[derive(Clone, Copy, Debug)]
enum On {
    Clip,
    Track,
    Bus,
    Master,
}

fn with_effect(on: On, effect: AudioEffect) -> EngineProject {
    let end = MediaTime::from_seconds(SECONDS).ticks();
    let mut music = track("music", vec![audio_clip("m", "bursts", 0, end)]);
    music.audio.sends = vec![send("wet", 0.5, SendTap::PreFader)];
    let voice = track(
        "voice",
        vec![audio_clip("v", "steady", TICKS_PER_SECOND * 10, end)],
    );
    let mut project = project(vec![music, voice], vec!["bursts", "steady"]);
    project.settings = ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), RATE_LOW)
        .expect("settings");
    let mut wet = bus("wet");
    wet.effects = vec![latency(8.0)];
    let mut dry = bus("dry");
    match on {
        On::Clip => {
            project.timeline.tracks[0].clips[0].audio.effects = without_key(effect)
                .into_iter()
                .chain([latency(2.0)])
                .collect();
        }
        On::Track => project.timeline.tracks[0].audio.effects = vec![effect],
        On::Bus => dry.effects = vec![effect],
        On::Master => project.audio.effects = vec![effect],
    }
    project.timeline.tracks[0].audio.output = Some(bus_id("dry"));
    project.audio.buses = vec![dry, wet];
    project.audio.limiter = Some(Limiter {
        threshold: 0.4,
        release_ms: 120.0,
    });
    EngineProject::new(project).expect("project")
}

fn sources() -> Fixture {
    let total = usize::try_from(SECONDS).expect("small") * RATE_LOW as usize + 100;
    low_rate_window(&settling_sources(total), 0, total)
}

fn one_second(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    provider: &dyn AudioBlockProvider,
    start: i64,
) -> Vec<u32> {
    let mut bits = Vec::new();
    for block in 0..RATE_LOW as usize / BLOCK {
        let at = start + i64::try_from(block * BLOCK).expect("small");
        renderer
            .render(snapshot, at, BLOCK, provider, TransportState::Playing)
            .expect("render");
        for channel in 0..2 {
            bits.extend(
                renderer.channel(channel)[..BLOCK]
                    .iter()
                    .map(|sample| sample.to_bits()),
            );
        }
    }
    bits
}

#[test]
fn a_restored_renderer_goes_on_as_the_settled_one() {
    let sources = sources();
    let start = LOOP * i64::from(RATE_LOW);
    for on in [On::Clip, On::Track, On::Bus, On::Master] {
        for effect in every_effect("voice") {
            let name = format!("{on:?} {effect:?}");
            let snapshot = with_effect(on, effect);
            let renderer = || AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
            let mut settled = renderer();
            let mut settling = settled.begin_settling(&snapshot, start).expect("in range");
            while !settling.is_done() {
                settled
                    .step_settling(&snapshot, &mut settling, &sources, TransportState::Playing)
                    .expect("steps");
            }
            let kept = settled.checkpoint().expect("settled");
            assert_eq!(kept.sample(), start);
            let first = one_second(&mut settled, &snapshot, &sources, start);
            assert!(first.iter().any(|&bits| f32::from_bits(bits) != 0.0));
            let mixed = settled.blocks_mixed;
            assert!(settled.restore(&kept), "{name}");
            let again = one_second(&mut settled, &snapshot, &sources, start);
            assert!(first == again, "the same renderer: {name}");
            assert_eq!(settled.blocks_mixed - mixed, 16, "it replays nothing");
            let mut other = renderer();
            assert!(other.restore(&kept), "{name}");
            let elsewhere = one_second(&mut other, &snapshot, &sources, start);
            assert!(first == elsewhere, "another renderer: {name}");
        }
    }
}

#[test]
fn a_checkpoint_of_another_graph_is_refused_and_the_next_block_settles() {
    let sources = sources();
    let start = LOOP * i64::from(RATE_LOW);
    let mut effects = every_effect("voice");
    let (delay, reverb) = (effects.swap_remove(3), effects.pop().expect("a reverb"));
    let (one, two) = (with_effect(On::Bus, delay), with_effect(On::Bus, reverb));
    let mut renderer = AudioRenderer::new(&one, 2, 512).expect("renderer");
    assert!(renderer.checkpoint().is_none(), "nothing is mixed yet");
    one_second(&mut renderer, &one, &sources, start);
    let kept = renderer.checkpoint().expect("mixed");
    let mut other = AudioRenderer::new(&two, 2, 512).expect("renderer");
    let expected = one_second(&mut other, &two, &sources, start);
    assert!(!other.restore(&kept));
    let again = one_second(&mut other, &two, &sources, start);
    assert!(expected == again, "another mix");
}
