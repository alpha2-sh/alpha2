use alpha2_media::{IdError, SourceId};
use alpha2_model::{
    Animated, AnimatedPoint, Clip, ClipId, Interpolation, Keyframe, MediaKind, MediaSource,
    Project, ProjectId, ProjectSettings, Timeline, Track, TrackId, TrackKind, Vec2,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use std::collections::BTreeMap;

use crate::*;

thread_local! {
    pub(crate) static VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn id<T>(make: impl FnOnce(String) -> Result<T, IdError>, value: &str) -> T {
    make(value.to_owned()).expect("test ID is non-empty")
}

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

fn project() -> Project {
    let video = id(SourceId::new, "video");
    let audio = id(SourceId::new, "audio");
    let mut video_track = Track::new(id(TrackId::new, "v1"), "video", TrackKind::Video);
    video_track.clips.push(Clip::new(
        id(ClipId::new, "clip-v"),
        video.clone(),
        range(100, 200),
        range(1_000, 1_200),
    ));
    let mut audio_track = Track::new(id(TrackId::new, "a1"), "audio", TrackKind::Audio);
    audio_track.clips.push(Clip::new(
        id(ClipId::new, "clip-a"),
        audio.clone(),
        range(150, 250),
        range(2_000, 2_100),
    ));
    Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: id(ProjectId::new, "project"),
        name: "test".into(),
        audio: alpha2_model::MasterAudio::default(),
        settings: ProjectSettings::new(
            1,
            1,
            FrameRate::new(24, 1).expect("valid frame rate"),
            48_000,
        )
        .expect("valid settings"),
        sources: vec![
            MediaSource::new(video, "asset://video", MediaKind::Video),
            MediaSource::new(audio, "asset://audio", MediaKind::Audio),
        ],
        effect_resources: Vec::new(),
        compositions: Vec::new(),
        timeline: Timeline {
            tracks: vec![video_track, audio_track],
        },
    }
}

#[test]
fn index_finds_half_open_active_intervals() {
    let project = project();
    let index = ActiveIndex::build(&project).expect("valid project");
    assert_eq!(index.len(), 2);
    assert_eq!(
        evaluate(&project, &index, MediaTime(99))
            .expect("matching index")
            .visual,
        [] as [frame::ActiveClip<'_>; 0]
    );
    let at_start = evaluate(&project, &index, MediaTime(100)).expect("matching index");
    assert_eq!(at_start.visual[0].source_time, MediaTime(1_000));
    assert_eq!(
        evaluate(&project, &index, MediaTime(200))
            .expect("matching index")
            .visual,
        [] as [frame::ActiveClip<'_>; 0]
    );
}

#[test]
fn retime_map_is_integer_and_deterministic() {
    let project = project();
    let index = ActiveIndex::build(&project).expect("valid project");
    let frame = evaluate(&project, &index, MediaTime(175)).expect("matching index");
    assert_eq!(frame.visual[0].source_time, MediaTime(1_150));
    assert_eq!(frame.audio[0].source_time, MediaTime(2_025));
}

#[test]
fn frame_needs_are_deduplicated() {
    let mut project = project();
    let mut copied_track = project.timeline.tracks[0].clone();
    copied_track.id = id(TrackId::new, "v2");
    copied_track.clips[0].id = id(ClipId::new, "clip-v-copy");
    project.timeline.tracks.push(copied_track);
    let index = ActiveIndex::build(&project).expect("valid project");
    let needs = frame_needs(&project, &index, MediaTime(175)).expect("matching index");
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0].clip_id.as_str(), "clip-v");
}

#[test]
fn an_adjustment_clip_needs_no_source_frame_and_reports_its_media_steps() {
    use alpha2_model::{
        ClipComposition, Composition, CompositionId, CompositionNode, NodeId, NodeOp,
    };
    let node = |name: &str| id(NodeId::new, name);
    let mut project = project();
    let adjust = id(SourceId::new, "adjust");
    let grain = id(SourceId::new, "grain");
    project
        .sources
        .push(MediaSource::adjustment(adjust.clone()));
    project.sources.push(MediaSource::new(
        grain.clone(),
        "asset://grain",
        MediaKind::Video,
    ));
    let look = id(CompositionId::new, "look");
    project.compositions.push(Composition {
        id: look.clone(),
        nodes: vec![
            CompositionNode::new(node("clip"), NodeOp::Clip {}),
            CompositionNode::new(
                node("grain"),
                NodeOp::Media {
                    source_id: grain.clone(),
                    start: MediaTime(500),
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                },
            ),
            CompositionNode::new(
                node("mix"),
                NodeOp::KeyMix {
                    backdrop: Some(node("clip")),
                    input: Some(node("grain")),
                    mask: None,
                    opacity: Animated::Constant { value: 0.5 },
                },
            ),
        ],
        output: Some(node("mix")),
        inputs: Vec::new(),
        controls: Vec::new(),
    });
    let mut track = Track::new(id(TrackId::new, "v2"), "adjust", TrackKind::Video);
    let mut clip = Clip::new(
        id(ClipId::new, "clip-adjust"),
        adjust.clone(),
        range(100, 200),
        range(7_000, 7_100),
    );
    clip.composition = Some(ClipComposition::new(look));
    track.clips.push(clip);
    project.timeline.tracks.push(track);
    project.validate().expect("an adjustment layer");
    let index = ActiveIndex::build(&project).expect("valid project");
    let frame = evaluate(&project, &index, MediaTime(175)).expect("matching index");
    let adjustment = &frame.visual[1];
    assert!(adjustment.adjustment && !frame.visual[0].adjustment);
    assert!(!adjustment.needs_source());
    assert_eq!(
        (
            adjustment.generator,
            adjustment.plan,
            adjustment.source_composition,
            adjustment.correction
        ),
        (None, None, None, None)
    );
    let needs = frame_needs(&project, &index, MediaTime(175)).expect("matching index");
    assert_eq!(
        needs
            .iter()
            .map(|need| (
                need.clip_id.as_str(),
                need.reader.as_ref().map(NodeId::as_str),
                need.source_id.as_str(),
                need.media_time
            ))
            .collect::<Vec<_>>(),
        [
            ("clip-v", None, "video", MediaTime(1_150)),
            ("clip-adjust", Some("grain"), "grain", MediaTime(575)),
        ]
    );
}

#[test]
fn frame_needs_preserve_consumers_of_distinct_source_times() {
    let mut project = project();
    let mut copied_track = project.timeline.tracks[0].clone();
    copied_track.id = id(TrackId::new, "v2");
    copied_track.clips[0].id = id(ClipId::new, "clip-v-copy");
    copied_track.clips[0].source_range = range(3_000, 3_200);
    project.timeline.tracks.push(copied_track);
    let index = ActiveIndex::build(&project).expect("valid project");
    let needs = frame_needs(&project, &index, MediaTime(175)).expect("matching index");
    let visual = &needs[..2];
    assert_eq!(visual[0].clip_id.as_str(), "clip-v");
    assert_eq!(visual[0].media_time, MediaTime(1_150));
    assert_eq!(visual[1].clip_id.as_str(), "clip-v-copy");
    assert_eq!(visual[1].media_time, MediaTime(3_150));
}

fn keyframes<T>(points: [(i64, T, Interpolation); 2]) -> Animated<T> {
    Animated::keyed(
        points
            .into_iter()
            .map(|(time, value, interpolation)| Keyframe {
                time: MediaTime(time),
                value,
                interpolation,
            })
            .collect(),
    )
}

fn visual_at(project: &Project, time: i64) -> EvaluatedVisual {
    let index = ActiveIndex::build(project).expect("valid project");
    evaluate(project, &index, MediaTime(time))
        .expect("matching index")
        .visual[0]
        .visual
        .expect("visual track")
}

#[test]
fn visual_animation_interpolates_numerically_including_rotation() {
    let mut project = project();
    let visual = &mut project.timeline.tracks[0].clips[0].visual;
    visual.position = AnimatedPoint::from(keyframes([
        (100, Vec2::new(0.0, 0.0), Interpolation::Linear),
        (200, Vec2::new(1.0, 1.0), Interpolation::Hold),
    ]));
    // Two turns, not the shortest path: 0 -> 720 is 360 halfway.
    visual.rotation_degrees = keyframes([
        (100, 0.0, Interpolation::Linear),
        (200, 720.0, Interpolation::Hold),
    ]);
    let halfway = visual_at(&project, 150);
    assert_eq!(halfway.position, Vec2::new(0.5, 0.5));
    assert!((halfway.rotation_degrees - 360.0).abs() < f32::EPSILON);

    // 350 -> 10 turns back through 180, as After Effects, Lottie, and CSS do.
    project.timeline.tracks[0].clips[0].visual.rotation_degrees = keyframes([
        (100, 350.0, Interpolation::Linear),
        (200, 10.0, Interpolation::Hold),
    ]);
    assert!((visual_at(&project, 150).rotation_degrees - 180.0).abs() < f32::EPSILON);
}

#[test]
fn a_cubic_bezier_segment_eases_between_its_keyframes() {
    let ease = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.25, 0.1, 0.25, 1.0));
    let mut project = project();
    project.timeline.tracks[0].clips[0].visual.scale = keyframes([
        (100, Vec2::new(1.0, 2.0), ease),
        (200, Vec2::new(3.0, 2.0), Interpolation::Hold),
    ]);
    // CSS `ease` at x = 0.5 is 0.802403...; 1 + 2 * 0.802403 = 2.604807.
    let scale = visual_at(&project, 150).scale;
    assert!((scale.x - 2.604_807).abs() < 1e-5, "{scale:?}");
    assert!((scale.y - 2.0).abs() < f32::EPSILON);
    assert_eq!(visual_at(&project, 100).scale, Vec2::new(1.0, 2.0));
    assert_eq!(visual_at(&project, 199).scale.x.to_bits(), {
        #[allow(clippy::cast_possible_truncation)]
        let expected =
            (1.0 + 2.0 * alpha2_model::CubicBezier::new(0.25, 0.1, 0.25, 1.0).apply(0.99)) as f32;
        expected.to_bits()
    });
}

#[test]
fn an_overshooting_curve_keeps_opacity_in_its_domain_only() {
    let back = Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.34, 1.56, 0.64, 1.0));
    let mut project = project();
    let visual = &mut project.timeline.tracks[0].clips[0].visual;
    visual.opacity = keyframes([(100, 0.0, back.clone()), (200, 1.0, Interpolation::Hold)]);
    visual.position = AnimatedPoint::from(keyframes([
        (100, Vec2::new(0.0, 0.0), back),
        (200, Vec2::new(1.0, 1.0), Interpolation::Hold),
    ]));
    let evaluated = visual_at(&project, 170);
    assert!(evaluated.position.x > 1.0, "position keeps the overshoot");
    assert!(
        evaluated.opacity.to_bits() == 1.0_f32.to_bits(),
        "opacity is clamped"
    );
}

/// `project`'s first clip shown through one effect node.
fn with_effect(project: &mut Project, effect: alpha2_model::ClipEffect) {
    use alpha2_model::{
        ClipComposition, Composition, CompositionId, CompositionNode, NodeId, NodeOp,
    };
    let node = |value: &str| id(NodeId::new, value);
    let composition = id(CompositionId::new, "look");
    project.compositions = vec![Composition {
        id: composition.clone(),
        nodes: vec![
            CompositionNode::new(node("clip"), NodeOp::Clip {}),
            CompositionNode::new(
                node("fx"),
                NodeOp::Effect {
                    input: Some(node("clip")),
                    inputs: BTreeMap::new(),
                    effect,
                },
            ),
        ],
        output: Some(node("fx")),
        inputs: Vec::new(),
        controls: Vec::new(),
    }];
    project.timeline.tracks[0].clips[0].composition = Some(ClipComposition::new(composition));
}

