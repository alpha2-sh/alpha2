use super::tests::{
    FRAME, clip, gain_project, load, new_time, remove, timeline_list, worst_bus_change,
};
use super::*;
use alpha2_model::Extrapolation;
use serde_json::{Value, json};

fn track() -> Target {
    Target::Track(alpha2_model::TrackId::new("t-audio").expect("id"))
}

fn keys(points: &[(i64, f64, &Value)]) -> Value {
    let keyframes = points
        .iter()
        .map(|(frame, value, curve)| {
            json!({ "time": frame * FRAME, "value": value, "interpolation": curve })
        })
        .collect::<Vec<_>>();
    json!({ "mode": "keyframes", "keyframes": keyframes })
}

fn gain(project: &Project) -> &[Keyframe<f32>] {
    match &project.timeline.tracks[0].audio.gain {
        Animated::Keyframes { keyframes, .. } => keyframes,
        other => panic!("a keyed gain: {other:?}"),
    }
}

fn kept(project: &Project, ranges: &[(i64, i64)]) -> Project {
    let (edited, _) = remove(project, timeline_list(ranges), track(), Ripple::Timeline);
    let [gain, pan, master] = worst_bus_change(project, &edited, ranges);
    assert!(
        gain < 1e-6 && pan < 1e-6 && master < 1e-6,
        "{ranges:?}: {gain} {pan} {master}"
    );
    edited
}

const CUTS: [&[(i64, i64)]; 2] = [
    &[(120, 180)],
    &[(20, 30), (40, 45), (90, 150), (220, 230), (390, 410)],
];

#[test]
fn a_ripple_keeps_a_value_curves_shape() {
    let linear = json!({ "type": "linear" });
    let hermite = json!({ "type": "value_bezier", "leave": 0.3, "arrive": 0.2 });
    let weighted =
        json!({ "type": "value_bezier", "x1": 0.1, "leave": -0.15, "x2": 0.4, "arrive": 0.25 });
    let outside =
        json!({ "type": "value_bezier", "x1": 1.136, "leave": 0.1, "x2": 0.909, "arrive": -0.1 });
    for curve in [
        keys(&[(0, 0.2, &hermite), (300, 0.9, &linear)]),
        keys(&[(0, 0.5, &hermite), (300, 0.5, &linear)]),
        keys(&[
            (0, 0.2, &weighted),
            (100, 0.6, &outside),
            (250, 0.6, &hermite),
            (500, 0.3, &linear),
        ]),
    ] {
        let project = gain_project(&curve);
        for ranges in CUTS {
            let edited = kept(&project, ranges);
            let cut = gain(&edited)
                .iter()
                .filter(|key| matches!(key.interpolation, Interpolation::ValueBezier(_)))
                .count();
            assert!(cut >= 2, "{curve} {ranges:?}: {:?}", gain(&edited));
        }
    }
}

#[test]
fn a_cut_through_an_overshoot_that_returns_keeps_the_bulge() {
    // cubic-bezier(0.25, 2, 0.75, 1) is at its end output, 1, at parameter 1/4, which is
    // progress 29/128, and above it from there to its end.
    let bulge = json!({ "type": "cubic_bezier", "x1": 0.25, "y1": 2.0, "x2": 0.75, "y2": 1.0 });
    let linear = json!({ "type": "linear" });
    let project = gain_project(&keys(&[
        (0, 0.2, &bulge),
        (128, 0.6, &linear),
        (500, 0.6, &linear),
    ]));
    let edited = kept(&project, &[(10, 29)]);
    let keyframes = gain(&edited);
    let after_the_cut = keyframes
        .iter()
        .position(|key| key.time.ticks() == 10 * FRAME)
        .expect("a key where the cut closed");
    let (left, right) = (&keyframes[after_the_cut], &keyframes[after_the_cut + 1]);
    assert_eq!(left.value.to_bits(), right.value.to_bits());
    assert!(
        matches!(left.interpolation, Interpolation::ValueBezier(_)),
        "{left:?}"
    );
    let middle = MediaTime(i64::midpoint(left.time.ticks(), right.time.ticks()));
    let shown = crate::sample_scalar(
        &edited.timeline.tracks[0].audio.gain,
        middle,
        &crate::SampleContext::NONE,
    );
    assert!(shown > 0.68, "the bulge above 0.6 is kept: {shown}");
}

