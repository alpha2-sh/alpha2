use super::*;

#[test]
fn fade_shapes_map_progress_to_amplitude() {
    use crate::FadeShape;
    assert_eq!(FadeShape::default(), FadeShape::Linear);
    for shape in [FadeShape::Linear, FadeShape::EqualPower] {
        assert!(shape.amplitude(0.0).abs() < 1.0e-6);
        assert!((shape.amplitude(1.0) - 1.0).abs() < 1.0e-6);
        assert!(shape.amplitude(-1.0).abs() < 1.0e-6);
        assert!((shape.amplitude(2.0) - 1.0).abs() < 1.0e-6);
    }
    assert!((FadeShape::Linear.amplitude(0.5) - 0.5).abs() < 1.0e-6);
    let equal = FadeShape::EqualPower.amplitude(0.5);
    assert!(
        (equal - core::f32::consts::FRAC_1_SQRT_2).abs() < 1.0e-6,
        "{equal}"
    );
}

#[test]
fn transition_easing_is_a_required_curve() {
    use crate::{ClipTransition, CubicBezier, Easing};

    let transition = |easing: &str| {
        format!(
            r#"{{
                "from_clip":"from",
                "to_clip":"to",
                "timeline_range":{{"start":0,"end":1}},
                {easing}
                "effect":{{"id":"alpha2.transition.fade","version":1}}
            }}"#
        )
    };
    assert!(serde_json::from_str::<ClipTransition>(&transition("")).is_err());
    let decoded: ClipTransition = serde_json::from_str(&transition(
        r#""easing":{"type":"cubic_bezier","x1":0.42,"y1":0,"x2":0.58,"y2":1},"#,
    ))
    .expect("a cubic-bezier transition");
    assert_eq!(
        decoded.easing,
        Easing::CubicBezier(CubicBezier::new(0.42, 0.0, 0.58, 1.0))
    );
    assert!(
        serde_json::from_str::<ClipTransition>(&transition(r#""easing":"ease_in_out","#)).is_err()
    );
}

#[test]
fn interpolation_is_a_tagged_curve_and_validates_its_control_points() {
    use crate::{CubicBezier, Interpolation, SegmentShape};

    let keyframe: crate::Keyframe<f32> = serde_json::from_str(
        r#"{"time":0,"value":1,"interpolation":{"type":"cubic_bezier","x1":0.25,"y1":0.1,"x2":0.25,"y2":1}}"#,
    )
    .expect("a cubic-bezier keyframe");
    assert_eq!(
        keyframe.interpolation,
        Interpolation::CubicBezier(CubicBezier::new(0.25, 0.1, 0.25, 1.0))
    );
    assert_eq!(Interpolation::Hold.shape(0.5), SegmentShape::Hold);
    assert_eq!(
        Interpolation::Linear.shape(0.25),
        SegmentShape::Amount(0.25)
    );
    assert_eq!(Interpolation::Linear.shape(3.0), SegmentShape::Amount(1.0));

    let mut project = audio_project();
    let gain = |interpolation| {
        crate::Animated::keyed(vec![
            crate::Keyframe {
                time: MediaTime(0),
                value: 0.0,
                interpolation,
            },
            crate::Keyframe {
                time: MediaTime(120_000),
                value: 1.0,
                interpolation: Interpolation::Hold,
            },
        ])
    };
    project.timeline.tracks[1].clips[0].audio.gain = gain(Interpolation::CubicBezier(
        CubicBezier::new(0.4, -0.5, 0.2, 1.5),
    ));
    project.validate().expect("y may overshoot");
    project.timeline.tracks[1].clips[0].audio.gain = gain(Interpolation::CubicBezier(
        CubicBezier::new(1.5, 0.0, 0.2, 1.0),
    ));
    assert!(project.validate().is_err(), "time must not run backwards");
}

#[test]
fn every_css_curve_keeps_its_bits() {
    #[derive(serde::Deserialize)]
    struct Corpus<'a> {
        #[serde(borrow)]
        curves: Vec<Curve<'a>>,
    }
    #[derive(serde::Deserialize)]
    struct Curve<'a> {
        curve: crate::CubicBezier,
        #[serde(borrow)]
        cases: Vec<(f64, &'a serde_json::value::RawValue)>,
    }

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/time-rules-corpus.json");
    let text = std::fs::read_to_string(path).expect("the time rules corpus");
    let corpus: Corpus<'_> = serde_json::from_str(&text).expect("corpus JSON");
    assert_eq!(corpus.curves.len(), 13);
    for Curve { curve, cases } in corpus.curves {
        assert_eq!(cases.len(), 75);
        for (progress, value) in cases {
            assert_eq!(
                serde_json::to_string(&curve.apply(progress)).expect("a number"),
                value.get(),
                "{curve:?} at {progress}"
            );
        }
    }
}

