//! Composition graphs resolved into the steps that draw their output.
//!
//! A composition is compiled once, when the index is built. Nodes reachable from the output are
//! put in dependency order, bypassed nodes are replaced by their pass-through input, and group
//! nodes and composition-source media nodes are inlined (the latter shifted by the node's start).
//! A time offset node's input is planned once more, shifted by the node's offset. The result
//! equals the flattened graph, so evaluating a frame only samples step settings.
//!
//! Inlining copies settings per step. Validation bounds the step count ([`MAX_INLINED_NODES`])
//! and the planner bounds total plan size ([`MAX_PLAN_BYTES`]).

use alpha2_media::SourceId;
use alpha2_model::{
    Animated, AnimatedPoint, ClipBlendMode, ClipEffect, Composition, CompositionId,
    CompositionReads, EffectValue, Generator, Keyframe, MAX_COMPOSITION_DEPTH, MAX_INLINED_NODES,
    MatteMode, MediaKind, MediaSource, NodeId, NodeOp, NodeTimeMap, Paint, ShapeMask,
    VisualProperties,
};
use alpha2_time::MediaTime;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::{GeneratorPlan, ImagePicture};

/// Most bytes all compiled composition plans of one project may hold together, estimated per
/// [`Step`] (node path plus settings heap). Past this none draws ([`PlanError::TooLarge`]).
pub const MAX_PLAN_BYTES: u64 = 256 * 1024 * 1024;

/// A composition's output, drawn by steps in dependency order.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositionPlan {
    /// The composition.
    pub id: CompositionId,
    /// Steps in dependency order; each step's inputs are earlier steps.
    pub steps: Vec<Step>,
    /// The step whose image is the composition's picture.
    pub output: usize,
    /// Every `media` node of the compositions the steps come from, drawn or not, by inlined path,
    /// with its start: what a value bound to data reads through.
    pub media: Vec<(String, MediaTime)>,
    /// The time maps of the nodes in `media` that have one, by the same path.
    pub media_time_maps: Vec<(String, Arc<NodeTimeMap>)>,
    /// The runs of steps a time-mapped media node draws a composition source as, each before
    /// the runs inside it.
    pub mapped: Vec<MappedSteps>,
    /// Every `clip` node of the compositions the steps come from, drawn or not, by inlined path.
    pub clip_nodes: Vec<String>,
}

/// A node a value bound to data reads through, found beside a step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Reader<'a> {
    Media(MediaClock<'a>),
    Clip { shown: bool },
}

/// Steps drawn through a media node that shows a composition source through a time map.
#[derive(Clone, Debug, PartialEq)]
pub struct MappedSteps {
    /// The steps.
    pub steps: std::ops::Range<usize>,
    /// The innermost run around this one, by index in [`CompositionPlan::mapped`].
    pub outer: Option<usize>,
    /// Added to the time the outer run names (the plan's time without one) to give the time
    /// the map reads.
    pub shift: MediaTime,
    /// The node's time map.
    pub time_map: Arc<NodeTimeMap>,
}

impl CompositionPlan {
    /// The effect, transition and generator effect invocations the steps run, in step order.
    pub fn effects(&self) -> impl Iterator<Item = &ClipEffect> {
        self.steps.iter().filter_map(|step| match &step.op {
            StepOp::Effect { effect, .. }
            | StepOp::Transition { effect, .. }
            | StepOp::Generator {
                generator: Generator::Effect { effect },
                ..
            } => Some(effect),
            _ => None,
        })
    }

    /// The start of the `media` node `via` beside step `step`, found as the node of that id in
    /// the same inlined composition, past the ids of the time offset nodes the step is read
    /// through.
    #[must_use]
    pub fn media_start(&self, step: usize, via: &alpha2_model::NodeId) -> Option<MediaTime> {
        match self.reader_node(step, via)? {
            (_, Some(start)) => Some(start),
            (_, None) => None,
        }
    }

    /// How the source time of the `media` node `via` beside step `step` follows the time it is
    /// read at, found as [`Self::media_start`] finds the node.
    #[must_use]
    pub fn media_clock(&self, step: usize, via: &alpha2_model::NodeId) -> Option<MediaClock<'_>> {
        match self.reader(step, via)? {
            Reader::Media(clock) => Some(clock),
            Reader::Clip { .. } => None,
        }
    }

    pub(crate) fn reader(&self, step: usize, via: &alpha2_model::NodeId) -> Option<Reader<'_>> {
        let (path, start) = self.reader_node(step, via)?;
        let Some(start) = start else {
            let step_path = self.steps[step].node.as_str();
            return Some(Reader::Clip {
                shown: !self.inside_media(step_path),
            });
        };
        Some(Reader::Media(
            self.media_time_maps
                .iter()
                .find(|(node, _)| node == path)
                .map_or(MediaClock::Start(start), |(_, map)| MediaClock::Map(map)),
        ))
    }

    /// The media or clip node `via` beside step `step`, with a media node's start.
    fn reader_node(
        &self,
        step: usize,
        via: &alpha2_model::NodeId,
    ) -> Option<(&str, Option<MediaTime>)> {
        let path = self.steps.get(step)?.node.as_str();
        let mut prefix = path.rfind('/').map_or("", |slash| &path[..=slash]);
        loop {
            let named = |node: &str| node.strip_prefix(prefix) == Some(via.as_str());
            let found = self
                .media
                .iter()
                .find(|(node, _)| named(node))
                .map(|(node, start)| (node.as_str(), Some(*start)))
                .or_else(|| {
                    self.clip_nodes
                        .iter()
                        .find(|node| named(node))
                        .map(|node| (node.as_str(), None))
                });
            if found.is_some() {
                return found;
            }
            let outer = prefix.strip_suffix('/')?;
            prefix = outer.rfind('/').map_or("", |slash| &outer[..=slash]);
        }
    }

    /// Whether `path` is drawn through a media node, so inside a composition source.
    fn inside_media(&self, path: &str) -> bool {
        path.match_indices('/').any(|(slash, _)| {
            let prefix = &path[..slash];
            self.media.iter().any(|(node, _)| node == prefix)
        })
    }

    /// The time step `step`'s settings are sampled at when the plan is drawn at `time`: through
    /// the time maps of the runs it lies in, outermost first, then plus its offset.
    #[must_use]
    pub fn step_time(&self, step: usize, time: MediaTime) -> MediaTime {
        let Some(offset) = self.steps.get(step).map(|step| step.offset) else {
            return time;
        };
        let mut run = self
            .mapped
            .partition_point(|run| run.steps.start <= step)
            .checked_sub(1);
        while let Some(index) = run {
            if self.mapped[index].steps.contains(&step) {
                break;
            }
            run = self.mapped[index].outer;
        }
        let mapped = run.map_or(time, |run| self.run_time(run, time));
        MediaTime(mapped.ticks().saturating_add(offset.ticks()))
    }

    fn run_time(&self, run: usize, time: MediaTime) -> MediaTime {
        let run = &self.mapped[run];
        let outer = run.outer.map_or(time, |outer| self.run_time(outer, time));
        MediaClock::Map(&run.time_map)
            .source_time(MediaTime(outer.ticks().saturating_add(run.shift.ticks())))
    }

    /// Whether a step draws the picture of the clip showing the plan at the frame's own time.
    #[must_use]
    pub fn uses_clip(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step.op, StepOp::Clip))
    }

    /// Whether a step draws the picture of the clip showing the plan, at the frame's own time
    /// or at another.
    #[must_use]
    pub fn draws_clip(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step.op, StepOp::Clip | StepOp::ShiftedClip { .. }))
    }

    /// The steps that draw the clip showing the plan at another time, with their shifts.
    pub fn shifted_clips(&self) -> impl Iterator<Item = (usize, MediaTime)> + '_ {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| match step.op {
                StepOp::ShiftedClip { shift } => Some((index, shift)),
                _ => None,
            })
    }
}

