//! Runs a render graph on the CPU with the GPU executor's walk (`graph_execute.rs`), drawing
//! each node into a [`CpuImage`] by row bands.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use alpha2_media::{CancelToken, YuvEncoding};
use web_time::Instant;

use super::CpuRenderer;
use super::composite::{CompositeSettings, LayerInput, composite};
use super::half;
use super::image::{CpuImage, PixelBox};
use super::kernels::{CpuLut, KernelContext, KernelScratch};
use super::renderer::add_elapsed;
use crate::graph::{RenderGraph, RenderNode, RenderNodeId};
use crate::graph_cache::renderer_node_key;
use crate::{
    CacheEligibility, CacheIntent, EffectId, EffectKind, EffectParams, EffectResources,
    EffectRuntime, GraphError, RenderCacheKey, RenderError, RenderSize, Yuv420pTargets,
};

struct KernelNode<'a> {
    effect: &'a EffectId,
    kind: EffectKind,
    source_a: Option<RenderNodeId>,
    source_b: Option<RenderNodeId>,
    inputs: Vec<(&'a str, RenderNodeId)>,
    params: &'a EffectParams<'a>,
    resources: &'a EffectResources,
    runtime: EffectRuntime,
}

impl CpuRenderer {
    /// Draws the reachable part of `graph` and returns its output.
    ///
    /// # Errors
    /// A structural error or the first pass failure: [`RenderError::UnknownEffect`] for an effect
    /// without a CPU kernel, [`RenderError::InvalidSource`] for a GPU source.
    #[allow(clippy::too_many_lines)]
    pub fn execute_graph(&self, graph: &RenderGraph<'_>) -> Result<Arc<CpuImage>, GraphError> {
        self.frame_pool.next_frame();
        let started = Instant::now();
        let quality = self.quality_controls();
        let plan = graph.compile()?;
        if matches!(graph.nodes[plan.output.index], RenderNode::Source(_)) {
            return Err(GraphError::SourceOutput);
        }
        let blend_space = graph.blend_space.unwrap_or(self.blend_space);
        let cached =
            self.cached_results(graph, &plan.order, plan.output, blend_space.shader_value());
        let mut outputs: Vec<Option<Arc<CpuImage>>> = vec![None; graph.nodes.len()];
        let mut inserts = Vec::new();
        let mut drawn = 0_u64;
        let mut high_water = 0_u64;
        for (position, node) in plan.order.iter().copied().enumerate() {
            if let Some(hit) = cached.hits[node.index].clone() {
                outputs[node.index] = Some(hit);
                release_inputs(graph, &plan.last_use, &mut outputs, node, position);
                continue;
            }
            if !cached.needed[node.index] {
                release_inputs(graph, &plan.last_use, &mut outputs, node, position);
                continue;
            }
            graph.check_stop()?;
            let node_started = Instant::now();
            let image = match &graph.nodes[node.index] {
                RenderNode::Source(view) => {
                    let source = view.cpu_source().ok_or(RenderError::InvalidSource)?;
                    source.presented(self)
                }
                RenderNode::Effect {
                    effect,
                    source,
                    inputs,
                    params,
                    resources,
                    runtime,
                } => Arc::new(self.draw_kernel(
                    graph.extent(node),
                    &outputs,
                    &KernelNode {
                        effect,
                        kind: EffectKind::Effect,
                        source_a: Some(*source),
                        source_b: None,
                        inputs: inputs.iter().collect(),
                        params,
                        resources,
                        runtime: *runtime,
                    },
                )?),
                RenderNode::Transition {
                    effect,
                    from,
                    to,
                    params,
                    resources,
                    runtime,
                } => Arc::new(self.draw_kernel(
                    graph.extent(node),
                    &outputs,
                    &KernelNode {
                        effect,
                        kind: EffectKind::Transition,
                        source_a: Some(*from),
                        source_b: Some(*to),
                        inputs: Vec::new(),
                        params,
                        resources,
                        runtime: *runtime,
                    },
                )?),
                RenderNode::Generator {
                    effect,
                    params,
                    resources,
                    runtime,
                } => Arc::new(self.draw_kernel(
                    graph.extent(node),
                    &outputs,
                    &KernelNode {
                        effect,
                        kind: EffectKind::Generator,
                        source_a: None,
                        source_b: None,
                        inputs: Vec::new(),
                        params,
                        resources,
                        runtime: *runtime,
                    },
                )?),
                RenderNode::Vector { scene } => {
                    let stop = graph.stop.as_ref();
                    Arc::new(super::vector::draw(
                        &self.workers,
                        &self.frame_pool,
                        &self.coverage,
                        scene,
                        graph.size,
                        blend_space,
                        &|| stop.is_some_and(CancelToken::is_cancelled),
                    )?)
                }
                RenderNode::Composite { layers, background } => {
                    let inputs = layers
                        .iter()
                        .map(|layer| LayerInput {
                            image: output(&outputs, layer.source),
                            visual: layer.visual,
                            blend_mode: layer.blend_mode,
                        })
                        .collect::<Vec<_>>();
                    Arc::new(composite(
                        &self.workers,
                        &self.frame_pool,
                        &inputs,
                        CompositeSettings {
                            size: graph.size,
                            background: *background,
                            blend_space,
                            max_filter_samples: quality.max_filter_samples,
                        },
                    )?)
                }
                RenderNode::Bounded { source, bounds } => shared_output(&outputs, *source)
                    .kept_within(
                        PixelBox {
                            x: bounds.x,
                            y: bounds.y,
                            width: bounds.width,
                            height: bounds.height,
                        },
                        &self.frame_pool,
                    ),
                RenderNode::Sum { source, placements } => Arc::new(super::sum::sum(
                    &self.workers,
                    &self.frame_pool,
                    output(&outputs, *source),
                    placements,
                    CompositeSettings {
                        size: graph.size,
                        background: None,
                        blend_space,
                        max_filter_samples: quality.max_filter_samples,
                    },
                )?),
            };
            let stage = match &graph.nodes[node.index] {
                RenderNode::Source(_) | RenderNode::Bounded { .. } => None,
                RenderNode::Effect { .. }
                | RenderNode::Transition { .. }
                | RenderNode::Generator { .. } => Some(&self.stats.kernel_micros),
                RenderNode::Vector { .. } => Some(&self.stats.vector_micros),
                RenderNode::Composite { .. } | RenderNode::Sum { .. } => {
                    Some(&self.stats.composite_micros)
                }
            };
            if let Some(counter) = stage {
                add_elapsed(counter, node_started);
                drawn += 1;
            }
            if let Some((key, pinned)) = cached.store[node.index] {
                inserts.push((key, Arc::clone(&image), pinned));
            }
            outputs[node.index] = Some(image);
            high_water = high_water.max(
                outputs
                    .iter()
                    .flatten()
                    .map(|image| image.retained_bytes())
                    .sum(),
            );
            release_inputs(graph, &plan.last_use, &mut outputs, node, position);
        }
        let image = outputs[plan.output.index]
            .take()
            .ok_or(GraphError::SourceOutput)?;
        self.keep_results(cached.clears, &inserts);
        self.stats.graphs.fetch_add(1, Ordering::Relaxed);
        self.stats.nodes.fetch_add(drawn, Ordering::Relaxed);
        add_elapsed(&self.stats.render_micros, started);
        self.stats
            .image_high_water_bytes
            .fetch_max(high_water, Ordering::Relaxed);
        Ok(image)
    }