fn value_curve() -> crate::Interpolation {
    crate::Interpolation::ValueBezier(crate::ValueBezier::unweighted(0.25, -0.1))
}

fn keyed<T: Clone>(value: &T, interpolation: crate::Interpolation) -> crate::Animated<T> {
    crate::Animated::keyed(vec![
        crate::Keyframe {
            time: MediaTime(0),
            value: value.clone(),
            interpolation,
        },
        crate::Keyframe {
            time: MediaTime(60_000),
            value: value.clone(),
            interpolation: crate::Interpolation::Hold,
        },
    ])
}

#[test]
fn a_value_curve_reads_its_weighted_and_unweighted_forms() {
    use crate::{Interpolation, ValueBezier};

    let weighted: Interpolation = serde_json::from_str(
        r#"{"type":"value_bezier","x1":0.4,"leave":0.25,"x2":0.8,"arrive":-0.1}"#,
    )
    .expect("a weighted value curve");
    assert_eq!(
        weighted,
        Interpolation::ValueBezier(ValueBezier::weighted(0.4, 0.25, 0.8, -0.1))
    );
    let text = r#"{"type":"value_bezier","leave":0.25,"arrive":-0.1}"#;
    let unweighted: Interpolation = serde_json::from_str(text).expect("an unweighted value curve");
    assert_eq!(
        unweighted,
        Interpolation::ValueBezier(ValueBezier::unweighted(0.25, -0.1))
    );
    assert_eq!(serde_json::to_string(&unweighted).expect("JSON"), text);
    for refused in [
        r#"{"type":"value_bezier","leave":0.25}"#,
        r#"{"type":"value_bezier","leave":0.25,"arrive":-0.1,"y1":0}"#,
        r#"{"type":"value_bezier","x1":null,"leave":0.25,"arrive":"0"}"#,
    ] {
        assert!(
            serde_json::from_str::<Interpolation>(refused).is_err(),
            "{refused}"
        );
    }

    let mut project = project();
    project.timeline.tracks[0].clips[0].visual.rotation_degrees = keyed(&90.0, weighted);
    project.timeline.tracks[0].clips[0].visual.opacity = keyed(&1.0, unweighted);
    project
        .validate()
        .expect("a value curve between equal keys");
    let reloaded = crate::Project::from_json(&project.to_json().expect("JSON")).expect("reloads");
    assert_eq!(reloaded, project);
}

#[test]
fn one_time_coordinate_without_the_other_is_refused() {
    use crate::{Interpolation, ValueBezier};

    for curve in [
        ValueBezier {
            x1: Some(0.4),
            ..ValueBezier::unweighted(0.0, 0.0)
        },
        ValueBezier {
            x2: Some(0.8),
            ..ValueBezier::unweighted(0.0, 0.0)
        },
        ValueBezier::weighted(1.2, 0.0, 0.2, 0.0),
        ValueBezier::unweighted(f32::INFINITY, 0.0),
    ] {
        let mut project = project();
        project.timeline.tracks[0].clips[0].visual.rotation_degrees =
            keyed(&0.0, Interpolation::ValueBezier(curve));
        assert!(project.validate().is_err(), "{curve:?}");
    }
    let mut project = project();
    project.timeline.tracks[0].clips[0].visual.rotation_degrees = keyed(
        &0.0,
        Interpolation::ValueBezier(ValueBezier::weighted(1.136, 0.0, 0.909, 0.0)),
    );
    project
        .validate()
        .expect("time coordinates outside 0..=1 that never run backwards");
}

