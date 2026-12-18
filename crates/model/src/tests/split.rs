use super::*;
use crate::{Animated, AnimatedPoint, EffectValue, Extrapolation, Interpolation, Keyframe, Vec2};

fn number(times: &[i64]) -> Animated<f32> {
    Animated::keyed(
        times
            .iter()
            .map(|time| Keyframe {
                time: MediaTime(*time),
                value: 0.5,
                interpolation: Interpolation::Linear,
            })
            .collect(),
    )
}

fn split<T>(channels: Vec<Animated<f32>>) -> Animated<T> {
    Animated::Split { channels }
}

fn times(animation: &Animated<f32>) -> Vec<i64> {
    let Animated::Keyframes { keyframes, .. } = animation else {
        return Vec::new();
    };
    keyframes
        .iter()
        .map(|keyframe| keyframe.time.ticks())
        .collect()
}

#[test]
fn a_split_value_reads_and_writes_its_channels() {
    let text = r#"{"mode":"split","channels":[{"mode":"constant","value":0.25},{"mode":"keyframes","keyframes":[{"time":0,"value":0.0,"interpolation":{"type":"value_bezier","leave":0.5,"arrive":0.5}},{"time":100,"value":0.0,"interpolation":{"type":"hold"}}],"after":"repeat"}]}"#;
    let scale: Animated<Vec2> = serde_json::from_str(text).expect("a split scale");
    let Animated::Split { channels } = &scale else {
        panic!("a split value");
    };
    assert_eq!(channels[0], Animated::Constant { value: 0.25 });
    assert_eq!(serde_json::to_string(&scale).expect("JSON"), text);
    let position: AnimatedPoint = serde_json::from_str(text).expect("a split position");
    assert_eq!(serde_json::to_string(&position).expect("JSON"), text);
    assert_eq!(AnimatedPoint::from(scale), position);
    let parameter: Animated<EffectValue> = serde_json::from_str(text).expect("a split vector");
    assert!(crate::effect::valid_param(&parameter));

    let mut project = project();
    project.timeline.tracks[0].clips[0].visual.position = position;
    project.timeline.tracks[0].clips[0].visual.scale = split(vec![number(&[0, 10]), number(&[5])]);
    project.validate().expect("split position and scale");
    let reloaded = crate::Project::from_json(&project.to_json().expect("JSON")).expect("reloads");
    assert_eq!(reloaded, project);
}

