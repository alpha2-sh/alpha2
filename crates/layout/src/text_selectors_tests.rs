use alpha2_eval::{SampledAnimator, SampledSelector};
use alpha2_model::{
    CubicBezier, Easing, RangeOrder, RangeShape, RangeUnits, TextUnit, TextWaveform,
};
use alpha2_text::{ClusterInfo, LineInfo, TextLayout};
use alpha2_time::MediaTime;

use super::{pcg, ranks};
use crate::text_animation::{cluster_states, selection};

fn row(count: usize) -> TextLayout {
    let clusters = (0..count)
        .map(|index| ClusterInfo {
            bytes: index..index + 1,
            line: 0,
            word: (index % 4 != 3).then(|| u32::try_from(index / 4).expect("small")),
            is_space: index % 4 == 3,
            #[expect(clippy::cast_precision_loss, reason = "a short row")]
            x: index as f32 * 10.0,
            advance: 10.0,
            baseline: 16.0,
            font_size: 20.0,
            ink: None,
            ellipsis: false,
        })
        .collect();
    TextLayout {
        clusters,
        lines: vec![LineInfo {
            clusters: 0..count,
            left: 0.0,
            #[expect(clippy::cast_precision_loss, reason = "a short row")]
            width: count as f32 * 10.0,
            baseline: 16.0,
            size: 20.0,
            box_top: 0.0,
        }],
        font_size: 20.0,
    }
}

fn ranged(
    shape: RangeShape,
    units: RangeUnits,
    [start, end, offset]: [f32; 3],
    easing: Easing,
    order: RangeOrder,
    seed: u32,
) -> SampledSelector {
    SampledSelector::Range {
        based_on: TextUnit::Characters,
        units,
        start,
        end,
        offset,
        shape,
        amount: 1.0,
        easing,
        order,
        seed,
    }
}

fn animator(selector: SampledSelector) -> SampledAnimator {
    SampledAnimator {
        selector,
        offset: None,
        scale: None,
        rotation_degrees: None,
        opacity: None,
        fill: None,
        stroke: None,
        stroke_width: None,
        tracking: None,
        advance_follows_scale: false,
        reveal: None,
    }
}

fn weights(selector: &SampledSelector, count: usize) -> Vec<f32> {
    selection(selector, &row(count), &[], MediaTime::ZERO)
}

const SHAPES: [RangeShape; 6] = [
    RangeShape::Square,
    RangeShape::RampUp,
    RangeShape::RampDown,
    RangeShape::Triangle,
    RangeShape::Round,
    RangeShape::Smooth,
];

const BACK_OUT: CubicBezier = CubicBezier::new(0.34, 1.56, 0.64, 1.0);
const BACK_IN: CubicBezier = CubicBezier::new(0.36, -0.56, 0.66, 0.0);

fn default_range_digest() -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut feed = |value: f32| {
        for byte in value.to_bits().to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    let ranges = [
        (RangeUnits::Percent, [0.0, 100.0, 0.0]),
        (RangeUnits::Percent, [12.5, 62.5, 7.0]),
        (RangeUnits::Percent, [80.0, 20.0, -30.0]),
        (RangeUnits::Index, [0.5, 3.5, 0.0]),
        (RangeUnits::Index, [1.0, 9.0, -2.25]),
        (RangeUnits::Index, [2.0, 2.0, 0.0]),
    ];
    for based_on in [
        TextUnit::Characters,
        TextUnit::CharactersExcludingSpaces,
        TextUnit::Words,
        TextUnit::Lines,
    ] {
        for shape in SHAPES {
            for (units, [start, end, offset]) in ranges {
                for amount in [1.0, 0.4] {
                    let selector = SampledSelector::Range {
                        based_on,
                        units,
                        start,
                        end,
                        offset,
                        shape,
                        amount,
                        easing: Easing::Linear,
                        order: RangeOrder::Forward,
                        seed: 0,
                    };
                    let layout = row(11);
                    for weight in selection(&selector, &layout, &[], MediaTime::ZERO) {
                        feed(weight);
                    }
                    let moving = SampledAnimator {
                        offset: Some([0.5, -0.25]),
                        scale: Some([2.0, 0.5]),
                        rotation_degrees: Some(30.0),
                        opacity: Some(0.25),
                        fill: Some([1.0, 0.5, 0.0, 1.0]),
                        tracking: Some(0.1),
                        advance_follows_scale: true,
                        ..animator(selector)
                    };
                    let (states, digest) =
                        cluster_states(&layout, &[], &[moving], MediaTime::ZERO, 20.0);
                    for state in states {
                        for value in state.offset.into_iter().chain(state.scale).chain([
                            state.rotation,
                            state.opacity,
                            state.tracking,
                            state.advance_scale,
                        ]) {
                            feed(value);
                        }
                        let fill = state.fill.map_or([0.0; 5], |mix| {
                            [mix.keep, mix.add[0], mix.add[1], mix.add[2], mix.add[3]]
                        });
                        for value in fill {
                            feed(value);
                        }
                    }
                    #[expect(clippy::cast_possible_truncation, reason = "both halves are fed")]
                    {
                        feed(f32::from_bits(digest as u32));
                        feed(f32::from_bits((digest >> 32) as u32));
                    }
                }
            }
        }
    }
    hash
}

