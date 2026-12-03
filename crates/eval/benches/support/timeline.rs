//! Timeline projects shared by the evaluation benchmarks and the allocation budget tests.

use std::collections::BTreeMap;

use alpha2_media::SourceId;
use alpha2_model::{
    Animated, AnimatedPoint, Clip, ClipComposition, ClipEffect, ClipId, ClipTransition,
    Composition, CompositionId, CompositionNode, CubicBezier, Easing, EffectValue, Extrapolation,
    Interpolation, Keyframe, MasterAudio, MediaKind, MediaSource, MotionPath, NodeId, NodeOp, Path,
    PathVertex, Project, ProjectId, ProjectSettings, Subpath, TimeKeyframe, TimeMap, Timeline,
    Track, TrackId, TrackKind, ValueBezier, Vec2,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};

/// Ticks every fixture's clips span: five seconds, 150 frames.
pub const SPAN_TICKS: i64 = 600_000;

/// What each visual clip carries besides its source.
#[derive(Copy, Clone, Debug)]
pub enum Load {
    /// A bare clip.
    Plain,
    /// A composition of two effects of three parameters each.
    Effects,
    /// The same effects with every parameter keyframed at eight points.
    AnimatedEffects,
    /// Position, scale, and opacity keyframed at eight points.
    Keyframes,
    /// Each track holds two overlapping clips joined by a transition.
    Transitions,
    /// [`Self::Keyframes`] keyed one span earlier and repeated.
    Repeating,
    /// Position and scale split in two, rotation and opacity: six numbers on straight segments
    /// between eight points.
    Channels,
    /// [`Self::Channels`] on cubic Bezier easings.
    EasedChannels,
    /// [`Self::Channels`] on value curves with weighted handles.
    ValueCurves,
    /// [`Self::Channels`] on value curves with handles at thirds.
    UnweightedValueCurves,
    /// Position alone, keyframed at eight points.
    Position,
    /// Position alone, split in two.
    SplitPosition,
    /// Position along a path of 256 vertices.
    PathPosition,
    /// A bare clip on a time curve of 16 keyframes joined by lines.
    TimeCurves,
    /// [`Self::TimeCurves`] joined by value curves.
    BentTimeCurves,
}

impl Load {
    /// Every load, in report order.
    pub const ALL: [Self; 15] = [
        Self::Plain,
        Self::Effects,
        Self::AnimatedEffects,
        Self::Keyframes,
        Self::Transitions,
        Self::Repeating,
        Self::Channels,
        Self::EasedChannels,
        Self::ValueCurves,
        Self::UnweightedValueCurves,
        Self::Position,
        Self::SplitPosition,
        Self::PathPosition,
        Self::TimeCurves,
        Self::BentTimeCurves,
    ];

    /// The name printed for this load.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Effects => "effects",
            Self::AnimatedEffects => "animated_effects",
            Self::Keyframes => "keyframes",
            Self::Transitions => "transitions",
            Self::Repeating => "repeating",
            Self::Channels => "channels",
            Self::EasedChannels => "eased_channels",
            Self::ValueCurves => "value_curves",
            Self::UnweightedValueCurves => "unweighted_value_curves",
            Self::Position => "position",
            Self::SplitPosition => "split_position",
            Self::PathPosition => "path_position",
            Self::TimeCurves => "time_curves",
            Self::BentTimeCurves => "bent_time_curves",
        }
    }
}

/// `tracks` simultaneously active visual tracks at 1080p/29.97.
pub fn project(tracks: usize, load: Load) -> Project {
    let source_id = SourceId::new("video").expect("ID");
    let range = |start: i64, end: i64| {
        TimeRange::new(MediaTime::from_ticks(start), MediaTime::from_ticks(end)).expect("range")
    };
    let tracks = (0..tracks)
        .map(|index| {
            let mut track = Track::new(
                TrackId::new(format!("track-{index}")).expect("ID"),
                format!("Track {index}"),
                TrackKind::Video,
            );
            let clip = |name: &str, timeline: TimeRange| {
                let mut clip = Clip::new(
                    ClipId::new(format!("{name}-{index}")).expect("ID"),
                    source_id.clone(),
                    timeline,
                    range(0, timeline.end().ticks() - timeline.start().ticks()),
                );
                match load {
                    Load::Effects | Load::AnimatedEffects => {
                        clip.composition = Some(ClipComposition::new(
                            CompositionId::new(format!("look-{name}-{index}")).expect("ID"),
                        ));
                    }
                    Load::Plain | Load::Transitions => {}
                    load => curves(&mut clip, load),
                }
                clip
            };
            if matches!(load, Load::Transitions) {
                let half = SPAN_TICKS / 2;
                let overlap = SPAN_TICKS / 4;
                track.clips.push(clip("from", range(0, half + overlap)));
                track
                    .clips
                    .push(clip("to", range(half - overlap, SPAN_TICKS)));
                track.transitions.push(ClipTransition {
                    from_clip: ClipId::new(format!("from-{index}")).expect("ID"),
                    to_clip: ClipId::new(format!("to-{index}")).expect("ID"),
                    timeline_range: range(half - overlap, half + overlap),
                    easing: Easing::CubicBezier(CubicBezier::new(0.42, 0.0, 0.58, 1.0)),
                    effect: ClipEffect {
                        id: "alpha2.transition.fade".into(),
                        version: 1,
                        params: BTreeMap::new(),
                        resources: BTreeMap::new(),
                    },
                });
            } else {
                track.clips.push(clip("clip", range(0, SPAN_TICKS)));
            }
            track
        })
        .collect::<Vec<_>>();
    let compositions = tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter_map(|clip| clip.composition.as_ref())
        .map(|reference| {
            let effects = match load {
                Load::AnimatedEffects => animated_effects(),
                _ => effects(),
            };
            chain(reference.id.clone(), effects)
        })
        .collect();
    Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: ProjectId::new("benchmark").expect("ID"),
        name: "timeline benchmark".into(),
        settings: ProjectSettings::new(
            1_920,
            1_080,
            FrameRate::new(30_000, 1_001).expect("rate"),
            48_000,
        )
        .expect("settings"),
        sources: vec![MediaSource::new(
            source_id,
            "benchmark://video",
            MediaKind::Video,
        )],
        effect_resources: Vec::new(),
        compositions,
        timeline: Timeline { tracks },
        audio: MasterAudio::default(),
    }
}

