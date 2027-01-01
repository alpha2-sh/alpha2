use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::graph_cache::{
    composite_cache_key, effect_cache_key_with_resources, named_inputs_key, sum_cache_key,
    transient_source_key, vector_cache_key,
};
use crate::{
    BlendMode, Color, EffectId, EffectParams, EffectResources, EffectRuntime, LayerTransform,
    RenderError, RenderSize, SourceView,
};

/// Stable handle to a node within one render graph.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub struct RenderNodeId {
    pub(crate) graph: u32,
    pub(crate) index: usize,
}

impl RenderNodeId {
    /// Returns the node's insertion-order index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.index
    }
}

/// Public category of a render graph node.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RenderNodeKind {
    /// Externally owned input texture.
    Source,
    /// Registered effect with one source and any declared named inputs.
    Effect,
    /// Registered two-input transition.
    Transition,
    /// Registered zero-input generator.
    Generator,
    /// Ordered layer composition.
    Composite,
    /// One source added up over several placements.
    Sum,
    /// A vector scene: fills drawn from tile coverage.
    Vector,
    /// A node's result kept inside a rectangle of pixels.
    Bounded,
}

/// Named images an effect node samples besides its source, sorted by name, one node per name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EffectInputs<'a> {
    values: Vec<(Cow<'a, str>, RenderNodeId)>,
}

impl<'a> EffectInputs<'a> {
    /// Creates an empty set, without allocating.
    #[must_use]
    pub const fn new() -> Self {
        Self { values: Vec::new() }
    }

    /// Adds or replaces one named input.
    #[must_use]
    pub fn with(mut self, name: impl Into<Cow<'a, str>>, node: RenderNodeId) -> Self {
        self.insert(name, node);
        self
    }

    /// Adds or replaces one named input in place.
    pub fn insert(&mut self, name: impl Into<Cow<'a, str>>, node: RenderNodeId) {
        let name = name.into();
        match self
            .values
            .binary_search_by(|(held, _)| held.as_ref().cmp(name.as_ref()))
        {
            Ok(index) => self.values[index].1 = node,
            Err(index) => self.values.insert(index, (name, node)),
        }
    }

    /// Whether no input is named.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The number of named inputs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Every input by name, in name order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, RenderNodeId)> {
        self.values
            .iter()
            .map(|(name, node)| (name.as_ref(), *node))
    }
}

/// One owned layer reference in a graph composition node.
#[derive(Copy, Clone, Debug)]
pub struct GraphLayer {
    /// Node whose result is sampled as this layer.
    pub source: RenderNodeId,
    /// Layer transform and opacity.
    pub visual: LayerTransform,
    /// Artistic blend operation.
    pub blend_mode: BlendMode,
}

/// An insertion-ordered, acyclic render program.
#[derive(Debug)]
pub struct RenderGraph<'a> {
    pub(crate) id: u32,
    pub(crate) size: RenderSize,
    pub(crate) nodes: Vec<RenderNode<'a>>,
    pub(crate) cache_keys: Vec<RenderCacheKey>,
    /// Whether each node's key is complete (no unkeyed source beneath it).
    pub(crate) stable: Vec<bool>,
    /// Each node's cache intent; `None` when not a candidate.
    pub(crate) intents: Vec<Option<crate::CacheIntent>>,
    pub(crate) output: Option<RenderNodeId>,
    /// Blend space for this graph's composites; `None` uses the renderer's.
    pub(crate) blend_space: Option<crate::BlendSpace>,
    pub(crate) blurs_at_full_size: bool,
    pub(crate) longest_side: u32,
    pub(crate) stop: Option<alpha2_media::CancelToken>,
    pub(crate) extents: Vec<RenderSize>,
    pub(crate) content_regions: Vec<crate::composite::PixelRect>,
}

static NEXT_GRAPH_ID: AtomicU32 = AtomicU32::new(1);

