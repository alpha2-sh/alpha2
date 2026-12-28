use super::tests::{FRAME, load};
use super::*;
use crate::{ActiveEffect, ActiveIndex, StepOp, evaluate};
use alpha2_model::{Animated, Domain, EffectValue, Project};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

const LAST_FRAME: i64 = 89;

fn bound_everywhere(interpolation: &str) -> Value {
    let table: Value = serde_json::from_slice(include_bytes!(
        "../../../../tests/cases/surface-conformance.json"
    ))
    .expect("json");
    let mut document = table["projects"]["driven"].clone();
    for set in document["data"].as_array_mut().expect("data") {
        set["interpolation"] = json!(interpolation);
    }
    document
}

fn every_target() -> Vec<Value> {
    let transition = json!({ "track": "pictures", "from": "a", "to": "b" });
    vec![
        json!({ "clip": "a", "property": "visual.position.distance" }),
        json!({ "clip": "s", "property": "audio.effects[0].bands[0].gain_db" }),
        json!({ "clip": "s", "property": "audio.effects[1].left[0]" }),
        json!({ "clip": "s", "property": "audio.effects[1].right[1]" }),
        json!({ "track": "sounds", "property": "audio.sends[0].gain" }),
        json!({ "track": "sounds", "property": "audio.effects[0].mix" }),
        json!({ "transition": transition, "property": "effect.params.direction" }),
        json!({ "master": true, "property": "audio.gain" }),
        json!({ "master": true, "property": "audio.effects[0].depth_db" }),
        json!({ "bus": "room", "property": "gain" }),
        json!({ "bus": "room", "property": "pan" }),
        json!({ "bus": "room", "property": "sends[0].gain" }),
        json!({ "bus": "room", "property": "effects[0].mix" }),
        json!({ "composition": "look", "node": "group", "property": "controls.radius" }),
    ]
}

fn bake(project: &Project, targets: &[Value]) -> Result<Project, EditError> {
    let request = serde_json::from_value(json!({ "op": "bake", "targets": targets }));
    apply(project, &request.expect("request")).map(|(edited, _)| edited.into_project())
}

type Shown = Vec<(String, f32)>;

fn sound_values(project: &Project) -> Vec<(String, Domain, Animated<f32>)> {
    let mut values = Vec::new();
    for clip in project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
    {
        for effect in &clip.audio.effects {
            effect.for_each_param(&mut |param| {
                let name = format!("{} {}", clip.id, param.path());
                values.push((name, param.domain, param.value.clone()));
            });
        }
    }
    project
        .clone()
        .for_each_bus_value_mut(&mut |owner, place, domain, value| {
            values.push((format!("{owner:?} {place}"), domain, value.clone()));
        });
    values
}

fn numbers(effect: &ActiveEffect<'_>) -> Shown {
    let mut shown = Vec::new();
    for (name, sampled) in effect.params() {
        let domain = alpha2_model::builtin_effect(effect.id())
            .and_then(|spec| spec.param(name))
            .expect("a built-in parameter")
            .domain();
        let values = match sampled.value {
            EffectValue::Float(value) => vec![value],
            EffectValue::Vec2(value) => value.to_vec(),
            other => panic!("{other:?}"),
        };
        shown.extend(
            values
                .into_iter()
                .map(|value| (format!("{} {name}", effect.id()), domain.clamp(value))),
        );
    }
    shown
}

