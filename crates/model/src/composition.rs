//! Composition graphs: a clip's picture built from connected nodes.
//!
//! A [`Composition`] is an acyclic graph of image operations stored once in the project. A
//! clip refers to it with a [`ClipComposition`], which also maps the clip's timeline time to
//! composition time. Every node outputs one image and names the nodes it takes inputs from;
//! inputs may be left unconnected while a graph is being built.
//!
//! A [`NodeOp::Group`] node draws another composition, feeding its [`NodeOp::GroupInput`]
//! nodes and setting its [`CompositionControl`]s per group node. A
//! [`crate::MediaKind::Composition`] source shows one on the timeline or in a media node.
//! Compositions may not use themselves. A composition is inlined wherever it is drawn, so
//! nesting is bounded by [`MAX_COMPOSITION_DEPTH`] and total drawn nodes by
//! [`MAX_INLINED_NODES`].
//!
//! Saving checks structure: names resolve, nothing depends on itself, values are in range.
//! Rendering additionally requires every input reachable from the output to be connected.
//! Nodes that do not reach the output are kept and ignored.

use crate::animation::opaque;
use crate::{
    Animated, ClipBlendMode, ClipEffect, CompositionId, EffectValue, Generator, MatteMode, NodeId,
    ShapeMask, VisualProperties,
};
use alpha2_media::SourceId;
use alpha2_time::MediaTime;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};

/// Most compositions in one project.
pub const MAX_COMPOSITIONS: usize = 10_000;
/// Most nodes in one composition.
pub const MAX_COMPOSITION_NODES: usize = 256;
/// The most named inputs an effect node gives its effect, matching what an effect definition
/// may declare.
pub const MAX_EFFECT_INPUTS: usize = 8;
/// The most named inputs a generator node gives the images of its layout.
pub const MAX_GENERATOR_INPUTS: usize = 8;
/// Most layers in one merge node.
pub const MAX_MERGE_LAYERS: usize = 32;
/// Most inputs a composition takes as a group.
pub const MAX_GROUP_INPUTS: usize = 16;
/// Most controls a composition exposes as a group.
pub const MAX_COMPOSITION_CONTROLS: usize = 64;
/// Deepest nesting of compositions. A composition that draws no other has depth one; one
/// that draws others (via group nodes or composition-source media nodes) is one deeper than
/// the deepest of them. Each time offset node on a path of inputs adds one more.
pub const MAX_COMPOSITION_DEPTH: usize = 64;
/// Most nodes the project's compositions draw in total. Each node counts one, except a group
/// node or composition-source media node, which counts the nodes of the composition it
/// draws. A time offset node also counts the nodes it draws again: those its input reads up
/// to the next time offset nodes, each counted as it counts itself. This bounds compile cost
/// however uses multiply.
pub const MAX_INLINED_NODES: usize = 65_536;
/// Most composition nodes the clips at one instant draw together, each clip counted as
/// [`MAX_INLINED_NODES`] counts its composition and composition source. This bounds per-frame
/// work to one composition of the largest allowed size.
pub const MAX_FRAME_INLINED_NODES: usize = 65_536;

/// An acyclic graph of image operations with one selected output.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Composition {
    /// Stable composition identity.
    pub id: CompositionId,
    /// The graph's nodes. Order has no meaning; a node may name a later node as its input.
    #[serde(default)]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_COMPOSITION_NODES }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_COMPOSITION_NODES)))]
    pub nodes: Vec<CompositionNode>,
    /// The node whose image is the composition's picture. A composition without one saves but
    /// cannot be rendered.
    #[serde(default)]
    pub output: Option<NodeId>,
    /// The images a group node gives it, by name, in port order; its [`NodeOp::GroupInput`]
    /// nodes read them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_GROUP_INPUTS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_GROUP_INPUTS)))]
    pub inputs: Vec<String>,
    /// The node settings a group node may set, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_COMPOSITION_CONTROLS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_COMPOSITION_CONTROLS)))]
    pub controls: Vec<CompositionControl>,
}

/// A node setting a composition exposes to group nodes: an effect or transition parameter of
/// one of its nodes.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CompositionControl {
    /// The name a group node sets it by; unique in the composition.
    pub name: String,
    /// The effect or transition node.
    pub node: NodeId,
    /// The parameter of its effect.
    pub param: String,
}

impl Composition {
    /// Creates an empty composition with no output.
    #[must_use]
    pub const fn new(id: CompositionId) -> Self {
        Self {
            id,
            nodes: Vec::new(),
            output: None,
            inputs: Vec::new(),
            controls: Vec::new(),
        }
    }

    /// The node named `id`.
    #[must_use]
    pub fn node(&self, id: &NodeId) -> Option<&CompositionNode> {
        self.nodes.iter().find(|node| &node.id == id)
    }
}

/// One image operation in a [`Composition`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CompositionNode {
    /// Identity, unique within its composition.
    pub id: NodeId,
    /// Whether the node passes its [`NodeOp::bypass_input`] through unchanged. A node without
    /// inputs cannot be bypassed.
    #[serde(default)]
    pub bypass: bool,
    /// What the node does, with its inputs and settings.
    pub op: NodeOp,
}

impl CompositionNode {
    /// Creates a node that is not bypassed.
    #[must_use]
    pub const fn new(id: NodeId, op: NodeOp) -> Self {
        Self {
            id,
            bypass: false,
            op,
        }
    }