#[derive(Debug)]
pub(crate) enum RenderNode<'a> {
    Source(SourceView<'a>),
    Effect {
        effect: EffectId,
        source: RenderNodeId,
        inputs: EffectInputs<'a>,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    },
    Transition {
        effect: EffectId,
        from: RenderNodeId,
        to: RenderNodeId,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    },
    Generator {
        effect: EffectId,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    },
    Composite {
        layers: Vec<GraphLayer>,
        background: Option<Color>,
    },
    Sum {
        source: RenderNodeId,
        placements: Vec<LayerTransform>,
    },
    Vector {
        scene: std::sync::Arc<alpha2_geometry::VectorScene>,
    },
    Bounded {
        source: RenderNodeId,
        bounds: crate::composite::PixelRect,
    },
}

/// Deterministic 128-bit key for a source or rendered graph result.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub struct RenderCacheKey(pub(crate) u128);

impl RenderCacheKey {
    /// Creates a stable source key supplied by a decode or asset cache.
    #[must_use]
    pub const fn source(value: u64) -> Self {
        Self(value as u128)
    }

    /// Creates a key from all 128 bits. Keys not derived from a decoded source set high bits, so
    /// they never equal a [`Self::source`] key.
    #[must_use]
    pub const fn from_value(value: u128) -> Self {
        Self(value)
    }

    /// Returns the stable 128-bit representation.
    #[must_use]
    pub const fn value(self) -> u128 {
        self.0
    }
}

/// Structural or execution failure in a render graph.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GraphError {
    /// A node references an ID not already present in the graph.
    InvalidDependency,
    /// No final output node was selected.
    MissingOutput,
    /// An external source cannot be returned as an owned render result.
    SourceOutput,
    /// A registered shader kind does not match its graph node.
    EffectKindMismatch,
    /// A sum has more than [`crate::MAX_SUM_PLACEMENTS`] placements.
    TooManyPlacements,
    /// A rendering operation failed.
    Render(RenderError),
}

impl fmt::Display for GraphError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDependency => {
                formatter.write_str("render graph dependency must name an earlier node")
            }
            Self::MissingOutput => formatter.write_str("render graph has no selected output"),
            Self::SourceOutput => {
                formatter.write_str("render graph output must be a rendered node")
            }
            Self::EffectKindMismatch => {
                formatter.write_str("registered effect kind does not match its graph node")
            }
            Self::TooManyPlacements => {
                formatter.write_str("render graph sum has too many placements")
            }
            Self::Render(error) => write!(formatter, "render graph execution failed: {error}"),
        }
    }
}

impl std::error::Error for GraphError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Render(error) => Some(error),
            _ => None,
        }
    }
}

impl From<RenderError> for GraphError {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

impl GraphError {
    /// Converts to [`RenderError`], reporting structural faults as [`RenderError::InvalidGraph`].
    #[must_use]
    pub fn into_render_error(self) -> RenderError {
        match self {
            Self::Render(error) => error,
            Self::InvalidDependency
            | Self::MissingOutput
            | Self::SourceOutput
            | Self::EffectKindMismatch
            | Self::TooManyPlacements => RenderError::InvalidGraph,
        }
    }
}

impl<'a> RenderGraph<'a> {
    /// Creates an empty graph whose rendered nodes share one output size.
    #[must_use]
    pub fn new(size: RenderSize) -> Self {
        Self {
            id: NEXT_GRAPH_ID.fetch_add(1, Ordering::Relaxed),
            size,
            nodes: Vec::new(),
            cache_keys: Vec::new(),
            stable: Vec::new(),
            intents: Vec::new(),
            output: None,
            blend_space: None,
            blurs_at_full_size: false,
            longest_side: RenderSize::MAX_DIMENSION,
            stop: None,
            extents: Vec::new(),
            content_regions: Vec::new(),
        }
    }

    /// Draws the wide blurs added from here on at the output's size instead of on a reduced copy,
    /// whose rounding shows on a renderer that does not
    /// [store half floats](crate::EffectCatalog::stores_half_floats).
    pub const fn keep_blurs_at_full_size(&mut self) {
        self.blurs_at_full_size = true;
    }

    /// Bounds the pictures between the passes added from here on by the
    /// [longest side](crate::EffectCatalog::longest_side) a renderer can store. A blur of an
    /// output that leaves no room for a margin repeats what each pass drew at the border.
    pub fn set_longest_side(&mut self, pixels: u32) {
        self.longest_side = pixels.min(RenderSize::MAX_DIMENSION);
    }

    /// The size every rendered node of this graph has.
    #[must_use]
    pub const fn size(&self) -> RenderSize {
        self.size
    }

    /// Blends this graph's composites in `space` instead of the renderer default, so preview and
    /// export match.
    pub fn set_blend_space(&mut self, space: crate::BlendSpace) {
        self.blend_space = Some(space);
    }

    /// Ends the drawing of this graph between its steps once `stop` is cancelled.
    pub fn set_stop(&mut self, stop: Option<alpha2_media::CancelToken>) {
        self.stop = stop;
    }