fn refuses_a_value_curve<T>(value: &T)
where
    T: Clone
        + std::fmt::Debug
        + serde::Serialize
        + serde::de::DeserializeOwned
        + crate::AnimatedValue,
{
    let name = std::any::type_name::<T>();
    let crate::Animated::Keyframes { keyframes, .. } = keyed(value, value_curve()) else {
        unreachable!("keyed");
    };
    assert!(
        !crate::animation::valid_keyframes(
            &keyframes,
            crate::Extrapolation::Hold,
            crate::Extrapolation::Hold
        ),
        "{name}"
    );
    let text = serde_json::to_string(&crate::Animated::keyed(keyframes)).expect("JSON");
    let error = serde_json::from_str::<crate::Animated<T>>(&text).expect_err(name);
    assert!(
        error.to_string().contains("value_bezier"),
        "{name}: {error}"
    );
    let timed = serde_json::to_string(&keyed(value, crate::Interpolation::Linear)).expect("JSON");
    serde_json::from_str::<crate::Animated<T>>(&timed).expect(name);
}

#[test]
fn a_value_curve_is_refused_where_the_value_is_not_a_number() {
    use crate::{Interpolation, PointKeyframe, Vec2};

    refuses_a_value_curve(&Vec2::new(0.5, 0.5));
    refuses_a_value_curve(&crate::Paint::Solid {
        color: crate::Rgba::new(1.0, 0.0, 0.0, 1.0),
    });
    refuses_a_value_curve(&crate::Rgba::new(1.0, 0.0, 0.0, 1.0));
    refuses_a_value_curve(&crate::Path::default());
    refuses_a_value_curve(&crate::LayoutLength::Fraction(0.25));
    refuses_a_value_curve(&crate::LayoutSize::Fraction(0.25));
    refuses_a_value_curve(&crate::LayoutOffset::default());
    refuses_a_value_curve(&crate::Insets::default());
    refuses_a_value_curve(&crate::TextContent::from("text"));

    let position = |interpolation: Interpolation| {
        crate::AnimatedPoint::keyed(
            [0, 60_000]
                .into_iter()
                .map(|time| PointKeyframe {
                    time: MediaTime(time),
                    value: Vec2::new(0.5, 0.5),
                    interpolation: interpolation.clone(),
                    out_tangent: Vec2::default(),
                    in_tangent: Vec2::default(),
                })
                .collect(),
        )
    };
    assert!(!crate::animation::valid_point_animation(&position(
        value_curve()
    )));
    let text = serde_json::to_string(&position(value_curve())).expect("JSON");
    let error = serde_json::from_str::<crate::AnimatedPoint>(&text).expect_err("a position");
    assert!(error.to_string().contains("value_bezier"), "{error}");
    let mut project = project();
    project.timeline.tracks[0].clips[0].visual.position = position(value_curve());
    assert!(project.validate().is_err());
    project.timeline.tracks[0].clips[0].visual.position = position(Interpolation::Linear);
    project.validate().expect("a timing curve on a position");
    project.timeline.tracks[0].clips[0].visual.scale = keyed(&Vec2::new(1.0, 1.0), value_curve());
    assert!(project.validate().is_err());
}

#[test]
fn an_effect_parameter_takes_a_value_curve_only_between_floats() {
    use crate::{Animated, EffectValue};

    let float = keyed(&EffectValue::Float(0.5), value_curve());
    assert!(crate::effect::valid_param(&float));
    let text = serde_json::to_string(&float).expect("JSON");
    assert_eq!(
        serde_json::from_str::<Animated<EffectValue>>(&text).expect("between floats"),
        float
    );
    for value in [
        EffectValue::Vec2([0.0, 1.0]),
        EffectValue::Vec4([0.0; 4]),
        EffectValue::Color([1.0; 4]),
        EffectValue::Enum(1),
        EffectValue::Bool(true),
    ] {
        let keyed = keyed(&value, value_curve());
        assert!(!crate::effect::valid_param(&keyed), "{value:?}");
        let text = serde_json::to_string(&keyed).expect("JSON");
        let error = serde_json::from_str::<Animated<EffectValue>>(&text).expect_err("not a float");
        assert!(error.to_string().contains("value_bezier"), "{error}");
    }
}