#[test]
fn default_easing_and_order_keep_the_weights_and_states() {
    assert_eq!(default_range_digest(), 15_339_243_806_665_180_154);
}

#[test]
fn an_easing_with_a_linear_offset_sweep_delays_one_curve_per_unit() {
    let curve = CubicBezier::new(0.42, 0.0, 0.58, 1.0);
    let width = 3.0_f32;
    for step in 0..=40 {
        #[expect(clippy::cast_precision_loss, reason = "a small step")]
        let offset = -4.0 + step as f32 * 0.25;
        let eased = weights(
            &ranged(
                RangeShape::RampUp,
                RangeUnits::Index,
                [0.0, width, offset],
                Easing::CubicBezier(curve),
                RangeOrder::Forward,
                0,
            ),
            8,
        );
        for (unit, weight) in eased.iter().enumerate() {
            #[expect(clippy::cast_precision_loss, reason = "a small index")]
            let linear = ((unit as f32 + 0.5 - offset) / width).clamp(0.0, 1.0);
            let expected = curve.apply(f64::from(linear));
            assert!(
                (f64::from(*weight) - expected).abs() < 1e-6,
                "unit {unit} at offset {offset}: {weight} != {expected}"
            );
        }
    }
}

#[test]
fn ranks_follow_each_order() {
    let table = |order| {
        [1, 2, 5, 6]
            .map(|count| ranks(order, count, 0))
            .map(|(ranks, distinct)| (ranks, distinct))
    };
    assert_eq!(
        table(RangeOrder::Forward),
        [
            (vec![0], 1),
            (vec![0, 1], 2),
            (vec![0, 1, 2, 3, 4], 5),
            (vec![0, 1, 2, 3, 4, 5], 6)
        ]
    );
    assert_eq!(
        table(RangeOrder::Reverse),
        [
            (vec![0], 1),
            (vec![1, 0], 2),
            (vec![4, 3, 2, 1, 0], 5),
            (vec![5, 4, 3, 2, 1, 0], 6)
        ]
    );
    assert_eq!(
        table(RangeOrder::FromCenter),
        [
            (vec![0], 1),
            (vec![0, 0], 1),
            (vec![2, 1, 0, 1, 2], 3),
            (vec![2, 1, 0, 0, 1, 2], 3)
        ]
    );
    assert_eq!(
        table(RangeOrder::FromEdges),
        [
            (vec![0], 1),
            (vec![0, 0], 1),
            (vec![0, 1, 2, 1, 0], 3),
            (vec![0, 1, 2, 2, 1, 0], 3)
        ]
    );
    assert_eq!(ranks(RangeOrder::FromCenter, 0, 0), (vec![], 0));
}

#[test]
fn a_random_order_is_a_seeded_permutation() {
    for count in [1, 2, 5, 6, 64, 1_000] {
        for seed in [0, 1, 7, u32::MAX] {
            let (mut ranks, distinct) = ranks(RangeOrder::Random, count, seed);
            assert_eq!(distinct, count);
            ranks.sort_unstable();
            assert_eq!(ranks, (0..count).collect::<Vec<_>>());
        }
    }
    let shuffled = |seed| ranks(RangeOrder::Random, 12, seed).0;
    assert_eq!(shuffled(3), shuffled(3));
    assert_ne!(shuffled(3), shuffled(4));
    assert_eq!(shuffled(0), [6, 4, 9, 10, 0, 5, 11, 7, 3, 8, 2, 1]);
    assert_eq!(pcg(0), 129_708_002);
}

