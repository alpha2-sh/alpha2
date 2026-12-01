use crate::{EvaluatedVisual, FrameShutter, SampleContext, sample_visual};
use alpha2_model::VisualProperties;
use alpha2_time::MediaTime;

/// The transform at each of `count` shutter samples of the frame at `time`, into `out`.
///
/// `time` is in the clock `properties` is keyed in: timeline time for a clip, composition time
/// for a transform step. Keyframes and data bindings are read at each sample's own instant, as
/// [`sample_visual`] reads them at one.
pub fn sample_shutter(
    properties: &VisualProperties,
    shutter: &FrameShutter,
    time: MediaTime,
    count: u32,
    aspect: f64,
    context: &SampleContext<'_>,
    out: &mut Vec<EvaluatedVisual>,
) {
    out.clear();
    out.extend((0..count).map(|index| {
        sample_visual(
            properties,
            shutter.sample_time(time, index, count),
            aspect,
            context,
        )
    }));
}

#[cfg(test)]
#[path = "shutter_tests.rs"]
mod tests;
