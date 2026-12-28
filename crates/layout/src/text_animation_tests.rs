use super::*;
use alpha2_eval::SampledAnimator;
use alpha2_model::{RunTime, TextAnimator, TextRun, TextSelector};
use alpha2_text::{ClusterInfo, LineInfo};

/// `count` one-byte clusters on one line, 10 px each, every fourth a space between words.
fn row(count: usize) -> TextLayout {
    let clusters = (0..count)
        .map(|index| ClusterInfo {
            bytes: index..index + 1,
            line: 0,
            word: (index % 4 != 3).then(|| u32::try_from(index / 4).expect("small")),
            is_space: index % 4 == 3,
            #[allow(clippy::cast_precision_loss)]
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
            #[allow(clippy::cast_precision_loss)]
            width: count as f32 * 10.0,
            baseline: 16.0,
            size: 20.0,
            box_top: 0.0,
        }],
        font_size: 20.0,
    }
}

fn range(shape: RangeShape, units: RangeUnits, start: f32, end: f32) -> SampledSelector {
    SampledSelector::Range {
        based_on: TextUnit::Characters,
        units,
        start,
        end,
        offset: 0.0,
        shape,
        amount: 1.0,
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    }
}

fn close(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (actual - expected).abs() < 1e-6,
            "unit {index}: {actual} != {expected} in {actual:?}"
        );
    }
}

#[test]
fn each_range_shape_matches_its_hand_values() {
    // Five units, from 0.5 to 3.5: unit centres 0.5 .. 4.5 lie at u = 0, 1/3, 2/3, 1, 4/3.
    let layout = row(5);
    let at = |shape| {
        selection(
            &range(shape, RangeUnits::Index, 0.5, 3.5),
            &layout,
            &[],
            MediaTime::ZERO,
        )
    };
    close(&at(RangeShape::Square), &[0.5, 1.0, 1.0, 0.5, 0.0]);
    let third = 1.0 / 3.0;
    close(
        &at(RangeShape::RampUp),
        &[0.0, third, 2.0 * third, 1.0, 1.0],
    );
    close(
        &at(RangeShape::RampDown),
        &[1.0, 2.0 * third, third, 0.0, 0.0],
    );
    close(
        &at(RangeShape::Triangle),
        &[0.0, 2.0 * third, 2.0 * third, 0.0, 0.0],
    );
    let round = (1.0_f32 - third * third).sqrt();
    close(&at(RangeShape::Round), &[0.0, round, round, 0.0, 0.0]);
    let t = 2.0 * third;
    let smooth = t * t * (3.0 - 2.0 * t);
    close(&at(RangeShape::Smooth), &[0.0, smooth, smooth, 0.0, 0.0]);
    close(
        &selection(
            &range(RangeShape::Square, RangeUnits::Index, 2.0, 2.0),
            &layout,
            &[],
            MediaTime::ZERO,
        ),
        &[0.0; 5],
    );
    close(
        &selection(
            &range(RangeShape::Square, RangeUnits::Index, 3.5, 0.5),
            &layout,
            &[],
            MediaTime::ZERO,
        ),
        &at(RangeShape::Square),
    );
}

#[test]
fn a_ramp_whose_ends_meet_is_the_step_it_narrows_to() {
    let layout = row(5);
    let at = |shape, start, end| {
        selection(
            &range(shape, RangeUnits::Percent, start, end),
            &layout,
            &[],
            MediaTime::ZERO,
        )
    };
    for (shape, start, end, step) in [
        (RangeShape::RampUp, 0.0, 0.001, [1.0; 5]),
        (RangeShape::RampUp, 0.0, 0.0, [1.0; 5]),
        (RangeShape::RampDown, 99.999, 100.0, [1.0; 5]),
        (RangeShape::RampDown, 100.0, 100.0, [1.0; 5]),
    ] {
        let selected = at(shape, start, end);
        assert!(
            selected.iter().zip(step).all(|(a, b)| (a - b).abs() < 1e-3),
            "{shape:?} from {start} to {end}: {selected:?}"
        );
    }
}