/// One node of a composition, with its inputs resolved to earlier steps.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The node path: ids of the group, media and time offset nodes it is drawn through, then
    /// its own, joined by `/`.
    pub node: NodeId,
    /// What it draws.
    pub op: StepOp,
    /// Added to the plan's time to sample this step: the starts of the media nodes inlined
    /// through and the offsets of the time offset nodes it is read through. In a run of
    /// [`CompositionPlan::mapped`], added to the time the innermost run's map names instead.
    pub offset: MediaTime,
}

impl Step {
    /// The time this step's settings are sampled at when the plan is drawn at `time`, for a
    /// step outside every mapped run; [`CompositionPlan::step_time`] answers for any step.
    #[must_use]
    pub fn time(&self, time: MediaTime) -> MediaTime {
        MediaTime(time.ticks().saturating_add(self.offset.ticks()))
    }
}

/// How the source time a `media` node shows follows the composition time it is drawn at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaClock<'a> {
    /// The node's start plus the time.
    Start(MediaTime),
    /// What the node's time map names at the time.
    Map(&'a NodeTimeMap),
}

impl MediaClock<'_> {
    /// The source time shown at composition time `time`.
    #[must_use]
    pub fn source_time(self, time: MediaTime) -> MediaTime {
        match self {
            Self::Start(start) => MediaTime(start.ticks().saturating_add(time.ticks())),
            Self::Map(map) => {
                let curve = crate::TimeCurve {
                    keys: &map.keyframes,
                    before: map.before,
                    after: map.after,
                };
                MediaTime(curve.shown(time.ticks()).unwrap_or(0).max(0))
            }
        }
    }
}

/// The operation of a [`Step`]. Inputs are indices of earlier steps.
#[derive(Clone, Debug, PartialEq)]
pub enum StepOp {
    /// The picture of the clip showing the composition.
    Clip,
    /// The picture of the clip showing the composition as time offset nodes read it: the clip
    /// at the timeline time `shift` of composition time away
    /// ([`alpha2_model::TimeScale::shifted_time`]), transparent outside the clip.
    ShiftedClip {
        /// The offsets it is read through, added; never zero.
        shift: MediaTime,
    },
    /// A host-supplied source at `start` plus the composition time.
    Media {
        /// The source.
        source_id: SourceId,
        /// Source time at composition time zero.
        start: MediaTime,
        /// What the step shows between two frames of the source; `Hold` for a source without
        /// frames.
        frame_interpolation: alpha2_model::FrameInterpolation,
        /// The node's time map, in place of `start`.
        time_map: Option<Arc<NodeTimeMap>>,
    },
    /// A picture the engine draws (a generator node, or a media node naming a generated source).
    Generator {
        /// What it draws.
        generator: Generator,
        /// Picture time at composition time zero: a media node's start, zero for a generator node.
        start: MediaTime,
        /// Planned tree for a shapes or layout generator.
        plan: Option<Arc<GeneratorPlan>>,
        /// A media node's time map, in place of `start`.
        time_map: Option<Arc<NodeTimeMap>>,
        /// The steps a layout's image boxes show, by input name, in name order.
        inputs: Vec<(String, usize)>,
    },
    /// A registered effect.
    Effect {
        /// The processed image.
        input: usize,
        /// Additional named inputs, in name order.
        inputs: Vec<(String, usize)>,
        /// The effect.
        effect: ClipEffect,
    },
    /// A registered transition at an explicit progress.
    Transition {
        /// The image at progress zero.
        from: usize,
        /// The image at progress one.
        to: usize,
        /// The transition.
        effect: ClipEffect,
        /// Progress in `0..=1`.
        progress: Animated<f32>,
    },
    /// The input placed by a transform.
    Transform {
        /// The placed image.
        input: usize,
        /// The transform.
        transform: VisualProperties,
        /// Whether its motion is averaged over the frame's shutter.
        motion_blur: bool,
    },
    /// Layers composited over transparency, bottom first.
    Merge {
        /// The layers.
        layers: Vec<StepLayer>,
    },
    /// The input kept where a second image says.
    Matte {
        /// The kept image.
        input: usize,
        /// The coverage image.
        matte: usize,
        /// Which property of the coverage image counts.
        mode: MatteMode,
    },
    /// The backdrop replaced by the input by `k = opacity x mask alpha`.
    KeyMix {
        /// The replaced picture.
        backdrop: usize,
        /// The picture replacing it.
        input: usize,
        /// The coverage image; `None` covers everywhere.
        mask: Option<usize>,
        /// Scales the coverage, in `0..=1`.
        opacity: Animated<f32>,
    },
    /// The input kept inside shapes.
    ShapeMask {
        /// The masked image.
        input: usize,
        /// The shapes.
        masks: Vec<ShapeMask>,
    },
}

