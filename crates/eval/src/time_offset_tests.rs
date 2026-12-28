use super::*;
use crate::{ActiveIndex, SourceRead, evaluate, frame_needs, picture_source_time};
use alpha2_model::{MediaSource, Project};
use alpha2_time::{FrameRate, TimeRange};

const CLIP: &str = r#"{ "id": "clip", "op": { "type": "clip" } }"#;

const FORWARD: &str = r#""timeline_range": { "start": 120000, "end": 240000 },
    "source_range": { "start": 600000, "end": 720000 }, "composition": { "id": "look" }"#;

fn offset(id: &str, input: &str, ticks: i64) -> String {
    format!(
        r#"{{ "id": "{id}", "op": {{ "type": "time_offset", "input": "{input}", "offset": {ticks} }} }}"#
    )
}

fn media(id: &str, source: &str, start: i64) -> String {
    format!(
        r#"{{ "id": "{id}", "op": {{ "type": "media", "source_id": "{source}", "start": {start} }} }}"#
    )
}

fn transform(id: &str, input: &str) -> String {
    format!(r#"{{ "id": "{id}", "op": {{ "type": "transform", "input": "{input}" }} }}"#)
}

fn merge(id: &str, inputs: &[&str]) -> String {
    let layers = inputs
        .iter()
        .map(|input| format!(r#"{{ "input": "{input}" }}"#))
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{ "id": "{id}", "op": {{ "type": "merge", "layers": [{layers}] }} }}"#)
}

fn look(nodes: &[&str], output: &str) -> String {
    format!(
        r#"{{ "id": "look", "nodes": [{}], "output": "{output}" }}"#,
        nodes.join(",")
    )
}

fn project_of(compositions: &str, source: &str, clip: &str) -> Project {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 16, "height": 16, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "main", "kind": "video", "locator": "asset://main" }},
            {{ "id": "other", "kind": "video", "locator": "asset://other" }},
            {{ "id": "fill", "kind": "generated", "generator": {{ "type": "fill", "paint": {{
                "type": "solid", "color": {{ "red": 1, "green": 0, "blue": 0, "alpha": 1 }} }} }} }},
            {{ "id": "card", "kind": "composition", "composition": "card" }}
          ],
          "compositions": [
            {compositions},
            {{ "id": "card", "nodes": [ {still} ], "output": "still" }}
          ],
          "timeline": {{ "tracks": [ {{ "id": "v", "name": "V", "kind": "video", "clips": [
            {{ "id": "clip", "source_id": "{source}", {clip} }} ] }} ] }}
        }}"#,
        still = media("still", "other", 7_000),
    );
    Project::from_json(&json).expect("a valid project")
}

fn project(nodes: &[&str], output: &str) -> Project {
    project_of(&look(nodes, output), "main", FORWARD)
}

fn plan_of(project: &Project) -> CompositionPlan {
    plan_composition(
        &project.compositions[0],
        &project.compositions,
        &project.sources,
        (project.settings.width, project.settings.height),
    )
    .expect("a complete graph")
}

fn unvalidated(compositions: &str) -> Result<CompositionPlan, PlanError> {
    let compositions: Vec<Composition> =
        serde_json::from_str(&format!("[{compositions}]")).expect("compositions");
    let sources = [MediaSource::new(
        SourceId::new("other").expect("non-empty"),
        "asset://other",
        MediaKind::Video,
    )];
    plan_composition(&compositions[0], &compositions, &sources, (16, 16))
}

fn steps(plan: &CompositionPlan) -> Vec<(&str, i64)> {
    let late = MediaTime(1_000_000);
    plan.steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let shift = plan.step_time(index, late).ticks() - late.ticks();
            (step.node.as_str(), shift)
        })
        .collect()
}

fn needs(project: &Project, time: i64) -> Vec<(String, i64, Option<String>)> {
    let index = ActiveIndex::build(project).expect("indexed");
    frame_needs(project, &index, MediaTime(time))
        .expect("evaluates")
        .into_iter()
        .map(|need| {
            assert_eq!(need.clip_id.as_str(), "clip");
            (
                need.source_id.to_string(),
                need.media_time.ticks(),
                need.reader.map(|reader| reader.to_string()),
            )
        })
        .collect()
}

fn need(source: &str, time: i64, reader: Option<&str>) -> (String, i64, Option<String>) {
    (source.to_owned(), time, reader.map(str::to_owned))
}

