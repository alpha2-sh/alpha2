use std::collections::{BTreeMap, HashMap, HashSet};

use alpha2_model::{
    Animated, Clip, ClipBlendMode, ClipId, ClipTransition, Composition, CompositionId,
    CompositionNode, Extrapolation, FrameInterpolation, Generator, Interpolation, Keyframe,
    LoopMode, MAX_COMPOSITION_NODES, MAX_KEYFRAMES, MAX_MERGE_LAYERS, MatteMode,
    MediaKind as ModelKind, MediaSource, MergeLayer, NodeId, NodeOp, NodeTimeMap, Paint, Rgba,
    TimeKeyframe, TimeMap,
};
use alpha2_time::{MediaTime, TimeRange};

use super::group::Graph;
use super::motion::{interpolation, windowed};
use super::visual::still_source;
use super::{Context, Lane, constant, range};

const NODES_BEFORE_A_COMPOSITION_OF_THEIR_OWN: usize = 200;

#[derive(Clone, Copy, Debug)]
pub(super) struct Span {
    pub(super) start: i64,
    pub(super) len: i64,
}

pub(super) fn meets(a: TimeRange, b: TimeRange) -> bool {
    a.start() < b.end() && b.start() < a.end()
}

pub(super) const fn is_inverted(mode: MatteMode) -> bool {
    matches!(mode, MatteMode::AlphaInverted | MatteMode::LumaInverted)
}

