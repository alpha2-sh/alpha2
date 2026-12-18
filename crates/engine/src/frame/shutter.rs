//! Motion blur: a marked layer drawn as the average of its placements across the frame's shutter.

use alpha2_eval::{EvaluatedVisual, FrameDesc, FrameShutter, SampleContext, sample_shutter};
use alpha2_model::{MIN_SHUTTER_SAMPLES, VisualProperties};
use alpha2_render::{
    BlendMode, GraphError, GraphLayer, RenderError, RenderGraph, RenderNodeId, RenderSize,
};
use alpha2_time::MediaTime;

use super::{identity_layer, layer_transform};

const _: () =
    assert!(alpha2_model::MAX_SHUTTER_SAMPLES as usize <= alpha2_render::MAX_SUM_PLACEMENTS);

#[derive(Copy, Clone, Debug)]
pub(super) struct FrameMotion {
    shutter: Option<FrameShutter>,
    canvas_pixels: (f64, f64),
}

#[derive(Copy, Clone)]
pub(super) struct Motion<'a> {
    pub(super) properties: &'a VisualProperties,
    pub(super) time: MediaTime,
    pub(super) aspect: f64,
    pub(super) context: &'a SampleContext<'a>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Placement {
    Plain(EvaluatedVisual),
    Averaged(Vec<EvaluatedVisual>),
}

impl FrameMotion {
    pub(super) fn new(frame: &FrameDesc<'_>, size: RenderSize) -> Self {
        let (width, height) = frame.canvas.unwrap_or((size.width, size.height));
        Self {
            shutter: frame
                .shutter
                .and_then(|shutter| shutter.capped(alpha2_model::MAX_SHUTTER_SAMPLES)),
            canvas_pixels: (f64::from(width), f64::from(height)),
        }
    }

    pub(super) fn aspect(&self) -> f64 {
        self.canvas_pixels.0 / self.canvas_pixels.1.max(1.0)
    }

    pub(super) fn placement(
        &self,
        at_frame: EvaluatedVisual,
        motion: Option<Motion<'_>>,
    ) -> Placement {
        let (Some(shutter), Some(motion)) = (self.shutter, motion) else {
            return Placement::Plain(at_frame);
        };
        let mut samples = Vec::new();
        let finest = shutter.shutter.samples;
        motion.sample(&shutter, finest, &mut samples);
        if samples.iter().all(|sample| *sample == samples[0]) {
            return Placement::Plain(samples.swap_remove(0));
        }
        if samples.iter().all(|sample| sample.opacity <= 0.0) {
            return Placement::Plain(EvaluatedVisual {
                opacity: 0.0,
                ..at_frame
            });
        }
        let count = sample_count(&samples, self.canvas_pixels, shutter.max_samples);
        if count != finest {
            motion.sample(&shutter, count, &mut samples);
        }
        Placement::Averaged(samples)
    }
}

impl Motion<'_> {
    fn sample(&self, shutter: &FrameShutter, count: u32, out: &mut Vec<EvaluatedVisual>) {
        sample_shutter(
            self.properties,
            shutter,
            self.time,
            count,
            self.aspect,
            self.context,
            out,
        );
    }
}

fn sample_count(finest: &[EvaluatedVisual], canvas_pixels: (f64, f64), most: u32) -> u32 {
    let mut travelled = [0.0_f64; 4];
    for pair in finest.windows(2) {
        let from = layer_transform(pair[0]).corners(canvas_pixels.0, canvas_pixels.1);
        let to = layer_transform(pair[1]).corners(canvas_pixels.0, canvas_pixels.1);
        for ((travelled, from), to) in travelled.iter_mut().zip(from).zip(to) {
            *travelled += libm::hypot(to[0] - from[0], to[1] - from[1]);
        }
    }
    let fastest_corner = travelled.into_iter().fold(0.0, f64::max);
    let mut count = MIN_SHUTTER_SAMPLES;
    while f64::from(count) < fastest_corner && count < most {
        count *= 2;
    }
    count.min(most)
}

impl Placement {
    pub(super) fn is_invisible(&self) -> bool {
        match self {
            Self::Plain(visual) => visual.opacity <= 0.0,
            Self::Averaged(samples) => samples.iter().all(|sample| sample.opacity <= 0.0),
        }
    }

    pub(super) fn node(
        &self,
        graph: &mut RenderGraph<'_>,
        source: RenderNodeId,
    ) -> Result<RenderNodeId, RenderError> {
        self.summed(graph, source, 1.0)
    }

    pub(super) fn layer(
        &self,
        graph: &mut RenderGraph<'_>,
        source: RenderNodeId,
        blend_mode: BlendMode,
    ) -> Result<GraphLayer, RenderError> {
        match self {
            Self::Plain(visual) => Ok(GraphLayer {
                source,
                visual: layer_transform(*visual),
                blend_mode,
            }),
            Self::Averaged(_) => {
                let (node, opacity) = self.node_under_opacity(graph, source)?;
                let mut layer = identity_layer(node);
                layer.visual.opacity = opacity;
                layer.blend_mode = blend_mode;
                Ok(layer)
            }
        }
    }

    pub(super) fn node_under_opacity(
        &self,
        graph: &mut RenderGraph<'_>,
        source: RenderNodeId,
    ) -> Result<(RenderNodeId, f32), RenderError> {
        let strongest = match self {
            Self::Plain(visual) => visual.opacity,
            Self::Averaged(samples) => samples
                .iter()
                .map(|sample| sample.opacity)
                .fold(0.0, f32::max),
        };
        if strongest <= 0.0 {
            return Ok((self.summed(graph, source, 1.0)?, 1.0));
        }
        Ok((self.summed(graph, source, strongest)?, strongest))
    }

    fn summed(
        &self,
        graph: &mut RenderGraph<'_>,
        source: RenderNodeId,
        opacity_unit: f32,
    ) -> Result<RenderNodeId, RenderError> {
        match self {
            Self::Plain(visual) => {
                let mut visual = layer_transform(*visual);
                visual.opacity = (visual.opacity / opacity_unit).min(1.0);
                graph.add_composite(vec![GraphLayer {
                    source,
                    visual,
                    blend_mode: BlendMode::Normal,
                }])
            }
            Self::Averaged(samples) => {
                debug_assert!(samples.len().is_power_of_two());
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a shutter has at most 64 samples"
                )]
                let share = 1.0 / samples.len() as f32;
                graph.add_sum(
                    source,
                    samples
                        .iter()
                        .map(|sample| {
                            let mut visual = layer_transform(*sample);
                            visual.opacity = (visual.opacity / opacity_unit).min(1.0) * share;
                            visual
                        })
                        .collect(),
                )
            }
        }
        .map_err(GraphError::into_render_error)
    }
}
