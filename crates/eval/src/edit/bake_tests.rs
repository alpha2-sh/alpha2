use super::tests::{FRAME, corpus, load, state};
use super::*;
use crate::{ActiveIndex, SampleContext, evaluate};
use alpha2_model::Project;
use serde_json::{Value, json};

fn bake_request(targets: &Value) -> EditRequest {
    serde_json::from_value(json!({ "op": "bake", "targets": targets })).expect("request")
}

/// The edit corpus with an out-of-range scalar set bound to an opacity and to audio gains and pans.
fn out_of_range(interpolation: &str) -> Project {
    let mut document = corpus();
    document["data"].as_array_mut().expect("data").push(json!({
        "id": "big", "anchor": { "type": "timeline" }, "kind": "scalars", "interpolation": interpolation,
        "channels": ["x"], "times": [0, 8 * FRAME, 16 * FRAME, 24 * FRAME, 40 * FRAME],
        "values": [0.5, 2.0, -1.5, 30.0, 0.25] }));
    let bound = json!({ "mode": "data", "data": "big", "channel": "x" });
    document["timeline"]["tracks"][6]["clips"][0]["visual"] = json!({ "opacity": bound });
    document["timeline"]["tracks"][7]["clips"][0]["audio"] = json!({ "gain": bound, "pan": bound });
    document["timeline"]["tracks"][7]["audio"] = json!({ "gain": bound, "pan": bound });
    load(&document)
}

#[test]
fn baking_out_of_range_data_clamps_to_each_property_and_evaluates_as_live() {
    for interpolation in ["hold", "linear"] {
        let project = out_of_range(interpolation);
        let targets = json!([
            { "clip": "ta", "property": "visual.opacity" },
            { "clip": "au", "property": "audio.gain" },
            { "clip": "au", "property": "audio.pan" },
            { "track": "t-audio", "property": "audio.gain" },
            { "track": "t-audio", "property": "audio.pan" }
        ]);
        let (edited, _) = apply(&project, &bake_request(&targets)).expect("bake");
        let gains = |project: &Project, tick: i64| {
            let context = crate::SampleContext::NONE;
            let index = crate::DataIndex::new(project);
            let live = crate::SampleContext::timeline(project, &index);
            let clip = &project.timeline.tracks[7].clips[0].audio;
            let track = &project.timeline.tracks[7].audio;
            let sample = |animation: &alpha2_model::Animated<f32>| {
                let context = if matches!(animation, alpha2_model::Animated::Data(_)) {
                    &live
                } else {
                    &context
                };
                crate::sample_scalar(animation, MediaTime(tick), context)
            };
            [
                alpha2_model::Domain::GAIN.clamp(sample(&clip.gain)),
                alpha2_model::Domain::PAN.clamp(sample(&clip.pan)),
                alpha2_model::Domain::GAIN.clamp(sample(&track.gain)),
                alpha2_model::Domain::PAN.clamp(sample(&track.pan)),
            ]
        };
        // Every tick inside the clips, including those between samples and around crossings.
        for tick in (0..40 * FRAME).step_by(97) {
            let (before, after) = (gains(&project, tick), gains(&edited, tick));
            for (live, baked) in before.iter().zip(&after) {
                assert!(
                    (live - baked).abs() < 1e-5,
                    "{interpolation} at {tick}: {before:?} {after:?}"
                );
            }
            if tick < 40 * FRAME {
                let opacity = |project: &Project| {
                    let index = ActiveIndex::build(project).expect("index");
                    let frame = evaluate(project, &index, MediaTime(tick)).expect("frame");
                    frame
                        .visual
                        .iter()
                        .find(|clip| clip.clip_id.as_str() == "ta")
                        .map(|clip| clip.visual.expect("visual").opacity)
                };
                let (live, baked) = (opacity(&project), opacity(&edited));
                assert!(
                    live.zip(baked)
                        .is_none_or(|(live, baked)| (live - baked).abs() < 1e-5),
                    "{interpolation} opacity at {tick}: {live:?} {baked:?}"
                );
            }
        }
    }
}

