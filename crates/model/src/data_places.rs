//! Where data can be bound. A value's type decides the kinds it can follow, and the clock its
//! keyframes are on decides the anchors.

use crate::animation::{Keyed, PlaceType, bindings_of, point_bindings_of, visit_keyed};
use crate::{
    BindingProblem, Clip, ClipId, Composition, CompositionId, DataAnchor, DataBinding, DataKind,
    DataMeasure, DataOwner, DataSet, DataSetId, DataSpace, DataVia, EffectParamType, Generator,
    MediaKind, MediaSource, ModelError, NodeOp, Project, TrackKind, VisualProperties,
};
use alpha2_media::SourceId;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::OnceLock;

/// The clock a value's keyframes are on.
#[derive(Copy, Clone)]
enum Clock<'a> {
    /// Timeline time.
    Timeline,
    /// Composition time in this composition.
    Composition(&'a Composition),
    /// A generator's picture time, or a text's own time from its holder's start.
    Picture,
}

/// The type of the value a binding sits on.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Slot {
    Point,
    Vec2,
    Scalar,
    /// A path's vertex.
    Vertex,
    /// An effect parameter of a known type, or of a host effect whose type the model lacks.
    Param(Option<EffectParamType>),
    Other,
}

/// A canvas-space binding: `follower`'s value depends on `via`'s visual.
struct Follow<'a> {
    follower: &'a ClipId,
    via: &'a ClipId,
    at: String,
}

struct Places<'a> {
    data: HashMap<&'a DataSetId, &'a DataSet>,
    clips: HashMap<&'a ClipId, (&'a Clip, TrackKind)>,
    compositions: HashMap<&'a CompositionId, &'a Composition>,
    follows: Vec<Follow<'a>>,
    project: &'a Project,
    shown_by: OnceLock<HashMap<&'a CompositionId, Vec<&'a Clip>>>,
}

/// Checks every data set, then every binding, correction and caption words reference.
pub(crate) fn validate_data(
    project: &Project,
    sources: &HashMap<&SourceId, &MediaSource>,
) -> Result<(), ModelError> {
    if project.data.len() > crate::MAX_DATA_SETS {
        return Err(ModelError::TooManyDataSets {
            found: project.data.len(),
            maximum: crate::MAX_DATA_SETS,
        });
    }
    let mut data = HashMap::with_capacity(project.data.len());
    for set in &project.data {
        if data.insert(&set.id, set).is_some() {
            return Err(ModelError::DuplicateDataSetId(set.id.clone()));
        }
        let invalid = |problem| ModelError::InvalidDataSet {
            data: set.id.clone(),
            problem,
        };
        if let DataAnchor::Source { source_id } = &set.anchor {
            let source = sources
                .get(source_id)
                .ok_or_else(|| invalid(crate::DataProblem::UnknownSource(source_id.clone())))?;
            if !matches!(
                source.kind,
                MediaKind::Video | MediaKind::Audio | MediaKind::Image
            ) {
                return Err(invalid(crate::DataProblem::SourceWithoutMedia(
                    source_id.clone(),
                )));
            }
        }
        set.validate().map_err(invalid)?;
    }
    let mut places = Places {
        data,
        clips: project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .clips
                    .iter()
                    .map(move |clip| (&clip.id, (clip, track.kind)))
            })
            .collect(),
        compositions: project
            .compositions
            .iter()
            .map(|composition| (&composition.id, composition))
            .collect(),
        follows: Vec::new(),
        project,
        shown_by: OnceLock::new(),
    };
    places.walk_timeline(project)?;
    places.walk_compositions(project)?;
    places.walk_sources(project)?;
    places.check_follow_graph()
}

/// The slot of a visited value; effect parameters are resolved by the caller.
const fn slot_of(place: PlaceType) -> Slot {
    match place {
        PlaceType::Point => Slot::Point,
        PlaceType::Vec2 => Slot::Vec2,
        PlaceType::Scalar => Slot::Scalar,
        PlaceType::Effect => Slot::Param(None),
        PlaceType::Vertex => Slot::Vertex,
        PlaceType::Other => Slot::Other,
    }
}

