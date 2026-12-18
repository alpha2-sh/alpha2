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
        NodeOp::Generator { generator, .. } if drawn(generator)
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
fn an_unknown_id_under_the_builtin_prefix_is_refused() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let wire = generator(&json!({ "id": "alpha2.generator.no-such", "version": 1 }));
    let unknown = |owner: EffectOwner| ModelError::InvalidEffect {
        owner: Box::new(owner),
        id: "alpha2.generator.no-such".to_owned(),
        problem: EffectProblem::UnknownBuiltin,
    };
    assert_eq!(
        model_error(&document(&wire, &made(&fill))),
        unknown(source_owner())
    );
    assert_eq!(
        model_error(&document(&fill, &made(&wire))),
        unknown(node_owner())
    );
}

#[test]
fn a_builtin_generator_is_checked_against_its_definition() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let noise = "alpha2.generator.fractal-noise";
    let float =
        |value: f64| json!({ "mode": "constant", "value": { "type": "float", "value": value } });
    let set = generator(&json!({ "id": noise, "version": 1, "params": {
        "scale": float(6.0), "complexity": float(5.5), "evolution": float(720.0),
        "kind": { "mode": "constant", "value": { "type": "enum", "value": 1 } },
        "stretch": { "mode": "constant", "value": { "type": "vec2", "value": [2.0, 1.0] } }
    } }));
    load(&document(&set, &made(&set))).expect("a built-in generator with its parameters");
    for definition in crate::builtin_effects()
        .iter()
        .filter(|spec| spec.kind == crate::EffectKind::Generator)
    {
        let defaults = generator(&json!({ "id": definition.id, "version": definition.version }));
        load(&document(&defaults, &made(&defaults))).expect("a built-in generator at its defaults");
    }
    let mut with_resource = document(&fill, &made(&fill));
    with_resource["effect_resources"] =
        json!([ { "id": "look", "kind": "lut3d", "locator": "asset://look.cube" } ]);
    for (effect, problem) in [
        (
            json!({ "id": noise, "version": 2 }),
            EffectProblem::Version { expected: 1 },
        ),
        (
            json!({ "id": noise, "version": 1, "params": { "speed": float(1.0) } }),
            EffectProblem::UnknownParam("speed".to_owned()),
        ),
        (
            json!({ "id": noise, "version": 1, "params": { "complexity": float(9.0) } }),
            EffectProblem::InvalidParam("complexity".to_owned()),
        ),
        (
            json!({ "id": noise, "version": 1, "params": { "kind": float(1.0) } }),
            EffectProblem::InvalidParam("kind".to_owned()),
        ),
        (
            json!({ "id": noise, "version": 1, "resources": { "lut": "look" } }),
            EffectProblem::Resources,
        ),
    ] {
        let wire = generator(&effect);
        let mut in_source = with_resource.clone();
        in_source["sources"][0]["generator"] = wire.clone();
        assert_eq!(
            model_error(&in_source),
            ModelError::InvalidEffect {
                owner: Box::new(source_owner()),
                id: noise.to_owned(),
                problem: problem.clone(),
            }
        );
        let mut in_node = with_resource.clone();
        in_node["compositions"][0]["nodes"] = made(&wire);
        assert_eq!(
            model_error(&in_node),
            ModelError::InvalidEffect {
                owner: Box::new(node_owner()),
                id: noise.to_owned(),
                problem,
            }
        );
    }
}

#[test]
fn a_generator_offset_past_its_range_is_refused() {
    let offset = |value: [f64; 2]| json!({ "offset": { "mode": "constant", "value": { "type": "vec2", "value": value } } });
    for name in ["checkerboard", "grid", "fractal-noise", "cellular-noise"] {
        let id = format!("alpha2.generator.{name}");
        let at_bound =
            generator(&json!({ "id": id, "version": 1, "params": offset([10_000.0, -10_000.0]) }));
        load(&document(&at_bound, &made(&at_bound))).expect("an offset at the bound");
        let past = generator(&json!({ "id": id, "version": 1, "params": offset([20_000.0, 0.0]) }));
        assert_eq!(
            model_error(&document(&past, &made(&past))),
            ModelError::InvalidEffect {
                owner: Box::new(source_owner()),
                id,
                problem: EffectProblem::InvalidParam("offset".to_owned()),
            }
        );
    }
}

