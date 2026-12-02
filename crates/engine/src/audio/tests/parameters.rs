//! Effect parameters that animate: evaluated at control points of the effect's own input and
//! moved in a straight line between them, the same in any block schedule and after a seek.

use super::*;

const GRID: usize = 32;

fn ms(value: i64) -> i64 {
    value * TICKS_PER_SECOND / 1_000
}

fn ticks_of(sample: usize) -> i64 {
    i64::try_from(sample).expect("small") * TICKS_PER_SECOND / i64::from(RATE)
}

fn reverb(mix: Animated<f32>) -> AudioEffect {
    AudioEffect::Reverb {
        room_size: 0.5,
        damping: 0.5,
        mix,
    }
}

fn peaking(frequency_hz: Animated<f32>) -> AudioEffect {
    AudioEffect::Eq {
        bands: vec![alpha2_model::EqBand {
            kind: alpha2_model::EqBandKind::Peaking,
            frequency_hz,
            q: 2.0.into(),
            gain_db: 12.0.into(),
        }],
    }
}

fn sweep() -> Animated<f32> {
    keyframed(
        &[0, ms(100), ms(200)],
        &[200.0, 8_000.0, 200.0],
        &Interpolation::Linear,
    )
}

fn noise(frames: usize) -> Vec<f32> {
    let mut state = 12_345_u32;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (f32::from(u16::try_from(state >> 16).expect("16 bits")) / 65_536.0 - 0.5) * 0.5
        })
        .collect()
}

fn noise_source(frames: usize) -> Plane {
    let plane = noise(frames);
    Plane(AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::STEREO,
        channels: vec![plane.clone(), plane],
    })
}

fn one_track(effects: Vec<AudioEffect>) -> Project {
    let mut track = track("a1", vec![audio_clip("c1", "tone", 0, ms(1_000))]);
    track.audio.effects = effects;
    project(vec![track], vec!["tone"])
}

fn in_blocks(
    snapshot: &EngineProject,
    provider: &dyn AudioBlockProvider,
    range: std::ops::Range<usize>,
    blocks: &[usize],
) -> Vec<f32> {
    let mut renderer = AudioRenderer::new(snapshot, 2, 512).expect("renderer");
    let mut output = Vec::with_capacity(range.len());
    let mut start = range.start;
    let mut sizes = blocks.iter().cycle();
    while start < range.end {
        let frames = (*sizes.next().expect("a block size")).min(range.end - start);
        let status = renderer
            .render(
                snapshot,
                i64::try_from(start).expect("small"),
                frames,
                provider,
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete());
        output.extend_from_slice(&renderer.channel(0)[..frames]);
        start += frames;
    }
    output
}

fn assert_same_bits(mixed: &[f32], expected: &[f32], what: &str) {
    assert_eq!(mixed.len(), expected.len(), "{what}");
    let differs = mixed
        .iter()
        .zip(expected)
        .position(|(mixed, expected)| mixed.to_bits() != expected.to_bits());
    assert_eq!(differs, None, "{what}: the first sample that differs");
}

#[test]
fn a_swept_filter_is_the_same_bits_in_any_block_schedule() {
    let snapshot = EngineProject::new(one_track(vec![peaking(sweep())])).expect("valid project");
    let source = noise_source(RATE as usize);
    let whole = in_blocks(&snapshot, &source, 0..14_400, &[512]);
    let ragged = in_blocks(&snapshot, &source, 0..14_400, &[1, 31, 33, 480, 7]);
    assert_same_bits(&ragged, &whole, "uneven blocks against blocks of 512");
    let plain = in_blocks(
        &EngineProject::new(one_track(vec![peaking(200.0.into())])).expect("valid project"),
        &source,
        0..14_400,
        &[512],
    );
    assert!(
        whole[2_400..]
            .iter()
            .zip(&plain[2_400..])
            .any(|(swept, plain)| swept.to_bits() != plain.to_bits()),
        "the sweep is heard"
    );
    for seek in [3_000_usize, 4_801, 9_000] {
        let after_a_seek = in_blocks(&snapshot, &source, seek..seek + 700, &[512, 188]);
        assert_same_bits(
            &after_a_seek,
            &whole[seek..seek + 700],
            &format!("a seek to {seek} against uninterrupted playback"),
        );
    }
}