fn effect_driven(effect: &str, param: &str) -> Project {
    let mut document = corpus();
    document["data"].as_array_mut().expect("data").push(json!({
        "id": "drive", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
        "interpolation": "hold", "channels": ["x"],
        "times": [0, 8 * FRAME, 16 * FRAME], "values": [0.5, 5.0, 0.5] }));
    document["compositions"] = json!([{ "id": "look", "output": "fx", "nodes": [
        { "id": "pic", "op": { "type": "media", "source_id": "v" } },
        { "id": "fx", "op": { "type": "effect", "input": "pic", "effect": {
            "id": effect, "version": 1,
            "params": { param: { "mode": "data", "data": "drive", "channel": "x", "via": { "node": "pic" } } } } } }
    ] }]);
    document["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({ "id": "look" });
    load(&document)
}

#[test]
fn baking_a_built_in_parameter_clamps_to_its_range() {
    let project = effect_driven("alpha2.effect.color-controls", "exposure");
    let targets =
        json!([{ "composition": "look", "node": "fx", "property": "effect.params.exposure" }]);
    let (edited, _) = apply(&project, &bake_request(&targets)).expect("bake");
    let alpha2_model::NodeOp::Effect { effect, .. } = &edited.compositions[0].nodes[1].op else {
        panic!("effect node");
    };
    let alpha2_model::Animated::Keyframes { keyframes, .. } = &effect.params["exposure"] else {
        panic!("keyframes");
    };
    let values = keyframes.iter().map(|key| key.value).collect::<Vec<_>>();
    assert_eq!(
        values,
        [0.5, 3.0, 0.5].map(alpha2_model::EffectValue::Float),
        "the live value is clamped to -3..=3, so the baked one is"
    );
    for frame in 0..30 {
        assert_eq!(
            state(&project, frame * FRAME),
            state(&edited, frame * FRAME),
            "frame {frame}"
        );
    }
}

fn split_center(project: &mut Project) -> &mut alpha2_model::Animated<alpha2_model::EffectValue> {
    let alpha2_model::NodeOp::Effect { effect, .. } = &mut project.compositions[0].nodes[1].op
    else {
        panic!("effect node");
    };
    effect.params.get_mut("center").expect("the parameter")
}

fn with_split_center(bound: [bool; 2]) -> Project {
    let mut project = effect_driven("alpha2.effect.radial-blur", "amount");
    let binding = project.compositions[0].nodes[1].op.clone();
    let alpha2_model::NodeOp::Effect { effect, .. } = binding else {
        panic!("effect node");
    };
    let alpha2_model::Animated::Data(binding) = &effect.params["amount"] else {
        panic!("a binding");
    };
    let channel = |bound: bool| {
        if bound {
            alpha2_model::Animated::Data(binding.clone())
        } else {
            alpha2_model::Animated::Constant { value: 0.25 }
        }
    };
    let center = alpha2_model::Animated::Split {
        channels: bound.map(channel).to_vec(),
    };
    let alpha2_model::NodeOp::Effect { effect, .. } = &mut project.compositions[0].nodes[1].op
    else {
        panic!("effect node");
    };
    effect.params.remove("amount");
    effect.params.insert("center".to_owned(), center);
    project
        .validate()
        .expect("a split parameter with bound channels");
    project
}

#[test]
fn baking_a_split_value_bakes_its_bound_channels() {
    let keyed = |channel: &alpha2_model::Animated<f32>| {
        let alpha2_model::Animated::Keyframes { keyframes, .. } = channel else {
            return None;
        };
        Some(keyframes.iter().map(|key| key.value).collect::<Vec<_>>())
    };
    let channels = |project: &mut Project| {
        let alpha2_model::Animated::Split { channels } = split_center(project) else {
            panic!("a split value");
        };
        channels.clone()
    };
    let property = "effect.params.center";
    let values = |project: &Project, targets: &Value| {
        let project = project.clone().try_into().expect("a valid project");
        let values = baked_values_json(&project, &targets.to_string()).expect("values");
        serde_json::from_str::<Value>(&values).expect("json")
    };

    let project = with_split_center([true, true]);
    let one = json!([{ "composition": "look", "node": "fx", "property": format!("{property}.channels[1]") }]);
    let (edited, _) = apply(&project, &bake_request(&one)).expect("bake a channel");
    let mut edited = edited.into_project();
    let baked = channels(&mut edited);
    assert!(baked[0].data().is_some(), "the other channel stays bound");
    assert_eq!(
        keyed(&baked[1]),
        Some(vec![0.5, 1.0, 0.5]),
        "clamped to the parameter's range, 0..=1"
    );
    assert_eq!(values(&project, &one), json!([baked[1]]));

    let whole = json!([{ "composition": "look", "node": "fx", "property": property }]);
    let (edited, _) = apply(&project, &bake_request(&whole)).expect("bake every channel");
    let mut edited = edited.into_project();
    let baked = channels(&mut edited);
    assert_eq!(keyed(&baked[0]), keyed(&baked[1]));
    assert_eq!(keyed(&baked[0]), Some(vec![0.5, 1.0, 0.5]));
    let split = json!({ "mode": "split", "channels": baked });
    assert_eq!(values(&project, &whole), json!([split]));
    for frame in 0..30 {
        assert_eq!(
            state(&project, frame * FRAME),
            state(&edited, frame * FRAME),
            "frame {frame}"
        );
    }

    let half = with_split_center([false, true]);
    let (edited, _) = apply(&half, &bake_request(&whole)).expect("bake the bound channel");
    let mut edited = edited.into_project();
    let baked = channels(&mut edited);
    assert_eq!(baked[0], alpha2_model::Animated::Constant { value: 0.25 });
    assert!(keyed(&baked[1]).is_some());
    let split = json!({ "mode": "split", "channels": baked });
    assert_eq!(values(&half, &whole), json!([split]));
    let constant = json!([{ "composition": "look", "node": "fx", "property": format!("{property}.channels[0]") }]);
    assert!(matches!(
        apply(&half, &bake_request(&constant)),
        Err(EditError::NothingToBake(_))
    ));
    let missing = json!([{ "composition": "look", "node": "fx", "property": format!("{property}.channels[2]") }]);
    assert!(matches!(
        apply(&half, &bake_request(&missing)),
        Err(EditError::UnknownTarget(_))
    ));
    let unbound = with_split_center([false, false]);
    assert!(matches!(
        apply(&unbound, &bake_request(&whole)),
        Err(EditError::NothingToBake(_))
    ));
}

#[test]
fn baking_a_parameter_of_a_host_effect_is_refused() {
    let project = effect_driven("host.grade", "amount");
    let targets =
        json!([{ "composition": "look", "node": "fx", "property": "effect.params.amount" }]);
    assert!(matches!(
        apply(&project, &bake_request(&targets)),
        Err(EditError::UnboundedParameter(_))
    ));
}

fn source_linear(times: &Value, values: &Value) -> Project {
    let mut document = corpus();
    document["data"].as_array_mut().expect("data").push(json!({
        "id": "fade", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
        "interpolation": "linear", "channels": ["x"],
        "times": times, "values": values }));
    for track in document["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        let clips = track.get_mut("clips").and_then(Value::as_array_mut);
        for clip in clips.into_iter().flatten() {
            if clip["source_id"] == "v" {
                let id = clip["id"].clone();
                clip["visual"]["opacity"] = json!({ "mode": "data", "data": "fade", "channel": "x", "via": { "clip": id } });
            }
        }
    }
    load(&document)
}

#[test]
fn baking_linear_source_data_keeps_moving_until_the_clip_ends() {
    assert_opacities_bake_as_live(&rising());
}

fn rising() -> Project {
    let second = 30 * FRAME;
    source_linear(
        &json!([0, second, 2 * second, 3 * second]),
        &json!([0.0, 0.2, 0.6, 1.0]),
    )
}

#[test]
fn baking_lost_samples_holds_and_jumps_as_live_through_every_kind_of_clip() {
    let times = (0..30).map(|at| at * 3 * FRAME).collect::<Vec<_>>();
    let values = (0..30)
        .map(|at| match at % 9 {
            3..=5 | 7 => Value::Null,
            _ => json!(f64::from((at * 7) % 11) / 100.0),
        })
        .collect::<Vec<_>>();
    for lost_first in [false, true] {
        let mut values = values.clone();
        if lost_first {
            values[0] = Value::Null;
            values[29] = Value::Null;
        }
        assert_opacities_bake_as_live(&source_linear(&json!(times), &json!(values)));
    }
}

fn assert_opacities_bake_as_live(project: &Project) {
    let clips = ["fwd", "fast", "slow", "rev", "rep", "pp", "frz", "ta"];
    let targets = clips
        .iter()
        .map(|clip| json!({ "clip": clip, "property": "visual.opacity" }))
        .collect::<Vec<_>>();
    let (edited, _) = apply(project, &bake_request(&json!(targets))).expect("bake");
    let opacities = |project: &Project, tick: i64| {
        let index = ActiveIndex::build(project).expect("index");
        let frame = evaluate(project, &index, MediaTime(tick)).expect("frame");
        clips.map(|id| {
            frame
                .visual
                .iter()
                .find(|clip| clip.clip_id.as_str() == id)
                .map(|clip| clip.visual.expect("visual").opacity)
        })
    };
    let last = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .map(|clip| clip.timeline_range.end().ticks())
        .max()
        .expect("clips");
    for tick in (0..last).step_by(97).chain([last - 1]) {
        let (live, baked) = (opacities(project, tick), opacities(&edited, tick));
        for ((id, live), baked) in clips.iter().zip(live).zip(baked) {
            assert!(
                live.zip(baked)
                    .is_none_or(|(live, baked)| (live - baked).abs() < 1e-5),
                "{id} at {tick}: live {live:?}, baked {baked:?}"
            );
        }
    }
}

fn half_speed_look(points: &Value, levels: &Value) -> Project {
    let second = 30 * FRAME;
    let times = (0..11).map(|at| at * second / 2).collect::<Vec<_>>();
    let through = json!({ "node": "clip" });
    load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [
            { "id": "pts", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
              "interpolation": "linear", "channels": ["a", "b", "c"], "times": times, "values": points },
            { "id": "level", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
              "interpolation": "linear", "channels": ["x"], "times": times, "values": levels } ],
        "compositions": [{ "id": "look", "output": "mask", "nodes": [
            { "id": "clip", "op": { "type": "clip" } },
            { "id": "fx", "op": { "type": "effect", "input": "clip", "effect": {
                "id": "alpha2.effect.color-controls", "version": 1, "params": {
                    "exposure": { "mode": "data", "data": "level", "channel": "x", "via": through } } } } },
            { "id": "move", "op": { "type": "transform", "input": "fx", "transform": {
                "position": { "mode": "data", "data": "pts", "channel": "a", "space": "picture", "via": through },
                "rotation_degrees": { "mode": "data", "data": "level", "channel": "x", "via": through } } } },
            { "id": "mask", "op": { "type": "shape_mask", "input": "move", "masks": [{
                "shape": { "type": "path", "path": { "mode": "data", "data": "pts",
                    "channels": ["a", "b", "c"], "space": "picture", "via": through } } }] } }
        ] }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [{
            "id": "c0", "source_id": "v",
            "timeline_range": { "start": 0, "end": 10 * second },
            "source_range": { "start": 0, "end": 5 * second },
            "time_map": { "type": "curve", "keyframes": [
                { "time": 0, "source_time": 0, "interpolation": { "type": "linear" } },
                { "time": 10 * second, "source_time": 5 * second, "interpolation": { "type": "linear" } } ] },
            "composition": { "id": "look" } }] }] }
    }))
}