#[test]
fn an_effect_where_a_generator_belongs_is_the_wrong_kind_and_the_reverse() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let wrong = |effect_id: &str, owner: EffectOwner| ModelError::InvalidEffect {
        owner: Box::new(owner),
        id: effect_id.to_owned(),
        problem: EffectProblem::Kind,
    };
    for effect_id in ["alpha2.effect.invert", "alpha2.transition.fade"] {
        let wire = generator(&json!({ "id": effect_id, "version": 1 }));
        assert_eq!(
            model_error(&document(&wire, &made(&fill))),
            wrong(effect_id, source_owner())
        );
        assert_eq!(
            model_error(&document(&fill, &made(&wire))),
            wrong(effect_id, node_owner())
        );
    }
    let noise = json!({ "id": "alpha2.generator.fractal-noise", "version": 1 });
    let clip = json!({ "id": "clip", "op": { "type": "clip" } });
    let as_effect = json!([ clip, { "id": "made", "op": {
        "type": "effect", "input": "clip", "effect": noise } } ]);
    assert_eq!(
        model_error(&document(&fill, &as_effect)),
        wrong("alpha2.generator.fractal-noise", node_owner())
    );
    let as_transition = json!([ clip, { "id": "made", "op": {
        "type": "transition", "from": "clip", "to": "clip", "effect": noise,
        "progress": { "mode": "constant", "value": 0.25 } } } ]);
    assert_eq!(
        model_error(&document(&fill, &as_transition)),
        wrong("alpha2.generator.fractal-noise", node_owner())
    );
    assert_eq!(
        crate::check_builtin_effect(
            &serde_json::from_value(noise).expect("an effect"),
            crate::EffectKind::Transition
        ),
        Err(EffectProblem::Kind)
    );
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
    assert_eq!(
        generators
            .iter()
            .map(|entry| entry["id"].as_str().expect("an id"))
            .collect::<Vec<_>>(),
        [
            "alpha2.generator.fractal-noise",
            "alpha2.generator.cellular-noise",
            "alpha2.generator.checkerboard",
            "alpha2.generator.grid",
            "alpha2.generator.radial-lines",
        ]
    );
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

#[test]
fn keyframes_of_a_text_runs_style_that_no_clip_reaches_are_reported() {
    let fill = json!({ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } });
    let color = |red: f32| json!({ "red": red, "green": 0, "blue": 0, "alpha": 1 });
    let keyed = |value: Value, later: Value| {
        json!({ "mode": "keyframes", "keyframes": [
            { "time": 0, "value": value, "interpolation": { "type": "linear" } },
            { "time": 240_000, "value": later, "interpolation": { "type": "linear" } },
            { "time": 480_000, "value": later, "interpolation": { "type": "linear" } }
        ] })
    };
    let text = json!({ "type": "text", "style": { "font_size": 0.1 }, "text": [
        { "text": "Plain " },
        { "text": "keyed", "style": {
            "fill": keyed(color(1.0), color(0.5)),
            "strokes": [{ "color": color(0.0), "width": keyed(json!(0.05), json!(0.1)) }],
            "font_scale": keyed(json!(1.0), json!(1.5)) } }
    ] });
    let unreached = |document: &Value| {
        let mut found = load(document)
            .expect("a valid project")
            .lint()
            .into_iter()
            .filter_map(|issue| match issue {
                crate::LintIssue::UnreachedKeyframe { property, .. } => Some(property),
                _ => None,
            })
            .collect::<Vec<_>>();
        found.dedup();
        found
    };
    assert_eq!(
        unreached(&document(&text, &made(&fill))),
        [
            "text[1].style.font_scale",
            "text[1].style.fill",
            "text[1].style.strokes[0].width"
        ]
    );
    assert_eq!(
        unreached(&document(&fill, &made(&text))),
        [
            "generator.text[1].style.font_scale",
            "generator.text[1].style.fill",
            "generator.text[1].style.strokes[0].width"
        ]
    );
}