#[test]
fn an_offset_plans_its_input_again_at_the_shifted_time() {
    let project = project(
        &[
            &merge("both", &["soft", "earlier"]),
            &offset("earlier", "soft", -8_000),
            &transform("soft", "dot"),
            &media("dot", "other", 1_000),
        ],
        "both",
    );
    let plan = plan_of(&project);
    assert_eq!(
        steps(&plan),
        [
            ("dot", 0),
            ("soft", 0),
            ("earlier/dot", -8_000),
            ("earlier/soft", -8_000),
            ("both", 0)
        ]
    );
    assert_eq!(plan.output, 4);
    let StepOp::Merge { layers } = &plan.steps[4].op else {
        panic!("a merge");
    };
    assert_eq!(
        layers.iter().map(|layer| layer.input).collect::<Vec<_>>(),
        [1, 3]
    );
    let StepOp::Transform { input, .. } = &plan.steps[3].op else {
        panic!("a transform");
    };
    assert_eq!(*input, 2);
    assert_eq!(plan.steps[3].time(MediaTime(60_000)), MediaTime(52_000));
    let dot = NodeId::new("dot").expect("non-empty");
    assert_eq!(plan.media_start(1, &dot), Some(MediaTime(1_000)));
    assert_eq!(plan.media_start(3, &dot), Some(MediaTime(1_000)));
}

#[test]
fn a_node_read_with_and_without_an_offset_is_two_steps() {
    let project = project(
        &[
            CLIP,
            &offset("earlier", "clip", -8_000),
            &merge("both", &["earlier", "clip"]),
        ],
        "both",
    );
    let plan = plan_of(&project);
    assert_eq!(
        plan.steps
            .iter()
            .map(|step| (step.node.as_str(), &step.op))
            .collect::<Vec<_>>()[..2],
        [
            (
                "earlier/clip",
                &StepOp::ShiftedClip {
                    shift: MediaTime(-8_000)
                }
            ),
            ("clip", &StepOp::Clip),
        ]
    );
    assert!(plan.uses_clip());
    assert_eq!(
        plan.shifted_clips().collect::<Vec<_>>(),
        [(0, MediaTime(-8_000))]
    );

    let only_shifted = self::project(&[CLIP, &offset("earlier", "clip", -8_000)], "earlier");
    let plan = plan_of(&only_shifted);
    assert_eq!(steps(&plan), [("earlier/clip", -8_000)]);
    assert!(!plan.uses_clip());
}

#[test]
fn offsets_nest_and_add() {
    let chained = project(
        &[
            CLIP,
            &merge("pair", &["clip", "dot"]),
            &media("dot", "other", 1_000),
            &offset("later", "pair", 3_000),
            &offset("much-later", "later", 5_000),
        ],
        "much-later",
    );
    let chained = plan_of(&chained);
    assert_eq!(
        steps(&chained),
        [
            ("much-later/later/clip", 8_000),
            ("much-later/later/dot", 8_000),
            ("much-later/later/pair", 8_000),
        ]
    );
    let once = project(
        &[
            CLIP,
            &merge("pair", &["clip", "dot"]),
            &media("dot", "other", 1_000),
            &offset("later", "pair", 8_000),
        ],
        "later",
    );
    let once = plan_of(&once);
    assert_eq!(
        chained
            .steps
            .iter()
            .map(|step| (&step.op, step.offset))
            .collect::<Vec<_>>(),
        once.steps
            .iter()
            .map(|step| (&step.op, step.offset))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        chained.steps[0].op,
        StepOp::ShiftedClip {
            shift: MediaTime(8_000)
        }
    );

    let there_and_back = project(
        &[
            CLIP,
            &offset("there", "clip", 4_000),
            &offset("back", "there", -4_000),
        ],
        "back",
    );
    let plan = plan_of(&there_and_back);
    assert_eq!(steps(&plan), [("back/there/clip", 0)]);
    assert_eq!(plan.steps[0].op, StepOp::Clip);
    assert!(plan.uses_clip());
}

#[test]
fn an_offset_shifts_what_a_group_and_a_composition_source_draw() {
    let grouped = format!(
        "{}, {}",
        look(
            &[
                CLIP,
                r#"{ "id": "framed", "op": { "type": "group", "composition": "frame", "inputs": ["clip"] } }"#,
                &offset("earlier", "framed", -8_000),
                &media("title", "card", 2_000),
                &offset("later", "title", 4_000),
                &merge("all", &["earlier", "later"]),
            ],
            "all"
        ),
        r#"{ "id": "frame", "inputs": ["image"], "nodes": [
             { "id": "in", "op": { "type": "group_input", "index": 0 } },
             { "id": "moved", "op": { "type": "transform", "input": "in" } } ], "output": "moved" }"#
    );
    let plan = plan_of(&project_of(&grouped, "main", FORWARD));
    assert_eq!(
        steps(&plan),
        [
            ("earlier/clip", -8_000),
            ("earlier/framed/moved", -8_000),
            ("later/title/still", 6_000),
            ("all", 0),
        ]
    );
    assert_eq!(
        plan.steps[0].op,
        StepOp::ShiftedClip {
            shift: MediaTime(-8_000)
        }
    );
    let StepOp::Transform { input, .. } = &plan.steps[1].op else {
        panic!("a transform");
    };
    assert_eq!(*input, 0);
}