impl StepOp {
    /// How a media or generator step's picture time follows the time it is drawn at; `None`
    /// for the other steps.
    #[must_use]
    pub fn clock(&self) -> Option<MediaClock<'_>> {
        match self {
            Self::Media {
                start, time_map, ..
            }
            | Self::Generator {
                start, time_map, ..
            } => Some(
                time_map
                    .as_deref()
                    .map_or(MediaClock::Start(*start), MediaClock::Map),
            ),
            _ => None,
        }
    }
}

/// One layer of a [`StepOp::Merge`].
#[derive(Clone, Debug, PartialEq)]
pub struct StepLayer {
    /// The layer's image.
    pub input: usize,
    /// Its blend mode.
    pub blend_mode: ClipBlendMode,
    /// Its opacity.
    pub opacity: Animated<f32>,
}

/// Why a composition's output cannot be drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// The composition selects no output.
    NoOutput,
    /// A node the output needs has an unconnected input.
    MissingInput {
        /// The node.
        node: NodeId,
        /// `input`, `from`, `to`, `matte`, `layers[i]`, `inputs[i]` or `inputs.<name>`.
        input: String,
    },
    /// A group input read where no group node feeds it, or through a time offset node.
    UnboundGroupInput {
        /// The node.
        node: NodeId,
    },
    /// A clip node in a composition drawn as a source, which shows no clip.
    ClipWithoutClip {
        /// The node.
        node: NodeId,
    },
    /// Compositions and time offsets nest deeper than [`alpha2_model::MAX_COMPOSITION_DEPTH`]
    /// (unvalidated only).
    NestedTooDeep {
        /// The node.
        node: NodeId,
    },
    /// More than [`alpha2_model::MAX_INLINED_NODES`] steps, or the project's plans exceed
    /// [`MAX_PLAN_BYTES`].
    TooLarge,
}

/// Remaining plan bytes, shared by all plans of one project.
#[derive(Debug)]
pub(crate) struct PlanBudget {
    left: u64,
    exceeded: bool,
}

impl PlanBudget {
    pub(crate) const fn new(bytes: u64) -> Self {
        Self {
            left: bytes,
            exceeded: false,
        }
    }

    /// Whether a plan needed more than was left.
    pub(crate) const fn exceeded(&self) -> bool {
        self.exceeded
    }
}

/// A project's compositions and sources by ID, and what each composition reads.
pub(crate) struct Lookup<'a> {
    compositions: HashMap<&'a CompositionId, &'a Composition>,
    sources: HashMap<&'a SourceId, &'a MediaSource>,
    reads: CompositionReads<'a>,
    /// The project canvas in pixels.
    canvas: (u32, u32),
}

impl<'a> Lookup<'a> {
    pub(crate) fn new(
        compositions: &'a [Composition],
        sources: &'a [MediaSource],
        canvas: (u32, u32),
    ) -> Self {
        let compositions = compositions
            .iter()
            .map(|composition| (&composition.id, composition))
            .collect();
        let reads = CompositionReads::new(&compositions);
        Self {
            compositions,
            sources: sources.iter().map(|source| (&source.id, source)).collect(),
            reads,
            canvas,
        }
    }

    /// What each composition reads.
    pub(crate) const fn reads(&self) -> &CompositionReads<'a> {
        &self.reads
    }
}

/// Compiles `composition`'s output into steps as a clip's composition, where clip nodes draw the
/// clip's picture. `compositions` resolves group nodes and `sources` resolves media nodes.
///
/// The project must be valid ([`alpha2_model::Project::validate`]).
///
/// # Errors
/// Returns [`PlanError`] when there is no output, a needed input is unconnected, or the plan
/// nests too deep or grows past [`MAX_PLAN_BYTES`].
pub fn plan_composition(
    composition: &Composition,
    compositions: &[Composition],
    sources: &[MediaSource],
    canvas: (u32, u32),
) -> Result<CompositionPlan, PlanError> {
    plan(
        composition,
        &Lookup::new(compositions, sources, canvas),
        true,
        &mut PlanBudget::new(MAX_PLAN_BYTES),
    )
}

/// [`plan_composition`] drawing from a shared `budget`.
pub(crate) fn plan_composition_within(
    composition: &Composition,
    lookup: &Lookup<'_>,
    budget: &mut PlanBudget,
) -> Result<CompositionPlan, PlanError> {
    plan(composition, lookup, true, budget)
}

/// Compiles `composition` as a composition source. Like [`plan_composition`], but clip nodes and
/// group inputs are errors because nothing feeds them.
///
/// # Errors
/// Returns [`PlanError`] as [`plan_composition`] does, and for a needed clip node or group input.
pub fn plan_source_composition(
    composition: &Composition,
    compositions: &[Composition],
    sources: &[MediaSource],
    canvas: (u32, u32),
) -> Result<CompositionPlan, PlanError> {
    plan(
        composition,
        &Lookup::new(compositions, sources, canvas),
        false,
        &mut PlanBudget::new(MAX_PLAN_BYTES),
    )
}

/// [`plan_source_composition`] drawing from a shared `budget`.
pub(crate) fn plan_source_composition_within(
    composition: &Composition,
    lookup: &Lookup<'_>,
    budget: &mut PlanBudget,
) -> Result<CompositionPlan, PlanError> {
    plan(composition, lookup, false, budget)
}

fn plan<'a>(
    composition: &'a Composition,
    lookup: &Lookup<'a>,
    clip_allowed: bool,
    budget: &mut PlanBudget,
) -> Result<CompositionPlan, PlanError> {
    let mut planner = Planner {
        lookup,
        steps: Vec::new(),
        media: Vec::new(),
        media_time_maps: Vec::new(),
        mapped: Vec::new(),
        clip_nodes: Vec::new(),
        budget,
    };
    let scope = Scope {
        composition,
        inputs: Vec::new(),
        controls: HashMap::new(),
        offset: MediaTime::ZERO,
        prefix: String::new(),
        clip_allowed,
        group_inputs_bound: false,
        depth: 1,
        shift: MediaTime::ZERO,
        run: None,
    };
    let output = planner.output(&scope)?;
    Ok(CompositionPlan {
        id: composition.id.clone(),
        steps: planner.steps,
        output,
        media: planner.media,
        media_time_maps: planner.media_time_maps,
        mapped: planner.mapped,
        clip_nodes: planner.clip_nodes,
    })
}