#[test]
fn a_split_is_refused_on_a_number_and_inside_a_split() {
    fn visual(project: &mut crate::Project) -> &mut crate::VisualProperties {
        &mut project.timeline.tracks[0].clips[0].visual
    }
    let constant = r#"{"mode":"constant","value":1}"#;
    let pair = format!(r#"{{"mode":"split","channels":[{constant},{constant}]}}"#);
    let refused = |error: serde_json::Error| error.to_string();
    assert!(
        refused(serde_json::from_str::<Animated<f32>>(&pair).expect_err("a number"))
            .contains("no `split` mode")
    );
    for text in [
        format!(r#"{{"mode":"split","channels":[{pair},{constant}]}}"#),
        format!(r#"{{"mode":"split","channels":[{constant}]}}"#),
        format!(r#"{{"mode":"split","channels":[{constant},{constant},{constant}]}}"#),
        r#"{"mode":"split","channels":[]}"#.to_owned(),
        format!(r#"{{"mode":"split","channels":[{constant},{constant}],"before":"repeat"}}"#),
    ] {
        assert!(
            serde_json::from_str::<Animated<Vec2>>(&text).is_err(),
            "{text}"
        );
        assert!(
            serde_json::from_str::<AnimatedPoint>(&text).is_err(),
            "{text}"
        );
    }
    assert!(serde_json::from_str::<Animated<crate::Paint>>(&pair).is_err());
    assert!(serde_json::from_str::<Animated<crate::LayoutSize>>(&pair).is_err());
    let five = format!(
        r#"{{"mode":"split","channels":[{constant},{constant},{constant},{constant},{constant}]}}"#
    );
    assert!(serde_json::from_str::<Animated<EffectValue>>(&five).is_err());

    let constant = || Animated::Constant { value: 1.0_f32 };
    let nested = || split::<f32>(vec![constant(), constant()]);
    let mut project = project();
    visual(&mut project).rotation_degrees = nested();
    assert!(project.validate().is_err(), "a split number");
    visual(&mut project).rotation_degrees = constant();
    visual(&mut project).scale = split(vec![nested(), constant()]);
    assert!(project.validate().is_err(), "a split inside a split");
    visual(&mut project).scale = split(vec![constant()]);
    assert!(project.validate().is_err(), "one channel");
    visual(&mut project).scale = split(vec![constant(), number(&[10, 5])]);
    assert!(project.validate().is_err(), "a channel with unsorted keys");
    visual(&mut project).scale = split(vec![constant(), constant()]);
    project.validate().expect("two channels");
    visual(&mut project).position = AnimatedPoint::Split {
        channels: vec![constant(), constant(), constant()],
    };
    assert!(project.validate().is_err(), "three channels of a position");
    visual(&mut project).position = AnimatedPoint::Split {
        channels: vec![constant(), Animated::Constant { value: f32::NAN }],
    };
    assert!(project.validate().is_err(), "a channel that is not finite");
}

#[test]
fn a_moved_clip_moves_both_channels_keys() {
    use crate::TimelineValue;

    let mut scale: Animated<Vec2> = split(vec![number(&[0, 100]), number(&[50, 60, 70])]);
    scale.shift(1_000);
    let Animated::Split { channels } = &scale else {
        panic!("a split value");
    };
    assert_eq!(times(&channels[0]), [1_000, 1_100]);
    assert_eq!(times(&channels[1]), [1_050, 1_060, 1_070]);
    let mut position = AnimatedPoint::from(scale);
    position.shift(-2_000);
    let AnimatedPoint::Split { channels } = &position else {
        panic!("a split position");
    };
    assert_eq!(times(&channels[0]), [-1_000, -900]);
    assert_eq!(times(&channels[1]), [-950, -940, -930]);
}

#[test]
fn a_cut_keeps_each_channels_own_window() {
    use crate::TimelineValue;

    let repeating = Animated::Keyframes {
        keyframes: vec![
            Keyframe {
                time: MediaTime(400),
                value: 0.0,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime(500),
                value: 1.0,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime(600),
                value: 0.0,
                interpolation: Interpolation::Hold,
            },
        ],
        before: Extrapolation::Repeat,
        after: Extrapolation::Hold,
    };
    let mut position = AnimatedPoint::Split {
        channels: vec![number(&[0, 100, 200, 300, 400]), repeating],
    };
    position.keep_window((150, 250));
    let AnimatedPoint::Split { channels } = &position else {
        panic!("a split position");
    };
    assert_eq!(times(&channels[0]), [100, 200, 300]);
    assert_eq!(times(&channels[1]), [400, 500, 600]);
}

#[test]
fn the_lint_names_the_channel_of_an_unreached_key() {
    use crate::LintIssue;

    let mut project = project();
    let visual = &mut project.timeline.tracks[0].clips[0].visual;
    visual.position = AnimatedPoint::Split {
        channels: vec![number(&[0, 60_000]), number(&[0, 200_000, 300_000])],
    };
    visual.scale = split(vec![number(&[150_000, 160_000]), number(&[30_000])]);
    let unreached: Vec<(String, i64)> = project
        .lint()
        .into_iter()
        .filter_map(|issue| match issue {
            LintIssue::UnreachedKeyframe { property, time, .. } => Some((property, time.ticks())),
            _ => None,
        })
        .collect();
    assert_eq!(
        unreached,
        [
            ("visual.position.channels[1]".to_owned(), 300_000),
            ("visual.scale.channels[0]".to_owned(), 160_000),
        ]
    );
}

#[test]
fn a_vector_parameter_splits_and_a_colour_does_not() {
    let constant = |value: f32| Animated::Constant { value };
    let channels = |count: usize| split::<EffectValue>(vec![constant(0.5); count]);
    let parameter = |effect: &str, name: &str| {
        crate::builtin_effect(effect)
            .and_then(|spec| spec.param(name))
            .unwrap_or_else(|| panic!("{effect} {name}"))
    };
    let center = parameter("alpha2.effect.radial-blur", "center");
    assert!(center.accepts_animation(&channels(2)));
    assert!(!center.accepts_animation(&channels(4)));
    assert!(!center.accepts_animation(&split(vec![constant(0.5), constant(1.5)])));
    assert!(center.accepts_animation(&split(vec![constant(0.5), number(&[0, 10])])));
    let red = parameter("alpha2.effect.channel-mixer", "red");
    assert!(red.accepts_animation(&channels(4)));
    assert!(!red.accepts_animation(&channels(2)));
    assert!(!red.accepts_animation(&channels(3)));
    let colour = parameter("alpha2.effect.fill", "color");
    assert!(!colour.accepts_animation(&channels(4)));
    let radius = parameter("alpha2.effect.gaussian-blur", "radius");
    assert!(!radius.accepts_animation(&channels(2)));

    assert!(crate::effect::valid_param(&channels(2)));
    assert!(crate::effect::valid_param(&channels(4)));
    assert!(!crate::effect::valid_param(&channels(3)));
    assert!(!crate::effect::valid_param(&split(vec![
        constant(0.5),
        constant(f32::INFINITY)
    ])));
}

#[cfg(feature = "schema")]
#[test]
fn the_schema_offers_split_with_each_types_channel_count() {
    let schema = crate::project_json_schema();
    let defs = schema["$defs"].as_object().expect("definitions");
    let channels = |name: &str| {
        defs[name]["oneOf"]
            .as_array()
            .expect("modes")
            .iter()
            .find(|mode| mode["properties"]["mode"]["const"] == "split")
            .map(|mode| {
                let channels = &mode["properties"]["channels"];
                assert_eq!(channels["items"]["$ref"], "#/$defs/Animated_float");
                (
                    channels["minItems"].as_u64().expect("a count"),
                    channels["maxItems"].as_u64().expect("a count"),
                )
            })
    };
    assert_eq!(channels("Animated_Vec2"), Some((2, 2)));
    assert_eq!(channels("AnimatedPoint"), Some((2, 2)));
    assert_eq!(channels("Animated_EffectValue"), Some((2, 4)));
    for name in defs
        .keys()
        .filter(|name| name.starts_with("Keyframed_") || name.as_str() == "Animated_float")
    {
        assert_eq!(channels(name), None, "{name}");
    }
}

#[test]
fn a_key_a_motion_blurred_first_frame_samples_is_not_unreached() {
    let json = r#"{ "schema_version": 1, "id": "p", "name": "P",
      "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
      "sources": [ { "id": "v", "kind": "video", "locator": "v.mp4" } ],
      "timeline": { "tracks": [ { "id": "t", "name": "T", "kind": "video", "clips": [
        { "id": "c", "source_id": "v", "timeline_range": { "start": 120000, "end": 360000 },
          "source_range": { "start": 0, "end": 240000 }, "motion_blur": true,
          "visual": { "position": { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": { "x": 0, "y": 0.5 }, "interpolation": { "type": "linear" } },
            { "time": 120000, "value": { "x": 1, "y": 0.5 }, "interpolation": { "type": "linear" } }
          ] } } } ] } ] } }"#;
    let project = crate::Project::from_json(json).expect("a valid project");
    let unreached: Vec<_> = project
        .lint()
        .into_iter()
        .filter(|issue| matches!(issue, crate::LintIssue::UnreachedKeyframe { .. }))
        .collect();
    assert_eq!(unreached, []);
}

const LEADING_SHUTTER: &str = r#""shutter": { "phase_degrees": 180, "angle_degrees": 180 }"#;
const TRAILING_SHUTTER: &str = r#""shutter": { "phase_degrees": -360, "angle_degrees": 180 }"#;
const CENTERED_SHUTTER: &str = r#""shutter": { "phase_degrees": -90, "angle_degrees": 180 }"#;

fn position_keys(times: &[i64]) -> String {
    let keys = times
        .iter()
        .enumerate()
        .map(|(index, time)| {
            format!(
                r#"{{ "time": {time}, "value": {{ "x": {index}, "y": 0.5 }}, "interpolation": {{ "type": "linear" }} }}"#
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(r#"{{ "position": {{ "mode": "keyframes", "keyframes": [ {keys} ] }} }}"#)
}

fn unreached_keys_of(shutter: &str, clip: &str, compositions: &str) -> Vec<(String, i64)> {
    let json = format!(
        r#"{{ "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 64, "height": 36, "frame_rate": {{ "num": 30, "den": 1 }},
            "sample_rate": 48000, {shutter} }},
          "sources": [ {{ "id": "v", "kind": "video", "locator": "v.mp4" }} ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [ {{ "id": "t", "name": "T", "kind": "video", "clips": [ {clip} ] }} ] }} }}"#
    );
    crate::Project::from_json(&json)
        .expect("a valid project")
        .lint()
        .into_iter()
        .filter_map(|issue| match issue {
            crate::LintIssue::UnreachedKeyframe { property, time, .. } => {
                Some((property, time.ticks()))
            }
            _ => None,
        })
        .collect()
}

fn blurred_clip(motion_blur: bool, keys: &[i64]) -> String {
    format!(
        r#"{{ "id": "c", "source_id": "v", "timeline_range": {{ "start": 120000, "end": 360000 }},
            "source_range": {{ "start": 0, "end": 240000 }}, "motion_blur": {motion_blur},
            "visual": {} }}"#,
        position_keys(keys)
    )
}