fn look_values(project: &Project, live: &Project, tick: i64) -> Vec<f64> {
    let index = ActiveIndex::build(live).expect("index");
    let frame = evaluate(live, &index, MediaTime(tick)).expect("frame");
    let shown = frame.visual[0].composition.expect("a composition");
    let (context, time) = (shown.step_data(shown.plan().steps.len() - 1), shown.time());
    let [_, fx, moved, mask] = &project.compositions[0].nodes[..] else {
        panic!("four nodes");
    };
    let (
        alpha2_model::NodeOp::Effect { effect, .. },
        alpha2_model::NodeOp::Transform { transform, .. },
        alpha2_model::NodeOp::ShapeMask { masks, .. },
    ) = (&fx.op, &moved.op, &mask.op)
    else {
        panic!("an effect, a transform and a mask");
    };
    let alpha2_model::EffectValue::Float(exposure) =
        crate::sample_effect_param(&effect.params["exposure"], time, &context).value
    else {
        panic!("a number");
    };
    let position = crate::sample_point(&transform.position, time, 16.0 / 9.0, &context);
    let alpha2_geometry::EvaluatedGeometry::Path(path) =
        crate::evaluate_geometry(&masks[0].shape, time, 16.0 / 9.0, &context)
    else {
        panic!("a path");
    };
    [
        exposure,
        crate::sample_scalar(&transform.rotation_degrees, time, &context),
        position.x,
        position.y,
    ]
    .map(f64::from)
    .into_iter()
    .chain(
        path.subpaths[0]
            .vertices
            .iter()
            .flat_map(|vertex| [vertex.point.x, vertex.point.y]),
    )
    .collect()
}

#[test]
fn baking_lost_samples_holds_numbers_points_and_each_vertex_of_a_path_as_live() {
    let known = |lost: std::ops::Range<usize>, at: usize| {
        (!lost.contains(&at)).then_some(if at < 7 { 0.25 } else { 0.75 })
    };
    let points = (0..11)
        .flat_map(|at| [known(3..7, at), known(5..9, at), known(0..0, at)])
        .flat_map(|x| [x, x.map(|x| x / 2.0)])
        .collect::<Vec<Option<f64>>>();
    let levels = (0..11).map(|at| known(3..7, at)).collect::<Vec<_>>();
    let project = half_speed_look(&json!(points), &json!(levels));
    let (baked, _) = apply(
        &project,
        &bake_request(&json!([
            { "composition": "look", "node": "fx", "property": "effect.params.exposure" },
            { "composition": "look", "node": "move", "property": "transform.position" },
            { "composition": "look", "node": "move", "property": "transform.rotation_degrees" },
            { "composition": "look", "node": "mask", "property": "masks[0].shape.path" }
        ])),
    )
    .expect("bakes");
    for frame in 0..300 {
        let live = look_values(&project, &project, frame * FRAME);
        let held = look_values(&baked, &project, frame * FRAME);
        assert_eq!(live.len(), held.len());
        for (at, (live, held)) in live.iter().zip(&held).enumerate() {
            assert!(
                (live - held).abs() < 1e-4,
                "value {at} of frame {frame}: live {live}, baked {held}"
            );
        }
    }
}

#[test]
fn baking_lost_samples_writes_a_key_that_holds_where_they_are_lost_and_no_other() {
    let keys = |values: &[Option<f64>]| {
        let mut document = corpus();
        document["data"].as_array_mut().expect("data").push(json!({
            "id": "turn", "anchor": { "type": "timeline" }, "kind": "scalars", "interpolation": "linear",
            "channels": ["x"], "times": [0, 4 * FRAME, 8 * FRAME, 12 * FRAME], "values": values }));
        document["timeline"]["tracks"][6]["clips"][0]["visual"] = json!({
            "rotation_degrees": { "mode": "data", "data": "turn", "channel": "x" } });
        let project = load(&document);
        let targets = json!([{ "clip": "ta", "property": "visual.rotation_degrees" }]);
        let (baked, _) = apply(&project, &bake_request(&targets)).expect("bakes");
        let alpha2_model::Animated::Keyframes { keyframes, .. } =
            &baked.timeline.tracks[6].clips[0].visual.rotation_degrees
        else {
            panic!("keyframes");
        };
        keyframes
            .iter()
            .map(|key| {
                let holds = key.interpolation == alpha2_model::Interpolation::Hold;
                (key.time.ticks() / FRAME, key.value, holds)
            })
            .collect::<Vec<_>>()
    };
    let moving = |frame: i64, value: f32| (frame, value, false);
    let holding = |frame: i64, value: f32| (frame, value, true);
    assert_eq!(
        keys(&[Some(1.0), Some(2.0), Some(3.0), Some(4.0)]),
        [
            moving(0, 1.0),
            moving(4, 2.0),
            moving(8, 3.0),
            moving(12, 4.0)
        ]
    );
    assert_eq!(
        keys(&[Some(1.0), Some(2.0), None, Some(4.0)]),
        [
            moving(0, 1.0),
            holding(4, 2.0),
            holding(8, 2.0),
            moving(12, 4.0)
        ]
    );
}