fn first_silent_sample(output: &[f32]) -> Option<usize> {
    output.iter().position(|sample| sample.to_bits() == 0)
}

fn fades_out_over_the_interval_before(output: &[f32], point: usize) -> bool {
    let fade = &output[point - GRID..point];
    #[expect(clippy::cast_precision_loss, reason = "small frame indices")]
    let straight = (0..GRID).map(|frame| 0.5 * (1.0 - frame as f32 / GRID as f32));
    output[..point - GRID]
        .iter()
        .all(|sample| sample.to_bits() == 0.5_f32.to_bits())
        && fade
            .iter()
            .zip(straight)
            .all(|(mixed, expected)| mixed.to_bits() == expected.to_bits())
}

fn dry_until(key_sample: usize) -> Animated<f32> {
    keyframed(
        &[0, ticks_of(key_sample)],
        &[0.0, 1.0],
        &Interpolation::Hold,
    )
}

#[test]
fn a_held_parameter_arrives_at_the_first_control_point_at_or_after_its_keyframe() {
    let source = Fixture::new(vec![("tone", 0.5, 2)]);
    for (key_sample, arrives_at) in [(320, 320), (321, 352), (351, 352)] {
        assert_eq!(arrives_at % GRID, 0);
        let (renderer, _) = render(one_track(vec![reverb(dry_until(key_sample))]), 512, &source);
        let output = &renderer.channel(0)[..512];
        assert!(
            fades_out_over_the_interval_before(output, arrives_at),
            "a keyframe at sample {key_sample} is approached over one interval"
        );
        assert_eq!(
            first_silent_sample(output),
            Some(arrives_at),
            "a keyframe at sample {key_sample}"
        );
    }
}

#[test]
fn a_parameter_follows_a_data_set() {
    let mut project = one_track(vec![reverb(
        serde_json::from_value(serde_json::json!({
            "mode": "data", "data": "levels", "channel": "wet"
        }))
        .expect("a binding"),
    )]);
    project.data = serde_json::from_value(serde_json::json!([{
        "id": "levels", "anchor": { "type": "timeline" }, "kind": "scalars",
        "interpolation": "hold", "channels": ["wet"],
        "times": [0, ticks_of(330)], "values": [0.0, 5.0]
    }]))
    .expect("a data set");
    let source = Fixture::new(vec![("tone", 0.5, 2)]);
    let (renderer, _) = render(project, 512, &source);
    assert_eq!(
        first_silent_sample(&renderer.channel(0)[..512]),
        Some(352),
        "all wet from the control point after the data changes, clamped to one"
    );
}

#[test]
fn an_overshooting_curve_is_clamped_to_the_parameter_range() {
    let above_one = Animated::keyed(vec![
        Keyframe {
            time: MediaTime(0),
            value: 1.0,
            interpolation: Interpolation::ValueBezier(alpha2_model::ValueBezier::unweighted(
                3.0, 3.0,
            )),
        },
        Keyframe {
            time: MediaTime(ms(500)),
            value: 1.0,
            interpolation: Interpolation::Linear,
        },
    ]);
    let source = noise_source(RATE as usize);
    let render = |mix: Animated<f32>| {
        let snapshot = EngineProject::new(one_track(vec![reverb(mix)])).expect("valid project");
        in_blocks(&snapshot, &source, 0..9_600, &[512])
    };
    let all_wet = render(1.0.into());
    assert!(all_wet.iter().any(|&sample| sample != 0.0));
    assert_same_bits(&render(above_one), &all_wet, "a mix curve above one");
}