    /// The inputs drawing the node reads, in input order: only its [`NodeOp::bypass_input`] when
    /// bypassed (none for a merge without layers), every input otherwise except an unconnected
    /// key mix mask and a generator node's inputs no image box shows.
    #[must_use]
    pub fn needed_inputs(&self) -> Vec<NodeInput<'_>> {
        if self.bypass {
            return self.op.bypass_input().into_iter().collect();
        }
        let mut inputs = self.op.inputs();
        if let NodeOp::KeyMix { mask: None, .. } = self.op {
            inputs.retain(|input| *input != NodeInput::Named("mask", None));
        }
        if let NodeOp::Generator { generator, .. } = &self.op {
            let shown = generator.image_inputs();
            inputs.retain(|input| match input {
                NodeInput::EffectInput(name, _) => shown.contains(name),
                _ => true,
            });
        }
        inputs
    }
}

/// The operation of a [`CompositionNode`].
///
/// Animated settings are keyed in composition time (see [`ClipComposition`]).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeOp {
    /// The picture of the clip showing the composition: its source at the time-mapped source
    /// time, or what its generated source draws. For an adjustment clip, the scene composited
    /// beneath it.
    Clip {},
    /// Another visual source, read at `start` plus the composition time, or at the source time
    /// its `time_map` names. Adds no sound to the mix.
    Media {
        /// The source; a video, image, or generated source.
        source_id: SourceId,
        /// Source time shown at composition time zero. Non-negative; zero with a `time_map`.
        #[serde(default)]
        start: MediaTime,
        /// What the node shows at a source time between two frames of a video source.
        #[serde(default, skip_serializing_if = "crate::FrameInterpolation::is_hold")]
        frame_interpolation: crate::FrameInterpolation,
        /// Source time keyed over composition time, in place of `start`; for a composition
        /// source, the time its composition is drawn at.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_map: Option<crate::NodeTimeMap>,
    },
    /// A picture the engine draws.
    Generator {
        /// What is drawn.
        generator: Generator,
        /// The images a layout generator's image boxes show, by the names the boxes give; at
        /// most [`MAX_GENERATOR_INPUTS`]. Only the names an image box shows are drawn, so the
        /// others may be left unconnected.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        #[serde(deserialize_with = "crate::bounded::map::<_, _, _, { MAX_GENERATOR_INPUTS }>")]
        #[cfg_attr(feature = "schema", schemars(extend("maxProperties" = MAX_GENERATOR_INPUTS)))]
        inputs: BTreeMap<String, Option<NodeId>>,
    },
    /// A registered effect: its input plus any named images it samples.
    Effect {
        /// The image the effect processes; a bypassed node passes it through.
        #[serde(default)]
        input: Option<NodeId>,
        /// The images the effect samples besides its input, by the names its definition declares
        /// (`sample_<name>` in its shader); at most [`MAX_EFFECT_INPUTS`]. An undeclared name, or a
        /// declared one left out, is invalid for a built-in and fails the frames that draw the
        /// node otherwise.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        #[serde(deserialize_with = "crate::bounded::map::<_, _, _, { MAX_EFFECT_INPUTS }>")]
        #[cfg_attr(feature = "schema", schemars(extend("maxProperties" = MAX_EFFECT_INPUTS)))]
        inputs: BTreeMap<String, Option<NodeId>>,
        /// The versioned effect and its parameters.
        effect: ClipEffect,
    },
    /// A registered two-input transition at an explicit progress.
    Transition {
        /// The image at progress zero.
        #[serde(default)]
        from: Option<NodeId>,
        /// The image at progress one.
        #[serde(default)]
        to: Option<NodeId>,
        /// The versioned transition and its parameters.
        effect: ClipEffect,
        /// Progress through the transition, in `0..=1`.
        progress: Animated<f32>,
    },
    /// The input placed on the canvas by a transform and opacity.
    Transform {
        /// The image placed.
        #[serde(default)]
        input: Option<NodeId>,
        /// Position, anchor, scale, rotation, and opacity.
        #[serde(default)]
        transform: VisualProperties,
        /// Whether the transform's motion is averaged over the project's shutter, measured in
        /// composition time. The image placed is the one at the frame's composition time.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        motion_blur: bool,
    },
    /// Ordered layers composited over transparency.
    Merge {
        /// Layers from bottom to top.
        #[serde(
            default,
            deserialize_with = "crate::bounded::seq::<_, _, { MAX_MERGE_LAYERS }>"
        )]
        #[cfg_attr(feature = "schema", schemars(length(max = MAX_MERGE_LAYERS)))]
        layers: Vec<MergeLayer>,
    },
    /// The input kept where a second image says.
    Matte {
        /// The image kept.
        #[serde(default)]
        input: Option<NodeId>,
        /// The image whose alpha or luminance is coverage.
        #[serde(default)]
        matte: Option<NodeId>,
        /// Which property of the matte image is coverage.
        mode: MatteMode,
    },
    /// The backdrop replaced by the input by `k = opacity x mask alpha`, as
    /// `(1 - k) backdrop + k input` on premultiplied values: exactly the backdrop where `k` is 0
    /// and the input where it is 1 (Nuke's `KeyMix` with an opacity). Bypassed, it passes the
    /// backdrop through.
    KeyMix {
        /// The picture replaced.
        #[serde(default)]
        backdrop: Option<NodeId>,
        /// The picture that replaces it.
        #[serde(default)]
        input: Option<NodeId>,
        /// The image whose alpha is coverage; unconnected, the coverage is `opacity` everywhere.
        #[serde(default)]
        mask: Option<NodeId>,
        /// Scales the coverage, in `0..=1`.
        #[serde(default = "opaque")]
        opacity: Animated<f32>,
    },
    /// The input kept inside shapes.
    ShapeMask {
        /// The image masked.
        #[serde(default)]
        input: Option<NodeId>,
        /// The shapes, combined in order; at most [`crate::MAX_CLIP_MASKS`]. Geometry is in the
        /// input image's normalized space.
        #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_CLIP_MASKS }>")]
        #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_CLIP_MASKS)))]
        masks: Vec<ShapeMask>,
    },
    /// Another composition drawn in this one's time as a group: its output, with group inputs
    /// fed from `inputs` and controls set from `controls`.
    Group {
        /// The composition drawn.
        composition: CompositionId,
        /// The image for each of its inputs, in its port order.
        #[serde(default)]
        #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_GROUP_INPUTS }>")]
        #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_GROUP_INPUTS)))]
        inputs: Vec<Option<NodeId>>,
        /// Values for its controls, by name; unset controls keep the composition's own value. Keyed
        /// in composition time.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        controls: BTreeMap<String, Animated<EffectValue>>,
    },
    /// In a composition used as a group, the image the group node gives its input `index`.
    GroupInput {
        /// The input, in the composition's port order.
        index: u32,
    },
    /// The input as it is `offset` later in composition time (earlier when negative): every
    /// node it is drawn from is sampled at the shifted time, and a clip node shows the clip at
    /// the matching timeline time, transparent outside the clip. Offsets nest and add. The
    /// input may not reach a group input, nor the clip node of a composition that an
    /// adjustment clip or a clip of a composition source shows.
    TimeOffset {
        /// The image read at the shifted time.
        #[serde(default)]
        input: Option<NodeId>,
        /// The shift in ticks of composition time.
        offset: MediaTime,
    },
}

