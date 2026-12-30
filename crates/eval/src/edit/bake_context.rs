//! What the targets of one bake share: where things are in the project, and its data index.

use super::read_window::Uses;
use crate::DataIndex;
use alpha2_model::{
    Clip, ClipId, Composition, CompositionId, CompositionNode, NodeId, NodeOp, Project, TrackId,
};
use alpha2_time::{MediaTime, TimeRange};
use std::cell::{LazyCell, RefCell};
use std::collections::HashMap;

type Position = (usize, usize);

type Lazy<'a, T> = LazyCell<T, Box<dyn FnOnce() -> T + 'a>>;

pub(super) struct BakeContext<'a> {
    pub project: &'a Project,
    pub data: DataIndex,
    pub extent: TimeRange,
    pub uses: Lazy<'a, RefCell<Uses<'a>>>,
    clips: Lazy<'a, HashMap<&'a ClipId, Position>>,
    transitions: Lazy<'a, HashMap<(&'a TrackId, &'a ClipId, &'a ClipId), Position>>,
    compositions: HashMap<&'a CompositionId, usize>,
    nodes: Lazy<'a, HashMap<(&'a CompositionId, &'a NodeId), Position>>,
    shown_by_one_clip: Lazy<'a, HashMap<&'a CompositionId, Option<&'a Clip>>>,
}

impl<'a> BakeContext<'a> {
    pub(super) fn new(project: &'a Project) -> Self {
        let tracks = &project.timeline.tracks;
        let compositions = &project.compositions;
        Self {
            project,
            data: DataIndex::new(project),
            extent: project.extent().unwrap_or_else(no_time),
            uses: LazyCell::new(Box::new(|| RefCell::new(Uses::new(project)))),
            clips: LazyCell::new(Box::new(|| {
                positions(
                    tracks
                        .iter()
                        .map(|track| track.clips.iter().map(|clip| &clip.id)),
                )
            })),
            transitions: LazyCell::new(Box::new(|| {
                positions(tracks.iter().map(|track| {
                    track
                        .transitions
                        .iter()
                        .map(|transition| (&track.id, &transition.from_clip, &transition.to_clip))
                }))
            })),
            compositions: compositions
                .iter()
                .enumerate()
                .map(|(at, composition)| (&composition.id, at))
                .collect(),
            nodes: LazyCell::new(Box::new(|| {
                positions(compositions.iter().map(|composition| {
                    composition
                        .nodes
                        .iter()
                        .map(|node| (&composition.id, &node.id))
                }))
            })),
            shown_by_one_clip: LazyCell::new(Box::new(|| shown_by_one_clip(project))),
        }
    }

    pub(super) fn clip(&self, id: &ClipId) -> Option<Position> {
        self.clips.get(id).copied()
    }

    pub(super) fn transition(
        &self,
        track: &TrackId,
        from: &ClipId,
        to: &ClipId,
    ) -> Option<Position> {
        self.transitions.get(&(track, from, to)).copied()
    }

    pub(super) fn composition(&self, id: &CompositionId) -> Option<&'a Composition> {
        self.project.compositions.get(*self.compositions.get(id)?)
    }

    pub(super) fn node_position(
        &self,
        composition: &CompositionId,
        node: &NodeId,
    ) -> Option<Position> {
        self.nodes.get(&(composition, node)).copied()
    }

    pub(super) fn node(
        &self,
        composition: &CompositionId,
        node: &NodeId,
    ) -> Option<&'a CompositionNode> {
        let (composition, node) = self.node_position(composition, node)?;
        self.project.compositions.get(composition)?.nodes.get(node)
    }

    pub(super) fn only_clip_showing(&self, composition: &CompositionId) -> Option<&'a Clip> {
        self.shown_by_one_clip.get(composition).copied().flatten()
    }
}

fn positions<K: std::hash::Hash + Eq>(
    lists: impl Iterator<Item = impl Iterator<Item = K>>,
) -> HashMap<K, Position> {
    lists
        .enumerate()
        .flat_map(|(outer, list)| {
            list.enumerate()
                .map(move |(inner, key)| (key, (outer, inner)))
        })
        .collect()
}

fn shown_by_one_clip(project: &Project) -> HashMap<&CompositionId, Option<&Clip>> {
    let mut shown = HashMap::new();
    for clip in project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
    {
        if let Some(composition) = &clip.composition {
            shown
                .entry(&composition.id)
                .and_modify(|only| *only = None)
                .or_insert(Some(clip));
        }
    }
    let grouped = project
        .compositions
        .iter()
        .flat_map(|outer| &outer.nodes)
        .filter_map(|node| match &node.op {
            NodeOp::Group { composition, .. } => Some(composition),
            _ => None,
        });
    let played = project
        .sources
        .iter()
        .filter_map(|source| source.composition.as_ref());
    for nested in grouped.chain(played) {
        shown.insert(nested, None);
    }
    shown
}

pub(super) fn no_time() -> TimeRange {
    TimeRange::new(MediaTime::ZERO, MediaTime::ZERO).expect("range")
}
