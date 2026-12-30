use crate::animation::{path_measure, sample_measured};
use crate::{EvaluatedVisual, FrameShutter, SampleContext};
use alpha2_model::VisualProperties;
use alpha2_time::MediaTime;

/// The transform at each of `count` shutter samples of the frame at `time`, into `out`.
///
/// `time` is in the clock `properties` is keyed in: timeline time for a clip, composition time
/// for a transform step. Keyframes and data bindings are read at each sample's own instant, as
/// [`crate::sample_visual`] reads them at one.
pub fn sample_shutter(
    properties: &VisualProperties,
    shutter: &FrameShutter,
    time: MediaTime,
    count: u32,
    aspect: f64,
    context: &SampleContext<'_>,
    out: &mut Vec<EvaluatedVisual>,
) {
    let measure = path_measure(&properties.position, aspect, context);
    out.clear();
    out.extend((0..count).map(|index| {
        sample_measured(
            properties,
            measure.as_deref(),
            shutter.sample_time(time, index, count),
            aspect,
            context,
        )
    }));
}

pub(crate) fn is_visible_at_any_sample(
    properties: &VisualProperties,
    shutter: &FrameShutter,
    time: MediaTime,
    aspect: f64,
    context: &SampleContext<'_>,
) -> bool {
    let samples = shutter.shutter.samples;
    (0..samples).any(|index| {
        let instant = shutter.sample_time(time, index, samples);
        crate::sample_visual(properties, instant, aspect, context).is_visible()
    })
}

#[cfg(test)]
#[path = "shutter_tests.rs"]
mod tests;
