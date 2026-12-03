//! Automated gain and pan, evaluated at control points and the same in any block.

use super::*;
use alpha2_model::{Extrapolation, StepPosition, Steps, ValueBezier};

#[test]
fn a_unity_clip_passes_its_source_through_sample_for_sample() {
    for rate in [44_100, 48_000, 96_000] {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let sine = (0..rate as usize)
            .map(|index| {
                (libm::sin(std::f64::consts::TAU * 10_000.0 * index as f64 / f64::from(rate)) * 0.5)
                    as f32
            })
            .collect::<Vec<_>>();
        let seconds = MediaTime::from_seconds(1).ticks();
        let snapshot = rate_project(rate, vec![audio_clip("c1", "tone", 0, seconds)]);
        let provider = Plane(AudioBlock {
            start_sample: 0,
            sample_rate: rate,
            speakers: SpeakerLayout::STEREO,
            channels: vec![sine.clone(), sine.clone()],
        });
        let output = render_all(&snapshot, &provider, rate as usize, 512);
        let (worst, error) = output
            .iter()
            .zip(&sine)
            .map(|(mixed, source)| (mixed - source).abs())
            .enumerate()
            .fold((0, 0.0_f32), |worst, (index, error)| {
                if error > worst.1 {
                    (index, error)
                } else {
                    worst
                }
            });
        assert!(
            error < 1e-6,
            "{rate} Hz: max error {error} at sample {worst}"
        );
    }
}

#[test]
fn constant_gain_and_pan_mix_exactly_like_their_automated_equivalents() {
    // Equal keyframes take the per-sample path, constants the hoisted one; results must match.
    let flat = |value: f32| {
        Animated::keyed(
            [0, 2]
                .into_iter()
                .map(|seconds| Keyframe {
                    time: MediaTime::from_seconds(seconds),
                    value,
                    interpolation: Interpolation::Linear,
                })
                .collect(),
        )
    };
    let build = |automated: bool| {
        let animate = |value: f32| {
            if automated {
                flat(value)
            } else {
                Animated::Constant { value }
            }
        };
        let mut clip = audio_clip("c1", "tone", 0, MediaTime::from_seconds(1).ticks());
        clip.audio.gain = animate(0.8);
        clip.audio.pan = animate(0.3);
        clip.audio.fade_in = MediaTime(1_234);
        clip.audio.fade_out = MediaTime(5_678);
        let mut project = project(vec![track("a1", vec![clip])], vec!["tone"]);
        project.timeline.tracks[0].audio.gain = animate(1.7);
        project.timeline.tracks[0].audio.pan = animate(-0.6);
        project.audio.gain = animate(0.9);
        EngineProject::new(project).expect("valid project")
    };
    let provider = Plane(AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::MONO,
        channels: vec![
            (0..RATE)
                .map(|index| f32::from(u16::try_from(index % 101).expect("small")) / 100.0)
                .collect(),
        ],
    });
    let total = RATE as usize;
    let reference = render_all(&build(true), &provider, total, 512);
    for block in [512, 37] {
        let hoisted = render_all(&build(false), &provider, total, block);
        let first_difference = hoisted
            .iter()
            .zip(&reference)
            .position(|(left, right)| left.to_bits() != right.to_bits());
        assert_eq!(first_difference, None, "blocks of {block}");
    }
}

fn mix_both(
    snapshot: &EngineProject,
    provider: &dyn AudioBlockProvider,
    start: i64,
    total: usize,
    block: usize,
) -> [Vec<f32>; 2] {
    let mut renderer = AudioRenderer::new(snapshot, 2, block).expect("renderer");
    let mut output = [Vec::with_capacity(total), Vec::with_capacity(total)];
    while output[0].len() < total {
        let frames = block.min(total - output[0].len());
        let at = start + i64::try_from(output[0].len()).expect("small");
        let status = renderer
            .render(snapshot, at, frames, provider, TransportState::Playing)
            .expect("render");
        assert!(status.is_complete());
        for (channel, output) in output.iter_mut().enumerate() {
            output.extend_from_slice(&renderer.channel(channel)[..frames]);
        }
    }
    output
}