#[test]
fn baking_linear_data_read_through_a_time_curve_keys_each_frame_of_a_bend() {
    let project = rising();
    let clips = ["crv", "crv2"];
    let targets = clips
        .iter()
        .map(|clip| json!({ "clip": clip, "property": "visual.opacity" }))
        .collect::<Vec<_>>();
    let (edited, _) = apply(&project, &bake_request(&json!(targets))).expect("bake");
    let opacity = |project: &Project, tick: i64| {
        let index = ActiveIndex::build(project).expect("index");
        let frame = evaluate(project, &index, MediaTime(tick)).expect("frame");
        frame
            .visual
            .iter()
            .find(|clip| clips.contains(&clip.clip_id.as_str()))
            .map(|clip| clip.visual.expect("visual").opacity)
            .expect("a curve clip")
    };
    let bends = |tick: i64| {
        project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.timeline_range.contains(MediaTime(tick)))
            .filter_map(|clip| crate::TimeCurve::of(&clip.time_map))
            .any(|curve| curve.motion_at(tick) == crate::time_curve::Motion::Bend)
    };
    let mut bent = 0;
    for tick in (0..90 * FRAME)
        .step_by(97)
        .chain((0..90).map(|frame| frame * FRAME))
    {
        let (live, baked) = (opacity(&project, tick), opacity(&edited, tick));
        let exact = tick % FRAME == 0 || !bends(tick);
        bent += usize::from(!exact);
        let allowed = if exact { 1e-5 } else { 4e-3 };
        assert!(
            (live - baked).abs() < allowed,
            "at {tick}: live {live}, baked {baked}"
        );
    }
    assert!(bent > 100, "{bent}");
}

fn turned_through(
    reader: &str,
    node_map: Option<&str>,
    clip_maps: &[&str],
    interpolation: &str,
) -> Project {
    let times = (0..150).map(|index| index * 4_000).collect::<Vec<_>>();
    let values = (0..150)
        .map(|index| f64::from((index * 7) % 23) * 1.5)
        .collect::<Vec<_>>();
    let mut pic = json!({ "type": "media", "source_id": "v" });
    if let Some(map) = node_map {
        pic["time_map"] = serde_json::from_str(map).expect("map");
    }
    let clips = clip_maps
        .iter()
        .enumerate()
        .map(|(index, map)| {
            let start = i64::try_from(index).expect("index") * 120_000;
            json!({ "id": format!("c{index}"), "source_id": "v",
                    "timeline_range": { "start": start, "end": start + 120_000 },
                    "source_range": { "start": 120_000, "end": 240_000 },
                    "time_map": serde_json::from_str::<Value>(map).expect("map"),
                    "composition": { "id": "look" } })
        })
        .collect::<Vec<_>>();
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [{ "id": "drive", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
                   "interpolation": interpolation, "channels": ["x"], "times": times, "values": values }],
        "compositions": [{ "id": "look", "output": "move", "nodes": [
            { "id": "clip", "op": { "type": "clip" } },
            { "id": "pic", "op": pic },
            { "id": "move", "op": { "type": "transform", "input": "clip", "transform": {
                "rotation_degrees": { "mode": "data", "data": "drive", "channel": "x",
                                      "via": { "node": reader } } } } }
        ] }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips }] }
    });
    load(&document)
}

fn baked_turn(project: &Project) -> Result<Project, EditError> {
    let request = bake_request(
        &json!([{ "composition": "look", "node": "move", "property": "transform.rotation_degrees" }]),
    );
    apply(project, &request).map(|(edited, _)| edited.into_project())
}

fn turn(project: &Project) -> &alpha2_model::Animated<f32> {
    let alpha2_model::NodeOp::Transform { transform, .. } = &project.compositions[0].nodes[2].op
    else {
        panic!("transform node");
    };
    &transform.rotation_degrees
}

fn close(live: f32, baked: f32, interpolation: &str) -> bool {
    if interpolation == "hold" {
        live.to_bits() == baked.to_bits()
    } else {
        (live - baked).abs() <= 0.03
    }
}

#[test]
fn baking_a_value_read_through_a_mapped_node_keys_what_the_node_reads() {
    let key = |time: i64, source_time: i64, kind: &str| {
        format!(
            r#"{{ "time": {time}, "source_time": {source_time}, "interpolation": {{ "type": "{kind}" }} }}"#
        )
    };
    let maps = [
        format!(
            r#"{{ "keyframes": [{}, {}] }}"#,
            key(0, 20_000, "linear"),
            key(120_000, 260_000, "linear")
        ),
        format!(
            r#"{{ "keyframes": [{}, {}], "after": "ping_pong" }}"#,
            key(0, 0, "linear"),
            key(60_000, 90_000, "linear")
        ),
        format!(
            r#"{{ "keyframes": [{}, {}, {}] }}"#,
            key(0, 100_000, "linear"),
            key(50_000, 30_000, "hold"),
            key(90_000, 300_000, "linear")
        ),
        format!(
            r#"{{ "keyframes": [{{ "time": 0, "source_time": 10000, "interpolation":
                 {{ "type": "cubic_bezier", "x1": 0.42, "y1": 0, "x2": 0.58, "y2": 1 }} }}, {}],
                 "after": "linear" }}"#,
            key(100_000, 200_000, "linear")
        ),
    ];
    for interpolation in ["hold", "linear"] {
        for map in &maps {
            let project = turned_through(
                "pic",
                Some(map),
                &[r#"{ "type": "forward" }"#],
                interpolation,
            );
            let baked = baked_turn(&project).expect("bakes");
            let index = crate::DataIndex::new(&project);
            let live = SampleContext::composition(&project, &index, &project.compositions[0]);
            let alpha2_model::Animated::Data(binding) = turn(&project) else {
                panic!("bound");
            };
            let step = if interpolation == "hold" {
                1_000
            } else {
                FRAME
            };
            for time in (0..120_000)
                .step_by(usize::try_from(step).expect("step"))
                .map(MediaTime)
            {
                let read = crate::bound_scalar(binding, time, &live).expect("a value");
                let keyed = crate::sample_scalar(turn(&baked), time, &live);
                assert!(
                    close(read, keyed, interpolation),
                    "{interpolation} {map} at {time:?}: {read} != {keyed}"
                );
            }
        }
    }
}

fn first_difference(
    project: &Project,
    baked: &Project,
    interpolation: &str,
) -> Option<(i64, f32, f32)> {
    let index = crate::DataIndex::new(project);
    let live = SampleContext::composition(project, &index, &project.compositions[0]);
    let alpha2_model::Animated::Data(binding) = turn(project) else {
        panic!("bound");
    };
    let step = if interpolation == "hold" { 1_000 } else { 500 };
    (0..120_000).step_by(step).find_map(|tick| {
        let time = MediaTime(tick);
        let read = crate::bound_scalar(binding, time, &live).expect("a value");
        let keyed = crate::sample_scalar(turn(baked), time, &live);
        (!close(read, keyed, interpolation)).then_some((tick, read, keyed))
    })
}

