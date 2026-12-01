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
    let gain = |interpolation| crate::Animated::Keyframes {
        keyframes: vec![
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
        ],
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
    crate::Animated::Keyframes {
        keyframes: vec![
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
        ],
    }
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
    let crate::Animated::Keyframes { keyframes } = keyed(value, value_curve()) else {
        unreachable!("keyed");
    };
    assert!(!crate::animation::valid_keyframes(&keyframes), "{name}");
    let text = serde_json::to_string(&crate::Animated::Keyframes { keyframes }).expect("JSON");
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

    let position = |interpolation| crate::AnimatedPoint::Keyframes {
        keyframes: [0, 60_000]
            .into_iter()
            .map(|time| PointKeyframe {
                time: MediaTime(time),
                value: Vec2::new(0.5, 0.5),
                interpolation,
                out_tangent: Vec2::default(),
                in_tangent: Vec2::default(),
            })
            .collect(),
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
        ["hold", "linear", "cubic_bezier", "value_bezier"]
    );
    assert_eq!(
        kinds("TimingInterpolation"),
        ["hold", "linear", "cubic_bezier"]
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