/// Calls `visit` with each data binding of a visual, by property path.
fn visual_bindings<'v>(
    prefix: &str,
    visual: &'v VisualProperties,
    visit: &mut dyn FnMut(&str, &'v DataBinding, PlaceType),
) {
    point_bindings_of(&format!("{prefix}.position"), &visual.position, visit);
    bindings_of(&format!("{prefix}.scale"), &visual.scale, visit);
    if let Some(binding) = visual.rotation_degrees.data() {
        visit(
            &format!("{prefix}.rotation_degrees"),
            binding,
            PlaceType::Scalar,
        );
    }
    if let Some(binding) = visual.opacity.data() {
        visit(&format!("{prefix}.opacity"), binding, PlaceType::Scalar);
    }
}

/// The declared type of a built-in effect's parameter, or `None` for a host effect.
fn param_type(effect: &crate::ClipEffect, name: &str) -> Option<EffectParamType> {
    crate::builtin_effect(&effect.id)
        .and_then(|spec| spec.param(name))
        .map(|param| param.param_type)
}

/// Collects `(path, binding, place)` of every non-constant value a walker reports.
fn collect(
    walk: impl FnOnce(&mut dyn FnMut(&str, Keyed<'_>)),
) -> Vec<(String, DataBinding, PlaceType)> {
    let mut found = Vec::new();
    walk(&mut |at, keyed| match keyed {
        Keyed::Data(binding, place) => found.push((at.to_owned(), binding.clone(), place)),
        Keyed::Path(path) => found.extend(
            path.channels
                .iter()
                .map(|channel| (at.to_owned(), path.vertex(channel), PlaceType::Vertex)),
        ),
        Keyed::Times(..) => {}
    });
    found
}

impl<'a> Places<'a> {
    #[allow(clippy::too_many_lines)]
    fn walk_timeline(&mut self, project: &'a Project) -> Result<(), ModelError> {
        for track in &project.timeline.tracks {
            for clip in &track.clips {
                let owner = DataOwner::Clip(clip.id.clone());
                let mut found = Vec::new();
                visual_bindings("visual", &clip.visual, &mut |at, binding, place| {
                    found.push((at.to_owned(), binding.clone(), place));
                });
                for (index, mask) in clip.masks.iter().enumerate() {
                    found.extend(collect(|visit| {
                        mask.shape.for_each_keyed(
                            &format!("masks[{index}].shape"),
                            &mut |at, keyed| {
                                visit(at, keyed);
                            },
                        );
                        visit_keyed(
                            &format!("masks[{index}].feather"),
                            &mask.feather,
                            &mut |at, keyed| {
                                visit(at, keyed);
                            },
                        );
                    }));
                }
                found.extend(collect(|visit| {
                    visit_keyed("audio.gain", &clip.audio.gain, &mut |at, keyed| {
                        visit(at, keyed);
                    });
                    visit_keyed("audio.pan", &clip.audio.pan, &mut |at, keyed| {
                        visit(at, keyed);
                    });
                }));
                for (at, binding, place) in &found {
                    self.check(
                        &owner,
                        at,
                        Clock::Timeline,
                        slot_of(*place),
                        binding,
                        Some(&clip.id),
                    )?;
                }
                self.check_effects(&owner, "audio.effects", &clip.audio.effects)?;
                if let Some(correction) = &clip.visual.correction {
                    self.check_correction(&owner, clip, &correction.data)?;
                }
            }
            for transition in &track.transitions {
                let owner = DataOwner::Transition {
                    track: track.id.clone(),
                    from: transition.from_clip.clone(),
                    to: transition.to_clip.clone(),
                };
                for (name, value) in &transition.effect.params {
                    let mut found = Vec::new();
                    bindings_of(
                        &format!("effect.params.{name}"),
                        value,
                        &mut |at, binding, place| found.push((at.to_owned(), binding, place)),
                    );
                    for (at, binding, place) in found {
                        let slot = match place {
                            PlaceType::Effect => Slot::Param(param_type(&transition.effect, name)),
                            other => slot_of(other),
                        };
                        self.check(&owner, &at, Clock::Timeline, slot, binding, None)?;
                    }
                }
            }
            let owner = DataOwner::Track(track.id.clone());
            for (at, value) in [
                ("audio.gain", &track.audio.gain),
                ("audio.pan", &track.audio.pan),
            ] {
                if let Some(binding) = value.data() {
                    self.check(&owner, at, Clock::Timeline, Slot::Scalar, binding, None)?;
                }
            }
            self.check_sends(&owner, "audio.sends", &track.audio.sends)?;
            self.check_effects(&owner, "audio.effects", &track.audio.effects)?;
            if let Some(captions) = &track.captions {
                let mut found = collect(|visit| {
                    crate::text_animation::for_each_keyed_animator(
                        &captions.style.animators,
                        "captions.style.animators",
                        &mut |at, keyed| visit(at, keyed),
                    );
                    for (name, patch) in &captions.styles {
                        if let Some(animators) = &patch.animators {
                            crate::text_animation::for_each_keyed_animator(
                                animators,
                                &format!("captions.styles.{name}.animators"),
                                &mut |at, keyed| visit(at, keyed),
                            );
                        }
                    }
                });
                for (at, binding, place) in found.drain(..) {
                    self.check(&owner, &at, Clock::Picture, slot_of(place), &binding, None)?;
                }
                if let Some(words) = &captions.from_words {
                    self.check_words(project, &owner, words)?;
                }
            }
        }
        if let Some(binding) = project.audio.gain.data() {
            self.check(
                &DataOwner::Master,
                "audio.gain",
                Clock::Timeline,
                Slot::Scalar,
                binding,
                None,
            )?;
        }
        self.check_effects(&DataOwner::Master, "audio.effects", &project.audio.effects)?;
        for bus in &project.audio.buses {
            let owner = DataOwner::Bus(bus.id.clone());
            for (at, value) in [("gain", &bus.gain), ("pan", &bus.pan)] {
                if let Some(binding) = value.data() {
                    self.check(&owner, at, Clock::Timeline, Slot::Scalar, binding, None)?;
                }
            }
            self.check_sends(&owner, "sends", &bus.sends)?;
            self.check_effects(&owner, "effects", &bus.effects)?;
        }
        Ok(())
    }

    fn check_effects(
        &mut self,
        owner: &DataOwner,
        at: &str,
        effects: &'a [crate::AudioEffect],
    ) -> Result<(), ModelError> {
        for (index, effect) in effects.iter().enumerate() {
            let mut bound = Vec::new();
            effect.for_each_param(&mut |param| {
                if let Some(binding) = param.value.data() {
                    bound.push((param.path(), binding));
                }
            });
            for (path, binding) in bound {
                let at = format!("{at}[{index}].{path}");
                self.check(owner, &at, Clock::Timeline, Slot::Scalar, binding, None)?;
            }
        }
        Ok(())
    }

    fn check_sends(
        &mut self,
        owner: &DataOwner,
        at: &str,
        sends: &'a [crate::AudioSend],
    ) -> Result<(), ModelError> {
        for (index, send) in sends.iter().enumerate() {
            if let Some(binding) = send.gain.data() {
                let at = format!("{at}[{index}].gain");
                self.check(owner, &at, Clock::Timeline, Slot::Scalar, binding, None)?;
            }
        }
        Ok(())
    }

    fn walk_compositions(&mut self, project: &'a Project) -> Result<(), ModelError> {
        for composition in &project.compositions {
            for node in &composition.nodes {
                let owner = DataOwner::Node {
                    composition: composition.id.clone(),
                    node: node.id.clone(),
                };
                if let NodeOp::Transform { transform, .. } = &node.op
                    && transform.correction.is_some()
                {
                    return Err(ModelError::InvalidDataBinding {
                        owner,
                        at: "transform.correction".to_owned(),
                        problem: BindingProblem::FieldNotApplicable("correction"),
                    });
                }
                let found = collect(|visit| {
                    crate::lint::node_keyed(&node.op, &mut |at, keyed| visit(at, keyed));
                });
                for (at, binding, place) in found {
                    let clock = if at.starts_with("generator.") {
                        Clock::Picture
                    } else {
                        Clock::Composition(composition)
                    };
                    let slot = match place {
                        PlaceType::Effect => Slot::Param(self.node_param_type(&node.op, &at)),
                        other => slot_of(other),
                    };
                    self.check(&owner, &at, clock, slot, &binding, None)?;
                }
            }
        }
        Ok(())
    }

    fn walk_sources(&mut self, project: &'a Project) -> Result<(), ModelError> {
        for source in &project.sources {
            let Some(generator) = &source.generator else {
                continue;
            };
            let owner = DataOwner::Source(source.id.clone());
            let found = collect(|visit| match generator {
                Generator::Shapes { items } => {
                    crate::shapes::for_each_keyed_item(items, "items", &mut |at, keyed| {
                        visit(at, keyed);
                    });
                }
                Generator::Layout { root } => {
                    root.for_each_keyed("root", &mut |at, keyed| visit(at, keyed));
                }
                Generator::Text { style, .. } => crate::text_animation::for_each_keyed_animator(
                    &style.animators,
                    "style.animators",
                    &mut |at, keyed| visit(at, keyed),
                ),
                Generator::Effect { effect } => {
                    crate::lint::effect_keyed(effect, "effect.params", &mut |at, keyed| {
                        visit(at, keyed);
                    });
                }
                Generator::Fill { .. } => {}
            });
            for (at, binding, place) in found {
                let slot = match (place, generator) {
                    (PlaceType::Effect, Generator::Effect { effect }) => Slot::Param(
                        at.strip_prefix("effect.params.")
                            .and_then(|name| param_type(effect, name)),
                    ),
                    _ => slot_of(place),
                };
                self.check(&owner, &at, Clock::Picture, slot, &binding, None)?;
            }
        }
        Ok(())
    }

    /// The type of an effect node's parameter or a group node's control at path `at`.
    fn node_param_type(&self, op: &NodeOp, at: &str) -> Option<EffectParamType> {
        match op {
            NodeOp::Effect { effect, .. } | NodeOp::Transition { effect, .. } => {
                param_type(effect, at.strip_prefix("effect.params.")?)
            }
            NodeOp::Generator {
                generator: Generator::Effect { effect },
                ..
            } => param_type(effect, at.strip_prefix("generator.effect.params.")?),
            NodeOp::Group { composition, .. } => {
                let name = at.strip_prefix("controls.")?;
                let group = self.compositions.get(composition)?;
                let control = group.controls.iter().find(|control| control.name == name)?;
                let target = group.nodes.iter().find(|node| node.id == control.node)?;
                match &target.op {
                    NodeOp::Effect { effect, .. } | NodeOp::Transition { effect, .. } => {
                        param_type(effect, &control.param)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn data_set(
        &self,
        owner: &DataOwner,
        at: &str,
        id: &DataSetId,
    ) -> Result<&'a DataSet, ModelError> {
        self.data
            .get(id)
            .copied()
            .ok_or_else(|| ModelError::InvalidDataBinding {
                owner: owner.clone(),
                at: at.to_owned(),
                problem: BindingProblem::UnknownData,
            })
    }

    /// Checks one binding at `at`; `follower` owns the value, for the canvas dependency graph.
    #[allow(clippy::too_many_lines)]
    fn check(
        &mut self,
        owner: &DataOwner,
        at: &str,
        clock: Clock<'a>,
        slot: Slot,
        binding: &DataBinding,
        follower: Option<&'a ClipId>,
    ) -> Result<(), ModelError> {
        let refuse = |problem| ModelError::InvalidDataBinding {
            owner: owner.clone(),
            at: at.to_owned(),
            problem,
        };
        let set = self.data_set(owner, at, &binding.data)?;
        let kind = set.kind();
        let accepted: &[DataKind] = match slot {
            Slot::Point | Slot::Vec2 | Slot::Param(Some(EffectParamType::Vec2) | None) => {
                &[DataKind::Points, DataKind::Scalars]
            }
            Slot::Scalar | Slot::Param(Some(EffectParamType::Float)) => &[DataKind::Scalars],
            Slot::Vertex => &[DataKind::Points],
            Slot::Param(Some(_)) | Slot::Other => {
                return Err(refuse(BindingProblem::TypeRefusesData));
            }
        };
        if !accepted.contains(&kind) {
            return Err(refuse(BindingProblem::WrongKind(kind)));
        }
        let samples = set
            .values
            .samples()
            .expect("points and scalars are sampled");
        if samples.channel(&binding.channel).is_none() {
            return Err(refuse(BindingProblem::UnknownChannel));
        }
        if !binding.fields_valid() {
            return Err(refuse(BindingProblem::InvalidRemap));
        }
        let points = kind == DataKind::Points;
        if points && binding.remap.is_some() {
            return Err(refuse(BindingProblem::FieldNotApplicable("remap")));
        }
        if !points && binding.offset.is_some() {
            return Err(refuse(BindingProblem::FieldNotApplicable("offset")));
        }
        if !points && binding.space.is_some() {
            return Err(refuse(BindingProblem::FieldNotApplicable("space")));
        }
        if binding.measure == DataMeasure::Extent {
            if !points {
                return Err(refuse(BindingProblem::FieldNotApplicable("measure")));
            }
            if binding.offset.is_some() {
                return Err(refuse(BindingProblem::FieldNotApplicable("offset")));
            }
        }
        let source = match (&set.anchor, clock) {
            (_, Clock::Picture) | (DataAnchor::Timeline, Clock::Composition(_)) => {
                return Err(refuse(BindingProblem::ClockRefusesAnchor));
            }
            (DataAnchor::Timeline, Clock::Timeline) => {
                if binding.via.is_some() {
                    return Err(refuse(BindingProblem::ViaForbidden));
                }
                if binding.space.is_some() {
                    return Err(refuse(BindingProblem::FieldNotApplicable("space")));
                }
                return Ok(());
            }
            (DataAnchor::Source { source_id }, _) => source_id,
        };
        let via = binding
            .via
            .as_ref()
            .ok_or_else(|| refuse(BindingProblem::ViaRequired))?;
        if points && binding.space.is_none() {
            return Err(refuse(BindingProblem::SpaceRequired));
        }
        match (via, clock) {
            (DataVia::Clip(clip), Clock::Timeline) => {
                let (clip, kind) = self
                    .clips
                    .get(clip)
                    .copied()
                    .ok_or_else(|| refuse(BindingProblem::UnknownViaClip))?;
                if &clip.source_id != source {
                    return Err(refuse(BindingProblem::ViaShowsOtherSource));
                }
                if binding.space == Some(DataSpace::Canvas) {
                    if kind != TrackKind::Video {
                        return Err(refuse(BindingProblem::ViaWrongReader));
                    }
                    match follower {
                        Some(follower) if follower == &clip.id => {
                            return Err(refuse(BindingProblem::Cycle));
                        }
                        Some(follower) => self.follows.push(Follow {
                            follower,
                            via: &clip.id,
                            at: at.to_owned(),
                        }),
                        None => {}
                    }
                }
                Ok(())
            }
            (DataVia::Node(node), Clock::Composition(composition)) => {
                let reads = composition
                    .nodes
                    .iter()
                    .find(|candidate| &candidate.id == node);
                match reads.map(|node| &node.op) {
                    Some(NodeOp::Media { source_id, .. }) if source_id != source => {
                        return Err(refuse(BindingProblem::ViaShowsOtherSource));
                    }
                    Some(NodeOp::Media { .. }) => {}
                    Some(NodeOp::Clip {}) => {
                        if let Some(clip) = self
                            .shown_by()
                            .get(&composition.id)
                            .into_iter()
                            .flatten()
                            .find(|clip| &clip.source_id != source)
                        {
                            return Err(refuse(BindingProblem::ClipShowsOtherSource(
                                clip.id.clone(),
                            )));
                        }
                    }
                    _ => return Err(refuse(BindingProblem::InvalidViaNode)),
                }
                if binding.space == Some(DataSpace::Canvas) {
                    return Err(refuse(BindingProblem::FieldNotApplicable("space")));
                }
                Ok(())
            }
            _ => Err(refuse(BindingProblem::ViaWrongReader)),
        }
    }

    fn shown_by(&self) -> &HashMap<&'a CompositionId, Vec<&'a Clip>> {
        self.shown_by
            .get_or_init(|| compute_shown_by(self.project, |_| {}))
    }

    fn check_correction(
        &self,
        owner: &DataOwner,
        clip: &Clip,
        id: &DataSetId,
    ) -> Result<(), ModelError> {
        let at = "visual.correction";
        let set = self.data_set(owner, at, id)?;
        let refuse = |problem| ModelError::InvalidDataBinding {
            owner: owner.clone(),
            at: at.to_owned(),
            problem,
        };
        if set.kind() != DataKind::Similarity {
            return Err(refuse(BindingProblem::WrongKind(set.kind())));
        }
        if set.anchor.source() != Some(&clip.source_id) {
            return Err(refuse(BindingProblem::NotOwnSource));
        }
        Ok(())
    }

    fn check_words(
        &self,
        project: &Project,
        owner: &DataOwner,
        words: &crate::CaptionsFromWords,
    ) -> Result<(), ModelError> {
        let at = "captions.from_words";
        let set = self.data_set(owner, at, &words.data)?;
        let refuse = |problem| ModelError::InvalidDataBinding {
            owner: owner.clone(),
            at: at.to_owned(),
            problem,
        };
        if set.kind() != DataKind::Words {
            return Err(refuse(BindingProblem::WrongKind(set.kind())));
        }
        let track_ok = match (&set.anchor, &words.track) {
            (DataAnchor::Source { .. }, Some(track)) => project
                .timeline
                .tracks
                .iter()
                .any(|candidate| &candidate.id == track && candidate.kind != TrackKind::Caption),
            (DataAnchor::Timeline, None) => true,
            _ => false,
        };
        if !track_ok || words.max_chars == 0 {
            return Err(refuse(BindingProblem::InvalidCaptionTrack));
        }
        Ok(())
    }

    /// Refuses a cycle of canvas-space follows, then a clip that follows more than
    /// [`crate::MAX_FOLLOW_DEPTH`] links deep, naming the first such follow in document order.
    fn check_follow_graph(&self) -> Result<(), ModelError> {
        let graph = FollowGraph::new(&self.follows);
        let (component, depth) = graph.components_and_depths();
        let refuse = |follow: &Follow<'_>, problem| ModelError::InvalidDataBinding {
            owner: DataOwner::Clip(follow.follower.clone()),
            at: follow.at.clone(),
            problem,
        };
        let on_cycle = graph
            .edges
            .iter()
            .position(|&(from, to)| component[from] == component[to]);
        if let Some(at) = on_cycle {
            return Err(refuse(&self.follows[at], BindingProblem::Cycle));
        }
        let too_deep = graph
            .edges
            .iter()
            .position(|&(from, _)| depth[from] > crate::MAX_FOLLOW_DEPTH);
        if let Some(at) = too_deep {
            return Err(refuse(&self.follows[at], BindingProblem::TooDeep));
        }
        Ok(())
    }
}

/// The follows as edges from follower to `via` between dense clip indices, in document order.
struct FollowGraph {
    edges: Vec<(usize, usize)>,
    /// `targets[first[node]..first[node + 1]]` are the clips `node` follows.
    first: Vec<usize>,
    targets: Vec<usize>,
}

impl FollowGraph {
    fn new(follows: &[Follow<'_>]) -> Self {
        let mut nodes: HashMap<&ClipId, usize> = HashMap::new();
        let mut node = |clip| {
            let next = nodes.len();
            *nodes.entry(clip).or_insert(next)
        };
        let edges: Vec<(usize, usize)> = follows
            .iter()
            .map(|follow| (node(follow.follower), node(follow.via)))
            .collect();
        let mut first = vec![0; nodes.len() + 1];
        for &(from, _) in &edges {
            first[from + 1] += 1;
        }
        for at in 1..first.len() {
            first[at] += first[at - 1];
        }
        let mut fill = first.clone();
        let mut targets = vec![0; edges.len()];
        for &(from, to) in &edges {
            targets[fill[from]] = to;
            fill[from] += 1;
        }
        Self {
            edges,
            first,
            targets,
        }
    }

    fn successors(&self, node: usize) -> &[usize] {
        &self.targets[self.first[node]..self.first[node + 1]]
    }

    /// Each clip's strongly connected component and its follow depth, in one iterative Tarjan
    /// pass. A depth is the longest chain of links from the clip and is meaningful only when no
    /// component holds an edge.
    fn components_and_depths(&self) -> (Vec<usize>, Vec<usize>) {
        const UNSEEN: usize = usize::MAX;
        let count = self.first.len() - 1;
        let mut order = vec![UNSEEN; count];
        let mut low = vec![0; count];
        let mut component = vec![UNSEEN; count];
        let mut depth = vec![0_usize; count];
        let mut open = Vec::new();
        let mut calls: Vec<(usize, usize)> = Vec::new();
        let mut visited = 0;
        let mut components = 0;
        for root in 0..count {
            if order[root] != UNSEEN {
                continue;
            }
            order[root] = visited;
            low[root] = visited;
            visited += 1;
            open.push(root);
            calls.push((root, 0));
            while let Some((node, next)) = calls.last_mut() {
                let node = *node;
                if let Some(&target) = self.successors(node).get(*next) {
                    *next += 1;
                    if order[target] == UNSEEN {
                        order[target] = visited;
                        low[target] = visited;
                        visited += 1;
                        open.push(target);
                        calls.push((target, 0));
                    } else if component[target] == UNSEEN {
                        low[node] = low[node].min(order[target]);
                    }
                    continue;
                }
                calls.pop();
                if let Some(&(parent, _)) = calls.last() {
                    low[parent] = low[parent].min(low[node]);
                }
                depth[node] = self
                    .successors(node)
                    .iter()
                    .map(|&target| depth[target].saturating_add(1))
                    .max()
                    .unwrap_or(0);
                if low[node] == order[node] {
                    while let Some(member) = open.pop() {
                        component[member] = components;
                        if member == node {
                            break;
                        }
                    }
                    components += 1;
                }
            }
        }
        (component, depth)
    }
}

pub(crate) fn compute_shown_by(
    project: &Project,
    mut on_extend: impl FnMut(usize),
) -> HashMap<&CompositionId, Vec<&Clip>> {
    let clips: Vec<&Clip> = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .collect();
    let count = project.compositions.len();
    let comp_index: HashMap<&CompositionId, usize> = project
        .compositions
        .iter()
        .enumerate()
        .map(|(index, composition)| (&composition.id, index))
        .collect();
    let targets: Vec<Vec<usize>> = project
        .compositions
        .iter()
        .map(|composition| {
            let mut children: Vec<usize> = composition
                .nodes
                .iter()
                .filter_map(|node| match &node.op {
                    NodeOp::Group { composition, .. } => comp_index.get(composition).copied(),
                    _ => None,
                })
                .collect();
            children.sort_unstable();
            children.dedup();
            children
        })
        .collect();
    let mut shown: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); count];
    let mut queue = VecDeque::new();
    let mut queued = vec![false; count];
    for (index, clip) in clips.iter().enumerate() {
        if let Some(composition) = &clip.composition
            && let Some(&target) = comp_index.get(&composition.id)
        {
            shown[target].insert(index);
            if !queued[target] {
                queued[target] = true;
                queue.push_back(target);
            }
        }
    }
    while let Some(parent) = queue.pop_front() {
        queued[parent] = false;
        for &child in &targets[parent] {
            if child == parent {
                continue;
            }
            let (outer, inner) = if parent < child {
                let (left, right) = shown.split_at_mut(child);
                (&left[parent], &mut right[0])
            } else {
                let (left, right) = shown.split_at_mut(parent);
                (&right[0], &mut left[child])
            };
            on_extend(outer.len());
            let before = inner.len();
            inner.extend(outer.iter().copied());
            if inner.len() > before && !queued[child] {
                queued[child] = true;
                queue.push_back(child);
            }
        }
    }
    project
        .compositions
        .iter()
        .zip(shown)
        .filter(|(_, indices)| !indices.is_empty())
        .map(|(composition, indices)| {
            (
                &composition.id,
                indices.into_iter().map(|index| clips[index]).collect(),
            )
        })
        .collect()
}