/// The effect run by the output step of a clip's composition.
fn output_effect<'a>(clip: &ActiveClip<'a>) -> ActiveEffect<'a> {
    let composition = clip.composition.expect("a composition");
    let plan = composition.plan();
    let StepOp::Effect { effect, .. } = &plan.steps[plan.output].op else {
        panic!("an effect output");
    };
    ActiveEffect::new(effect, composition.time(), crate::SampleContext::NONE)
}

#[test]
fn evaluation_preserves_effect_order_parameters_and_blend_mode() {
    let mut project = project();
    let effects = [alpha2_model::ClipEffect {
        id: "test.tint".into(),
        version: 2,
        resources: BTreeMap::new(),
        params: BTreeMap::from([(
            "tint".into(),
            Animated::Constant {
                value: alpha2_model::EffectValue::Color([0.5, 1.0, 1.0, 1.0]),
            },
        )]),
    }];
    project.timeline.tracks[0].clips[0].blend_mode = alpha2_model::ClipBlendMode::Screen;
    with_effect(&mut project, effects[0].clone());
    let index = ActiveIndex::build(&project).expect("valid project");
    let active = &evaluate(&project, &index, MediaTime(150))
        .expect("matching index")
        .visual[0];
    assert_eq!(active.blend_mode, alpha2_model::ClipBlendMode::Screen);
    let effect = output_effect(active);
    assert_eq!(effect.authored(), &effects[0]);
    assert_eq!((effect.id(), effect.version()), ("test.tint", 2));
    assert_eq!(
        effect.param("tint"),
        Some(EffectParamValue {
            value: alpha2_model::EffectValue::Color([0.5, 1.0, 1.0, 1.0]),
            interpolated: false,
        })
    );
}

#[test]
fn colors_interpolate_premultiplied() {
    use alpha2_model::EffectValue;

    let ramp = |start: [f32; 4], end: [f32; 4]| {
        Animated::keyed(vec![
            Keyframe {
                time: MediaTime(0),
                value: EffectValue::Color(start),
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime(100),
                value: EffectValue::Color(end),
                interpolation: Interpolation::Hold,
            },
        ])
    };
    // Premultiplied: red keeps its value while alpha rises, instead of [0.5, 0, 0, 0.5].
    let fade = ramp([0.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(
        sample_effect_param(&fade, MediaTime(50), &crate::SampleContext::NONE).value,
        EffectValue::Color([1.0, 0.0, 0.0, 0.5])
    );
    let opaque = ramp([0.0, 0.2, 1.0, 1.0], [1.0, 0.6, 0.0, 1.0]);
    let EffectValue::Color(mid) =
        sample_effect_param(&opaque, MediaTime(25), &crate::SampleContext::NONE).value
    else {
        panic!("a color");
    };
    for (actual, expected) in mid.into_iter().zip([0.25, 0.3, 0.75, 1.0]) {
        assert!((actual - expected).abs() < 1e-6, "{mid:?}");
    }
}

#[test]
fn vec4_parameters_interpolate_component_by_component() {
    use alpha2_model::EffectValue;

    // A fourth component of 0 here is a threshold, not alpha, so the others must not jump.
    let steps = Animated::keyed(vec![
        Keyframe {
            time: MediaTime(0),
            value: EffectValue::Vec4([0.0, 0.2, 0.4, 0.0]),
            interpolation: Interpolation::Linear,
        },
        Keyframe {
            time: MediaTime(100),
            value: EffectValue::Vec4([0.6, 0.8, 1.0, 1.0]),
            interpolation: Interpolation::Hold,
        },
    ]);
    for (time, expected) in [
        (1, [0.006, 0.206, 0.406, 0.01]),
        (25, [0.15, 0.35, 0.55, 0.25]),
        (50, [0.3, 0.5, 0.7, 0.5]),
    ] {
        let EffectValue::Vec4(value) =
            sample_effect_param(&steps, MediaTime(time), &crate::SampleContext::NONE).value
        else {
            panic!("a vec4");
        };
        for (actual, expected) in value.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-6, "{time}: {value:?}");
        }
    }
}

#[test]
fn effect_parameters_are_sampled_at_the_composition_time() {
    use alpha2_model::{CubicBezier, EffectValue};

    // The clip starts at 100, so composition time is the timeline time less 100.
    let animated = |start: EffectValue, end: EffectValue, curve: Interpolation| {
        Animated::keyed(vec![
            Keyframe {
                time: MediaTime(0),
                value: start,
                interpolation: curve,
            },
            Keyframe {
                time: MediaTime(100),
                value: end,
                interpolation: Interpolation::Hold,
            },
        ])
    };
    let back = Interpolation::CubicBezier(CubicBezier::new(0.34, 1.56, 0.64, 1.0));
    let mut project = project();
    with_effect(
        &mut project,
        alpha2_model::ClipEffect {
            id: "test.blur".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::from([
                (
                    "radius".into(),
                    animated(
                        EffectValue::Float(0.0),
                        EffectValue::Float(0.5),
                        Interpolation::Linear,
                    ),
                ),
                (
                    "tint".into(),
                    animated(
                        EffectValue::Color([0.0, 0.0, 0.0, 1.0]),
                        EffectValue::Color([1.0, 1.0, 1.0, 1.0]),
                        back.clone(),
                    ),
                ),
                (
                    "mode".into(),
                    animated(
                        EffectValue::Enum(0),
                        EffectValue::Enum(3),
                        Interpolation::Hold,
                    ),
                ),
            ]),
        },
    );
    let index = ActiveIndex::build(&project).expect("valid project");
    let param = |time: i64, name: &str| {
        output_effect(
            &evaluate(&project, &index, MediaTime(time))
                .expect("matching index")
                .visual[0],
        )
        .param(name)
        .expect("authored parameter")
    };
    assert_eq!(
        param(100, "radius"),
        EffectParamValue {
            value: EffectValue::Float(0.0),
            interpolated: false
        }
    );
    assert_eq!(
        param(150, "radius"),
        EffectParamValue {
            value: EffectValue::Float(0.25),
            interpolated: true
        }
    );
    assert_eq!(param(199, "radius").value, EffectValue::Float(0.495));
    let EffectValue::Color(tint) = param(170, "tint").value else {
        panic!("a color");
    };
    assert!(matches!(back.shape(0.7), alpha2_model::SegmentShape::Amount(amount) if amount > 1.0));
    assert_eq!(tint.map(f32::to_bits), [1.0_f32.to_bits(); 4]);
    // Enum keyframes hold. The clip ends at 200, so the last keyframe is sampled directly.
    assert_eq!(param(199, "mode").value, EffectValue::Enum(0));
    let alpha2_model::NodeOp::Effect { effect, .. } = &project.compositions[0].nodes[1].op else {
        panic!("an effect node");
    };
    assert_eq!(
        sample_effect_param(
            &effect.params["mode"],
            MediaTime(100),
            &crate::SampleContext::NONE
        )
        .value,
        EffectValue::Enum(3)
    );
}

/// A project whose single video track holds `frames` of transition between
/// two clips, starting on frame 3 at `rate`.
fn transition_project(rate: FrameRate, frames: i64) -> (Project, i64) {
    let mut project = project();
    project.settings = ProjectSettings::new(1, 1, rate, 48_000).expect("valid settings");
    let frame = |index: i64| rate.frame_start(index).expect("frame").ticks();
    let (start, end) = (frame(3), frame(3 + frames));
    let from = &mut project.timeline.tracks[0].clips[0];
    from.timeline_range = range(0, end);
    from.source_range = range(0, end);
    let mut to_clip = from.clone();
    to_clip.id = id(ClipId::new, "clip-to");
    to_clip.timeline_range = range(start, frame(60));
    to_clip.source_range = range(0, frame(60) - start);
    project.timeline.tracks[0].clips.push(to_clip);
    project.timeline.tracks[0].transitions = vec![alpha2_model::ClipTransition {
        from_clip: id(ClipId::new, "clip-v"),
        to_clip: id(ClipId::new, "clip-to"),
        timeline_range: range(start, end),
        easing: alpha2_model::Easing::Linear,
        effect: alpha2_model::ClipEffect {
            id: "alpha2.transition.fade".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::new(),
        },
    }];
    (project, start)
}

fn progress_at(project: &Project, time: i64) -> f32 {
    let index = ActiveIndex::build(project).expect("valid transition project");
    let frame = evaluate(project, &index, MediaTime(time)).expect("matching index");
    assert_eq!(frame.transitions.len(), 1, "at {time}");
    frame.transitions[0].progress
}

#[test]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn a_transitions_frames_sample_progress_at_their_centres() {
    // Frame i shows (i + 0.5) / N; played backwards it shows 1 - p.
    for rate in [
        FrameRate::new(30, 1).expect("rate"),
        FrameRate::new(24, 1).expect("rate"),
        FrameRate::new(30_000, 1_001).expect("rate"),
    ] {
        for frames in [1_i64, 2, 4, 30] {
            let (project, _) = transition_project(rate, frames);
            let progress = (0..frames)
                .map(|offset| {
                    progress_at(
                        &project,
                        rate.frame_start(3 + offset).expect("frame").ticks(),
                    )
                })
                .collect::<Vec<_>>();
            for (offset, value) in progress.iter().enumerate() {
                let expected = ((offset as f64 + 0.5) / frames as f64) as f32;
                assert_eq!(
                    value.to_bits(),
                    expected.to_bits(),
                    "{rate:?} N={frames} frame {offset}: {value} != {expected}"
                );
            }
            for (forward, backward) in progress.iter().zip(progress.iter().rev()) {
                assert!(
                    (forward + backward - 1.0).abs() < 1e-6,
                    "{rate:?} N={frames}"
                );
            }
        }
    }
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn progress_is_continuous_between_frames_and_eased_after_centring() {
    let rate = FrameRate::new(30, 1).expect("rate");
    let (mut project, start) = transition_project(rate, 4);
    let duration = 4 * 4_000;
    let mut previous = progress_at(&project, start);
    assert!((previous - 2_000.0 / duration as f32).abs() < 1e-6);
    for time in (start + 1..start + duration).step_by(97) {
        let value = progress_at(&project, time);
        let expected = ((time - start + 2_000) as f32 / duration as f32).min(1.0);
        assert!(
            (value - expected).abs() < 1e-6,
            "at {time}: {value} != {expected}"
        );
        assert!(value >= previous);
        previous = value;
    }
    assert_eq!(
        progress_at(&project, start + duration - 1).to_bits(),
        1.0_f32.to_bits()
    );

    for (x1, y1, x2, y2) in [
        (0.42, 0.0, 1.0, 1.0),
        (0.0, 0.0, 0.58, 1.0),
        (0.42, 0.0, 0.58, 1.0),
    ] {
        let easing =
            alpha2_model::Easing::CubicBezier(alpha2_model::CubicBezier::new(x1, y1, x2, y2));
        project.timeline.tracks[0].transitions[0].easing = easing.clone();
        #[allow(clippy::cast_possible_truncation)]
        let expected = easing.apply(0.375) as f32;
        assert_eq!(
            progress_at(&project, start + 4_000).to_bits(),
            expected.to_bits(),
            "{easing:?}"
        );
    }

    // Transition shaders are defined on 0..=1, so an overshoot is clamped.
    let back = alpha2_model::CubicBezier::new(0.34, 1.56, 0.64, 1.0);
    assert!(back.apply(0.875) > 1.0);
    project.timeline.tracks[0].transitions[0].easing = alpha2_model::Easing::CubicBezier(back);
    assert_eq!(
        progress_at(&project, start + 3 * 4_000).to_bits(),
        1.0_f32.to_bits()
    );
}