#[test]
fn a_bypassed_offset_is_its_input_unshifted() {
    let bypassed = r#"{ "id": "earlier", "bypass": true, "op": { "type": "time_offset", "input": "clip", "offset": -8000 } }"#;
    let project = project(&[CLIP, bypassed, &transform("moved", "earlier")], "moved");
    let plan = plan_of(&project);
    assert_eq!(steps(&plan), [("clip", 0), ("moved", 0)]);
    assert_eq!(plan.steps[0].op, StepOp::Clip);
    assert!(plan.shifted_clips().next().is_none());
}

#[test]
fn a_shifted_media_step_needs_its_source_at_the_shifted_time_with_its_own_reader() {
    let project = project(
        &[
            &media("dot", "other", 1_000),
            &offset("earlier", "dot", -8_000),
            &offset("later", "dot", 4_000),
            &merge("all", &["dot", "earlier", "later"]),
        ],
        "all",
    );
    assert_eq!(
        needs(&project, 180_000),
        [
            need("other", 61_000, Some("dot")),
            need("other", 53_000, Some("earlier/dot")),
            need("other", 65_000, Some("later/dot")),
        ]
    );
    let index = ActiveIndex::build(&project).expect("indexed");
    let whole = TimeRange::new(MediaTime(0), MediaTime(360_000)).expect("ordered");
    assert_eq!(index.peak_source_reads(whole, |_| true), 3);
}

fn echo() -> String {
    look(
        &[
            CLIP,
            &offset("earlier", "clip", -8_000),
            &merge("both", &["earlier", "clip"]),
        ],
        "both",
    )
}