#[cfg(feature = "schema")]
#[test]
fn the_schema_offers_value_curves_only_where_the_model_takes_them() {
    use crate::AnimatedValue;

    let schema = crate::project_json_schema();
    let defs = schema["$defs"].as_object().expect("definitions");
    let kinds = |name: &str| -> Vec<&str> {
        defs[name]["oneOf"]
            .as_array()
            .expect("a tagged union")
            .iter()
            .map(|variant| {
                variant["properties"]["type"]["const"]
                    .as_str()
                    .expect("tag")
            })
            .collect()
    };
    assert_eq!(
        kinds("Interpolation"),
        [
            "hold",
            "linear",
            "cubic_bezier",
            "value_bezier",
            "steps",
            "points"
        ]
    );
    assert_eq!(
        kinds("TimingInterpolation"),
        ["hold", "linear", "cubic_bezier", "steps", "points"]
    );
    let takes = [
        ("Keyframe_float", 0.0_f32.takes_value_curve()),
        (
            "Keyframe_EffectValue",
            crate::EffectValue::Float(0.0).takes_value_curve(),
        ),
        ("Keyframe_Vec2", crate::Vec2::default().takes_value_curve()),
        (
            "Keyframe_Rgba",
            crate::Rgba::new(0.0, 0.0, 0.0, 0.0).takes_value_curve(),
        ),
        (
            "Keyframe_Paint",
            crate::Paint::Solid {
                color: crate::Rgba::new(0.0, 0.0, 0.0, 0.0),
            }
            .takes_value_curve(),
        ),
        ("Keyframe_Path", crate::Path::default().takes_value_curve()),
        (
            "Keyframe_LayoutLength",
            crate::LayoutLength::default().takes_value_curve(),
        ),
        (
            "Keyframe_LayoutSize",
            crate::LayoutSize::Fraction(0.0).takes_value_curve(),
        ),
        (
            "Keyframe_LayoutOffset",
            crate::LayoutOffset::default().takes_value_curve(),
        ),
        (
            "Keyframe_Insets",
            crate::Insets::default().takes_value_curve(),
        ),
        (
            "Keyframe_TextInsets",
            crate::TextInsets::all(0.0).takes_value_curve(),
        ),
        (
            "Keyframe_TextContent",
            crate::TextContent::from("text").takes_value_curve(),
        ),
    ];
    let listed: Vec<&str> = takes.iter().map(|(name, _)| *name).collect();
    for name in defs.keys().filter(|name| name.starts_with("Keyframe_")) {
        assert!(listed.contains(&name.as_str()), "{name} is not checked");
    }
    for (name, takes) in takes {
        let expected = if takes {
            "#/$defs/Interpolation"
        } else {
            "#/$defs/TimingInterpolation"
        };
        assert_eq!(
            defs[name]["properties"]["interpolation"]["$ref"], expected,
            "{name}"
        );
    }
    assert_eq!(
        defs["PointKeyframe"]["properties"]["interpolation"]["$ref"],
        "#/$defs/TimingInterpolation"
    );
}

#[test]
fn a_value_curve_between_silent_keys_is_audible() {
    use crate::{AudioProperties, Interpolation, ValueBezier};

    let gain = |interpolation| AudioProperties {
        gain: keyed(&0.0, interpolation),
        ..AudioProperties::default()
    };
    assert!(!gain(Interpolation::Linear).is_audible());
    assert!(
        gain(Interpolation::ValueBezier(ValueBezier::unweighted(
            0.5, 0.5
        )))
        .is_audible()
    );
    assert!(
        !gain(Interpolation::ValueBezier(ValueBezier::unweighted(
            -0.5, -0.5
        )))
        .is_audible()
    );
}

const EXTRAPOLATIONS: [crate::Extrapolation; 5] = [
    crate::Extrapolation::Hold,
    crate::Extrapolation::Linear,
    crate::Extrapolation::Repeat,
    crate::Extrapolation::RepeatOffset,
    crate::Extrapolation::PingPong,
];

fn extrapolated<T: Clone>(
    value: &T,
    interpolation: crate::Interpolation,
    before: crate::Extrapolation,
    after: crate::Extrapolation,
) -> crate::Animated<T> {
    let crate::Animated::Keyframes { keyframes, .. } = keyed(value, interpolation) else {
        unreachable!("keyed");
    };
    crate::Animated::Keyframes {
        keyframes,
        before,
        after,
    }
}