#[test]
fn a_key_only_a_frame_sampled_without_motion_blur_skips_is_unreached() {
    assert_eq!(
        unreached_keys_of(CENTERED_SHUTTER, &blurred_clip(false, &[0, 120_000]), ""),
        [("visual.position".to_owned(), 0)]
    );
    assert_eq!(
        unreached_keys_of(CENTERED_SHUTTER, &blurred_clip(true, &[0, 120_000]), ""),
        []
    );
}

#[test]
fn a_leading_or_trailing_shutter_never_hides_keys_inside_the_clip() {
    for shutter in [LEADING_SHUTTER, TRAILING_SHUTTER] {
        for keys in [[120_000, 121_000], [358_000, 359_000]] {
            assert_eq!(
                unreached_keys_of(shutter, &blurred_clip(true, &keys), ""),
                [],
                "{shutter} {keys:?}"
            );
        }
    }
}

fn node_shown_clip() -> &'static str {
    r#"{ "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 240000 },
        "source_range": { "start": 0, "end": 240000 }, "composition": { "id": "look" } }"#
}

fn moving_node(motion_blur: bool, keys: &[i64], offset: Option<i64>) -> String {
    let transform = format!(
        r#"{{ "id": "moved", "op": {{ "type": "transform", "input": "clip", "motion_blur": {motion_blur},
            "transform": {} }} }}"#,
        position_keys(keys)
    );
    match offset {
        None => format!(
            r#"{{ "id": "look", "nodes": [ {{ "id": "clip", "op": {{ "type": "clip" }} }}, {transform} ],
                "output": "moved" }}"#
        ),
        Some(offset) => format!(
            r#"{{ "id": "look", "nodes": [ {{ "id": "clip", "op": {{ "type": "clip" }} }}, {transform},
                {{ "id": "shifted", "op": {{ "type": "time_offset", "input": "moved", "offset": {offset} }} }} ],
                "output": "shifted" }}"#
        ),
    }
}