#[test]
fn a_parameter_after_a_lookahead_is_timed_by_the_audio_it_receives() {
    let delay = AudioEffect::Compressor {
        threshold_db: 0.0.into(),
        ratio: 1.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 5.0,
        release_ms: 50.0,
        lookahead_ms: 10.5,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: None,
    };
    let source = Fixture::new(vec![("tone", 0.5, 2)]);
    for effects in [
        vec![delay.clone(), reverb(dry_until(650))],
        vec![reverb(dry_until(650)), delay.clone()],
    ] {
        let snapshot = EngineProject::new(one_track(effects)).expect("valid project");
        let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        assert_eq!(renderer.required_lookahead_samples(), 504);
        let output = in_blocks(&snapshot, &source, 0..1_024, &[512]);
        assert_eq!(
            first_silent_sample(&output),
            Some(672),
            "the sample of the first control point at or after the keyframe, in timeline time"
        );
    }
}

#[test]
fn a_constant_parameter_builds_no_lane() {
    let source = Fixture::new(vec![("tone", 0.5, 2)]);
    let single_key = keyframed(&[ms(10)], &[0.25], &Interpolation::Linear);
    let constant = one_track(vec![peaking(900.0.into()), reverb(single_key), lookahead()]);
    LANES_FILLED.set(0);
    render(constant, 512, &source);
    assert_eq!(LANES_FILLED.get(), 0, "constants and single keyframes");
    let mut animated = one_track(vec![peaking(900.0.into()), reverb(dry_until(100))]);
    animated.timeline.tracks[0].clips[0].audio.effects = vec![peaking(sweep())];
    animated.audio.effects = vec![reverb(dry_until(200))];
    render(animated, 512, &source);
    assert_eq!(
        LANES_FILLED.get(),
        3,
        "one node of the clip's, the track's and the master's chain, once in the block"
    );
}

#[test]
fn moving_between_control_points_stays_under_the_error_bound() {
    let frames = 14_400;
    let source = noise_source(RATE as usize);
    let project = one_track(vec![peaking(sweep())]);
    let snapshot = EngineProject::new(project).expect("valid project");
    let stepped = in_blocks(&snapshot, &source, 0..frames, &[512]);

    let context = snapshot.sample_context();
    let mut band = alpha2_audio::Biquad::new(alpha2_audio::BiquadKind::Peaking, 200.0, 2.0, 12.0);
    band.prepare(RATE, 1);
    let input = noise(frames);
    let mut every_sample = vec![0.0_f32; frames];
    for (index, (input, output)) in input.iter().zip(&mut every_sample).enumerate() {
        let position = i64::try_from(index).expect("small");
        let time = MediaTime::from_ticks(ticks_at(position, RATE));
        let exact = [sample_scalar(&sweep(), time, &context), 2.0, 12.0];
        band.control(&alpha2_audio::ControlSpan {
            from: &exact,
            to: &exact,
            phase: 0,
        });
        band.process(
            &ProcessCtx {
                position: time,
                sample_position: position,
                sample_rate: RATE,
                transport: TransportState::Playing,
            },
            &[std::slice::from_ref(input)],
            &mut [std::slice::from_mut(output)],
        );
    }

    let rms = |samples: &mut dyn Iterator<Item = f64>| {
        let (sum, count) = samples.fold((0.0, 0.0), |(sum, count), x| (sum + x * x, count + 1.0));
        libm::sqrt(sum / count)
    };
    let difference = || {
        stepped
            .iter()
            .zip(&every_sample)
            .map(|(stepped, exact)| f64::from(stepped - exact))
    };
    let error_db = 20.0
        * libm::log10(
            rms(&mut difference()) / rms(&mut every_sample.iter().map(|&x| f64::from(x))),
        );
    let largest = difference().fold(0.0_f64, |largest, x| largest.max(x.abs()));
    assert!(
        error_db <= -40.0,
        "the difference is {error_db:.1} dB under the signal"
    );
    assert!(largest <= 0.03, "a sample differs by {largest}");
}