/// One layer of a [`NodeOp::Merge`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MergeLayer {
    /// The layer's image.
    #[serde(default)]
    pub input: Option<NodeId>,
    /// How the layer blends with the layers under it.
    #[serde(default)]
    pub blend_mode: ClipBlendMode,
    /// The layer's opacity, in `0..=1`.
    #[serde(default = "opaque")]
    pub opacity: Animated<f32>,
}

impl MergeLayer {
    /// An opaque, normally blended layer of `input`.
    #[must_use]
    pub const fn new(input: Option<NodeId>) -> Self {
        Self {
            input,
            blend_mode: ClipBlendMode::Normal,
            opacity: Animated::Constant { value: 1.0 },
        }
    }
}

/// What each composition's output reads: the group inputs and clip nodes reachable from its
/// output, following group nodes into their compositions. A group node needs only the ports
/// its composition reads, so unread ports may be left unconnected.
///
/// Built once per project in dependency order, without recursion. A composition that uses
/// itself (refused by validation) is taken to read every port and draw the clip.
#[derive(Clone, Debug, Default)]
pub struct CompositionReads<'a> {
    read: HashMap<&'a CompositionId, Reads>,
}

/// What one composition's output reads.
#[derive(Clone, Debug)]
struct Reads {
    /// By group input index.
    ports: Vec<bool>,
    /// Whether it draws the picture of the clip showing it.
    clip: bool,
}

impl<'a> CompositionReads<'a> {
    /// What each of `compositions` reads, resolving group nodes by ID.
    #[must_use]
    pub fn new(compositions: &HashMap<&'a CompositionId, &'a Composition>) -> Self {
        let mut reads = Self::default();
        let mut walking = HashSet::new();
        let group = |node: &'a CompositionNode| match &node.op {
            NodeOp::Group { composition, .. } => compositions.get(composition).copied(),
            _ => None,
        };
        for root in compositions.values() {
            let mut stack = vec![(*root, false)];
            while let Some((composition, expanded)) = stack.pop() {
                if reads.read.contains_key(&composition.id) {
                    continue;
                }
                if !expanded {
                    if !walking.insert(&composition.id) {
                        continue;
                    }
                    stack.push((composition, true));
                    stack.extend(
                        composition
                            .nodes
                            .iter()
                            .filter_map(group)
                            .filter(|inner| {
                                !reads.read.contains_key(&inner.id) && !walking.contains(&inner.id)
                            })
                            .map(|inner| (inner, false)),
                    );
                    continue;
                }
                walking.remove(&composition.id);
                let read = reads.walk(composition);
                reads.read.insert(&composition.id, read);
            }
        }
        reads
    }

    /// Whether `composition`'s output reads its group input `port`; true for an unknown
    /// composition.
    #[must_use]
    pub fn reads_port(&self, composition: &CompositionId, port: usize) -> bool {
        self.read
            .get(composition)
            .is_none_or(|read| read.ports.get(port).copied().unwrap_or(false))
    }

    /// Whether `composition`, shown by a clip, draws the clip's picture (its output reaches a
    /// clip node, directly or in a group). True for an unknown composition.
    #[must_use]
    pub fn draws_clip(&self, composition: &CompositionId) -> bool {
        self.read.get(composition).is_none_or(|read| read.clip)
    }

    /// The inputs drawing `node` reads, in input order: its [`CompositionNode::needed_inputs`],
    /// restricted for a group node to the ports its composition reads.
    #[must_use]
    pub fn needed_inputs<'n>(&self, node: &'n CompositionNode) -> Vec<NodeInput<'n>> {
        let mut needed = node.needed_inputs();
        if let (false, NodeOp::Group { composition, .. }) = (node.bypass, &node.op) {
            needed.retain(|input| match input {
                NodeInput::Port(port, _) => self.reads_port(composition, *port),
                _ => true,
            });
        }
        needed
    }

    /// What `composition`'s output reaches, given that its group nodes' compositions are known.
    fn walk(&self, composition: &'a Composition) -> Reads {
        let nodes: HashMap<&NodeId, &CompositionNode> = composition
            .nodes
            .iter()
            .map(|node| (&node.id, node))
            .collect();
        let mut read = Reads {
            ports: vec![false; composition.inputs.len()],
            clip: false,
        };
        let mut reached = HashSet::new();
        let mut pending: Vec<&NodeId> = composition.output.iter().collect();
        while let Some(id) = pending.pop() {
            let Some(node) = nodes.get(id).filter(|_| reached.insert(id)) else {
                continue;
            };
            match (node.bypass, &node.op) {
                (false, NodeOp::GroupInput { index }) => {
                    if let Some(port) = usize::try_from(*index)
                        .ok()
                        .and_then(|index| read.ports.get_mut(index))
                    {
                        *port = true;
                    }
                }
                (false, NodeOp::Clip {}) => read.clip = true,
                (false, NodeOp::Group { composition, .. }) => {
                    read.clip |= self.draws_clip(composition);
                }
                _ => {}
            }
            pending.extend(
                self.needed_inputs(node)
                    .into_iter()
                    .filter_map(NodeInput::node),
            );
        }
        read
    }
}