    /// Whether the graph may still be drawn.
    ///
    /// # Errors
    /// [`RenderError::Stopped`] once the token of [`Self::set_stop`] is cancelled.
    pub fn check_stop(&self) -> Result<(), RenderError> {
        if self.is_stopped() {
            Err(RenderError::Stopped)
        } else {
            Ok(())
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(alpha2_media::CancelToken::is_cancelled)
    }

    /// Adds an externally owned source texture.
    pub fn add_source(&mut self, texture: SourceView<'a>) -> RenderNodeId {
        let key = transient_source_key(self.id, self.nodes.len());
        self.push(RenderNode::Source(texture), key, false)
    }

    /// Adds an external texture with a stable cache key.
    ///
    /// The key must cover everything the pixels depend on (content, frame, decode and conversion);
    /// results drawn from it can then be cached.
    pub fn add_source_with_key(
        &mut self,
        texture: SourceView<'a>,
        key: RenderCacheKey,
    ) -> RenderNodeId {
        self.push(RenderNode::Source(texture), key, true)
    }

    /// Adds a registered one-input effect node.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] unless `source` is earlier.
    pub fn add_effect(
        &mut self,
        effect: EffectId,
        source: RenderNodeId,
        params: EffectParams<'a>,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        self.add_effect_with_resources(effect, source, params, EffectResources::new(), runtime)
    }

    /// Adds a registered one-input effect node with external resources.
    ///
    /// Built-in Gaussian blur and glow expand into internal passes; the last is returned.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] unless `source` is earlier; for an expanded built-in, also
    /// [`RenderError::InvalidEffectParams`] for unknown or out-of-range parameters.
    pub fn add_effect_with_resources(
        &mut self,
        effect: EffectId,
        source: RenderNodeId,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        self.add_effect_with_inputs(
            effect,
            source,
            EffectInputs::new(),
            params,
            resources,
            runtime,
        )
    }

    /// Adds a registered effect node that also samples `inputs` by their declared names.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] unless `source` and every input are earlier,
    /// [`RenderError::InvalidEffectParams`] for named inputs on an expanded built-in, and otherwise
    /// the errors of [`Self::add_effect_with_resources`].
    pub fn add_effect_with_inputs(
        &mut self,
        effect: EffectId,
        source: RenderNodeId,
        inputs: EffectInputs<'a>,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        self.validate_dependency(source)?;
        for (_, input) in inputs.iter() {
            self.validate_dependency(input)?;
        }
        // Expanded built-ins take no resources or inputs; check before expanding so no node is
        // left.
        if !inputs.is_empty() && crate::gaussian_blur::expanded_passes(effect.as_str()).is_some() {
            return Err(RenderError::InvalidEffectParams.into());
        }
        if let Some(expanded) = self.add_expanded_effect(&effect, source, &params, runtime) {
            if resources.iter().next().is_some() {
                return Err(RenderError::InvalidEffectParams.into());
            }
            return expanded;
        }
        Ok(self.push_effect(
            effect, source, inputs, params, resources, runtime, self.size,
        ))
    }

    #[expect(clippy::too_many_arguments, reason = "the parts of an effect node")]
    fn push_effect(
        &mut self,
        effect: EffectId,
        source: RenderNodeId,
        inputs: EffectInputs<'a>,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
        extent: RenderSize,
    ) -> RenderNodeId {
        let source_key = self.cache_keys[source.index];
        let input_keys: &[RenderCacheKey] = if inputs.is_empty() {
            &[source_key]
        } else {
            &[source_key, named_inputs_key(&inputs, &self.cache_keys)]
        };
        let key = effect_cache_key_with_resources(
            b"effect", extent, &effect, input_keys, &params, &resources, runtime,
        );
        let stable =
            self.stable[source.index] && inputs.iter().all(|(_, input)| self.stable[input.index]);
        self.push_sized(
            RenderNode::Effect {
                effect,
                source,
                inputs,
                params,
                resources,
                runtime,
            },
            key,
            stable,
            extent,
        )
    }

    pub(crate) fn add_internal_effect(
        &mut self,
        id: &'static str,
        source: RenderNodeId,
        params: EffectParams<'a>,
        runtime: EffectRuntime,
        extent: RenderSize,
    ) -> Result<RenderNodeId, GraphError> {
        self.validate_dependency(source)?;
        Ok(self.push_effect(
            EffectId::from_static(id, 1),
            source,
            EffectInputs::new(),
            params,
            EffectResources::new(),
            runtime,
            extent,
        ))
    }

    pub(crate) fn extent(&self, node: RenderNodeId) -> RenderSize {
        self.extents[node.index]
    }

    /// Adds a registered generator node drawn from its parameters at the graph's size.
    pub fn add_generator(
        &mut self,
        effect: EffectId,
        params: EffectParams<'a>,
        runtime: EffectRuntime,
    ) -> RenderNodeId {
        self.add_generator_with_resources(effect, params, EffectResources::new(), runtime)
    }

    /// Adds a registered generator node that samples external resources by declared name.
    pub fn add_generator_with_resources(
        &mut self,
        effect: EffectId,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    ) -> RenderNodeId {
        let (effect, params) =
            crate::placed_generator::placed(&effect, &params).unwrap_or((effect, params));
        let key = effect_cache_key_with_resources(
            b"generator",
            self.size,
            &effect,
            &[],
            &params,
            &resources,
            runtime,
        );
        self.push(
            RenderNode::Generator {
                effect,
                params,
                resources,
                runtime,
            },
            key,
            true,
        )
    }

    /// Adds a vector scene drawn from tile coverage over transparency
    /// (see [`alpha2_geometry::VectorScene`]).
    ///
    /// Keyed by the scene, so an unchanged scene is a cache hit. Scene coordinates are this graph's
    /// pixels.
    pub fn add_vector(
        &mut self,
        scene: std::sync::Arc<alpha2_geometry::VectorScene>,
    ) -> RenderNodeId {
        let key = vector_cache_key(self.size, scene.key);
        self.push(RenderNode::Vector { scene }, key, true)
    }

    /// Adds a registered two-input transition node.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] unless both inputs are earlier.
    pub fn add_transition(
        &mut self,
        effect: EffectId,
        from: RenderNodeId,
        to: RenderNodeId,
        params: EffectParams<'a>,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        self.add_transition_with_resources(
            effect,
            from,
            to,
            params,
            EffectResources::new(),
            runtime,
        )
    }