#[test]
fn a_transition_takes_steps_and_a_table() {
    use alpha2_model::{Easing, EasingPoint, StepPosition, Steps};
    let rate = FrameRate::new(30, 1).expect("rate");
    let frames = 8;
    let (mut project, _) = transition_project(rate, frames);
    let table = Easing::Points {
        points: vec![
            EasingPoint { x: 0.25, y: 0.75 },
            EasingPoint { x: 0.5, y: 0.5 },
        ],
    };
    for easing in [
        Easing::Steps(Steps {
            count: 4,
            position: StepPosition::Start,
        }),
        Easing::Steps(Steps {
            count: 3,
            position: StepPosition::None,
        }),
        table,
    ] {
        project.timeline.tracks[0].transitions[0].easing = easing.clone();
        project.validate().expect("a valid transition");
        for offset in 0..frames {
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                reason = "a count of frames, and progress stored as `f32`"
            )]
            let expected = easing.apply((offset as f64 + 0.5) / frames as f64) as f32;
            let shown = progress_at(
                &project,
                rate.frame_start(3 + offset).expect("frame").ticks(),
            );
            assert_eq!(
                shown.to_bits(),
                expected.to_bits(),
                "{easing:?} frame {offset}"
            );
        }
    }
    project.timeline.tracks[0].transitions[0].easing = Easing::Steps(Steps {
        count: 0,
        position: StepPosition::End,
    });
    assert!(project.validate().is_err());
}

#[test]
fn extreme_keyframe_times_and_values_remain_finite() {
    let mut project = project();
    let clip = &mut project.timeline.tracks[0].clips[0];
    clip.timeline_range = range(0, 1);
    clip.source_range = range(0, 1);
    clip.visual.rotation_degrees = Animated::keyed(vec![
        Keyframe {
            time: MediaTime(-alpha2_time::MAX_SERIALIZED_TICKS),
            value: -3.0e38,
            interpolation: Interpolation::Linear,
        },
        Keyframe {
            time: MediaTime(alpha2_time::MAX_SERIALIZED_TICKS),
            value: 3.0e38,
            interpolation: Interpolation::Hold,
        },
    ]);
    let index = ActiveIndex::build(&project).expect("finite keyframes are valid");
    let rotation = evaluate(&project, &index, MediaTime::ZERO)
        .expect("extreme timeline interpolation")
        .visual[0]
        .visual
        .expect("video visual")
        .rotation_degrees;
    assert!(rotation.is_finite());
}

#[test]
fn audio_span_reports_overlap_and_ignores_visual_tracks() {
    let project = project();
    let index = ActiveIndex::build(&project).expect("valid project");

    // The audio clip occupies [150, 250); the video clip [100, 200) is excluded.
    let span = crate::evaluate_audio(&project, &index, range(100, 300)).expect("span");
    assert_eq!(span.clips.len(), 1);
    let clip = &span.clips[0];
    assert_eq!(clip.clip_id.as_str(), "clip-a");
    assert_eq!(clip.timeline_range, range(150, 250));
    assert_eq!(clip.active_range, range(150, 250));

    let span = crate::evaluate_audio(&project, &index, range(200, 220)).expect("span");
    assert_eq!(span.clips[0].active_range, range(200, 220));

    assert_eq!(
        crate::evaluate_audio(&project, &index, range(250, 300))
            .expect("span")
            .clips,
        [] as [audio::ActiveAudioClip<'_>; 0]
    );
    assert_eq!(
        crate::evaluate_audio(&project, &index, range(100, 150))
            .expect("span")
            .clips,
        [] as [audio::ActiveAudioClip<'_>; 0]
    );
}

#[test]
fn audio_span_reports_the_retime_ratio_and_source_mapping() {
    let project = project();
    let index = ActiveIndex::build(&project).expect("valid project");
    let span = crate::evaluate_audio(&project, &index, range(150, 250)).expect("span");
    let clip = &span.clips[0];

    assert!((clip.speed() - 1.0).abs() < f64::EPSILON);
    assert_eq!(clip.source_time_at(MediaTime(150)), Some(MediaTime(2_000)));
    assert_eq!(clip.source_time_at(MediaTime(200)), Some(MediaTime(2_050)));
}

#[test]
fn audio_span_rejects_an_index_built_for_another_project() {
    let project = project();
    let index = ActiveIndex::build(&project).expect("valid project");
    let mut other = project.clone();
    other.id = id(ProjectId::new, "other-project");
    assert!(matches!(
        crate::evaluate_audio(&other, &index, range(150, 250)),
        Err(crate::EvalError::IndexProjectMismatch { .. })
    ));
}

#[test]
fn a_visual_clip_joins_the_audio_span_when_its_source_has_audio() {
    let mut project = project();
    // The fixture's video clip occupies [100, 200) on a visual track.
    let index = ActiveIndex::build(&project).expect("valid project");
    let span = crate::evaluate_audio(&project, &index, range(100, 150)).expect("span");
    assert!(span.clips.is_empty(), "a silent video source stays out");

    project.sources[0].has_audio = true;
    let index = ActiveIndex::build(&project).expect("valid project");
    let span = crate::evaluate_audio(&project, &index, range(100, 150)).expect("span");
    assert_eq!(span.clips.len(), 1);
    assert_eq!(span.clips[0].clip_id.as_str(), "clip-v");
    assert!(span.clips[0].visual_track);

    let frame = crate::evaluate(&project, &index, MediaTime(120)).expect("frame");
    assert_eq!(frame.visual.len(), 1);
    assert!(
        frame.audio.is_empty(),
        "visual clips stay out of frame.audio"
    );
}

#[test]
fn overlapping_audio_clips_are_all_reported_in_mix_order() {
    let mut project = project();
    let mut second = project.timeline.tracks[1].clips[0].clone();
    second.id = id(ClipId::new, "clip-a2");
    second.timeline_range = range(200, 300);
    project.timeline.tracks[1].clips.push(second);
    let index = ActiveIndex::build(&project).expect("overlapping audio is valid");

    // [150,250) and [200,300) overlap on [200,250).
    let span = crate::evaluate_audio(&project, &index, range(200, 250)).expect("span");
    assert_eq!(span.clips.len(), 2);
    assert_eq!(span.clips[0].clip_id.as_str(), "clip-a");
    assert_eq!(span.clips[1].clip_id.as_str(), "clip-a2");
    assert!(
        span.clips
            .iter()
            .all(|clip| clip.active_range == range(200, 250))
    );
}

#[test]
fn the_index_knows_its_deepest_overlap_for_sizing_an_evaluation() {
    let mut project = project();
    let template = project.timeline.tracks[1].clips[0].clone();
    // Nested inside two others, then one butted against the last end.
    for (name, start, end) in [
        ("clip-a2", 200, 300),
        ("clip-a3", 220, 230),
        ("clip-a4", 300, 400),
    ] {
        let mut clip = template.clone();
        clip.id = id(ClipId::new, name);
        clip.timeline_range = range(start, end);
        project.timeline.tracks[1].clips.push(clip);
    }
    let index = ActiveIndex::build(&project).expect("overlapping audio is valid");
    let deepest = (0..500)
        .map(|time| {
            let frame = evaluate(&project, &index, MediaTime(time)).expect("frame");
            frame.visual.len() + frame.audio.len()
        })
        .max();
    assert_eq!(deepest, Some(3));
    assert_eq!(index.max_active, 3);
}

#[test]
fn a_reused_span_scratch_reports_what_evaluate_audio_reports() {
    let base = project();
    let mut edited = project();
    let mut second = edited.timeline.tracks[1].clips[0].clone();
    second.id = id(ClipId::new, "clip-a2");
    second.timeline_range = range(200, 300);
    edited.timeline.tracks[1].clips.push(second);
    edited.sources[0].has_audio = true;
    let base_index = ActiveIndex::build(&base).expect("valid");
    let edited_index = ActiveIndex::build(&edited).expect("valid");

    let mut scratch = AudioSpanScratch::default();
    for (project, index) in [
        (&edited, &edited_index),
        (&base, &base_index),
        (&edited, &edited_index),
    ] {
        for span in [
            range(0, 120),
            range(100, 300),
            range(210, 260),
            range(400, 500),
        ] {
            let expected = evaluate_audio(project, index, span).expect("span");
            let reused = evaluate_audio_in(project, index, span, &mut scratch).expect("span");
            assert_eq!(reused.range(), span);
            assert_eq!(reused.len(), expected.clips.len());
            assert_eq!(reused.iter().collect::<Vec<_>>(), expected.clips);
        }
    }
}

#[test]
fn direct_empty_keyframe_mutation_cannot_panic_the_scalar_sampler() {
    let animation = Animated::keyed(Vec::<Keyframe<f32>>::new());
    assert!(
        sample_scalar(&animation, MediaTime::ZERO, &crate::SampleContext::NONE).abs()
            <= f32::EPSILON
    );
}

#[test]
fn every_time_map_picks_its_source_instant() {
    use alpha2_model::{LoopMode, TimeMap};

    // The project runs at 24 fps: a frame is 5000 ticks.
    let shown = |time_map: TimeMap, timeline: TimeRange, source: TimeRange, times: &[i64]| {
        let mut project = project();
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.time_map = time_map;
        clip.timeline_range = timeline;
        clip.source_range = source;
        let index = ActiveIndex::build(&project).expect("valid project");
        times
            .iter()
            .map(|&time| {
                evaluate(&project, &index, MediaTime(time))
                    .expect("frame")
                    .visual[0]
                    .source_time
                    .ticks()
            })
            .collect::<Vec<_>>()
    };
    // Ten frames over twenty frames of source: twice as fast.
    let (timeline, source) = (range(0, 50_000), range(0, 100_000));
    let times = [0, 2_000, 5_000, 45_000, 47_000];
    assert_eq!(
        shown(TimeMap::Forward, timeline, source, &times),
        [0, 4_000, 10_000, 90_000, 94_000]
    );
    assert_eq!(
        shown(TimeMap::Reverse, timeline, source, &times),
        [90_000, 86_000, 80_000, 0, 0]
    );
    assert_eq!(
        shown(
            TimeMap::Freeze {
                source_time: MediaTime(55_000)
            },
            timeline,
            source,
            &times
        ),
        [55_000; 5]
    );
    // Four frames of source looped over twelve, at their own speed.
    let (timeline, source) = (range(0, 60_000), range(0, 20_000));
    let times = [0, 15_000, 20_000, 25_000, 35_000, 39_000, 40_000, 45_000];
    assert_eq!(
        shown(
            TimeMap::Loop {
                mode: LoopMode::Repeat
            },
            timeline,
            source,
            &times
        ),
        [0, 15_000, 0, 5_000, 15_000, 19_000, 0, 5_000]
    );
    assert_eq!(
        shown(
            TimeMap::Loop {
                mode: LoopMode::PingPong
            },
            timeline,
            source,
            &times
        ),
        [0, 15_000, 15_000, 10_000, 0, 0, 0, 5_000]
    );
}

#[test]
fn each_caption_track_shows_its_cue_over_the_tracks_before_it() {
    use alpha2_model::{CaptionCue, Captions};

    let mut project = project();
    let mut captions = Track::new(id(TrackId::new, "c1"), "captions", TrackKind::Caption);
    captions.captions = Some(Captions {
        from_words: None,
        speaker_label: None,
        style: alpha2_model::TextStyle::default(),
        styles: std::collections::BTreeMap::new(),
        cues: vec![
            CaptionCue {
                timeline_range: range(100, 150),
                text: "first".into(),
                speaker: None,
                style: None,
            },
            CaptionCue {
                timeline_range: range(150, 180),
                text: "second".into(),
                speaker: None,
                style: None,
            },
        ],
    });
    // Over the video track, under the audio track.
    project.timeline.tracks.insert(1, captions);
    let index = ActiveIndex::build(&project).expect("valid project");
    let shown = |time| {
        evaluate(&project, &index, MediaTime(time))
            .expect("frame")
            .captions
            .iter()
            .map(|caption| (caption.text.text().into_owned(), caption.layers_below))
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(99), []);
    assert_eq!(shown(100), [("first".to_owned(), 1)]);
    assert_eq!(shown(149), [("first".to_owned(), 1)]);
    assert_eq!(shown(150), [("second".to_owned(), 1)]);
    assert_eq!(shown(180), []);
}

#[test]
fn the_index_finds_each_clips_source_in_time_linear_in_the_clips() {
    // Stays below `MAX_CLIPS`: past cache size the timing stops scaling linearly.
    let with_clips = |count: usize| {
        let mut project = project();
        let frame = 4_004;
        let mut tracks = Vec::new();
        let mut sources = Vec::new();
        for index in 0..count {
            let at = index % alpha2_model::MAX_CLIPS_PER_TRACK;
            if at == 0 {
                tracks.push(alpha2_model::Track::new(
                    id(TrackId::new, &format!("t{}", tracks.len())),
                    "V",
                    alpha2_model::TrackKind::Video,
                ));
            }
            let source = id(SourceId::new, &format!("s{index}"));
            sources.push(alpha2_model::MediaSource::new(
                source.clone(),
                format!("{index}.mp4"),
                alpha2_model::MediaKind::Video,
            ));
            let start = i64::try_from(at).expect("index") * frame;
            let clip_range = range(start, start + frame);
            let lane: &mut alpha2_model::Track = tracks.last_mut().expect("a track");
            lane.clips.push(alpha2_model::Clip::new(
                id(ClipId::new, &format!("c{index}")),
                source,
                clip_range,
                clip_range,
            ));
        }
        project.sources = sources;
        project.timeline = alpha2_model::Timeline { tracks };
        project
    };
    alpha2_scaling_support::assert_linear_shared(
        "the active index",
        10_000 / alpha2_scaling_support::GROWTH,
        with_clips,
        |project| {
            let index = ActiveIndex::build(project).expect("a large valid project");
            let reductions = std::ptr::from_ref(index.source_reductions(project));
            assert!(std::ptr::eq(reductions, index.source_reductions(project)));
            index
        },
    );
}

#[test]
fn an_overshooting_curve_stays_within_the_finite_values_a_visual_holds() {
    let mut project = project();
    let visual = &mut project.timeline.tracks[0].clips[0].visual;
    visual.scale = keyframes([
        (
            100,
            Vec2::new(0.0, 0.0),
            Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.5, 1.0e38, 0.5, 1.0)),
        ),
        (200, Vec2::new(10.0, 10.0), Interpolation::Hold),
    ]);
    visual.rotation_degrees = keyframes([
        (
            100,
            -3.0e38,
            Interpolation::CubicBezier(alpha2_model::CubicBezier::new(0.34, 1.56, 0.64, 1.0)),
        ),
        (200, 3.0e38, Interpolation::Hold),
    ]);
    for time in [130, 150, 170] {
        let visual = visual_at(&project, time);
        assert!(
            visual.scale.x.is_finite() && visual.scale.y.is_finite(),
            "{time}: {visual:?}"
        );
        assert!(visual.rotation_degrees.is_finite(), "{time}: {visual:?}");
    }
    assert_eq!(
        visual_at(&project, 150).scale.x.to_bits(),
        f32::MAX.to_bits()
    );
}