impl Context<'_> {
    pub(super) fn join_side(
        &mut self,
        lanes: &[Lane],
        node: Span,
        window: TimeRange,
    ) -> Option<Clip> {
        if !self.is_drawn_by_itself(lanes, window) {
            return None;
        }
        let mut graph = Graph::default();
        let mut layers = Vec::new();
        for lane in lanes {
            let below = graph.nodes.len();
            let above = self.lane_layers(&mut graph, lane, lanes, node, window);
            if graph.nodes.len() > NODES_BEFORE_A_COMPOSITION_OF_THEIR_OWN && below > 0 {
                let drawn = graph.nodes.split_off(below);
                let output = merged(&mut graph, std::mem::take(&mut layers));
                let composition = self.add_join(std::mem::take(&mut graph.nodes), output)?;
                let picture = graph.add(NodeOp::Group {
                    composition,
                    inputs: Vec::new(),
                    controls: BTreeMap::new(),
                });
                layers.push(MergeLayer::new(Some(picture)));
                graph.nodes.extend(drawn);
            }
            layers.extend(above);
        }
        let (start, end) = (window.start().ticks(), window.end().ticks());
        let (source, from) = if layers.is_empty() {
            let transparent = Paint::Solid {
                color: Rgba::new(0.0, 0.0, 0.0, 0.0),
            };
            let source = self.generated_source(Generator::Fill { paint: transparent });
            (source, 0)
        } else {
            let output = merged(&mut graph, layers);
            let composition = self.add_join(graph.nodes, output)?;
            let source = self.source_id();
            let mut shown = MediaSource::new(source.clone(), "", ModelKind::Composition);
            shown.composition = Some(composition);
            self.add_source(shown);
            (source, start - node.start)
        };
        let shown = range(from, from + end - start);
        Some(Clip::new(self.clip_id(), source, window, shown))
    }

    fn add_join(&mut self, nodes: Vec<CompositionNode>, output: NodeId) -> Option<CompositionId> {
        if nodes.len() > MAX_COMPOSITION_NODES {
            return None;
        }
        let id = self.composition_id("join");
        let mut composition = Composition::new(id.clone());
        composition.nodes = nodes;
        composition.output = Some(output);
        self.add_composition(composition);
        Some(id)
    }

    fn is_drawn_by_itself(&self, lanes: &[Lane], window: TimeRange) -> bool {
        lanes.iter().all(|lane| {
            let cued = lane.captions.iter().flat_map(|captions| &captions.cues);
            let mut ranges = lane
                .transitions
                .iter()
                .map(|transition| transition.timeline_range)
                .collect::<Vec<_>>();
            ranges.sort_by_key(|range| range.start());
            lane.raw.is_none()
                && !cued
                    .into_iter()
                    .any(|cue| meets(cue.timeline_range, window))
                && !ranges.windows(2).any(|pair| meets(pair[0], pair[1]))
                && lane
                    .clips
                    .iter()
                    .filter(|clip| meets(clip.timeline_range, window))
                    .all(|clip| {
                        let composition = clip.composition.as_ref();
                        clip.blend_mode == ClipBlendMode::Normal
                            && !self.is_adjustment(clip)
                            && composition.is_none_or(|used| self.is_blur(&used.id))
                    })
        })
    }

    fn is_blur(&self, composition: &CompositionId) -> bool {
        let mut blurs = self.blur_compositions.values();
        blurs.any(|blur| blur == composition)
    }

    pub(super) fn lane_layers(
        &self,
        graph: &mut Graph,
        lane: &Lane,
        lanes: &[Lane],
        node: Span,
        window: TimeRange,
    ) -> Vec<MergeLayer> {
        let clips = || lanes.iter().flat_map(|lane| &lane.clips);
        let mattes = clips()
            .filter_map(|clip| clip.matte.as_ref().map(|matte| &matte.source))
            .collect::<HashSet<_>>();
        let shown_over = |from: i64, to: i64| {
            let from = if from <= window.start().ticks() {
                0
            } else {
                from - node.start
            };
            let to = if to >= window.end().ticks() {
                node.len
            } else {
                to - node.start
            };
            windowed(&constant(1.0), from, to, node.len)
        };
        let mut pictures = HashMap::<&ClipId, NodeId>::new();
        let mut layers = Vec::new();
        let inside = lane
            .clips
            .iter()
            .filter(|clip| meets(clip.timeline_range, window) && !mattes.contains(&clip.id))
            .filter(|clip| !self.is_adjustment(clip));
        for clip in inside {
            let mut picture = self.picture_in(graph, clip, node.start, window);
            if let Some(matte) = &clip.matte {
                let by = clips()
                    .find(|clip| clip.id == matte.source && meets(clip.timeline_range, window));
                if let Some(by) = by {
                    let coverage = self.picture_in(graph, by, node.start, window);
                    let coverage = graph.add(NodeOp::Merge {
                        layers: vec![MergeLayer {
                            input: Some(coverage),
                            blend_mode: ClipBlendMode::Normal,
                            opacity: shown_over(
                                by.timeline_range.start().ticks(),
                                by.timeline_range.end().ticks(),
                            ),
                        }],
                    });
                    picture = graph.add(NodeOp::Matte {
                        input: Some(picture),
                        matte: Some(coverage),
                        mode: matte.mode,
                    });
                } else if !is_inverted(matte.mode) {
                    continue;
                }
            }
            pictures.insert(&clip.id, picture.clone());
            let (mut from, mut to) = (
                clip.timeline_range.start().ticks(),
                clip.timeline_range.end().ticks(),
            );
            for transition in &lane.transitions {
                if transition.to_clip == clip.id {
                    from = from.max(transition.timeline_range.end().ticks());
                }
                if transition.from_clip == clip.id {
                    to = to.min(transition.timeline_range.start().ticks());
                }
            }
            if from < to && from < window.end().ticks() && to > window.start().ticks() {
                layers.push(MergeLayer {
                    input: Some(picture),
                    blend_mode: clip.blend_mode,
                    opacity: shown_over(from, to),
                });
            }
        }
        for transition in &lane.transitions {
            if !meets(transition.timeline_range, window) {
                continue;
            }
            let mixed = self.transition_in(graph, transition, &pictures, node.start);
            layers.push(MergeLayer {
                input: Some(mixed),
                blend_mode: ClipBlendMode::Normal,
                opacity: shown_over(
                    transition.timeline_range.start().ticks(),
                    transition.timeline_range.end().ticks(),
                ),
            });
        }
        layers
    }

    fn transition_in(
        &self,
        graph: &mut Graph,
        transition: &ClipTransition,
        pictures: &HashMap<&ClipId, NodeId>,
        origin: i64,
    ) -> NodeId {
        let mut moved = transition.clone();
        moved.for_each_timeline_value_mut(&mut |_, value| value.shift(-origin));
        let half_a_frame = self.rate.frame_start(1).map_or(0, MediaTime::ticks) / 2;
        let key = |time: MediaTime, value: f32| Keyframe {
            time: MediaTime::from_ticks(time.ticks() - origin - half_a_frame),
            value,
            interpolation: interpolation(&transition.easing),
        };
        graph.add(NodeOp::Transition {
            from: pictures.get(&transition.from_clip).cloned(),
            to: pictures.get(&transition.to_clip).cloned(),
            effect: moved.effect,
            progress: Animated::keyed(vec![
                key(transition.timeline_range.start(), 0.0),
                key(transition.timeline_range.end(), 1.0),
            ]),
        })
    }

    fn picture_in(&self, graph: &mut Graph, clip: &Clip, origin: i64, window: TimeRange) -> NodeId {
        let source = self.picture_nodes(graph, clip, origin, window);
        let mut moved = clip.clone();
        moved.for_each_timeline_value_mut(&mut |_, value| value.shift(-origin));
        place_picture(graph, moved, source)
    }

    pub(super) fn picture_nodes(
        &self,
        graph: &mut Graph,
        clip: &Clip,
        origin: i64,
        window: TimeRange,
    ) -> NodeId {
        let picture = self.source_node(graph, clip, origin, window);
        match &clip.composition {
            Some(used) => graph.inline(
                self.compositions
                    .get(&used.id)
                    .expect("a clip's composition is in the project"),
                &picture,
            ),
            None => picture,
        }
    }

    fn source_node(
        &self,
        graph: &mut Graph,
        clip: &Clip,
        origin: i64,
        window: TimeRange,
    ) -> NodeId {
        let source = self
            .sources
            .get(&clip.source_id)
            .expect("a clip's source is in the project");
        if still_source(source) {
            return graph.add(NodeOp::Media {
                source_id: clip.source_id.clone(),
                start: MediaTime::ZERO,
                frame_interpolation: FrameInterpolation::Hold,
                time_map: None,
            });
        }
        let start = (clip.time_map == TimeMap::Forward
            && clip.source_range.duration() == clip.timeline_range.duration())
        .then(|| clip.source_range.start().ticks() - (clip.timeline_range.start().ticks() - origin))
        .filter(|start| *start >= 0);
        if start == Some(0)
            && let Some(composition) = &source.composition
        {
            return graph.add(NodeOp::Group {
                composition: composition.clone(),
                inputs: Vec::new(),
                controls: BTreeMap::new(),
            });
        }
        graph.add(NodeOp::Media {
            source_id: clip.source_id.clone(),
            start: MediaTime::from_ticks(start.unwrap_or(0)),
            frame_interpolation: clip.frame_interpolation,
            time_map: start
                .is_none()
                .then(|| self.node_time_map(clip, origin, window)),
        })
    }

    fn node_time_map(&self, clip: &Clip, origin: i64, window: TimeRange) -> NodeTimeMap {
        let key = |time: i64, source_time: i64| TimeKeyframe {
            time: MediaTime::from_ticks(time - origin),
            source_time: MediaTime::from_ticks(source_time),
            interpolation: Interpolation::Linear,
        };
        let (start, end) = (
            clip.timeline_range.start().ticks(),
            clip.timeline_range.end().ticks(),
        );
        let (from, to) = (
            clip.source_range.start().ticks(),
            clip.source_range.end().ticks(),
        );
        let (keyframes, before, after) = match &clip.time_map {
            TimeMap::Forward => (
                vec![key(start, from), key(end, to)],
                Extrapolation::Hold,
                Extrapolation::Hold,
            ),
            TimeMap::Loop {
                mode: LoopMode::Repeat,
            } => (
                vec![key(start, from), key(start + to - from, to)],
                Extrapolation::Hold,
                Extrapolation::Repeat,
            ),
            TimeMap::Freeze { source_time } => (
                vec![key(start, source_time.ticks())],
                Extrapolation::Hold,
                Extrapolation::Hold,
            ),
            TimeMap::Curve {
                keyframes,
                before,
                after,
            } => {
                let moved = |keyframe: &TimeKeyframe| TimeKeyframe {
                    time: MediaTime::from_ticks(keyframe.time.ticks() - origin),
                    ..keyframe.clone()
                };
                (keyframes.iter().map(moved).collect(), *before, *after)
            }
            TimeMap::Reverse
            | TimeMap::Loop {
                mode: LoopMode::PingPong,
            } => {
                let shown = self.shown_frame_by_frame(clip, window);
                let keys = shown.into_iter().map(|(time, source)| key(time, source));
                (keys.collect(), Extrapolation::Hold, Extrapolation::Hold)
            }
        };
        NodeTimeMap {
            keyframes,
            before,
            after,
        }
    }

    fn shown_frame_by_frame(&self, clip: &Clip, window: TimeRange) -> Vec<(i64, i64)> {
        let low = clip.timeline_range.start().max(window.start());
        let high = clip.timeline_range.end().min(window.end());
        let first = self.rate.frame_at_or_before(low).unwrap_or(0);
        let mut line = Vec::<(i64, i64)>::new();
        for frame in first.. {
            let Some(time) = self.rate.frame_start(frame).map(|time| time.max(low)) else {
                break;
            };
            if time >= high {
                break;
            }
            let shown = alpha2_eval::picture_source_time(
                clip.timeline_range,
                clip.source_range,
                &clip.time_map,
                self.rate,
                time,
            );
            let point = (time.ticks(), shown.map_or(0, MediaTime::ticks));
            if let [.., a, b] = line.as_slice()
                && i128::from(b.1 - a.1) * i128::from(point.0 - b.0)
                    == i128::from(point.1 - b.1) * i128::from(b.0 - a.0)
            {
                line.pop();
            }
            line.push(point);
            if line.len() == MAX_KEYFRAMES {
                break;
            }
        }
        line
    }
}

pub(super) fn place_picture(graph: &mut Graph, clip: Clip, picture: NodeId) -> NodeId {
    let mut node = picture;
    if !clip.masks.is_empty() {
        node = graph.add(NodeOp::ShapeMask {
            input: Some(node),
            masks: clip.masks,
        });
    }
    graph.add(NodeOp::Transform {
        input: Some(node),
        transform: clip.visual,
        motion_blur: clip.motion_blur,
    })
}

pub(super) fn merged(graph: &mut Graph, mut layers: Vec<MergeLayer>) -> NodeId {
    while layers.len() > MAX_MERGE_LAYERS {
        let above = layers.split_off(MAX_MERGE_LAYERS);
        let below = graph.add(NodeOp::Merge { layers });
        layers = vec![MergeLayer::new(Some(below))];
        layers.extend(above);
    }
    graph.add(NodeOp::Merge { layers })
}