fn shown_at(project: &Project, frame_time: i64) -> Shown {
    let index = ActiveIndex::build(project).expect("index");
    let context = index.sample_context(project);
    let time = MediaTime(frame_time);
    let mut shown = Vec::new();
    for (name, domain, value) in sound_values(project) {
        let sampled = crate::sample_scalar(&value, time, &context);
        shown.push((name, domain.clamp(sampled)));
    }
    let frame = evaluate(project, &index, time).expect("frame");
    for clip in &frame.visual {
        let position = clip.visual.expect("visual").position;
        shown.push((format!("{} x", clip.clip_id), position.x));
        shown.push((format!("{} y", clip.clip_id), position.y));
        if let Some(motion) = clip.motion {
            let shutter = frame.shutter.expect("a shutter");
            let mut samples = Vec::new();
            crate::sample_shutter(
                motion,
                &shutter,
                time,
                8,
                16.0 / 9.0,
                &clip.data,
                &mut samples,
            );
            let blurred =
                |sample: &crate::EvaluatedVisual| ("blurred x".to_owned(), sample.position.x);
            shown.extend(samples.iter().map(blurred));
        }
        let Some(composition) = clip.composition else {
            continue;
        };
        for (step, drawn) in composition.plan().steps.iter().enumerate() {
            if let StepOp::Effect { effect, .. } = &drawn.op {
                let at = composition.plan().step_time(step, composition.time());
                shown.extend(numbers(&ActiveEffect::new(
                    effect,
                    at,
                    composition.step_data(step),
                )));
            }
        }
    }
    for transition in &project.timeline.tracks[0].transitions {
        if transition.timeline_range.contains(time) {
            let effect = ActiveEffect::new(&transition.effect, time, context);
            shown.extend(numbers(&effect));
        }
    }
    shown
}

fn assert_shows_the_same(live: &Project, baked: &Project, name: &str) {
    for frame in 0..=LAST_FRAME {
        let (before, after) = (
            shown_at(live, frame * FRAME),
            shown_at(baked, frame * FRAME),
        );
        assert_eq!(before.len(), after.len());
        for ((what, live), (_, baked)) in before.iter().zip(&after) {
            assert!(
                (live - baked).abs() <= 1e-4 * live.abs().max(1.0),
                "{name}: {what} at frame {frame}: live {live}, baked {baked}"
            );
        }
    }
}

#[test]
fn baking_each_new_target_keeps_its_value_at_every_frame() {
    for interpolation in ["hold", "linear"] {
        let project = load(&bound_everywhere(interpolation));
        let bindings = |project: &Project| {
            let text = project.to_json().expect("json");
            text.matches(r#""mode":"data""#).count()
        };
        let bound = bindings(&project);
        assert_eq!(bound, every_target().len());
        for target in every_target() {
            let name = format!("{interpolation} {target}");
            let baked = bake(&project, &[target]).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(bindings(&baked), bound - 1, "{name}");
            assert_shows_the_same(&project, &baked, &name);
        }
        let baked = bake(&project, &every_target()).expect("every target at once");
        assert_eq!(bindings(&baked), 0);
        assert_shows_the_same(&project, &baked, interpolation);
    }
}

#[test]
fn a_bake_target_that_names_nothing_is_unknown() {
    let project = load(&bound_everywhere("hold"));
    let transition = |to: &str| json!({ "track": "pictures", "from": "a", "to": to });
    for target in [
        json!({ "bus": "nope", "property": "gain" }),
        json!({ "bus": "room", "property": "gian" }),
        json!({ "bus": "room", "property": "audio.gain" }),
        json!({ "bus": "room", "property": "sends[1].gain" }),
        json!({ "bus": "room", "property": "effects[0].room_size" }),
        json!({ "master": true, "property": "gain" }),
        json!({ "master": true, "property": "audio.pan" }),
        json!({ "track": "sounds", "property": "audio.effects[1].mix" }),
        json!({ "transition": transition("s"), "property": "effect.params.direction" }),
        json!({ "transition": transition("b"), "property": "effect.params.directon" }),
        json!({ "composition": "look", "node": "group", "property": "controls.nope" }),
        json!({ "clip": "b", "property": "visual.position.distance" }),
    ] {
        assert!(
            matches!(
                bake(&project, std::slice::from_ref(&target)),
                Err(EditError::UnknownTarget(_))
            ),
            "{target}"
        );
    }
}

#[test]
fn a_bake_target_names_one_owner() {
    for target in [
        json!({ "master": false, "property": "audio.gain" }),
        json!({ "clip": "a", "track": "pictures", "property": "audio.gain" }),
        json!({ "bus": "room", "clip": "a", "property": "gain" }),
        json!({ "transition": { "track": "pictures", "from": "a" }, "property": "effect.params.direction" }),
    ] {
        assert!(
            serde_json::from_value::<BakeTarget>(target.clone()).is_err(),
            "{target}"
        );
    }
}
