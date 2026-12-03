use super::tests::{FRAME, corpus, load, state};
use super::*;
use crate::{ActiveIndex, evaluate};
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

    let project = with_split_center([true, true]);
    let one = json!([{ "composition": "look", "node": "fx", "property": format!("{property}.channels[1]") }]);
    let (mut edited, _) = apply(&project, &bake_request(&one)).expect("bake a channel");
    let baked = channels(&mut edited);
    assert!(baked[0].data().is_some(), "the other channel stays bound");
    assert_eq!(
        keyed(&baked[1]),
        Some(vec![0.5, 1.0, 0.5]),
        "clamped to the parameter's range, 0..=1"
    );

    let whole = json!([{ "composition": "look", "node": "fx", "property": property }]);
    let (mut edited, _) = apply(&project, &bake_request(&whole)).expect("bake every channel");
    let baked = channels(&mut edited);
    assert_eq!(keyed(&baked[0]), keyed(&baked[1]));
    assert_eq!(keyed(&baked[0]), Some(vec![0.5, 1.0, 0.5]));
    for frame in 0..30 {
        assert_eq!(
            state(&project, frame * FRAME),
            state(&edited, frame * FRAME),
            "frame {frame}"
        );
    }

    let half = with_split_center([false, true]);
    let (mut edited, _) = apply(&half, &bake_request(&whole)).expect("bake the bound channel");
    let baked = channels(&mut edited);
    assert_eq!(baked[0], alpha2_model::Animated::Constant { value: 0.25 });
    assert!(keyed(&baked[1]).is_some());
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

fn source_linear() -> Project {
    let mut document = corpus();
    let second = 30 * FRAME;
    document["data"].as_array_mut().expect("data").push(json!({
        "id": "fade", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
        "interpolation": "linear", "channels": ["x"],
        "times": [0, second, 2 * second, 3 * second], "values": [0.0, 0.2, 0.6, 1.0] }));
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
    let project = source_linear();
    let clips = ["fwd", "fast", "slow", "rev", "rep", "pp", "frz", "ta"];
    let targets = clips
        .iter()
        .map(|clip| json!({ "clip": clip, "property": "visual.opacity" }))
        .collect::<Vec<_>>();
    let (edited, _) = apply(&project, &bake_request(&json!(targets))).expect("bake");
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
        let (live, baked) = (opacities(&project, tick), opacities(&edited, tick));
        for ((id, live), baked) in clips.iter().zip(live).zip(baked) {
            assert!(
                live.zip(baked)
                    .is_none_or(|(live, baked)| (live - baked).abs() < 1e-5),
                "{id} at {tick}: live {live:?}, baked {baked:?}"
            );
        }
    }
}

#[test]
fn baking_linear_data_read_through_a_time_curve_keys_each_frame_of_a_bend() {
    let project = source_linear();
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
