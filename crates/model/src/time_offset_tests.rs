use super::*;
use crate::{
    Composition, CompositionNode, MAX_COMPOSITION_DEPTH, MAX_INLINED_NODES, ModelError, NodeInput,
    Project, ProjectLoadError,
};
use alpha2_time::MediaTime;

fn node_id(value: &str) -> NodeId {
    NodeId::new(value).expect("non-empty")
}

fn composition_id(value: &str) -> CompositionId {
    CompositionId::new(value).expect("non-empty")
}

fn clip_id(value: &str) -> ClipId {
    ClipId::new(value).expect("non-empty")
}

fn document(compositions: &str, shown_by: &str) -> String {
    let shows = |clip: &str| {
        if shown_by == clip {
            r#", "composition": { "id": "look" }"#
        } else {
            ""
        }
    };
    format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 64, "height": 36, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "video", "kind": "video", "locator": "asset://video" }},
            {{ "id": "adjust", "kind": "adjustment" }},
            {{ "id": "title", "kind": "composition", "composition": "card" }}
          ],
          "compositions": [
            {{ "id": "card", "nodes": [ {{ "id": "still", "op": {{ "type": "media", "source_id": "video" }} }} ], "output": "still" }},
            {compositions}
          ],
          "timeline": {{ "tracks": [
            {{ "id": "v", "name": "V", "kind": "video", "clips": [
              {{ "id": "picture", "source_id": "video", "timeline_range": {{ "start": 0, "end": 120000 }},
                "source_range": {{ "start": 0, "end": 120000 }} {picture} }} ] }},
            {{ "id": "a", "name": "A", "kind": "video", "clips": [
              {{ "id": "adjust", "source_id": "adjust", "timeline_range": {{ "start": 0, "end": 120000 }},
                "source_range": {{ "start": 0, "end": 120000 }} {adjust} }} ] }},
            {{ "id": "t", "name": "T", "kind": "video", "clips": [
              {{ "id": "title", "source_id": "title", "timeline_range": {{ "start": 0, "end": 120000 }},
                "source_range": {{ "start": 0, "end": 120000 }} {title} }} ] }}
          ] }}
        }}"#,
        picture = shows("picture"),
        adjust = shows("adjust"),
        title = shows("title"),
    )
}

fn refusal(json: &str) -> ModelError {
    match Project::from_json(json) {
        Err(ProjectLoadError::InvalidProject(error)) => error,
        other => panic!("refused by validation, not {other:?}"),
    }
}

fn refused(composition: &str, node: &str, problem: TimeOffsetProblem) -> ModelError {
    ModelError::InvalidTimeOffset {
        composition: composition_id(composition),
        node: node_id(node),
        problem,
    }
}

const ECHO_OF_THE_CLIP: &str = r#"{ "id": "look", "nodes": [
    { "id": "clip", "op": { "type": "clip" } },
    { "id": "earlier", "op": { "type": "time_offset", "input": "clip", "offset": -8000 } },
    { "id": "both", "op": { "type": "merge", "layers": [ { "input": "earlier" }, { "input": "clip" } ] } }
  ], "output": "both" }"#;

