//! A prepared layout drawn into the render graph as one composite over transparency.

use super::paint::{PaintItem, Placement};
use crate::TextTexture;
use alpha2_geometry::{IRect, kurbo};
use alpha2_layout::ShadowPixels;
use alpha2_render::{
    BlendMode, GraphError, GraphLayer, LayerTransform, RenderError, RenderGraph, RenderNodeId,
    RenderNodeKind, RenderSize, gaussian_reach_pixels,
};
use std::sync::Arc;

/// A layout resolved at one render size: its paint list and each text node's texture key.
///
/// Prepared by [`crate::TextTextures`] and lent via [`crate::FrameProvider::layout`].
#[derive(Debug)]
pub struct PreparedLayout {
    pub(crate) items: Vec<PaintItem>,
    pub(crate) texts: Vec<Option<u64>>,
}

/// A prepared layout with the textures its text nodes draw.
#[derive(Clone, Debug)]
pub(crate) struct LaidOut<'t> {
    pub(crate) layout: Arc<PreparedLayout>,
    pub(crate) texts: Vec<Option<TextTexture<'t>>>,
}

impl<'t> LaidOut<'t> {
    /// `layout` with its textures from `frames`, or `None` when one is missing.
    pub(crate) fn attach(
        layout: Arc<PreparedLayout>,
        frames: &'t dyn crate::FrameProvider,
    ) -> Option<Self> {
        let texts = layout
            .texts
            .iter()
            .map(|key| {
                key.map(|key| frames.text(key))
                    .map_or(Some(None), |text| text.map(Some))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { layout, texts })
    }

    pub(crate) fn add_to(
        &self,
        graph: &mut RenderGraph<'t>,
        inputs: &[(String, RenderNodeId)],
    ) -> Result<RenderNodeId, RenderError> {
        let layers = self.layers(graph, &self.layout.items, inputs)?;
        graph
            .add_composite(layers.into_iter().map(|(layer, _)| layer).collect())
            .map_err(GraphError::into_render_error)
    }

    fn layers(
        &self,
        graph: &mut RenderGraph<'t>,
        items: &[PaintItem],
        inputs: &[(String, RenderNodeId)],
    ) -> Result<Vec<(GraphLayer, IRect)>, RenderError> {
        let size = graph.size();
        let canvas = [size.width, size.height];
        let mut layers = Vec::with_capacity(items.len());
        for item in items {
            let (source, place, reach, blend_mode) = match item {
                PaintItem::Vector { scene, place } => {
                    let vector = graph.add_vector(Arc::clone(scene));
                    (vector, *place, scene.bounds, BlendMode::Normal)
                }
                PaintItem::Text {
                    index,
                    place,
                    layered,
                } => {
                    let texture = self
                        .texts
                        .get(*index)
                        .copied()
                        .flatten()
                        .ok_or(RenderError::MissingText)?;
                    let extent = [texture.width, texture.height];
                    let visual = layer_transform(*place, extent, size);
                    #[expect(clippy::cast_possible_truncation, reason = "a window's scale")]
                    let shadow_scale = if *layered { place.scale[0] as f32 } else { 1.0 };
                    let shadows = texture
                        .every_shadow()
                        .map(|shadow| shadow.scaled(shadow_scale));
                    let reach = text_bounds(*place, extent, shadows);
                    let mut layer = crate::frame::text_layer(graph, texture, visual, shadow_scale)?;
                    if graph.node_kind(layer.source) != Some(RenderNodeKind::Source) {
                        layer.source = graph
                            .add_bounded(layer.source, reach)
                            .map_err(GraphError::into_render_error)?;
                    }
                    layers.push((layer, reach));
                    continue;
                }
                PaintItem::Image {
                    input,
                    rect,
                    share,
                    place,
                    clip,
                } => {
                    let source = inputs
                        .iter()
                        .find(|(name, _)| name == input)
                        .map(|(_, node)| *node)
                        .ok_or(RenderError::InvalidGraph)?;
                    layers.extend(image_layer(graph, source, (*rect, *share, *place), *clip)?);
                    continue;
                }
                PaintItem::Group {
                    items,
                    clip,
                    place,
                    blend_mode,
                } => {
                    let inner = self.layers(graph, items, inputs)?;
                    let mut bounds = inner
                        .iter()
                        .fold(IRect::default(), |union, (_, reach)| union.union(*reach));
                    let mut node = graph
                        .add_composite(inner.into_iter().map(|(layer, _)| layer).collect())
                        .map_err(GraphError::into_render_error)?;
                    if let Some(clip) = clip {
                        bounds = bounds.intersect(clip.bounds);
                        let coverage = graph.add_vector(Arc::clone(clip));
                        node = crate::frame::coverage_mask(
                            graph,
                            node,
                            &[(coverage, false, alpha2_model::MaskMode::Add)],
                        )?;
                    }
                    (node, *place, bounds, *blend_mode)
                }
            };
            let kept = sampled_bounds(reach, place, size);
            let source = graph
                .add_bounded(source, kept)
                .map_err(GraphError::into_render_error)?;
            if kept.is_empty() {
                continue;
            }
            layers.push((
                GraphLayer {
                    source,
                    visual: layer_transform(place, canvas, size),
                    blend_mode,
                },
                placed_bounds(place, kept),
            ));
        }
        Ok(layers)
    }
}

fn image_layer(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    (rect, share, place): ([f64; 4], [f64; 2], Placement),
    clip: IRect,
) -> Result<Option<(GraphLayer, IRect)>, RenderError> {
    let size = graph.size();
    let [x0, y0, x1, y1] = rect;
    let shown = place
        .affine()
        .transform_rect_bbox(kurbo::Rect::new(x0, y0, x1, y1));
    let kept = clip
        .intersect(outward([shown.x0, shown.y0, shown.x1, shown.y1]))
        .intersect(canvas_rect(size));
    let placed = graph
        .add_composite(vec![GraphLayer {
            source,
            visual: image_transform((rect, share, place), size),
            blend_mode: BlendMode::Normal,
        }])
        .map_err(GraphError::into_render_error)?;
    let source = graph
        .add_bounded(placed, kept)
        .map_err(GraphError::into_render_error)?;
    if kept.is_empty() {
        return Ok(None);
    }
    let layer = GraphLayer {
        source,
        visual: layer_transform(Placement::IDENTITY, [size.width, size.height], size),
        blend_mode: BlendMode::Normal,
    };
    Ok(Some((layer, kept)))
}

fn filter_margin(place: Placement) -> f64 {
    let largest = place.scale[0].abs().max(place.scale[1].abs()).max(1.0);
    4.0 + 2.0 * largest.ceil()
}

fn placed_bounds(place: Placement, rect: IRect) -> IRect {
    if rect.is_empty() {
        return IRect::default();
    }
    let edges = [rect.x0, rect.y0, rect.x1, rect.y1].map(f64::from);
    placed_corners(place, edges)
}

fn placed_corners(place: Placement, [left, top, right, bottom]: [f64; 4]) -> IRect {
    let (sine, cosine) = libm::sincos(place.rotation_degrees.to_radians());
    let corner = |x: f64, y: f64| {
        let dx = (x - place.anchor[0]) * place.scale[0];
        let dy = (y - place.anchor[1]) * place.scale[1];
        [
            place.position[0] + cosine * dx - sine * dy,
            place.position[1] + sine * dx + cosine * dy,
        ]
    };
    let corners = [
        corner(left, top),
        corner(right, top),
        corner(left, bottom),
        corner(right, bottom),
    ];
    let margin = filter_margin(place);
    let extreme = |axis: usize, pick: fn(f64, f64) -> f64, start: f64| {
        corners.iter().map(|corner| corner[axis]).fold(start, pick)
    };
    outward([
        extreme(0, f64::min, f64::INFINITY) - margin,
        extreme(1, f64::min, f64::INFINITY) - margin,
        extreme(0, f64::max, f64::NEG_INFINITY) + margin,
        extreme(1, f64::max, f64::NEG_INFINITY) + margin,
    ])
}

fn text_bounds(
    place: Placement,
    extent: [u32; 2],
    shadows: impl Iterator<Item = ShadowPixels>,
) -> IRect {
    let glyphs = placed_corners(
        place,
        [0.0, 0.0, f64::from(extent[0]), f64::from(extent[1])],
    );
    shadows.fold(glyphs, |union, shadow| {
        let reach = f64::from(gaussian_reach_pixels(shadow.sigma)) + 1.0;
        let offset = shadow.offset.map(f64::from);
        union.union(outward([
            f64::from(glyphs.x0) + offset[0] - reach,
            f64::from(glyphs.y0) + offset[1] - reach,
            f64::from(glyphs.x1) + offset[0] + reach,
            f64::from(glyphs.y1) + offset[1] + reach,
        ]))
    })
}

pub(super) fn canvas_rect(size: RenderSize) -> IRect {
    IRect::new(
        0,
        0,
        i32::try_from(size.width).unwrap_or(i32::MAX),
        i32::try_from(size.height).unwrap_or(i32::MAX),
    )
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "fractions of the output size"
)]
fn image_transform(
    (rect, share, place): ([f64; 4], [f64; 2], Placement),
    size: RenderSize,
) -> LayerTransform {
    let output = [f64::from(size.width), f64::from(size.height)];
    let corner = place.affine() * kurbo::Point::new(rect[0], rect[1]);
    let axis = |index: usize| {
        let shown = (rect[index + 2] - rect[index]) * place.scale[index];
        (
            ([corner.x, corner.y][index] / output[index]) as f32,
            (0.5 - share[index] / 2.0) as f32,
            (shown / (output[index] * share[index])) as f32,
        )
    };
    let ((x, u, width), (y, v, height)) = (axis(0), axis(1));
    LayerTransform {
        position: [x, y],
        anchor: [u, v],
        scale: [width, height],
        rotation_degrees: place.rotation_degrees as f32,
        opacity: 1.0,
    }
}

