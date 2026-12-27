use alpha2_media::SourceId;
use alpha2_model::{
    Animated, AnimatedValue, Extrapolation, Interpolation, Project, ProviderSource, TrackKind, Vec2,
};
use std::collections::HashMap;

const SAMPLES_PER_SHOWN_PIXEL: f32 = 2.0;

/// The share of the size that fits the output at which a host draws each moving vector source
/// (Lottie), from 1 down in steps of the square root of 2: enough for the largest scale any clip
/// shows it at. A source shown through a composition or a correction, or at a scale without a
/// known bound, is drawn at 1. Sources of other kinds are left out.
#[must_use]
pub fn raster_scales(project: &Project) -> HashMap<&SourceId, f32> {
    let mut shown = project
        .sources
        .iter()
        .filter(|source| matches!(source.provider, Some(ProviderSource::Lottie { .. })))
        .map(|source| (&source.id, 0.0_f32))
        .collect::<HashMap<_, _>>();
    let mut show = |source: &SourceId, scale: f32| {
        if let Some(largest) = shown.get_mut(source) {
            *largest = largest.max(scale);
        }
    };
    for composition in &project.compositions {
        for node in &composition.nodes {
            if let alpha2_model::NodeOp::Media { source_id, .. } = &node.op {
                show(source_id, 1.0);
            }
        }
    }
    let visual_tracks = project
        .timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video);
    for clip in visual_tracks.flat_map(|track| &track.clips) {
        let scale = if clip.composition.is_some() || clip.visual.correction.is_some() {
            None
        } else {
            largest_scale(&clip.visual.scale)
        };
        show(&clip.source_id, scale.unwrap_or(1.0));
    }
    for scale in shown.values_mut() {
        *scale = step(*scale);
    }
    shown
}

fn step(scale: f32) -> f32 {
    [1.0_f32, 0.5, 0.25, 0.125, 0.0625]
        .into_iter()
        .flat_map(|power| [power, power * std::f32::consts::FRAC_1_SQRT_2])
        .take_while(|step| *step >= SAMPLES_PER_SHOWN_PIXEL * scale)
        .last()
        .unwrap_or(1.0)
}

fn largest_scale(scale: &Animated<Vec2>) -> Option<f32> {
    largest(scale, |value| value.x.abs().max(value.y.abs()))
}

fn largest<T: AnimatedValue>(animated: &Animated<T>, size: fn(&T) -> f32) -> Option<f32> {
    let runs_on =
        |end: &Extrapolation| matches!(end, Extrapolation::Linear | Extrapolation::RepeatOffset);
    match animated {
        Animated::Constant { value } => Some(size(value)),
        Animated::Keyframes {
            keyframes,
            before,
            after,
        } => (!runs_on(before)
            && !runs_on(after)
            && keyframes
                .iter()
                .all(|keyframe| stays_between_its_keys(&keyframe.interpolation)))
        .then(|| {
            keyframes
                .iter()
                .map(|keyframe| size(&keyframe.value))
                .fold(0.0, f32::max)
        }),
        Animated::Split { channels } => channels
            .iter()
            .map(|channel| largest(channel, |value| value.abs()))
            .try_fold(0.0_f32, |most, channel| Some(most.max(channel?))),
        Animated::Data(_) => None,
    }
}

fn stays_between_its_keys(interpolation: &Interpolation) -> bool {
    let unit = 0.0..=1.0;
    match interpolation {
        Interpolation::Hold | Interpolation::Linear | Interpolation::Steps(_) => true,
        Interpolation::CubicBezier(curve) => unit.contains(&curve.y1) && unit.contains(&curve.y2),
        Interpolation::Points { points } => points.iter().all(|point| unit.contains(&point.y)),
        Interpolation::ValueBezier(_) => false,
    }
}

#[cfg(test)]
#[path = "raster_tests.rs"]
mod tests;
