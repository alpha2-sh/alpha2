use crate::builtins::{GAUSSIAN_BLUR_PASS_ID, SHADOW_COMBINE_ID, SHADOW_OFFSET_ID};
use crate::composite::{PixelRect, layer_bounds};
use crate::graph::{RenderGraph, RenderNode, RenderNodeId};
use crate::sum::{is_identity_placement, sum_bounds};
use crate::{EffectParams, ParamValue, RenderSize};

const LINEAR_FILTER_REACH: f64 = 1.0;

impl RenderGraph<'_> {
    pub(crate) fn drawn_region(&self, node: RenderNodeId) -> Option<PixelRect> {
        Some(self.content_regions[node.index])
            .filter(|region| *region != PixelRect::whole(self.size))
    }

    pub(crate) fn drawn_pixels(&self, node: RenderNodeId) -> u64 {
        self.content_regions[node.index].area()
    }

    pub(crate) fn content_region(&self, node: &RenderNode<'_>) -> PixelRect {
        let whole = PixelRect::whole(self.size);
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
            } => match effect.as_str() {
                SHADOW_OFFSET_ID => vec2(params, "offset")
                    .map_or(whole, |offset| moved(region(source), offset, self.size)),
                GAUSSIAN_BLUR_PASS_ID => match (vec2(params, "step"), float(params, "sigma")) {
                    (Some(step), Some(sigma)) => {
                        let taps = crate::gaussian_blur::pass_reach_taps(sigma);
                        grown(
                            region(source),
                            step.map(|step| step.abs() * taps),
                            self.size,
                        )
                    }
                    _ => whole,
                },
                _ => whole,
            },
            RenderNode::Transition {
                effect, from, to, ..
            } if effect.as_str() == SHADOW_COMBINE_ID => joined(region(from), region(to)),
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

fn moved(region: PixelRect, offset: [f32; 2], size: RenderSize) -> PixelRect {
    let axis = |start: u32, length: u32, offset: f32, whole: u32| {
        let (start, end) = (f64::from(start), f64::from(start) + f64::from(length));
        let whole = f64::from(whole);
        let by = f64::from(offset) * whole;
        let repeats_first = start <= 0.0;
        let repeats_last = end >= whole;
        [
            if repeats_first {
                by.min(0.0)
            } else {
                start + by - LINEAR_FILTER_REACH
            },
            if repeats_last {
                whole + by.max(0.0)
            } else {
                end + by + LINEAR_FILTER_REACH
            },
        ]
    };
    spanned(
        region,
        axis(region.x, region.width, offset[0], size.width),
        axis(region.y, region.height, offset[1], size.height),
        size,
    )
}

fn grown(region: PixelRect, reach: [f32; 2], size: RenderSize) -> PixelRect {
    let axis = |start: u32, length: u32, reach: f32, whole: u32| {
        let grow = if reach > 0.0 {
            f64::from(reach) * f64::from(whole) + LINEAR_FILTER_REACH
        } else {
            0.0
        };
        [
            f64::from(start) - grow,
            f64::from(start) + f64::from(length) + grow,
        ]
    };
    spanned(
        region,
        axis(region.x, region.width, reach[0], size.width),
        axis(region.y, region.height, reach[1], size.height),
        size,
    )
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to the canvas"
)]
fn spanned(content: PixelRect, x: [f64; 2], y: [f64; 2], size: RenderSize) -> PixelRect {
    let axis = |[start, end]: [f64; 2], whole: u32| {
        let whole = f64::from(whole);
        (
            start.floor().clamp(0.0, whole) as u32,
            end.ceil().clamp(0.0, whole) as u32,
        )
    };
    let ((left, right), (top, bottom)) = (axis(x, size.width), axis(y, size.height));
    if content.is_empty() || right <= left || bottom <= top {
        return PixelRect::EMPTY;
    }
    PixelRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}