/// One composition as it is being drawn: inline in another, or on its own.
struct Scope<'a> {
    composition: &'a Composition,
    /// The step each group input reads, if the composition reads it.
    inputs: Vec<Option<usize>>,
    /// Values its group node sets, by node and parameter.
    controls: HashMap<(&'a NodeId, &'a str), &'a Animated<EffectValue>>,
    /// Added to the plan's time for its steps.
    offset: MediaTime,
    /// Prepended to its node ids in the steps.
    prefix: String,
    /// Whether a clip node draws the clip's picture here.
    clip_allowed: bool,
    /// Whether a group node feeds its group inputs.
    group_inputs_bound: bool,
    /// Nesting depth, one for the plan's own composition.
    depth: usize,
    shift: MediaTime,
    run: Option<usize>,
}

struct Planner<'a, 'b> {
    lookup: &'b Lookup<'a>,
    steps: Vec<Step>,
    media: Vec<(String, MediaTime)>,
    media_time_maps: Vec<(String, Arc<NodeTimeMap>)>,
    mapped: Vec<MappedSteps>,
    clip_nodes: Vec<String>,
    budget: &'b mut PlanBudget,
}

impl<'a> Planner<'a, '_> {
    /// The step drawing `scope`'s output.
    fn output(&mut self, scope: &Scope<'a>) -> Result<usize, PlanError> {
        let output = scope
            .composition
            .output
            .as_ref()
            .ok_or(PlanError::NoOutput)?;
        for node in &scope.composition.nodes {
            if let NodeOp::Clip {} = &node.op {
                self.clip_nodes.push(format!("{}{}", scope.prefix, node.id));
            }
            if let NodeOp::Media {
                start, time_map, ..
            } = &node.op
            {
                let path = format!("{}{}", scope.prefix, node.id);
                if let Some(map) = time_map {
                    self.media_time_maps
                        .push((path.clone(), Arc::new(map.clone())));
                }
                self.media.push((path, *start));
            }
        }
        let nodes: HashMap<&NodeId, &'a alpha2_model::CompositionNode> = scope
            .composition
            .nodes
            .iter()
            .map(|node| (&node.id, node))
            .collect();
        self.resolve(scope, &nodes, output)
    }

    /// The step drawing node `id` of `scope`, planning its dependencies first.
    ///
    /// The walk is iterative so a long chain cannot exhaust the stack. Nesting recurses at most
    /// [`alpha2_model::MAX_COMPOSITION_DEPTH`] deep, and the planner enforces both limits even
    /// for unvalidated projects.
    fn resolve(
        &mut self,
        scope: &Scope<'a>,
        nodes: &HashMap<&NodeId, &'a alpha2_model::CompositionNode>,
        id: &'a NodeId,
    ) -> Result<usize, PlanError> {
        let mut done: HashMap<&NodeId, usize> = HashMap::new();
        // Each entry is a node whose needed inputs are pushed before it is revisited.
        let mut pending = vec![(id, false)];
        while let Some((current, expanded)) = pending.pop() {
            if done.contains_key(current) {
                continue;
            }
            let node = nodes[current];
            let needed = needed_inputs(self.lookup.reads(), &scope.prefix, node)?;
            if !expanded {
                pending.push((current, true));
                let in_this_scope = if shifts(node) { &[][..] } else { &needed[..] };
                pending.extend(
                    in_this_scope
                        .iter()
                        .rev()
                        .filter(|input| !done.contains_key(**input))
                        .map(|input| (*input, false)),
                );
                continue;
            }
            let step = if node.bypass {
                done[needed[0]]
            } else {
                self.node_step(scope, nodes, node, &done)?
            };
            done.insert(current, step);
        }
        Ok(done[id])
    }

    fn generator_step(
        &self,
        generator: &Generator,
        start: MediaTime,
        time_map: Option<Arc<NodeTimeMap>>,
    ) -> StepOp {
        generator_step(
            generator.clone(),
            (start, time_map),
            (Vec::new(), &BTreeMap::new()),
            self.lookup.canvas,
        )
    }

    fn image_picture(
        &self,
        nodes: &HashMap<&NodeId, &'a alpha2_model::CompositionNode>,
        id: &NodeId,
    ) -> ImagePicture {
        let canvas = self.lookup.canvas;
        let recorded = match nodes.get(id).map(|node| &node.op) {
            Some(NodeOp::Media { source_id, .. }) => self
                .lookup
                .sources
                .get(source_id)
                .filter(|source| matches!(source.kind, MediaKind::Video | MediaKind::Image))
                .and_then(|source| source.fingerprint.as_ref())
                .and_then(|fingerprint| fingerprint.streams.as_ref())
                .and_then(|streams| streams.video.as_ref())
                .filter(|video| video.width > 0 && video.height > 0)
                .map(|video| (video.width, video.height)),
            _ => None,
        };
        recorded.map_or_else(
            || ImagePicture::canvas(canvas),
            |size| ImagePicture {
                size,
                share: crate::contained_picture(
                    size,
                    f64::from(canvas.0) / f64::from(canvas.1.max(1)),
                ),
            },
        )
    }

    #[expect(clippy::too_many_lines, reason = "one arm per node operation")]
    fn node_step(
        &mut self,
        scope: &Scope<'a>,
        nodes: &HashMap<&NodeId, &'a alpha2_model::CompositionNode>,
        node: &'a alpha2_model::CompositionNode,
        done: &HashMap<&NodeId, usize>,
    ) -> Result<usize, PlanError> {
        let at = |input: &Option<NodeId>| {
            input
                .as_ref()
                .map(|id| done[id])
                .expect("needed inputs are connected and planned")
        };
        let id = || scoped(&scope.prefix, &node.id);
        let op = match &node.op {
            NodeOp::Clip {} => {
                if !scope.clip_allowed {
                    return Err(PlanError::ClipWithoutClip { node: id() });
                }
                if scope.shift == MediaTime::ZERO {
                    StepOp::Clip
                } else {
                    StepOp::ShiftedClip { shift: scope.shift }
                }
            }
            NodeOp::GroupInput { index } => {
                // Validation keeps the index within the composition's ports.
                return usize::try_from(*index)
                    .ok()
                    .and_then(|index| scope.inputs.get(index).copied().flatten())
                    .filter(|_| scope.group_inputs_bound)
                    .ok_or_else(|| PlanError::UnboundGroupInput { node: id() });
            }
            NodeOp::TimeOffset { input, offset } => {
                let input = input.as_ref().expect("needed inputs are connected");
                return self.shifted(scope, nodes, &id(), input, *offset);
            }
            NodeOp::Group {
                composition,
                inputs,
                controls,
            } => {
                // Only the ports its composition reads are needed, and planned.
                let reads = self.lookup.reads();
                let inputs = inputs
                    .iter()
                    .enumerate()
                    .map(|(port, input)| reads.reads_port(composition, port).then(|| at(input)))
                    .collect();
                return self.group(scope, &id(), composition, inputs, controls);
            }
            NodeOp::Media {
                source_id,
                start,
                frame_interpolation,
                time_map,
            } => {
                let source = self.lookup.sources.get(source_id).copied();
                if let Some(composition) = source.and_then(|source| source.composition.as_ref()) {
                    return match time_map {
                        Some(map) => self.mapped_composition_source(scope, &id(), composition, map),
                        None => self.composition_source(scope, &id(), composition, *start),
                    };
                }
                let generator = source
                    .filter(|source| source.kind == MediaKind::Generated)
                    .and_then(|source| source.generator.as_ref());
                let time_map = time_map.as_ref().map(|map| Arc::new(map.clone()));
                match generator {
                    Some(generator) => self.generator_step(generator, *start, time_map),
                    None => StepOp::Media {
                        source_id: source_id.clone(),
                        start: *start,
                        frame_interpolation: source
                            .filter(|source| source.kind == MediaKind::Video)
                            .map_or(alpha2_model::FrameInterpolation::Hold, |_| {
                                *frame_interpolation
                            }),
                        time_map,
                    },
                }
            }
            NodeOp::Generator { generator, inputs } => {
                let shown = generator.image_inputs();
                let shown = inputs
                    .iter()
                    .filter(|(name, _)| shown.contains(name.as_str()))
                    .collect::<Vec<_>>();
                let pictures = shown
                    .iter()
                    .map(|(name, input)| {
                        let input = input.as_ref().expect("needed inputs are connected");
                        ((*name).clone(), self.image_picture(nodes, input))
                    })
                    .collect();
                let steps = shown
                    .into_iter()
                    .map(|(name, input)| (name.clone(), at(input)))
                    .collect();
                generator_step(
                    generator.clone(),
                    (MediaTime::ZERO, None),
                    (steps, &pictures),
                    self.lookup.canvas,
                )
            }
            NodeOp::Effect {
                input,
                inputs,
                effect,
            } => StepOp::Effect {
                input: at(input),
                inputs: named_steps(inputs, &at),
                effect: controlled(scope, &node.id, effect),
            },
            NodeOp::Transition {
                from,
                to,
                effect,
                progress,
            } => StepOp::Transition {
                from: at(from),
                to: at(to),
                effect: controlled(scope, &node.id, effect),
                progress: progress.clone(),
            },
            NodeOp::Transform {
                input,
                transform,
                motion_blur,
            } => StepOp::Transform {
                input: at(input),
                transform: transform.clone(),
                motion_blur: *motion_blur,
            },
            NodeOp::Merge { layers } => StepOp::Merge {
                layers: layers
                    .iter()
                    .map(|layer| StepLayer {
                        input: at(&layer.input),
                        blend_mode: layer.blend_mode,
                        opacity: layer.opacity.clone(),
                    })
                    .collect(),
            },
            NodeOp::Matte { input, matte, mode } => StepOp::Matte {
                input: at(input),
                matte: at(matte),
                mode: *mode,
            },
            NodeOp::ShapeMask { input, masks } => StepOp::ShapeMask {
                input: at(input),
                masks: masks.clone(),
            },
            NodeOp::KeyMix {
                backdrop,
                input,
                mask,
                opacity,
            } => StepOp::KeyMix {
                backdrop: at(backdrop),
                input: at(input),
                mask: mask.as_ref().map(|id| done[id]),
                opacity: opacity.clone(),
            },
        };
        self.push(Step {
            node: id(),
            op,
            offset: scope.offset,
        })
    }

    /// Adds `step`, enforcing [`MAX_INLINED_NODES`] and the byte budget.
    fn push(&mut self, step: Step) -> Result<usize, PlanError> {
        if self.steps.len() >= MAX_INLINED_NODES {
            return Err(PlanError::TooLarge);
        }
        let bytes = step_bytes(&step);
        if bytes > self.budget.left {
            self.budget.exceeded = true;
            return Err(PlanError::TooLarge);
        }
        self.budget.left -= bytes;
        self.steps.push(step);
        Ok(self.steps.len() - 1)
    }

    fn shifted(
        &mut self,
        scope: &Scope<'a>,
        nodes: &HashMap<&NodeId, &'a alpha2_model::CompositionNode>,
        node: &NodeId,
        input: &'a NodeId,
        offset: MediaTime,
    ) -> Result<usize, PlanError> {
        let depth = nested(scope, node)?;
        let shifted = Scope {
            composition: scope.composition,
            inputs: Vec::new(),
            controls: scope.controls.clone(),
            offset: MediaTime(scope.offset.ticks().saturating_add(offset.ticks())),
            prefix: format!("{node}/"),
            clip_allowed: scope.clip_allowed,
            group_inputs_bound: false,
            depth,
            shift: MediaTime(scope.shift.ticks().saturating_add(offset.ticks())),
            run: scope.run,
        };
        self.resolve(&shifted, nodes, input)
    }

    /// Inlines a group node's composition with its inputs and controls applied.
    fn group(
        &mut self,
        scope: &Scope<'a>,
        node: &NodeId,
        composition: &CompositionId,
        inputs: Vec<Option<usize>>,
        controls: &'a std::collections::BTreeMap<String, Animated<EffectValue>>,
    ) -> Result<usize, PlanError> {
        let target = self.composition(composition);
        let depth = nested(scope, node)?;
        let controls = target
            .controls
            .iter()
            .filter_map(|control| {
                controls
                    .get(&control.name)
                    .map(|value| ((&control.node, control.param.as_str()), value))
            })
            .collect();
        self.output(&Scope {
            composition: target,
            inputs,
            controls,
            offset: scope.offset,
            prefix: format!("{node}/"),
            clip_allowed: scope.clip_allowed,
            group_inputs_bound: true,
            depth,
            shift: scope.shift,
            run: scope.run,
        })
    }

    /// Inlines a media node's composition source, shifted by `start`.
    fn composition_source(
        &mut self,
        scope: &Scope<'a>,
        node: &NodeId,
        composition: &CompositionId,
        start: MediaTime,
    ) -> Result<usize, PlanError> {
        let depth = nested(scope, node)?;
        self.output(&Scope {
            composition: self.composition(composition),
            inputs: Vec::new(),
            controls: HashMap::new(),
            offset: MediaTime(scope.offset.ticks().saturating_add(start.ticks())),
            prefix: format!("{node}/"),
            clip_allowed: false,
            group_inputs_bound: false,
            depth,
            shift: scope.shift,
            run: scope.run,
        })
    }

    /// Inlines a media node's composition source as a run read through `map`.
    fn mapped_composition_source(
        &mut self,
        scope: &Scope<'a>,
        node: &NodeId,
        composition: &CompositionId,
        map: &NodeTimeMap,
    ) -> Result<usize, PlanError> {
        let depth = nested(scope, node)?;
        let run = MappedSteps {
            steps: self.steps.len()..self.steps.len(),
            outer: scope.run,
            shift: scope.offset,
            time_map: Arc::new(map.clone()),
        };
        let bytes =
            u64::try_from(size_of::<MappedSteps>() + time_map_bytes(Some(map))).unwrap_or(u64::MAX);
        if bytes > self.budget.left {
            self.budget.exceeded = true;
            return Err(PlanError::TooLarge);
        }
        self.budget.left -= bytes;
        let index = self.mapped.len();
        self.mapped.push(run);
        let output = self.output(&Scope {
            composition: self.composition(composition),
            inputs: Vec::new(),
            controls: HashMap::new(),
            offset: MediaTime::ZERO,
            prefix: format!("{node}/"),
            clip_allowed: false,
            group_inputs_bound: false,
            depth,
            shift: scope.shift,
            run: Some(index),
        })?;
        self.mapped[index].steps.end = self.steps.len();
        Ok(output)
    }

    fn composition(&self, id: &CompositionId) -> &'a Composition {
        self.lookup
            .compositions
            .get(id)
            .copied()
            .expect("validation guarantees referenced compositions exist")
    }
}