    /// Adds a registered two-input transition node with external resources.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] unless both inputs are earlier.
    pub fn add_transition_with_resources(
        &mut self,
        effect: EffectId,
        from: RenderNodeId,
        to: RenderNodeId,
        params: EffectParams<'a>,
        resources: EffectResources,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        self.validate_dependency(from)?;
        self.validate_dependency(to)?;
        let key = effect_cache_key_with_resources(
            b"transition",
            self.size,
            &effect,
            &[self.cache_keys[from.index], self.cache_keys[to.index]],
            &params,
            &resources,
            runtime,
        );
        let stable = self.stable[from.index] && self.stable[to.index];
        Ok(self.push(
            RenderNode::Transition {
                effect,
                from,
                to,
                params,
                resources,
                runtime,
            },
            key,
            stable,
        ))
    }

    /// Adds an ordered layer-composition node over a transparent target.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] for a missing layer source.
    pub fn add_composite(&mut self, layers: Vec<GraphLayer>) -> Result<RenderNodeId, GraphError> {
        self.push_composite(layers, None)
    }

    /// Adds an ordered layer-composition node over a solid background.
    ///
    /// `background` acts as the bottom layer and is a premultiplied sRGB storage value, like
    /// [`crate::Renderer::render_solid`]'s color.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] for a missing layer source, or
    /// [`RenderError::InvalidColor`] for an out-of-range or non-premultiplied background.
    pub fn add_composite_over(
        &mut self,
        layers: Vec<GraphLayer>,
        background: Color,
    ) -> Result<RenderNodeId, GraphError> {
        if !background.is_valid() {
            return Err(GraphError::Render(RenderError::InvalidColor));
        }
        self.push_composite(layers, Some(background))
    }

    fn push_composite(
        &mut self,
        layers: Vec<GraphLayer>,
        background: Option<Color>,
    ) -> Result<RenderNodeId, GraphError> {
        for layer in &layers {
            self.validate_dependency(layer.source)?;
        }
        let key = composite_cache_key(self.size, &layers, background, &self.cache_keys);
        let stable = layers.iter().all(|layer| self.stable[layer.source.index]);
        Ok(self.push(RenderNode::Composite { layers, background }, key, stable))
    }

    /// Adds `source` summed over `placements`, each at its opacity, over a transparent target.
    ///
    /// Premultiplied color and alpha are added in the graph's blend space and clamped to 1, as
    /// [`BlendMode::PlusLighter`] adds them, and the total is stored once. Placements with zero
    /// opacity or zero scale add nothing; without placements the result is transparent.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] unless `source` is earlier, or
    /// [`GraphError::TooManyPlacements`] for more than [`crate::MAX_SUM_PLACEMENTS`].
    pub fn add_sum(
        &mut self,
        source: RenderNodeId,
        placements: Vec<LayerTransform>,
    ) -> Result<RenderNodeId, GraphError> {
        self.validate_dependency(source)?;
        if placements.len() > crate::MAX_SUM_PLACEMENTS {
            return Err(GraphError::TooManyPlacements);
        }
        let key = sum_cache_key(self.size, self.cache_keys[source.index], &placements);
        let stable = self.stable[source.index];
        Ok(self.push(RenderNode::Sum { source, placements }, key, stable))
    }