/// One named input of a node, as a node's inputs are listed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeInput<'a> {
    /// A named input: `input`, `from`, `to`, `matte`, `backdrop` or `mask`.
    Named(&'static str, Option<&'a NodeId>),
    /// The input of a merge layer, by layer index.
    Layer(usize, Option<&'a NodeId>),
    /// An input of a group node, by port index.
    Port(usize, Option<&'a NodeId>),
    /// A named input of an effect or generator node.
    EffectInput(&'a str, Option<&'a NodeId>),
}

impl<'a> NodeInput<'a> {
    /// The connected node, if any.
    #[must_use]
    pub const fn node(self) -> Option<&'a NodeId> {
        match self {
            Self::Named(_, node)
            | Self::Layer(_, node)
            | Self::Port(_, node)
            | Self::EffectInput(_, node) => node,
        }
    }

    /// The input's name as a diagnostic shows it: `input`, `from`, `to`, `matte`, `layers[i]`,
    /// `inputs[i]`, or `inputs.<name>`.
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Named(name, _) => name.to_owned(),
            Self::Layer(index, _) => format!("layers[{index}]"),
            Self::Port(index, _) => format!("inputs[{index}]"),
            Self::EffectInput(name, _) => format!("inputs.{name}"),
        }
    }
}

impl NodeOp {
    /// Every input of the operation, connected or not, in a fixed order.
    #[must_use]
    pub fn inputs(&self) -> Vec<NodeInput<'_>> {
        match self {
            Self::Clip {} | Self::Media { .. } | Self::GroupInput { .. } => Vec::new(),
            Self::Generator { inputs, .. } => inputs
                .iter()
                .map(|(name, node)| NodeInput::EffectInput(name, node.as_ref()))
                .collect(),
            Self::Group { inputs, .. } => inputs
                .iter()
                .enumerate()
                .map(|(index, input)| NodeInput::Port(index, input.as_ref()))
                .collect(),
            Self::Effect { input, inputs, .. } => {
                std::iter::once(NodeInput::Named("input", input.as_ref()))
                    .chain(
                        inputs
                            .iter()
                            .map(|(name, node)| NodeInput::EffectInput(name, node.as_ref())),
                    )
                    .collect()
            }
            Self::Transform { input, .. }
            | Self::ShapeMask { input, .. }
            | Self::TimeOffset { input, .. } => {
                vec![NodeInput::Named("input", input.as_ref())]
            }
            Self::Transition { from, to, .. } => vec![
                NodeInput::Named("from", from.as_ref()),
                NodeInput::Named("to", to.as_ref()),
            ],
            Self::Matte { input, matte, .. } => vec![
                NodeInput::Named("input", input.as_ref()),
                NodeInput::Named("matte", matte.as_ref()),
            ],
            Self::KeyMix {
                backdrop,
                input,
                mask,
                ..
            } => vec![
                NodeInput::Named("backdrop", backdrop.as_ref()),
                NodeInput::Named("input", input.as_ref()),
                NodeInput::Named("mask", mask.as_ref()),
            ],
            Self::Merge { layers } => layers
                .iter()
                .enumerate()
                .map(|(index, layer)| NodeInput::Layer(index, layer.input.as_ref()))
                .collect(),
        }
    }

    /// The input a bypassed node passes through: `input` for one-input operations and mattes,
    /// `from` for a transition, `backdrop` for a key mix, a merge's bottom layer, and a group's
    /// first input. `None` for
    /// operations without inputs and merges without layers.
    #[must_use]
    pub fn bypass_input(&self) -> Option<NodeInput<'_>> {
        match self {
            Self::Clip {}
            | Self::Media { .. }
            | Self::Generator { .. }
            | Self::GroupInput { .. } => None,
            Self::Merge { layers } => layers
                .first()
                .map(|layer| NodeInput::Layer(0, layer.input.as_ref())),
            _ => self.inputs().into_iter().next(),
        }
    }

    /// Whether the operation takes an input it can pass through, and so can be bypassed. A
    /// generator node never can.
    #[must_use]
    pub const fn has_inputs(&self) -> bool {
        match self {
            Self::Clip {}
            | Self::Media { .. }
            | Self::Generator { .. }
            | Self::GroupInput { .. } => false,
            Self::Group { inputs, .. } => !inputs.is_empty(),
            _ => true,
        }
    }

    /// The effect or transition invocation the operation runs, if any.
    #[must_use]
    pub const fn effect(&self) -> Option<&ClipEffect> {
        match self {
            Self::Effect { effect, .. } | Self::Transition { effect, .. } => Some(effect),
            _ => None,
        }
    }
}