const fn shifts(node: &alpha2_model::CompositionNode) -> bool {
    !node.bypass && matches!(node.op, NodeOp::TimeOffset { .. })
}

fn nested(scope: &Scope<'_>, node: &NodeId) -> Result<usize, PlanError> {
    let depth = scope.depth + 1;
    if depth > MAX_COMPOSITION_DEPTH {
        return Err(PlanError::NestedTooDeep { node: node.clone() });
    }
    Ok(depth)
}

fn scoped(prefix: &str, id: &NodeId) -> NodeId {
    if prefix.is_empty() {
        return id.clone();
    }
    NodeId::new(format!("{prefix}{id}")).expect("a prefixed id is not empty")
}

fn named_steps(
    inputs: &BTreeMap<String, Option<NodeId>>,
    at: &dyn Fn(&Option<NodeId>) -> usize,
) -> Vec<(String, usize)> {
    inputs
        .iter()
        .map(|(name, node)| (name.clone(), at(node)))
        .collect()
}

fn controlled(scope: &Scope<'_>, node: &NodeId, effect: &ClipEffect) -> ClipEffect {
    let mut effect = effect.clone();
    for ((target, param), value) in &scope.controls {
        if *target == node {
            effect.params.insert((*param).to_owned(), (*value).clone());
        }
    }
    effect
}