#[test]
fn a_clips_composition_time_is_held_by_a_tick_to_its_last_instant() {
    // Validation refuses a composition time that would make every frame `UnmappableClip`.
    use alpha2_model::{ClipComposition, Composition, CompositionId, NodeId, NodeOp, TimeScale};
    let mut project = project();
    let mut composition = Composition::new(id(CompositionId::new, "look"));
    composition.nodes = vec![alpha2_model::CompositionNode::new(
        id(NodeId::new, "clip"),
        NodeOp::Clip {},
    )];
    composition.output = Some(id(NodeId::new, "clip"));
    project.compositions.push(composition);
    let clip = &mut project.timeline.tracks[0].clips[0];
    // The clip lasts 100 ticks: its last instant is 99 ticks in.
    let mut reference = ClipComposition::new(id(CompositionId::new, "look"));
    reference.offset = MediaTime(alpha2_time::MAX_SERIALIZED_TICKS - 99);
    clip.composition = Some(reference.clone());
    let index = ActiveIndex::build(&project).expect("the last instant fits");
    let frame = evaluate(&project, &index, MediaTime(199)).expect("the last instant");
    assert_eq!(
        frame.visual[0].composition.expect("composition").time(),
        MediaTime(alpha2_time::MAX_SERIALIZED_TICKS)
    );
    reference.offset = MediaTime(alpha2_time::MAX_SERIALIZED_TICKS - 98);
    project.timeline.tracks[0].clips[0].composition = Some(reference.clone());
    assert!(matches!(
        ActiveIndex::build(&project),
        Err(EvalError::InvalidProject(
            alpha2_model::ModelError::InvalidClipComposition { .. }
        ))
    ));
    reference.offset = MediaTime::ZERO;
    reference.scale = TimeScale {
        num: u32::MAX,
        den: 1,
    };
    project.timeline.tracks[0].clips[0].timeline_range = range(0, 1 << 40);
    project.timeline.tracks[0].clips[0].source_range = range(0, 1 << 40);
    project.timeline.tracks[0].clips[0].composition = Some(reference);
    assert!(matches!(
        ActiveIndex::build(&project),
        Err(EvalError::InvalidProject(
            alpha2_model::ModelError::InvalidClipComposition { .. }
        ))
    ));
}

/// The instants a clip shows at each project frame starting inside it.
fn frame_instants(
    rate: FrameRate,
    timeline: TimeRange,
    source: TimeRange,
    time_map: &alpha2_model::TimeMap,
) -> Vec<(i64, i64)> {
    let last = rate
        .frame_at_or_before(MediaTime(timeline.end().ticks() - 1))
        .expect("frame");
    let first = rate
        .frame_at_or_before(MediaTime(timeline.start().ticks() - 1))
        .expect("frame")
        + 1;
    (first..=last)
        .map(|frame| {
            let tick = rate.frame_start(frame).expect("frame");
            let shown =
                picture_source_time(timeline, source, time_map, rate, tick).expect("source time");
            (tick.ticks(), shown.ticks())
        })
        .collect()
}

const MIRRORED_RATES: [(u32, u32); 7] = [
    (24, 1),
    (30, 1),
    (30_000, 1_001),
    (90, 1),
    (72, 1),
    (144, 1),
    (48_000, 1_001),
];

const PING_PONG: alpha2_model::TimeMap = alpha2_model::TimeMap::Loop {
    mode: alpha2_model::LoopMode::PingPong,
};

#[test]
fn a_reversed_clip_on_the_frame_grid_shows_the_forward_clips_instants_in_the_opposite_order() {
    use alpha2_model::TimeMap;
    for (num, den) in MIRRORED_RATES {
        let rate = FrameRate::new(num, den).expect("rate");
        let start = rate.frame_start(10).expect("frame").ticks();
        let end = rate.frame_start(40).expect("frame").ticks();
        let timeline = range(start, end);
        for speed in [1, 2, 3] {
            let source = range(7_000, 7_000 + (end - start) * speed);
            let shown = |time_map| {
                frame_instants(rate, timeline, source, time_map)
                    .into_iter()
                    .map(|(_, shown)| shown)
                    .collect::<Vec<_>>()
            };
            let mut mirrored = shown(&TimeMap::Forward);
            mirrored.reverse();
            assert_eq!(shown(&TimeMap::Reverse), mirrored, "{num}/{den} x{speed}");
        }
        let pass = range(end, end + end - start);
        if rate.frame_start(70).expect("frame") != pass.end() {
            continue;
        }
        let source = range(7_000, 7_000 + end - start);
        let played = frame_instants(rate, pass, source, &TimeMap::Forward);
        let backward = played.iter().map(|(tick, _)| {
            let whole = range(start, pass.end().ticks());
            picture_source_time(whole, source, &PING_PONG, rate, MediaTime(*tick))
                .expect("source time")
                .ticks()
        });
        let mirrored = played.iter().rev().map(|(_, shown)| *shown);
        assert!(backward.eq(mirrored), "ping-pong {num}/{den}");
    }
}

#[test]
fn a_picture_played_backward_off_the_frame_grid_is_counted_from_its_clips_end() {
    use alpha2_model::TimeMap;
    for (num, den) in MIRRORED_RATES {
        let rate = FrameRate::new(num, den).expect("rate");
        let start_of = |frame| rate.frame_start(frame).expect("frame").ticks();
        for (start_shift, end_shift) in [(1, 0), (0, 700), (333, 1)] {
            let (start, end) = (start_of(10) + start_shift, start_of(40) + end_shift);
            let length = end - start;
            let from_end = |tick: i64| {
                let frame = rate.frame_at_or_before(MediaTime(tick)).expect("frame");
                (end - start_of(frame + 1) - (tick - start_of(frame))).max(0)
            };
            let whole = range(start, end);
            for tick in (start..end).step_by(97) {
                let case = format!("{num}/{den} +{start_shift} +{end_shift} at {tick}");
                for speed in [1, 2, 3] {
                    let source = range(7_000, 7_000 + length * speed);
                    assert_eq!(
                        picture_source_time(
                            whole,
                            source,
                            &TimeMap::Reverse,
                            rate,
                            MediaTime(tick)
                        ),
                        Some(MediaTime(7_000 + from_end(tick) * speed)),
                        "{case} x{speed}"
                    );
                    assert_eq!(
                        picture_source_time(
                            whole,
                            source,
                            &TimeMap::Reverse,
                            rate,
                            MediaTime(start - 50)
                        ),
                        picture_source_time(
                            whole,
                            source,
                            &TimeMap::Reverse,
                            rate,
                            MediaTime(start)
                        ),
                        "{case} x{speed}, before the clip"
                    );
                }
                let both_passes = range(start - length, end);
                let source = range(7_000, 7_000 + length);
                assert_eq!(
                    picture_source_time(both_passes, source, &PING_PONG, rate, MediaTime(tick)),
                    Some(MediaTime(7_000 + from_end(tick))),
                    "ping-pong {case}"
                );
            }
        }
    }
}

#[test]
fn the_planner_finds_each_composition_and_source_in_time_linear_in_the_plans() {
    use alpha2_model::{
        ClipComposition, Composition, CompositionId, CompositionNode, NodeId, NodeOp,
    };
    let with_clips = |clips: usize| {
        let mut project = project();
        let frame = 4_004;
        let mut lanes = Vec::new();
        let mut sources = Vec::new();
        let mut compositions = Vec::new();
        let node = |value: &str, op| CompositionNode::new(id(NodeId::new, value), op);
        for at in 0..clips {
            let source = id(SourceId::new, &format!("s{at}"));
            sources.push(MediaSource::new(
                source.clone(),
                format!("{at}.mp4"),
                MediaKind::Video,
            ));
            // Each look groups the shared grade over a media node of the clip's source.
            let mut look = Composition::new(id(CompositionId::new, &format!("look-{at}")));
            look.nodes = vec![
                node(
                    "m",
                    NodeOp::Media {
                        source_id: source.clone(),
                        start: MediaTime::ZERO,
                        frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                        time_map: None,
                    },
                ),
                node(
                    "g",
                    NodeOp::Group {
                        composition: id(CompositionId::new, "grade"),
                        inputs: vec![Some(id(NodeId::new, "m"))],
                        controls: BTreeMap::new(),
                    },
                ),
            ];
            look.output = Some(id(NodeId::new, "g"));
            compositions.push(look);
            if at % alpha2_model::MAX_CLIPS_PER_TRACK == 0 {
                lanes.push(Track::new(
                    id(TrackId::new, &format!("v{at}")),
                    "V",
                    TrackKind::Video,
                ));
            }
            let start =
                i64::try_from(at % alpha2_model::MAX_CLIPS_PER_TRACK).expect("index") * frame;
            let mut clip = Clip::new(
                id(ClipId::new, &format!("c{at}")),
                source,
                range(start, start + frame),
                range(0, frame),
            );
            clip.composition = Some(ClipComposition::new(id(
                CompositionId::new,
                &format!("look-{at}"),
            )));
            lanes.last_mut().expect("a lane").clips.push(clip);
        }
        let mut grade = Composition::new(id(CompositionId::new, "grade"));
        grade.nodes = vec![node("in", NodeOp::GroupInput { index: 0 })];
        grade.output = Some(id(NodeId::new, "in"));
        grade.inputs = vec!["image".into()];
        compositions.push(grade);
        project.sources = sources;
        project.compositions = compositions;
        project.timeline = Timeline { tracks: lanes };
        project
    };
    alpha2_scaling_support::assert_linear_shared(
        "the active index's plans",
        (alpha2_model::MAX_COMPOSITIONS - 1) / alpha2_scaling_support::GROWTH,
        with_clips,
        |project| ActiveIndex::build(project).expect("a large valid project"),
    );
}

