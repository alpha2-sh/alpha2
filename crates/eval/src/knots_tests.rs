use alpha2_model::{Animated, Extrapolation, Interpolation, Keyframe, StepPosition, Steps};
use alpha2_time::MediaTime;

use super::next_knot;
use crate::{SampleContext, sample_scalar};

const SIDES: [Extrapolation; 5] = [
    Extrapolation::Hold,
    Extrapolation::Linear,
    Extrapolation::Repeat,
    Extrapolation::RepeatOffset,
    Extrapolation::PingPong,
];

fn keyed(keys: &[(i64, f32, Interpolation)]) -> Animated<f32> {
    Animated::keyed(
        keys.iter()
            .map(|(time, value, interpolation)| Keyframe {
                time: MediaTime(*time),
                value: *value,
                interpolation: interpolation.clone(),
            })
            .collect(),
    )
}

fn on_every_side(animation: &Animated<f32>) -> Vec<Animated<f32>> {
    let Animated::Keyframes { keyframes, .. } = animation else {
        panic!("a keyed number");
    };
    let mut sided = Vec::new();
    for before in SIDES {
        for after in SIDES {
            sided.push(Animated::Keyframes {
                keyframes: keyframes.clone(),
                before,
                after,
            });
        }
    }
    sided
}

fn steps(count: u32, position: StepPosition) -> Interpolation {
    Interpolation::Steps(Steps { count, position })
}

fn stepping() -> Vec<Animated<f32>> {
    let mut all = Vec::new();
    for (count, position) in [
        (1, StepPosition::End),
        (1, StepPosition::Start),
        (3, StepPosition::End),
        (4, StepPosition::Start),
        (2, StepPosition::None),
        (5, StepPosition::None),
        (3, StepPosition::Both),
        (40, StepPosition::Both),
        (7, StepPosition::End),
    ] {
        let stepped = steps(count, position);
        for times in [[-20, -7, 3, 16], [0, 32, 64, 160], [5, 6, 8, 9]] {
            all.push(keyed(&[
                (times[0], 0.25, stepped.clone()),
                (times[1], 2.0, Interpolation::Hold),
                (times[2], -1.0, stepped.clone()),
                (times[3], 0.5, Interpolation::Linear),
            ]));
        }
    }
    all.iter().flat_map(on_every_side).collect()
}

fn straight() -> Vec<Animated<f32>> {
    let line = Interpolation::Linear;
    [
        keyed(&[
            (0, 0.0, line.clone()),
            (8, 16.0, line.clone()),
            (24, 8.0, line.clone()),
            (28, 12.0, line.clone()),
        ]),
        keyed(&[
            (-64, 4.0, line.clone()),
            (-32, 4.0, Interpolation::Hold),
            (0, -12.0, line.clone()),
            (32, 20.0, line.clone()),
        ]),
        keyed(&[(160, 1.0, line.clone()), (320, 41.0, line)]),
    ]
    .iter()
    .flat_map(on_every_side)
    .collect()
}

fn window(animation: &Animated<f32>) -> std::ops::Range<i64> {
    let Animated::Keyframes { keyframes, .. } = animation else {
        panic!("a keyed number");
    };
    let (start, end) = (
        keyframes[0].time.ticks(),
        keyframes[keyframes.len() - 1].time.ticks(),
    );
    start - 5 * (end - start) - 3..end + 5 * (end - start) + 3
}

fn knot(animation: &Animated<f32>, ticks: i64) -> Option<i64> {
    next_knot(animation, ticks, &SampleContext::NONE)
}

fn value(animation: &Animated<f32>, ticks: i64) -> f64 {
    f64::from(sample_scalar(
        animation,
        MediaTime(ticks),
        &SampleContext::NONE,
    ))
}

#[test]
fn a_plain_keyed_number_turns_at_its_keyframes() {
    let ease = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.25, 0.1, 0.25, 1.0));
    let animation = keyed(&[
        (10, 0.0, Interpolation::Linear),
        (50, 1.0, ease),
        (90, 0.5, Interpolation::Hold),
    ]);
    for (ticks, next) in [
        (i64::MIN, Some(10)),
        (9, Some(10)),
        (10, Some(50)),
        (49, Some(50)),
        (50, Some(90)),
        (89, Some(90)),
        (90, None),
        (i64::MAX, None),
    ] {
        assert_eq!(knot(&animation, ticks), next, "after {ticks}");
    }
    let one = keyed(&[(10, 0.5, Interpolation::Linear)]);
    assert_eq!(knot(&one, 0), None);
    assert_eq!(knot(&Animated::Constant { value: 1.0 }, 0), None);
}

#[test]
fn a_number_that_only_steps_changes_value_only_on_a_knot() {
    let mut changes = 0;
    for animation in stepping() {
        for ticks in window(&animation) {
            if value(&animation, ticks).to_bits() != value(&animation, ticks - 1).to_bits() {
                changes += 1;
                assert_eq!(
                    knot(&animation, ticks - 1),
                    Some(ticks),
                    "{animation:?} changes at {ticks}"
                );
            }
        }
    }
    assert!(changes > 10_000, "{changes} changes");
}

#[test]
fn a_number_on_straight_segments_bends_only_at_a_knot() {
    let mut bends = 0;
    for animation in straight() {
        for ticks in window(&animation) {
            let bend = value(&animation, ticks + 1) - 2.0 * value(&animation, ticks)
                + value(&animation, ticks - 1);
            if bend != 0.0 {
                bends += 1;
                assert!(
                    knot(&animation, ticks - 1).is_some_and(|knot| knot <= ticks + 1),
                    "{animation:?} bends at {ticks}"
                );
            }
        }
    }
    assert!(bends > 500, "{bends} bends");
}

#[test]
fn every_tick_before_a_knot_names_that_knot() {
    for animation in stepping().iter().chain(&straight()) {
        let ticks = window(animation);
        let mut at = ticks.start;
        while at < ticks.end {
            let Some(next) = knot(animation, at) else {
                assert_eq!(knot(animation, ticks.end), None, "{animation:?} after {at}");
                break;
            };
            assert!(next > at, "{animation:?} after {at}");
            for between in at + 1..next.min(ticks.end) {
                assert_eq!(
                    knot(animation, between),
                    Some(next),
                    "{animation:?} after {between}"
                );
            }
            at = next;
        }
    }
}

#[test]
fn a_repeating_number_has_knots_to_the_ends_of_time() {
    let late = Animated::Keyframes {
        keyframes: vec![
            Keyframe {
                time: MediaTime(i64::MAX - 10),
                value: 0.0,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime(i64::MAX - 2),
                value: 1.0,
                interpolation: Interpolation::Linear,
            },
        ],
        before: Extrapolation::PingPong,
        after: Extrapolation::Repeat,
    };
    assert_eq!(knot(&late, i64::MAX - 3), Some(i64::MAX - 2));
    assert_eq!(knot(&late, i64::MAX - 2), Some(i64::MAX));
    assert_eq!(knot(&late, i64::MAX), None);
    assert_eq!(knot(&late, i64::MIN), Some(i64::MIN + 5));
    assert_eq!(knot(&late, i64::MIN + 5), Some(i64::MIN + 13));
}