/// Bytes `step` holds, as [`MAX_PLAN_BYTES`] counts them.
fn step_bytes(step: &Step) -> u64 {
    let heap = match &step.op {
        StepOp::Clip | StepOp::ShiftedClip { .. } | StepOp::Matte { .. } => 0,
        StepOp::Media {
            source_id,
            time_map,
            ..
        } => source_id.as_str().len() + time_map_bytes(time_map.as_deref()),
        StepOp::Generator {
            generator,
            time_map,
            inputs,
            ..
        } => {
            generator_bytes(generator)
                + time_map_bytes(time_map.as_deref())
                + inputs
                    .iter()
                    .map(|(name, _)| name.len() + size_of::<(String, usize)>())
                    .sum::<usize>()
        }
        StepOp::Effect { effect, inputs, .. } => {
            effect_bytes(effect)
                + inputs
                    .iter()
                    .map(|(name, _)| name.len() + size_of::<(String, usize)>())
                    .sum::<usize>()
        }
        StepOp::Transition {
            effect, progress, ..
        } => effect_bytes(effect) + keyframe_bytes(progress),
        StepOp::Transform { transform, .. } => transform_bytes(transform),
        StepOp::Merge { layers } => layers
            .iter()
            .map(|layer| size_of::<StepLayer>() + keyframe_bytes(&layer.opacity))
            .sum(),
        StepOp::ShapeMask { masks, .. } => masks.iter().map(mask_bytes).sum(),
        StepOp::KeyMix { opacity, .. } => keyframe_bytes(opacity),
    };
    u64::try_from(size_of::<Step>() + step.node.as_str().len() + heap).unwrap_or(u64::MAX)
}

fn time_map_bytes(map: Option<&NodeTimeMap>) -> usize {
    map.map_or(0, |map| {
        size_of::<NodeTimeMap>() + map.keyframes.len() * size_of::<alpha2_model::TimeKeyframe>()
    })
}

/// The heap an animated value's keyframes take; none for a constant.
fn keyframe_bytes<T>(value: &Animated<T>) -> usize {
    match value {
        Animated::Constant { .. } => 0,
        Animated::Keyframes { keyframes, .. } => keyframes.len() * size_of::<Keyframe<T>>(),
        Animated::Split { channels } => channel_bytes(channels),
        Animated::Data(binding) => binding.channel.len(),
    }
}

fn channel_bytes(channels: &[Animated<f32>]) -> usize {
    channels
        .iter()
        .map(|channel| size_of::<Animated<f32>>() + keyframe_bytes(channel))
        .sum()
}

