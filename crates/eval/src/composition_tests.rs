use super::*;
use crate::{ActiveIndex, EvalError, FrameNeed, SourceRead, evaluate, frame_needs};
use alpha2_model::{
    ClipComposition, CompositionNode, MediaSource, MergeLayer, NodeOp, Project, ProjectId,
    ProjectSettings, TimeMap, TimeScale, Track, TrackId, TrackKind, Vec2,
};
use alpha2_time::{FrameRate, TimeRange};
use std::collections::BTreeMap;

fn node_id(value: &str) -> NodeId {
    NodeId::new(value).expect("non-empty")
}

fn node(id: &str, op: NodeOp) -> CompositionNode {
    CompositionNode::new(node_id(id), op)
}

fn effect(input: &str) -> NodeOp {
    NodeOp::Effect {
        input: Some(node_id(input)),
        inputs: BTreeMap::new(),
        effect: ClipEffect {
            id: "test.blur".into(),
            version: 1,
            params: BTreeMap::new(),
            resources: BTreeMap::new(),
        },
    }
}

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

fn composition(nodes: Vec<CompositionNode>, output: &str) -> Composition {
    Composition {
        id: CompositionId::new("g").expect("non-empty"),
        nodes,
        output: Some(node_id(output)),
        inputs: Vec::new(),
        controls: Vec::new(),
    }
}

/// One video clip over 1000..2000 reading its source from 5000, shown through `composition`.
fn project(composition: Composition) -> Project {
    let source = |id: &str| SourceId::new(id).expect("non-empty");
    let mut track = Track::new(TrackId::new("v").expect("id"), "v", TrackKind::Video);
    let mut clip = alpha2_model::Clip::new(
        alpha2_model::ClipId::new("clip").expect("id"),
        source("main"),
        range(1_000, 2_000),
        range(5_000, 6_000),
    );
    clip.composition = Some(ClipComposition::new(composition.id.clone()));
    track.clips.push(clip);
    let mut project = Project::new(
        ProjectId::new("p").expect("id"),
        "p",
        ProjectSettings::new(16, 16, FrameRate::new(24, 1).expect("rate"), 48_000)
            .expect("settings"),
    );
    project.sources = vec![
        MediaSource::new(source("main"), "asset://main", MediaKind::Video),
        MediaSource::new(source("other"), "asset://other", MediaKind::Video),
        MediaSource::generated(
            source("fill"),
            Generator::Fill {
                paint: alpha2_model::Paint::Solid {
                    color: alpha2_model::Rgba::new(1.0, 0.0, 0.0, 1.0),
                },
            },
        ),
    ];
    project.compositions = vec![composition];
    project.timeline.tracks.push(track);
    project.validate().expect("valid project");
    project
}

fn plan(project: &Project) -> Result<CompositionPlan, PlanError> {
    plan_composition(
        &project.compositions[0],
        &project.compositions,
        &project.sources,
        (project.settings.width, project.settings.height),
    )
}

fn step_nodes(plan: &CompositionPlan) -> Vec<&str> {
    plan.steps.iter().map(|step| step.node.as_str()).collect()
}

#[test]
fn steps_follow_dependencies_draw_shared_inputs_once_and_skip_the_unreached() {
    let project = project(composition(
        vec![
            node(
                "merge",
                NodeOp::Merge {
                    layers: vec![
                        MergeLayer::new(Some(node_id("blur"))),
                        MergeLayer::new(Some(node_id("sharp"))),
                    ],
                },
            ),
            node("sharp", effect("clip")),
            node("blur", effect("clip")),
            node("clip", NodeOp::Clip {}),
            node("loose", effect("nowhere-near")),
        ]
        .into_iter()
        // The loose node's input must name a node; point it at the merge.
        .map(|mut node| {
            if node.id.as_str() == "loose" {
                node.op = effect("merge");
            }
            node
        })
        .collect(),
        "merge",
    ));
    let plan = plan(&project).expect("a complete graph");
    assert_eq!(step_nodes(&plan), ["clip", "blur", "sharp", "merge"]);
    assert_eq!(plan.output, 3);
    let StepOp::Merge { layers } = &plan.steps[3].op else {
        panic!("a merge");
    };
    assert_eq!(
        layers.iter().map(|layer| layer.input).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(plan.uses_clip());
}

#[test]
fn a_bypassed_node_is_its_pass_through_input_and_needs_nothing_else() {
    let mut matte = node(
        "matte",
        NodeOp::Matte {
            input: Some(node_id("blur")),
            matte: None,
            mode: MatteMode::Alpha,
        },
    );
    matte.bypass = true;
    let mut blur = node("blur", effect("clip"));
    blur.bypass = true;
    let project = project(composition(
        vec![node("clip", NodeOp::Clip {}), blur, matte],
        "matte",
    ));
    let plan = plan(&project).expect("the unconnected matte input is not needed");
    assert_eq!(step_nodes(&plan), ["clip"]);
    assert_eq!(plan.output, 0);
}

#[test]
fn a_key_mix_plans_its_mask_only_when_connected_and_bypasses_to_its_backdrop() {
    let key_mix = |mask: Option<&str>| {
        node(
            "mix",
            NodeOp::KeyMix {
                backdrop: Some(node_id("clip")),
                input: Some(node_id("blur")),
                mask: mask.map(node_id),
                opacity: alpha2_model::Animated::Constant { value: 0.5 },
            },
        )
    };
    let nodes = |mix: CompositionNode| {
        vec![
            node("clip", NodeOp::Clip {}),
            node("blur", effect("clip")),
            node(
                "cover",
                NodeOp::Media {
                    source_id: SourceId::new("other").expect("non-empty"),
                    start: MediaTime::ZERO,
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            ),
            mix,
        ]
    };
    let masked = plan(&project(composition(nodes(key_mix(Some("cover"))), "mix")))
        .expect("a masked key mix");
    assert_eq!(step_nodes(&masked), ["clip", "blur", "cover", "mix"]);
    assert_eq!(
        masked.steps[3].op,
        StepOp::KeyMix {
            backdrop: 0,
            input: 1,
            mask: Some(2),
            opacity: alpha2_model::Animated::Constant { value: 0.5 },
        }
    );
    let unmasked =
        plan(&project(composition(nodes(key_mix(None)), "mix"))).expect("an unmasked key mix");
    assert_eq!(step_nodes(&unmasked), ["clip", "blur", "mix"]);
    assert!(matches!(
        unmasked.steps[2].op,
        StepOp::KeyMix { mask: None, .. }
    ));
    let mut bypassed = key_mix(Some("cover"));
    bypassed.bypass = true;
    let bypassed = plan(&project(composition(nodes(bypassed), "mix"))).expect("bypassed");
    assert_eq!(step_nodes(&bypassed), ["clip"]);
    assert_eq!(bypassed.output, 0);
}

#[test]
fn an_incomplete_output_fails_only_the_frames_that_show_it() {
    let mut project = project(composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node(
                "wipe",
                NodeOp::Transition {
                    from: Some(node_id("clip")),
                    to: None,
                    effect: ClipEffect {
                        id: "alpha2.transition.fade".into(),
                        version: 1,
                        params: BTreeMap::new(),
                        resources: BTreeMap::new(),
                    },
                    progress: alpha2_model::Animated::Constant { value: 0.5 },
                },
            ),
        ],
        "wipe",
    ));
    assert_eq!(
        plan(&project),
        Err(PlanError::MissingInput {
            node: node_id("wipe"),
            input: "to".into(),
        })
    );
    let index = ActiveIndex::build(&project).expect("an incomplete graph still indexes");
    // An export can ask before its first frame; a range before the clip lists nothing.
    assert_eq!(index.plan_errors(range(0, 999)), []);
    assert!(matches!(
        index.plan_errors(range(0, 5_000)).as_slice(),
        [EvalError::IncompleteComposition {
            reason: PlanError::MissingInput { .. },
            ..
        }]
    ));
    assert!(!index.plans_too_large());
    evaluate(&project, &index, MediaTime(999)).expect("the clip is not shown yet");
    assert!(matches!(
        evaluate(&project, &index, MediaTime(1_000)),
        Err(EvalError::IncompleteComposition { .. })
    ));

    project.compositions[0].output = None;
    let index = ActiveIndex::build(&project).expect("indexes");
    assert!(matches!(
        evaluate(&project, &index, MediaTime(1_500)),
        Err(EvalError::IncompleteComposition {
            reason: PlanError::NoOutput,
            ..
        })
    ));
}