#[test]
fn a_time_offset_node_lists_its_input_and_bypasses_to_it() {
    let wire = r#"{"id":"earlier","op":{"type":"time_offset","input":"moving","offset":-8000}}"#;
    let node: CompositionNode = serde_json::from_str(wire).expect("a time offset node");
    let moving = node_id("moving");
    assert_eq!(
        node.op,
        NodeOp::TimeOffset {
            input: Some(moving.clone()),
            offset: MediaTime(-8_000),
        }
    );
    let input = NodeInput::Named("input", Some(&moving));
    assert_eq!(node.op.inputs(), [input]);
    assert_eq!(node.op.bypass_input(), Some(input));
    assert!(node.op.has_inputs());
    let bypassed = CompositionNode {
        bypass: true,
        ..node.clone()
    };
    assert_eq!(bypassed.needed_inputs(), [input]);
    assert_eq!(
        serde_json::to_value(&node).expect("serializes"),
        serde_json::json!({
            "id": "earlier",
            "bypass": false,
            "op": { "type": "time_offset", "input": "moving", "offset": -8000 },
        })
    );

    let unconnected: CompositionNode =
        serde_json::from_str(r#"{"id":"later","op":{"type":"time_offset","offset":4000}}"#)
            .expect("an unconnected node");
    assert_eq!(
        unconnected.op,
        NodeOp::TimeOffset {
            input: None,
            offset: MediaTime(4_000),
        }
    );
    for refused in [
        r#"{"id":"n","op":{"type":"time_offset","input":"moving"}}"#,
        r#"{"id":"n","op":{"type":"time_offset","offset":0.5}}"#,
        r#"{"id":"n","op":{"type":"time_offset","offset":0,"frames":1}}"#,
    ] {
        assert!(
            serde_json::from_str::<CompositionNode>(refused).is_err(),
            "{refused}"
        );
    }
}

#[test]
fn an_offset_of_the_clip_or_of_any_drawn_node_is_valid_on_a_media_clip() {
    Project::from_json(&document(ECHO_OF_THE_CLIP, "picture")).expect("an echo of the clip");
    let nested = r#"{ "id": "look", "nodes": [
        { "id": "card", "op": { "type": "media", "source_id": "title", "start": 3000 } },
        { "id": "moved", "op": { "type": "transform", "input": "card" } },
        { "id": "later", "op": { "type": "time_offset", "input": "moved", "offset": 4000 } },
        { "id": "much-later", "op": { "type": "time_offset", "input": "later", "offset": 4000 } },
        { "id": "unconnected", "op": { "type": "time_offset", "offset": 0 } }
      ], "output": "much-later" }"#;
    for shown_by in ["picture", "adjust", "title"] {
        Project::from_json(&document(nested, shown_by)).expect("no clip node under an offset");
    }
}

#[test]
fn an_offset_past_the_time_bound_is_refused() {
    let at_the_bound = ECHO_OF_THE_CLIP.replace("-8000", "-9007199254740991");
    let mut project =
        Project::from_json(&document(&at_the_bound, "picture")).expect("the largest offset");
    let past_the_bound = ECHO_OF_THE_CLIP.replace("-8000", "-9007199254740992");
    assert!(matches!(
        Project::from_json(&document(&past_the_bound, "picture")),
        Err(ProjectLoadError::Json(_))
    ));
    let look = project
        .compositions
        .iter_mut()
        .find(|composition| composition.id.as_str() == "look")
        .expect("the composition");
    look.nodes[1].op = NodeOp::TimeOffset {
        input: Some(node_id("clip")),
        offset: MediaTime(-(1 << 53)),
    };
    assert_eq!(
        project.validate(),
        Err(ModelError::UnwritableTime { ticks: -(1 << 53) })
    );
}