/// A clip's use of a [`Composition`], and how its time maps onto it.
///
/// Composition time is `offset + (t - clip start) * scale` for timeline time `t`, rounded
/// down to a tick. Moving a clip keeps its offset so the animation moves with it; trimming
/// its start by `d` adds `d * scale` to the offset so the rest stays in place. A negative
/// offset holds settings at their first keyframe and media nodes at their first frame.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ClipComposition {
    /// The composition shown.
    pub id: CompositionId,
    /// Composition time at the clip's start.
    #[serde(default)]
    pub offset: MediaTime,
    /// Composition time per timeline time.
    #[serde(default)]
    pub scale: TimeScale,
}

impl ClipComposition {
    /// Shows `id` from its time zero at the timeline's rate.
    #[must_use]
    pub const fn new(id: CompositionId) -> Self {
        Self {
            id,
            offset: MediaTime::ZERO,
            scale: TimeScale::ONE,
        }
    }

    /// The composition time at timeline time `time` of a clip starting at `clip_start`. `None`
    /// when unrepresentable or the scale has a zero denominator.
    #[must_use]
    pub fn local_time(&self, clip_start: MediaTime, time: MediaTime) -> Option<MediaTime> {
        let elapsed = i128::from(time.ticks()) - i128::from(clip_start.ticks());
        let scaled = (elapsed * i128::from(self.scale.num))
            .checked_div_euclid(i128::from(self.scale.den))?;
        let local = i128::from(self.offset.ticks()).checked_add(scaled)?;
        i64::try_from(local).ok().map(MediaTime)
    }
}

/// A positive rational rate of one time against another.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TimeScale {
    /// Numerator; positive.
    pub num: u32,
    /// Denominator; positive.
    pub den: u32,
}

impl TimeScale {
    /// The same rate.
    pub const ONE: Self = Self { num: 1, den: 1 };

    /// Whether both terms are positive.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.num > 0 && self.den > 0
    }

    /// Timeline time `time` moved by `shift` of composition time at this rate of composition
    /// time against timeline time: `time + shift * den / num`, rounded toward zero. A time
    /// offset node reads the clip showing its composition there. `None` when unrepresentable
    /// or the numerator is zero.
    #[must_use]
    pub fn shifted_time(self, time: MediaTime, shift: MediaTime) -> Option<MediaTime> {
        let moved =
            (i128::from(shift.ticks()) * i128::from(self.den)).checked_div(i128::from(self.num))?;
        let shifted = i128::from(time.ticks()).checked_add(moved)?;
        i64::try_from(shifted).ok().map(MediaTime)
    }
}

impl Default for TimeScale {
    fn default() -> Self {
        Self::ONE
    }
}

/// Checks every composition's identity, node settings and connections, and returns the
/// nodes each draws once inlined. `by_source` maps source IDs for media node lookups.
pub(crate) fn check_compositions<'a>(
    compositions: &'a [Composition],
    sources: &'a [crate::MediaSource],
    by_source: &std::collections::HashMap<&SourceId, &crate::MediaSource>,
    effect_resources: &std::collections::HashSet<&crate::EffectResourceId>,
    canvas: (u32, u32),
    problems: &mut crate::problems::Problems,
) -> Result<Option<CompositionTable<'a>>, crate::problems::Full> {
    use crate::ModelError;
    use std::collections::{HashMap, HashSet};

    if compositions.len() > MAX_COMPOSITIONS {
        problems.report(ModelError::TooManyCompositions {
            found: compositions.len(),
            maximum: MAX_COMPOSITIONS,
        })?;
        return Ok(None);
    }
    let mut ids = HashSet::with_capacity(compositions.len());
    if let Some(composition) = compositions
        .iter()
        .find(|composition| !ids.insert(&composition.id))
    {
        problems.report(ModelError::DuplicateCompositionId(composition.id.clone()))?;
        return Ok(Some(CompositionTable::broken()));
    }
    let by_id: HashMap<&CompositionId, &Composition> = compositions
        .iter()
        .map(|composition| (&composition.id, composition))
        .collect();
    let mut whole = true;
    if let Some(source) = sources.iter().find(|source| {
        source
            .composition
            .as_ref()
            .is_some_and(|id| !by_id.contains_key(id))
    }) {
        problems.report(ModelError::InvalidCompositionSource {
            source: source.id.clone(),
        })?;
        whole = false;
    }
    for composition in compositions {
        whole &= problems.unit(check_composition(
            composition,
            &by_id,
            by_source,
            effect_resources,
            canvas,
        ))?;
    }
    if !whole {
        return Ok(Some(CompositionTable::broken()));
    }
    if let Some(composition) = reference_cycle_member(compositions, &by_id, by_source) {
        problems.report(ModelError::CompositionUsesItself {
            composition: composition.clone(),
        })?;
        return Ok(Some(CompositionTable::broken()));
    }
    match validate_expansion(compositions, &by_id, sources) {
        Ok(inlined) => Ok(Some(CompositionTable {
            inlined: Some(inlined),
            whole: true,
        })),
        Err(error) => {
            problems.report(error)?;
            Ok(Some(CompositionTable::broken()))
        }
    }
}

pub(crate) struct CompositionTable<'a> {
    pub(crate) inlined: Option<InlinedNodes<'a>>,
    pub(crate) whole: bool,
}

impl CompositionTable<'_> {
    const fn broken() -> Self {
        Self {
            inlined: None,
            whole: false,
        }
    }
}

