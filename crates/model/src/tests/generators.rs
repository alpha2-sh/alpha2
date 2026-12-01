use super::*;
use crate::{
    BindingProblem, DataOwner, EffectOwner, EffectProblem, Generator, ModelError, NodeOp,
    ProjectLoadError,
};
use serde_json::{Value, json};

fn document(generator: &Value, nodes: &Value) -> Value {
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000 },
        "sources": [ { "id": "picture", "kind": "generated", "generator": generator } ],
        "compositions": [ { "id": "look", "nodes": nodes, "output": "made" } ],
        "timeline": { "tracks": [ { "id": "v", "name": "V", "kind": "video", "clips": [
            { "id": "clip", "source_id": "picture",
              "timeline_range": { "start": 0, "end": 120_000 },
              "source_range": { "start": 0, "end": 120_000 },
              "composition": { "id": "look" } } ] } ] }
    })
}

fn generator(effect: &Value) -> Value {
    json!({ "type": "effect", "effect": effect })
}

fn made(generator: &Value) -> Value {
    json!([ { "id": "made", "op": { "type": "generator", "generator": generator } } ])
}

fn host_effect() -> Value {
    json!({ "id": "studio.sparkle", "version": 2, "params": {
        "density": { "mode": "constant", "value": { "type": "float", "value": 6.0 } }
    }, "resources": {} })
}

fn load(document: &Value) -> Result<Project, ProjectLoadError> {
    Project::from_json(&document.to_string())
}

fn model_error(document: &Value) -> ModelError {
    match load(document) {
        Err(ProjectLoadError::InvalidProject(error)) => error,
        other => panic!("refused by validation, not {other:?}"),
    }
}

fn source_owner() -> EffectOwner {
    EffectOwner::Source(id(SourceId::new, "picture"))
}

fn node_owner() -> EffectOwner {
    EffectOwner::Node {
        composition: id(crate::CompositionId::new, "look"),
        node: id(crate::NodeId::new, "made"),
    }
}

#[test]
fn a_generator_effect_is_valid_as_a_source_and_as_a_node() {
    let wire = generator(&host_effect());
    let project = load(&document(&wire, &made(&wire))).expect("a generator effect");
    let drawn = |generator: &Generator| {
        matches!(generator, Generator::Effect { effect }
            if effect.id == "studio.sparkle" && effect.version == 2 && effect.params.len() == 1)
    };
    assert!(project.sources[0].generator.as_ref().is_some_and(drawn));
    assert!(matches!(
        &project.compositions[0].nodes[0].op,
        NodeOp::Generator { generator } if drawn(generator)
    ));
    let written: Value =
        serde_json::from_str(&project.to_json().expect("a writable project")).expect("JSON");
    assert_eq!(written["sources"][0]["generator"], wire);
    assert_eq!(
        written["compositions"][0]["nodes"][0]["op"]["generator"],
        wire
    );
    assert_eq!(
        Project::from_json(&written.to_string()).expect("the written project"),
        project
    );
}

#[test]
fn a_malformed_generator_effect_is_an_invalid_generator() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    for effect in [
        json!({ "id": "", "version": 1 }),
        json!({ "id": "studio.sparkle", "version": 0 }),
        json!({ "id": "studio.sparkle", "version": 1, "params": { "not a name": {
            "mode": "constant", "value": { "type": "float", "value": 1.0 } } } }),
    ] {
        let wire = generator(&effect);
        assert_eq!(
            model_error(&document(&wire, &made(&fill))),
            ModelError::InvalidGenerator {
                source: id(SourceId::new, "picture")
            },
            "{effect}"
        );
        assert!(
            matches!(
                model_error(&document(&fill, &made(&wire))),
                ModelError::InvalidNode { .. }
            ),
            "{effect}"
        );
    }
}

#[test]
fn an_id_under_the_builtin_prefix_names_a_builtin_generator() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    for (effect_id, problem) in [
        ("alpha2.generator.no-such", EffectProblem::UnknownBuiltin),
        ("alpha2.effect.invert", EffectProblem::Kind),
        ("alpha2.transition.fade", EffectProblem::Kind),
    ] {
        let wire = generator(&json!({ "id": effect_id, "version": 1 }));
        assert_eq!(
            model_error(&document(&wire, &made(&fill))),
            ModelError::InvalidEffect {
                owner: Box::new(source_owner()),
                id: effect_id.to_owned(),
                problem: problem.clone(),
            }
        );
        assert_eq!(
            model_error(&document(&fill, &made(&wire))),
            ModelError::InvalidEffect {
                owner: Box::new(node_owner()),
                id: effect_id.to_owned(),
                problem,
            }
        );
    }
}