#[test]
fn extrapolation_words_round_trip_and_hold_is_not_written() {
    use crate::{Animated, AnimatedPoint, Extrapolation, Interpolation};

    let words = ["hold", "linear", "repeat", "repeat_offset", "ping_pong"];
    for (extrapolation, word) in EXTRAPOLATIONS.into_iter().zip(words) {
        assert_eq!(
            serde_json::to_string(&extrapolation).expect("JSON"),
            format!("\"{word}\"")
        );
        let number = extrapolated(
            &0.5_f32,
            Interpolation::Linear,
            extrapolation,
            extrapolation,
        );
        let text = serde_json::to_string(&number).expect("JSON");
        assert_eq!(
            text.contains("before") && text.contains("after"),
            extrapolation != Extrapolation::Hold,
            "{text}"
        );
        assert_eq!(
            serde_json::from_str::<Animated<f32>>(&text).expect("reads back"),
            number
        );
        let position = AnimatedPoint::from(extrapolated(
            &crate::Vec2::new(0.5, 0.5),
            Interpolation::Linear,
            extrapolation,
            Extrapolation::Hold,
        ));
        let text = serde_json::to_string(&position).expect("JSON");
        assert_eq!(
            text.contains("before"),
            extrapolation != Extrapolation::Hold
        );
        assert!(!text.contains("after"), "{text}");
        assert_eq!(
            serde_json::from_str::<AnimatedPoint>(&text).expect("reads back"),
            position
        );
    }
    assert_eq!(
        serde_json::to_string(&keyed(&0.5_f32, Interpolation::Linear)).expect("JSON"),
        r#"{"mode":"keyframes","keyframes":[{"time":0,"value":0.5,"interpolation":{"type":"linear"}},{"time":60000,"value":0.5,"interpolation":{"type":"hold"}}]}"#
    );
    for refused in [
        r#"{"mode":"keyframes","keyframes":[],"before":"loop"}"#,
        r#"{"mode":"keyframes","keyframes":[],"after":null}"#,
        r#"{"mode":"keyframes","keyframes":[],"during":"hold"}"#,
        r#"{"mode":"constant","value":1,"after":"repeat"}"#,
    ] {
        assert!(
            serde_json::from_str::<Animated<f32>>(refused).is_err(),
            "{refused}"
        );
    }
}

fn takes_extrapolation<T>(value: &T, interpolation: &crate::Interpolation, taken: [bool; 5])
where
    T: Clone
        + std::fmt::Debug
        + PartialEq
        + serde::Serialize
        + serde::de::DeserializeOwned
        + crate::AnimatedValue,
{
    let name = std::any::type_name::<T>();
    for (extrapolation, taken) in EXTRAPOLATIONS.into_iter().zip(taken) {
        let taken = &taken;
        for (before, after) in [
            (extrapolation, crate::Extrapolation::Hold),
            (crate::Extrapolation::Hold, extrapolation),
        ] {
            let animation = extrapolated(value, interpolation.clone(), before, after);
            let crate::Animated::Keyframes { keyframes, .. } = &animation else {
                unreachable!("keyed");
            };
            assert_eq!(
                crate::animation::valid_keyframes(keyframes, before, after),
                *taken,
                "{name} {extrapolation:?}"
            );
            let text = serde_json::to_string(&animation).expect("JSON");
            match serde_json::from_str::<crate::Animated<T>>(&text) {
                Ok(read) => {
                    assert!(*taken, "{name} read {extrapolation:?}");
                    assert_eq!(read, animation);
                }
                Err(error) => {
                    assert!(!*taken, "{name} refused {extrapolation:?}: {error}");
                    assert!(error.to_string().contains("extrapolation"), "{error}");
                }
            }
        }
    }
}