#[test]
fn a_shifted_clip_step_needs_the_clips_source_through_the_time_map() {
    let forward = project_of(&echo(), "main", FORWARD);
    assert_eq!(
        needs(&forward, 180_000),
        [
            need("main", 660_000, None),
            need("main", 652_000, Some("earlier/clip")),
        ]
    );
    let index = ActiveIndex::build(&forward).expect("indexed");
    let whole = TimeRange::new(MediaTime(0), MediaTime(360_000)).expect("ordered");
    assert_eq!(index.peak_source_reads(whole, |_| true), 2);
    let clip_range = TimeRange::new(MediaTime(120_000), MediaTime(240_000)).expect("ordered");
    let read = |reader: Option<&str>| SourceRead {
        source_id: SourceId::new("main").expect("non-empty"),
        clip_id: alpha2_model::ClipId::new("clip").expect("non-empty"),
        reader: reader.map(|reader| NodeId::new(reader).expect("non-empty")),
        span: clip_range,
        pictures: 1,
    };
    assert_eq!(
        index.source_reads(whole, |_| true),
        [read(None), read(Some("earlier/clip"))]
    );
    assert_eq!(
        index.peak_source_reads(whole, |source| source.as_str() == "other"),
        0
    );

    let timeline = TimeRange::new(MediaTime(120_000), MediaTime(240_000)).expect("ordered");
    let rate = FrameRate::new(30, 1).expect("rate");
    for (map, source_end) in [
        (r#"{ "type": "reverse" }"#, 720_000),
        (r#"{ "type": "loop", "mode": "repeat" }"#, 630_000),
        (r#"{ "type": "loop", "mode": "ping_pong" }"#, 630_000),
        (r#"{ "type": "freeze", "source_time": 610000 }"#, 720_000),
    ] {
        let clip = format!(
            r#""timeline_range": {{ "start": 120000, "end": 240000 }},
               "source_range": {{ "start": 600000, "end": {source_end} }},
               "composition": {{ "id": "look" }}, "time_map": {map}"#
        );
        let project = project_of(&echo(), "main", &clip);
        let mapped = &project.timeline.tracks[0].clips[0].time_map;
        let source = TimeRange::new(MediaTime(600_000), MediaTime(source_end)).expect("ordered");
        let shown = |time: i64| {
            picture_source_time(timeline, source, mapped, rate, MediaTime(time))
                .expect("mapped")
                .ticks()
        };
        let mut expected = vec![need("main", shown(180_000), None)];
        if shown(172_000) != shown(180_000) {
            expected.push(need("main", shown(172_000), Some("earlier/clip")));
        }
        assert_eq!(needs(&project, 180_000), expected, "{map}");
    }

    for (scale, shifted) in [
        (r#"{ "num": 2, "den": 1 }"#, 656_000),
        (r#"{ "num": 1, "den": 3 }"#, 636_000),
        (r#"{ "num": 3, "den": 1 }"#, 657_334),
    ] {
        let clip = format!(
            r#""timeline_range": {{ "start": 120000, "end": 240000 }},
               "source_range": {{ "start": 600000, "end": 720000 }},
               "composition": {{ "id": "look", "scale": {scale} }}"#
        );
        assert_eq!(
            needs(&project_of(&echo(), "main", &clip), 180_000),
            [
                need("main", 660_000, None),
                need("main", shifted, Some("earlier/clip")),
            ],
            "{scale}"
        );
    }
}

#[test]
fn a_shifted_clip_step_outside_the_clip_needs_nothing() {
    let later = look(
        &[
            CLIP,
            &offset("earlier", "clip", -8_000),
            &offset("later", "clip", 8_000),
            &merge("all", &["earlier", "clip", "later"]),
        ],
        "all",
    );
    let project = project_of(&later, "main", FORWARD);
    assert_eq!(
        needs(&project, 124_000),
        [
            need("main", 604_000, None),
            need("main", 612_000, Some("later/clip")),
        ]
    );
    assert_eq!(
        needs(&project, 128_000),
        [
            need("main", 608_000, None),
            need("main", 600_000, Some("earlier/clip")),
            need("main", 616_000, Some("later/clip")),
        ]
    );
    assert_eq!(
        needs(&project, 236_000),
        [
            need("main", 716_000, None),
            need("main", 708_000, Some("earlier/clip")),
        ]
    );
    let index = ActiveIndex::build(&project).expect("indexed");
    let frame = evaluate(&project, &index, MediaTime(124_000)).expect("evaluates");
    let composition = frame.visual[0].composition.expect("a composition");
    assert_eq!(
        composition.shifted_clips().collect::<Vec<_>>(),
        [(0, None), (2, Some(MediaTime(612_000)))]
    );
    assert_eq!(
        composition.shifted_clip_time(MediaTime(-4_000)),
        Some(MediaTime(600_000))
    );
    assert_eq!(composition.shifted_clip_time(MediaTime(-4_001)), None);
    assert_eq!(
        ActiveComposition::new(composition.plan(), composition.time())
            .shifted_clip_time(MediaTime::ZERO),
        None
    );
}

#[test]
fn a_shifted_clip_of_a_generated_source_needs_no_frame() {
    let generated = r#""timeline_range": { "start": 120000, "end": 240000 },
        "source_range": { "start": 0, "end": 120000 }, "composition": { "id": "look" }"#;
    let project = project_of(&echo(), "fill", generated);
    assert_eq!(needs(&project, 180_000), []);
    let index = ActiveIndex::build(&project).expect("indexed");
    let frame = evaluate(&project, &index, MediaTime(180_000)).expect("evaluates");
    let clip = &frame.visual[0];
    assert!(!clip.has_host_picture());
    assert_eq!(
        clip.composition
            .expect("a composition")
            .shifted_clips()
            .collect::<Vec<_>>(),
        [(0, Some(MediaTime(52_000)))]
    );
    let whole = TimeRange::new(MediaTime(0), MediaTime(360_000)).expect("ordered");
    assert_eq!(index.peak_source_reads(whole, |_| true), 0);
}

fn ladder(levels: usize) -> String {
    let mut nodes = vec![media("both0", "other", 0)];
    for level in 1..=levels {
        let below = format!("both{}", level - 1);
        let (left, right) = (format!("left{level}"), format!("right{level}"));
        nodes.push(offset(&left, &below, 4_000));
        nodes.push(offset(&right, &below, -4_000));
        nodes.push(merge(&format!("both{level}"), &[&left, &right]));
    }
    format!(
        r#"{{ "id": "look", "nodes": [{}], "output": "both{levels}" }}"#,
        nodes.join(",")
    )
}

#[test]
fn the_plan_budget_counts_shifted_steps() {
    let plan = unvalidated(&ladder(5)).expect("within the budget");
    assert_eq!(plan.steps.len(), 32 + 31);
    assert_eq!(unvalidated(&ladder(17)), Err(PlanError::TooLarge));

    let mut budget = PlanBudget::new(4_096);
    let compositions: Vec<Composition> =
        serde_json::from_str(&format!("[{}]", ladder(5))).expect("compositions");
    let lookup = Lookup::new(&compositions, &[], (16, 16));
    assert_eq!(
        plan_composition_within(&compositions[0], &lookup, &mut budget),
        Err(PlanError::TooLarge)
    );
    assert!(budget.exceeded());
}

#[test]
fn the_planner_stops_at_the_depth_validation_allows_for_offsets() {
    let chain = |offsets: usize| {
        let mut nodes = vec![media("n0", "other", 0)];
        for index in 1..=offsets {
            nodes.push(offset(
                &format!("n{index}"),
                &format!("n{}", index - 1),
                4_000,
            ));
        }
        format!(
            r#"{{ "id": "look", "nodes": [{}], "output": "n{offsets}" }}"#,
            nodes.join(",")
        )
    };
    let deepest = unvalidated(&chain(alpha2_model::MAX_COMPOSITION_DEPTH - 1)).expect("planned");
    assert_eq!(deepest.steps.len(), 1);
    assert_eq!(deepest.steps[0].offset, MediaTime(63 * 4_000));
    assert!(matches!(
        unvalidated(&chain(alpha2_model::MAX_COMPOSITION_DEPTH)),
        Err(PlanError::NestedTooDeep { node }) if node.as_str().ends_with("/n1")
    ));
}

#[test]
fn a_group_input_under_an_offset_is_unbound_and_an_unconnected_offset_is_missing_its_input() {
    let trail = r#"{ "id": "look", "nodes": [
          { "id": "dot", "op": { "type": "media", "source_id": "other" } },
          { "id": "trail", "op": { "type": "group", "composition": "trail", "inputs": ["dot"] } }
        ], "output": "trail" },
        { "id": "trail", "inputs": ["image"], "nodes": [
          { "id": "in", "op": { "type": "group_input", "index": 0 } },
          { "id": "earlier", "op": { "type": "time_offset", "input": "in", "offset": -8000 } }
        ], "output": "earlier" }"#;
    assert_eq!(
        unvalidated(trail),
        Err(PlanError::UnboundGroupInput {
            node: NodeId::new("trail/earlier/in").expect("non-empty")
        })
    );
    let unconnected = r#"{ "id": "look", "nodes": [
          { "id": "earlier", "op": { "type": "time_offset", "offset": -8000 } } ], "output": "earlier" }"#;
    assert_eq!(
        unvalidated(unconnected),
        Err(PlanError::MissingInput {
            node: NodeId::new("earlier").expect("non-empty"),
            input: "input".into()
        })
    );
    let inside = r#"{ "id": "look", "nodes": [
          { "id": "moved", "op": { "type": "transform" } },
          { "id": "earlier", "op": { "type": "time_offset", "input": "moved", "offset": -8000 } }
        ], "output": "earlier" }"#;
    assert_eq!(
        unvalidated(inside),
        Err(PlanError::MissingInput {
            node: NodeId::new("earlier/moved").expect("non-empty"),
            input: "input".into()
        })
    );
}

#[test]
fn a_generator_effect_clip_read_only_through_an_offset_draws_its_effect() {
    let effect_source = |nodes: &[&str], output: &str| {
        let json = serde_json::to_string(&project_of(
            &look(nodes, output),
            "fill",
            r#""timeline_range": { "start": 120000, "end": 240000 },
               "source_range": { "start": 0, "end": 120000 }, "composition": { "id": "look" }"#,
        ))
        .expect("serializes")
        .replace(
            r#""generator":{"type":"fill","paint":{"type":"solid","color":{"red":1.0,"green":0.0,"blue":0.0,"alpha":1.0}}}"#,
            r#""generator":{"type":"effect","effect":{"id":"test.board","version":1}}"#,
        );
        Project::from_json(&json).expect("a valid project")
    };
    let drawn = |project: &Project| {
        ActiveIndex::build(project)
            .expect("indexed")
            .effects()
            .map(|effect| effect.id.clone())
            .collect::<Vec<_>>()
    };
    let shifted = effect_source(&[CLIP, &offset("earlier", "clip", -8_000)], "earlier");
    assert_eq!(drawn(&shifted), ["test.board"]);
    assert!(plan_of(&shifted).draws_clip());
    assert!(!plan_of(&shifted).uses_clip());
    assert_eq!(needs(&shifted, 180_000), []);
    let unread = effect_source(&[CLIP, &media("dot", "other", 0)], "dot");
    assert_eq!(drawn(&unread), Vec::<String>::new());
    assert!(!plan_of(&unread).draws_clip());
}
