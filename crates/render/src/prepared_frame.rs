//! One frame's graph resolved once, before anything is encoded.

use crate::composite::{LayerTier, PixelRect};
use crate::graph::{RenderGraph, RenderNode, RenderNodeId};
use crate::registry::RegisteredEffect;
use crate::sum::{PreparedSum, SUM_UNIFORM_FLOATS, is_identity_placement, sum_bounds};
use crate::uniform::{
    BATCH_UNIFORM_FLOATS, RUNTIME_UNIFORM_WORDS, aligned_uniform_end, float_uniform_bytes,
    param_uniform_bytes,
};
use crate::yuv::SourceWorkTicket;
use crate::{RenderSize, Renderer, Shared};

pub(crate) struct PreparedFrame {
    nodes: Vec<PreparedNode>,
}

pub(crate) enum PreparedNode {
    Nothing,
    Effect(Option<Shared<RegisteredEffect>>),
    Composite(PreparedComposite),
    Sum(PreparedSum),
    Vector {
        scene: Option<Result<Box<crate::vector::PreparedVector>, crate::RenderError>>,
    },
    Bounded {
        compact: bool,
    },
}

pub(crate) struct PreparedComposite {
    pub(crate) drawn: Vec<(usize, PixelRect, LayerTier)>,
    pub(crate) batches: Vec<PreparedBatch>,
    pub(crate) pass: alpha2_gpu::PassKey,
}

pub(crate) struct PreparedBatch {
    pub(crate) layers: std::ops::Range<usize>,
    pub(crate) bounds: PixelRect,
    pub(crate) region: PixelRect,
    pub(crate) work: crate::FrameCost,
}

impl PreparedComposite {
    pub(crate) fn work(&self) -> crate::FrameCost {
        self.batches
            .iter()
            .fold(crate::FrameCost::default(), |mut total, batch| {
                total.add_cost(batch.work);
                total
            })
    }
}

impl PreparedFrame {
    pub(crate) fn node(&self, node: RenderNodeId) -> &PreparedNode {
        &self.nodes[node.index]
    }