#[test]
fn a_cut_part_whose_handle_leaves_the_box_is_exact() {
    let late = json!({ "type": "cubic_bezier", "x1": 0.9, "y1": 0.0, "x2": 0.0, "y2": 1.0 });
    let linear = json!({ "type": "linear" });
    let project = gain_project(&keys(&[(0, 0.1, &late), (300, 0.9, &linear)]));
    let mut outside = 0;
    for ranges in [&[(180, 240)][..], &[(70, 75), (225, 250)]] {
        let edited = kept(&project, ranges);
        outside += gain(&edited)
            .iter()
            .filter(|key| match key.interpolation {
                Interpolation::CubicBezier(curve) => curve.x1 > 1.0 || curve.x2 < 0.0,
                _ => false,
            })
            .count();
    }
    assert!(outside >= 2, "{outside} parts have a handle outside 0..=1");
}

fn extrapolated(mut keys: Value, before: &str, after: &str) -> Value {
    keys["before"] = json!(before);
    keys["after"] = json!(after);
    keys
}

#[test]
fn a_ripple_through_repeating_automation_materializes_it() {
    let linear = json!({ "type": "linear" });
    let hold = json!({ "type": "hold" });
    let eased = json!({ "type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 });
    let hermite = json!({ "type": "value_bezier", "leave": 0.1, "arrive": 0.05 });
    let wave = keys(&[
        (200, 0.3, &eased),
        (215, 0.4, &hold),
        (220, 0.35, &hermite),
        (245, 0.45, &linear),
        (260, 0.32, &linear),
    ]);
    for (before, after) in [
        ("hold", "repeat"),
        ("repeat", "hold"),
        ("ping_pong", "ping_pong"),
        ("repeat_offset", "repeat_offset"),
        ("repeat", "ping_pong"),
        ("linear", "repeat"),
    ] {
        let project = gain_project(&extrapolated(wave.clone(), before, after));
        for ranges in CUTS {
            let edited = kept(&project, ranges);
            let Animated::Keyframes {
                keyframes,
                before: spelled_before,
                after: spelled_after,
            } = &edited.timeline.tracks[0].audio.gain
            else {
                panic!("a keyed gain");
            };
            assert_eq!(
                (*spelled_before, *spelled_after),
                (Extrapolation::Hold, Extrapolation::Hold),
                "{before} {after}"
            );
            assert!(
                keyframes.len() > 20,
                "{before} {after}: {}",
                keyframes.len()
            );
        }
    }
}

#[test]
fn a_linear_side_is_written_out_only_where_a_cut_reaches_it() {
    let linear = json!({ "type": "linear" });
    let eased = json!({ "type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 });
    let ramp = extrapolated(
        keys(&[
            (200, 0.3, &eased),
            (260, 0.4, &linear),
            (300, 0.42, &linear),
        ]),
        "linear",
        "linear",
    );
    let project = gain_project(&ramp);
    let sides = |project: &Project| match &project.timeline.tracks[0].audio.gain {
        Animated::Keyframes { before, after, .. } => (*before, *after),
        other => panic!("a keyed gain: {other:?}"),
    };
    let inside = kept(&project, &[(220, 240)]);
    assert_eq!(
        sides(&inside),
        (Extrapolation::Linear, Extrapolation::Linear)
    );
    for ranges in [
        &[(100, 150)][..],
        &[(290, 310)],
        &[(400, 450)],
        &[(180, 200)],
    ] {
        let edited = kept(&project, ranges);
        assert_eq!(
            sides(&edited),
            (Extrapolation::Hold, Extrapolation::Hold),
            "{ranges:?}"
        );
    }
}

#[test]
fn a_ripple_that_would_pass_the_key_limit_is_refused() {
    let linear = json!({ "type": "linear" });
    let mut fast = keys(&[(0, 0.2, &linear), (1, 0.4, &linear)]);
    fast["keyframes"][1]["time"] = json!(12);
    let project = gain_project(&extrapolated(fast, "hold", "ping_pong"));
    let request = EditRequest::RemoveRanges {
        ranges: timeline_list(&[(120, 180)]),
        target: track(),
        ripple: Ripple::Timeline,
        invert: false,
        padding: MediaTime::ZERO,
        min_duration: MediaTime::ZERO,
    };
    let error = apply(&project, &request).expect_err("more keys than a value holds");
    assert_eq!(error.kind(), "result_too_large");
    assert_eq!(
        error.to_string(),
        "the edit writes the repetition of TrackAudio.gain of track t-audio out as more than \
         100000 keyframes"
    );
    let untouched = apply(
        &project,
        &EditRequest::RemoveRanges {
            ranges: timeline_list(&[(120, 180)]),
            target: track(),
            ripple: Ripple::None,
            invert: false,
            padding: MediaTime::ZERO,
            min_duration: MediaTime::ZERO,
        },
    );
    assert!(
        untouched.is_ok(),
        "an edit that moves no bus key is not refused"
    );
}

#[test]
fn a_ripple_keeps_what_a_propertys_range_cuts_off() {
    use alpha2_model::Domain;
    let linear = json!({ "type": "linear" });
    let dip = json!({ "type": "cubic_bezier", "x1": 0.4, "y1": -1.5, "x2": 0.7, "y2": 1.0 });
    let swell = json!({ "type": "value_bezier", "leave": 1.4, "arrive": 0.2 });
    let steady = keys(&[(0, 0.5, &linear), (300, 0.25, &linear)]);
    let panned = extrapolated(
        keys(&[(100, -0.5, &linear), (220, 0.5, &linear)]),
        "linear",
        "linear",
    );
    let climbing = extrapolated(
        keys(&[(100, 0.1, &linear), (160, 0.6, &linear)]),
        "hold",
        "repeat_offset",
    );
    let sweeping = extrapolated(
        keys(&[(40, -0.4, &linear), (100, 0.3, &linear)]),
        "repeat_offset",
        "repeat_offset",
    );
    let loud = extrapolated(
        keys(&[(0, 15.0, &swell), (300, 15.5, &linear)]),
        "hold",
        "ping_pong",
    );
    for (gain, pan) in [
        (steady.clone(), panned.clone()),
        (climbing, sweeping),
        (keys(&[(0, 0.05, &dip), (300, 0.9, &linear)]), panned),
        (loud, steady),
    ] {
        let project = load(&json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
            "timeline": { "tracks": [{ "id": "t-audio", "name": "A", "kind": "audio",
                "clips": [clip("au", "a", (0, 600), (0, 600), &json!({ "type": "forward" }))],
                "audio": { "gain": gain, "pan": pan } }] },
            "audio": { "gain": gain }
        }));
        let shown = |project: &Project, tick: i64| {
            let track = &project.timeline.tracks[0].audio;
            [
                (&track.gain, Domain::GAIN),
                (&track.pan, Domain::PAN),
                (&project.audio.gain, Domain::GAIN),
            ]
            .map(|(animation, domain)| {
                domain.clamp(crate::sample_scalar(
                    animation,
                    MediaTime(tick),
                    &crate::SampleContext::NONE,
                ))
            })
        };
        for ranges in [&[(20, 30)][..], &[(120, 180)], &[(90, 150), (390, 410)]] {
            let (edited, _) = remove(&project, timeline_list(ranges), track(), Ripple::Timeline);
            let removed = ranges
                .iter()
                .map(|(from, to)| (from * FRAME, to * FRAME))
                .collect::<Vec<_>>();
            for tick in (0..600 * FRAME).step_by(997) {
                let Some(at) = new_time(tick, &removed) else {
                    continue;
                };
                let (old, new) = (shown(&project, tick), shown(&edited, at));
                for place in 0..3 {
                    assert!(
                        (old[place] - new[place]).abs() < 2e-5,
                        "{gain} {pan} {ranges:?} at {tick}: {old:?} {new:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_ripple_keeps_steps_and_tables() {
    let linear = json!({ "type": "linear" });
    let stairs = json!({ "type": "steps", "count": 7, "position": "both" });
    let coarse = json!({ "type": "steps", "count": 2 });
    let table = json!({ "type": "points", "points": [
        { "x": 0.2, "y": 0.9 }, { "x": 0.45, "y": 0.1 }, { "x": 0.5, "y": 0.6 }, { "x": 0.8, "y": 1.2 } ] });
    let level =
        json!({ "type": "points", "points": [{ "x": 0.3, "y": 1.0 }, { "x": 0.7, "y": 0.4 }] });
    for (curve, before, after) in [
        (
            keys(&[(0, 0.2, &stairs), (300, 0.9, &linear)]),
            "hold",
            "hold",
        ),
        (
            keys(&[(0, 0.2, &table), (300, 0.9, &linear)]),
            "hold",
            "hold",
        ),
        (
            keys(&[(0, 0.2, &level), (300, 0.7, &coarse), (520, 0.3, &linear)]),
            "hold",
            "hold",
        ),
        (
            keys(&[
                (200, 0.3, &stairs),
                (230, 0.6, &table),
                (260, 0.32, &linear),
            ]),
            "ping_pong",
            "repeat",
        ),
        (
            keys(&[
                (200, 0.3, &table),
                (230, 0.35, &coarse),
                (260, 0.4, &linear),
            ]),
            "ping_pong",
            "repeat_offset",
        ),
    ] {
        let project = gain_project(&extrapolated(curve, before, after));
        for ranges in CUTS.into_iter().chain([&[(84, 90), (205, 215)][..]]) {
            kept(&project, ranges);
        }
    }
}

#[test]
fn a_ripple_keeps_bus_pan_and_effect_parameter_values() {
    let linear = json!({ "type": "linear" });
    let level = |value: f64| keys(&[(0, value, &linear), (500, value, &linear)]);
    let constant = |value: f64| json!({ "mode": "constant", "value": value });
    let project = load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
        "timeline": { "tracks": [{ "id": "t-audio", "name": "A", "kind": "audio",
            "clips": [clip("au", "a", (0, 600), (0, 600), &json!({ "type": "forward" }))],
            "audio": { "sends": [{ "to": "b" }], "effects": [
                { "type": "eq", "bands": [{ "kind": "peaking", "frequency_hz": level(1_000.0),
                    "q": constant(1.0), "gain_db": level(-6.0) }] },
                { "type": "compressor", "threshold_db": level(-30.0), "ratio": constant(3.0),
                  "attack_ms": 5.0, "release_ms": 80.0 }
            ] } }] },
        "audio": { "buses": [{ "id": "b", "pan": level(-0.5) }] }
    }));
    let (mut edited, _) = remove(
        &project,
        timeline_list(&[(10, 20)]),
        track(),
        Ripple::Timeline,
    );
    let mut values = Vec::new();
    edited.for_each_bus_value_mut(&mut |_, property, _, value| {
        if let Animated::Keyframes { keyframes, .. } = value {
            values.push((
                property,
                keyframes.iter().map(|key| key.value).collect::<Vec<_>>(),
            ));
        }
    });
    let expected = [
        ("EqBand.frequency_hz", 1_000.0),
        ("EqBand.gain_db", -6.0),
        ("AudioEffect[compressor].threshold_db", -30.0),
        ("AudioBus.pan", -0.5),
    ];
    let changed = expected
        .iter()
        .filter(|(property, value)| {
            values
                .iter()
                .find(|(name, _)| name == property)
                .is_none_or(|(_, keys)| keys.iter().any(|key| (key - value).abs() > 1e-3))
        })
        .collect::<Vec<_>>();
    assert!(changed.is_empty(), "changed {changed:?}: {values:?}");
}

#[test]
fn a_ripple_clamps_a_bus_value_by_its_own_domain() {
    let swing = json!({ "type": "cubic_bezier", "x1": 0.3, "y1": -0.6, "x2": 0.7, "y2": 1.6 });
    let linear = json!({ "type": "linear" });
    let project = load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
        "timeline": { "tracks": [{ "id": "t-audio", "name": "A", "kind": "audio",
            "clips": [clip("au", "a", (0, 600), (0, 600), &json!({ "type": "forward" }))],
            "audio": { "sends": [{ "to": "b" }] } }] },
        "audio": { "buses": [{ "id": "b",
            "pan": keys(&[(0, -1.0, &swing), (300, 1.0, &linear)]) }] }
    }));
    let (edited, _) = remove(
        &project,
        timeline_list(&[(20, 40), (260, 280)]),
        track(),
        Ripple::Timeline,
    );
    let Animated::Keyframes { keyframes, .. } = &edited.audio.buses[0].pan else {
        panic!("a keyed bus pan: {:?}", edited.audio.buses[0].pan);
    };
    assert!(keyframes.len() > 2, "{keyframes:?}");
    assert!(
        keyframes
            .iter()
            .all(|key| (-1.0..=1.0).contains(&key.value)),
        "{keyframes:?}"
    );
    assert_eq!(keyframes[0].value, -1.0, "{keyframes:?}");
}