#[test]
fn composition_time_moves_with_the_clip_and_follows_offset_and_scale() {
    let mut project = project(composition(
        vec![node("clip", NodeOp::Clip {}), node("blur", effect("clip"))],
        "blur",
    ));
    let local = |project: &Project, time: i64| {
        let index = ActiveIndex::build(project).expect("indexes");
        evaluate(project, &index, MediaTime(time))
            .expect("evaluates")
            .visual[0]
            .composition
            .expect("a composition")
            .time()
    };
    assert_eq!(local(&project, 1_250), MediaTime(250));
    project.timeline.tracks[0].clips[0].timeline_range = range(3_000, 4_000);
    assert_eq!(local(&project, 3_250), MediaTime(250));
    let reference = project.timeline.tracks[0].clips[0]
        .composition
        .as_mut()
        .expect("a reference");
    reference.offset = MediaTime(100);
    reference.scale = TimeScale { num: 1, den: 2 };
    assert_eq!(local(&project, 3_251), MediaTime(225));
    for time_map in [
        TimeMap::Reverse,
        TimeMap::Freeze {
            source_time: MediaTime(5_500),
        },
    ] {
        project.timeline.tracks[0].clips[0].time_map = time_map;
        assert_eq!(local(&project, 3_000), MediaTime(100));
    }
}