fn automated_everywhere() -> EngineProject {
    let ease = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.42, 0.0, 0.58, 1.0));
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let mut clip = audio_clip("c1", "tone", ms(3) + 7, ms(900));
    clip.audio.gain = keyframed(&[0, ms(40), ms(90), ms(130)], &[0.3, 1.4], &ease);
    if let Animated::Keyframes { keyframes, .. } = &mut clip.audio.gain {
        keyframes[2].interpolation = Interpolation::Hold;
    }
    clip.audio.pan = keyframed(&[ms(10), ms(70), ms(120)], &[-0.9, 0.8], &ease);
    clip.audio.fade_in = MediaTime(ms(20) + 3);
    clip.audio.fade_out = MediaTime(ms(30) - 11);
    clip.audio.fade_in_shape = alpha2_model::FadeShape::EqualPower;
    clip.audio.fade_out_shape = alpha2_model::FadeShape::EqualPower;
    let mut project = project(vec![track("a1", vec![clip])], vec!["tone"]);
    project.timeline.tracks[0].audio.gain = keyframed(&[ms(5), ms(100)], &[1.2, 0.6], &ease);
    project.timeline.tracks[0].audio.pan = keyframed(&[0, ms(150)], &[0.4, -0.4], &ease);
    project.audio.gain = keyframed(&[ms(25), ms(85)], &[0.7, 1.1], &ease);
    EngineProject::new(project).expect("valid project")
}

#[test]
fn automation_is_evaluated_at_control_points_not_at_every_sample() {
    let ease = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.25, 0.1, 0.25, 1.0));
    let second = MediaTime::from_seconds(1).ticks();
    let mut clip = audio_clip("c1", "tone", 0, second);
    clip.audio.gain = keyframed(&[0, second], &[0.25, 1.0], &ease);
    clip.audio.pan = keyframed(&[0, second], &[-0.5, 0.5], &ease);
    let mut project = project(vec![track("a1", vec![clip])], vec!["tone"]);
    project.timeline.tracks[0].audio.gain = keyframed(&[0, second], &[1.0, 0.5], &ease);
    project.timeline.tracks[0].audio.pan = keyframed(&[0, second], &[0.2, -0.2], &ease);
    project.audio.gain = keyframed(&[0, second], &[0.9, 0.6], &ease);
    let snapshot = EngineProject::new(project).expect("valid project");
    let fixture = Fixture::new(vec![("tone", 0.5, 2)]);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 4_096).expect("renderer");
    let before = ENVELOPE_POINTS.get();
    renderer
        .render(&snapshot, 0, 4_096, &fixture, TransportState::Playing)
        .expect("render");
    let points = ENVELOPE_POINTS.get() - before;
    assert!(
        points <= 3 * (4_096 / 32 + 1),
        "{points} evaluations for 3 envelopes of 4,096 samples"
    );
}

#[test]
fn automation_between_control_points_follows_its_curve_closely() {
    let ease_in_out =
        Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.42, 0.0, 0.58, 1.0));
    let ease = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.25, 0.1, 0.25, 1.0));
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let mut clip = audio_clip("c1", "tone", 0, MediaTime::from_seconds(1).ticks());
    let gain_times: Vec<i64> = (0..=10).map(|index| ms(50 * index)).collect();
    let pan_times: Vec<i64> = (0..=8).map(|index| ms(70 * index)).collect();
    clip.audio.gain = keyframed(&gain_times, &[0.25, 1.5], &ease_in_out);
    clip.audio.pan = keyframed(&pan_times, &[-1.0, 1.0], &ease);
    let gain = clip.audio.gain.clone();
    let pan = clip.audio.pan.clone();
    let snapshot =
        EngineProject::new(project(vec![track("a1", vec![clip])], vec!["tone"])).expect("valid");
    let fixture = Fixture::new(vec![("tone", 1.0, 2)]);
    let total = RATE as usize / 2;
    let mixed = mix_both(&snapshot, &fixture, 0, total, 512);
    let mut worst = 0.0_f32;
    let mut exact_samples = 0;
    for (index, mixed) in mixed[0].iter().zip(&mixed[1]).enumerate() {
        let time = MediaTime::from_ticks(ticks_at(i64::try_from(index).expect("small"), RATE));
        let gain =
            sample_scalar(&gain, time, &alpha2_eval::SampleContext::NONE).clamp(0.0, MAX_GAIN);
        let weights = pan_gains(
            sample_scalar(&pan, time, &alpha2_eval::SampleContext::NONE),
            2,
        );
        for (mixed, weight) in [mixed.0, mixed.1].into_iter().zip(weights) {
            let error = (mixed - gain * weight).abs();
            worst = worst.max(error);
            exact_samples += usize::from(error == 0.0);
        }
        if gain_times.contains(&time.ticks()) {
            assert_eq!(
                (gain * weights[0]).to_bits(),
                mixed.0.to_bits(),
                "sample {index}"
            );
        }
    }
    // Peak multiplier is 2.1; interpolation error stays within 0.001 (66 dB below it).
    println!("worst {worst}, {exact_samples} of {} exact", 2 * total);
    assert!(worst < 1.0e-3, "worst error {worst}");
}