fn effect_bytes(effect: &ClipEffect) -> usize {
    effect.id.len()
        + effect
            .params
            .iter()
            .map(|(name, value)| {
                name.len() + size_of::<Animated<EffectValue>>() + keyframe_bytes(value)
            })
            .sum::<usize>()
        + effect
            .resources
            .iter()
            .map(|(name, id)| name.len() + id.as_str().len())
            .sum::<usize>()
}

fn transform_bytes(transform: &VisualProperties) -> usize {
    point_bytes(&transform.position)
        + keyframe_bytes(&transform.scale)
        + keyframe_bytes(&transform.rotation_degrees)
        + keyframe_bytes(&transform.opacity)
}

fn mask_bytes(mask: &ShapeMask) -> usize {
    size_of::<ShapeMask>() + geometry_bytes(&mask.shape) + keyframe_bytes(&mask.feather)
}

fn point_bytes(point: &AnimatedPoint) -> usize {
    match point {
        AnimatedPoint::Constant { .. } | AnimatedPoint::Data(_) => 0,
        AnimatedPoint::Split { channels } => channel_bytes(channels),
        AnimatedPoint::Path(motion) => {
            keyframe_bytes(&motion.distance)
                + motion.path.vertex_count() * size_of::<alpha2_model::PathVertex>()
        }
        AnimatedPoint::Keyframes { keyframes, .. } => {
            keyframes.len() * size_of::<alpha2_model::PointKeyframe>()
        }
    }
}

fn path_bytes(path: &Animated<alpha2_model::Path>) -> usize {
    let one = |path: &alpha2_model::Path| {
        path.subpaths.len() * size_of::<alpha2_model::Subpath>()
            + path.vertex_count() * size_of::<alpha2_model::PathVertex>()
    };
    match path {
        Animated::Data(_) | Animated::Split { .. } => 0,
        Animated::Constant { value } => one(value),
        Animated::Keyframes { keyframes, .. } => keyframes
            .iter()
            .map(|keyframe| size_of::<Keyframe<alpha2_model::Path>>() + one(&keyframe.value))
            .sum(),
    }
}

fn geometry_bytes(geometry: &alpha2_model::ShapeGeometry) -> usize {
    use alpha2_model::ShapeGeometry;
    match geometry {
        ShapeGeometry::Rectangle(rectangle) => {
            point_bytes(&rectangle.center)
                + keyframe_bytes(&rectangle.size)
                + keyframe_bytes(&rectangle.corner_radius)
                + keyframe_bytes(&rectangle.rotation_degrees)
        }
        ShapeGeometry::Ellipse(ellipse) => {
            point_bytes(&ellipse.center)
                + keyframe_bytes(&ellipse.size)
                + keyframe_bytes(&ellipse.rotation_degrees)
        }
        ShapeGeometry::Polystar(star) => {
            point_bytes(&star.center)
                + keyframe_bytes(&star.points)
                + keyframe_bytes(&star.outer_radius)
                + keyframe_bytes(&star.inner_radius)
                + keyframe_bytes(&star.outer_roundness)
                + keyframe_bytes(&star.inner_roundness)
                + keyframe_bytes(&star.rotation_degrees)
        }
        ShapeGeometry::Path(path) => path_bytes(&path.path),
    }
}

fn paint_bytes(paint: &Paint) -> usize {
    match paint {
        Paint::Solid { .. } => 0,
        Paint::LinearGradient { stops, .. }
        | Paint::RadialGradient { stops, .. }
        | Paint::ConicGradient { stops, .. } => {
            stops.len() * size_of::<alpha2_model::GradientStop>()
        }
    }
}

fn animated_paint_bytes(paint: &Animated<Paint>) -> usize {
    match paint {
        Animated::Data(_) | Animated::Split { .. } => 0,
        Animated::Constant { value } => paint_bytes(value),
        Animated::Keyframes { keyframes, .. } => keyframes
            .iter()
            .map(|keyframe| size_of::<Keyframe<Paint>>() + paint_bytes(&keyframe.value))
            .sum(),
    }
}

/// Approximate bytes a content tree holds. Its plan holds about as much again.
fn shape_items_bytes(items: &[alpha2_model::ShapeItem]) -> usize {
    use alpha2_model::{ShapeGeometry, ShapeItem};
    items
        .iter()
        .map(|item| {
            size_of::<ShapeItem>()
                + match item {
                    ShapeItem::Group { items, transform } => {
                        shape_items_bytes(items)
                            + keyframe_bytes(&transform.anchor)
                            + point_bytes(&transform.position)
                            + keyframe_bytes(&transform.scale)
                            + keyframe_bytes(&transform.rotation_degrees)
                            + keyframe_bytes(&transform.opacity)
                    }
                    ShapeItem::Rectangle(geometry) => {
                        geometry_bytes(&ShapeGeometry::Rectangle(geometry.clone()))
                    }
                    ShapeItem::Ellipse(geometry) => {
                        geometry_bytes(&ShapeGeometry::Ellipse(geometry.clone()))
                    }
                    ShapeItem::Polystar(geometry) => {
                        geometry_bytes(&ShapeGeometry::Polystar(geometry.clone()))
                    }
                    ShapeItem::Path(geometry) => path_bytes(&geometry.path),
                    ShapeItem::Fill { paint, opacity, .. } => {
                        animated_paint_bytes(paint) + keyframe_bytes(opacity)
                    }
                    ShapeItem::Stroke(stroke) => {
                        animated_paint_bytes(&stroke.paint)
                            + keyframe_bytes(&stroke.width)
                            + keyframe_bytes(&stroke.opacity)
                            + stroke.dash.as_ref().map_or(0, |dash| {
                                dash.pattern
                                    .iter()
                                    .map(|entry| size_of::<Animated<f32>>() + keyframe_bytes(entry))
                                    .sum::<usize>()
                                    + keyframe_bytes(&dash.offset)
                            })
                    }
                    ShapeItem::Trim(trim) => {
                        keyframe_bytes(&trim.start)
                            + keyframe_bytes(&trim.end)
                            + keyframe_bytes(&trim.offset)
                    }
                }
        })
        .sum()
}

fn generator_step(
    generator: Generator,
    (start, time_map): (MediaTime, Option<Arc<NodeTimeMap>>),
    (inputs, pictures): (Vec<(String, usize)>, &BTreeMap<String, ImagePicture>),
    canvas: (u32, u32),
) -> StepOp {
    let plan = GeneratorPlan::with_images(&generator, canvas, pictures).map(Arc::new);
    StepOp::Generator {
        generator,
        start,
        plan,
        time_map,
        inputs,
    }
}