#[test]
fn a_key_only_the_shutter_of_a_transform_node_samples_is_reached() {
    let unreached = |motion_blur: bool, offset: Option<i64>| {
        let keys = [-40_000 + offset.unwrap_or(0), offset.unwrap_or(0)];
        unreached_keys_of(
            CENTERED_SHUTTER,
            node_shown_clip(),
            &moving_node(motion_blur, &keys, offset),
        )
        .into_iter()
        .map(|(_, time)| time)
        .collect::<Vec<_>>()
    };
    assert_eq!(unreached(false, None), [-40_000]);
    assert_eq!(unreached(true, None), Vec::<i64>::new());
    assert_eq!(unreached(false, Some(-60_000)), [-100_000]);
    assert_eq!(unreached(true, Some(-60_000)), Vec::<i64>::new());
}

#[test]
fn a_leading_or_trailing_shutter_never_hides_keys_a_transform_node_shows() {
    for shutter in [LEADING_SHUTTER, TRAILING_SHUTTER] {
        for offset in [None, Some(-60_000)] {
            let shift = offset.unwrap_or(0);
            for keys in [[shift, shift + 1_000], [shift + 238_000, shift + 239_000]] {
                assert_eq!(
                    unreached_keys_of(
                        shutter,
                        node_shown_clip(),
                        &moving_node(true, &keys, offset)
                    ),
                    [],
                    "{shutter} {offset:?} {keys:?}"
                );
            }
        }
    }
}