#[test]
fn frame_needs_follow_what_the_output_draws() {
    let media = |id: &str, source: &str, start: i64| {
        node(
            id,
            NodeOp::Media {
                source_id: SourceId::new(source).expect("id"),
                start: MediaTime(start),
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        )
    };
    let merge = |inputs: &[&str]| NodeOp::Merge {
        layers: inputs
            .iter()
            .map(|input| MergeLayer::new(Some(node_id(input))))
            .collect(),
    };
    let project = project(composition(
        vec![
            media("early", "other", 0),
            media("late", "other", 40_000),
            media("fill", "fill", 0),
            node("clip", NodeOp::Clip {}),
            node("out", merge(&["fill", "early", "late"])),
        ],
        "out",
    ));
    let plan = plan(&project).expect("complete");
    assert!(matches!(plan.steps[0].op, StepOp::Generator { .. }));
    assert!(!plan.uses_clip());
    let index = ActiveIndex::build(&project).expect("indexes");
    let needs = frame_needs(&project, &index, MediaTime(1_250)).expect("needs");
    let clip = alpha2_model::ClipId::new("clip").expect("id");
    let other = SourceId::new("other").expect("id");
    // Each media step reads with its own cursor.
    assert_eq!(
        needs,
        [
            FrameNeed {
                clip_id: clip.clone(),
                reader: Some(node_id("early")),
                source_id: other.clone(),
                media_time: MediaTime(250),
                following: false,
                reduction: 1,
                covers: false,
            },
            FrameNeed {
                clip_id: clip,
                reader: Some(node_id("late")),
                source_id: other,
                media_time: MediaTime(40_250),
                following: false,
                reduction: 1,
                covers: false,
            },
        ]
    );
    let frame = evaluate(&project, &index, MediaTime(1_250)).expect("evaluates");
    assert!(!frame.visual[0].needs_source());
}

#[test]
fn a_media_node_holds_its_first_frame_at_negative_composition_time() {
    for start in [40_000, 0] {
        let mut project = project(composition(
            vec![node(
                "read",
                NodeOp::Media {
                    source_id: SourceId::new("other").expect("id"),
                    start: MediaTime(start),
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            )],
            "read",
        ));
        project.timeline.tracks[0].clips[0]
            .composition
            .as_mut()
            .expect("a reference")
            .offset = MediaTime(-20_000);
        project.validate().expect("valid project");
        let index = ActiveIndex::build(&project).expect("indexes");
        let needs = frame_needs(&project, &index, MediaTime(1_000)).expect("needs");
        let times: Vec<_> = needs.iter().map(|need| need.media_time).collect();
        assert_eq!(times, [MediaTime(start)], "start {start}");
    }
}

fn reading_a_composition_source_early(time_map: Option<alpha2_model::NodeTimeMap>) -> Project {
    let mut title = Composition::new(CompositionId::new("title").expect("non-empty"));
    title.nodes = vec![
        node(
            "video",
            NodeOp::Media {
                source_id: SourceId::new("other").expect("non-empty"),
                start: MediaTime(100),
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        ),
        node("blur", effect("video")),
    ];
    title.output = Some(node_id("blur"));
    let start = if time_map.is_some() { 0 } else { 40_000 };
    let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
    project.compositions[0].nodes = vec![node(
        "title",
        NodeOp::Media {
            source_id: SourceId::new("title").expect("non-empty"),
            start: MediaTime(start),
            frame_interpolation: alpha2_model::FrameInterpolation::Hold,
            time_map,
        },
    )];
    project.compositions[0].output = Some(node_id("title"));
    project.compositions.push(title.clone());
    project.sources.push(MediaSource::composition(
        SourceId::new("title").expect("non-empty"),
        title.id,
    ));
    project.timeline.tracks[0].clips[0]
        .composition
        .as_mut()
        .expect("a reference")
        .offset = MediaTime(-20_000);
    project.validate().expect("valid project");
    project
}

#[test]
fn a_composition_source_holds_its_start_at_negative_composition_time() {
    let project = reading_a_composition_source_early(None);
    let index = ActiveIndex::build(&project).expect("indexes");
    let frame = evaluate(&project, &index, MediaTime(1_000)).expect("evaluates");
    let composition = frame.visual[0].composition.as_ref().expect("a composition");
    assert_eq!(composition.time(), MediaTime(-20_000));
    let plan = composition.plan();
    assert_eq!(step_nodes(plan), ["title/video", "title/blur"]);
    for step in 0..plan.steps.len() {
        assert_eq!(plan.step_time(step, composition.time()), MediaTime(40_000));
    }
    let needs = frame_needs(&project, &index, MediaTime(1_000)).expect("needs");
    let times: Vec<_> = needs.iter().map(|need| need.media_time).collect();
    assert_eq!(times, [MediaTime(40_100)]);
    let clock = plan
        .media_clock(0, &node_id("title"))
        .expect("the media node beside the step");
    assert_eq!(clock.source_time(composition.time()), MediaTime(40_000));
}

#[test]
fn a_time_mapped_composition_source_reads_its_map_at_negative_composition_time() {
    let key = |time: i64, source_time: i64| alpha2_model::TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation: alpha2_model::Interpolation::Linear,
    };
    let project = reading_a_composition_source_early(Some(alpha2_model::NodeTimeMap {
        keyframes: vec![key(-40_000, 30_000), key(0, 70_000)],
        before: alpha2_model::Extrapolation::Hold,
        after: alpha2_model::Extrapolation::Hold,
    }));
    let index = ActiveIndex::build(&project).expect("indexes");
    let needs = frame_needs(&project, &index, MediaTime(1_000)).expect("needs");
    let times: Vec<_> = needs.iter().map(|need| need.media_time).collect();
    assert_eq!(times, [MediaTime(50_100)]);
}

fn scattered_reads(reads: usize, interpolation: alpha2_model::FrameInterpolation) -> Project {
    use crate::evaluate::SCANNED_NEEDS;
    let mut nodes = (0..reads)
        .map(|read| {
            let frame = read % (2 * SCANNED_NEEDS);
            let source = if frame.is_multiple_of(3) {
                "main"
            } else {
                "other"
            };
            let start = i64::try_from(frame).expect("small") * 1_000;
            node(
                &format!("read{read}"),
                NodeOp::Media {
                    source_id: SourceId::new(source).expect("id"),
                    start: MediaTime(start),
                    frame_interpolation: interpolation,
                    time_map: None,
                },
            )
        })
        .collect::<Vec<_>>();
    let merge = |inputs: Vec<String>| NodeOp::Merge {
        layers: inputs
            .iter()
            .map(|input| MergeLayer::new(Some(node_id(input))))
            .collect(),
    };
    let groups = (0..reads)
        .collect::<Vec<_>>()
        .chunks(alpha2_model::MAX_MERGE_LAYERS)
        .map(|reads| reads.iter().map(|read| format!("read{read}")).collect())
        .collect::<Vec<Vec<_>>>();
    for (group, inputs) in groups.iter().enumerate() {
        nodes.push(node(&format!("group{group}"), merge(inputs.clone())));
    }
    nodes.push(node(
        "out",
        merge(
            (0..groups.len())
                .map(|group| format!("group{group}"))
                .collect(),
        ),
    ));
    project(composition(nodes, "out"))
}

fn needs_and_comparisons(project: &Project, time: MediaTime) -> (Vec<FrameNeed>, usize) {
    use crate::evaluate::{COMPARED, SCANNED_NEEDS};
    let index = ActiveIndex::build(project).expect("indexes");
    let frame = evaluate(project, &index, time).expect("evaluates");
    let composition = frame.visual[0].composition.as_ref().expect("a composition");
    let mut expected: Vec<FrameNeed> = Vec::new();
    for (step, source_id, media_time, interpolation) in composition.media() {
        if !expected
            .iter()
            .any(|need| need.source_id == *source_id && need.media_time == media_time)
        {
            expected.push(FrameNeed {
                clip_id: frame.visual[0].clip_id.clone(),
                reader: Some(composition.plan().steps[step].node.clone()),
                source_id: source_id.clone(),
                media_time,
                following: !interpolation.is_hold(),
                reduction: 1,
                covers: false,
            });
        }
    }
    assert_eq!(expected.len(), 2 * SCANNED_NEEDS);

    COMPARED.with(|compared| compared.set(0));
    let needs = frame_needs(project, &index, time).expect("needs");
    assert_eq!(needs, expected);
    (needs, COMPARED.with(std::cell::Cell::get))
}

#[test]
fn frame_needs_past_the_scanned_ones_are_found_through_the_set() {
    use crate::evaluate::SCANNED_NEEDS;
    let reads = 4 * SCANNED_NEEDS;
    let project = scattered_reads(reads, alpha2_model::FrameInterpolation::Hold);
    let (_, compared) = needs_and_comparisons(&project, MediaTime(1_250));
    assert!(
        compared <= reads * SCANNED_NEEDS,
        "{compared} comparisons for {reads} reads"
    );
}

#[test]
fn mixing_reads_past_the_scanned_needs_are_found_through_the_set() {
    use crate::evaluate::SCANNED_NEEDS;
    let reads = 4 * SCANNED_NEEDS;
    let project = scattered_reads(reads, alpha2_model::FrameInterpolation::Mix);
    let (needs, compared) = needs_and_comparisons(&project, MediaTime(1_250));
    assert!(needs.iter().all(|need| need.following));
    assert!(
        compared <= reads * SCANNED_NEEDS,
        "{compared} comparisons for {reads} reads"
    );
}

fn soften() -> Composition {
    let mut definition = Composition::new(CompositionId::new("soften").expect("non-empty"));
    definition.nodes = vec![
        node("in", NodeOp::GroupInput { index: 0 }),
        node("blur", effect("in")),
    ];
    definition.output = Some(node_id("blur"));
    definition.inputs = vec!["image".into()];
    definition.controls = vec![alpha2_model::CompositionControl {
        name: "softness".into(),
        node: node_id("blur"),
        param: "radius".into(),
    }];
    definition
}

fn radius(value: f32) -> alpha2_model::Animated<EffectValue> {
    alpha2_model::Animated::Constant {
        value: EffectValue::Float(value),
    }
}

#[test]
fn a_group_compiles_to_the_steps_its_nodes_would_inline() {
    let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
    project.compositions[0] = composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node(
                "first",
                NodeOp::Group {
                    composition: CompositionId::new("soften").expect("non-empty"),
                    inputs: vec![Some(node_id("clip"))],
                    controls: BTreeMap::from([("softness".to_owned(), radius(2.0))]),
                },
            ),
            node(
                "second",
                NodeOp::Group {
                    composition: CompositionId::new("soften").expect("non-empty"),
                    inputs: vec![Some(node_id("first"))],
                    controls: BTreeMap::new(),
                },
            ),
        ],
        "second",
    );
    project.compositions.push(soften());
    project.validate().expect("valid");
    let plan = plan(&project).expect("a complete graph");
    assert_eq!(step_nodes(&plan), ["clip", "first/blur", "second/blur"]);
    let radii = plan
        .steps
        .iter()
        .filter_map(|step| match &step.op {
            StepOp::Effect { input, effect, .. } => {
                Some((*input, effect.params.get("radius").cloned()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(radii, [(0, Some(radius(2.0))), (1, None)]);

    let mut alone = project.clone();
    alone.timeline.tracks[0].clips[0].composition = Some(ClipComposition::new(
        CompositionId::new("soften").expect("non-empty"),
    ));
    let index = ActiveIndex::build(&alone).expect("index");
    assert!(matches!(
        evaluate(&alone, &index, MediaTime(1_500)),
        Err(EvalError::IncompleteComposition {
            reason: PlanError::UnboundGroupInput { .. },
            ..
        })
    ));
}

#[test]
fn a_composition_source_draws_its_composition_at_the_source_time() {
    let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
    let mut title = Composition::new(CompositionId::new("title").expect("non-empty"));
    title.nodes = vec![node(
        "video",
        NodeOp::Media {
            source_id: SourceId::new("other").expect("non-empty"),
            start: MediaTime(100),
            frame_interpolation: alpha2_model::FrameInterpolation::Hold,
            time_map: None,
        },
    )];
    title.output = Some(node_id("video"));
    let mut wrapper = Composition::new(CompositionId::new("wrapper").expect("non-empty"));
    wrapper.nodes = vec![
        node(
            "title",
            NodeOp::Media {
                source_id: SourceId::new("title").expect("non-empty"),
                start: MediaTime(1_000),
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        ),
        node("blur", effect("title")),
    ];
    wrapper.output = Some(node_id("blur"));
    project
        .compositions
        .extend([title.clone(), wrapper.clone()]);
    project.sources.push(MediaSource::composition(
        SourceId::new("title").expect("non-empty"),
        title.id.clone(),
    ));
    project.sources.push(MediaSource::composition(
        SourceId::new("wrapped").expect("non-empty"),
        wrapper.id.clone(),
    ));
    project.timeline.tracks[0].clips[0].source_id = SourceId::new("wrapped").expect("non-empty");
    project.validate().expect("valid");
    let index = ActiveIndex::build(&project).expect("index");
    // At timeline 1500 the clip reads source time 5500.
    let frame = evaluate(&project, &index, MediaTime(1_500)).expect("frame");
    let clip = &frame.visual[0];
    assert!(!clip.needs_source());
    let source = clip.source_composition.expect("a composition source");
    assert_eq!(source.time(), MediaTime(5_500));
    assert_eq!(step_nodes(source.plan()), ["title/video", "blur"]);
    assert_eq!(source.plan().step_time(0, source.time()), MediaTime(6_500));
    // "other" is read at 100 + 1000 + 5500.
    assert_eq!(
        frame_needs(&project, &index, MediaTime(1_500)).expect("needs"),
        [FrameNeed {
            clip_id: alpha2_model::ClipId::new("clip").expect("id"),
            reader: Some(node_id("/title/video")),
            source_id: SourceId::new("other").expect("non-empty"),
            media_time: MediaTime(6_600),
            following: false,
            reduction: 1,
            covers: false,
        }]
    );
    let mut clipped = project.clone();
    clipped.compositions[2]
        .nodes
        .push(node("clip", NodeOp::Clip {}));
    clipped.compositions[2].output = Some(node_id("clip"));
    let index = ActiveIndex::build(&clipped).expect("index");
    assert!(matches!(
        evaluate(&clipped, &index, MediaTime(1_500)),
        Err(EvalError::IncompleteComposition {
            reason: PlanError::ClipWithoutClip { .. },
            ..
        })
    ));
}

/// `used_sources` is what frames request plus the clips' own sources (whose sound still plays).
#[test]
fn used_sources_are_what_the_frames_read() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/used-sources-corpus.json");
    let cases: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("used-sources corpus"))
            .expect("JSON");
    for case in cases.as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let project = Project::from_json(&case["project"].to_string()).expect("valid");
        let index = ActiveIndex::build(&project).expect("index");
        let mut read = std::collections::BTreeSet::new();
        let mut complete = true;
        let clips = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips);
        for clip in clips {
            read.insert(clip.source_id.as_str().to_owned());
            match frame_needs(&project, &index, clip.timeline_range.start()) {
                Ok(needs) => {
                    read.extend(needs.iter().map(|need| need.source_id.as_str().to_owned()));
                }
                Err(EvalError::IncompleteComposition { .. }) => complete = false,
                Err(error) => panic!("{name}: {error}"),
            }
        }
        let host_supplied = |id: &String| {
            project
                .sources
                .iter()
                .any(|source| source.id.as_str() == id && source.is_host_supplied())
        };
        let read = read.into_iter().filter(host_supplied).collect::<Vec<_>>();
        let used = project
            .used_sources()
            .into_iter()
            .filter(|source| source.is_host_supplied())
            .map(|source| source.id.as_str().to_owned())
            .collect::<std::collections::BTreeSet<_>>();
        if complete {
            assert_eq!(used.into_iter().collect::<Vec<_>>(), read, "{name}");
        } else {
            assert!(read.iter().all(|id| used.contains(id)), "{name}");
        }
    }
}

/// Unvalidated compositions `c0` to `c{levels}`, each drawing the next `uses` times.
fn nested(levels: usize, uses: usize) -> Vec<Composition> {
    let id = |level: usize| CompositionId::new(format!("c{level}")).expect("non-empty");
    (0..=levels)
        .map(|level| {
            let mut nodes: Vec<_> = if level == levels {
                vec![node("clip", NodeOp::Clip {})]
            } else {
                (0..uses)
                    .map(|use_| {
                        node(
                            &format!("g{use_}"),
                            NodeOp::Group {
                                composition: id(level + 1),
                                inputs: Vec::new(),
                                controls: BTreeMap::new(),
                            },
                        )
                    })
                    .collect()
            };
            let layers = nodes
                .iter()
                .map(|node| MergeLayer::new(Some(node.id.clone())))
                .collect();
            nodes.push(node("m", NodeOp::Merge { layers }));
            Composition {
                id: id(level),
                nodes,
                output: Some(node_id("m")),
                inputs: Vec::new(),
                controls: Vec::new(),
            }
        })
        .collect()
}

#[test]
fn the_planner_stops_at_the_nesting_and_size_validation_allows() {
    let plan_first = |compositions: &[Composition]| {
        plan_composition(&compositions[0], compositions, &[], (64, 36))
    };
    // Validation refuses both; without it the planner must still error instead of overflowing.
    let deep = nested(alpha2_model::MAX_COMPOSITION_DEPTH - 1, 1);
    assert!(plan_first(&deep).is_ok());
    let deep = nested(alpha2_model::MAX_COMPOSITION_DEPTH, 1);
    let path = (0..alpha2_model::MAX_COMPOSITION_DEPTH)
        .map(|_| "g0")
        .collect::<Vec<_>>()
        .join("/");
    assert_eq!(
        plan_first(&deep),
        Err(PlanError::NestedTooDeep {
            node: node_id(&path)
        })
    );
    let wide = nested(20, 2);
    assert_eq!(plan_first(&wide), Err(PlanError::TooLarge));
    // Each level merges its two uses: 3 * 2^14 - 1 merges and clips.
    let within = nested(14, 2);
    assert_eq!(
        plan_first(&within).expect("within the limit").steps.len(),
        3 * (1 << 14) - 1
    );
}

fn keyframed_effect(id: &str, input: &str, keyframes: usize) -> CompositionNode {
    let NodeOp::Effect {
        input,
        inputs,
        mut effect,
    } = effect(input)
    else {
        unreachable!("effect() is an effect node");
    };
    effect.params.insert(
        "amount".into(),
        Animated::keyed(
            (0..keyframes)
                .map(|at| alpha2_model::Keyframe {
                    time: MediaTime(i64::try_from(at).expect("small")),
                    value: EffectValue::Float(0.5),
                    interpolation: alpha2_model::Interpolation::Linear,
                })
                .collect(),
        ),
    );
    node(
        id,
        NodeOp::Effect {
            input,
            inputs,
            effect,
        },
    )
}

fn drawing(id: &str, drawn: &str, uses: usize) -> Composition {
    let mut nodes = (0..uses)
        .map(|use_| {
            node(
                &format!("use{use_}"),
                NodeOp::Group {
                    composition: CompositionId::new(drawn).expect("id"),
                    inputs: Vec::new(),
                    controls: BTreeMap::new(),
                },
            )
        })
        .collect::<Vec<_>>();
    let layers = nodes
        .iter()
        .map(|node| MergeLayer::new(Some(node.id.clone())))
        .collect();
    nodes.push(node("merge", NodeOp::Merge { layers }));
    Composition {
        id: CompositionId::new(id).expect("id"),
        nodes,
        output: Some(node_id("merge")),
        inputs: Vec::new(),
        controls: Vec::new(),
    }
}

fn big(keyframes: usize) -> Composition {
    Composition {
        id: CompositionId::new("big").expect("id"),
        nodes: vec![
            node(
                "fill",
                NodeOp::Generator {
                    generator: Generator::Fill {
                        paint: alpha2_model::Paint::Solid {
                            color: alpha2_model::Rgba::new(1.0, 0.0, 0.0, 1.0),
                        },
                    },
                    inputs: std::collections::BTreeMap::new(),
                },
            ),
            keyframed_effect("fx", "fill", keyframes),
        ],
        output: Some(node_id("fx")),
        inputs: Vec::new(),
        controls: Vec::new(),
    }
}

fn in_u64(bytes: usize) -> u64 {
    u64::try_from(bytes).expect("small")
}

fn steps_bytes(plan: &CompositionPlan) -> u64 {
    let shared = plan
        .steps
        .iter()
        .filter_map(generator_bytes)
        .map(|(generator, bytes)| (std::sync::Arc::as_ptr(generator), bytes))
        .collect::<HashMap<_, _>>();
    in_u64(plan.steps.iter().map(step_bytes).sum::<usize>() + shared.values().sum::<usize>())
}

#[test]
fn a_plan_holds_its_steps_settings_and_paths_and_stops_where_its_budget_does() {
    let compositions = vec![drawing("wide", "big", 8), big(1_000)];
    let plan_within = |bytes: u64| {
        let mut budget = PlanBudget::new(bytes);
        let plan = plan_composition_within(
            &compositions[0],
            &Lookup::new(&compositions, &[], (64, 36)),
            &mut budget,
        );
        (plan, budget.exceeded())
    };
    let (plan, _) = plan_within(u64::MAX);
    let plan = plan.expect("plans");
    let held = steps_bytes(&plan);
    let keyframe = size_of::<alpha2_model::Keyframe<EffectValue>>();
    let effect_step = plan
        .steps
        .iter()
        .find(|step| step.node.as_str() == "use3/fx")
        .expect("an inlined effect");
    assert!(step_bytes(effect_step) >= 1_000 * keyframe + "use3/fx".len());
    assert!(held >= in_u64(8 * 1_000 * keyframe), "{held}");
    assert_eq!(plan_within(held), (Ok(plan), false));
    assert_eq!(plan_within(held - 1), (Err(PlanError::TooLarge), true));
}

fn keyed_opacity(count: usize) -> serde_json::Value {
    serde_json::json!({ "mode": "keyframes", "keyframes": (0..count)
        .map(|time| serde_json::json!({ "time": time, "value": 0.5, "interpolation": { "type": "linear" } }))
        .collect::<Vec<_>>() })
}

fn generators_with(keyframes: usize) -> [(&'static str, Generator); 2] {
    let half = serde_json::json!({ "mode": "constant", "value": { "x": 0.5, "y": 0.5 } });
    let red = serde_json::json!({ "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 });
    let shapes = serde_json::json!({ "type": "shapes", "items": [
        { "type": "rectangle", "center": half, "size": half },
        { "type": "fill", "opacity": keyed_opacity(keyframes),
          "paint": { "mode": "constant", "value": { "type": "solid", "color": red } } }] });
    let text = serde_json::json!({ "type": "text", "text": "a", "style": { "font_size": 0.1,
        "animators": [{ "selector": { "type": "range" },
                        "properties": { "opacity": keyed_opacity(keyframes) } }] } });
    [("shapes", shapes), ("text", text)]
        .map(|(name, value)| (name, serde_json::from_value(value).expect("a generator")))
}

fn generating(id: &str, generator: Generator) -> Composition {
    let mut drawn = composition(
        vec![node(
            "draw",
            NodeOp::Generator {
                generator,
                inputs: BTreeMap::new(),
            },
        )],
        "draw",
    );
    drawn.id = CompositionId::new(id).expect("id");
    drawn
}

#[test]
fn a_step_counts_every_keyframe_its_generator_holds() {
    let keyframe = in_u64(size_of::<alpha2_model::Keyframe<f32>>());
    let counted = generators_with(1_000).map(|(name, generator)| {
        let drawn = generating("one", generator);
        let plan = plan_composition(&drawn, &[], &[], (64, 36)).expect("plans");
        (name, steps_bytes(&plan))
    });
    assert!(
        counted.iter().all(|(_, bytes)| *bytes >= 1_000 * keyframe),
        "1,000 keyframes of {keyframe} bytes are counted as {counted:?}"
    );
}

#[test]
fn a_generated_source_counts_once_however_many_steps_draw_it() {
    let [(_, shapes), _] = generators_with(1_000);
    let source_id = SourceId::new("drawn").expect("id");
    let sources = [MediaSource::generated(source_id.clone(), shapes)];
    let held = |uses: usize| {
        let mut nodes = (0..uses)
            .map(|at| {
                node(
                    &format!("m{at}"),
                    NodeOp::Media {
                        source_id: source_id.clone(),
                        start: MediaTime::ZERO,
                        frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                        time_map: None,
                    },
                )
            })
            .collect::<Vec<_>>();
        let layers = nodes
            .iter()
            .map(|node| MergeLayer::new(Some(node.id.clone())))
            .collect();
        nodes.push(node("merge", NodeOp::Merge { layers }));
        let drawn = composition(nodes, "merge");
        let mut budget = PlanBudget::new(u64::MAX);
        plan_composition_within(&drawn, &Lookup::new(&[], &sources, (64, 36)), &mut budget)
            .expect("plans");
        u64::MAX - budget.left
    };
    let generator = in_u64(1_000 * size_of::<alpha2_model::Keyframe<f32>>());
    assert!(held(1) > generator);
    assert!(
        held(50) < held(1) + generator,
        "{} and {}",
        held(1),
        held(50)
    );
}

#[test]
fn a_step_counts_the_easing_tables_of_its_keyframes() {
    let point = in_u64(size_of::<alpha2_model::EasingPoint>());
    let points = (1..=250)
        .map(|at| serde_json::json!({ "x": f64::from(at) / 251.0, "y": 0.5 }))
        .collect::<Vec<_>>();
    let keyframes = (0..100)
        .map(|time| {
            serde_json::json!({ "time": time, "value": { "type": "float", "value": 0.5 },
                                "interpolation": { "type": "points", "points": points } })
        })
        .collect::<Vec<_>>();
    let mut fade = effect("fill");
    if let NodeOp::Effect { effect, .. } = &mut fade {
        effect.params.insert(
            "amount".into(),
            serde_json::from_value(
                serde_json::json!({ "mode": "keyframes", "keyframes": keyframes }),
            )
            .expect("keyframes"),
        );
    }
    let mut drawn = big(1);
    drawn.nodes[1] = node("fx", fade);
    let plan = plan_composition(&drawn, &[], &[], (64, 36)).expect("plans");
    let counted = steps_bytes(&plan);
    assert!(
        counted >= 100 * 250 * point,
        "100 tables of 250 points of {point} bytes are counted as {counted} bytes in all"
    );
}

#[test]
fn groups_of_a_text_stop_at_the_plan_budget_like_groups_of_shapes() {
    let refused = generators_with(1_000).map(|(name, generator)| {
        let compositions = vec![drawing("wide", "one", 32), generating("one", generator)];
        let mut budget = PlanBudget::new(1024 * 1024);
        let plan = plan_composition_within(
            &compositions[0],
            &Lookup::new(&compositions, &[], (64, 36)),
            &mut budget,
        );
        (name, plan.err())
    });
    assert_eq!(
        refused,
        [
            ("shapes", Some(PlanError::TooLarge)),
            ("text", Some(PlanError::TooLarge))
        ]
    );
}

#[test]
fn a_layout_step_counts_the_styles_of_its_texts() {
    let layout = |style: serde_json::Value| {
        let mut root = serde_json::json!({ "text": { "mode": "constant", "value": "a" } });
        root.as_object_mut()
            .expect("a node")
            .extend(style.as_object().expect("fields").clone());
        let generator =
            serde_json::from_value(serde_json::json!({ "type": "layout", "root": root }))
                .expect("a generator");
        let plan =
            plan_composition(&generating("one", generator), &[], &[], (64, 36)).expect("plans");
        steps_bytes(&plan)
    };
    let red = serde_json::json!({ "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 });
    let zero = serde_json::json!({ "x": 0.0, "y": 0.0 });
    let keyed = keyed_opacity(1_000);
    let plain = layout(serde_json::json!({}));
    for (name, style) in [
        (
            "animators",
            serde_json::json!({ "text_animators": [{ "selector": { "type": "range" },
                                                     "properties": { "opacity": keyed } }] }),
        ),
        (
            "strokes",
            serde_json::json!({ "strokes": [{ "color": red, "width": keyed }] }),
        ),
        (
            "shadows",
            serde_json::json!({ "shadows": [{ "color": red, "offset": zero, "blur": keyed }] }),
        ),
        (
            "runs",
            serde_json::json!({ "text": { "mode": "constant", "value": [{ "text": "a",
                "style": { "strokes": [{ "color": red, "width": keyed }] } }] } }),
        ),
    ] {
        let more = layout(style) - plain;
        let keyframes = in_u64(1_000 * size_of::<alpha2_model::Keyframe<f32>>());
        assert!(more >= keyframes, "{name}: {more} of {keyframes} bytes");
    }
}

#[test]
fn the_nodes_data_is_read_through_count_against_the_plan_budget() {
    let mut nodes = big(1).nodes;
    nodes.extend((0..1_000).map(|at| {
        node(
            &format!("unread-{at}"),
            NodeOp::Media {
                source_id: alpha2_media::SourceId::new("v").expect("id"),
                start: MediaTime::ZERO,
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        )
    }));
    let drawn = composition(nodes, "fx");
    let compositions = [drawn];
    let plan_within = |bytes: u64| {
        plan_composition_within(
            &compositions[0],
            &Lookup::new(&compositions, &[], (64, 36)),
            &mut PlanBudget::new(bytes),
        )
    };
    let steps = steps_bytes(&plan_within(u64::MAX).expect("plans"));
    assert_eq!(plan_within(steps), Err(PlanError::TooLarge));
}

#[test]
fn the_plans_of_one_project_hold_at_most_the_plan_budget_together() {
    // Each composition holds about 150 MiB of steps: within the budget alone, past it together.
    let keyframe = size_of::<alpha2_model::Keyframe<EffectValue>>();
    let keyframes = 150 * 1024 * 1024 / 20 / keyframe;
    // Two effects share the keyframes, so each animation stays within its own limit.
    let mut shared = big(keyframes / 2);
    let mut first = keyframed_effect("fx0", "fill", keyframes - keyframes / 2);
    first.id = node_id("fx0");
    if let NodeOp::Effect { input, .. } = &mut shared.nodes[1].op {
        *input = Some(node_id("fx0"));
    }
    shared.nodes.insert(1, first);
    let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
    project.compositions = vec![drawing("a", "big", 20), drawing("b", "big", 20), shared];
    project.timeline.tracks[0].clips[0].composition =
        Some(ClipComposition::new(CompositionId::new("a").expect("id")));
    let alone = plan_composition(
        &project.compositions[0],
        &project.compositions,
        &project.sources,
        (project.settings.width, project.settings.height),
    )
    .expect("one composition is within the budget");
    let held = steps_bytes(&alone);
    assert!(held < MAX_PLAN_BYTES && 2 * held > MAX_PLAN_BYTES, "{held}");
    drop(alone);
    project.validate().expect("valid project");
    let index = ActiveIndex::build(&project).expect("indexes");
    evaluate(&project, &index, MediaTime(1_500)).expect("only a is shown: it draws");
    assert!(!index.plans_too_large());
    assert_eq!(index.plan_errors(range(0, 10_000)), []);

    let one_shown = project.clone();
    // With b shown too, every composition is refused regardless of compile order.
    let mut clip = project.timeline.tracks[0].clips[0].clone();
    clip.id = alpha2_model::ClipId::new("second").expect("id");
    clip.timeline_range = range(3_000, 4_000);
    clip.composition = Some(ClipComposition::new(CompositionId::new("b").expect("id")));
    project.timeline.tracks[0].clips.push(clip);
    project.validate().expect("valid project");
    let one_shown = (one_shown, index);
    let index = ActiveIndex::build(&project).expect("indexes");
    let valid = alpha2_model::ValidProject::try_from(project.clone()).expect("valid project");
    let after = ActiveIndex::of_valid_after(&valid, Some((&one_shown.0, &one_shown.1)));
    let after = after.expect("indexes");
    assert!(after.plans_too_large());
    let one_shown = alpha2_model::ValidProject::try_from(one_shown.0).expect("valid project");
    let back = ActiveIndex::of_valid_after(&one_shown, Some((&project, &after)));
    assert!(!back.expect("indexes").plans_too_large());
    // The cause is the whole document, so an export lists it once, for the first clip.
    assert!(index.plans_too_large());
    assert!(matches!(
        index.plan_errors(range(0, 10_000)).as_slice(),
        [EvalError::IncompleteComposition {
            reason: PlanError::TooLarge,
            ..
        }]
    ));
    for time in [1_500, 3_500] {
        assert!(
            matches!(
                evaluate(&project, &index, MediaTime(time)),
                Err(EvalError::IncompleteComposition {
                    reason: PlanError::TooLarge,
                    ..
                })
            ),
            "at {time}"
        );
    }
}

/// The planner refuses exactly the incomplete compositions of
/// `tests/cases/composition-issues-corpus.json`, for the reasons it lists.
#[test]
fn the_planner_refuses_what_the_editor_finds_incomplete() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/composition-issues-corpus.json");
    let corpus: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("composition-issues corpus"))
            .expect("JSON");
    let cases = corpus["cases"].as_array().expect("cases");
    let mut reasons = std::collections::HashSet::new();
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let compositions: Vec<Composition> =
            serde_json::from_value(case["compositions"].clone()).expect(name);
        let sources: Vec<MediaSource> =
            serde_json::from_value(case["sources"].clone()).expect(name);
        let target = compositions
            .iter()
            .find(|composition| composition.id.as_str() == case["composition"])
            .expect(name);
        let planned = match case["use"].as_str() {
            Some("clip") => plan_composition(target, &compositions, &sources, (64, 36)),
            Some("source") => plan_source_composition(target, &compositions, &sources, (64, 36)),
            other => panic!("{name}: use {other:?}"),
        };
        let issues = case["issues"].as_array().expect(name);
        let Err(reason) = planned else {
            assert!(issues.is_empty(), "{name}: the planner draws it");
            continue;
        };
        let matches = |issue: &serde_json::Value| {
            let node = |id: &NodeId| issue["node"] == id.as_str();
            match (&reason, issue["kind"].as_str()) {
                (PlanError::NoOutput, Some("no_output")) => true,
                (PlanError::MissingInput { node: id, input }, Some("missing_input")) => {
                    node(id)
                        && match &issue["input"] {
                            serde_json::Value::Number(index) => {
                                *input == format!("layers[{index}]")
                                    || *input == format!("inputs[{index}]")
                            }
                            named => named == input.as_str(),
                        }
                }
                (PlanError::UnboundGroupInput { node: id }, Some("unbound_group_input"))
                | (PlanError::ClipWithoutClip { node: id }, Some("clip_without_clip")) => node(id),
                _ => false,
            }
        };
        assert!(
            issues.iter().any(matches),
            "{name}: the planner refuses it with {reason:?}, which the editor does not list in {issues:?}"
        );
        reasons.insert(std::mem::discriminant(&reason));
    }
    assert_eq!(reasons.len(), 4);
}

/// A two-port definition whose output reads only the first port; the second is unused or
/// reached only through a bypassed matte.
fn first_of_two(bypassed_matte: bool) -> Composition {
    let mut definition = Composition::new(CompositionId::new("first-of-two").expect("non-empty"));
    definition.nodes = vec![
        node("a", NodeOp::GroupInput { index: 0 }),
        node("b", NodeOp::GroupInput { index: 1 }),
        node("blur", effect("a")),
    ];
    definition.output = Some(node_id("blur"));
    if bypassed_matte {
        let mut matte = node(
            "keep",
            NodeOp::Matte {
                input: Some(node_id("blur")),
                matte: Some(node_id("b")),
                mode: alpha2_model::MatteMode::Alpha,
            },
        );
        matte.bypass = true;
        definition.nodes.push(matte);
        definition.output = Some(node_id("keep"));
    }
    definition.inputs = vec!["image".into(), "spare".into()];
    definition
}

#[test]
fn a_group_needs_only_the_ports_its_definition_reads() {
    for bypassed_matte in [false, true] {
        let group = |second: Option<&str>| {
            node(
                "g",
                NodeOp::Group {
                    composition: CompositionId::new("first-of-two").expect("non-empty"),
                    inputs: vec![Some(node_id("clip")), second.map(node_id)],
                    controls: BTreeMap::new(),
                },
            )
        };
        let other = node(
            "other",
            NodeOp::Media {
                source_id: SourceId::new("other").expect("non-empty"),
                start: MediaTime::ZERO,
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        );
        for second in [None, Some("other")] {
            let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
            project.compositions[0] = composition(
                vec![node("clip", NodeOp::Clip {}), other.clone(), group(second)],
                "g",
            );
            project.compositions.push(first_of_two(bypassed_matte));
            project.validate().expect("valid");
            let plan = plan(&project).expect("the unread port is not needed");
            assert_eq!(step_nodes(&plan), ["clip", "g/blur"], "{second:?}");
            let index = ActiveIndex::build(&project).expect("index");
            let needs = frame_needs(&project, &index, MediaTime(1_500)).expect("needs");
            assert_eq!(
                needs
                    .iter()
                    .map(|need| need.source_id.as_str())
                    .collect::<Vec<_>>(),
                ["main"],
                "{second:?}: only the clip's own source is read"
            );
            assert_eq!(
                project
                    .used_sources()
                    .iter()
                    .map(|source| source.id.as_str())
                    .collect::<std::collections::BTreeSet<_>>(),
                std::collections::BTreeSet::from(["main"]),
                "{second:?}"
            );
        }
    }
}

#[test]
fn a_composition_source_the_clip_does_not_draw_is_neither_read_nor_required() {
    let mut project = project(composition(
        vec![node(
            "fill",
            NodeOp::Media {
                source_id: SourceId::new("fill").expect("non-empty"),
                start: MediaTime::ZERO,
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        )],
        "fill",
    ));
    let mut reads = Composition::new(CompositionId::new("reads").expect("non-empty"));
    reads.nodes = vec![node(
        "video",
        NodeOp::Media {
            source_id: SourceId::new("other").expect("non-empty"),
            start: MediaTime::ZERO,
            frame_interpolation: alpha2_model::FrameInterpolation::Hold,
            time_map: None,
        },
    )];
    reads.output = Some(node_id("video"));
    let unfinished = Composition::new(CompositionId::new("unfinished").expect("non-empty"));
    project.compositions.extend([reads, unfinished]);
    for (source, composition) in [("reading", "reads"), ("unfinished-source", "unfinished")] {
        project.sources.push(MediaSource::composition(
            SourceId::new(source).expect("non-empty"),
            CompositionId::new(composition).expect("non-empty"),
        ));
    }
    for source in ["reading", "unfinished-source"] {
        let mut project = project.clone();
        project.timeline.tracks[0].clips[0].source_id = SourceId::new(source).expect("non-empty");
        project.validate().expect("valid");
        let index = ActiveIndex::build(&project).expect("index");
        let frame = evaluate(&project, &index, MediaTime(1_500)).expect(source);
        assert!(frame.visual[0].source_composition.is_none(), "{source}");
        assert!(!frame.visual[0].needs_source(), "{source}");
        assert_eq!(
            frame_needs(&project, &index, MediaTime(1_500)).expect(source),
            [],
            "{source}"
        );
        let all = TimeRange::new(MediaTime::ZERO, MediaTime(i64::MAX)).expect("range");
        assert_eq!(index.peak_source_reads(all, |_| true), 0, "{source}");
    }
}

#[test]
fn a_clips_composition_and_its_composition_source_read_through_their_own_cursors() {
    // A node id present in both graphs must still give two readers, one per read.
    let mut project = project(composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node(
                "v",
                NodeOp::Media {
                    source_id: SourceId::new("other").expect("non-empty"),
                    start: MediaTime::ZERO,
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            ),
            node(
                "mix",
                NodeOp::Merge {
                    layers: vec![
                        MergeLayer::new(Some(node_id("v"))),
                        MergeLayer::new(Some(node_id("clip"))),
                    ],
                },
            ),
        ],
        "mix",
    ));
    let mut title = Composition::new(CompositionId::new("title").expect("non-empty"));
    title.nodes = vec![node(
        "v",
        NodeOp::Media {
            source_id: SourceId::new("other").expect("non-empty"),
            start: MediaTime(100),
            frame_interpolation: alpha2_model::FrameInterpolation::Hold,
            time_map: None,
        },
    )];
    title.output = Some(node_id("v"));
    project.compositions.push(title);
    project.sources.push(MediaSource::composition(
        SourceId::new("title").expect("non-empty"),
        CompositionId::new("title").expect("non-empty"),
    ));
    project.timeline.tracks[0].clips[0].source_id = SourceId::new("title").expect("non-empty");
    project.validate().expect("valid");
    let index = ActiveIndex::build(&project).expect("index");
    let needs = frame_needs(&project, &index, MediaTime(1_500)).expect("needs");
    assert_eq!(needs.len(), 2, "{needs:?}");
    assert_ne!(needs[0].media_time, needs[1].media_time);
    assert_ne!(needs[0].reader, needs[1].reader, "{needs:?}");
}

#[test]
fn an_unconnected_input_inside_a_group_is_named_by_its_path() {
    let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
    project.compositions[0] = composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node("blur", effect("clip")),
            node(
                "first",
                NodeOp::Group {
                    composition: CompositionId::new("soften").expect("non-empty"),
                    inputs: vec![Some(node_id("blur"))],
                    controls: BTreeMap::new(),
                },
            ),
        ],
        "first",
    );
    let mut soften = soften();
    soften.nodes[1].op = NodeOp::Effect {
        input: None,
        inputs: BTreeMap::new(),
        effect: ClipEffect {
            id: "test.blur".into(),
            version: 1,
            params: BTreeMap::new(),
            resources: BTreeMap::new(),
        },
    };
    soften.nodes.retain(|node| node.id.as_str() != "in");
    soften.inputs.clear();
    project.compositions[0].nodes[2].op = NodeOp::Group {
        composition: CompositionId::new("soften").expect("non-empty"),
        inputs: Vec::new(),
        controls: BTreeMap::new(),
    };
    project.compositions.push(soften);
    project.validate().expect("valid");
    let index = ActiveIndex::build(&project).expect("index");
    let error = evaluate(&project, &index, MediaTime(1_500)).expect_err("incomplete");
    assert!(
        matches!(
            &error,
            EvalError::IncompleteComposition {
                reason: PlanError::MissingInput { node, .. },
                ..
            } if node.as_str() == "first/blur"
        ),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "input input of node first/blur in composition g of clip clip is not connected"
    );
}

#[test]
fn reads_and_effects_of_a_shared_composition_are_counted_per_clip_and_walked_once() {
    let mut project = project(composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node("blur", effect("clip")),
            node(
                "other",
                NodeOp::Media {
                    source_id: SourceId::new("other").expect("non-empty"),
                    start: MediaTime::ZERO,
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            ),
            node(
                "merge",
                NodeOp::Merge {
                    layers: vec![
                        MergeLayer::new(Some(node_id("other"))),
                        MergeLayer::new(Some(node_id("blur"))),
                    ],
                },
            ),
        ],
        "merge",
    ));
    for (index, span) in [range(1_500, 2_500), range(2_500, 3_000)]
        .into_iter()
        .enumerate()
    {
        let mut track = project.timeline.tracks[0].clone();
        track.id = TrackId::new(format!("v{index}")).expect("id");
        track.clips[0].id = alpha2_model::ClipId::new(format!("clip{index}")).expect("id");
        track.clips[0].timeline_range = span;
        project.timeline.tracks.push(track);
    }
    let index = ActiveIndex::build(&project).expect("index");
    // Two clips overlap over 1500..2000, each reading two sources; 2500 is a touch, not overlap.
    let all = range(0, 10_000);
    assert_eq!(index.peak_source_reads(all, |_| true), 4);
    let other = SourceId::new("other").expect("non-empty");
    assert_eq!(index.peak_source_reads(all, |source| source == &other), 2);
    assert_eq!(index.peak_source_reads(range(2_000, 10_000), |_| true), 2);
    assert_eq!(index.peak_source_reads(range(3_000, 10_000), |_| true), 0);
    // Every frame need matches one read and falls inside its span.
    let reads = index.source_reads(all, |_| true);
    assert_eq!(reads.len(), 6, "{reads:?}");
    let mut asked = 0;
    for ticks in (0..3_000).step_by(50) {
        let time = MediaTime(ticks);
        for need in frame_needs(&project, &index, time).expect("needs") {
            asked += 1;
            assert!(
                reads.iter().any(|read| read.source_id == need.source_id
                    && read.clip_id == need.clip_id
                    && read.reader == need.reader
                    && read.span.contains(time)),
                "{need:?} at {ticks}: {reads:?}"
            );
        }
    }
    assert!(asked > 0);
    assert_eq!(
        index.source_reads(range(2_000, 10_000), |source| source == &other),
        reads
            .iter()
            .filter(|read| read.source_id == other && read.span.end().ticks() > 2_000)
            .map(|read| SourceRead {
                span: read
                    .span
                    .intersection(range(2_000, 10_000))
                    .expect("overlaps"),
                ..read.clone()
            })
            .collect::<Vec<_>>()
    );
    // Three clips share one compiled composition, so the blur is listed once.
    assert_eq!(
        index
            .effects()
            .map(|effect| effect.id.as_str())
            .collect::<Vec<_>>(),
        ["test.blur"]
    );
}

/// An effect node reading `input` and, by name, `inputs`.
fn effect_with_inputs(input: &str, inputs: &[(&str, Option<&str>)]) -> NodeOp {
    let NodeOp::Effect { effect, .. } = effect(input) else {
        unreachable!("effect() is an effect node");
    };
    NodeOp::Effect {
        input: Some(node_id(input)),
        inputs: inputs
            .iter()
            .map(|(name, node)| ((*name).to_owned(), node.map(node_id)))
            .collect(),
        effect,
    }
}

#[test]
fn named_inputs_are_planned_before_their_effect_in_name_order() {
    let project = project(composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node(
                "image",
                NodeOp::Media {
                    source_id: SourceId::new("other").expect("non-empty"),
                    start: MediaTime::ZERO,
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            ),
            node("blur", effect("clip")),
            node(
                "fx",
                effect_with_inputs("clip", &[("map", Some("image")), ("glow", Some("blur"))]),
            ),
        ],
        "fx",
    ));
    let plan = plan(&project).expect("a complete graph");
    let at = |id: &str| {
        plan.steps
            .iter()
            .position(|step| step.node.as_str() == id)
            .expect("planned")
    };
    let StepOp::Effect { input, inputs, .. } = &plan.steps[plan.output].op else {
        panic!("the output is the effect");
    };
    assert_eq!(*input, at("clip"));
    assert_eq!(
        inputs,
        &[
            ("glow".to_owned(), at("blur")),
            ("map".to_owned(), at("image"))
        ]
    );
    assert!(at("image") < plan.output && at("blur") < plan.output);
}

#[test]
fn a_bypassed_effect_plans_none_of_its_named_inputs() {
    let mut fx = node(
        "fx",
        effect_with_inputs("clip", &[("map", Some("image")), ("glow", None)]),
    );
    fx.bypass = true;
    let project = project(composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node(
                "image",
                NodeOp::Media {
                    source_id: SourceId::new("other").expect("non-empty"),
                    start: MediaTime::ZERO,
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            ),
            fx,
        ],
        "fx",
    ));
    let plan = plan(&project).expect("only the pass-through input is needed");
    assert_eq!(step_nodes(&plan), ["clip"]);
}

#[test]
fn an_unconnected_named_input_is_a_missing_input() {
    let project = project(composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node("fx", effect_with_inputs("clip", &[("map", None)])),
        ],
        "fx",
    ));
    assert_eq!(
        plan(&project),
        Err(PlanError::MissingInput {
            node: node_id("fx"),
            input: "inputs.map".into(),
        })
    );
}

