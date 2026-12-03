use alpha2_model::{CubicBezier, Extrapolation, StepPosition, Steps, TimeKeyframe, ValueBezier};

use super::*;

pub(super) const SECOND: i64 = TICKS_PER_SECOND;

pub(super) fn time_key(time: i64, source_time: i64, interpolation: Interpolation) -> TimeKeyframe {
    TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation,
    }
}

pub(super) fn lines(points: &[(i64, i64)], after: Extrapolation) -> TimeMap {
    TimeMap::Curve {
        keyframes: points
            .iter()
            .map(|(time, source_time)| time_key(*time, *source_time, Interpolation::Linear))
            .collect(),
        before: Extrapolation::Hold,
        after,
    }
}

pub(super) fn bend(leave: f32, arrive: f32) -> Interpolation {
    Interpolation::ValueBezier(ValueBezier::unweighted(leave, arrive))
}

pub(super) fn mixed_curve(unit: i64) -> TimeMap {
    #[allow(clippy::cast_precision_loss)]
    let scaled = |ticks: f32| ticks * unit as f32 / SECOND as f32;
    TimeMap::Curve {
        keyframes: vec![
            time_key(0, 0, bend(scaled(10_000.0), scaled(-30_000.0))),
            time_key(
                unit / 5,
                unit / 5,
                Interpolation::CubicBezier(CubicBezier {
                    x1: 0.42,
                    y1: 0.0,
                    x2: 0.58,
                    y2: 1.0,
                }),
            ),
            time_key(unit * 2 / 5, unit / 2, Interpolation::Hold),
            time_key(
                unit / 2,
                unit / 2,
                Interpolation::ValueBezier(ValueBezier::weighted(
                    0.3,
                    scaled(5_000.0),
                    0.6,
                    scaled(-20_000.0),
                )),
            ),
            time_key(unit * 7 / 10, unit / 5, Interpolation::Linear),
            time_key(
                unit * 8 / 10,
                unit * 3 / 10,
                Interpolation::Steps(Steps {
                    count: 4,
                    position: StepPosition::End,
                }),
            ),
            time_key(
                unit * 9 / 10,
                unit * 4 / 10,
                bend(scaled(30_000.0), scaled(30_000.0)),
            ),
            time_key(unit, unit * 6 / 10, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::PingPong,
    }
}

pub(super) fn mixed_clip_over(unit: i64) -> Clip {
    mapped_clip(&mixed_curve(unit), unit * 3 / 2, unit)
}

pub(super) fn mixed_clip() -> Clip {
    mixed_clip_over(SECOND)
}

pub(super) fn plane_of(samples: Vec<f32>) -> Plane {
    Plane(AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::MONO,
        channels: vec![samples],
    })
}

pub(super) fn position_plane() -> Plane {
    #[allow(clippy::cast_precision_loss)]
    plane_of(
        (0..RAMP_SAMPLES)
            .map(|sample| sample as f32 / RAMP_SAMPLES as f32)
            .collect(),
    )
}

fn tone(hertz: f64, seconds: usize) -> Plane {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    plane_of(
        (0..RATE as usize * seconds)
            .map(|index| {
                (0.5 * libm::sin(std::f64::consts::TAU * hertz * index as f64 / f64::from(RATE)))
                    as f32
            })
            .collect(),
    )
}

fn curved(time_map: &TimeMap, timeline_end: i64, source_end: i64) -> EngineProject {
    rate_project(RATE, vec![mapped_clip(time_map, timeline_end, source_end)])
}

pub(super) fn same_bits(left: &[f32], right: &[f32]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.to_bits() == b.to_bits())
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn fade_samples() -> usize {
    (f64::from(RATE) * alpha2_model::LOOP_FADE_SECONDS).round() as usize
}

#[test]
fn a_linear_time_curve_mixes_the_forward_clips_samples() {
    let plane = distinct_plane();
    let total = RATE as usize;
    for source_end in [SECOND, SECOND * 3 / 4] {
        let forward = curved(&TimeMap::Forward, SECOND, source_end);
        let line = curved(
            &lines(&[(0, 0), (SECOND, source_end)], Extrapolation::Hold),
            SECOND,
            source_end,
        );
        for block in [512, 333] {
            assert!(
                same_bits(
                    &render_all(&line, &plane, total, block),
                    &render_all(&forward, &plane, total, block)
                ),
                "source end {source_end}, block {block}"
            );
        }
    }
}

#[test]
fn a_repeating_line_mixes_the_repeating_loops_samples() {
    let plane = distinct_plane();
    let (timeline_end, source_end) = (SECOND * 35 / 100, SECOND / 10);
    let total = RATE as usize * 35 / 100;
    let looped = curved(
        &TimeMap::Loop {
            mode: LoopMode::Repeat,
        },
        timeline_end,
        source_end,
    );
    let line = curved(
        &lines(&[(0, 0), (source_end, source_end)], Extrapolation::Repeat),
        timeline_end,
        source_end,
    );
    for block in [512, 333] {
        assert!(
            same_bits(
                &render_all(&line, &plane, total, block),
                &render_all(&looped, &plane, total, block)
            ),
            "block {block}"
        );
    }
}

#[test]
fn a_falling_line_plays_the_samples_backwards() {
    let plane = distinct_plane();
    let total = RATE as usize;
    for source_end in [SECOND, SECOND * 3 / 4] {
        let forward = render_all(
            &curved(&TimeMap::Forward, SECOND, source_end),
            &plane,
            total,
            512,
        );
        let falling = curved(
            &lines(&[(0, source_end), (SECOND, 0)], Extrapolation::Hold),
            SECOND,
            source_end,
        );
        for block in [512, 333] {
            let output = render_all(&falling, &plane, total, block);
            for index in 1..total {
                assert_eq!(
                    output[index].to_bits(),
                    forward[total - index].to_bits(),
                    "source end {source_end}, block {block}, sample {index}"
                );
            }
        }
    }
}

#[test]
fn blocks_and_seeks_give_a_curved_clip_the_same_samples() {
    let plane = distinct_plane();
    let snapshot = rate_project(RATE, vec![mixed_clip()]);
    let total = RATE as usize * 3 / 2;
    let straight = render_all(&snapshot, &plane, total, 512);
    assert!(same_bits(
        &straight,
        &render_all(&snapshot, &plane, total, 333)
    ));
    assert!(straight.iter().any(|sample| *sample != 0.0));
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % bound as u64).expect("small")
    };
    for _ in 0..200 {
        let frames = 1 + below(512);
        let at = below(total - frames);
        renderer
            .render(
                &snapshot,
                i64::try_from(at).expect("small"),
                frames,
                &plane,
                TransportState::Playing,
            )
            .expect("render");
        assert!(
            same_bits(&renderer.channel(0)[..frames], &straight[at..at + frames]),
            "{frames} samples at {at}"
        );
    }
}