    /// Draws `graph` and packs it as YUV420 with `encoding` directly into the caller's planes; the
    /// CPU counterpart of [`crate::Renderer::render_graph_yuv420p`].
    ///
    /// # Errors
    /// [`Self::execute_graph`]'s errors, [`RenderError::TextureReadback`] for an odd size or a
    /// target too small, and [`RenderError::UnsupportedOutputColor`] for an unpackable color.
    pub fn render_graph_into_yuv420p(
        &self,
        graph: &RenderGraph<'_>,
        encoding: YuvEncoding,
        targets: &mut Yuv420pTargets<'_>,
    ) -> Result<(), RenderError> {
        let image = self
            .execute_graph(graph)
            .map_err(GraphError::into_render_error)?;
        let started = Instant::now();
        super::pack::pack_yuv420p(&self.workers, &image, encoding, targets)?;
        add_elapsed(&self.stats.render_micros, started);
        add_elapsed(&self.stats.pack_micros, started);
        Ok(())
    }

    fn draw_kernel(
        &self,
        extent: RenderSize,
        outputs: &[Option<Arc<CpuImage>>],
        node: &KernelNode<'_>,
    ) -> Result<CpuImage, GraphError> {
        let entry = self.entry(node.effect).ok_or(RenderError::UnknownEffect)?;
        let definition = &entry.definition;
        if definition.kind != node.kind {
            return Err(GraphError::EffectKindMismatch);
        }
        crate::runtime_effect::validate_runtime(node.runtime)?;
        crate::runtime_effect::validate_params(&definition.params, node.params)?;
        if node
            .resources
            .iter()
            .any(|(name, _)| !definition.resources.iter().any(|spec| spec.name == name))
        {
            return Err(RenderError::InvalidEffectParams.into());
        }
        let mut held: Vec<(&str, std::sync::Arc<CpuLut>)> =
            Vec::with_capacity(definition.resources.len());
        for spec in &definition.resources {
            let id = node
                .resources
                .get(&spec.name)
                .ok_or(RenderError::MissingEffectResource)?;
            let lut = self
                .resource(id)
                .ok_or(RenderError::MissingEffectResource)?;
            held.push((spec.name.as_str(), lut));
        }
        let resources: Vec<(&str, &CpuLut)> =
            held.iter().map(|(name, lut)| (*name, &**lut)).collect();
        if node
            .inputs
            .iter()
            .any(|(name, _)| !definition.inputs.iter().any(|spec| spec.name == *name))
        {
            return Err(RenderError::InvalidEffectParams.into());
        }
        let mut inputs = Vec::with_capacity(definition.inputs.len());
        for spec in &definition.inputs {
            let (_, input) = node
                .inputs
                .iter()
                .find(|(name, _)| *name == spec.name)
                .ok_or(RenderError::MissingEffectInput)?;
            inputs.push((spec.name.as_str(), output(outputs, *input)));
        }
        let transparent = CpuImage::transparent(extent);
        let source_a = node.source_a.map_or(&transparent, |id| output(outputs, id));
        let source_b = node.source_b.map_or(source_a, |id| output(outputs, id));
        let context = KernelContext {
            size: extent,
            definition,
            params: node.params,
            runtime: node.runtime,
            max_filter_samples: self.quality_controls().max_filter_samples,
            source_a,
            source_b,
            texels: [source_a.texels(), source_b.texels()],
            inputs: &inputs,
            resources: &resources,
            instructions: self.instructions,
        };
        let kernel = entry.kernel;
        let same_pixels = [source_a, source_b]
            .into_iter()
            .chain(inputs.iter().map(|(_, image)| *image))
            .all(|image| image.size() == extent);
        let bounds = if same_pixels || kernel.bounds_resample() {
            kernel.bounds(&context)
        } else {
            PixelBox::whole(extent)
        }
        .intersect(PixelBox::whole(extent));
        if bounds.is_empty() {
            return Ok(CpuImage::transparent(extent));
        }
        let width = bounds.width as usize;
        let mut pixels = self.frame_pool.take(bounds.pixels());
        self.workers.weighted_bands_with(
            &mut pixels,
            width,
            width * kernel.samples_per_pixel(&context),
            || (vec![[0.0_f32; 4]; width], KernelScratch::default()),
            |(row, scratch), first_row, band| {
                row.fill([0.0; 4]);
                for (index, line) in band.chunks_mut(width).enumerate() {
                    #[allow(clippy::cast_possible_truncation)]
                    let y = bounds.y + (first_row + index) as u32;
                    kernel.row(&context, scratch, y, bounds.x, row);
                    self.instructions.run(half::StoreRow {
                        values: row,
                        stored: line,
                    });
                }
            },
        );
        Ok(CpuImage::pooled(extent, bounds, pixels, &self.frame_pool))
    }

