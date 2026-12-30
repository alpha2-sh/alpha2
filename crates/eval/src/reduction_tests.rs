use crate::{ActiveIndex, SampleContext, frame_needs, sample_vec2};
use alpha2_media::SourceId;
use alpha2_model::{
    Animated, Clip, ClipComposition, ClipId, Composition, CompositionId, CompositionNode,
    CubicBezier, EasingPoint, Extrapolation, FrameInterpolation, Interpolation, Keyframe,
    MediaKind, MediaSource, NodeId, NodeOp, Project, ProjectId, ProjectSettings, StepPosition,
    Steps, Timeline, Track, TrackId, TrackKind, ValueBezier, Vec2,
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

fn repeating(
    points: &[(i64, f32, Interpolation)],
    before: Extrapolation,
    after: Extrapolation,
) -> Animated<Vec2> {
    let Animated::Keyframes { keyframes, .. } = keyed(points) else {
        unreachable!("a keyed value");
    };
    Animated::Keyframes {
        keyframes,
        before,
        after,
    }
}

#[test]
fn a_peak_between_whole_steps_of_a_repeated_scale_decides() {
    let pulse = |largest: f32, start: i64| {
        [
            (start, 0.05, Interpolation::Linear),
            (start + SECOND / 10, largest, Interpolation::Linear),
            (start + SECOND / 5, 0.05, Interpolation::Linear),
            (start + SECOND, 0.05, Interpolation::Linear),
        ]
    };
    for around in [Extrapolation::Repeat, Extrapolation::PingPong] {
        for start in [-3 * SECOND, 40 * SECOND] {
            let of = |largest| {
                let scale = repeating(&pulse(largest, start), around, around);
                let mut project = project([scale]);
                first_clip(&mut project).timeline_range = range(0, 32 * SECOND);
                first_clip(&mut project).source_range = range(0, 32 * SECOND);
                reduction(&project)
            };
            assert_eq!(of(1.0), 1, "{around:?} from {start}");
            assert_eq!(of(0.12), 4, "{around:?} from {start}");
        }
    }
    let grows = [
        (0, 0.01, Interpolation::Linear),
        (SECOND, 0.02, Interpolation::Linear),
    ];
    for (after, expected) in [
        (Extrapolation::Hold, 16),
        (Extrapolation::Linear, 4),
        (Extrapolation::RepeatOffset, 4),
    ] {
        let scale = repeating(&grows, Extrapolation::Hold, after);
        assert_eq!(reduction(&project([scale])), expected, "{after:?}");
    }
}

#[test]
fn a_scale_that_follows_data_keeps_the_full_canvas() {
    let bound: Animated<Vec2> = serde_json::from_value(
        serde_json::json!({ "mode": "data", "data": "level", "channel": "all" }),
    )
    .expect("a bound scale");
    let one_axis = Animated::Split {
        channels: vec![
            Animated::Constant { value: 0.05 },
            serde_json::from_value(
                serde_json::json!({ "mode": "data", "data": "level", "channel": "all" }),
            )
            .expect("a bound number"),
        ],
    };
    for scale in [bound, one_axis] {
        let mut project = project([scale]);
        project.data = vec![
            serde_json::from_value(serde_json::json!({
                "id": "level", "anchor": { "type": "timeline" }, "kind": "scalars",
                "channels": ["all"], "interpolation": "hold",
                "times": [0, 1_000, 1_001], "values": [0.05, 1.0, 0.05]
            }))
            .expect("numbers"),
        ];
        assert_eq!(reduction(&project), 1);
    }
}

#[test]
fn a_blurred_clip_counts_the_scales_its_shutter_reaches() {
    let hold = Interpolation::Hold;
    let jumps = |time: i64, before: f32, after: f32| {
        project([keyed(&[
            (-SECOND, before, hold.clone()),
            (time, after, hold.clone()),
        ])])
    };
    for mut project in [jumps(0, 1.0, 0.05), jumps(10 * SECOND, 0.05, 1.0)] {
        assert_eq!(reduction(&project), 8);
        first_clip(&mut project).motion_blur = true;
        assert_eq!(reduction(&project), 1);
    }
}

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, bound: u16) -> u16 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u16::try_from((self.0 >> 33) % u64::from(bound)).expect("below a u16")
    }

    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * f32::from(self.below(1_000)) / 999.0
    }

    fn interpolation(&mut self) -> Interpolation {
        match self.below(6) {
            0 => Interpolation::Hold,
            1 => Interpolation::Linear,
            2 => Interpolation::CubicBezier(CubicBezier::new(
                self.between(0.0, 1.0),
                self.between(-3.0, 4.0),
                self.between(0.0, 1.0),
                self.between(-3.0, 4.0),
            )),
            3 => Interpolation::ValueBezier(ValueBezier::unweighted(
                self.between(-0.5, 0.5),
                self.between(-0.5, 0.5),
            )),
            4 => Interpolation::Steps(Steps {
                count: 3,
                position: StepPosition::Both,
            }),
            _ => Interpolation::Points {
                points: [0.2, 0.5, 0.7]
                    .map(|x| EasingPoint {
                        x,
                        y: self.between(-2.0, 3.0),
                    })
                    .into(),
            },
        }
    }

    fn extrapolation(&mut self) -> Extrapolation {
        [
            Extrapolation::Hold,
            Extrapolation::Linear,
            Extrapolation::Repeat,
            Extrapolation::RepeatOffset,
            Extrapolation::PingPong,
        ][usize::from(self.below(5))]
    }

    fn number(&mut self) -> Animated<f32> {
        let mut time = i64::from(self.below(300)) - 150;
        let largest = [0.03, 0.1, 0.25][usize::from(self.below(3))];
        let keyframes = (0..2 + self.below(3))
            .map(|_| {
                time += 1 + i64::from(self.below(60));
                Keyframe {
                    time: MediaTime(time),
                    value: self.between(-largest, largest),
                    interpolation: self.interpolation(),
                }
            })
            .collect();
        Animated::Keyframes {
            keyframes,
            before: self.extrapolation(),
            after: self.extrapolation(),
        }
    }
}

#[test]
fn no_drawn_scale_is_larger_than_the_one_a_source_is_stored_for() {
    let mut random = Lcg(3);
    let mut reduced = 0;
    for case in 0..3_000 {
        let channels = vec![random.number(), random.number()];
        let scale = Animated::Split { channels };
        let largest = (0..150)
            .map(|tick| sample_vec2(&scale, MediaTime(tick), &SampleContext::NONE))
            .map(|scale| scale.x.abs().max(scale.y.abs()))
            .fold(0.0, f32::max);
        let mut small = project([scale.clone()]);
        let clip = first_clip(&mut small);
        clip.timeline_range = range(0, 150);
        clip.source_range = range(0, 150);
        let (stored, wanted) = (reduction(&small), reduction(&project([uniform(largest)])));
        assert!(
            stored <= wanted,
            "{case}: 1/{stored}, not 1/{wanted}: {scale:?}"
        );
        let Animated::Split { channels } = &scale else {
            continue;
        };
        let once = channels.iter().all(|channel| {
            let ends = |extrapolation: &Extrapolation| {
                matches!(extrapolation, Extrapolation::Hold | Extrapolation::Linear)
            };
            matches!(channel, Animated::Keyframes { before, after, .. } if ends(before) && ends(after))
        });
        if once {
            assert_eq!(stored, wanted, "{case}: {scale:?}");
        }
        reduced += u32::from(stored > 1);
    }
    assert!(reduced > 200, "{reduced}");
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