#[test]
fn baking_a_value_read_through_a_node_started_between_samples_keeps_its_first_value() {
    for interpolation in ["hold", "linear"] {
        for start in [0, 8_000, 10_000] {
            let project = turned_through("pic", None, &[r#"{ "type": "forward" }"#], interpolation);
            let mut document = serde_json::to_value(&project).expect("json");
            document["compositions"][0]["nodes"][1]["op"]["start"] = json!(start);
            let project = load(&document);
            let baked = baked_turn(&project).expect("bakes");
            assert_eq!(
                first_difference(&project, &baked, interpolation),
                None,
                "{interpolation} from {start}: (time, live, baked)"
            );
        }
    }
}

#[test]
fn baking_a_value_read_through_the_clip_node_keys_what_its_one_clip_reads() {
    let curve = r#"{ "type": "curve", "keyframes": [
        { "time": 0, "source_time": 120000, "interpolation": { "type": "linear" } },
        { "time": 60000, "source_time": 230000, "interpolation": { "type": "linear" } },
        { "time": 120000, "source_time": 150000, "interpolation": { "type": "linear" } } ] }"#;
    for interpolation in ["hold", "linear"] {
        for map in [
            r#"{ "type": "forward" }"#,
            r#"{ "type": "reverse" }"#,
            curve,
        ] {
            let project = turned_through("clip", None, &[map], interpolation);
            let baked = baked_turn(&project).expect("bakes");
            let ix = ActiveIndex::build(&project).expect("indexes");
            let alpha2_model::Animated::Data(binding) = turn(&project) else {
                panic!("bound");
            };
            let index = crate::DataIndex::new(&project);
            let plain = SampleContext::composition(&project, &index, &baked.compositions[0]);
            let step = if interpolation == "hold" {
                1_000
            } else {
                FRAME
            };
            for time in (0..120_000)
                .step_by(usize::try_from(step).expect("step"))
                .map(MediaTime)
            {
                let frame = evaluate(&project, &ix, time).expect("evaluates");
                let composition = frame.visual[0].composition.expect("a composition");
                let last = composition.plan().steps.len() - 1;
                let read =
                    crate::bound_scalar(binding, composition.time(), &composition.step_data(last))
                        .expect("a value");
                let keyed = crate::sample_scalar(turn(&baked), composition.time(), &plain);
                assert!(
                    close(read, keyed, interpolation),
                    "{interpolation} {map} at {time:?}: {read} != {keyed}"
                );
            }
        }
    }
    let shown_twice = turned_through("clip", None, &[r#"{ "type": "forward" }"#; 2], "hold");
    assert!(matches!(
        baked_turn(&shown_twice),
        Err(EditError::NoSingleReader(_))
    ));
}

#[test]
fn baking_a_value_read_through_a_mapped_node_of_a_grouped_composition_keys_what_is_shown() {
    let map = r#"{ "keyframes": [
        { "time": 0, "source_time": 0, "interpolation": { "type": "linear" } },
        { "time": 60000, "source_time": 90000, "interpolation": { "type": "linear" } }],
        "after": "ping_pong" }"#;
    for interpolation in ["hold", "linear"] {
        let direct = turned_through(
            "pic",
            Some(map),
            &[r#"{ "type": "forward" }"#],
            interpolation,
        );
        let mut document = serde_json::to_value(&direct).expect("json");
        document["compositions"]
            .as_array_mut()
            .expect("compositions")
            .push(json!({ "id": "outer", "output": "g", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "g", "op": { "type": "group", "composition": "look" } }] }));
        document["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({ "id": "outer" });
        let grouped = load(&document);
        for (name, project) in [("direct", direct), ("grouped", grouped)] {
            let Ok(baked) = baked_turn(&project) else {
                continue;
            };
            let index = crate::DataIndex::new(&project);
            let live = SampleContext::composition(&project, &index, &project.compositions[0]);
            let alpha2_model::Animated::Data(binding) = turn(&project) else {
                panic!("bound");
            };
            for time in (0..120_000).step_by(1_000).map(MediaTime) {
                let read = crate::bound_scalar(binding, time, &live).expect("a value");
                let keyed = crate::sample_scalar(turn(&baked), time, &live);
                assert!(
                    close(read, keyed, interpolation),
                    "{name} {interpolation} at {time:?}: live {read}, baked {keyed}"
                );
            }
        }
    }
}

fn shown_turns(project: &Project) -> Vec<(i64, String, f32)> {
    let index = ActiveIndex::build(project).expect("index");
    let mut turns = Vec::new();
    for tick in (0..120_000).step_by(usize::try_from(FRAME).expect("a frame")) {
        let frame = evaluate(project, &index, MediaTime(tick)).expect("frame");
        let compositions = frame
            .visual
            .iter()
            .flat_map(|clip| [clip.composition, clip.source_composition])
            .flatten();
        for composition in compositions {
            for (step, drawn) in composition.plan().steps.iter().enumerate() {
                let crate::StepOp::Transform { transform, .. } = &drawn.op else {
                    continue;
                };
                let at = composition.plan().step_time(step, composition.time());
                let turn = crate::sample_scalar(
                    &transform.rotation_degrees,
                    at,
                    &composition.step_data(step),
                );
                turns.push((tick, drawn.node.to_string(), turn));
            }
        }
    }
    turns
}