#[test]
fn extrapolation_is_refused_where_the_type_cannot_do_it() {
    use crate::{EffectValue, Interpolation};

    let (linear, hold) = (Interpolation::Linear, Interpolation::Hold);
    let every = [true; 5];
    let no_offset = [true, true, true, false, true];
    let holding = [true, false, true, false, true];
    takes_extrapolation(&0.5_f32, &linear, every);
    takes_extrapolation(&crate::Vec2::new(0.5, 0.5), &linear, every);
    takes_extrapolation(&EffectValue::Float(0.5), &linear, every);
    takes_extrapolation(&EffectValue::Vec2([0.5, 0.5]), &linear, every);
    takes_extrapolation(&EffectValue::Vec4([0.5; 4]), &linear, every);
    takes_extrapolation(&EffectValue::Color([0.5; 4]), &linear, no_offset);
    takes_extrapolation(&EffectValue::Enum(1), &hold, holding);
    takes_extrapolation(&EffectValue::Bool(true), &hold, holding);
    takes_extrapolation(
        &crate::Paint::Solid {
            color: crate::Rgba::new(1.0, 0.0, 0.0, 1.0),
        },
        &linear,
        no_offset,
    );
    takes_extrapolation(&crate::Rgba::new(1.0, 0.0, 0.0, 1.0), &linear, no_offset);
    takes_extrapolation(&crate::Path::default(), &linear, no_offset);
    takes_extrapolation(&crate::LayoutLength::Fraction(0.25), &linear, no_offset);
    takes_extrapolation(&crate::LayoutSize::Fraction(0.25), &linear, no_offset);
    takes_extrapolation(&crate::LayoutOffset::default(), &linear, no_offset);
    takes_extrapolation(&crate::Insets::default(), &linear, no_offset);
    takes_extrapolation(&crate::TextContent::from("text"), &hold, holding);
    takes_extrapolation(&String::from("text"), &hold, holding);

    let mut project = project();
    project.timeline.tracks[0].clips[0].visual.rotation_degrees = extrapolated(
        &90.0,
        linear.clone(),
        crate::Extrapolation::PingPong,
        crate::Extrapolation::RepeatOffset,
    );
    project.timeline.tracks[0].clips[0].visual.position = crate::AnimatedPoint::from(extrapolated(
        &crate::Vec2::new(0.5, 0.5),
        linear,
        crate::Extrapolation::Linear,
        crate::Extrapolation::RepeatOffset,
    ));
    project
        .validate()
        .expect("numbers and positions extrapolate every way");
    let reloaded = crate::Project::from_json(&project.to_json().expect("JSON")).expect("reloads");
    assert_eq!(reloaded, project);
}