    pub(crate) fn registration(&self, node: RenderNodeId) -> Option<&Shared<RegisteredEffect>> {
        match self.node(node) {
            PreparedNode::Effect(registered) => registered.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn vector(
        &self,
        node: RenderNodeId,
    ) -> Option<&Result<Box<crate::vector::PreparedVector>, crate::RenderError>> {
        match self.node(node) {
            PreparedNode::Vector { scene } => scene.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn prepare_vectors<'a>(
        &mut self,
        renderer: &Renderer,
        graph: &RenderGraph<'_>,
        drawn: impl Iterator<Item = &'a RenderNodeId>,
    ) {
        let blend_space = graph.blend_space.unwrap_or(renderer.blend_space);
        for node in drawn {
            if let (RenderNode::Vector { scene }, PreparedNode::Vector { scene: prepared }) =
                (&graph.nodes[node.index], &mut self.nodes[node.index])
            {
                *prepared = Some(
                    renderer
                        .prepare_vector(scene, graph.size, blend_space)
                        .map(Box::new),
                );
            }
        }
    }

    pub(crate) fn compact_bounds(
        &self,
        graph: &RenderGraph<'_>,
        node: RenderNodeId,
    ) -> Option<PixelRect> {
        compact_bounds(&self.nodes, graph, node)
    }

    pub(crate) fn layer_visual(
        &self,
        graph: &RenderGraph<'_>,
        layer: &crate::GraphLayer,
    ) -> crate::LayerTransform {
        self.compact_bounds(graph, layer.source)
            .map_or(layer.visual, |bounds| {
                within_bounds(layer.visual, bounds, graph.size)
            })
    }

    pub(crate) fn composite(&self, node: RenderNodeId) -> Option<&PreparedComposite> {
        match self.node(node) {
            PreparedNode::Composite(composite) => Some(composite),
            _ => None,
        }
    }

    pub(crate) fn sum(&self, node: RenderNodeId) -> Option<&PreparedSum> {
        match self.node(node) {
            PreparedNode::Sum(sum) => Some(sum),
            _ => None,
        }
    }

    pub(crate) fn uniform_capacity(
        &self,
        sources: &[SourceWorkTicket<'_>],
        order: &[RenderNodeId],
        pack: FramePack,
        alignment: u64,
    ) -> u64 {
        let cursor = source_uniform_end(0, sources, alignment);
        let cursor = order
            .iter()
            .fold(cursor, |cursor, node| match self.node(*node) {
                PreparedNode::Effect(registered) => effect_uniform_end(
                    cursor,
                    registered
                        .as_ref()
                        .map_or(0, |registered| registered.definition.params.len()),
                    alignment,
                ),
                PreparedNode::Composite(composite) => {
                    composite_uniform_end(cursor, composite, alignment)
                }
                PreparedNode::Sum(sum) if !sum.drawn.is_empty() => {
                    aligned_uniform_end(cursor, float_uniform_bytes(SUM_UNIFORM_FLOATS), alignment)
                }
                PreparedNode::Vector {
                    scene: Some(Ok(scene)),
                } => aligned_uniform_end(cursor, scene.uniform_bytes(alignment), alignment),
                PreparedNode::Nothing
                | PreparedNode::Sum(_)
                | PreparedNode::Vector { .. }
                | PreparedNode::Bounded { .. } => cursor,
            });
        match pack {
            FramePack::Nothing => cursor,
            FramePack::Yuv420p | FramePack::Nv12 => {
                aligned_uniform_end(cursor, crate::readback::YUV_PACK_UNIFORM_BYTES, alignment)
            }
            FramePack::Layout(_) => aligned_uniform_end(
                cursor,
                crate::readback::LAYOUT_PACK_UNIFORM_BYTES,
                alignment,
            ),
        }
    }
}

impl FramePack {
    pub(crate) fn work(self, size: RenderSize) -> crate::FrameCost {
        match self {
            Self::Nothing => crate::FrameCost::default(),
            Self::Yuv420p | Self::Nv12 => {
                let mut work = crate::readback::pack_luma_work(size);
                work.add_cost(crate::readback::pack_chroma_work(size));
                work
            }
            Self::Layout(layout) => crate::readback::layout_pack_work(size, layout),
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum FramePack {
    Nothing,
    Yuv420p,
    Nv12,
    Layout(alpha2_media::PixelLayout),
}

pub(crate) fn composite_uniform_capacity(composite: &PreparedComposite, alignment: u64) -> u64 {
    composite_uniform_end(0, composite, alignment)
}

fn composite_uniform_end(cursor: u64, composite: &PreparedComposite, alignment: u64) -> u64 {
    (0..composite.batches.len()).fold(cursor, |cursor, _| {
        aligned_uniform_end(cursor, float_uniform_bytes(BATCH_UNIFORM_FLOATS), alignment)
    })
}

pub(crate) fn source_uniform_capacity(sources: &[SourceWorkTicket<'_>], alignment: u64) -> u64 {
    source_uniform_end(0, sources, alignment)
}

fn source_uniform_end(cursor: u64, sources: &[SourceWorkTicket<'_>], alignment: u64) -> u64 {
    sources.iter().fold(cursor, |cursor, work| {
        aligned_uniform_end(cursor, work.uniform_bytes(), alignment)
    })
}

impl Renderer {
    pub(crate) fn prepare_frame(
        &self,
        graph: &RenderGraph<'_>,
        order: &[RenderNodeId],
    ) -> PreparedFrame {
        let mut nodes = (0..graph.nodes.len())
            .map(|_| PreparedNode::Nothing)
            .collect::<Vec<_>>();
        for (node, compact) in compact_bounded(graph, order) {
            nodes[node] = PreparedNode::Bounded { compact };
        }
        for node in order {
            let prepared = match &graph.nodes[node.index] {
                RenderNode::Source(_) | RenderNode::Bounded { .. } => continue,
                RenderNode::Effect { effect, .. }
                | RenderNode::Transition { effect, .. }
                | RenderNode::Generator { effect, .. } => {
                    PreparedNode::Effect(self.effects().get(effect))
                }
                RenderNode::Composite { layers, .. } => {
                    let placed = layers
                        .iter()
                        .map(|layer| match compact_bounds(&nodes, graph, layer.source) {
                            Some(bounds) => PlacedLayer {
                                visual: within_bounds(layer.visual, bounds, graph.size),
                                texture: compact_size(bounds),
                                content: None,
                            },
                            None => PlacedLayer {
                                visual: layer.visual,
                                texture: layer_texture_size(graph, layer.source),
                                content: layer_content(graph, layer),
                            },
                        })
                        .collect::<Vec<_>>();
                    PreparedNode::Composite(self.prepare_composite(placed.into_iter(), graph.size))
                }
                RenderNode::Sum { source, placements } => PreparedNode::Sum(self.prepare_sum(
                    placements,
                    layer_texture_size(graph, *source),
                    graph.size,
                )),
                RenderNode::Vector { .. } => PreparedNode::Vector { scene: None },
            };
            nodes[node.index] = prepared;
        }
        PreparedFrame { nodes }
    }

    pub(crate) fn prepare_composite(
        &self,
        layers: impl Iterator<Item = PlacedLayer>,
        size: RenderSize,
    ) -> PreparedComposite {
        let layers = layers.collect::<Vec<_>>();
        let drawn = self.drawn_content_layers(
            layers.iter().map(|layer| (layer.visual, layer.content)),
            size,
        );
        let max_filter_samples = self.quality_controls().max_filter_samples;
        let batches = crate::composite::composite_batches(&drawn, self.composite_batch_layers())
            .into_iter()
            .map(|(range, bounds)| {
                let region = crate::composite::batch_region(bounds, size);
                let mut work =
                    crate::FrameCost::of(crate::composite::COMPOSITE_PASS_COST, region.area());
                for (index, layer_bounds, _) in &drawn[range.clone()] {
                    let PlacedLayer {
                        visual, texture, ..
                    } = layers[*index];
                    let samples =
                        crate::composite::layer_samples(visual, texture, size, max_filter_samples);
                    work.add_cost(crate::FrameCost::of(
                        crate::composite::COMPOSITE_SAMPLE_COST
                            .times(samples)
                            .plus(crate::composite::COMPOSITE_BLEND_COST),
                        layer_bounds.intersection(region).area(),
                    ));
                }
                PreparedBatch {
                    layers: range,
                    bounds,
                    region,
                    work,
                }
            })
            .collect();
        PreparedComposite {
            drawn,
            batches,
            pass: crate::submission_pilot::PassKind::Composite.key(size.pixels()),
        }
    }
}

#[derive(Copy, Clone)]
pub(crate) struct PlacedLayer {
    pub(crate) visual: crate::LayerTransform,
    pub(crate) texture: RenderSize,
    pub(crate) content: Option<PixelRect>,
}

fn compact_bounds(
    nodes: &[PreparedNode],
    graph: &RenderGraph<'_>,
    node: RenderNodeId,
) -> Option<PixelRect> {
    match (&nodes[node.index], &graph.nodes[node.index]) {
        (PreparedNode::Bounded { compact: true }, RenderNode::Bounded { bounds, .. }) => {
            Some(*bounds)
        }
        _ => None,
    }
}

fn compact_bounded(graph: &RenderGraph<'_>, order: &[RenderNodeId]) -> Vec<(usize, bool)> {
    let mut compact = vec![true; graph.nodes.len()];
    if let Some(output) = graph.output {
        compact[output.index] = false;
    }
    for node in order {
        if !matches!(graph.nodes[node.index], RenderNode::Composite { .. }) {
            for input in graph.nodes[node.index].dependencies() {
                compact[input.index] = false;
            }
        }
    }
    order
        .iter()
        .filter(|node| matches!(graph.nodes[node.index], RenderNode::Bounded { .. }))
        .map(|node| (node.index, compact[node.index]))
        .collect()
}

pub(crate) fn compact_size(bounds: PixelRect) -> RenderSize {
    RenderSize {
        width: bounds.width.max(1),
        height: bounds.height.max(1),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "fractions of the stored size"
)]
fn within_bounds(
    visual: crate::LayerTransform,
    bounds: PixelRect,
    size: RenderSize,
) -> crate::LayerTransform {
    let stored = compact_size(bounds);
    let whole = [f64::from(size.width), f64::from(size.height)];
    let part = [f64::from(stored.width), f64::from(stored.height)];
    let origin = [f64::from(bounds.x), f64::from(bounds.y)];
    let axis = |axis: usize| {
        (
            ((f64::from(visual.anchor[axis]) * whole[axis] - origin[axis]) / part[axis]) as f32,
            (f64::from(visual.scale[axis]) * part[axis] / whole[axis]) as f32,
        )
    };
    let ((anchor_x, scale_x), (anchor_y, scale_y)) = (axis(0), axis(1));
    crate::LayerTransform {
        anchor: [anchor_x, anchor_y],
        scale: [scale_x, scale_y],
        ..visual
    }
}

fn layer_content(graph: &RenderGraph<'_>, layer: &crate::GraphLayer) -> Option<PixelRect> {
    match &graph.nodes[layer.source.index] {
        RenderNode::Sum { placements, .. } if is_identity_placement(layer.visual) => {
            Some(sum_bounds(placements, graph.size).unwrap_or(PixelRect::EMPTY))
        }
        _ => None,
    }
}

fn layer_texture_size(graph: &RenderGraph<'_>, node: RenderNodeId) -> RenderSize {
    match &graph.nodes[node.index] {
        RenderNode::Source(view) => view.wgpu_view().map_or(graph.size, |view| RenderSize {
            width: view.texture().width(),
            height: view.texture().height(),
        }),
        _ => graph.size,
    }
}

fn effect_uniform_end(cursor: u64, params: usize, alignment: u64) -> u64 {
    let parameter_bytes = u64::try_from(param_uniform_bytes(params)).unwrap_or(u64::MAX);
    let cursor = aligned_uniform_end(cursor, parameter_bytes, alignment);
    aligned_uniform_end(
        cursor,
        float_uniform_bytes(RUNTIME_UNIFORM_WORDS),
        alignment,
    )
}

pub(crate) fn effect_uniform_capacity(params: usize, alignment: u64) -> u64 {
    effect_uniform_end(0, params, alignment)
}