/// `effects` applied in order to the clip's picture.
fn chain(id: CompositionId, effects: Vec<ClipEffect>) -> Composition {
    let node = |name: String| NodeId::new(name).expect("ID");
    let mut nodes = vec![CompositionNode::new(node("clip".into()), NodeOp::Clip {})];
    let mut previous = node("clip".into());
    for (index, effect) in effects.into_iter().enumerate() {
        let id = node(format!("effect-{index}"));
        nodes.push(CompositionNode::new(
            id.clone(),
            NodeOp::Effect {
                input: Some(previous),
                inputs: BTreeMap::new(),
                effect,
            },
        ));
        previous = id;
    }
    Composition {
        id,
        nodes,
        output: Some(previous),
        inputs: Vec::new(),
        controls: Vec::new(),
    }
}

fn effects() -> Vec<ClipEffect> {
    ["test.blur", "test.key"]
        .into_iter()
        .map(|id| ClipEffect {
            id: id.into(),
            version: 1,
            params: [
                ("radius", EffectValue::Float(0.02)),
                ("offset", EffectValue::Vec2([0.1, 0.2])),
                ("tint", EffectValue::Color([0.2, 0.4, 0.6, 1.0])),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), Animated::Constant { value }))
            .collect(),
            resources: BTreeMap::new(),
        })
        .collect()
}

/// [`effects`] with every parameter keyframed at eight points.
fn animated_effects() -> Vec<ClipEffect> {
    let mut effects = effects();
    for effect in &mut effects {
        for animation in effect.params.values_mut() {
            let Animated::Constant { value } = *animation else {
                continue;
            };
            *animation = Animated::keyed(
                (0..8)
                    .map(|step| Keyframe {
                        time: MediaTime::from_ticks(step * SPAN_TICKS / 8),
                        value,
                        interpolation: Interpolation::Linear,
                    })
                    .collect(),
            );
        }
    }
    effects
}

fn curves(clip: &mut Clip, load: Load) {
    match load {
        Load::Keyframes => keyframes(clip, 0, Extrapolation::Hold),
        Load::Repeating => keyframes(clip, -SPAN_TICKS, Extrapolation::Repeat),
        Load::Channels => channels(clip, &Interpolation::Linear),
        Load::EasedChannels => channels(
            clip,
            &Interpolation::CubicBezier(CubicBezier::new(0.42, 0.0, 0.58, 1.0)),
        ),
        Load::ValueCurves => channels(
            clip,
            &Interpolation::ValueBezier(ValueBezier::weighted(0.42, 0.0, 0.58, 0.0)),
        ),
        Load::UnweightedValueCurves => channels(
            clip,
            &Interpolation::ValueBezier(ValueBezier::unweighted(0.02, -0.02)),
        ),
        Load::Position => {
            clip.visual.position = AnimatedPoint::from(pair(&numbers(0.0, 1.0)));
        }
        Load::SplitPosition => {
            clip.visual.position = split(&numbers(0.0, 1.0));
        }
        Load::PathPosition => clip.visual.position = winding_path(),
        Load::TimeCurves => clip.time_map = time_curve(&Interpolation::Linear),
        Load::BentTimeCurves => {
            clip.time_map = time_curve(&Interpolation::ValueBezier(ValueBezier::unweighted(
                9_000.0, -6_000.0,
            )));
        }
        Load::Plain | Load::Effects | Load::AnimatedEffects | Load::Transitions => {}
    }
}