fn sampled_bounds(bounds: IRect, place: Placement, size: RenderSize) -> IRect {
    let canvas = canvas_rect(size);
    let smallest = place.scale[0].abs().min(place.scale[1].abs());
    if bounds.is_empty() || smallest <= 0.0 {
        return IRect::default();
    }
    let margin = 2.0 + (1.0 / smallest).ceil();
    let edges = [bounds.x0, bounds.y0, bounds.x1, bounds.y1].map(f64::from);
    outward([
        edges[0] - margin,
        edges[1] - margin,
        edges[2] + margin,
        edges[3] + margin,
    ])
    .intersect(canvas)
}

#[expect(clippy::cast_possible_truncation, reason = "clamped to the i32 range")]
pub(super) fn outward([left, top, right, bottom]: [f64; 4]) -> IRect {
    let edge = |value: f64| value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    IRect::new(
        edge(left.floor()),
        edge(top.floor()),
        edge(right.ceil()),
        edge(bottom.ceil()),
    )
}

/// `place` as a layer transform for a source of `extent` pixels drawn 1:1 on `size`.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn layer_transform(place: Placement, extent: [u32; 2], size: RenderSize) -> LayerTransform {
    let output = [f64::from(size.width), f64::from(size.height)];
    let extent = extent.map(f64::from);
    LayerTransform {
        position: [
            (place.position[0] / output[0]) as f32,
            (place.position[1] / output[1]) as f32,
        ],
        anchor: [
            (place.anchor[0] / extent[0]) as f32,
            (place.anchor[1] / extent[1]) as f32,
        ],
        scale: [
            (place.scale[0] * extent[0] / output[0]) as f32,
            (place.scale[1] * extent[1] / output[1]) as f32,
        ],
        rotation_degrees: place.rotation_degrees as f32,
        opacity: place.opacity,
    }
}