#[test]
fn the_named_inputs_of_an_effect_in_a_group_read_the_group_inputs() {
    let mut bloom = Composition::new(CompositionId::new("bloom").expect("non-empty"));
    bloom.nodes = vec![
        node("source", NodeOp::GroupInput { index: 0 }),
        node("blur", effect("source")),
        node(
            "combine",
            effect_with_inputs("source", &[("glow", Some("blur"))]),
        ),
    ];
    bloom.output = Some(node_id("combine"));
    bloom.inputs = vec!["Source".into()];
    let mut project = project(composition(vec![node("clip", NodeOp::Clip {})], "clip"));
    project.compositions[0] = composition(
        vec![
            node("clip", NodeOp::Clip {}),
            node(
                "bloom",
                NodeOp::Group {
                    composition: CompositionId::new("bloom").expect("non-empty"),
                    inputs: vec![Some(node_id("clip"))],
                    controls: BTreeMap::new(),
                },
            ),
        ],
        "bloom",
    );
    project.compositions.push(bloom);
    project.validate().expect("valid");
    let plan = plan(&project).expect("a complete graph");
    assert_eq!(step_nodes(&plan), ["clip", "bloom/blur", "bloom/combine"]);
    let StepOp::Effect { input, inputs, .. } = &plan.steps[plan.output].op else {
        panic!("the output is the effect");
    };
    assert_eq!(*input, 0);
    assert_eq!(inputs, &[("glow".to_owned(), 1)]);
}