#[test]
fn a_matte_clip_is_needed_only_while_a_clip_it_mattes_is_active() {
    let mut project = project();
    let matte_source = id(SourceId::new, "matte");
    project.sources.push(MediaSource::new(
        matte_source.clone(),
        "asset://matte",
        MediaKind::Video,
    ));
    // The matte spans [0, 400); the clip it mattes, [100, 200).
    let mut matte_track = Track::new(id(TrackId::new, "v2"), "matte", TrackKind::Video);
    matte_track.clips.push(Clip::new(
        id(ClipId::new, "matte-clip"),
        matte_source.clone(),
        range(0, 400),
        range(0, 400),
    ));
    project.timeline.tracks.push(matte_track);
    project.timeline.tracks[0].clips[0].matte = Some(alpha2_model::Matte {
        source: id(ClipId::new, "matte-clip"),
        mode: alpha2_model::MatteMode::Alpha,
    });
    let index = ActiveIndex::build(&project).expect("valid project");
    let reads_matte = |time| {
        frame_needs(&project, &index, MediaTime(time))
            .expect("needs")
            .iter()
            .any(|need| need.source_id == matte_source)
    };
    assert!(reads_matte(150), "the clip it mattes is active");
    assert!(!reads_matte(300), "nothing it mattes is active");
}

#[test]
fn a_speaker_style_applies_to_each_of_their_cues() {
    use alpha2_model::{CaptionCue, Captions, Paint, Rgba, TextStylePatch};

    let red = Paint::Solid {
        color: Rgba::new(1.0, 0.0, 0.0, 1.0),
    };
    let cue = |start, end, speaker: Option<&str>| CaptionCue {
        speaker: speaker.map(Into::into),
        ..CaptionCue::new(range(start, end), "words")
    };
    let mut project = project();
    let mut track = Track::new(id(TrackId::new, "c1"), "captions", TrackKind::Caption);
    track.captions = Some(Captions {
        from_words: None,
        speaker_label: None,
        style: alpha2_model::TextStyle::default(),
        styles: [(
            "Ann".to_owned(),
            TextStylePatch {
                fill: Some(red.clone().into()),
                ..TextStylePatch::default()
            },
        )]
        .into(),
        cues: vec![
            cue(0, 10, Some("Ann")),
            cue(10, 20, Some("Bob")),
            cue(20, 30, Some("Ann")),
        ],
    });
    project.timeline.tracks.insert(1, track);
    let index = ActiveIndex::build(&project).expect("valid project");
    let fill = |time| {
        evaluate(&project, &index, MediaTime(time))
            .expect("frame")
            .captions[0]
            .style
            .fill
            .get()
            .clone()
    };
    assert_eq!(fill(5), red);
    assert_eq!(fill(15), *alpha2_model::TextStyle::default().fill.get());
    assert_eq!(fill(25), red);
}

#[test]
fn animator_time_restarts_at_each_cue() {
    use alpha2_model::{CaptionCue, Captions};

    let mut project = project();
    let mut track = Track::new(id(TrackId::new, "c1"), "captions", TrackKind::Caption);
    track.captions = Some(Captions {
        from_words: None,
        speaker_label: None,
        style: alpha2_model::TextStyle::default(),
        styles: std::collections::BTreeMap::new(),
        cues: vec![
            CaptionCue::new(range(100, 150), "first"),
            CaptionCue::new(range(150, 180), "second"),
        ],
    });
    project.timeline.tracks.insert(1, track);
    let index = ActiveIndex::build(&project).expect("valid project");
    let local = |time| {
        evaluate(&project, &index, MediaTime(time))
            .expect("frame")
            .captions[0]
            .local_time
    };
    assert_eq!(local(120), MediaTime(20));
    assert_eq!(local(150), MediaTime(0));
    assert_eq!(local(179), MediaTime(29));
}

/// Clips a, b and c overlapping at frames 80..100 on one track with their transitions listed in
/// `order`, plus `unrelated` other transitions on an earlier track.
fn three_way(order: [usize; 3], unrelated: usize) -> Project {
    use serde_json::json;
    const FRAME: i64 = 4_000;
    let clip = |id: &str, source: &str, from: i64, to: i64| {
        json!({ "id": id, "source_id": source,
                "timeline_range": { "start": from * FRAME, "end": to * FRAME },
                "source_range": { "start": 0, "end": (to - from) * FRAME } })
    };
    let fade = |from: &str, to: &str, start: i64, end: i64| {
        json!({ "from_clip": from, "to_clip": to,
                "timeline_range": { "start": start * FRAME, "end": end * FRAME },
                "easing": { "type": "linear" }, "effect": { "id": "alpha2.transition.fade", "version": 1 } })
    };
    let three = [
        fade("a", "b", 50, 100),
        fade("a", "c", 80, 100),
        fade("b", "c", 80, 150),
    ];
    let mut others = (Vec::new(), Vec::new());
    for pair in 0..i64::try_from(unrelated).expect("count") {
        let base = 300 + pair * 40;
        let (x, y) = (format!("x{pair}"), format!("y{pair}"));
        others.0.push(clip(&x, "v", base, base + 20));
        others.0.push(clip(&y, "w", base + 10, base + 30));
        others.1.push(fade(&x, &y, base + 10, base + 20));
    }
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "w", "kind": "video", "locator": "w.mp4" }
        ],
        "timeline": { "tracks": [
            { "id": "u", "name": "U", "kind": "video", "clips": others.0, "transitions": others.1 },
            { "id": "t", "name": "T", "kind": "video",
              "clips": [clip("a", "v", 0, 100), clip("b", "w", 50, 150), clip("c", "v", 80, 200)],
              "transitions": order.iter().map(|index| three[*index].clone()).collect::<Vec<_>>() }
        ] }
    });
    Project::from_json(&document.to_string()).expect("valid project")
}

#[test]
fn transitions_that_start_together_follow_their_track_list() {
    for (order, expected) in [([0, 1, 2], "a>b a>c b>c"), ([0, 2, 1], "a>b b>c a>c")] {
        for unrelated in [0, 18, 2_000] {
            let project = three_way(order, unrelated);
            let index = ActiveIndex::build(&project).expect("index");
            let frame = evaluate(&project, &index, MediaTime(90 * 4_000)).expect("frame");
            let listed = frame
                .transitions
                .iter()
                .map(|transition| format!("{}>{}", transition.from_clip, transition.to_clip))
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(listed, expected, "{order:?} with {unrelated} others");
        }
    }
}

#[test]
fn audio_clips_need_no_frames() {
    let project = project();
    let index = ActiveIndex::build(&project).expect("valid project");
    let needs = frame_needs(&project, &index, MediaTime(175)).expect("matching index");
    assert!(needs.iter().all(|need| need.clip_id.as_str() != "clip-a"));
    assert_eq!(needs.len(), 1);
}

fn sparkle() -> alpha2_model::ClipEffect {
    alpha2_model::ClipEffect {
        id: "studio.sparkle".into(),
        version: 2,
        params: BTreeMap::new(),
        resources: BTreeMap::new(),
    }
}

fn with_generator_effect_source() -> Project {
    let mut project = project();
    let source = id(SourceId::new, "sparkle");
    project.sources.push(MediaSource::generated(
        source.clone(),
        alpha2_model::Generator::Effect { effect: sparkle() },
    ));
    project.timeline.tracks[0].clips[0].source_id = source;
    project
}

#[test]
fn a_generator_effect_source_needs_no_frame() {
    let project = with_generator_effect_source();
    project.validate().expect("a generator effect source");
    let index = ActiveIndex::build(&project).expect("valid project");
    let frame = evaluate(&project, &index, MediaTime(175)).expect("matching index");
    let clip = &frame.visual[0];
    assert!(!clip.needs_source());
    assert_eq!(
        clip.generator,
        Some(&alpha2_model::Generator::Effect { effect: sparkle() })
    );
    assert_eq!((clip.plan, clip.source_time), (None, MediaTime(1_150)));
    let needs = frame_needs(&project, &index, MediaTime(175)).expect("matching index");
    assert_eq!(needs, []);
}

#[test]
fn a_generator_effect_is_listed_with_the_projects_effects_where_it_is_drawn() {
    use alpha2_model::{
        ClipComposition, Composition, CompositionId, CompositionNode, Generator, NodeId, NodeOp,
    };
    let listed = |project: &Project| {
        project.validate().expect("a valid project");
        ActiveIndex::build(project)
            .expect("valid project")
            .effects()
            .map(|effect| (effect.id.clone(), effect.version))
            .collect::<Vec<_>>()
    };
    let as_source = with_generator_effect_source();
    assert_eq!(listed(&as_source), [("studio.sparkle".to_owned(), 2)]);

    let composition = |output: NodeOp| Composition {
        id: id(CompositionId::new, "look"),
        nodes: vec![CompositionNode::new(id(NodeId::new, "made"), output)],
        output: Some(id(NodeId::new, "made")),
        inputs: Vec::new(),
        controls: Vec::new(),
    };
    let shown = ClipComposition::new(id(CompositionId::new, "look"));
    let mut hidden = as_source.clone();
    hidden.compositions.push(composition(NodeOp::Generator {
        generator: Generator::Fill {
            paint: alpha2_model::Paint::Solid {
                color: alpha2_model::Rgba::new(1.0, 1.0, 1.0, 1.0),
            },
        },
        inputs: std::collections::BTreeMap::new(),
    }));
    hidden.timeline.tracks[0].clips[0].composition = Some(shown.clone());
    assert_eq!(listed(&hidden), []);

    let mut as_node = project();
    as_node.compositions.push(composition(NodeOp::Generator {
        generator: Generator::Effect { effect: sparkle() },
        inputs: std::collections::BTreeMap::new(),
    }));
    as_node.timeline.tracks[0].clips[0].composition = Some(shown);
    assert_eq!(listed(&as_node), [("studio.sparkle".to_owned(), 2)]);
    let index = ActiveIndex::build(&as_node).expect("valid project");
    let frame = evaluate(&as_node, &index, MediaTime(175)).expect("matching index");
    assert!(!frame.visual[0].needs_source());
}

const CORPUS_PROJECTS: [(&str, u64, u64); 17] = [
    ("builder-tutorial-project.json", 30, 0xc59d_4bc4_82b2_1e35),
    ("host-audio-export-project.json", 12, 0xb9ba_5307_2686_0a31),
    ("host-decoder-session-grid.json", 270, 0x63ab_15cb_10a6_0e34),
    (
        "host-first-frame-small-layer-project.json",
        30,
        0x71b6_4735_2181_69d1,
    ),
    (
        "host-parity-complex-project.json",
        68,
        0x0546_7626_ce96_7292,
    ),
    (
        "host-parity-effects-project.json",
        1009,
        0xf297_6014_24a1_181e,
    ),
    (
        "host-parity-extensions-project.json",
        60,
        0xb2a3_bc7f_f755_eca8,
    ),
    ("host-parity-hdr-project.json", 12, 0x69c1_95dc_a134_d161),
    ("host-parity-layout-project.json", 0, 0xcbf2_9ce4_8422_2325),
    (
        "host-parity-orientation-project.json",
        18,
        0x549f_cde5_22f8_11b7,
    ),
    ("host-parity-project.json", 1, 0xfe44_b05c_d48e_cc70),
    ("host-parity-shapes-project.json", 36, 0xe42e_cb4f_dabc_21dd),
    (
        "host-shared-source-export-project.json",
        30,
        0x7bbe_4890_b9cb_9065,
    ),
    (
        "host-time-offset-export-project.json",
        58,
        0x666e_7d2e_196f_aa73,
    ),
    ("host-video-export-project.json", 30, 0x17f2_29ec_9e1b_0af1),
    ("rich-text-project.json", 0, 0xcbf2_9ce4_8422_2325),
    ("text-fit-project.json", 0, 0xcbf2_9ce4_8422_2325),
];

