use crate::builtins::{
    ENLARGE_ID, GAUSSIAN_BLUR_PASS_ID, OUTLINE_COMBINE_ID, OUTLINE_FILL_ID, OUTLINE_ID, REDUCE_ID,
    SHADOW_COMBINE_ID, SHADOW_OFFSET_ID,
};
use crate::composite::{PixelRect, layer_bounds};
use crate::graph::{RenderGraph, RenderNode, RenderNodeId};
use crate::sum::{is_identity_placement, sum_bounds};
use crate::{EffectParams, ParamValue, RenderSize};

const ROUNDING: f64 = 1.0e-3;

impl RenderGraph<'_> {
    pub(crate) fn drawn_region(&self, node: RenderNodeId) -> Option<PixelRect> {
        Some(self.content_regions[node.index])
            .filter(|region| *region != PixelRect::whole(self.extent(node)))
    }

    pub(crate) fn drawn_pixels(&self, node: RenderNodeId) -> u64 {
        self.content_regions[node.index].area()
    }

    pub(crate) fn content_region(&self, node: &RenderNode<'_>, extent: RenderSize) -> PixelRect {
        let whole = PixelRect::whole(extent);
        let region = |node: &RenderNodeId| self.content_regions[node.index];
        match node {
            RenderNode::Composite {
                layers,
                background: None,
            } => layers
                .iter()
                .filter_map(|layer| {
                    let bounds = layer_bounds(layer.visual, self.size)?;
                    Some(if is_identity_placement(layer.visual) {
                        bounds.intersection(region(&layer.source))
                    } else {
                        bounds
                    })
                })
                .fold(PixelRect::EMPTY, joined),
            RenderNode::Sum { placements, .. } => {
                sum_bounds(placements, self.size).unwrap_or(PixelRect::EMPTY)
            }
            RenderNode::Vector { scene } => PixelRect::clamped(scene.bounds, self.size),
            RenderNode::Bounded { source, bounds } => region(source).intersection(*bounds),
            RenderNode::Effect {
                effect,
                source,
                params,
                ..
            } => {
                let read = match effect.as_str() {
                    SHADOW_OFFSET_ID => vec2(params, "offset").map(Resampling::moved_by),
                    GAUSSIAN_BLUR_PASS_ID => Resampling::blurred(params),
                    REDUCE_ID => Resampling::with_reach(params, "reach"),
                    ENLARGE_ID => Resampling::with_reach(params, "texel"),
                    OUTLINE_ID => Resampling::outlined(params, extent),
                    OUTLINE_FILL_ID => Some(Resampling::filled(params, extent)),
                    _ => None,
                };
                read.map_or(whole, |read| {
                    read.reached(region(source), self.extent(*source), extent)
                })
            }
            RenderNode::Transition {
                effect, from, to, ..
            } if effect.as_str() == SHADOW_COMBINE_ID => joined(region(from), region(to)),
            RenderNode::Transition {
                effect,
                from,
                to,
                params,
                ..
            } if effect.as_str() == OUTLINE_COMBINE_ID => {
                let ring = Resampling::outlined(params, extent).map_or(whole, |read| {
                    read.reached(region(from), self.extent(*from), extent)
                });
                let fill = Resampling::filled(params, extent).reached(
                    region(to),
                    self.extent(*to),
                    extent,
                );
                joined(ring, fill)
            }
            RenderNode::Source(_)
            | RenderNode::Transition { .. }
            | RenderNode::Generator { .. }
            | RenderNode::Composite { .. } => whole,
        }
    }
}

fn vec2(params: &EffectParams<'_>, name: &str) -> Option<[f32; 2]> {
    match params.get(name) {
        Some(ParamValue::Vec2(value)) => Some(*value),
        _ => None,
    }
}

fn float(params: &EffectParams<'_>, name: &str) -> Option<f32> {
    match params.get(name) {
        Some(ParamValue::Float(value)) => Some(*value),
        _ => None,
    }
}

fn joined(a: PixelRect, b: PixelRect) -> PixelRect {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b,
        (_, true) => a,
        _ => a.union(b),
    }
}

#[derive(Copy, Clone)]
pub(crate) struct Resampling {
    scale: [f32; 2],
    origin: [f32; 2],
    reach: [f32; 2],
}

impl Resampling {
    fn moved_by(offset: [f32; 2]) -> Self {
        Self::placed([1.0, 1.0], offset.map(|by| -by), [0.0, 0.0])
    }

    fn blurred(params: &EffectParams<'_>) -> Option<Self> {
        let taps = crate::gaussian_blur::pass_reach_taps(float(params, "sigma")?);
        let mut placed = Self::with_reach(params, "step")?;
        placed.reach = placed.reach.map(|step| step.abs() * taps);
        Some(placed)
    }

    #[expect(clippy::cast_precision_loss, reason = "a picture's side")]
    fn outlined(params: &EffectParams<'_>, extent: RenderSize) -> Option<Self> {
        let width = float(params, "width")?;
        let across = width * extent.height as f32 / extent.width as f32;
        Some(Self::placed([1.0, 1.0], [0.0, 0.0], [across, width]))
    }

    #[expect(clippy::cast_precision_loss, reason = "a picture's side")]
    fn filled(params: &EffectParams<'_>, extent: RenderSize) -> Self {
        let farthest = crate::outline::FILL_STEP_PARAMS
            .into_iter()
            .filter_map(|name| match params.get(name) {
                Some(ParamValue::Vec4(steps)) => Some(steps.iter().copied().fold(0.0, f32::max)),
                _ => None,
            })
            .fold(0.0, f32::max);
        let reach = [extent.width, extent.height].map(|side| farthest / side as f32);
        Self::placed([1.0, 1.0], [0.0, 0.0], reach)
    }

    fn with_reach(params: &EffectParams<'_>, reach: &str) -> Option<Self> {
        Some(Self::placed(
            vec2(params, "scale")?,
            vec2(params, "origin")?,
            vec2(params, reach)?,
        ))
    }

    pub(crate) const fn placed(scale: [f32; 2], origin: [f32; 2], reach: [f32; 2]) -> Self {
        Self {
            scale,
            origin,
            reach,
        }
    }

    pub(crate) fn reached(self, region: PixelRect, from: RenderSize, to: RenderSize) -> PixelRect {
        let (left, right) = self.axis(0, region.x, region.width, from.width, to.width);
        let (top, bottom) = self.axis(1, region.y, region.height, from.height, to.height);
        if region.is_empty() || right <= left || bottom <= top {
            return PixelRect::EMPTY;
        }
        PixelRect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the target"
    )]
    fn axis(self, axis: usize, start: u32, length: u32, from: u32, to: u32) -> (u32, u32) {
        let end = start + length;
        let (scale, origin) = (f64::from(self.scale[axis]), f64::from(self.origin[axis]));
        let (source, target) = (f64::from(from), f64::from(to));
        let reach = f64::from(self.reach[axis]);
        let in_place = scale - 1.0 == 0.0 && origin == 0.0 && reach == 0.0;
        let reach = if in_place { 0.0 } else { reach + 1.0 / source };
        let at =
            |edge: f64, inward: f64| ((edge - origin) / scale * target + inward).clamp(0.0, target);
        let repeats_first = start == 0;
        let repeats_last = end == from;
        (
            if repeats_first {
                0
            } else {
                at(f64::from(start) / source - reach, ROUNDING).floor() as u32
            },
            if repeats_last {
                to
            } else {
                at(f64::from(end) / source + reach, -ROUNDING).ceil() as u32
            },
        )
    }
}