    /// Adds `source` kept inside `bounds` (graph pixels, clamped to the graph); every pixel outside
    /// is transparent.
    ///
    /// The GPU then stores only `bounds` while composite layers alone read the node, so a
    /// picture that covers a small part of the canvas holds its own size, not the canvas.
    /// When a composite layer scales or rotates the node, the compact GPU path antialiases the
    /// rectangle's edge with clamp sampling while the full-size and CPU paths bilinearly sample
    /// transparent pixels outside `bounds`, so callers that want identical edges must leave a
    /// transparent margin inside `bounds` around opaque content.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] unless `source` is earlier, or
    /// [`GraphError::SourceOutput`] when `source` is a source node.
    pub fn add_bounded(
        &mut self,
        source: RenderNodeId,
        bounds: alpha2_geometry::IRect,
    ) -> Result<RenderNodeId, GraphError> {
        self.validate_dependency(source)?;
        if matches!(self.nodes[source.index], RenderNode::Source(_)) {
            return Err(GraphError::SourceOutput);
        }
        let bounds = crate::composite::PixelRect::clamped(bounds, self.size);
        let key =
            crate::graph_cache::bounded_cache_key(self.size, self.cache_keys[source.index], bounds);
        let stable = self.stable[source.index];
        Ok(self.push(RenderNode::Bounded { source, bounds }, key, stable))
    }

    /// Selects the graph result.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] for an unknown node.
    pub fn set_output(&mut self, output: RenderNodeId) -> Result<(), GraphError> {
        self.validate_dependency(output)?;
        self.output = Some(output);
        Ok(())
    }

    /// The selected graph result, if one was selected.
    #[must_use]
    pub const fn output(&self) -> Option<RenderNodeId> {
        self.output
    }

    /// Returns the number of nodes in insertion order.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the public category of a node.
    #[must_use]
    pub fn node_kind(&self, id: RenderNodeId) -> Option<RenderNodeKind> {
        if id.graph == self.id {
            self.nodes.get(id.index).map(RenderNode::kind)
        } else {
            None
        }
    }

    /// Makes `node` a cache candidate under `intent`, used when its key is complete.
    /// [`crate::CacheIntent::Bypass`] excludes the node, its inputs and its dependents.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] for an unknown node.
    pub fn set_cache_intent(
        &mut self,
        node: RenderNodeId,
        intent: crate::CacheIntent,
    ) -> Result<(), GraphError> {
        self.validate_dependency(node)?;
        self.intents[node.index] = Some(intent);
        Ok(())
    }

    /// Whether `node`'s result can be cached, and if not, why.
    ///
    /// # Errors
    /// Returns [`GraphError::InvalidDependency`] for an unknown node.
    pub fn cache_eligibility(
        &self,
        node: RenderNodeId,
    ) -> Result<crate::CacheEligibility, GraphError> {
        self.validate_dependency(node)?;
        Ok(self.eligibility()[node.index])
    }

    /// Every node's eligibility. A bypass spreads down to inputs and up to dependents; a transient
    /// source only up.
    pub(crate) fn eligibility(&self) -> Vec<crate::CacheEligibility> {
        let count = self.nodes.len();
        let mut bypassed: Vec<bool> = self
            .intents
            .iter()
            .map(|intent| *intent == Some(crate::CacheIntent::Bypass))
            .collect();
        // Up: nodes are in dependency order, so inputs come first.
        for index in 0..count {
            if self.nodes[index]
                .dependencies()
                .any(|input| bypassed[input.index])
            {
                bypassed[index] = true;
            }
        }
        // Down: from each explicitly bypassed node to its inputs.
        let mut down: Vec<bool> = self
            .intents
            .iter()
            .map(|intent| *intent == Some(crate::CacheIntent::Bypass))
            .collect();
        for index in (0..count).rev() {
            if down[index] {
                for input in self.nodes[index].dependencies() {
                    down[input.index] = true;
                }
            }
        }
        (0..count)
            .map(|index| {
                if bypassed[index] || down[index] {
                    crate::CacheEligibility::Bypassed
                } else if self.stable[index] {
                    crate::CacheEligibility::Eligible
                } else {
                    crate::CacheEligibility::TransientSource
                }
            })
            .collect()
    }

    fn push(
        &mut self,
        node: RenderNode<'a>,
        cache_key: RenderCacheKey,
        stable: bool,
    ) -> RenderNodeId {
        self.push_sized(node, cache_key, stable, self.size)
    }

    fn push_sized(
        &mut self,
        node: RenderNode<'a>,
        cache_key: RenderCacheKey,
        stable: bool,
        extent: RenderSize,
    ) -> RenderNodeId {
        let id = RenderNodeId {
            graph: self.id,
            index: self.nodes.len(),
        };
        let region = self.content_region(&node, extent);
        self.extents.push(extent);
        self.content_regions.push(region);
        self.nodes.push(node);
        self.cache_keys.push(cache_key);
        self.stable.push(stable);
        self.intents.push(None);
        id
    }