#[test]
fn an_offset_that_reaches_a_group_input_is_refused() {
    let group = |nodes: &str| {
        format!(
            r#"{{ "id": "look", "nodes": [
                 {{ "id": "clip", "op": {{ "type": "clip" }} }},
                 {{ "id": "trail", "op": {{ "type": "group", "composition": "trail", "inputs": ["clip"] }} }}
               ], "output": "trail" }},
               {{ "id": "trail", "inputs": ["image"], "nodes": [
                 {{ "id": "in", "op": {{ "type": "group_input", "index": 0 }} }},
                 {nodes}
               ], "output": "in" }}"#
        )
    };
    let direct =
        r#"{ "id": "earlier", "op": { "type": "time_offset", "input": "in", "offset": -8000 } }"#;
    let through = r#"{ "id": "soft", "op": { "type": "effect", "input": "in", "effect": { "id": "alpha2.effect.gaussian-blur", "version": 1 } } },
        { "id": "both", "op": { "type": "merge", "layers": [ { "input": "soft" } ] } },
        { "id": "earlier", "op": { "type": "time_offset", "input": "both", "offset": -8000 } }"#;
    let bypassed = r#"{ "id": "earlier", "bypass": true, "op": { "type": "time_offset", "input": "in", "offset": -8000 } }"#;
    let second = r#"{ "id": "dot", "op": { "type": "media", "source_id": "video" } },
        { "id": "fine", "op": { "type": "time_offset", "input": "dot", "offset": -8000 } },
        { "id": "earlier", "op": { "type": "time_offset", "input": "in", "offset": -8000 } }"#;
    for nodes in [direct, through, bypassed, second] {
        assert_eq!(
            refusal(&document(&group(nodes), "picture")),
            refused("trail", "earlier", TimeOffsetProblem::GroupInput),
            "{nodes}"
        );
    }
    let beside = r#"{ "id": "dot", "op": { "type": "media", "source_id": "video" } },
        { "id": "earlier", "op": { "type": "time_offset", "input": "dot", "offset": -8000 } }"#;
    Project::from_json(&document(&group(beside), "picture")).expect("an offset beside the input");
}

#[test]
fn an_offset_that_reaches_the_backdrop_of_an_adjustment_clip_is_refused() {
    let backdrop = || TimeOffsetProblem::AdjustmentBackdrop {
        clip: clip_id("adjust"),
    };
    Project::from_json(&document(ECHO_OF_THE_CLIP, "picture")).expect("valid on a video clip");
    assert_eq!(
        refusal(&document(ECHO_OF_THE_CLIP, "adjust")),
        refused("look", "earlier", backdrop())
    );

    let through_a_group = r#"{ "id": "look", "nodes": [
        { "id": "inner", "op": { "type": "group", "composition": "shows-clip" } },
        { "id": "soft", "op": { "type": "transform", "input": "inner" } },
        { "id": "earlier", "op": { "type": "time_offset", "input": "soft", "offset": -8000 } }
      ], "output": "inner" },
      { "id": "shows-clip", "nodes": [ { "id": "clip", "op": { "type": "clip" } } ], "output": "clip" }"#;
    Project::from_json(&document(through_a_group, "picture")).expect("valid on a video clip");
    assert_eq!(
        refusal(&document(through_a_group, "adjust")),
        refused("look", "earlier", backdrop())
    );

    let inside_a_group = format!(
        r#"{{ "id": "look", "nodes": [
             {{ "id": "plain", "op": {{ "type": "clip" }} }},
             {{ "id": "echo", "op": {{ "type": "group", "composition": "echo" }} }}
           ], "output": "plain" }},
           {}"#,
        ECHO_OF_THE_CLIP.replace(r#""id": "look""#, r#""id": "echo""#)
    );
    Project::from_json(&document(&inside_a_group, "picture")).expect("valid on a video clip");
    assert_eq!(
        refusal(&document(&inside_a_group, "adjust")),
        refused("echo", "earlier", backdrop())
    );

    let unread_clip = r#"{ "id": "look", "nodes": [
        { "id": "inner", "op": { "type": "group", "composition": "holds-clip" } },
        { "id": "earlier", "op": { "type": "time_offset", "input": "inner", "offset": -8000 } }
      ], "output": "earlier" },
      { "id": "holds-clip", "nodes": [
        { "id": "clip", "op": { "type": "clip" } },
        { "id": "still", "op": { "type": "media", "source_id": "video" } }
      ], "output": "still" }"#;
    Project::from_json(&document(unread_clip, "adjust")).expect("the group's output reads no clip");
}

#[test]
fn an_offset_that_reaches_the_clip_of_a_composition_source_clip_is_refused() {
    Project::from_json(&document(ECHO_OF_THE_CLIP, "picture")).expect("valid on a video clip");
    assert_eq!(
        refusal(&document(ECHO_OF_THE_CLIP, "title")),
        refused(
            "look",
            "earlier",
            TimeOffsetProblem::CompositionSource {
                clip: clip_id("title"),
            }
        )
    );
}