fn check_composition(
    composition: &Composition,
    by_id: &std::collections::HashMap<&CompositionId, &Composition>,
    by_source: &std::collections::HashMap<&SourceId, &crate::MediaSource>,
    effect_resources: &std::collections::HashSet<&crate::EffectResourceId>,
    canvas: (u32, u32),
) -> Result<(), crate::ModelError> {
    use crate::ModelError;
    use std::collections::HashMap;

    if composition.nodes.len() > MAX_COMPOSITION_NODES {
        return Err(ModelError::TooManyCompositionNodes {
            composition: composition.id.clone(),
            found: composition.nodes.len(),
            maximum: MAX_COMPOSITION_NODES,
        });
    }
    let mut positions = HashMap::with_capacity(composition.nodes.len());
    for (position, node) in composition.nodes.iter().enumerate() {
        if node.id.as_str().contains('/') {
            return Err(ModelError::InvalidNodeId {
                composition: composition.id.clone(),
                node: node.id.clone(),
            });
        }
        if positions.insert(&node.id, position).is_some() {
            return Err(ModelError::DuplicateNodeId {
                composition: composition.id.clone(),
                node: node.id.clone(),
            });
        }
    }
    validate_ports(composition, &positions)?;
    for node in &composition.nodes {
        validate_node(
            composition,
            node,
            by_source,
            by_id,
            effect_resources,
            canvas,
        )?;
        for input in node.op.inputs() {
            if let Some(target) = input.node()
                && !positions.contains_key(target)
            {
                return Err(ModelError::UnknownNodeInput {
                    composition: composition.id.clone(),
                    node: node.id.clone(),
                    input: input.name(),
                    target: target.clone(),
                });
            }
        }
    }
    if let Some(output) = &composition.output
        && !positions.contains_key(output)
    {
        return Err(ModelError::UnknownCompositionOutput {
            composition: composition.id.clone(),
            node: output.clone(),
        });
    }
    if let Some(node) = cycle_member(composition, &positions) {
        return Err(ModelError::CompositionCycle {
            composition: composition.id.clone(),
            node: node.clone(),
        });
    }
    crate::time_offset::ensure_no_group_input_is_shifted(composition)
}

/// The nodes each composition draws once inlined, as [`MAX_INLINED_NODES`] counts them.
pub(crate) type InlinedNodes<'a> = std::collections::HashMap<&'a CompositionId, u64>;

/// Checks that compositions nest at most [`MAX_COMPOSITION_DEPTH`] deep and draw at most
/// [`MAX_INLINED_NODES`] nodes, and returns the nodes each draws. One iterative walk in
/// dependency order counts each composition once without risking stack exhaustion.
fn validate_expansion<'a>(
    compositions: &'a [Composition],
    by_id: &std::collections::HashMap<&'a CompositionId, &'a Composition>,
    sources: &'a [crate::MediaSource],
) -> Result<InlinedNodes<'a>, crate::ModelError> {
    use std::collections::HashMap;
    let composition_sources: HashMap<&SourceId, &CompositionId> = sources
        .iter()
        .filter_map(|source| Some((&source.id, source.composition.as_ref()?)))
        .collect();
    // The composition a node draws in its place, if any.
    let draws = |node: &'a CompositionNode| -> Option<&'a CompositionId> {
        match &node.op {
            NodeOp::Group { composition, .. } => Some(composition),
            NodeOp::Media { source_id, .. } => composition_sources.get(source_id).copied(),
            _ => None,
        }
        .filter(|id| by_id.contains_key(id))
    };
    // Depth and inlined node count of each composition walked.
    let mut walked: HashMap<&CompositionId, (usize, u64)> = HashMap::new();
    let mut total = 0_u64;
    for root in compositions {
        let mut stack = vec![(root, false)];
        while let Some((composition, expanded)) = stack.pop() {
            if walked.contains_key(&composition.id) {
                continue;
            }
            if !expanded {
                stack.push((composition, true));
                stack.extend(
                    composition
                        .nodes
                        .iter()
                        .filter_map(draws)
                        .filter(|id| !walked.contains_key(id))
                        .map(|id| (by_id[id], false)),
                );
                continue;
            }
            let mut depth = 1;
            let mut nodes = 0_u64;
            for node in &composition.nodes {
                let (inner, count) = draws(node).map_or((0, 1), |id| walked[id]);
                depth = depth.max(inner + 1);
                nodes = nodes.saturating_add(count);
            }
            if crate::time_offset::has_offsets(composition) {
                (depth, nodes) = crate::time_offset::depth_and_inlined_nodes(composition, |node| {
                    draws(node).map_or((0, 1), |id| walked[id])
                });
            }
            walked.insert(&composition.id, (depth, nodes));
        }
        let (depth, nodes) = walked[&root.id];
        if depth > MAX_COMPOSITION_DEPTH {
            return Err(crate::ModelError::CompositionNestedTooDeep {
                composition: root.id.clone(),
                maximum: MAX_COMPOSITION_DEPTH,
            });
        }
        total = total.saturating_add(nodes);
        if total > MAX_INLINED_NODES as u64 {
            return Err(crate::ModelError::TooManyInlinedNodes {
                maximum: MAX_INLINED_NODES,
            });
        }
    }
    Ok(walked
        .into_iter()
        .map(|(id, (_, nodes))| (id, nodes))
        .collect())
}