#[test]
fn a_ramped_tone_sweeps_as_its_slope() {
    let source = stretched::sine(3);
    let (from, to, length) = (0.5, 1.5, 2.0);
    let third = 80_000.0;
    let ramp = TimeMap::Curve {
        keyframes: vec![
            time_key(0, 0, bend(0.5 * third, -1.5 * third)),
            time_key(2 * SECOND, 2 * SECOND, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    };
    let total = RATE as usize * 2;
    let output = render_all(&curved(&ramp, 2 * SECOND, 2 * SECOND), &source, total, 512);
    let window = RATE as usize / 4;
    for index in 0..8 {
        let heard = stretched::frequency(&output[index * window..(index + 1) * window]);
        #[allow(clippy::cast_precision_loss)]
        let middle = (index as f64 + 0.5) * 0.25;
        let expected = 440.0 * (from + (to - from) * middle / length);
        assert!(
            (heard - expected).abs() < expected * 0.01,
            "window {index}: {heard} Hz, expected {expected}"
        );
    }
}

#[test]
fn a_held_stretch_is_silent_and_fades_in_and_out() {
    let source = plane_of(vec![1.0; RATE as usize]);
    let fifth = SECOND / 5;
    let mut held = lines(
        &[
            (0, 0),
            (fifth, fifth),
            (2 * fifth, fifth),
            (3 * fifth, 2 * fifth),
        ],
        Extrapolation::Hold,
    );
    let TimeMap::Curve { keyframes, .. } = &mut held else {
        panic!("a curve");
    };
    keyframes[1].interpolation = Interpolation::Hold;
    let total = RATE as usize * 3 / 5;
    let output = render_all(&curved(&held, 3 * fifth, 2 * fifth), &source, total, 512);
    let (stops, starts, fade) = (RATE as usize / 5, RATE as usize * 2 / 5, fade_samples());
    assert!(same_bits(&output[..stops - fade], &vec![1.0; stops - fade]));
    assert!(output[stops..starts].iter().all(|sample| *sample == 0.0));
    assert!(same_bits(
        &output[starts + fade..],
        &vec![1.0; total - starts - fade]
    ));
    for offset in 0..fade {
        #[allow(clippy::cast_precision_loss)]
        let gain = (offset as f32 + 0.5) / fade as f32;
        assert!((output[stops - 1 - offset] - gain).abs() < 1e-6, "{offset}");
        assert!((output[starts + offset] - gain).abs() < 1e-6, "{offset}");
    }
}

#[test]
fn a_turn_is_continuous() {
    let source = position_plane();
    let quarter = SECOND / 4;
    let total = RATE as usize / 2;
    let turn = total / 2;
    let corner = curved(
        &lines(
            &[(0, 0), (quarter, quarter), (2 * quarter, 0)],
            Extrapolation::Hold,
        ),
        2 * quarter,
        quarter,
    );
    let output = render_all(&corner, &source, total, 512);
    #[allow(clippy::cast_precision_loss)]
    let top = turn as f32 / RAMP_SAMPLES as f32;
    assert_eq!(output[turn].to_bits(), top.to_bits());
    for offset in 1..turn {
        assert_eq!(
            output[turn + offset].to_bits(),
            output[turn - offset].to_bits(),
            "{offset}"
        );
    }

    let hump = TimeMap::Curve {
        keyframes: vec![
            time_key(0, 0, bend(20_000.0, 20_000.0)),
            time_key(2 * quarter, 0, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    };
    let output = render_all(&curved(&hump, 2 * quarter, quarter), &source, total, 512);
    #[allow(clippy::cast_precision_loss)]
    let (step, peak) = (1.0 / RAMP_SAMPLES as f32, 6_000.0 / RAMP_SAMPLES as f32);
    assert!(
        (output[turn] - peak).abs() < step * 0.01,
        "{}",
        output[turn]
    );
    for pair in output[64..total - 64].windows(2) {
        assert!((pair[1] - pair[0]).abs() <= step * 1.01, "{pair:?}");
    }
}

#[test]
fn a_repeat_wrap_fades_and_the_other_ends_do_not() {
    let source = plane_of(vec![1.0; RATE as usize]);
    let tenth = SECOND / 10;
    let total = RATE as usize * 35 / 100;
    let ending = |first: Interpolation, after: Extrapolation| {
        let map = TimeMap::Curve {
            keyframes: vec![
                time_key(0, tenth, first),
                time_key(tenth, 2 * tenth, Interpolation::Linear),
            ],
            before: Extrapolation::Hold,
            after,
        };
        let mut clip = mapped_clip(&map, tenth * 35 / 10, tenth);
        clip.source_range = TimeRange::new(MediaTime(tenth), MediaTime(5 * tenth)).expect("range");
        render_all(&rate_project(RATE, vec![clip]), &source, total, 512)
    };
    let output = ending(Interpolation::Linear, Extrapolation::Repeat);
    let (period, fade) = (RATE as usize / 10, fade_samples());
    #[allow(clippy::cast_precision_loss)]
    let least = 0.5 / fade as f32;
    for wrap in [period, 2 * period, 3 * period] {
        assert!(
            (output[wrap - 1] - least).abs() < 1e-6,
            "{}",
            output[wrap - 1]
        );
        assert!((output[wrap] - least).abs() < 1e-6, "{}", output[wrap]);
        assert_eq!(output[wrap - 1 - fade], 1.0);
        assert_eq!(output[wrap + fade], 1.0);
    }
    assert_eq!(output[0], 1.0);
    assert_eq!(output[total - 1], 1.0);

    for after in [
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
        Extrapolation::Linear,
    ] {
        for first in [Interpolation::Linear, bend(4_000.0, -4_000.0)] {
            let output = ending(first.clone(), after);
            assert!(
                output.iter().all(|sample| (sample - 1.0).abs() < 1e-6),
                "{after:?} after {first:?}"
            );
        }
    }
}

#[test]
fn needs_cover_a_curved_read() {
    let plane = distinct_plane();
    let snapshot = rate_project(RATE, vec![mixed_clip()]);
    let total = i64::from(RATE) * 3 / 2;
    let mut start = 0;
    while start < total {
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        let needs = renderer.audio_needs(&snapshot, start, 512).expect("needs");
        let within = stretched::Within {
            plane: &plane,
            needs,
        };
        let status = renderer
            .render(&snapshot, start, 512, &within, TransportState::Playing)
            .expect("render");
        assert!(status.is_complete(), "from {start}");
        start += 337;
    }
}

#[test]
fn a_fast_curve_is_filtered() {
    let source = tone(20_000.0, 1);
    let half = SECOND / 2;
    let total = RATE as usize / 2;
    let constant = render_all(
        &curved(&TimeMap::Forward, half, SECOND),
        &source,
        total,
        512,
    );
    let third = 40_000.0;
    let line = TimeMap::Curve {
        keyframes: vec![
            time_key(0, 0, bend(third, -third)),
            time_key(half, SECOND, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    };
    let output = render_all(&curved(&line, half, SECOND), &source, total, 512);
    let peak = |samples: &[f32]| {
        samples
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
    };
    let middle = 2_048..total - 2_048;
    assert!(peak(&constant[middle.clone()]) < 0.005);
    assert!(peak(&output[middle]) < 0.005);
}