#[test]
fn the_largest_parity_fixture_plans_into_a_known_number_of_bytes() {
    let project = alpha2_model::Project::from_json(include_str!(
        "../../../tests/cases/host-parity-effects-project.json"
    ))
    .expect("a valid project");
    let lookup = Lookup::new(
        &project.compositions,
        &project.sources,
        (project.settings.width, project.settings.height),
    );
    let mut budget = PlanBudget::new(MAX_PLAN_BYTES);
    for composition in &project.compositions {
        plan_composition_within(composition, &lookup, &mut budget).expect("plans");
    }
    assert_eq!(MAX_PLAN_BYTES - budget.left, 45_367);

    let planned = lookup.into_planned();
    let lookup = Lookup::new(
        &project.compositions,
        &project.sources,
        (project.settings.width, project.settings.height),
    )
    .reusing_equal_plans_of(Some(&planned));
    let mut budget = PlanBudget::new(MAX_PLAN_BYTES);
    for composition in &project.compositions {
        plan_composition_within(composition, &lookup, &mut budget).expect("plans");
    }
    assert_eq!(
        MAX_PLAN_BYTES - budget.left,
        45_367,
        "plans that are reused count as new ones do"
    );
}

fn image_panel(inputs: &[(&str, Option<&str>)]) -> NodeOp {
    let generator: Generator = serde_json::from_value(serde_json::json!({
        "type": "layout",
        "root": { "children": [ { "image": { "input": "photo", "fit": "contain" } } ] }
    }))
    .expect("a layout");
    NodeOp::Generator {
        generator,
        inputs: inputs
            .iter()
            .map(|(name, node)| ((*name).to_owned(), node.map(node_id)))
            .collect(),
    }
}