    /// Stores drawn results unless the cache was cleared since `clears` was read with the lookups;
    /// mirrors `Renderer::complete_graph_work`.
    pub(crate) fn keep_results(
        &self,
        clears: u64,
        inserts: &[(RenderCacheKey, Arc<CpuImage>, bool)],
    ) {
        if inserts.is_empty() {
            return;
        }
        let mut cache = self.lock_cache();
        if cache.clears() == clears {
            for (key, image, pinned) in inserts {
                cache.insert(*key, image, *pinned);
            }
        }
    }

    /// Result-cache lookups, as the GPU executor's `cached_results`.
    fn cached_results(
        &self,
        graph: &RenderGraph<'_>,
        order: &[RenderNodeId],
        output: RenderNodeId,
        blend_space: f32,
    ) -> CachedResults {
        let count = graph.nodes.len();
        let mut cached = CachedResults {
            hits: vec![None; count],
            store: vec![None; count],
            needed: vec![true; count],
            clears: 0,
        };
        if graph.intents.iter().all(Option::is_none) {
            return cached;
        }
        let mut cache = self.lock_cache();
        if !cache.enabled() {
            return cached;
        }
        cached.clears = cache.clears();
        cache.next_graph();
        let eligibility = graph.eligibility();
        let (mut hits, mut misses, mut ineligible) = (0, 0, 0);
        cached.needed = vec![false; count];
        cached.needed[output.index] = true;
        for node in order.iter().rev() {
            if !cached.needed[node.index] {
                continue;
            }
            if let Some(intent) = graph.intents[node.index] {
                if eligibility[node.index] == CacheEligibility::Eligible {
                    let key = renderer_node_key(graph.cache_keys[node.index], blend_space);
                    let pinned = intent == CacheIntent::Pin;
                    if let Some(image) = cache.get(key, pinned) {
                        cached.hits[node.index] = Some(image);
                        hits += 1;
                        continue;
                    }
                    cached.store[node.index] = Some((key, pinned));
                    misses += 1;
                } else if intent != CacheIntent::Bypass {
                    ineligible += 1;
                }
            }
            for input in graph.nodes[node.index].dependencies() {
                cached.needed[input.index] = true;
            }
        }
        let skipped = order
            .iter()
            .filter(|node| {
                !cached.needed[node.index]
                    && cached.hits[node.index].is_none()
                    && !matches!(graph.nodes[node.index], RenderNode::Source(_))
            })
            .count() as u64;
        cache.record(hits, misses, ineligible, skipped);
        cached
    }
}

struct CachedResults {
    hits: Vec<Option<Arc<CpuImage>>>,
    store: Vec<Option<(RenderCacheKey, bool)>>,
    needed: Vec<bool>,
    /// The cache's clear count read with the lookups.
    clears: u64,
}

fn output(outputs: &[Option<Arc<CpuImage>>], node: RenderNodeId) -> &CpuImage {
    shared_output(outputs, node)
}

fn shared_output(outputs: &[Option<Arc<CpuImage>>], node: RenderNodeId) -> &Arc<CpuImage> {
    outputs[node.index]
        .as_ref()
        .expect("compiled dependency has an output")
}

/// Drops the results `node` was the last to read.
fn release_inputs(
    graph: &RenderGraph<'_>,
    last_use: &[Option<usize>],
    outputs: &mut [Option<Arc<CpuImage>>],
    node: RenderNodeId,
    position: usize,
) {
    for dependency in graph.nodes[node.index].dependencies() {
        if last_use[dependency.index] == Some(position) {
            outputs[dependency.index] = None;
        }
    }
}