#[test]
fn ramps_whose_ends_meet_add_up_to_one_and_the_other_shapes_select_nothing() {
    let layout = row(5);
    let at = |shape, point| {
        selection(
            &range(shape, RangeUnits::Index, point, point),
            &layout,
            &[],
            MediaTime::ZERO,
        )
    };
    let on_a_boundary = 2.0;
    let on_the_centre_of_the_third = 2.5;
    close(
        &at(RangeShape::RampUp, on_a_boundary),
        &[0.0, 0.0, 1.0, 1.0, 1.0],
    );
    close(
        &at(RangeShape::RampDown, on_a_boundary),
        &[1.0, 1.0, 0.0, 0.0, 0.0],
    );
    close(
        &at(RangeShape::RampUp, on_the_centre_of_the_third),
        &[0.0, 0.0, 0.0, 1.0, 1.0],
    );
    close(
        &at(RangeShape::RampDown, on_the_centre_of_the_third),
        &[1.0, 1.0, 1.0, 0.0, 0.0],
    );
    for shape in [
        RangeShape::Square,
        RangeShape::Triangle,
        RangeShape::Round,
        RangeShape::Smooth,
    ] {
        close(&at(shape, on_the_centre_of_the_third), &[0.0; 5]);
    }
}

#[test]
fn percent_and_index_units_agree() {
    let layout = row(8);
    for shape in [RangeShape::Square, RangeShape::RampUp, RangeShape::Smooth] {
        let percent = selection(
            &range(shape, RangeUnits::Percent, 12.5, 62.5),
            &layout,
            &[],
            MediaTime::ZERO,
        );
        let index = selection(
            &range(shape, RangeUnits::Index, 1.0, 5.0),
            &layout,
            &[],
            MediaTime::ZERO,
        );
        close(&percent, &index);
    }
}