fn look_reading(reader: &str, map: Option<&str>, interpolation: &str) -> Value {
    let project = turned_through(reader, map, &[r#"{ "type": "forward" }"#], interpolation);
    let mut document = serde_json::to_value(&project).expect("json");
    if reader == "pic" {
        let nodes = document["compositions"][0]["nodes"]
            .as_array_mut()
            .expect("nodes");
        nodes.remove(0);
        nodes[1]["op"]["input"] = json!("pic");
    }
    document
}

fn time_offset(input: &str, offset: i64) -> Value {
    json!({ "id": "later", "op": { "type": "time_offset", "input": input, "offset": offset } })
}

fn push(list: &mut Value, item: Value) {
    list.as_array_mut().expect("a list").push(item);
}

fn show_through(document: &mut Value, output: &str, nodes: &Value) {
    push(
        &mut document["compositions"],
        json!({ "id": "outer", "output": output, "nodes": nodes }),
    );
    document["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({ "id": "outer" });
}

fn show_as_a_source(document: &mut Value) {
    push(
        &mut document["sources"],
        json!({ "id": "made", "kind": "composition", "composition": "look" }),
    );
}

fn in_a_clip_with_offset_and_scale(document: &mut Value) {
    document["timeline"]["tracks"][0]["clips"][0]["composition"] =
        json!({ "id": "look", "offset": -20_000, "scale": { "num": 3, "den": 2 } });
}

fn in_a_slower_clip(document: &mut Value) {
    document["timeline"]["tracks"][0]["clips"][0]["composition"] =
        json!({ "id": "look", "offset": 5, "scale": { "num": 1, "den": 7 } });
}

fn in_a_faster_reversed_clip(document: &mut Value) {
    let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
    clip["composition"] = json!({ "id": "look", "scale": { "num": 4, "den": 3 } });
    clip["time_map"] = json!({ "type": "reverse" });
}

fn in_a_group_read_earlier(document: &mut Value) {
    show_through(
        document,
        "later",
        &json!([
            { "id": "g", "op": { "type": "group", "composition": "look" } },
            time_offset("g", -30_000)
        ]),
    );
}

fn in_a_clip_of_a_composition_source(document: &mut Value) {
    show_as_a_source(document);
    let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
    clip["source_id"] = json!("made");
    clip["composition"] = Value::Null;
    clip["time_map"] = json!({ "type": "reverse" });
}

fn in_a_media_node_of_a_composition_source(document: &mut Value) {
    show_as_a_source(document);
    show_through(
        document,
        "made",
        &json!([{ "id": "made", "op": { "type": "media", "source_id": "made", "time_map": {
            "keyframes": [
                { "time": 0, "source_time": 200_000, "interpolation": { "type": "linear" } },
                { "time": 40_000, "source_time": 100_000, "interpolation": { "type": "linear" } }],
            "after": "linear" } } }]),
    );
}

fn read_later_by_its_own_node(document: &mut Value) {
    push(
        &mut document["compositions"][0]["nodes"],
        time_offset("move", 90_000),
    );
    document["compositions"][0]["output"] = json!("later");
}

fn read_earlier_by_its_own_node(document: &mut Value) {
    push(
        &mut document["compositions"][0]["nodes"],
        time_offset("move", -50_000),
    );
    document["compositions"][0]["output"] = json!("later");
}

type Showing = (&'static str, fn(&mut Value));

fn differing_turns(document: &Value, interpolation: &str) -> Option<String> {
    let project = load(document);
    let baked = match baked_turn(&project) {
        Ok(baked) => baked,
        Err(error) => return Some(format!("refused: {error:?}")),
    };
    let (live, keyed) = (shown_turns(&project), shown_turns(&baked));
    assert!(!live.is_empty() && live.len() == keyed.len());
    let wrong = live
        .iter()
        .zip(&keyed)
        .filter(|((_, _, live), (_, _, keyed))| !close(*live, *keyed, interpolation))
        .collect::<Vec<_>>();
    let first = wrong.first()?;
    Some(format!(
        "{} of {}, first {first:?}",
        wrong.len(),
        live.len()
    ))
}

#[test]
fn baking_keys_every_time_the_composition_is_shown_at() {
    const MAP: &str = r#"{ "keyframes": [
        { "time": 0, "source_time": 30000, "interpolation": { "type": "linear" } },
        { "time": 60000, "source_time": 90000, "interpolation": { "type": "linear" } }],
        "before": "ping_pong", "after": "ping_pong" }"#;
    const FALLING: &str = r#"{ "keyframes": [
        { "time": 0, "source_time": 30000, "interpolation": { "type": "linear" } },
        { "time": 60000, "source_time": 90000, "interpolation": { "type": "linear" } }],
        "before": "linear", "after": "linear" }"#;
    let showings: [Showing; 6] = [
        (
            "a clip with offset and scale",
            in_a_clip_with_offset_and_scale,
        ),
        ("a group read earlier", in_a_group_read_earlier),
        (
            "a clip of a composition source",
            in_a_clip_of_a_composition_source,
        ),
        (
            "a media node of a composition source",
            in_a_media_node_of_a_composition_source,
        ),
        ("a later time offset", read_later_by_its_own_node),
        ("an earlier time offset", read_earlier_by_its_own_node),
    ];
    let mut wrong = Vec::new();
    for interpolation in ["hold", "linear"] {
        for (name, show) in showings {
            for map in [None, Some(MAP), Some(FALLING)] {
                let mut document = look_reading("pic", map, interpolation);
                show(&mut document);
                if let Some(differing) = differing_turns(&document, interpolation) {
                    wrong.push(format!("{interpolation}, {name}, {map:?}: {differing}"));
                }
            }
        }
        for (name, show) in [
            ("a clip with offset and scale", showings[0].1),
            ("a slower clip", in_a_slower_clip),
            ("a faster reversed clip", in_a_faster_reversed_clip),
            ("a later time offset", read_later_by_its_own_node),
            ("an earlier time offset", read_earlier_by_its_own_node),
        ] {
            let mut document = look_reading("clip", None, interpolation);
            show(&mut document);
            if let Some(differing) = differing_turns(&document, interpolation) {
                wrong.push(format!("{interpolation}, {name}, clip node: {differing}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn baking_a_composition_nobody_shows_keys_its_map() {
    let map = r#"{ "keyframes": [
        { "time": 10000, "source_time": 0, "interpolation": { "type": "linear" } },
        { "time": 60000, "source_time": 90000, "interpolation": { "type": "linear" } }] }"#;
    let mut document = look_reading("pic", Some(map), "hold");
    document["timeline"]["tracks"][0]["clips"] = json!([]);
    let project = load(&document);
    let baked = baked_turn(&project).expect("bakes");
    let alpha2_model::NodeOp::Transform { transform, .. } = &baked.compositions[0].nodes[1].op
    else {
        panic!("transform node");
    };
    let alpha2_model::Animated::Keyframes { keyframes, .. } = &transform.rotation_degrees else {
        panic!("keyed");
    };
    let ends = (keyframes[0].time, keyframes[keyframes.len() - 1].time);
    assert_eq!(ends, (MediaTime(0), MediaTime(60_000)));
}

#[test]
fn baking_a_point_through_a_scaled_clip_node_deduplicates_colliding_ticks() {
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [{
            "id": "pts", "anchor": { "type": "source", "source_id": "v" },
            "kind": "points", "interpolation": "linear", "channels": ["a", "b", "c"],
            "times": [0, 10_000, 10_001],
            "values": [0.1, 0.2, 0.4, 0.2, 0.2, 0.5,
                       0.3, 0.4, 0.6, 0.4, 0.4, 0.7,
                       0.5, 0.6, 0.8, 0.6, 0.6, 0.9]
        }],
        "compositions": [{ "id": "look", "output": "mask", "nodes": [
            { "id": "clip", "op": { "type": "clip" } },
            { "id": "move", "op": { "type": "transform", "input": "clip", "transform": {
                "position": { "mode": "data", "data": "pts", "channel": "a", "space": "picture", "via": { "node": "clip" } }
            } } },
            { "id": "mask", "op": { "type": "shape_mask", "input": "move", "masks": [{
                "shape": { "type": "path", "path": {
                    "mode": "data", "data": "pts", "channels": ["a", "b", "c"],
                    "space": "picture", "via": { "node": "clip" }
                } }
            }] } }
        ] }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [{
            "id": "c0", "source_id": "v",
            "timeline_range": { "start": 0, "end": 40_000 },
            "source_range": { "start": 0, "end": 40_000 },
            "composition": { "id": "look", "scale": { "num": 1, "den": 3 } }
        }] }] }
    });
    let project = load(&document);
    let request = bake_request(&json!([
        { "composition": "look", "node": "move", "property": "transform.position" },
        { "composition": "look", "node": "mask", "property": "masks[0].shape.path" }
    ]));
    let (baked, _) = apply(&project, &request).expect("bakes cleanly");
    let alpha2_model::NodeOp::Transform { transform, .. } = &baked.compositions[0].nodes[1].op
    else {
        panic!("transform node");
    };
    assert!(matches!(
        transform.position,
        alpha2_model::AnimatedPoint::Keyframes { .. }
    ));
}