fn generator_bytes(generator: &Generator) -> usize {
    match generator {
        Generator::Fill { paint } => paint_bytes(paint),
        // Counted twice: the items and their plan.
        Generator::Shapes { items } => 2 * shape_items_bytes(items),
        Generator::Text { text, style } => {
            text.len() + style.font_family.as_ref().map_or(0, String::len)
        }
        // Counted twice: the tree and its plan.
        Generator::Layout { root } => 2 * crate::layout::layout_bytes(root, &shape_items_bytes),
        Generator::Effect { effect } => effect_bytes(effect),
    }
}

/// A node's [`CompositionReads::needed_inputs`] in input order, failing on an unconnected one
/// (named with `prefix`, like every plan error).
fn needed_inputs<'a>(
    reads: &CompositionReads<'_>,
    prefix: &str,
    node: &'a alpha2_model::CompositionNode,
) -> Result<Vec<&'a NodeId>, PlanError> {
    let needed = reads.needed_inputs(node);
    if node.bypass && needed.is_empty() {
        // A merge without layers has nothing to pass through.
        return Err(PlanError::MissingInput {
            node: scoped(prefix, &node.id),
            input: "layers[0]".into(),
        });
    }
    needed
        .into_iter()
        .map(|input| {
            input.node().ok_or_else(|| PlanError::MissingInput {
                node: scoped(prefix, &node.id),
                input: input.name(),
            })
        })
        .collect()
}

/// A clip's compiled composition and how its time maps onto it.
#[derive(Clone, Debug)]
pub(crate) struct IndexedComposition {
    pub(crate) plan: Arc<Result<CompositionPlan, PlanError>>,
    pub(crate) reference: alpha2_model::ClipComposition,
}

/// A clip's composition at one timeline timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveComposition<'a> {
    plan: &'a CompositionPlan,
    time: MediaTime,
    data: crate::SampleContext<'a>,
    shown_by: Option<ShowingClip<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShowingClip<'a> {
    pub(crate) timeline_range: alpha2_time::TimeRange,
    pub(crate) source_range: alpha2_time::TimeRange,
    pub(crate) time_map: &'a alpha2_model::TimeMap,
    pub(crate) rate: alpha2_time::FrameRate,
    pub(crate) scale: alpha2_model::TimeScale,
    pub(crate) timeline_time: MediaTime,
}

impl ShowingClip<'_> {
    /// The source time the clip's picture shows `shift` of composition time away from the
    /// frame; `None` outside the clip.
    pub(crate) fn shifted_source_time(&self, shift: MediaTime) -> Option<MediaTime> {
        let time = self
            .scale
            .shifted_time(self.timeline_time, shift)
            .filter(|time| self.timeline_range.contains(*time))?;
        crate::map_source_time(
            self.timeline_range,
            self.source_range,
            self.time_map,
            crate::Mirror::frame(self.rate),
            time,
        )
    }
}

impl<'a> ActiveComposition<'a> {
    /// `plan` at composition time `time`, reading no data and shown by no clip, so its shifted
    /// clip steps are transparent.
    #[must_use]
    pub const fn new(plan: &'a CompositionPlan, time: MediaTime) -> Self {
        Self {
            plan,
            time,
            data: crate::SampleContext::NONE,
            shown_by: None,
        }
    }

    pub(crate) const fn shown_by(self, clip: ShowingClip<'a>) -> Self {
        Self {
            shown_by: Some(clip),
            ..self
        }
    }

    /// The same composition reading data through `data`.
    #[must_use]
    pub const fn with_data(self, data: crate::SampleContext<'a>) -> Self {
        Self { data, ..self }
    }

    /// What step `step`'s settings read data through.
    #[must_use]
    pub fn step_data(&self, step: usize) -> crate::SampleContext<'a> {
        self.data
            .for_step(self.plan, step)
            .shown_by(self.shown_by.map(|clip| (clip, self.time)))
    }

    /// The compiled composition.
    #[must_use]
    pub const fn plan(&self) -> &'a CompositionPlan {
        self.plan
    }

    /// The composition time at which settings are sampled.
    #[must_use]
    pub const fn time(&self) -> MediaTime {
        self.time
    }

    /// Each host-supplied source a step reads, with step index, source time and what the step
    /// shows between two frames.
    pub fn media(
        &self,
    ) -> impl Iterator<
        Item = (
            usize,
            &'a SourceId,
            MediaTime,
            alpha2_model::FrameInterpolation,
        ),
    > + 'a {
        let (time, plan) = (self.time, self.plan);
        plan.steps
            .iter()
            .enumerate()
            .filter_map(move |(index, step)| match &step.op {
                StepOp::Media {
                    source_id,
                    frame_interpolation,
                    ..
                } => Some((
                    index,
                    source_id,
                    step.op.clock()?.source_time(plan.step_time(index, time)),
                    *frame_interpolation,
                )),
                _ => None,
            })
    }

    /// The source time at which a clip step read through offsets adding to `shift` shows the
    /// clip: its picture at the shifted timeline time
    /// ([`alpha2_model::TimeScale::shifted_time`]) through its time map. `None` when that
    /// time is outside the clip, where the step is transparent, and when no clip shows the
    /// composition.
    #[must_use]
    pub fn shifted_clip_time(&self, shift: MediaTime) -> Option<MediaTime> {
        self.shown_by?.shifted_source_time(shift)
    }

    /// Each step that draws the clip at another time, with the source time it shows
    /// ([`Self::shifted_clip_time`]).
    pub fn shifted_clips(&self) -> impl Iterator<Item = (usize, Option<MediaTime>)> + use<'a> {
        let composition = *self;
        self.plan
            .shifted_clips()
            .map(move |(step, shift)| (step, composition.shifted_clip_time(shift)))
    }
}

#[cfg(test)]
#[path = "composition_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "time_offset_tests.rs"]
mod time_offset_tests;

#[cfg(test)]
#[path = "node_time_map_tests.rs"]
mod node_time_map_tests;

#[cfg(test)]
#[path = "clip_node_data_tests.rs"]
mod clip_node_data_tests;