/// Checks that a composition's group inputs are named, distinct and few enough, and its
/// controls name distinct settings of its effect and transition nodes.
fn validate_ports(
    composition: &Composition,
    positions: &std::collections::HashMap<&NodeId, usize>,
) -> Result<(), crate::ModelError> {
    use std::collections::HashSet;
    let invalid = || crate::ModelError::InvalidCompositionPorts {
        composition: composition.id.clone(),
    };
    let mut names = HashSet::new();
    if composition.inputs.len() > MAX_GROUP_INPUTS
        || composition
            .inputs
            .iter()
            .any(|name| name.is_empty() || !names.insert(name))
    {
        return Err(invalid());
    }
    let mut controls = HashSet::new();
    let mut settings = HashSet::new();
    if composition.controls.len() > MAX_COMPOSITION_CONTROLS {
        return Err(invalid());
    }
    for control in &composition.controls {
        let node = positions
            .get(&control.node)
            .map(|position| &composition.nodes[*position]);
        if control.name.is_empty()
            || control.param.is_empty()
            || !controls.insert(&control.name)
            || !settings.insert((&control.node, &control.param))
            || node.is_none_or(|node| node.op.effect().is_none())
        {
            return Err(invalid());
        }
        if let Some(effect) = node.and_then(|node| node.op.effect())
            && let Some(spec) = crate::builtin_effect(&effect.id)
            && spec.param(&control.param).is_none()
        {
            return Err(crate::ModelError::InvalidEffect {
                owner: Box::new(crate::EffectOwner::Node {
                    composition: composition.id.clone(),
                    node: control.node.clone(),
                }),
                id: effect.id.clone(),
                problem: crate::EffectProblem::UnknownParam(control.param.clone()),
            });
        }
    }
    Ok(())
}

/// A composition that uses itself through group nodes or composition sources: the first, in
/// document order, that a depth-first walk finds on its own path.
fn reference_cycle_member<'a>(
    compositions: &'a [Composition],
    by_id: &std::collections::HashMap<&'a CompositionId, &'a Composition>,
    sources: &std::collections::HashMap<&SourceId, &'a crate::MediaSource>,
) -> Option<&'a CompositionId> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let uses = |composition: &'a Composition| -> Vec<&'a CompositionId> {
        composition
            .nodes
            .iter()
            .filter_map(|node| match &node.op {
                NodeOp::Group { composition, .. } => Some(composition),
                NodeOp::Media { source_id, .. } => sources
                    .get(source_id)
                    .and_then(|source| source.composition.as_ref()),
                _ => None,
            })
            .filter(|id| by_id.contains_key(id))
            .collect()
    };
    let mut marks: std::collections::HashMap<&CompositionId, Mark> = compositions
        .iter()
        .map(|composition| (&composition.id, Mark::New))
        .collect();
    for root in compositions {
        if marks[&root.id] != Mark::New {
            continue;
        }
        let mut stack = vec![(&root.id, uses(root), 0_usize)];
        marks.insert(&root.id, Mark::Open);
        while let Some((current, next, at)) = stack.last_mut() {
            let Some(target) = next.get(*at).copied() else {
                marks.insert(current, Mark::Done);
                stack.pop();
                continue;
            };
            *at += 1;
            match marks[target] {
                Mark::Open => return Some(target),
                Mark::New => {
                    marks.insert(target, Mark::Open);
                    stack.push((target, uses(by_id[target]), 0));
                }
                Mark::Done => {}
            }
        }
    }
    None
}

fn shape_error(
    composition: &Composition,
    node: &CompositionNode,
    issue: crate::ShapeIssue,
) -> crate::ModelError {
    crate::ModelError::InvalidShape {
        owner: crate::ShapeOwner::Node {
            composition: composition.id.clone(),
            node: node.id.clone(),
        },
        at: issue.at,
        problem: issue.problem,
    }
}