#[test]
fn baking_a_time_map_with_a_distant_key_refuses_or_finishes_within_limits() {
    let far = 1_i64 << 50;
    let bent_map = format!(
        r#"{{ "keyframes": [
            {{ "time": 0, "source_time": 0, "interpolation":
                {{ "type": "cubic_bezier", "x1": 0.42, "y1": 0, "x2": 0.58, "y2": 1 }} }},
            {{ "time": {far}, "source_time": 120000, "interpolation": {{ "type": "linear" }} }}
        ] }}"#
    );
    let bent = turned_through(
        "pic",
        Some(&bent_map),
        &[r#"{ "type": "forward" }"#],
        "linear",
    );
    let error = baked_turn(&bent).expect_err("too many keyframes");
    assert_eq!(error.kind(), "result_too_large");
    assert!(matches!(
        error,
        EditError::TooManyKeyframes { maximum, .. } if maximum == alpha2_model::MAX_KEYFRAMES
    ));

    let linear_map = format!(
        r#"{{ "keyframes": [
            {{ "time": 0, "source_time": 0, "interpolation": {{ "type": "linear" }} }},
            {{ "time": {far}, "source_time": 120000, "interpolation": {{ "type": "linear" }} }}
        ] }}"#
    );
    let straight = turned_through(
        "pic",
        Some(&linear_map),
        &[r#"{ "type": "forward" }"#],
        "linear",
    );
    let baked = baked_turn(&straight).expect("linear distant key bakes without scanning frames");
    assert!(matches!(
        turn(&baked),
        alpha2_model::Animated::Keyframes { .. }
    ));
}

fn long_binding(fps: i64, length: i64, data: &Value, fwd_map: &Value, binding: &Value) -> Value {
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": fps, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "w", "kind": "video", "locator": "w.mp4" }
        ],
        "timeline": { "tracks": [
            { "id": "t-fwd", "name": "F", "kind": "video", "clips": [{ "id": "fwd", "source_id": "v",
                "timeline_range": { "start": 0, "end": length },
                "source_range": { "start": 0, "end": 120_000 }, "time_map": fwd_map }] },
            { "id": "t-label", "name": "L", "kind": "video", "clips": [{ "id": "label", "source_id": "w",
                "timeline_range": { "start": 0, "end": length },
                "source_range": { "start": 0, "end": length }, "visual": binding }] }
        ] },
        "data": [data]
    })
}

#[test]
fn baking_a_long_canvas_space_point_is_refused_as_too_many_keyframes() {
    let hour = 120_000 * 3600;
    let face = json!({ "id": "face", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
        "interpolation": "hold", "channels": ["nose"], "times": [0], "values": [0.25, 0.75] });
    let position = json!({ "position": { "mode": "data", "data": "face", "channel": "nose",
        "via": { "clip": "fwd" }, "space": "canvas" } });
    let document = long_binding(
        60,
        hour,
        &face,
        &json!({ "type": "loop", "mode": "repeat" }),
        &position,
    );
    let request =
        json!({ "op": "bake", "targets": [{ "clip": "label", "property": "visual.position" }] });
    let failure =
        json::apply_json(&document.to_string(), &request.to_string()).expect_err("refused");
    assert_eq!(
        (failure.code, failure.refusal),
        ("INVALID_INPUT", "result_too_large"),
        "{}",
        failure.message
    );
}

#[test]
fn baking_data_read_through_a_looping_clip_is_refused_as_too_many_keyframes() {
    let times = (0..2000).map(|step| step * 60).collect::<Vec<i64>>();
    let values = (0..2000)
        .map(|step| f64::from(step % 7) / 7.0)
        .collect::<Vec<f64>>();
    let level = json!({ "id": "level", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
        "interpolation": "hold", "channels": ["x"], "times": times, "values": values });
    let opacity = json!({ "opacity": { "mode": "data", "data": "level", "channel": "x",
        "via": { "clip": "fwd" } } });
    let document = long_binding(
        30,
        120_000 * 100,
        &level,
        &json!({ "type": "loop", "mode": "repeat" }),
        &opacity,
    );
    let request =
        json!({ "op": "bake", "targets": [{ "clip": "label", "property": "visual.opacity" }] });
    let started = std::time::Instant::now();
    let failure =
        json::apply_json(&document.to_string(), &request.to_string()).expect_err("refused");
    eprintln!("refused after {:?}: {}", started.elapsed(), failure.message);
    assert_eq!(
        (failure.code, failure.refusal),
        ("INVALID_INPUT", "result_too_large"),
        "{}",
        failure.message
    );
}

#[test]
fn a_huge_canvas_space_clip_and_a_self_read_looping_clip_validate() {
    let face = json!({ "id": "face", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
        "interpolation": "hold", "channels": ["nose"], "times": [0], "values": [0.25, 0.75] });
    let position = json!({ "position": { "mode": "data", "data": "face", "channel": "nose",
        "via": { "clip": "fwd" }, "space": "canvas" } });
    let huge = long_binding(60, 1 << 50, &face, &json!({ "type": "forward" }), &position);
    let mut huge = huge;
    huge["timeline"]["tracks"][0]["clips"][0]["source_range"]["end"] = json!(1_i64 << 50);
    load(&huge);
    let level = json!({ "id": "level", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
        "interpolation": "hold", "channels": ["x"], "times": [0, 60], "values": [0.0, 1.0] });
    let mut own = long_binding(
        30,
        120_000 * 65_536,
        &level,
        &json!({ "type": "loop", "mode": "repeat" }),
        &json!({}),
    );
    own["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({ "opacity": { "mode": "data",
        "data": "level", "channel": "x", "via": { "clip": "fwd" } } });
    load(&own);
}