fn corpus_needs(file: &str) -> (u64, u64) {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases")
        .join(file);
    let text = std::fs::read_to_string(path).expect("corpus project");
    let project: Project = serde_json::from_str(&text).expect("a project");
    let index = ActiveIndex::build(&project).expect("indexes");
    let end = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .map(|clip| clip.timeline_range.end().ticks())
        .max()
        .unwrap_or(0);
    let rate = project.settings.frame_rate;
    let mut hash = FNV_OFFSET;
    let mut count = 0;
    let mut frame = 0_i64;
    loop {
        let time = MediaTime(
            frame * alpha2_time::TICKS_PER_SECOND * i64::from(rate.denominator())
                / i64::from(rate.numerator()),
        );
        if time.ticks() >= end {
            break;
        }
        for need in frame_needs(&project, &index, time).expect("needs") {
            assert!(!need.following, "{file} at {}", time.ticks());
            let line = format!(
                "{}|{}|{}|{}|{}\n",
                time.ticks(),
                need.clip_id.as_str(),
                need.reader
                    .as_ref()
                    .map_or("", alpha2_model::NodeId::as_str),
                need.source_id.as_str(),
                need.media_time.ticks(),
            );
            for byte in line.bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
            }
            count += 1;
        }
        frame += 1;
    }
    (count, hash)
}

#[test]
fn a_clip_that_does_not_mix_asks_as_before() {
    for (file, needs, hash) in CORPUS_PROJECTS {
        let found = corpus_needs(file);
        assert_eq!(found, (needs, hash), "{file}");
    }
}

fn mixing_document(tracks: &str, compositions: &str) -> Project {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 64, "height": 36, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "video", "kind": "video", "locator": "asset://video" }},
            {{ "id": "other", "kind": "video", "locator": "asset://other" }},
            {{ "id": "still", "kind": "image", "locator": "asset://still" }}
          ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [ {tracks} ] }}
        }}"#
    );
    Project::from_json(&json).expect("a valid project")
}

fn mixing_track(id: &str, source: &str, rest: &str) -> String {
    format!(
        r#"{{ "id": "{id}", "name": "{id}", "kind": "video", "clips": [
          {{ "id": "{id}-clip", "source_id": "{source}",
            "timeline_range": {{ "start": 0, "end": 120000 }},
            "source_range": {{ "start": 0, "end": 120000 }} {rest} }} ] }}"#
    )
}

fn needs_match_pictures(project: &Project, ticks: i64) {
    let index = ActiveIndex::build(project).expect("indexes");
    let range = TimeRange::new(MediaTime(0), MediaTime(120_000)).expect("ordered");
    let reads = index.source_reads(range, |_| true);
    for need in frame_needs(project, &index, MediaTime(ticks)).expect("needs") {
        let pictures = reads
            .iter()
            .filter(|read| read.source_id == need.source_id && read.span.contains(MediaTime(ticks)))
            .map(|read| read.pictures)
            .max();
        assert_eq!(
            pictures,
            Some(if need.following { 2 } else { 1 }),
            "{need:?}"
        );
    }
}

fn needs_at(project: &Project, ticks: i64) -> Vec<(String, Option<String>, String, i64, bool)> {
    let index = ActiveIndex::build(project).expect("indexes");
    frame_needs(project, &index, MediaTime(ticks))
        .expect("needs")
        .into_iter()
        .map(|need| {
            (
                need.clip_id.as_str().to_owned(),
                need.reader.map(|reader| reader.as_str().to_owned()),
                need.source_id.as_str().to_owned(),
                need.media_time.ticks(),
                need.following,
            )
        })
        .collect()
}

const MIXES: &str = r#", "frame_interpolation": "mix""#;

#[test]
fn a_mixing_clip_asks_for_the_following_frame() {
    let echo = r#"{ "id": "look", "nodes": [
        { "id": "clip", "op": { "type": "clip" } },
        { "id": "earlier", "op": { "type": "time_offset", "input": "clip", "offset": -8000 } },
        { "id": "both", "op": { "type": "merge", "layers": [ { "input": "earlier" }, { "input": "clip" } ] } }
      ], "output": "both" }"#;
    let shown = r#", "composition": { "id": "look" }"#;
    for (rest, following) in [(format!("{MIXES}{shown}"), true), (shown.to_owned(), false)] {
        let project = mixing_document(&mixing_track("v", "video", &rest), echo);
        needs_match_pictures(&project, 30_000);
        let mut needs = needs_at(&project, 30_000);
        needs.sort();
        assert_eq!(
            needs,
            [
                (
                    "v-clip".to_owned(),
                    None,
                    "video".to_owned(),
                    30_000,
                    following
                ),
                (
                    "v-clip".to_owned(),
                    Some("earlier/clip".to_owned()),
                    "video".to_owned(),
                    22_000,
                    following
                ),
            ]
        );
    }

    for (below, above, following) in [("", MIXES, true), (MIXES, "", true), ("", "", false)] {
        let tracks = [
            mixing_track("below", "video", below),
            mixing_track("above", "video", above),
        ]
        .join(",");
        needs_match_pictures(&mixing_document(&tracks, ""), 30_000);
        assert_eq!(
            needs_at(&mixing_document(&tracks, ""), 30_000),
            [(
                "below-clip".to_owned(),
                None,
                "video".to_owned(),
                30_000,
                following
            )]
        );
    }

    let still = mixing_document(&mixing_track("v", "still", MIXES), "");
    needs_match_pictures(&still, 30_000);
    assert_eq!(
        needs_at(&still, 30_000),
        [("v-clip".to_owned(), None, "still".to_owned(), 30_000, false)]
    );
}

#[test]
fn a_media_node_that_mixes_asks_with_its_step_as_reader() {
    let look = |source: &str, rest: &str| {
        format!(
            r#"{{ "id": "look", "nodes": [
              {{ "id": "b-roll", "op": {{ "type": "media", "source_id": "{source}", "start": 4000 {rest} }} }}
            ], "output": "b-roll" }}"#
        )
    };
    let shown = r#", "composition": { "id": "look" }"#;
    for (source, rest, following) in [
        ("other", MIXES, true),
        ("other", "", false),
        ("still", MIXES, false),
    ] {
        let project = mixing_document(&mixing_track("v", "video", shown), &look(source, rest));
        needs_match_pictures(&project, 30_000);
        assert_eq!(
            needs_at(&project, 30_000),
            [(
                "v-clip".to_owned(),
                Some("b-roll".to_owned()),
                source.to_owned(),
                34_000,
                following
            )],
            "{source} {rest}"
        );
    }
}

#[cfg(target_os = "linux")]
fn peak_growth<T>(work: impl FnOnce() -> T) -> (u64, T) {
    let peak = || {
        std::fs::read_to_string("/proc/self/status")
            .expect("status")
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|line| line.trim().trim_end_matches(" kB").parse::<u64>().ok())
            .expect("VmHWM")
    };
    let before = peak();
    let kept = work();
    ((peak() - before) / 1024, kept)
}