#[test]
fn a_random_order_selects_units_by_their_place() {
    let (ranks, _) = ranks(RangeOrder::Random, 8, 5);
    let selected = weights(
        &ranged(
            RangeShape::Square,
            RangeUnits::Index,
            [0.0, 3.0, 0.0],
            Easing::Linear,
            RangeOrder::Random,
            5,
        ),
        8,
    );
    for (rank, weight) in ranks.iter().zip(&selected) {
        assert_eq!(*weight, if *rank < 3 { 1.0 } else { 0.0 }, "{ranks:?}");
    }
}

#[test]
fn a_centre_order_selects_outward_by_percent_of_its_ranks() {
    let selected = weights(
        &ranged(
            RangeShape::Square,
            RangeUnits::Percent,
            [0.0, 50.0, 0.0],
            Easing::Linear,
            RangeOrder::FromCenter,
            0,
        ),
        7,
    );
    assert_eq!(selected, [0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0]);
    let edges = weights(
        &ranged(
            RangeShape::Square,
            RangeUnits::Index,
            [0.0, 1.0, 0.0],
            Easing::Linear,
            RangeOrder::FromEdges,
            0,
        ),
        6,
    );
    assert_eq!(edges, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
}

#[test]
fn an_overshoot_carries_motion_past_its_value_and_holds_fades_at_theirs() {
    let selector = |curve| {
        ranged(
            RangeShape::RampUp,
            RangeUnits::Index,
            [0.0, 4.0, 0.0],
            Easing::CubicBezier(curve),
            RangeOrder::Forward,
            0,
        )
    };
    let over = weights(&selector(BACK_OUT), 4);
    assert!(over.iter().any(|weight| *weight > 1.0), "{over:?}");
    let under = weights(&selector(BACK_IN), 4);
    assert!(under.iter().any(|weight| *weight < 0.0), "{under:?}");
    for (curve, selected) in [(BACK_OUT, over), (BACK_IN, under)] {
        let moving = SampledAnimator {
            offset: Some([1.0, 0.0]),
            scale: Some([3.0, 0.0]),
            rotation_degrees: Some(10.0),
            opacity: Some(0.0),
            fill: Some([1.0, 0.0, 0.0, 1.0]),
            tracking: Some(0.5),
            ..animator(selector(curve))
        };
        let (states, _) = cluster_states(&row(4), &[], &[moving], MediaTime::ZERO, 20.0);
        for (state, weight) in states.iter().zip(selected) {
            let share = weight.clamp(0.0, 1.0);
            assert_eq!(state.offset, [weight * 20.0, 0.0]);
            assert_eq!(
                state.scale,
                [(1.0 + weight * 2.0).max(0.0), (1.0 - weight).max(0.0)]
            );
            assert!((state.rotation - (weight * 10.0).to_radians()).abs() < 1e-6);
            assert!((state.tracking - weight * 10.0).abs() < 1e-5);
            assert_eq!(state.opacity, 1.0 - share);
            assert!(state.opacity <= 1.0);
            match state.fill {
                Some(mix) => assert!(share > 0.0 && (mix.keep - (1.0 - share)).abs() < 1e-6),
                None => assert!(share <= 0.0),
            }
            assert!(state.is_identity() || weight != 0.0);
        }
    }
}

#[test]
fn headroom_takes_the_easings_extremes() {
    use alpha2_model::{Animated, TextAnimator, TextAnimatorProperties, TextSelector, Vec2};
    let pushing = |easing, scale| TextAnimator {
        selector: TextSelector::Range {
            based_on: TextUnit::Characters,
            units: RangeUnits::Percent,
            start: Animated::Constant { value: 0.0 },
            end: Animated::Constant { value: 100.0 },
            offset: Animated::Constant { value: 0.0 },
            shape: RangeShape::RampUp,
            amount: Animated::Constant { value: 0.5 },
            easing,
            order: RangeOrder::Forward,
            seed: 0,
        },
        properties: TextAnimatorProperties {
            scale: Some(Animated::Constant {
                value: Vec2::new(scale, 1.0),
            }),
            advance_follows_scale: true,
            ..TextAnimatorProperties::default()
        },
    };
    let headroom = |easing, scale| alpha2_eval::advance_headroom(&[pushing(easing, scale)], &[]);
    assert_eq!(headroom(Easing::Linear, 3.0), 2.0);
    let peak = (1..1_000)
        .map(|step| BACK_OUT.apply(f64::from(step) / 1_000.0))
        .fold(0.0_f64, f64::max);
    let over = headroom(Easing::CubicBezier(BACK_OUT), 3.0);
    #[expect(clippy::cast_possible_truncation, reason = "a scale near 2")]
    let sampled = (1.0 + 0.5 * peak * 2.0) as f32;
    assert!(over >= sampled && over < sampled + 1e-3, "{over} {sampled}");
    let dip = (1..1_000)
        .map(|step| BACK_IN.apply(f64::from(step) / 1_000.0))
        .fold(0.0_f64, f64::min);
    let under = headroom(Easing::CubicBezier(BACK_IN), 0.0);
    #[expect(clippy::cast_possible_truncation, reason = "a scale near 1")]
    let sampled = (1.0 - 0.5 * dip) as f32;
    assert!(
        under >= sampled && under < sampled + 1e-3,
        "{under} {sampled}"
    );
    assert_eq!(headroom(Easing::Linear, 0.0), 1.0);
}

fn nth(based_on: TextUnit, step: u32, offset: u32) -> SampledSelector {
    SampledSelector::Nth {
        based_on,
        step,
        offset,
        amount: 0.75,
    }
}

fn wave(waveform: TextWaveform, wavelength: f32, phase: f32, range: [f32; 2]) -> SampledSelector {
    SampledSelector::Wave {
        based_on: TextUnit::Characters,
        waveform,
        wavelength,
        phase,
        min: range[0],
        max: range[1],
    }
}

#[test]
fn nth_step_two_selects_alternate_units_with_and_without_spaces() {
    let every_other = weights(&nth(TextUnit::Characters, 2, 0), 8);
    assert_eq!(every_other, [0.75, 0.0, 0.75, 0.0, 0.75, 0.0, 0.75, 0.0]);
    let odd = weights(&nth(TextUnit::Characters, 2, 1), 8);
    assert_eq!(odd, [0.0, 0.75, 0.0, 0.75, 0.0, 0.75, 0.0, 0.75]);
    let letters = weights(&nth(TextUnit::CharactersExcludingSpaces, 2, 0), 8);
    assert_eq!(letters, [0.75, 0.0, 0.75, 0.0, 0.0, 0.75, 0.0, 0.0]);
    let words = weights(&nth(TextUnit::Words, 3, 1), 12);
    assert_eq!(
        words,
        [
            0.0, 0.0, 0.0, 0.0, 0.75, 0.75, 0.75, 0.0, 0.0, 0.0, 0.0, 0.0
        ]
    );
}

#[test]
fn each_waveform_matches_its_quarter_values() {
    let quarters = |waveform| weights(&wave(waveform, 4.0, 0.0, [0.0, 1.0]), 5);
    let sine = quarters(TextWaveform::Sine);
    for (weight, expected) in sine.iter().zip([0.0, 0.5, 1.0, 0.5, 0.0]) {
        assert!((weight - expected).abs() < 1e-7, "{sine:?}");
    }
    assert_eq!(quarters(TextWaveform::Triangle), [0.0, 0.5, 1.0, 0.5, 0.0]);
    assert_eq!(quarters(TextWaveform::Square), [0.0, 0.0, 1.0, 1.0, 0.0]);
    assert_eq!(
        quarters(TextWaveform::Sawtooth),
        [0.0, 0.25, 0.5, 0.75, 0.0]
    );
    let alternating = weights(&wave(TextWaveform::Sine, 2.0, 0.0, [-1.0, 1.0]), 4);
    assert_eq!(alternating, [-1.0, 1.0, -1.0, 1.0]);
}

#[test]
fn a_keyed_phase_moves_the_wave_one_wavelength_per_cycle() {
    use alpha2_model::{Animated, Extrapolation, Interpolation, Keyframe, TextAnimator};
    let phase = Animated::Keyframes {
        keyframes: vec![
            Keyframe {
                time: MediaTime::ZERO,
                value: 0.0,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime::from_ticks(120_000),
                value: 1.0,
                interpolation: Interpolation::Linear,
            },
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Linear,
    };
    let animator = TextAnimator {
        selector: alpha2_model::TextSelector::Wave {
            based_on: TextUnit::Characters,
            waveform: TextWaveform::Triangle,
            wavelength: 4.0,
            phase,
            min: Animated::Constant { value: 0.0 },
            max: Animated::Constant { value: 1.0 },
        },
        properties: alpha2_model::TextAnimatorProperties::default(),
    };
    let at = |ticks| {
        let sampled = alpha2_eval::sample_text_animators(
            std::slice::from_ref(&animator),
            MediaTime::from_ticks(ticks),
        );
        weights(&sampled[0].selector, 12)
    };
    let start = at(0);
    let quarter = at(30_000);
    assert_eq!(
        quarter[1..],
        start[..11],
        "a quarter cycle moves it one unit on"
    );
    assert_eq!(at(120_000), start);
    assert_eq!(at(240_000), start);
    assert_eq!(at(150_000), quarter);
}

#[test]
fn a_negative_selection_mirrors_motion_and_never_raises_opacity() {
    let moving = SampledAnimator {
        offset: Some([0.5, -0.25]),
        scale: Some([1.5, 3.0]),
        rotation_degrees: Some(30.0),
        opacity: Some(0.0),
        fill: Some([1.0, 0.0, 0.0, 1.0]),
        tracking: Some(0.1),
        ..animator(wave(TextWaveform::Square, 2.0, 0.0, [-1.0, -0.5]))
    };
    let (states, hash) = cluster_states(&row(2), &[], &[moving], MediaTime::ZERO, 20.0);
    assert_ne!(hash, 0);
    let full = &states[0];
    assert_eq!(full.offset, [-10.0, 5.0]);
    assert_eq!(full.scale, [0.5, 0.0]);
    assert!((full.rotation + 30.0_f32.to_radians()).abs() < 1e-6);
    assert!((full.tracking + 2.0).abs() < 1e-6);
    assert_eq!(full.opacity, 1.0);
    assert_eq!(full.fill, None);
    let half = &states[1];
    assert_eq!(half.offset, [-5.0, 2.5]);
    assert_eq!(half.scale, [0.75, 0.0]);
    assert_eq!(half.opacity, 1.0);
}

#[test]
fn a_stroke_width_mixes_toward_its_reach_by_the_clamped_selection() {
    use alpha2_text::StrokeWidthMix;
    let widening = |range: [f32; 2], width: f32| SampledAnimator {
        stroke_width: Some(width),
        ..animator(wave(TextWaveform::Square, 2.0, 0.0, range))
    };
    let (states, hash) = cluster_states(
        &row(2),
        &[],
        &[widening([0.5, 1.0], 0.25)],
        MediaTime::ZERO,
        20.0,
    );
    assert_ne!(hash, 0);
    assert_eq!(
        states[1].stroke_width,
        Some(StrokeWidthMix {
            keep: 0.0,
            add: 5.0
        })
    );
    assert_eq!(
        states[0].stroke_width,
        Some(StrokeWidthMix {
            keep: 0.5,
            add: 2.5
        })
    );
    let (negative, _) = cluster_states(
        &row(2),
        &[],
        &[widening([-1.0, -0.5], 0.25)],
        MediaTime::ZERO,
        20.0,
    );
    assert!(negative.iter().all(|state| state.stroke_width.is_none()));
    let (capped, _) = cluster_states(
        &row(1),
        &[],
        &[widening([1.0, 1.0], 0.5)],
        MediaTime::ZERO,
        400.0,
    );
    assert_eq!(
        capped[0].stroke_width,
        Some(StrokeWidthMix {
            keep: 0.0,
            add: crate::MAX_STROKE_PIXELS
        })
    );
    let (composed, _) = cluster_states(
        &row(1),
        &[],
        &[widening([1.0, 1.0], 0.25), widening([0.5, 0.5], 0.0)],
        MediaTime::ZERO,
        20.0,
    );
    assert_eq!(
        composed[0].stroke_width,
        Some(StrokeWidthMix {
            keep: 0.0,
            add: 2.5
        })
    );
}

#[test]
fn headroom_takes_a_waves_extremes() {
    use alpha2_model::{Animated, TextAnimator, TextAnimatorProperties, TextSelector, Vec2};
    let pushing = |min, max, scale| TextAnimator {
        selector: TextSelector::Wave {
            based_on: TextUnit::Characters,
            waveform: TextWaveform::Sine,
            wavelength: 3.0,
            phase: Animated::Constant { value: 0.0 },
            min: Animated::Constant { value: min },
            max: Animated::Constant { value: max },
        },
        properties: TextAnimatorProperties {
            scale: Some(Animated::Constant {
                value: Vec2::new(scale, 1.0),
            }),
            advance_follows_scale: true,
            ..TextAnimatorProperties::default()
        },
    };
    let headroom =
        |min, max, scale| alpha2_eval::advance_headroom(&[pushing(min, max, scale)], &[]);
    assert_eq!(headroom(0.0, 0.5, 3.0), 2.0);
    assert_eq!(headroom(-0.5, 0.25, 0.5), 1.5);
    assert_eq!(headroom(0.0, 0.0, 3.0), 1.0);
}

fn wiggly(correlation: f32, wiggle: f64, seed: u32) -> SampledSelector {
    SampledSelector::Wiggly {
        based_on: TextUnit::Characters,
        min_amount: -0.5,
        max_amount: 0.75,
        correlation,
        spatial_phase: 0.0,
        wiggle,
        seed,
    }
}

#[test]
fn wiggly_selections_stay_between_the_amounts() {
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    for step in 0..400 {
        for weight in weights(&wiggly(0.3, f64::from(step) * 0.137, 9), 16) {
            assert!((-0.5..=0.75).contains(&weight), "{weight}");
            low = low.min(weight);
            high = high.max(weight);
        }
    }
    assert!(low < -0.3 && high > 0.55, "{low} {high}");
}

#[test]
fn a_seed_draws_one_sequence_and_another_seed_a_different_one() {
    let sequence = |seed| {
        (0..20)
            .flat_map(|step| weights(&wiggly(0.5, f64::from(step) * 0.25, seed), 6))
            .collect::<Vec<_>>()
    };
    assert_eq!(sequence(4), sequence(4));
    assert_ne!(sequence(4), sequence(5));
    assert_eq!(super::value_noise(0.0, 0.0, 0), 0.499_476_671_218_872_07);
}

#[test]
fn wiggly_selections_are_continuous_across_a_lattice_step() {
    for seed in [0, 1, 77] {
        for row in 1..6 {
            let before = weights(&wiggly(0.3, f64::from(row) - 1e-9, seed), 8);
            let after = weights(&wiggly(0.3, f64::from(row) + 1e-9, seed), 8);
            for (before, after) in before.iter().zip(&after) {
                assert!((before - after).abs() < 1e-6, "{before} {after}");
            }
        }
    }
}

#[test]
fn correlation_one_moves_every_unit_together_and_zero_apart() {
    let together = weights(&wiggly(1.0, 2.6, 3), 8);
    assert!(
        together
            .iter()
            .all(|weight| weight.to_bits() == together[0].to_bits())
    );
    let apart = weights(&wiggly(0.0, 2.6, 3), 8);
    assert!(
        apart
            .windows(2)
            .any(|pair| pair[0].to_bits() != pair[1].to_bits()),
        "{apart:?}"
    );
}

#[test]
fn a_wiggly_selector_moves_with_time_unless_its_rate_is_zero() {
    use alpha2_model::{Animated, TextAnimator, TextSelector};
    let animator = |wiggles_per_second| TextAnimator {
        selector: TextSelector::Wiggly {
            based_on: TextUnit::Characters,
            min_amount: Animated::Constant { value: -1.0 },
            max_amount: Animated::Constant { value: 1.0 },
            wiggles_per_second,
            correlation: 0.5,
            temporal_phase: Animated::Constant { value: 0.0 },
            spatial_phase: Animated::Constant { value: 0.0 },
            seed: 0,
        },
        properties: alpha2_model::TextAnimatorProperties::default(),
    };
    let at = |wiggles, ticks| {
        let sampled =
            alpha2_eval::sample_text_animators(&[animator(wiggles)], MediaTime::from_ticks(ticks));
        weights(&sampled[0].selector, 6)
    };
    assert_ne!(at(2.0, 0), at(2.0, 30_000));
    assert_eq!(at(0.0, 0), at(0.0, 30_000));
    assert_eq!(at(2.0, 60_000), at(1.0, 120_000));
}