fn graph(nodes: &[(&str, NodeOp)]) -> Composition {
    Composition {
        nodes: nodes
            .iter()
            .map(|(id, op)| CompositionNode::new(node_id(id), op.clone()))
            .collect(),
        ..Composition::new(composition_id("counted"))
    }
}

fn offset(input: &str) -> NodeOp {
    NodeOp::TimeOffset {
        input: Some(node_id(input)),
        offset: MediaTime(1_000),
    }
}

fn merge(inputs: &[&str]) -> NodeOp {
    NodeOp::Merge {
        layers: inputs
            .iter()
            .map(|input| crate::MergeLayer::new(Some(node_id(input))))
            .collect(),
    }
}

fn group(composition: &str) -> NodeOp {
    NodeOp::Group {
        composition: composition_id(composition),
        inputs: Vec::new(),
        controls: std::collections::BTreeMap::new(),
    }
}

fn plain(node: &CompositionNode) -> (usize, u64) {
    match node.op {
        NodeOp::Group { .. } => (2, 10),
        _ => (0, 1),
    }
}

#[test]
fn an_offset_counts_the_nodes_it_draws_again_up_to_the_next_offsets() {
    let taps = graph(&[
        ("dot", NodeOp::Clip {}),
        ("one", offset("dot")),
        ("two", offset("dot")),
        ("all", merge(&["dot", "one", "two"])),
    ]);
    assert_eq!(depth_and_inlined_nodes(&taps, plain), (2, 6));

    let chain = graph(&[
        ("two", offset("one")),
        ("one", offset("dot")),
        ("dot", NodeOp::Clip {}),
    ]);
    assert_eq!(depth_and_inlined_nodes(&chain, plain), (3, 6));

    let diamond = graph(&[
        ("dot", NodeOp::Clip {}),
        ("left", offset("dot")),
        ("right", offset("dot")),
        ("both", merge(&["left", "right"])),
        ("again", offset("both")),
    ]);
    assert_eq!(depth_and_inlined_nodes(&diamond, plain), (3, 12));

    let shared = graph(&[
        ("dot", NodeOp::Clip {}),
        ("a", merge(&["dot"])),
        ("b", merge(&["dot", "a"])),
        ("later", offset("b")),
    ]);
    assert_eq!(depth_and_inlined_nodes(&shared, plain), (2, 7));

    let grouped = graph(&[("inner", group("other")), ("later", offset("inner"))]);
    assert_eq!(depth_and_inlined_nodes(&grouped, plain), (4, 21));

    let unconnected = graph(&[(
        "later",
        NodeOp::TimeOffset {
            input: None,
            offset: MediaTime::ZERO,
        },
    )]);
    assert_eq!(depth_and_inlined_nodes(&unconnected, plain), (2, 1));
}