/// Checks a node's built-in effect or transition, and the values a group node sets on its
/// target's built-in parameters, against their definitions.
fn check_builtin_effects(
    composition: &Composition,
    node: &CompositionNode,
    compositions: &std::collections::HashMap<&CompositionId, &Composition>,
) -> Result<(), crate::ModelError> {
    use crate::effect_spec::{EffectKind, EffectProblem, builtin_effect, check_builtin};
    let error = |id: &str, problem| crate::ModelError::InvalidEffect {
        owner: Box::new(crate::EffectOwner::Node {
            composition: composition.id.clone(),
            node: node.id.clone(),
        }),
        id: id.to_owned(),
        problem,
    };
    match &node.op {
        NodeOp::Effect { effect, inputs, .. } => {
            check_builtin(effect, EffectKind::Effect, Some(inputs))
                .map_err(|problem| error(&effect.id, problem))?;
        }
        NodeOp::Transition { effect, .. } => {
            check_builtin(effect, EffectKind::Transition, None)
                .map_err(|problem| error(&effect.id, problem))?;
        }
        NodeOp::Group {
            composition: target,
            controls,
            ..
        } => {
            let Some(target) = compositions.get(target) else {
                return Ok(());
            };
            for (name, value) in controls {
                let Some(control) = target.controls.iter().find(|control| &control.name == name)
                else {
                    continue;
                };
                let Some(effect) = target
                    .nodes
                    .iter()
                    .find(|inner| inner.id == control.node)
                    .and_then(|inner| inner.op.effect())
                else {
                    continue;
                };
                if let Some(param) =
                    builtin_effect(&effect.id).and_then(|spec| spec.param(&control.param))
                    && !param.accepts_animation(value)
                {
                    return Err(error(
                        &effect.id,
                        EffectProblem::InvalidParam(control.param.clone()),
                    ));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn media_node_valid(
    composition: &Composition,
    node: &NodeId,
    (source_id, source): (&SourceId, Option<&crate::MediaSource>),
    start: MediaTime,
    time_map: Option<&crate::NodeTimeMap>,
) -> Result<bool, crate::ModelError> {
    let visual = source.is_some_and(|source| {
        matches!(
            source.kind,
            crate::MediaKind::Video
                | crate::MediaKind::Image
                | crate::MediaKind::Generated
                | crate::MediaKind::Composition
        )
    });
    if !visual {
        return Err(crate::ModelError::InvalidNodeSource {
            composition: composition.id.clone(),
            node: node.clone(),
            source: source_id.clone(),
        });
    }
    if let Some(problem) = time_map.and_then(|map| map.problem(start)) {
        return Err(crate::ModelError::InvalidNodeTimeMap {
            composition: composition.id.clone(),
            node: node.clone(),
            problem,
        });
    }
    Ok(start.ticks() >= 0)
}

fn validate_node(
    composition: &Composition,
    node: &CompositionNode,
    sources: &std::collections::HashMap<&SourceId, &crate::MediaSource>,
    compositions: &std::collections::HashMap<&CompositionId, &Composition>,
    effect_resources: &std::collections::HashSet<&crate::EffectResourceId>,
    canvas: (u32, u32),
) -> Result<(), crate::ModelError> {
    use crate::ModelError;

    let invalid = || ModelError::InvalidNode {
        composition: composition.id.clone(),
        node: node.id.clone(),
    };
    let unit = |animation: &Animated<f32>| {
        crate::animation::valid_scalar_values(animation, |value| (0.0..=1.0).contains(&value))
    };
    let shape_error = |issue| shape_error(composition, node, issue);
    if node.bypass && !node.op.has_inputs() {
        return Err(invalid());
    }
    let valid = match &node.op {
        NodeOp::Clip {} | NodeOp::Matte { .. } | NodeOp::TimeOffset { .. } => true,
        NodeOp::Media {
            source_id,
            start,
            time_map,
            ..
        } => media_node_valid(
            composition,
            &node.id,
            (source_id, sources.get(source_id).copied()),
            *start,
            time_map.as_ref(),
        )?,
        NodeOp::Generator { generator, inputs } => {
            let owner = crate::project::GeneratorOwner::Node {
                composition: &composition.id,
                node: &node.id,
            };
            let checked = generator
                .validate_on(canvas.0, canvas.1)
                .and_then(|()| generator.check_image_inputs(Some(inputs)));
            match checked {
                Ok(()) => {
                    inputs.len() <= MAX_GENERATOR_INPUTS
                        && inputs
                            .keys()
                            .all(|name| crate::effect::valid_binding_name(name))
                }
                Err(issue) => match crate::project::generator_error(owner, issue) {
                    Some(error) => return Err(error),
                    None => false,
                },
            }
        }
        NodeOp::Effect { effect, inputs, .. } => {
            effect.is_valid()
                && inputs.len() <= MAX_EFFECT_INPUTS
                && inputs
                    .keys()
                    .all(|name| crate::effect::valid_binding_name(name))
        }
        NodeOp::Transition {
            effect, progress, ..
        } => effect.is_valid() && unit(progress),
        NodeOp::Transform { transform, .. } => transform.validate(),
        NodeOp::Merge { layers } => {
            layers.len() <= MAX_MERGE_LAYERS && layers.iter().all(|layer| unit(&layer.opacity))
        }
        NodeOp::KeyMix { opacity, .. } => unit(opacity),
        NodeOp::ShapeMask { masks, .. } => {
            crate::mask::validate_masks(masks).map_err(shape_error)?;
            masks.len() <= crate::MAX_CLIP_MASKS
        }
        NodeOp::Group {
            composition: target,
            inputs,
            controls,
        } => {
            let Some(target) = compositions.get(target) else {
                return Err(ModelError::UnknownGroupComposition {
                    composition: composition.id.clone(),
                    node: node.id.clone(),
                    target: target.clone(),
                });
            };
            inputs.len() == target.inputs.len()
                && controls.iter().all(|(name, value)| {
                    target.controls.iter().any(|control| &control.name == name)
                        && crate::effect::valid_param(value)
                })
        }
        NodeOp::GroupInput { index } => {
            usize::try_from(*index).is_ok_and(|index| index < composition.inputs.len())
        }
    };
    if !valid {
        return Err(invalid());
    }
    check_builtin_effects(composition, node, compositions)?;
    ensure_node_resources_exist(composition, node, effect_resources)
}

fn ensure_node_resources_exist(
    composition: &Composition,
    node: &CompositionNode,
    effect_resources: &std::collections::HashSet<&crate::EffectResourceId>,
) -> Result<(), crate::ModelError> {
    let generated = match &node.op {
        NodeOp::Generator {
            generator: Generator::Effect { effect },
            ..
        } => Some(effect),
        _ => None,
    };
    let missing = node.op.effect().or(generated).and_then(|effect| {
        effect
            .resources
            .values()
            .find(|resource| !effect_resources.contains(resource))
    });
    match missing {
        Some(resource) => Err(crate::ModelError::UnknownNodeResource {
            composition: composition.id.clone(),
            node: node.id.clone(),
            resource: resource.clone(),
        }),
        None => Ok(()),
    }
}

/// A node on a cycle, if any: the first, in document order, that a depth-first walk finds
/// on its own path.
fn cycle_member<'a>(
    composition: &'a Composition,
    positions: &std::collections::HashMap<&'a NodeId, usize>,
) -> Option<&'a NodeId> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let nodes = &composition.nodes;
    let mut marks = vec![Mark::New; nodes.len()];
    for root in 0..nodes.len() {
        if marks[root] != Mark::New {
            continue;
        }
        // Each entry is a node and how many of its inputs have been walked.
        let mut stack = vec![(root, 0_usize)];
        marks[root] = Mark::Open;
        while let Some((current, next)) = stack.last_mut() {
            let inputs = nodes[*current].op.inputs();
            let Some(input) = inputs.get(*next) else {
                marks[*current] = Mark::Done;
                stack.pop();
                continue;
            };
            *next += 1;
            let Some(target) = input.node().and_then(|id| positions.get(id)) else {
                continue;
            };
            match marks[*target] {
                Mark::Open => return Some(&nodes[*target].id),
                Mark::New => {
                    marks[*target] = Mark::Open;
                    stack.push((*target, 0));
                }
                Mark::Done => {}
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "composition_tests.rs"]
mod tests;