    fn validate_dependency(&self, dependency: RenderNodeId) -> Result<(), GraphError> {
        if dependency.graph == self.id && dependency.index < self.nodes.len() {
            Ok(())
        } else {
            Err(GraphError::InvalidDependency)
        }
    }
}

impl RenderNodeKind {
    /// Label for pass timing ([`crate::PassTiming::label`]).
    pub(crate) const fn pass_label(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Effect => "effect",
            Self::Transition => "transition",
            Self::Generator => "generator",
            Self::Composite => "composite",
            Self::Sum => "sum",
            Self::Vector => "vector",
            Self::Bounded => "bounded",
        }
    }
}

impl RenderNode<'_> {
    pub(crate) const fn kind(&self) -> RenderNodeKind {
        match self {
            Self::Source(_) => RenderNodeKind::Source,
            Self::Effect { .. } => RenderNodeKind::Effect,
            Self::Transition { .. } => RenderNodeKind::Transition,
            Self::Generator { .. } => RenderNodeKind::Generator,
            Self::Composite { .. } => RenderNodeKind::Composite,
            Self::Sum { .. } => RenderNodeKind::Sum,
            Self::Vector { .. } => RenderNodeKind::Vector,
            Self::Bounded { .. } => RenderNodeKind::Bounded,
        }
    }

    pub(crate) fn dependencies(&self) -> impl Iterator<Item = RenderNodeId> + '_ {
        let (leading, inputs, layers): (_, &[(Cow<'_, str>, RenderNodeId)], &[GraphLayer]) =
            match self {
                Self::Source(_) | Self::Generator { .. } | Self::Vector { .. } => {
                    ([None, None], &[], &[])
                }
                Self::Effect { source, inputs, .. } => {
                    ([Some(*source), None], inputs.values.as_slice(), &[])
                }
                Self::Transition { from, to, .. } => ([Some(*from), Some(*to)], &[], &[]),
                Self::Sum { source, .. } | Self::Bounded { source, .. } => {
                    ([Some(*source), None], &[], &[])
                }
                Self::Composite { layers, .. } => ([None, None], &[], layers.as_slice()),
            };
        leading
            .into_iter()
            .flatten()
            .chain(inputs.iter().map(|(_, input)| *input))
            .chain(layers.iter().map(|layer| layer.source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_node_and_setting_refuses_a_node_of_another_graph_or_one_not_yet_added() {
        // Node ids carry their graph; every method must refuse another graph's node with the same
        // index.
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let effect = EffectId::new("test.effect".into(), 1);
        let mut other = RenderGraph::new(size);
        let foreign = other.add_generator(
            effect.clone(),
            EffectParams::new(),
            EffectRuntime::default(),
        );
        let mut graph = RenderGraph::new(size);
        let own = graph.add_generator(
            effect.clone(),
            EffectParams::new(),
            EffectRuntime::default(),
        );
        // The same index as a node of this graph, but another graph's.
        assert_eq!(foreign.index, own.index);
        let unknown = RenderNodeId {
            graph: graph.id,
            index: 1,
        };
        let layer = |source| GraphLayer {
            source,
            visual: crate::LayerTransform {
                position: [0.5, 0.5],
                anchor: [0.5, 0.5],
                scale: [1.0, 1.0],
                rotation_degrees: 0.0,
                opacity: 1.0,
            },
            blend_mode: crate::BlendMode::Normal,
        };
        for bad in [foreign, unknown] {
            let invalid = Err(GraphError::InvalidDependency);
            assert_eq!(
                graph.add_effect(
                    effect.clone(),
                    bad,
                    EffectParams::new(),
                    EffectRuntime::default()
                ),
                invalid
            );
            assert_eq!(
                graph.add_transition(
                    effect.clone(),
                    own,
                    bad,
                    EffectParams::new(),
                    EffectRuntime::default()
                ),
                invalid
            );
            assert_eq!(
                graph.add_transition(
                    effect.clone(),
                    bad,
                    own,
                    EffectParams::new(),
                    EffectRuntime::default()
                ),
                invalid
            );
            assert_eq!(graph.add_composite(vec![layer(own), layer(bad)]), invalid);
            assert_eq!(graph.add_sum(bad, vec![layer(own).visual]), invalid);
            assert_eq!(
                graph.add_composite_over(vec![layer(bad)], Color::BLACK),
                invalid
            );
            assert_eq!(graph.set_output(bad), Err(GraphError::InvalidDependency));
            assert_eq!(
                graph.set_cache_intent(bad, crate::CacheIntent::Pin),
                Err(GraphError::InvalidDependency)
            );
            assert_eq!(
                graph.cache_eligibility(bad),
                Err(GraphError::InvalidDependency)
            );
            assert_eq!(graph.node_kind(bad), None);
        }
        assert_eq!(graph.node_count(), 1);
        assert_eq!(graph.node_kind(own), Some(RenderNodeKind::Generator));
        // An out-of-range background is refused before its layers are looked at.
        assert_eq!(
            graph.add_composite_over(vec![layer(foreign)], Color::rgba(1.5, 0.0, 0.0, 1.0)),
            Err(GraphError::Render(RenderError::InvalidColor))
        );
        assert_eq!(graph.node_count(), 1);
    }

    fn generator(graph: &mut RenderGraph<'_>, id: &'static str) -> RenderNodeId {
        graph.add_generator(
            EffectId::from_static(id, 1),
            EffectParams::new(),
            EffectRuntime::default(),
        )
    }

    fn effect_with_inputs(
        graph: &mut RenderGraph<'static>,
        source: RenderNodeId,
        inputs: EffectInputs<'static>,
    ) -> Result<RenderNodeId, GraphError> {
        graph.add_effect_with_inputs(
            EffectId::from_static("test.multi-input", 1),
            source,
            inputs,
            EffectParams::new(),
            EffectResources::new(),
            EffectRuntime::default(),
        )
    }

    #[test]
    fn named_inputs_are_dependencies() {
        // A node read only as a named input is drawn before the effect.
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let mut graph = RenderGraph::new(size);
        let source = generator(&mut graph, "test.source");
        let map = generator(&mut graph, "test.map");
        let unused = generator(&mut graph, "test.unused");
        let effect = effect_with_inputs(&mut graph, source, EffectInputs::new().with("map", map))
            .expect("earlier nodes");
        graph.set_output(effect).expect("known output");
        let plan = graph.compile().expect("compiles");
        assert_eq!(plan.execution_order(), [source, map, effect]);
        assert_eq!(plan.last_use(map), Some(2));
        assert_eq!(plan.last_use(unused), None);
        let later = RenderNodeId {
            graph: graph.id,
            index: graph.node_count(),
        };
        assert_eq!(
            effect_with_inputs(&mut graph, source, EffectInputs::new().with("map", later)),
            Err(GraphError::InvalidDependency)
        );
    }

    #[test]
    fn named_inputs_on_a_built_in_drawn_as_passes_are_refused() {
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let mut graph = RenderGraph::new(size);
        let source = generator(&mut graph, "test.source");
        let map = generator(&mut graph, "test.map");
        let count = graph.node_count();
        for id in [crate::builtins::GAUSSIAN_BLUR_ID, crate::builtins::GLOW_ID] {
            assert_eq!(
                graph.add_effect_with_inputs(
                    EffectId::from_static(id, 1),
                    source,
                    EffectInputs::new().with("map", map),
                    EffectParams::new(),
                    EffectResources::new(),
                    EffectRuntime::default(),
                ),
                Err(GraphError::Render(RenderError::InvalidEffectParams)),
                "{id}"
            );
        }
        assert_eq!(graph.node_count(), count, "no pass is left behind");
    }

    #[test]
    fn a_named_input_is_part_of_the_cache_key() {
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let key = |build: &dyn Fn(&mut RenderGraph<'static>, [RenderNodeId; 3]) -> RenderNodeId| {
            let mut graph = RenderGraph::new(size);
            let nodes = [
                generator(&mut graph, "test.source"),
                generator(&mut graph, "test.map"),
                generator(&mut graph, "test.other-map"),
            ];
            let node = build(&mut graph, nodes);
            graph.cache_keys[node.index]
        };
        let named = |name: &'static str, input: usize| {
            key(&move |graph, nodes| {
                effect_with_inputs(
                    graph,
                    nodes[0],
                    EffectInputs::new().with(name, nodes[input]),
                )
                .expect("earlier nodes")
            })
        };
        assert_eq!(named("map", 1), named("map", 1));
        assert_ne!(named("map", 1), named("map", 2));
        assert_ne!(named("map", 1), named("mask", 1));
        let none = key(&|graph, nodes| {
            effect_with_inputs(graph, nodes[0], EffectInputs::new()).expect("earlier node")
        });
        assert_ne!(named("map", 1), none);
        let plain = key(&|graph, nodes| {
            graph
                .add_effect_with_resources(
                    EffectId::from_static("test.multi-input", 1),
                    nodes[0],
                    EffectParams::new(),
                    EffectResources::new(),
                    EffectRuntime::default(),
                )
                .expect("earlier node")
        });
        assert_eq!(none, plain);
    }

    fn placement(shift: f32) -> crate::LayerTransform {
        crate::LayerTransform {
            position: [0.5 + shift, 0.5],
            anchor: [0.5, 0.5],
            scale: [1.0, 1.0],
            rotation_degrees: 0.0,
            opacity: 0.25,
        }
    }

    #[test]
    fn a_sum_depends_on_its_source_and_takes_at_most_the_placements_one_pass_holds() {
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let mut graph = RenderGraph::new(size);
        let source = generator(&mut graph, "test.source");
        let unused = generator(&mut graph, "test.unused");
        assert_eq!(
            graph.add_sum(source, vec![placement(0.0); crate::MAX_SUM_PLACEMENTS + 1]),
            Err(GraphError::TooManyPlacements)
        );
        assert_eq!(
            GraphError::TooManyPlacements.into_render_error(),
            RenderError::InvalidGraph
        );
        assert_eq!(graph.node_count(), 2);
        let sum = graph
            .add_sum(source, vec![placement(0.0); crate::MAX_SUM_PLACEMENTS])
            .expect("as many as a pass holds");
        assert_eq!(graph.node_kind(sum), Some(RenderNodeKind::Sum));
        graph.set_output(sum).expect("known output");
        let plan = graph.compile().expect("compiles");
        assert_eq!(plan.execution_order(), [source, sum]);
        assert_eq!(plan.last_use(source), Some(1));
        assert_eq!(plan.last_use(unused), None);
        assert_eq!(
            graph.cache_eligibility(sum),
            Ok(crate::CacheEligibility::Eligible)
        );
    }

    #[test]
    fn a_sum_is_keyed_apart_from_a_composite_and_by_every_placement() {
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let key = |build: &dyn Fn(&mut RenderGraph<'static>, [RenderNodeId; 2]) -> RenderNodeId| {
            let mut graph = RenderGraph::new(size);
            let nodes = [
                generator(&mut graph, "test.source"),
                generator(&mut graph, "test.other-source"),
            ];
            let node = build(&mut graph, nodes);
            graph.cache_keys[node.index]
        };
        let sum = |source: usize, placements: Vec<crate::LayerTransform>| {
            key(&move |graph, nodes| {
                graph
                    .add_sum(nodes[source], placements.clone())
                    .expect("earlier node")
            })
        };
        let placements = vec![placement(0.0), placement(0.1), placement(0.2)];
        let base = sum(0, placements.clone());
        assert_eq!(base, sum(0, placements.clone()));
        assert_ne!(base, sum(1, placements.clone()));
        assert_ne!(base, sum(0, placements[..2].to_vec()));
        let mut reordered = placements.clone();
        reordered.swap(0, 2);
        assert_ne!(base, sum(0, reordered));
        let edits: [fn(&mut crate::LayerTransform); 8] = [
            |placement| placement.position[0] += 0.01,
            |placement| placement.position[1] += 0.01,
            |placement| placement.anchor[0] += 0.01,
            |placement| placement.anchor[1] += 0.01,
            |placement| placement.scale[0] += 0.01,
            |placement| placement.scale[1] += 0.01,
            |placement| placement.rotation_degrees += 1.0,
            |placement| placement.opacity += 0.01,
        ];
        for index in 0..placements.len() {
            for (field, edit) in edits.iter().enumerate() {
                let mut changed = placements.clone();
                edit(&mut changed[index]);
                assert_ne!(base, sum(0, changed), "placement {index}, field {field}");
            }
        }
        let as_layers = |blend_mode: crate::BlendMode| {
            let placements = placements.clone();
            key(&move |graph, nodes| {
                graph
                    .add_composite(
                        placements
                            .iter()
                            .map(|visual| GraphLayer {
                                source: nodes[0],
                                visual: *visual,
                                blend_mode,
                            })
                            .collect(),
                    )
                    .expect("earlier node")
            })
        };
        assert_ne!(base, as_layers(crate::BlendMode::PlusLighter));
        assert_ne!(base, as_layers(crate::BlendMode::Normal));
        let one = sum(0, placements[..1].to_vec());
        let one_layer = key(&|graph, nodes| {
            graph
                .add_composite(vec![GraphLayer {
                    source: nodes[0],
                    visual: placement(0.0),
                    blend_mode: crate::BlendMode::Normal,
                }])
                .expect("earlier node")
        });
        assert_ne!(one, one_layer);
    }

    #[test]
    fn a_graph_compiles_only_once_an_output_is_chosen() {
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let mut graph = RenderGraph::new(size);
        let output = graph.add_composite(Vec::new()).expect("empty clear node");
        assert_eq!(graph.compile().err(), Some(GraphError::MissingOutput));
        assert_eq!(
            GraphError::MissingOutput.into_render_error(),
            RenderError::InvalidGraph
        );
        graph.set_output(output).expect("known output");
        assert_eq!(
            graph.compile().expect("compiles").execution_order(),
            [output]
        );
    }
}