#[test]
fn a_generator_effects_resources_name_the_projects() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let wire = generator(&json!({ "id": "studio.graded", "version": 1,
        "resources": { "lut": "look" } }));
    let resource = id(crate::EffectResourceId::new, "look");
    assert_eq!(
        model_error(&document(&wire, &made(&fill))),
        ModelError::UnknownSourceResource {
            source: id(SourceId::new, "picture"),
            resource: resource.clone(),
        }
    );
    assert_eq!(
        model_error(&document(&fill, &made(&wire))),
        ModelError::UnknownNodeResource {
            composition: id(crate::CompositionId::new, "look"),
            node: id(crate::NodeId::new, "made"),
            resource,
        }
    );
    let mut known = document(&wire, &made(&wire));
    known["effect_resources"] =
        json!([ { "id": "look", "kind": "lut3d", "locator": "asset://look.cube" } ]);
    load(&known).expect("resources the project has");
}

#[test]
fn generator_effect_parameters_take_no_data() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let wire = generator(&json!({ "id": "studio.sparkle", "version": 2, "params": {
        "density": { "mode": "data", "data": "loudness", "channel": "rms" }
    } }));
    let with_data = |mut document: Value| {
        document["data"] = json!([ { "id": "loudness", "anchor": { "type": "timeline" },
            "kind": "scalars", "interpolation": "linear", "channels": ["rms"],
            "times": [0, 4004], "values": [0.1, 0.3] } ]);
        document
    };
    assert_eq!(
        model_error(&with_data(document(&wire, &made(&fill)))),
        ModelError::InvalidDataBinding {
            owner: DataOwner::Source(id(SourceId::new, "picture")),
            at: "effect.params.density".to_owned(),
            problem: BindingProblem::ClockRefusesAnchor,
        }
    );
    assert_eq!(
        model_error(&with_data(document(&fill, &made(&wire)))),
        ModelError::InvalidDataBinding {
            owner: DataOwner::Node {
                composition: id(crate::CompositionId::new, "look"),
                node: id(crate::NodeId::new, "made"),
            },
            at: "generator.effect.params.density".to_owned(),
            problem: BindingProblem::ClockRefusesAnchor,
        }
    );
}

#[test]
fn the_catalog_lists_generators_and_none_declares_inputs() {
    let catalog: Value =
        serde_json::from_str(crate::builtin_effects_json()).expect("the catalog JSON");
    let generators = catalog["generators"].as_array().expect("a generators list");
    for entry in generators {
        let entry_id = entry["id"].as_str().expect("an id");
        assert!(entry_id.starts_with("alpha2.generator."), "{entry_id}");
        assert_eq!(entry["kind"], "generator", "{entry_id}");
        assert_eq!(entry["inputs"], json!([]), "{entry_id}");
        let spec = crate::builtin_effect(entry_id).expect("indexed with the other built-ins");
        assert_eq!(spec.kind, crate::EffectKind::Generator);
        assert!(spec.inputs.is_empty(), "{entry_id}");
    }
    assert!(
        ["effects", "transitions"].iter().all(|list| {
            catalog[*list]
                .as_array()
                .expect("a list")
                .iter()
                .all(|entry| entry["kind"] != "generator")
        }),
        "a generator is listed only under generators"
    );
}

#[test]
fn keyframes_of_a_generator_effect_that_no_clip_reaches_are_reported() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let wire = generator(&json!({ "id": "studio.sparkle", "version": 2, "params": {
        "density": { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": { "type": "float", "value": 1.0 },
              "interpolation": { "type": "linear" } },
            { "time": 240_000, "value": { "type": "float", "value": 2.0 },
              "interpolation": { "type": "linear" } },
            { "time": 480_000, "value": { "type": "float", "value": 3.0 },
              "interpolation": { "type": "linear" } }
        ] }
    } }));
    let unreached = |document: &Value| {
        load(document)
            .expect("a valid project")
            .lint()
            .into_iter()
            .filter_map(|issue| match issue {
                crate::LintIssue::UnreachedKeyframe { property, .. } => Some(property),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        unreached(&document(&wire, &made(&fill))),
        ["effect.params.density"]
    );
    assert_eq!(
        unreached(&document(&fill, &made(&wire))),
        ["generator.effect.params.density"]
    );
}
