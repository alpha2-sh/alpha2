use crate::{ActiveIndex, frame_needs};
use alpha2_media::SourceId;
use alpha2_model::{
    Animated, Clip, ClipComposition, ClipId, Composition, CompositionId, CompositionNode,
    CubicBezier, FrameInterpolation, Interpolation, Keyframe, MediaKind, MediaSource, NodeId,
    NodeOp, Project, ProjectId, ProjectSettings, Timeline, Track, TrackId, TrackKind, Vec2,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};

const SECOND: i64 = 120_000;

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

fn source(name: &str) -> SourceId {
    SourceId::new(name).expect("source")
}

fn uniform(scale: f32) -> Animated<Vec2> {
    Animated::Constant {
        value: Vec2::new(scale, scale),
    }
}

/// One track per clip, each clip showing `picture` over the first ten seconds.
fn project(scales: impl IntoIterator<Item = Animated<Vec2>>) -> Project {
    let mut project = Project::new(
        ProjectId::new("project").expect("project"),
        "test",
        ProjectSettings::new(1920, 1080, FrameRate::new(30, 1).expect("rate"), 48_000)
            .expect("settings"),
    );
    project.sources = ["picture", "other"]
        .map(|name| MediaSource::new(source(name), format!("asset://{name}"), MediaKind::Video))
        .into();
    project.timeline = Timeline {
        tracks: scales
            .into_iter()
            .enumerate()
            .map(|(index, scale)| {
                let mut track = Track::new(
                    TrackId::new(format!("track-{index}")).expect("track"),
                    "video",
                    TrackKind::Video,
                );
                let mut clip = Clip::new(
                    ClipId::new(format!("clip-{index}")).expect("clip"),
                    source("picture"),
                    range(0, 10 * SECOND),
                    range(0, 10 * SECOND),
                );
                clip.visual.scale = scale;
                track.clips.push(clip);
                track
            })
            .collect(),
    };
    project
}

fn reduction(project: &Project) -> u32 {
    let index = ActiveIndex::build(project).expect("a valid project");
    index.source_reductions(project).of(&source("picture"))
}

fn first_clip(project: &mut Project) -> &mut Clip {
    &mut project.timeline.tracks[0].clips[0]
}

fn keyed(points: &[(i64, f32, Interpolation)]) -> Animated<Vec2> {
    Animated::keyed(
        points
            .iter()
            .map(|(time, scale, interpolation)| Keyframe {
                time: MediaTime(*time),
                value: Vec2::new(*scale, *scale),
                interpolation: interpolation.clone(),
            })
            .collect(),
    )
}

#[test]
fn a_small_constant_scale_reduces_its_source() {
    for (scale, expected) in [
        (1.0, 1),
        (0.25, 2),
        (0.16, 2),
        (0.125, 4),
        (0.0625, 8),
        (0.05, 8),
        (0.031_25, 16),
        (0.001, 16),
        (0.0, 16),
        (-0.1, 4),
    ] {
        assert_eq!(reduction(&project([uniform(scale)])), expected, "{scale}");
    }
}

#[test]
fn a_scale_just_above_a_quarter_does_not() {
    assert_eq!(reduction(&project([uniform(0.251)])), 1);
    let wide = Animated::Constant {
        value: Vec2::new(0.05, 0.6),
    };
    assert_eq!(reduction(&project([wide])), 1);
}

#[test]
fn the_largest_scale_of_an_animated_clip_decides() {
    let hold = Interpolation::Hold;
    let settles = keyed(&[
        (0, 0.0, Interpolation::Linear),
        (5 * SECOND, 0.24, hold.clone()),
    ]);
    assert_eq!(reduction(&project([settles])), 2);
    let overshoots = keyed(&[
        (
            0,
            0.0,
            Interpolation::CubicBezier(CubicBezier::new(0.34, 1.56, 0.64, 1.0)),
        ),
        (5 * SECOND, 0.24, hold.clone()),
    ]);
    assert_eq!(reduction(&project([overshoots])), 1);
    let one_frame_wide = keyed(&[
        (0, 0.05, hold.clone()),
        (SECOND + 1, 1.0, hold.clone()),
        (SECOND + 4_001, 0.05, hold.clone()),
    ]);
    assert_eq!(reduction(&project([one_frame_wide])), 1);
    let after_the_clip = keyed(&[(0, 0.05, hold.clone()), (11 * SECOND, 1.0, hold)]);
    assert_eq!(reduction(&project([after_the_clip])), 8);
}