#[test]
#[allow(clippy::float_cmp)]
fn held_keyframes_and_fade_edges_take_effect_on_their_own_sample() {
    let fixture = Fixture::new(vec![("tone", 1.0, 2)]);
    let second = MediaTime::from_seconds(1).ticks();
    let step = ticks_at(1_000, RATE) + 1;
    let mut clip = audio_clip("c1", "tone", 0, second);
    clip.audio.gain = keyframed(&[0, step], &[0.5, 1.0], &Interpolation::Hold);
    let snapshot =
        EngineProject::new(project(vec![track("a1", vec![clip])], vec!["tone"])).expect("valid");
    let [left, _] = mix_both(&snapshot, &fixture, 0, 2_048, 512);
    assert!(left[..=1_000].iter().all(|value| *value == 0.5));
    assert!(left[1_001..].iter().all(|value| *value == 1.0));

    let start = ticks_at(2_006, RATE);
    let end = ticks_at(4_006, RATE);
    let mut clip = audio_clip("c1", "tone", start, end);
    clip.audio.fade_in = MediaTime(ticks_at(100, RATE));
    clip.audio.fade_out = MediaTime(ticks_at(98, RATE));
    let snapshot =
        EngineProject::new(project(vec![track("a1", vec![clip])], vec!["tone"])).expect("valid");
    let [left, _] = mix_both(&snapshot, &fixture, 0, 4_096, 512);
    assert!(left[..=2_006].iter().all(|value| *value == 0.0));
    assert!(left[2_106..=3_908].iter().all(|value| *value == 1.0));
    assert!(left[4_006..].iter().all(|value| *value == 0.0));
    // At 2.5 ticks per sample, odd samples land half a tick late, moving the fade by up to 0.002.
    for (index, value) in left.iter().enumerate().take(4_006).skip(2_006) {
        #[allow(clippy::cast_precision_loss)]
        let expected = ((index - 2_006) as f32 / 100.0)
            .min((4_006 - index) as f32 / 98.0)
            .min(1.0);
        assert!(
            (value - expected).abs() <= 0.5 / 245.0 + 1.0e-6,
            "sample {index}: {value}"
        );
    }
}

#[test]
fn automation_mixes_the_same_bits_in_any_block_and_after_a_seek() {
    let snapshot = automated_everywhere();
    let fixture = Fixture::ramp("tone", 2);
    let total = 9_000;
    let reference = mix_both(&snapshot, &fixture, 0, total, 4_096);
    for block in [512, 37, 1] {
        assert_eq!(
            mix_both(&snapshot, &fixture, 0, total, block),
            reference,
            "blocks of {block}"
        );
    }
    for (start, block) in [(3_001, 100), (4_127, 64), (31, 1_000)] {
        let first = usize::try_from(start).expect("small");
        let seeked = mix_both(&snapshot, &fixture, start, 2_000, block);
        for channel in 0..2 {
            assert_eq!(
                seeked[channel],
                reference[channel][first..first + 2_000],
                "from {start} in blocks of {block}"
            );
        }
    }
}