fn refusal_of(document: &Value, property: &str) -> (&'static str, &'static str) {
    let request = json!({ "op": "bake", "targets": [{ "clip": "label", "property": property }] });
    let failure =
        json::apply_json(&document.to_string(), &request.to_string()).expect_err("refused");
    eprintln!("{}", failure.message);
    (failure.code, failure.refusal)
}

fn nose_in_canvas_space(fps: i64, length: i64) -> Value {
    let face = json!({ "id": "face", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
        "interpolation": "hold", "channels": ["nose"], "times": [0], "values": [0.25, 0.75] });
    let position = json!({ "position": { "mode": "data", "data": "face", "channel": "nose",
        "via": { "clip": "fwd" }, "space": "canvas" } });
    let mut document = long_binding(fps, length, &face, &json!({ "type": "forward" }), &position);
    document["timeline"]["tracks"][0]["clips"][0]["source_range"]["end"] = json!(length);
    document
}

#[test]
fn baking_a_canvas_space_point_over_a_huge_clip_is_refused_without_walking_its_frames() {
    let document = nose_in_canvas_space(60, 1 << 50);
    let started = std::time::Instant::now();
    assert_eq!(
        refusal_of(&document, "visual.position"),
        ("INVALID_INPUT", "result_too_large")
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn baking_a_ten_minute_canvas_space_point_keys_every_frame() {
    let document = nose_in_canvas_space(30, 120_000 * 600);
    let request =
        json!({ "op": "bake", "targets": [{ "clip": "label", "property": "visual.position" }] });
    let baked = json::apply_json(&document.to_string(), &request.to_string()).expect("baked");
    let project: Value = serde_json::from_str(&baked.project).expect("project");
    let keyframes = project["timeline"]["tracks"][1]["clips"][0]["visual"]["position"]["keyframes"]
        .as_array()
        .map(Vec::len);
    assert_eq!(keyframes, Some(30 * 600));
}

#[test]
fn baking_a_value_a_started_node_reads_past_the_keyframe_limit_is_refused() {
    let samples = alpha2_model::MAX_KEYFRAMES + 1;
    let times = (0..samples).map(|step| step * 10).collect::<Vec<_>>();
    let values = vec![0.5; samples];
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [{ "id": "drive", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
                   "interpolation": "hold", "channels": ["x"], "times": times, "values": values }],
        "compositions": [{ "id": "look", "output": "move", "nodes": [
            { "id": "pic", "op": { "type": "media", "source_id": "v", "start": 0 } },
            { "id": "move", "op": { "type": "transform", "input": "pic", "transform": {
                "rotation_degrees": { "mode": "data", "data": "drive", "channel": "x",
                                      "via": { "node": "pic" } } } } }
        ] }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [
            { "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 120_000 },
              "source_range": { "start": 0, "end": 120_000 }, "composition": { "id": "look" } }
        ] }] }
    });
    let request = bake_request(
        &json!([{ "composition": "look", "node": "move", "property": "transform.rotation_degrees" }]),
    );
    let refused = apply(&load(&document), &request).expect_err("refused");
    assert!(
        matches!(refused, EditError::TooManyKeyframes { .. }),
        "{refused:?}"
    );
}

#[test]
fn baking_linear_data_whose_bound_crossings_pass_the_keyframe_limit_is_refused_by_count() {
    let bake = |samples: usize, high: f64| {
        let times = (0..samples).map(|step| step * 10).collect::<Vec<_>>();
        let values = (0..samples)
            .map(|step| if step % 2 == 0 { 0.5 } else { high })
            .collect::<Vec<_>>();
        let document = json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "data": [{ "id": "drive", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
                       "interpolation": "linear", "channels": ["x"], "times": times, "values": values }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [
                { "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 1_200_000 },
                  "source_range": { "start": 0, "end": 1_200_000 },
                  "visual": { "opacity": { "mode": "data", "data": "drive", "channel": "x",
                                           "via": { "clip": "c" } } } }
            ] }] }
        });
        apply(
            &load(&document),
            &bake_request(&json!([{ "clip": "c", "property": "visual.opacity" }])),
        )
    };
    assert!(bake(60_000, 0.9).is_ok());
    assert!(bake(20_000, 1.5).is_ok());
    let refused = bake(60_000, 1.5).expect_err("refused");
    assert!(
        matches!(refused, EditError::TooManyKeyframes { .. }),
        "{}: {refused}",
        refused.kind()
    );
}

#[test]
fn baking_linear_data_through_a_loop_with_more_line_breaks_than_keyframes_is_refused() {
    let level = json!({ "id": "level", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
        "interpolation": "linear", "channels": ["x"], "times": [0], "values": [0.5] });
    let opacity = json!({ "opacity": { "mode": "data", "data": "level", "channel": "x",
        "via": { "clip": "fwd" } } });
    let looped = long_binding(
        30,
        120_000 * 60_000,
        &level,
        &json!({ "type": "loop", "mode": "repeat" }),
        &opacity,
    );
    assert_eq!(
        refusal_of(&looped, "visual.opacity"),
        ("INVALID_INPUT", "result_too_large")
    );
    let curve = json!({ "type": "curve", "after": "repeat", "keyframes": [
        { "time": 0, "source_time": 0, "interpolation": { "type": "linear" } },
        { "time": 6_000, "source_time": 6_000, "interpolation": { "type": "linear" } },
        { "time": 12_000, "source_time": 0, "interpolation": { "type": "linear" } }
    ] });
    let curved = long_binding(30, 120_000 * 3_600, &level, &curve, &opacity);
    assert_eq!(
        refusal_of(&curved, "visual.opacity"),
        ("INVALID_INPUT", "result_too_large")
    );
}

#[test]
fn baking_every_clip_takes_time_linear_in_the_clips() {
    let every_clip = |count: usize| {
        let clips = (0..count)
            .map(|index| {
                json!({ "id": format!("clip-{index}"), "source_id": "v",
                        "timeline_range": { "start": index * 40_000, "end": (index + 1) * 40_000 },
                        "source_range": { "start": index * 40_000, "end": (index + 1) * 40_000 },
                        "visual": { "opacity": { "mode": "data", "data": "s", "channel": "x" } } })
            })
            .collect::<Vec<_>>();
        let project = load(&json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "data": [{ "id": "s", "anchor": { "type": "timeline" }, "kind": "scalars",
                       "interpolation": "hold", "channels": ["x"],
                       "times": (0..10).map(|step| step * count * 4_000).collect::<Vec<_>>(),
                       "values": vec![0.5; 10] }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips }] }
        }));
        let targets = (0..count)
            .map(|index| json!({ "clip": format!("clip-{index}"), "property": "visual.opacity" }))
            .collect::<Vec<_>>();
        (project, bake_request(&Value::from(targets)))
    };
    alpha2_scaling_support::assert_linear_shared(
        "baking every clip",
        4_000 / alpha2_scaling_support::GROWTH,
        every_clip,
        |(project, request)| apply(project, request).expect("baked"),
    );
}