#[test]
fn words_and_spaces_follow_the_layout_units() {
    // "abc def gh": words 0, 1, 2; the spaces in none; lines all 0.
    let layout = row(10);
    let words = SampledSelector::Range {
        based_on: TextUnit::Words,
        units: RangeUnits::Index,
        start: 1.0,
        end: 2.0,
        offset: 0.0,
        shape: RangeShape::Square,
        amount: 1.0,
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    };
    close(
        &selection(&words, &layout, &[], MediaTime::ZERO),
        &[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0],
    );
    let letters = SampledSelector::Range {
        based_on: TextUnit::CharactersExcludingSpaces,
        units: RangeUnits::Index,
        start: 2.0,
        end: 4.0,
        offset: 0.0,
        shape: RangeShape::Square,
        amount: 0.5,
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    };
    close(
        &selection(&letters, &layout, &[], MediaTime::ZERO),
        &[0.0, 0.0, 0.5, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
    );
}

fn timed_runs() -> Vec<TextRun> {
    let run = |text: &str, start: i64, end: i64, class: &[&str]| TextRun {
        text: text.into(),
        class: class.iter().map(|&name| name.into()).collect(),
        time: Some(RunTime {
            start: MediaTime(start),
            end: MediaTime(end),
        }),
        style: None,
        generated: false,
    };
    vec![
        run("abc ", 0, 1_000, &["first"]),
        run("def ", 1_000, 2_000, &[]),
        run("gh", 2_000, 3_000, &["key", "first"]),
    ]
}

#[test]
fn timing_states_partition_the_run() {
    let (layout, runs) = (row(10), timed_runs());
    for tick in (0..3_500).step_by(125) {
        let time = MediaTime(tick);
        let state = |state| {
            selection(
                &SampledSelector::Timing {
                    state,
                    ramp: MediaTime::ZERO,
                    sweep: false,
                },
                &layout,
                &runs,
                time,
            )
        };
        let (upcoming, active, spoken) = (
            state(RunState::Upcoming),
            state(RunState::Active),
            state(RunState::Spoken),
        );
        for cluster in 0..10 {
            let sum = upcoming[cluster] + active[cluster] + spoken[cluster];
            assert!((sum - 1.0).abs() < 1e-6, "tick {tick}, cluster {cluster}");
        }
    }
    // At 1000 the first run is spoken and the second active; with a ramp they cross over.
    let at = |state, ramp, tick| {
        selection(
            &SampledSelector::Timing {
                state,
                ramp: MediaTime(ramp),
                sweep: false,
            },
            &layout,
            &runs,
            MediaTime(tick),
        )
    };
    assert_eq!(at(RunState::Spoken, 0, 1_000)[0], 1.0);
    assert_eq!(at(RunState::Active, 0, 1_000)[4], 1.0);
    assert!((at(RunState::Active, 200, 1_100)[4] - 0.5).abs() < 1e-6);
    assert!((at(RunState::Spoken, 200, 1_100)[0] - 0.5).abs() < 1e-6);
}

#[test]
fn sweep_splits_a_run_over_its_clusters() {
    let (layout, runs) = (row(10), timed_runs());
    // The second run's four clusters take a quarter of its second each.
    let active = |tick| {
        selection(
            &SampledSelector::Timing {
                state: RunState::Active,
                ramp: MediaTime::ZERO,
                sweep: true,
            },
            &layout,
            &runs,
            MediaTime(tick),
        )
    };
    assert_eq!(&active(1_100)[4..8], [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(&active(1_600)[4..8], [0.0, 0.0, 1.0, 0.0]);
}

#[test]
fn class_selects_runs_by_name() {
    let (layout, runs) = (row(10), timed_runs());
    let class = |name: &str| {
        selection(
            &SampledSelector::Class { class: name.into() },
            &layout,
            &runs,
            MediaTime::ZERO,
        )
    };
    assert_eq!(
        class("first"),
        [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]
    );
    assert_eq!(class("key")[8..], [1.0, 1.0]);
    assert_eq!(class("none"), [0.0; 10]);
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

#[test]
fn animators_apply_in_order() {
    let layout = row(4);
    let all = range(RangeShape::Square, RangeUnits::Percent, 0.0, 100.0);
    let half = SampledSelector::Range {
        based_on: TextUnit::Characters,
        units: RangeUnits::Percent,
        start: 0.0,
        end: 100.0,
        offset: 0.0,
        shape: RangeShape::Square,
        amount: 0.5,
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    };
    let animators = [
        SampledAnimator {
            scale: Some([2.0, 3.0]),
            offset: Some([0.5, -0.25]),
            fill: Some([1.0, 0.0, 0.0, 1.0]),
            ..animator(all.clone())
        },
        SampledAnimator {
            scale: Some([3.0, 1.0]),
            rotation_degrees: Some(90.0),
            opacity: Some(0.0),
            fill: Some([0.0, 0.0, 1.0, 1.0]),
            tracking: Some(0.1),
            ..animator(half)
        },
    ];
    let (states, hash) = cluster_states(&layout, &[], &animators, MediaTime::ZERO, 20.0);
    assert_ne!(hash, 0);
    let state = &states[0];
    // Scales multiply: 2 then 1 + 0.5 * (3 - 1) = 2 on x; 3 then 1 on y.
    assert_eq!(state.scale, [4.0, 3.0]);
    assert_eq!(state.offset, [10.0, -5.0]);
    assert!((state.rotation - 45.0_f32.to_radians()).abs() < 1e-6);
    assert!((state.opacity - 0.5).abs() < 1e-6);
    assert!((state.tracking - 1.0).abs() < 1e-6);
    let fill = state.fill.expect("a fill mix");
    assert!((fill.keep - 0.0).abs() < 1e-6);
    assert!((fill.add[0] - 0.5).abs() < 1e-6 && (fill.add[2] - 0.5).abs() < 1e-6);
    let none = [SampledAnimator {
        scale: Some([2.0, 2.0]),
        ..animator(range(RangeShape::Square, RangeUnits::Index, 0.0, 0.0))
    }];
    let (identity, hash) = cluster_states(&layout, &[], &none, MediaTime::ZERO, 20.0);
    assert_eq!(hash, 0);
    assert!(identity.iter().all(ClusterState::is_identity));
}

#[test]
fn compounded_scales_keep_one_animators_limit() {
    assert_eq!(
        MAX_CLUSTER_SCALE,
        *alpha2_model::ANIMATOR_SCALE_RANGE.end(),
        "a state takes the limit of one animator"
    );
    let layout = row(4);
    let scaled = |scale: [f32; 2]| SampledAnimator {
        scale: Some(scale),
        ..animator(range(RangeShape::Square, RangeUnits::Percent, 0.0, 100.0))
    };
    let (states, _) = cluster_states(
        &layout,
        &[],
        &[scaled([10.0, 10.0]), scaled([10.0, 0.5])],
        MediaTime::ZERO,
        20.0,
    );
    for state in &states {
        assert_eq!(state.scale, [10.0, 5.0]);
    }
    let (states, _) = cluster_states(
        &layout,
        &[],
        &[scaled([2.5, 0.5]), scaled([4.0, 3.0])],
        MediaTime::ZERO,
        20.0,
    );
    for state in &states {
        assert_eq!(state.scale, [10.0, 1.5]);
    }
}

/// [`row`] cut after `count` clusters by a clamp: an ellipsis cluster ends the line.
fn cut_row(count: usize) -> TextLayout {
    let mut layout = row(count);
    let at = layout.clusters.len();
    layout.clusters.push(ClusterInfo {
        bytes: at..at,
        line: 0,
        word: None,
        is_space: false,
        #[allow(clippy::cast_precision_loss)]
        x: at as f32 * 10.0,
        advance: 10.0,
        baseline: 16.0,
        font_size: 20.0,
        ink: None,
        ellipsis: true,
    });
    layout.lines[0].clusters.end += 1;
    layout
}

#[test]
fn an_ellipsis_counts_as_no_unit_and_takes_the_state_before_it() {
    let fade = SampledAnimator {
        opacity: Some(0.0),
        ..animator(range(RangeShape::RampUp, RangeUnits::Percent, 0.0, 100.0))
    };
    let (plain, plain_hash) = cluster_states(
        &row(4),
        &[],
        std::slice::from_ref(&fade),
        MediaTime::ZERO,
        20.0,
    );
    let (cut, cut_hash) = cluster_states(&cut_row(4), &[], &[fade], MediaTime::ZERO, 20.0);
    assert_eq!(cut.len(), 5);
    assert_eq!(cut[..4], plain[..]);
    assert_eq!(cut[4], cut[3]);
    assert_eq!(cut_hash, plain_hash);
    let mut alone = cut_row(0);
    alone.lines[0].clusters = 0..1;
    let (states, _) = cluster_states(
        &alone,
        &[],
        &[animator(range(
            RangeShape::Square,
            RangeUnits::Index,
            0.0,
            1.0,
        ))],
        MediaTime::ZERO,
        20.0,
    );
    assert_eq!(states, [ClusterState::IDENTITY]);
}

#[test]
fn advance_scale_multiplies_only_pushing_animators() {
    let layout = row(4);
    let all = range(RangeShape::Square, RangeUnits::Percent, 0.0, 100.0);
    let half = SampledSelector::Range {
        based_on: TextUnit::Characters,
        units: RangeUnits::Percent,
        start: 0.0,
        end: 100.0,
        offset: 0.0,
        shape: RangeShape::Square,
        amount: 0.5,
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    };
    let scaled = |selector: SampledSelector, x: f32, push: bool| SampledAnimator {
        scale: Some([x, 3.0]),
        advance_follows_scale: push,
        ..animator(selector)
    };
    let (states, hash) = cluster_states(
        &layout,
        &[],
        &[
            scaled(all.clone(), 2.0, true),
            scaled(half, 3.0, true),
            scaled(all.clone(), 2.0, false),
        ],
        MediaTime::ZERO,
        20.0,
    );
    assert_eq!(states[0].advance_scale, 2.0 * 2.0, "1 + 0.5 (3 - 1) is 2");
    assert_eq!(
        states[0].scale[0],
        2.0 * 2.0 * 2.0,
        "the drawn scale takes every animator"
    );
    let (plain, plain_hash) = cluster_states(
        &layout,
        &[],
        &[scaled(all, 2.0, false)],
        MediaTime::ZERO,
        20.0,
    );
    assert_eq!(plain[0].advance_scale, 1.0);
    assert_ne!(hash, plain_hash);
}

fn pushing_animator(
    selector: TextSelector,
    scale: alpha2_model::Animated<alpha2_model::Vec2>,
) -> TextAnimator {
    TextAnimator {
        selector,
        properties: alpha2_model::TextAnimatorProperties {
            scale: Some(scale),
            advance_follows_scale: true,
            ..alpha2_model::TextAnimatorProperties::default()
        },
    }
}

fn every(amount: f32) -> TextSelector {
    TextSelector::Range {
        based_on: TextUnit::Characters,
        units: RangeUnits::Percent,
        start: alpha2_model::Animated::Constant { value: 0.0 },
        end: alpha2_model::Animated::Constant { value: 100.0 },
        offset: alpha2_model::Animated::Constant { value: 0.0 },
        shape: RangeShape::Square,
        amount: alpha2_model::Animated::Constant { value: amount },
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    }
}

fn constant_scale(x: f32) -> alpha2_model::Animated<alpha2_model::Vec2> {
    alpha2_model::Animated::Constant {
        value: alpha2_model::Vec2::new(x, 1.0),
    }
}

fn scale_keys(
    values: &[f32],
    interpolation: &alpha2_model::Interpolation,
) -> alpha2_model::Animated<alpha2_model::Vec2> {
    alpha2_model::Animated::keyed(
        values
            .iter()
            .enumerate()
            .map(|(index, x)| alpha2_model::Keyframe {
                time: MediaTime::from_ticks(i64::try_from(index).expect("small") * 1_000),
                value: alpha2_model::Vec2::new(*x, *x),
                interpolation: interpolation.clone(),
            })
            .collect(),
    )
}

#[test]
fn headroom_is_the_product_of_each_pushing_animators_maximum() {
    let headroom = alpha2_eval::advance_headroom(
        &[
            pushing_animator(every(1.0), constant_scale(1.5)),
            pushing_animator(every(0.5), constant_scale(3.0)),
            pushing_animator(every(1.0), constant_scale(0.5)),
            TextAnimator {
                properties: alpha2_model::TextAnimatorProperties {
                    advance_follows_scale: false,
                    ..pushing_animator(every(1.0), constant_scale(4.0)).properties
                },
                selector: every(1.0),
            },
            pushing_animator(
                every(1.0),
                scale_keys(&[1.0, 1.25, 1.1], &alpha2_model::Interpolation::Linear),
            ),
        ],
        &[],
    );
    assert_eq!(
        headroom,
        1.5 * 2.0 * 1.25,
        "1.5; 1 + 0.5 (3 - 1); no shrink, no animator that does not push; the largest key"
    );
    assert_eq!(alpha2_eval::advance_headroom(&[], &[]), 1.0);
}

#[test]
fn an_overshooting_curve_reserves_its_overshoot() {
    let back_out = alpha2_model::Interpolation::CubicBezier(alpha2_model::CubicBezier::new(
        0.34, 1.56, 0.64, 1.0,
    ));
    let headroom = alpha2_eval::advance_headroom(
        &[pushing_animator(
            every(1.0),
            scale_keys(&[1.0, 1.5], &back_out),
        )],
        &[],
    );
    let curve = alpha2_model::CubicBezier::new(0.34, 1.56, 0.64, 1.0);
    let peak = (1..1_000)
        .map(|step| curve.apply(f64::from(step) / 1_000.0))
        .fold(0.0_f64, f64::max);
    #[expect(clippy::cast_possible_truncation, reason = "a scale near 1.5")]
    let sampled = (1.0 + 0.5 * peak) as f32;
    assert!(headroom > 1.5, "{headroom}");
    assert!(
        headroom >= sampled && headroom - sampled < 1e-3,
        "{headroom} vs {sampled}"
    );
    let held = alpha2_eval::advance_headroom(
        &[pushing_animator(
            every(1.0),
            scale_keys(&[1.2, 2.0], &alpha2_model::Interpolation::Hold),
        )],
        &[],
    );
    assert_eq!(held, 2.0, "every keyframe counts, reached by a hold or not");
}

#[test]
fn text_reserves_room_for_a_value_curves_extreme() {
    let amount = |interpolation: alpha2_model::Interpolation| {
        alpha2_model::Animated::keyed(
            [0, 1_000]
                .into_iter()
                .map(|time| alpha2_model::Keyframe {
                    time: MediaTime::from_ticks(time),
                    value: 0.25,
                    interpolation: interpolation.clone(),
                })
                .collect(),
        )
    };
    let headroom = |interpolation| {
        let mut selector = every(1.0);
        let TextSelector::Range { amount: slot, .. } = &mut selector else {
            unreachable!("a range selector");
        };
        *slot = amount(interpolation);
        alpha2_eval::advance_headroom(&[pushing_animator(selector, constant_scale(3.0))], &[])
    };
    assert_eq!(headroom(alpha2_model::Interpolation::Linear), 1.5);
    let bulge = alpha2_model::ValueBezier::unweighted(0.5, 0.5);
    let peak = bulge.range(0.25, 0.25)[1];
    assert!((peak - 0.625).abs() < 1e-6, "{peak}");
    #[expect(clippy::cast_possible_truncation, reason = "a scale near 2.25")]
    let expected = (1.0 + peak * 2.0) as f32;
    assert_eq!(
        headroom(alpha2_model::Interpolation::ValueBezier(bulge)),
        expected
    );
}

#[test]
fn a_timing_selector_without_timed_runs_reserves_nothing() {
    let timing = TextSelector::Timing {
        state: RunState::Active,
        ramp: MediaTime::ZERO,
        sweep: false,
    };
    let animators = [pushing_animator(timing, constant_scale(1.4))];
    let untimed = TextRun {
        text: "plain".into(),
        ..TextRun::default()
    };
    assert_eq!(
        alpha2_eval::advance_headroom(&animators, std::slice::from_ref(&untimed)),
        1.0
    );
    let timed = TextRun {
        time: Some(RunTime {
            start: MediaTime::ZERO,
            end: MediaTime::from_ticks(1_000),
        }),
        ..untimed
    };
    assert_eq!(alpha2_eval::advance_headroom(&animators, &[timed]), 1.4);
    let class = [pushing_animator(
        TextSelector::Class {
            class: "key".into(),
        },
        constant_scale(1.4),
    )];
    assert_eq!(alpha2_eval::advance_headroom(&class, &[]), 1.0);
}

#[test]
fn headroom_holds_at_the_cluster_scale_limit() {
    let headroom = alpha2_eval::advance_headroom(
        &[
            pushing_animator(every(1.0), constant_scale(10.0)),
            pushing_animator(every(1.0), constant_scale(10.0)),
        ],
        &[],
    );
    assert_eq!(headroom, alpha2_text::MAX_CLUSTER_SCALE);
}

fn revealing(selector: SampledSelector, progress: f32) -> SampledAnimator {
    SampledAnimator {
        reveal: Some(alpha2_eval::SampledReveal {
            progress,
            angle_degrees: 90.0,
            feather: 0.25,
        }),
        ..animator(selector)
    }
}

#[test]
fn reveal_progress_follows_the_selection() {
    let layout = row(4);
    let ramp = range(RangeShape::RampUp, RangeUnits::Index, 0.0, 4.0);
    let weights = selection(&ramp, &layout, &[], MediaTime::ZERO);
    let (states, hash) =
        cluster_states(&layout, &[], &[revealing(ramp, 0.2)], MediaTime::ZERO, 20.0);
    for (state, weight) in states.iter().zip(weights) {
        let progress = 1.0 + weight * (0.2 - 1.0);
        match state.reveals[0] {
            Some(edge) => {
                assert!((edge.progress - progress).abs() < 1e-6);
                assert!(edge.direction[0].abs() < 1e-6 && (edge.direction[1] - 1.0).abs() < 1e-6);
                assert_eq!(edge.feather, 5.0, "a quarter of 20 pixels");
            }
            None => assert_eq!(weight, 0.0, "an unselected cluster is whole"),
        }
    }
    assert_ne!(hash, 0);
}

#[test]
fn an_all_revealed_text_hashes_as_identity() {
    let layout = row(4);
    let all = range(RangeShape::Square, RangeUnits::Percent, 0.0, 100.0);
    let (states, hash) =
        cluster_states(&layout, &[], &[revealing(all, 1.0)], MediaTime::ZERO, 20.0);
    assert_eq!(hash, 0);
    assert!(states.iter().all(ClusterState::is_identity));
}

fn timed(words: &[(&str, i64, i64)]) -> Vec<TextRun> {
    words
        .iter()
        .map(|&(text, start, end)| TextRun {
            text: text.into(),
            time: Some(RunTime {
                start: MediaTime::from_ticks(start),
                end: MediaTime::from_ticks(end),
            }),
            ..TextRun::default()
        })
        .collect()
}

fn highlight(transition: i64, gap: alpha2_model::HighlightGap) -> alpha2_model::TextHighlight {
    alpha2_model::TextHighlight {
        color: alpha2_model::Paint::Solid {
            color: alpha2_model::Rgba::new(1.0, 1.0, 0.0, 1.0),
        },
        padding: alpha2_model::TextInsets::default(),
        radius: 0.0,
        border: None,
        transition: MediaTime::from_ticks(transition),
        easing: alpha2_model::Easing::Linear,
        gap,
    }
}

fn steps_at(
    runs: &[TextRun],
    ticks: i64,
    look: &alpha2_model::TextHighlight,
) -> Vec<(std::ops::Range<usize>, f32)> {
    highlight_steps(runs, MediaTime::from_ticks(ticks), look)
}

#[test]
fn the_highlight_takes_the_latest_started_run() {
    let runs = timed(&[("one ", 0, 100), ("two ", 100, 200), ("three", 100, 300)]);
    let jump = highlight(0, alpha2_model::HighlightGap::Hold);
    assert_eq!(steps_at(&runs, -1, &jump), []);
    assert_eq!(steps_at(&runs, 50, &jump), [(0..4, 1.0)]);
    assert_eq!(
        steps_at(&runs, 150, &jump),
        [(8..13, 1.0)],
        "a tie goes to the later run"
    );
}

#[test]
fn the_highlight_eases_over_its_transition() {
    let runs = timed(&[("one ", 0, 100), ("two", 100, 200)]);
    let mut slide = highlight(40, alpha2_model::HighlightGap::Hold);
    assert_eq!(steps_at(&runs, 110, &slide), [(0..4, 1.0), (4..7, 0.25)]);
    assert_eq!(steps_at(&runs, 140, &slide), [(4..7, 1.0)]);
    slide.easing =
        alpha2_model::Easing::CubicBezier(alpha2_model::CubicBezier::new(0.42, 0.0, 1.0, 1.0));
    let eased = steps_at(&runs, 120, &slide)[1].1;
    assert!(
        eased < 0.5,
        "ease-in is slower than linear at the middle: {eased}"
    );
}

#[test]
fn an_interrupted_transition_starts_where_the_box_is() {
    let runs = timed(&[("a ", 0, 100), ("b ", 100, 110), ("c", 110, 200)]);
    let slide = highlight(40, alpha2_model::HighlightGap::Hold);
    assert_eq!(
        steps_at(&runs, 120, &slide),
        [(0..2, 1.0), (2..4, 0.5), (4..5, 0.25)],
        "c slides from where the slide to b has got to"
    );
}

#[test]
fn a_held_highlight_stays_through_a_pause() {
    let runs = timed(&[("one ", 0, 100), ("two", 200, 300)]);
    let hold = highlight(0, alpha2_model::HighlightGap::Hold);
    assert_eq!(steps_at(&runs, 150, &hold), [(0..4, 1.0)]);
    assert_eq!(
        steps_at(&runs, 400, &hold),
        [(4..7, 1.0)],
        "and after the last run ends"
    );
}

#[test]
fn a_hidden_highlight_appears_after_a_pause_without_sliding() {
    let runs = timed(&[("one ", 0, 100), ("two ", 200, 300), ("six", 300, 400)]);
    let hide = highlight(40, alpha2_model::HighlightGap::Hide);
    assert_eq!(steps_at(&runs, 150, &hide), [], "hidden in the pause");
    assert_eq!(
        steps_at(&runs, 210, &hide),
        [(4..8, 1.0)],
        "no slide after a pause"
    );
    assert_eq!(
        steps_at(&runs, 310, &hide),
        [(4..8, 1.0), (8..11, 0.25)],
        "back to back runs slide"
    );
}

fn labelled(label: &str, runs: Vec<TextRun>) -> Vec<TextRun> {
    let label = TextRun {
        text: label.into(),
        generated: true,
        ..TextRun::default()
    };
    [label].into_iter().chain(runs).collect()
}

fn based(based_on: TextUnit) -> SampledSelector {
    SampledSelector::Range {
        based_on,
        units: RangeUnits::Index,
        start: 0.0,
        end: 1.0,
        offset: 0.0,
        shape: RangeShape::Square,
        amount: 1.0,
        easing: alpha2_model::Easing::Linear,
        order: alpha2_model::RangeOrder::Forward,
        seed: 0,
    }
}

fn fading(selector: SampledSelector) -> SampledAnimator {
    SampledAnimator {
        opacity: Some(0.0),
        offset: Some([0.0, 0.5]),
        ..animator(selector)
    }
}

#[test]
fn no_selector_counts_a_generated_label_and_the_text_after_it_is_selected_as_alone() {
    let text = timed_runs();
    let by_words = based(TextUnit::Words);
    let timing = SampledSelector::Timing {
        state: RunState::Active,
        ramp: MediaTime::ZERO,
        sweep: false,
    };
    for selector in [
        range(RangeShape::RampUp, RangeUnits::Percent, 0.0, 100.0),
        by_words,
        timing,
    ] {
        let animators = [fading(selector)];
        let (alone, alone_hash) =
            cluster_states(&row(10), &text, &animators, MediaTime(1_500), 20.0);
        let (with_label, hash) = cluster_states(
            &row(14),
            &labelled("Ada ", text.clone()),
            &animators,
            MediaTime(1_500),
            20.0,
        );
        assert_eq!(with_label[..4], [ClusterState::IDENTITY; 4]);
        assert_eq!(with_label[4..], alone[..]);
        assert_eq!(hash, alone_hash);
    }
}

#[test]
fn a_label_on_its_own_line_leaves_the_text_counting_lines_from_its_first() {
    let mut layout = row(12);
    for cluster in &mut layout.clusters[4..] {
        cluster.line = 1;
    }
    let mut lines = layout.lines[0].clone();
    lines.clusters = 0..4;
    layout.lines = vec![
        lines.clone(),
        LineInfo {
            clusters: 4..12,
            ..lines
        },
    ];
    let text = vec![TextRun {
        text: "abc def ".into(),
        ..TextRun::default()
    }];
    let by_lines = based(TextUnit::Lines);
    let (states, _) = cluster_states(
        &layout,
        &labelled("Ada\n", text),
        &[fading(by_lines)],
        MediaTime::ZERO,
        20.0,
    );
    assert!(
        states[..4]
            .iter()
            .all(|state| *state == ClusterState::IDENTITY)
    );
    assert!(states[4..].iter().all(|state| state.opacity == 0.0));
}