#[test]
fn the_position_cursor_walks_exactly_like_dividing_every_sample() {
    let second = MediaTime::from_seconds(1).ticks();
    for (start, timeline, source_start, source) in [
        (0, second, 0, second),
        (0, 2 * second, 0, second),
        (12_345, second, 777, 2 * second),
        (777, 3 * second - 1, 33, 4 * second + 7),
    ] {
        let mut clip = audio_clip("c1", "tone", start, start + timeline);
        clip.source_range =
            TimeRange::new(MediaTime(source_start), MediaTime(source_start + source))
                .expect("range");
        let snapshot = rate_project(44_100, vec![clip]);
        let span = snapshot
            .evaluate_audio(
                TimeRange::new(MediaTime(0), MediaTime(start + timeline)).expect("range"),
            )
            .expect("span");
        let map = SourceMap::stretched(&span.clips[0], false, 44_100).expect("map");
        let first = -5_000;
        let mut cursor = map.cursor(first).expect("cursor");
        let mut ticks = tick_cursor(first, 44_100);
        for sample in first..first + 50_000 {
            let (whole, fraction) = map.fraction(&cursor);
            let expected = map.position(sample).expect("position");
            assert_eq!(whole, expected.0, "sample {sample}");
            assert_eq!(fraction.to_bits(), expected.1.to_bits(), "sample {sample}");
            assert_eq!(ticks.whole, ticks_at(sample, 44_100), "sample {sample}");
            cursor.advance();
            ticks.advance();
        }
    }
}

fn sided(
    mut animation: Animated<f32>,
    before: Extrapolation,
    after: Extrapolation,
) -> Animated<f32> {
    if let Animated::Keyframes {
        before: first,
        after: last,
        ..
    } = &mut animation
    {
        (*first, *last) = (before, after);
    }
    animation
}

fn gain_at(gain: &Animated<f32>, index: usize) -> f32 {
    let time = MediaTime::from_ticks(ticks_at(i64::try_from(index).expect("small"), RATE));
    sample_scalar(gain, time, &alpha2_eval::SampleContext::NONE).clamp(0.0, MAX_GAIN)
}

fn mixed_with_gain(gain: &Animated<f32>, total: usize) -> Vec<f32> {
    let fixture = Fixture::new(vec![("tone", 1.0, 2)]);
    let mut clip = audio_clip("c1", "tone", 0, MediaTime::from_seconds(1).ticks());
    clip.audio.gain = gain.clone();
    let snapshot =
        EngineProject::new(project(vec![track("a1", vec![clip])], vec!["tone"])).expect("valid");
    let [left, _] = mix_both(&snapshot, &fixture, 0, total, 512);
    left
}

#[test]
fn a_repeating_gain_wraps_on_its_own_sample() {
    let period = ticks_at(1_000, RATE) + 1;
    let gain = sided(
        keyframed(&[0, period], &[0.25, 1.0], &Interpolation::Linear),
        Extrapolation::Hold,
        Extrapolation::Repeat,
    );
    let total = 8_192;
    let left = mixed_with_gain(&gain, total);
    let mut wraps = 0;
    for index in 1..total {
        let (before, after) = (gain_at(&gain, index - 1), gain_at(&gain, index));
        assert!((left[index] - after).abs() < 1.0e-3, "sample {index}");
        if after < before {
            wraps += 1;
            assert!(before > 0.99 && after < 0.26, "sample {index}");
            assert_eq!(
                left[index - 1].to_bits(),
                before.to_bits(),
                "sample {index}"
            );
            assert_eq!(left[index].to_bits(), after.to_bits(), "sample {index}");
        }
    }
    assert_eq!(wraps, 8);
}

#[test]
fn a_stepped_gain_steps_on_its_own_sample() {
    let times = [
        0,
        ticks_at(320, RATE),
        ticks_at(700, RATE) + 2,
        ticks_at(1_024, RATE),
    ];
    for position in [
        StepPosition::End,
        StepPosition::Start,
        StepPosition::None,
        StepPosition::Both,
    ] {
        let stepped = Interpolation::Steps(Steps { count: 5, position });
        let mut keyed = keyframed(&times, &[0.2, 1.0, 0.6, 0.4], &stepped);
        if let Animated::Keyframes { keyframes, .. } = &mut keyed {
            keyframes[1].interpolation = Interpolation::Hold;
        }
        for after in [
            Extrapolation::Hold,
            Extrapolation::Repeat,
            Extrapolation::RepeatOffset,
            Extrapolation::PingPong,
        ] {
            let gain = sided(keyed.clone(), Extrapolation::Hold, after);
            let total = 6_000;
            let left = mixed_with_gain(&gain, total);
            let mut steps = 0;
            for (index, mixed) in left.iter().enumerate() {
                let exact = gain_at(&gain, index);
                assert_eq!(
                    mixed.to_bits(),
                    exact.to_bits(),
                    "sample {index} of {position:?} then {after:?}"
                );
                let stepped = index > 0 && exact.to_bits() != gain_at(&gain, index - 1).to_bits();
                steps += usize::from(stepped);
            }
            assert!(steps >= 9, "{steps} steps of {position:?} then {after:?}");
        }
    }
}