fn time_curve(interpolation: &Interpolation) -> TimeMap {
    const KEYS: i64 = 16;
    TimeMap::Curve {
        keyframes: (0..KEYS)
            .map(|step| TimeKeyframe {
                time: MediaTime::from_ticks(step * SPAN_TICKS / (KEYS - 1)),
                source_time: MediaTime::from_ticks(
                    SPAN_TICKS / 4 + (step % 3) * SPAN_TICKS / 4 + step * 1_000,
                ),
                interpolation: interpolation.clone(),
            })
            .collect(),
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    }
}

fn keyframes(clip: &mut Clip, first: i64, after: Extrapolation) {
    let frames = |value: &dyn Fn(i64) -> f32| {
        (0..8)
            .map(|step| Keyframe {
                time: MediaTime::from_ticks(first + step * SPAN_TICKS / 8),
                value: value(step),
                interpolation: Interpolation::Linear,
            })
            .collect::<Vec<_>>()
    };
    let keyed = |keyframes| Animated::Keyframes {
        keyframes,
        before: Extrapolation::Hold,
        after,
    };
    #[allow(clippy::cast_precision_loss)]
    let scalar = |step: i64| step as f32 / 8.0;
    clip.visual.opacity = keyed(frames(&scalar));
    clip.visual.position = AnimatedPoint::Keyframes {
        keyframes: frames(&scalar)
            .into_iter()
            .map(|keyframe| alpha2_model::PointKeyframe {
                time: keyframe.time,
                value: Vec2::new(keyframe.value, 1.0 - keyframe.value),
                interpolation: keyframe.interpolation,
                in_tangent: Vec2::default(),
                out_tangent: Vec2::default(),
            })
            .collect(),
        before: Extrapolation::Hold,
        after,
    };
    clip.visual.scale = Animated::Keyframes {
        keyframes: frames(&|step| 1.0 + scalar(step))
            .into_iter()
            .map(|keyframe| Keyframe {
                time: keyframe.time,
                value: Vec2::new(keyframe.value, keyframe.value),
                interpolation: keyframe.interpolation,
            })
            .collect(),
        before: Extrapolation::Hold,
        after,
    };
}

fn numbers(from: f32, to: f32) -> Vec<Keyframe<f32>> {
    (0..8_u8)
        .map(|step| Keyframe {
            time: MediaTime::from_ticks(i64::from(step) * SPAN_TICKS / 8),
            value: from + (to - from) * f32::from(step) / 8.0,
            interpolation: Interpolation::Linear,
        })
        .collect()
}

fn eased(mut keyframes: Vec<Keyframe<f32>>, interpolation: &Interpolation) -> Animated<f32> {
    for keyframe in &mut keyframes {
        keyframe.interpolation = interpolation.clone();
    }
    Animated::keyed(keyframes)
}

fn pair(keyframes: &[Keyframe<f32>]) -> Animated<Vec2> {
    Animated::keyed(
        keyframes
            .iter()
            .map(|keyframe| Keyframe {
                time: keyframe.time,
                value: Vec2::new(keyframe.value, 1.0 - keyframe.value),
                interpolation: keyframe.interpolation.clone(),
            })
            .collect(),
    )
}

fn split(keyframes: &[Keyframe<f32>]) -> AnimatedPoint {
    let mirrored = keyframes
        .iter()
        .map(|keyframe| Keyframe {
            value: 1.0 - keyframe.value,
            ..keyframe.clone()
        })
        .collect();
    AnimatedPoint::Split {
        channels: vec![
            Animated::keyed(keyframes.to_vec()),
            Animated::keyed(mirrored),
        ],
    }
}

fn channels(clip: &mut Clip, interpolation: &Interpolation) {
    let number = |from: f32, to: f32| eased(numbers(from, to), interpolation);
    clip.visual.position = AnimatedPoint::Split {
        channels: vec![number(0.0, 1.0), number(1.0, 0.0)],
    };
    clip.visual.scale = Animated::Split {
        channels: vec![number(1.0, 2.0), number(1.0, 2.0)],
    };
    clip.visual.rotation_degrees = number(0.0, 90.0);
    clip.visual.opacity = number(0.2, 0.9);
}

fn winding_path() -> AnimatedPoint {
    let vertices = (0..=255_u8)
        .map(|index| {
            let along = f32::from(index) / 255.0;
            let side = if index % 2 == 0 { 0.4 } else { 0.6 };
            PathVertex {
                point: Vec2::new(along, side),
                in_tangent: Vec2::new(-0.001, 0.0),
                out_tangent: Vec2::new(0.001, 0.0),
            }
        })
        .collect();
    AnimatedPoint::Path(Box::new(MotionPath {
        path: Path {
            subpaths: vec![Subpath {
                closed: false,
                vertices,
            }],
        },
        distance: Animated::keyed(vec![
            Keyframe {
                time: MediaTime::ZERO,
                value: 0.0,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime::from_ticks(SPAN_TICKS),
                value: 1.0,
                interpolation: Interpolation::Hold,
            },
        ]),
    }))
}