fn indexed_document(
    sources: &serde_json::Value,
    data: &serde_json::Value,
    tracks: &[serde_json::Value],
) -> Project {
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": sources, "data": data, "timeline": { "tracks": tracks }
    });
    Project::from_json(&document.to_string()).expect("valid")
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "reads the peak memory of the whole process"]
fn an_index_holds_one_copy_of_a_generated_source_however_many_clips_show_it() {
    let half = serde_json::json!({ "mode": "constant", "value": { "x": 0.5, "y": 0.5 } });
    let keyframes = (0..10_000)
        .map(|time| serde_json::json!({ "time": time, "value": 0.5, "interpolation": { "type": "linear" } }))
        .collect::<Vec<_>>();
    let generator = serde_json::json!({ "type": "shapes", "items": [
        { "type": "rectangle", "center": half, "size": half },
        { "type": "fill", "opacity": { "mode": "keyframes", "keyframes": keyframes },
          "paint": { "mode": "constant", "value": { "type": "solid",
              "color": { "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 } } } }] });
    let project = |clips: i64| {
        let clips = (0..clips)
            .map(|at| {
                serde_json::json!({ "id": format!("c{at}"), "source_id": "s",
                "timeline_range": { "start": at * 4_000, "end": (at + 1) * 4_000 },
                "source_range": { "start": 0, "end": 4_000 } })
            })
            .collect::<Vec<_>>();
        indexed_document(
            &serde_json::json!([{ "id": "s", "kind": "generated", "generator": generator }]),
            &serde_json::json!([]),
            &[serde_json::json!({ "id": "t", "name": "T", "kind": "video", "clips": clips })],
        )
    };
    let (one, many) = (project(1), project(500));
    let (single, _index) = peak_growth(|| ActiveIndex::build(&one).expect("index"));
    let (grown, _index) = peak_growth(|| ActiveIndex::build(&many).expect("index"));
    assert!(
        grown < 32,
        "an index of 500 clips of one 0.5 MB source takes {grown} MiB, of one clip {single} MiB"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "reads the peak memory of the whole process"]
fn an_index_of_many_caption_tracks_that_follow_one_words_set_is_bounded() {
    let words = (0..10_000)
        .map(|at| serde_json::json!({ "start": at * 4_000, "end": (at + 1) * 4_000, "text": "a" }))
        .collect::<Vec<_>>();
    let project = |tracks: usize| {
        indexed_document(
            &serde_json::json!([]),
            &serde_json::json!([{ "id": "speech", "anchor": { "type": "timeline" }, "kind": "words", "words": words }]),
            &(0..tracks)
                .map(|at| {
                    serde_json::json!({ "id": format!("s{at}"), "name": "S", "kind": "caption",
                    "captions": { "from_words": { "data": "speech", "max_chars": 40 } } })
                })
                .collect::<Vec<_>>(),
        )
    };
    let (one, many) = (project(1), project(100));
    let (single, _index) = peak_growth(|| ActiveIndex::build(&one).expect("index"));
    let (grown, _index) = peak_growth(|| ActiveIndex::build(&many).expect("index"));
    assert!(
        grown < 32,
        "an index of 100 tracks that follow one set of 10,000 words takes {grown} MiB, of one track {single} MiB"
    );
}

#[test]
fn clips_of_one_source_share_its_generator() {
    let clip = |id: &str, start: i64| {
        serde_json::json!({ "id": id, "source_id": "s",
            "timeline_range": { "start": start, "end": start + 4_000 },
            "source_range": { "start": 0, "end": 4_000 } })
    };
    let mut project = indexed_document(
        &serde_json::json!([{ "id": "s", "kind": "generated", "generator":
            { "type": "shapes", "items": [{ "type": "rectangle",
                "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                "size": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } } }] } }]),
        &serde_json::json!([]),
        &[serde_json::json!({ "id": "t", "name": "T", "kind": "video",
            "clips": [clip("a", 0), clip("b", 4_000)] })],
    );
    project.compositions = serde_json::from_value(serde_json::json!([
        { "id": "look", "output": "m",
          "nodes": [{ "id": "m", "op": { "type": "media", "source_id": "s" } }] }]))
    .expect("compositions");
    project.timeline.tracks[0].clips[1].composition =
        serde_json::from_value(serde_json::json!({ "id": "look" })).expect("a reference");
    let index = ActiveIndex::build(&project).expect("index");
    let held = |at: usize| {
        index.nodes[at]
            .entry()
            .generator
            .clone()
            .expect("generator")
    };
    let planned = |at: usize| index.nodes[at].entry().plan.clone().expect("a plan");
    assert!(std::sync::Arc::ptr_eq(&held(0), &held(1)));
    assert!(std::sync::Arc::ptr_eq(&planned(0), &planned(1)));
    let slot = index
        .nodes
        .iter()
        .find_map(|node| node.entry().composition.clone())
        .expect("a composition");
    let steps = &slot.plan.as_ref().as_ref().expect("plans").steps;
    let StepOp::Generator {
        generator, plan, ..
    } = &steps[0].op
    else {
        panic!("a generator step");
    };
    assert!(std::sync::Arc::ptr_eq(generator, &held(0)));
    assert!(std::sync::Arc::ptr_eq(
        plan.as_ref().expect("a plan"),
        &planned(0)
    ));
}

fn captions_of_words(count: i64, asked: &[serde_json::Value]) -> Project {
    let words = (0..count)
        .map(|at| {
            serde_json::json!({ "start": at * 4_000, "end": (at + 1) * 4_000, "text": "a",
                                "speaker": "ann" })
        })
        .collect::<Vec<_>>();
    indexed_document(
        &serde_json::json!([]),
        &serde_json::json!([{ "id": "speech", "anchor": { "type": "timeline" }, "kind": "words",
                             "words": words }]),
        &asked
            .iter()
            .enumerate()
            .map(|(at, captions)| {
                serde_json::json!({ "id": format!("s{at}"), "name": "S", "kind": "caption",
                    "captions": captions })
            })
            .collect::<Vec<_>>(),
    )
}

fn at_most(max_chars: usize) -> serde_json::Value {
    serde_json::json!({ "from_words": { "data": "speech", "max_chars": max_chars } })
}

#[test]
fn tracks_with_one_derivation_share_its_cues() {
    let mut named = at_most(40);
    named["speaker_label"] = serde_json::json!({});
    let project = captions_of_words(100, &[at_most(40), at_most(40), at_most(20), named]);
    let index = ActiveIndex::build(&project).expect("index");
    let shared = |left: usize, right: usize| {
        std::sync::Arc::ptr_eq(
            index.captions[left].stack.cues(),
            index.captions[right].stack.cues(),
        )
    };
    assert!(shared(0, 1));
    assert!(!shared(0, 2));
    assert!(!shared(0, 3), "a labeled cue has another text");
}

#[test]
fn a_project_that_derives_too_many_words_in_all_is_refused() {
    let words = i64::try_from(alpha2_model::MAX_DATA_WORDS).expect("small");
    let within = captions_of_words(words, &[at_most(100), at_most(101), at_most(100)]);
    assert!(ActiveIndex::build(&within).is_ok());
    let past = captions_of_words(words, &[at_most(100), at_most(101), at_most(102)]);
    assert!(matches!(
        ActiveIndex::build(&past),
        Err(EvalError::InvalidProject(
            alpha2_model::ModelError::TooManyDerivedCues { track }
        )) if track.as_str() == "s2"
    ));
}

fn matted_project() -> Project {
    let mut project = project();
    project.sources.push(MediaSource::new(
        id(SourceId::new, "matte"),
        "asset://matte",
        MediaKind::Video,
    ));
    let mut track = Track::new(id(TrackId::new, "v2"), "matte", TrackKind::Video);
    track.clips.push(Clip::new(
        id(ClipId::new, "matte-clip"),
        id(SourceId::new, "matte"),
        range(0, 400),
        range(0, 400),
    ));
    project.timeline.tracks.push(track);
    project.timeline.tracks[0].clips[0].matte = Some(alpha2_model::Matte {
        source: id(ClipId::new, "matte-clip"),
        mode: alpha2_model::MatteMode::Alpha,
    });
    project
}

fn needed_sources(project: &Project, time: i64) -> Vec<String> {
    let index = ActiveIndex::build(project).expect("valid project");
    frame_needs(project, &index, MediaTime(time))
        .expect("needs")
        .into_iter()
        .map(|need| need.source_id.as_str().to_owned())
        .collect()
}

const fn constant<T>(value: T) -> Animated<T> {
    Animated::Constant { value }
}

type Change<'a> = &'a dyn Fn(&mut Clip);

#[test]
fn a_clip_that_draws_no_pixel_needs_no_source() {
    let faded = keyframes([
        (0, 1.0, Interpolation::Linear),
        (20, 0.0, Interpolation::Hold),
    ]);
    let rows: [(&str, Change<'_>, usize); 7] = [
        ("as it is", &|_| {}, 1),
        (
            "half opaque",
            &|clip| clip.visual.opacity = constant(0.5),
            1,
        ),
        (
            "mirrored",
            &|clip| clip.visual.scale = constant(Vec2::new(-1.0, 1.0)),
            1,
        ),
        ("opacity 0", &|clip| clip.visual.opacity = constant(0.0), 0),
        (
            "scale 0",
            &|clip| clip.visual.scale = constant(Vec2::new(0.0, 0.0)),
            0,
        ),
        (
            "one axis 0",
            &|clip| clip.visual.scale = constant(Vec2::new(1.0, 0.0)),
            0,
        ),
        (
            "after its fade",
            &|clip| clip.visual.opacity = faded.clone(),
            0,
        ),
    ];
    for (what, change, count) in rows {
        let mut project = project();
        change(&mut project.timeline.tracks[0].clips[0]);
        assert_eq!(needed_sources(&project, 150).len(), count, "{what}");
    }
}

#[test]
fn a_matte_is_needed_by_a_drawn_clip_only() {
    let mut project = matted_project();
    project.timeline.tracks[2].clips[0].visual.opacity = constant(0.0);
    assert_eq!(needed_sources(&project, 150), ["video", "matte"]);
    project.timeline.tracks[0].clips[0].visual.opacity = constant(0.0);
    assert_eq!(needed_sources(&project, 150), [] as [&str; 0]);
}

#[test]
fn both_sides_of_a_transition_are_needed_at_any_opacity() {
    let (mut project, start) = transition_project(FrameRate::new(30, 1).expect("rate"), 20);
    for clip in &mut project.timeline.tracks[0].clips {
        clip.visual.opacity = constant(0.0);
    }
    let index = ActiveIndex::build(&project).expect("valid project");
    let frame = evaluate(&project, &index, MediaTime(start)).expect("frame");
    assert_eq!(
        frame
            .visual
            .iter()
            .map(|clip| clip.drawn)
            .collect::<Vec<_>>(),
        [true, true]
    );
    let before = evaluate(&project, &index, MediaTime(start - 1)).expect("frame");
    assert!(before.visual.iter().all(|clip| !clip.drawn));
}

#[test]
fn a_motion_blurred_clip_is_needed_while_any_shutter_sample_shows_it() {
    let second = alpha2_time::TICKS_PER_SECOND;
    let needed = |motion_blur: bool, time: i64| {
        let mut project = project();
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.timeline_range = range(0, 2 * second);
        clip.source_range = range(0, 2 * second);
        clip.motion_blur = motion_blur;
        clip.visual.scale = keyframes([
            (0, Vec2::new(-1.0, 1.0), Interpolation::Linear),
            (2 * second, Vec2::new(1.0, 1.0), Interpolation::Linear),
        ]);
        needed_sources(&project, time).len()
    };
    assert_eq!(needed(false, second), 0, "control: the scale passes 0 here");
    assert_eq!(needed(true, second), 1);
}

#[test]
fn a_clip_that_is_never_visible_opens_no_decoder() {
    let reads = |project: &Project| {
        let index = ActiveIndex::build(project).expect("valid project");
        let all = range(0, 1_000);
        (
            index.peak_source_reads(all, |source| source.as_str() != "audio"),
            index
                .source_reads(all, |source| source.as_str() != "audio")
                .len(),
        )
    };
    let mut project = matted_project();
    assert_eq!(reads(&project), (2, 2));
    project.timeline.tracks[0].clips[0].visual.opacity = constant(0.0);
    assert_eq!(reads(&project), (1, 1), "a matte counts whatever it mattes");
    let (mut mixed, _) = transition_project(FrameRate::new(30, 1).expect("rate"), 20);
    let shown = reads(&mixed);
    for clip in &mut mixed.timeline.tracks[0].clips {
        clip.visual.opacity = constant(0.0);
    }
    assert_eq!(reads(&mixed), shown, "a transition mixes its sides");
}

fn stacked_project(tracks: &[&str]) -> Project {
    let mut project = project();
    project.settings =
        ProjectSettings::new(160, 90, FrameRate::new(24, 1).expect("rate"), 48_000).expect("valid");
    project.timeline.tracks.clear();
    project.sources.clear();
    for name in tracks {
        project.sources.push(MediaSource::new(
            id(SourceId::new, name),
            format!("asset://{name}"),
            MediaKind::Video,
        ));
        let mut track = Track::new(id(TrackId::new, name), *name, TrackKind::Video);
        track.clips.push(Clip::new(
            id(ClipId::new, name),
            id(SourceId::new, name),
            range(0, 1_000),
            range(0, 1_000),
        ));
        project.timeline.tracks.push(track);
    }
    project
}

const FILLS: crate::OpaqueSource = crate::OpaqueSource {
    size: (640, 360),
    pixel_aspect: (1, 1),
};

fn drawn_clips(project: &Project, opaque: &[(&str, crate::OpaqueSource)]) -> Vec<String> {
    let mut index = ActiveIndex::build(project).expect("valid project");
    index.set_opaque_sources(
        opaque
            .iter()
            .map(|(source, shape)| (id(SourceId::new, source), *shape))
            .collect(),
    );
    let drawn = evaluate(project, &index, MediaTime(500))
        .expect("frame")
        .visual
        .iter()
        .filter(|clip| clip.drawn)
        .map(|clip| clip.clip_id.as_str().to_owned())
        .collect::<Vec<_>>();
    let needed = frame_needs(project, &index, MediaTime(500))
        .expect("needs")
        .iter()
        .map(|need| need.clip_id.as_str().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(needed, drawn);
    drawn
}

#[test]
fn a_clip_under_an_opaque_cover_needs_no_source() {
    let project = stacked_project(&["under", "cover", "over"]);
    assert_eq!(drawn_clips(&project, &[]), ["under", "cover", "over"]);
    assert_eq!(
        drawn_clips(&project, &[("cover", FILLS)]),
        ["cover", "over"]
    );
    assert_eq!(
        drawn_clips(&project, &[("under", FILLS), ("over", FILLS)]),
        ["over"]
    );
    let rows: [(&str, Change<'_>); 9] = [
        ("opacity", &|clip| clip.visual.opacity = constant(0.99)),
        ("scale", &|clip| {
            clip.visual.scale = constant(Vec2::new(1.0, 0.999));
        }),
        ("blend mode", &|clip| {
            clip.blend_mode = alpha2_model::ClipBlendMode::Multiply;
        }),
        ("mask", &|clip| {
            clip.masks = serde_json::from_value(serde_json::json!([{
                "shape": { "type": "rectangle",
                    "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                    "size": { "mode": "constant", "value": { "x": 1.0, "y": 1.0 } } }
            }]))
            .expect("a mask");
        }),
        ("matte", &|clip| {
            clip.matte = Some(alpha2_model::Matte {
                source: id(ClipId::new, "over"),
                mode: alpha2_model::MatteMode::Alpha,
            });
        }),
        ("composition", &|clip| {
            clip.composition = Some(
                serde_json::from_value(serde_json::json!({ "id": "plain" })).expect("a reference"),
            );
        }),
        ("correction", &|clip| {
            clip.visual.correction = Some(alpha2_model::CorrectionRef {
                data: id(alpha2_model::DataSetId::new, "stab"),
            });
        }),
        ("motion blur", &|clip| clip.motion_blur = true),
        ("frame mix", &|clip| {
            clip.frame_interpolation = alpha2_model::FrameInterpolation::Mix;
        }),
    ];
    for (what, change) in rows {
        let mut project = stacked_project(&["under", "cover", "over"]);
        project.compositions = serde_json::from_value(serde_json::json!([{
            "id": "plain", "nodes": [{ "id": "clip", "op": { "type": "clip" } }],
            "output": "clip" }]))
        .expect("a composition");
        project.data = serde_json::from_value(serde_json::json!([{
            "id": "stab", "anchor": { "type": "source", "source_id": "cover" },
            "kind": "similarity", "interpolation": "hold", "times": [0], "values": [0.1, -0.2, 30.0, 0.8] }]))
        .expect("a data set");
        change(&mut project.timeline.tracks[1].clips[0]);
        assert_eq!(
            drawn_clips(&project, &[("cover", FILLS)]),
            ["under", "cover", "over"],
            "{what}"
        );
    }
}

fn covering_needs(project: &Project, index: &ActiveIndex) -> Vec<String> {
    frame_needs(project, index, MediaTime(500))
        .expect("needs")
        .into_iter()
        .filter(|need| need.covers)
        .map(|need| need.source_id.as_str().to_owned())
        .collect()
}

fn told(project: &Project, opaque: &[&str]) -> ActiveIndex {
    let mut index = ActiveIndex::build(project).expect("valid project");
    index.set_opaque_sources(
        opaque
            .iter()
            .map(|source| (id(SourceId::new, source), FILLS))
            .collect(),
    );
    index
}

#[test]
fn the_need_of_the_picture_that_hides_others_is_named() {
    let none = [] as [&str; 0];
    let all = ["under", "cover", "over"];
    let project = stacked_project(&all);
    let covering =
        |project: &Project, opaque: &[&str]| covering_needs(project, &told(project, opaque));
    assert_eq!(covering(&project, &[]), none);
    assert_eq!(covering(&project, &["cover"]), ["cover"]);
    assert_eq!(covering(&project, &all), ["over"]);
    assert_eq!(
        covering(&project, &["under"]),
        none,
        "nothing lies under it"
    );

    let mut moved = stacked_project(&all);
    moved.timeline.tracks[1].clips[0].visual.position = constant(Vec2::new(0.6, 0.5)).into();
    assert_eq!(covering(&moved, &["cover"]), none);

    let mut unseen = stacked_project(&all);
    unseen.timeline.tracks[0].clips[0].visual.opacity = constant(0.0);
    assert_eq!(covering(&unseen, &["cover"]), none, "it hides nothing");

    let mut filled = stacked_project(&all);
    filled.sources[1] = serde_json::from_value(serde_json::json!({
        "id": "cover", "kind": "generated",
        "generator": { "type": "fill", "paint": { "type": "solid",
            "color": { "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 } } } }))
    .expect("a fill");
    assert_eq!(covering(&filled, &["cover"]), none, "no host supplies it");

    let mut captioned = stacked_project(&["cover"]);
    let mut captions = Track::new(id(TrackId::new, "captions"), "captions", TrackKind::Caption);
    captions.captions = Some(
        serde_json::from_value(serde_json::json!({ "style": {},
            "cues": [{ "timeline_range": { "start": 0, "end": 1_000 }, "text": "low" }] }))
        .expect("captions"),
    );
    captioned.timeline.tracks.insert(0, captions);
    assert_eq!(covering(&captioned, &["cover"]), ["cover"]);
}

#[test]
fn a_covering_picture_that_a_matte_reads_too_is_named() {
    let mut project = stacked_project(&["matte", "under", "cover", "over"]);
    project.timeline.tracks[0].clips[0].source_id = id(SourceId::new, "cover");
    project.timeline.tracks[3].clips[0].matte = Some(alpha2_model::Matte {
        source: id(ClipId::new, "matte"),
        mode: alpha2_model::MatteMode::Alpha,
    });
    let index = told(&project, &["cover"]);
    assert_eq!(covering_needs(&project, &index), ["cover"]);
}

#[test]
fn a_withdrawn_source_hides_nothing_until_it_is_told_again() {
    let project = stacked_project(&["under", "cover", "over"]);
    let mut index = told(&project, &["cover"]);
    let needed = |index: &ActiveIndex| {
        frame_needs(&project, index, MediaTime(500))
            .expect("needs")
            .into_iter()
            .map(|need| need.source_id.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    let cover = id(SourceId::new, "cover");
    assert_eq!(needed(&index), ["cover", "over"]);
    assert!(!index.withdraw_opaque_source(&id(SourceId::new, "over")));
    assert!(index.withdraw_opaque_source(&cover));
    assert!(!index.withdraw_opaque_source(&cover));
    assert_eq!(needed(&index), ["under", "cover", "over"]);
    assert_eq!(covering_needs(&project, &index), [] as [&str; 0]);
    index.set_opaque_sources([(cover, FILLS)].into());
    assert_eq!(needed(&index), ["cover", "over"]);
}

#[test]
fn only_a_picture_of_the_canvas_shape_covers() {
    let project = stacked_project(&["under", "cover"]);
    let covers = |size, pixel_aspect| {
        let shape = crate::OpaqueSource { size, pixel_aspect };
        drawn_clips(&project, &[("cover", shape)]).len() == 1
    };
    assert!(covers((640, 360), (1, 1)));
    assert!(covers((480, 360), (4, 3)), "wide pixels");
    assert!(!covers((640, 361), (1, 1)));
    assert!(!covers((639, 360), (1, 1)));
    assert!(!covers((360, 640), (1, 1)));
    assert!(!covers((0, 0), (1, 1)));
}

#[test]
fn a_generated_opaque_fill_covers_without_being_told() {
    let mut project = stacked_project(&["under", "cover"]);
    let fill = |alpha: f32| {
        serde_json::from_value(serde_json::json!({ "id": "cover", "kind": "generated",
            "generator": { "type": "fill", "paint": { "type": "solid",
                "color": { "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": alpha } } } }))
        .expect("a fill")
    };
    let drawn = |project: &Project| {
        let index = ActiveIndex::build(project).expect("valid project");
        let frame = evaluate(project, &index, MediaTime(500)).expect("frame");
        frame
            .visual
            .iter()
            .map(|clip| clip.drawn)
            .collect::<Vec<_>>()
    };
    project.sources[1] = fill(1.0);
    assert_eq!(drawn(&project), [false, true]);
    project.sources[1] = fill(0.9);
    assert_eq!(drawn(&project), [true, true]);
}

#[test]
fn a_cover_hides_transitions_and_captions_under_it_but_not_mattes() {
    let mut project = stacked_project(&["matte", "under", "cover", "over"]);
    project.timeline.tracks[3].clips[0].matte = Some(alpha2_model::Matte {
        source: id(ClipId::new, "matte"),
        mode: alpha2_model::MatteMode::Alpha,
    });
    let mut next = project.timeline.tracks[1].clips[0].clone();
    next.id = id(ClipId::new, "next");
    next.timeline_range = range(400, 1_400);
    project.timeline.tracks[1].clips.push(next);
    project.timeline.tracks[1].transitions = vec![alpha2_model::ClipTransition {
        from_clip: id(ClipId::new, "under"),
        to_clip: id(ClipId::new, "next"),
        timeline_range: range(400, 1_000),
        easing: alpha2_model::Easing::Linear,
        effect: alpha2_model::ClipEffect {
            id: "alpha2.transition.fade".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::new(),
        },
    }];
    let captions = |name: &str| {
        let mut track = Track::new(id(TrackId::new, name), name, TrackKind::Caption);
        track.captions = Some(
            serde_json::from_value(serde_json::json!({ "style": {},
                "cues": [{ "timeline_range": { "start": 0, "end": 1_000 }, "text": name }] }))
            .expect("captions"),
        );
        track
    };
    project.timeline.tracks.insert(2, captions("low"));
    project.timeline.tracks.insert(4, captions("high"));

    let mut index = ActiveIndex::build(&project).expect("valid project");
    let shown = |index: &ActiveIndex| {
        let frame = evaluate(&project, index, MediaTime(500)).expect("frame");
        (
            frame
                .visual
                .iter()
                .filter(|clip| clip.drawn)
                .map(|clip| clip.clip_id.to_string())
                .collect::<Vec<_>>(),
            frame.transitions.len(),
            frame
                .captions
                .iter()
                .map(|caption| (caption.track_id.to_string(), caption.layers_below))
                .collect::<Vec<_>>(),
        )
    };
    let named = |name: &str, below: usize| (name.to_owned(), below);
    assert_eq!(
        shown(&index),
        (
            ["matte", "under", "next", "cover", "over"]
                .map(str::to_owned)
                .to_vec(),
            1,
            vec![named("low", 3), named("high", 4)]
        )
    );
    index.set_opaque_sources([(id(SourceId::new, "cover"), FILLS)].into());
    assert_eq!(
        shown(&index),
        (
            ["matte", "cover", "over"].map(str::to_owned).to_vec(),
            0,
            vec![named("high", 4)]
        )
    );
}

#[test]
fn a_side_of_a_transition_covers_nothing() {
    let mut project = stacked_project(&["under", "cover"]);
    let mut next = project.timeline.tracks[1].clips[0].clone();
    next.id = id(ClipId::new, "next");
    next.timeline_range = range(400, 1_400);
    project.timeline.tracks[1].clips.push(next);
    project.timeline.tracks[1].transitions = vec![alpha2_model::ClipTransition {
        from_clip: id(ClipId::new, "cover"),
        to_clip: id(ClipId::new, "next"),
        timeline_range: range(400, 1_000),
        easing: alpha2_model::Easing::Linear,
        effect: alpha2_model::ClipEffect {
            id: "alpha2.transition.fade".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::new(),
        },
    }];
    assert_eq!(
        drawn_clips(&project, &[("cover", FILLS)]),
        ["under", "cover", "next"]
    );
}

#[test]
fn a_host_looks_only_at_files_that_might_cover_something() {
    let covers = |project: &Project, span: TimeRange| {
        ActiveIndex::build(project)
            .expect("valid project")
            .possible_covers(span)
            .into_iter()
            .map(|source| source.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    let all = range(0, 1_000);
    let mut project = stacked_project(&["low", "middle", "high"]);
    assert_eq!(covers(&project, all), ["high", "middle"]);
    assert_eq!(covers(&stacked_project(&["alone"]), all), [] as [&str; 0]);
    project.timeline.tracks[1].clips[0].visual.scale = constant(Vec2::new(0.5, 0.5));
    project.timeline.tracks[2].clips[0].timeline_range = range(500, 1_500);
    assert_eq!(covers(&project, all), ["high"]);
    assert_eq!(covers(&project, range(0, 100)), [] as [&str; 0]);
}

#[test]
fn a_load_and_its_index_validate_once() {
    let json = serde_json::to_string(&project()).expect("serialize");
    let checked_again = |index: &dyn Fn(&alpha2_model::ValidProject)| {
        let loaded = alpha2_model::ValidProject::from_json(&json).expect("valid");
        let before = VALIDATIONS.get();
        index(&loaded);
        VALIDATIONS.get() - before
    };
    assert_eq!(
        checked_again(&|loaded| drop(ActiveIndex::of_valid(loaded).expect("index"))),
        0
    );
    assert_eq!(
        checked_again(&|loaded| drop(ActiveIndex::build(loaded).expect("index"))),
        1
    );

    let mut changed = project();
    changed.timeline.tracks[0].clips[0].source_id = id(SourceId::new, "absent");
    assert!(matches!(
        ActiveIndex::build(&changed),
        Err(EvalError::InvalidProject(_))
    ));
}