fn node_json(id: &str, op: &str) -> String {
    format!(r#"{{ "id": "{id}", "op": {op} }}"#)
}

fn offset_json(id: &str, input: &str) -> String {
    node_json(
        id,
        &format!(r#"{{ "type": "time_offset", "input": "{input}", "offset": 1000 }}"#),
    )
}

#[test]
fn what_an_offset_draws_again_counts_toward_the_inlined_nodes() {
    let wide = |offsets: &str, output: &str| {
        let many = (0..255)
            .map(|index| node_json(&format!("n{index}"), r#"{ "type": "clip" }"#))
            .collect::<Vec<_>>()
            .join(",");
        let groups = (0..126)
            .map(|index| {
                node_json(
                    &format!("g{index}"),
                    r#"{ "type": "group", "composition": "many" }"#,
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let merges = (0..4)
            .map(|merge| {
                let layers = (merge * 32..(merge * 32 + 32).min(126))
                    .map(|index| format!(r#"{{ "input": "g{index}" }}"#))
                    .collect::<Vec<_>>()
                    .join(",");
                node_json(
                    &format!("m{merge}"),
                    &format!(r#"{{ "type": "merge", "layers": [{layers}] }}"#),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{ "id": "many", "nodes": [{many}], "output": "n0" }},
               {{ "id": "look", "nodes": [
                 {groups}, {merges},
                 {{ "id": "all", "op": {{ "type": "merge", "layers": [
                   {{ "input": "m0" }}, {{ "input": "m1" }}, {{ "input": "m2" }}, {{ "input": "m3" }} ] }} }}
                 {offsets}
               ], "output": "{output}" }}"#
        )
    };
    Project::from_json(&document(&wide("", "all"), "picture"))
        .expect("within the limit drawn once");
    let twice = format!(", {}", offset_json("later", "all"));
    Project::from_json(&document(&wide(&twice, "later"), "picture"))
        .expect("within the limit drawn twice");
    let three_times = format!(
        ", {}, {}",
        offset_json("later", "all"),
        offset_json("earlier", "all")
    );
    assert_eq!(
        refusal(&document(&wide(&three_times, "later"), "picture")),
        ModelError::TooManyInlinedNodes {
            maximum: MAX_INLINED_NODES
        }
    );
}

#[test]
fn offsets_that_double_what_they_draw_are_counted_without_drawing_it() {
    let mut nodes = vec![node_json("both0", r#"{ "type": "clip" }"#)];
    for level in 1..=60 {
        let below = format!("both{}", level - 1);
        nodes.push(offset_json(&format!("left{level}"), &below));
        nodes.push(offset_json(&format!("right{level}"), &below));
        nodes.push(node_json(
            &format!("both{level}"),
            &format!(
                r#"{{ "type": "merge", "layers": [ {{ "input": "left{level}" }}, {{ "input": "right{level}" }} ] }}"#
            ),
        ));
    }
    let look = format!(
        r#"{{ "id": "look", "nodes": [{}], "output": "both60" }}"#,
        nodes.join(",")
    );
    assert_eq!(
        refusal(&document(&look, "picture")),
        ModelError::TooManyInlinedNodes {
            maximum: MAX_INLINED_NODES
        }
    );
}

#[test]
fn chains_of_offsets_count_toward_the_nesting_depth() {
    let chain = |offsets: usize| {
        let mut nodes = vec![node_json("n0", r#"{ "type": "clip" }"#)];
        for index in 1..=offsets {
            nodes.push(offset_json(
                &format!("n{index}"),
                &format!("n{}", index - 1),
            ));
        }
        format!(
            r#"{{ "id": "look", "nodes": [{}], "output": "n{offsets}" }}"#,
            nodes.join(",")
        )
    };
    Project::from_json(&document(&chain(MAX_COMPOSITION_DEPTH - 1), "picture"))
        .expect("as deep as compositions nest");
    for offsets in [MAX_COMPOSITION_DEPTH, MAX_COMPOSITION_DEPTH + 1] {
        assert_eq!(
            refusal(&document(&chain(offsets), "picture")),
            ModelError::CompositionNestedTooDeep {
                composition: composition_id("look"),
                maximum: MAX_COMPOSITION_DEPTH,
            },
            "{offsets}"
        );
    }

    let inside_a_group = format!(
        r#"{}, {{ "id": "outer", "nodes": [ {{ "id": "inner", "op": {{ "type": "group", "composition": "look" }} }} ], "output": "inner" }}"#,
        chain(MAX_COMPOSITION_DEPTH - 1)
    );
    assert_eq!(
        refusal(&document(&inside_a_group, "picture")),
        ModelError::CompositionNestedTooDeep {
            composition: composition_id("outer"),
            maximum: MAX_COMPOSITION_DEPTH,
        }
    );
}

#[test]
fn a_shift_in_composition_time_moves_timeline_time_as_the_shared_corpus_pins() {
    let corpus: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/cases/composition-time-corpus.json"
    ))
    .expect("the corpus is JSON");
    let int = |value: &serde_json::Value| value.as_i64().expect("an integer");
    let mut pinned = 0;
    for case in corpus["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("a name");
        let scale = if case["scale"].is_null() {
            crate::TimeScale::ONE
        } else {
            crate::TimeScale {
                num: u32::try_from(int(&case["scale"]["num"])).expect("u32"),
                den: u32::try_from(int(&case["scale"]["den"])).expect("u32"),
            }
        };
        for triple in case["shifted"].as_array().expect("shifted") {
            assert_eq!(
                scale.shifted_time(MediaTime(int(&triple[0])), MediaTime(int(&triple[1]))),
                Some(MediaTime(int(&triple[2]))),
                "{name}: {triple}"
            );
            pinned += 1;
        }
    }
    assert!(pinned >= 20);
    let no_rate = crate::TimeScale { num: 0, den: 1 };
    assert_eq!(no_rate.shifted_time(MediaTime(5), MediaTime(1)), None);
    assert_eq!(
        crate::TimeScale::ONE.shifted_time(MediaTime(i64::MAX), MediaTime(1)),
        None
    );
}

fn lint_of(compositions: &str) -> Vec<crate::LintIssue> {
    Project::from_json(&document(compositions, "picture"))
        .expect("a valid project")
        .lint()
}

fn echo_of_the_clip(taps: usize, merged: usize, extra: &str) -> String {
    let mut nodes = vec![node_json("clip", r#"{ "type": "clip" }"#)];
    let mut layers = vec![r#"{ "input": "clip" }"#.to_owned()];
    for tap in 1..=taps {
        nodes.push(node_json(
            &format!("tap{tap}"),
            &format!(
                r#"{{ "type": "time_offset", "input": "clip", "offset": {} }}"#,
                -4_000 * i64::try_from(tap).expect("small")
            ),
        ));
        if tap <= merged {
            layers.push(format!(r#"{{ "input": "tap{tap}" }}"#));
        }
    }
    format!(
        r#"{{ "id": "look", "nodes": [{} {extra},
             {{ "id": "all", "op": {{ "type": "merge", "layers": [{}] }} }} ], "output": "all" }}"#,
        nodes.join(","),
        layers.join(",")
    )
}

#[test]
fn more_than_four_reads_of_one_video_at_other_times_are_reported() {
    let reported = |compositions: &str| {
        lint_of(compositions)
            .into_iter()
            .filter(|issue| matches!(issue, crate::LintIssue::ManyShiftedReads { .. }))
            .collect::<Vec<_>>()
    };
    let many = |count: u64| crate::LintIssue::ManyShiftedReads {
        clip: clip_id("picture"),
        source: alpha2_media::SourceId::new("video").expect("non-empty"),
        count,
    };
    assert_eq!(reported(&echo_of_the_clip(4, 4, "")), []);
    assert_eq!(reported(&echo_of_the_clip(5, 5, "")), [many(5)]);
    assert_eq!(reported(&echo_of_the_clip(6, 4, "")), []);
    let bypassed = echo_of_the_clip(5, 5, "").replace(
        r#"{ "id": "tap3", "op""#,
        r#"{ "id": "tap3", "bypass": true, "op""#,
    );
    assert_eq!(reported(&bypassed), []);

    let through_a_media_node = r#", { "id": "same", "op": { "type": "media", "source_id": "video" } },
        { "id": "same-earlier", "op": { "type": "time_offset", "input": "same", "offset": -4000 } },
        { "id": "chained", "op": { "type": "time_offset", "input": "same-earlier", "offset": -4000 } },
        { "id": "seen", "op": { "type": "merge", "layers": [ { "input": "same-earlier" }, { "input": "chained" } ] } }"#;
    let mixed = echo_of_the_clip(3, 3, through_a_media_node).replace(
        r#"{ "input": "clip" }"#,
        r#"{ "input": "clip" }, { "input": "seen" }"#,
    );
    assert_eq!(reported(&mixed), [many(5)]);
}

#[test]
fn a_keyframe_only_an_offset_reaches_is_reached() {
    let fade = r#"{ "opacity": { "mode": "keyframes", "keyframes": [
        { "time": -48000, "value": 0.0, "interpolation": { "type": "linear" } },
        { "time": 0, "value": 1.0, "interpolation": { "type": "hold" } } ] } }"#;
    let look = format!(
        r#"{{ "id": "look", "nodes": [
             {{ "id": "clip", "op": {{ "type": "clip" }} }},
             {{ "id": "moved", "op": {{ "type": "transform", "input": "clip", "transform": {fade} }} }},
             {{ "id": "earlier", "op": {{ "type": "time_offset", "input": "moved", "offset": -60000 }} }},
             {{ "id": "plain", "op": {{ "type": "transform", "input": "clip", "transform": {fade} }} }},
             {{ "id": "all", "op": {{ "type": "merge", "layers": [ {{ "input": "earlier" }}, {{ "input": "plain" }} ] }} }}
           ], "output": "all" }}"#
    );
    let unreached = |compositions: &str| {
        lint_of(compositions)
            .into_iter()
            .filter_map(|issue| match issue {
                crate::LintIssue::UnreachedKeyframe { owner, time, .. } => Some((owner, time)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let early_key_of = |composition: &str, node: &str| {
        (
            crate::LintOwner::CompositionNode {
                composition: composition_id(composition),
                node: node_id(node),
            },
            MediaTime(-48_000),
        )
    };
    assert_eq!(unreached(&look), [early_key_of("look", "plain")]);

    let fading = |id: &str| {
        format!(
            r#"{{ "id": "{id}", "nodes": [
                 {{ "id": "still", "op": {{ "type": "media", "source_id": "video" }} }},
                 {{ "id": "moved", "op": {{ "type": "transform", "input": "still", "transform": {fade} }} }}
               ], "output": "moved" }}"#
        )
    };
    let through_groups = format!(
        r#"{{ "id": "look", "nodes": [
             {{ "id": "shifted", "op": {{ "type": "group", "composition": "read-earlier" }} }},
             {{ "id": "earlier", "op": {{ "type": "time_offset", "input": "shifted", "offset": -60000 }} }},
             {{ "id": "unshifted", "op": {{ "type": "group", "composition": "read-now" }} }},
             {{ "id": "all", "op": {{ "type": "merge", "layers": [ {{ "input": "earlier" }}, {{ "input": "unshifted" }} ] }} }}
           ], "output": "all" }}, {}, {}"#,
        fading("read-earlier"),
        fading("read-now")
    );
    assert_eq!(
        unreached(&through_groups),
        [early_key_of("read-now", "moved")]
    );

    let noise = |id: &str| {
        format!(
            r#"{{ "id": "{id}", "op": {{ "type": "generator", "generator": {{ "type": "effect", "effect": {{
                 "id": "alpha2.generator.fractal-noise", "version": 1, "params": {{
                   "evolution": {{ "mode": "keyframes", "keyframes": [
                     {{ "time": -48000, "value": {{ "type": "float", "value": 0 }}, "interpolation": {{ "type": "linear" }} }},
                     {{ "time": 0, "value": {{ "type": "float", "value": 90 }}, "interpolation": {{ "type": "hold" }} }} ] }} }} }} }} }} }}"#
        )
    };
    let generators = format!(
        r#"{{ "id": "look", "nodes": [ {}, {},
             {{ "id": "earlier", "op": {{ "type": "time_offset", "input": "evolving", "offset": -60000 }} }},
             {{ "id": "all", "op": {{ "type": "merge", "layers": [ {{ "input": "earlier" }}, {{ "input": "plain" }} ] }} }}
           ], "output": "all" }}"#,
        noise("evolving"),
        noise("plain")
    );
    assert_eq!(unreached(&generators), [early_key_of("look", "plain")]);
}