#[test]
fn documents_without_extrapolation_serialize_as_before() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/project-validation-corpus.json");
    let corpus: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("the validation corpus"))
            .expect("corpus JSON");
    let mut keyed = 0;
    for case in corpus.as_array().expect("cases") {
        if case["valid"] != true || case.get("project").is_none() {
            continue;
        }
        let text = case["project"].to_string();
        if !text.contains(r#""mode":"keyframes""#)
            || text.contains(r#""before":"#)
            || text.contains(r#""after":"#)
        {
            continue;
        }
        let Ok(project) = crate::Project::from_json(&text) else {
            continue;
        };
        keyed += 1;
        let written = project.to_json().expect("JSON");
        assert!(
            !written.contains(r#""before":"#) && !written.contains(r#""after":"#),
            "{}",
            case["name"]
        );
    }
    assert!(keyed >= 10, "{keyed} keyed documents");
}

#[test]
fn the_lint_counts_a_repeating_values_keys_as_reached() {
    use crate::{Extrapolation, Interpolation, LintIssue};

    let unreached = |before, after, times: [i64; 3]| {
        let mut project = project();
        project.timeline.tracks[0].clips[0].visual.rotation_degrees = crate::Animated::Keyframes {
            keyframes: times
                .into_iter()
                .map(|time| crate::Keyframe {
                    time: MediaTime(time),
                    value: 0.0,
                    interpolation: Interpolation::Linear,
                })
                .collect(),
            before,
            after,
        };
        project
            .lint()
            .into_iter()
            .filter_map(|issue| match issue {
                LintIssue::UnreachedKeyframe { time, .. } => Some(time.ticks()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let later = [150_000, 200_000, 300_000];
    let earlier = [-300_000, -200_000, -150_000];
    let hold = Extrapolation::Hold;
    assert_eq!(unreached(hold, hold, later), [200_000, 300_000]);
    assert_eq!(unreached(hold, hold, earlier), [-300_000, -200_000]);
    for repeating in [
        Extrapolation::Repeat,
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
    ] {
        assert_eq!(unreached(repeating, hold, later), [0_i64; 0]);
        assert_eq!(unreached(hold, repeating, earlier), [0_i64; 0]);
        assert_eq!(unreached(hold, repeating, later), [200_000, 300_000]);
        assert_eq!(unreached(repeating, hold, earlier), [-300_000, -200_000]);
    }
    assert_eq!(unreached(Extrapolation::Linear, hold, later), [300_000]);
    assert_eq!(unreached(hold, Extrapolation::Linear, earlier), [-300_000]);
    assert_eq!(
        unreached(hold, Extrapolation::Linear, later),
        [200_000, 300_000]
    );
    let ending = [-300_000, -200_000, 119_999];
    assert_eq!(unreached(hold, hold, ending), [-300_000]);
    assert_eq!(unreached(hold, Extrapolation::PingPong, ending), [-300_000]);
    assert_eq!(unreached(hold, Extrapolation::Linear, ending), [-300_000]);
    assert_eq!(unreached(hold, Extrapolation::Repeat, ending), [0_i64; 0]);
    assert_eq!(
        unreached(hold, Extrapolation::RepeatOffset, ending),
        [0_i64; 0]
    );
    let inside = [30_000, 60_000, 90_000];
    assert_eq!(
        unreached(Extrapolation::Repeat, Extrapolation::Repeat, inside),
        [0_i64; 0]
    );
}

#[test]
fn a_split_clip_keeps_every_key_of_a_value_that_repeats_into_it() {
    use crate::{Animated, Extrapolation, Interpolation, TimelineValue};

    let times = |animation: &Animated<f32>| {
        let Animated::Keyframes { keyframes, .. } = animation else {
            unreachable!("keyed");
        };
        keyframes
            .iter()
            .map(|keyframe| keyframe.time.ticks())
            .collect::<Vec<_>>()
    };
    let windowed = |before, after, window| {
        let mut animation = Animated::Keyframes {
            keyframes: [100, 200, 300, 400, 500]
                .into_iter()
                .map(|time| crate::Keyframe {
                    time: MediaTime(time),
                    value: 0.0_f32,
                    interpolation: Interpolation::Linear,
                })
                .collect(),
            before,
            after,
        };
        animation.keep_window(window);
        times(&animation)
    };
    let hold = Extrapolation::Hold;
    let all = [100, 200, 300, 400, 500];
    assert_eq!(windowed(hold, hold, (0, 150)), [100, 200]);
    assert_eq!(windowed(hold, hold, (450, 900)), [400, 500]);
    for extrapolation in [
        Extrapolation::Linear,
        Extrapolation::Repeat,
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
    ] {
        assert_eq!(windowed(extrapolation, hold, (0, 150)), all);
        assert_eq!(windowed(hold, extrapolation, (450, 900)), all);
        assert_eq!(windowed(hold, extrapolation, (450, 501)), all);
        assert_eq!(windowed(hold, extrapolation, (0, 150)), [100, 200]);
        assert_eq!(windowed(extrapolation, hold, (450, 900)), [400, 500]);
        assert_eq!(windowed(extrapolation, extrapolation, (100, 500)), all);
        assert_eq!(
            windowed(extrapolation, extrapolation, (150, 350)),
            [100, 200, 300, 400]
        );
    }

    let mut position = crate::AnimatedPoint::from(Animated::Keyframes {
        keyframes: all
            .into_iter()
            .map(|time| crate::Keyframe {
                time: MediaTime(time),
                value: crate::Vec2::default(),
                interpolation: Interpolation::Linear,
            })
            .collect(),
        before: Extrapolation::Repeat,
        after: hold,
    });
    position.keep_window((0, 150));
    let crate::AnimatedPoint::Keyframes { keyframes, .. } = &position else {
        unreachable!("keyed");
    };
    assert_eq!(keyframes.len(), 5);
}

#[test]
fn a_gain_that_continues_past_silent_keys_is_audible() {
    use crate::{AudioProperties, Extrapolation, Interpolation};

    let gain = |before, after| AudioProperties {
        gain: extrapolated(&0.0, Interpolation::Linear, before, after),
        ..AudioProperties::default()
    };
    assert!(!gain(Extrapolation::Repeat, Extrapolation::PingPong).is_audible());
    assert!(!gain(Extrapolation::RepeatOffset, Extrapolation::Hold).is_audible());
    assert!(gain(Extrapolation::Linear, Extrapolation::Hold).is_audible());
    assert!(gain(Extrapolation::Hold, Extrapolation::Linear).is_audible());
}

#[test]
fn an_interpolations_end_slope_is_its_amounts() {
    use crate::{CubicBezier, Interpolation, ValueBezier};

    for at_end in [false, true] {
        assert_eq!(Interpolation::Hold.end_slope(at_end), Some(0.0));
        assert_eq!(Interpolation::Linear.end_slope(at_end), Some(1.0));
        assert_eq!(
            Interpolation::ValueBezier(ValueBezier::unweighted(1.0, 1.0)).end_slope(at_end),
            None
        );
    }
    let curve = CubicBezier::new(0.25, 0.5, 0.5, 0.75);
    assert_eq!(
        Interpolation::CubicBezier(curve).end_slope(false),
        Some(curve.end_slope(false))
    );
}

#[cfg(feature = "schema")]
#[test]
fn the_schema_offers_each_type_the_extrapolation_it_takes() {
    use crate::{AnimatedValue, Extrapolation};

    let schema = crate::project_json_schema();
    let defs = schema["$defs"].as_object().expect("definitions");
    let words = |name: &str| -> Vec<&str> {
        defs[name]["oneOf"]
            .as_array()
            .expect("an enumeration")
            .iter()
            .map(|variant| variant["const"].as_str().expect("a word"))
            .collect()
    };
    let taken = |takes: &dyn Fn(Extrapolation) -> bool| -> Vec<String> {
        EXTRAPOLATIONS
            .into_iter()
            .filter(|extrapolation| takes(*extrapolation))
            .map(|extrapolation| {
                serde_json::to_value(extrapolation)
                    .expect("a word")
                    .as_str()
                    .expect("a word")
                    .to_owned()
            })
            .collect()
    };
    let paint = crate::Paint::Solid {
        color: crate::Rgba::new(0.0, 0.0, 0.0, 0.0),
    };
    let cases: [(&str, Vec<String>); 15] = [
        ("Animated_float", taken(&|word| 0.0_f32.extrapolates(word))),
        (
            "Animated_Vec2",
            taken(&|word| crate::Vec2::default().extrapolates(word)),
        ),
        (
            "Animated_EffectValue",
            taken(&|word| crate::EffectValue::Float(0.0).extrapolates(word)),
        ),
        ("AnimatedPoint", taken(&|_| true)),
        (
            "Keyframed_Rgba",
            taken(&|word| crate::Rgba::new(0.0, 0.0, 0.0, 0.0).extrapolates(word)),
        ),
        ("Keyframed_Paint", taken(&|word| paint.extrapolates(word))),
        (
            "AnimatedPath",
            taken(&|word| crate::Path::default().extrapolates(word)),
        ),
        (
            "Keyframed_LayoutLength",
            taken(&|word| crate::LayoutLength::default().extrapolates(word)),
        ),
        (
            "Keyframed_LayoutSize",
            taken(&|word| crate::LayoutSize::Fraction(0.0).extrapolates(word)),
        ),
        (
            "Keyframed_LayoutOffset",
            taken(&|word| crate::LayoutOffset::default().extrapolates(word)),
        ),
        (
            "Keyframed_Insets",
            taken(&|word| crate::Insets::default().extrapolates(word)),
        ),
        ("Keyframed_float", taken(&|word| 0.0_f32.extrapolates(word))),
        (
            "Keyframed_Vec2",
            taken(&|word| crate::Vec2::default().extrapolates(word)),
        ),
        (
            "Keyframed_TextInsets",
            taken(&|word| crate::TextInsets::all(0.0).extrapolates(word)),
        ),
        (
            "Keyframed_TextContent",
            taken(&|word| crate::TextContent::from("text").extrapolates(word)),
        ),
    ];
    let listed: Vec<&str> = cases.iter().map(|(name, _)| *name).collect();
    for name in defs.keys().filter(|name| {
        name.starts_with("Animated_") || name.starts_with("Keyframed_") || *name == "AnimatedPoint"
    }) {
        assert!(listed.contains(&name.as_str()), "{name} is not checked");
    }
    for (name, taken) in cases {
        let keyframes = defs[name]["oneOf"]
            .as_array()
            .expect("modes")
            .iter()
            .find(|mode| mode["properties"]["mode"]["const"] == "keyframes")
            .expect("the keyframes mode");
        for side in ["before", "after"] {
            let reference = keyframes["properties"][side]["$ref"]
                .as_str()
                .expect("a reference");
            let offered = words(reference.trim_start_matches("#/$defs/"));
            assert_eq!(offered, taken, "{name}.{side}");
            assert!(keyframes["properties"][side].get("default").is_none());
        }
    }
}

#[test]
fn a_number_keyframe_is_48_bytes() {
    let size = std::mem::size_of::<crate::Keyframe<f32>>();
    println!("Keyframe<f32> is {size} bytes");
    assert!(size <= 48, "{size} bytes");
}