#[test]
fn a_value_curve_gain_follows_its_curve_between_control_points() {
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let times: Vec<i64> = (0..=10).map(|index| ms(50 * index)).collect();
    let swell = Interpolation::ValueBezier(ValueBezier::unweighted(0.5, -0.5));
    let gain = keyframed(&times, &[0.8], &swell);
    let total = RATE as usize / 2;
    let left = mixed_with_gain(&gain, total);
    let (mut worst, mut highest) = (0.0_f32, 0.0_f32);
    for (index, mixed) in left.iter().enumerate() {
        let exact = gain_at(&gain, index);
        worst = worst.max((mixed - exact).abs());
        highest = highest.max(*mixed);
        let ticks = ticks_at(i64::try_from(index).expect("small"), RATE);
        if times.contains(&ticks) {
            assert_eq!(mixed.to_bits(), 0.8_f32.to_bits(), "sample {index}");
        }
    }
    assert!(highest > 0.9, "the curve swells to {highest}");
    assert!(worst < 1.0e-3, "worst error {worst}");
}

fn repeating_everywhere() -> EngineProject {
    let ease = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.42, 0.0, 0.58, 1.0));
    let stepped = Interpolation::Steps(Steps {
        count: 7,
        position: StepPosition::Both,
    });
    let swell = Interpolation::ValueBezier(ValueBezier::unweighted(0.3, 0.2));
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let mut clip = audio_clip("c1", "tone", ms(3) + 7, ms(900));
    clip.audio.gain = sided(
        keyframed(&[0, ms(11), ms(23) + 1, ms(31)], &[0.3, 1.4], &ease),
        Extrapolation::Hold,
        Extrapolation::Repeat,
    );
    if let Animated::Keyframes { keyframes, .. } = &mut clip.audio.gain {
        keyframes[2].interpolation = Interpolation::Hold;
    }
    clip.audio.pan = sided(
        keyframed(&[ms(40), ms(47), ms(60)], &[-0.9, 0.8], &stepped),
        Extrapolation::PingPong,
        Extrapolation::PingPong,
    );
    let mut project = project(vec![track("a1", vec![clip])], vec!["tone"]);
    project.timeline.tracks[0].audio.gain = sided(
        keyframed(&[ms(5), ms(20)], &[1.2, 0.6], &stepped),
        Extrapolation::Repeat,
        Extrapolation::Repeat,
    );
    project.timeline.tracks[0].audio.pan = sided(
        keyframed(&[ms(100), ms(113) + 3], &[0.4, -0.4], &Interpolation::Hold),
        Extrapolation::PingPong,
        Extrapolation::Linear,
    );
    project.audio.gain = sided(
        keyframed(&[ms(25), ms(42)], &[0.7, 0.7], &swell),
        Extrapolation::RepeatOffset,
        Extrapolation::RepeatOffset,
    );
    EngineProject::new(project).expect("valid project")
}

#[test]
fn repeating_automation_mixes_the_same_bits_in_any_block_and_after_a_seek() {
    let snapshot = repeating_everywhere();
    let fixture = Fixture::ramp("tone", 2);
    let total = 9_000;
    let reference = mix_both(&snapshot, &fixture, 0, total, 4_096);
    for block in [512, 37, 1] {
        assert_eq!(
            mix_both(&snapshot, &fixture, 0, total, block),
            reference,
            "blocks of {block}"
        );
    }
    for (start, block) in [(3_001, 100), (4_127, 64), (31, 1_000)] {
        let first = usize::try_from(start).expect("small");
        let seeked = mix_both(&snapshot, &fixture, start, 2_000, block);
        for channel in 0..2 {
            assert_eq!(
                seeked[channel],
                reference[channel][first..first + 2_000],
                "from {start} in blocks of {block}"
            );
        }
    }
}