#[test]
fn the_largest_reader_of_a_source_decides() {
    let together = project([uniform(0.05), uniform(0.2), uniform(0.01)]);
    assert_eq!(reduction(&together), 2);
}

#[test]
fn a_composition_mask_correction_or_mix_keeps_the_full_canvas() {
    let id = |name: &str| NodeId::new(name).expect("node");
    let composition_of = |op: NodeOp| {
        let mut composition = Composition::new(CompositionId::new("look").expect("composition"));
        composition.nodes = vec![CompositionNode::new(id("only"), op)];
        composition.output = Some(id("only"));
        composition
    };
    let shows_look = || ClipComposition::new(CompositionId::new("look").expect("composition"));

    let mut composed = project([uniform(0.05)]);
    composed.compositions = vec![composition_of(NodeOp::Clip {})];
    first_clip(&mut composed).composition = Some(shows_look());
    assert_eq!(reduction(&composed), 1, "composition");

    let mut read_by_a_step = project([uniform(0.05), uniform(0.05)]);
    let media = serde_json::from_value(serde_json::json!({
        "type": "media", "source_id": "picture", "start": 0
    }))
    .expect("a media node");
    read_by_a_step.compositions = vec![composition_of(media)];
    let reader = first_clip(&mut read_by_a_step);
    reader.source_id = source("other");
    reader.composition = Some(shows_look());
    assert_eq!(reduction(&read_by_a_step), 1, "composition step");

    let mut masked = project([uniform(0.05)]);
    first_clip(&mut masked).masks = vec![
        serde_json::from_value(serde_json::json!({
            "shape": { "type": "rectangle",
                "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                "size": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } } }
        }))
        .expect("a mask"),
    ];
    assert_eq!(reduction(&masked), 1, "mask");

    let mut corrected = project([uniform(0.05)]);
    corrected.data = vec![
        serde_json::from_value(serde_json::json!({
            "id": "steady", "anchor": { "type": "source", "source_id": "picture" },
            "kind": "similarity", "interpolation": "hold", "times": [0],
            "values": [0.1, -0.2, 30.0, 0.8]
        }))
        .expect("a similarity"),
    ];
    first_clip(&mut corrected).visual.correction = Some(
        serde_json::from_value(serde_json::json!({ "data": "steady" })).expect("a correction"),
    );
    assert_eq!(reduction(&corrected), 1, "correction");

    let mut mixed = project([uniform(0.05)]);
    first_clip(&mut mixed).frame_interpolation = FrameInterpolation::Mix;
    assert_eq!(reduction(&mixed), 1, "mix");
}

#[test]
fn the_reduction_is_the_same_at_every_time() {
    let project = project([keyed(&[
        (0, 0.01, Interpolation::Linear),
        (9 * SECOND, 0.2, Interpolation::Hold),
    ])]);
    let index = ActiveIndex::build(&project).expect("a valid project");
    for second in 0..10 {
        let needs = frame_needs(&project, &index, MediaTime(second * SECOND)).expect("needs");
        assert_eq!(needs[0].reduction, 2, "at {second} s");
    }
}

#[test]
fn a_source_drawn_larger_after_an_edit_is_named() {
    let table = |project: &Project| {
        ActiveIndex::build(project)
            .expect("a valid project")
            .source_reductions(project)
            .clone()
    };
    let small = table(&project([uniform(0.05)]));
    let large = table(&project([uniform(0.2)]));
    assert_eq!(
        small.grown_in(&large).collect::<Vec<_>>(),
        [&source("picture")]
    );
    assert_eq!(large.grown_in(&small).count(), 0);
}