fn shown_image(plan: &CompositionPlan) -> crate::EvaluatedImage {
    let StepOp::Generator {
        plan: Some(generator),
        ..
    } = &plan.steps[plan.output].op
    else {
        panic!("the output is the layout");
    };
    let layout = generator.layout().expect("a layout plan");
    let crate::NodeContent::Children(children) = &layout.evaluate(MediaTime::ZERO).root.content
    else {
        panic!("a container");
    };
    let crate::NodeContent::Image(image) = &children[0].content else {
        panic!("an image box");
    };
    (**image).clone()
}

#[test]
fn a_layouts_image_inputs_are_planned_before_it_and_only_the_shown_ones() {
    let media = |id: &str, source: &str| {
        node(
            id,
            NodeOp::Media {
                source_id: SourceId::new(source).expect("id"),
                start: MediaTime(0),
                frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                time_map: None,
            },
        )
    };
    let mut project = project(composition(
        vec![
            node(
                "panel",
                image_panel(&[
                    ("photo", Some("cam")),
                    ("spare", Some("other")),
                    ("loose", None),
                ]),
            ),
            media("cam", "main"),
            media("other", "other"),
        ],
        "panel",
    ));
    let planned = plan(&project).expect("complete");
    assert_eq!(step_nodes(&planned), ["cam", "panel"]);
    let StepOp::Generator { inputs, .. } = &planned.steps[1].op else {
        panic!("the layout");
    };
    assert_eq!(inputs, &[("photo".to_owned(), 0)]);
    let index = ActiveIndex::build(&project).expect("indexes");
    let needs = frame_needs(&project, &index, MediaTime(1_250)).expect("needs");
    assert_eq!(
        needs
            .iter()
            .map(|need| (need.reader.as_ref().map(NodeId::as_str), need.media_time))
            .collect::<Vec<_>>(),
        [(Some("cam"), MediaTime(250))]
    );
    let image = shown_image(&planned);
    assert_eq!(
        (image.size, image.share),
        (Vec2::new(1.0, 1.0), Vec2::new(1.0, 1.0))
    );
    let before = planned.steps[1].clone();

    project.sources[0].fingerprint = Some(
        serde_json::from_value(serde_json::json!({
            "byte_length": 1, "streams": { "video": { "width": 32, "height": 8 } }
        }))
        .expect("a fingerprint"),
    );
    project.validate().expect("valid");
    let recorded = plan(&project).expect("complete");
    let image = shown_image(&recorded);
    assert_eq!(image.size, Vec2::new(2.0, 0.5));
    assert_eq!(image.share, Vec2::new(1.0, 0.25));
    let StepOp::Generator {
        plan: Some(sized), ..
    } = &recorded.steps[1].op
    else {
        panic!("the layout");
    };
    let StepOp::Generator {
        plan: Some(canvas_sized),
        ..
    } = &before.op
    else {
        panic!("the layout");
    };
    assert_ne!(
        sized
            .layout()
            .expect("layout")
            .evaluate(MediaTime::ZERO)
            .key,
        canvas_sized
            .layout()
            .expect("layout")
            .evaluate(MediaTime::ZERO)
            .key
    );
}

#[test]
fn an_unconnected_shown_input_is_a_missing_input() {
    let project = project(composition(
        vec![node("panel", image_panel(&[("photo", None)]))],
        "panel",
    ));
    assert_eq!(
        plan(&project),
        Err(PlanError::MissingInput {
            node: node_id("panel"),
            input: "inputs.photo".into(),
        })
    );
}
