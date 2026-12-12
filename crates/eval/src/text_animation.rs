//! Text animators sampled at a time: the plain numbers each animator applies.

use alpha2_geometry::StableHash;
use alpha2_model::{
    Animated, Easing, Extrapolation, Interpolation, Keyframe, RangeOrder, RangeShape, RangeUnits,
    RunState, TextAnimator, TextRun, TextSelector, TextUnit, TextWaveform,
};
use alpha2_time::MediaTime;

use crate::{SampleContext, sample_rgba, sample_scalar, sample_vec2};

/// An animator's selector and properties at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct SampledAnimator {
    /// What it selects.
    pub selector: SampledSelector,
    /// Offset in font sizes, +y down.
    pub offset: Option<[f32; 2]>,
    /// Scale about each character's centre.
    pub scale: Option<[f32; 2]>,
    /// Clockwise degrees about each character's centre.
    pub rotation_degrees: Option<f32>,
    /// Target opacity.
    pub opacity: Option<f32>,
    /// Target fill color, straight sRGB.
    pub fill: Option<[f32; 4]>,
    /// Target stroke color, straight sRGB.
    pub stroke: Option<[f32; 4]>,
    /// Target reach of the strokes together, font sizes in `[0, MAX_TEXT_STROKE_EXTENT]`.
    pub stroke_width: Option<f32>,
    /// Extra space after each character, font sizes.
    pub tracking: Option<f32>,
    /// Whether the advance follows the horizontal scale.
    pub advance_follows_scale: bool,
    /// The reveal's edge, its values held to their ranges.
    pub reveal: Option<SampledReveal>,
}

/// A text reveal at one time.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SampledReveal {
    /// How much of a fully selected unit shows, in `[0, 1]`.
    pub progress: f32,
    /// The direction the edge travels, clockwise degrees.
    pub angle_degrees: f32,
    /// The edge's softness, font sizes in `[0, MAX_REVEAL_FEATHER]`.
    pub feather: f32,
}

/// A selector at one time.
#[derive(Clone, Debug, PartialEq)]
pub enum SampledSelector {
    /// A Range selector's values.
    Range {
        /// What it counts.
        based_on: TextUnit,
        /// Percents or indices.
        units: RangeUnits,
        /// Start, with the offset not added.
        start: f32,
        /// End, with the offset not added.
        end: f32,
        /// Added to start and end.
        offset: f32,
        /// How selection rises and falls.
        shape: RangeShape,
        /// Selection scale.
        amount: f32,
        /// Eases each unit's shaped value before `amount`.
        easing: Easing,
        /// The order units are counted in.
        order: RangeOrder,
        /// Seeds the random order.
        seed: u32,
    },
    /// A Timing selector (its values are not animated).
    Timing {
        /// Which runs.
        state: RunState,
        /// Fade length.
        ramp: MediaTime,
        /// Sweep each run's characters in order.
        sweep: bool,
    },
    /// A Class selector.
    Class {
        /// The class name.
        class: String,
    },
    /// An Nth selector's values.
    Nth {
        /// What it counts.
        based_on: TextUnit,
        /// Units from one selected unit to the next.
        step: u32,
        /// The first selected unit.
        offset: u32,
        /// Selection of each selected unit.
        amount: f32,
    },
    /// A Wave selector's values, `min` and `max` held to `[-1, 1]`.
    Wave {
        /// What it counts.
        based_on: TextUnit,
        /// The form over one cycle.
        waveform: TextWaveform,
        /// Units a cycle.
        wavelength: f32,
        /// Cycles moved toward later units.
        phase: f32,
        /// Selection at the trough.
        min: f32,
        /// Selection at the crest.
        max: f32,
    },
    /// A Wiggly selector's values, the amounts held to `[-1, 1]`.
    Wiggly {
        /// What it counts.
        based_on: TextUnit,
        /// The least selection.
        min_amount: f32,
        /// The largest selection.
        max_amount: f32,
        /// How alike neighbouring units move, in `[0, 1]`.
        correlation: f32,
        /// Offset across the units, in uncorrelated units.
        spatial_phase: f32,
        /// Where along its sequence each unit is: wiggles since the holder's start plus the
        /// temporal phase.
        wiggle: f64,
        /// Which noise.
        seed: u32,
    },
}

/// `animators` sampled at `time`, in order.
#[must_use]
pub fn sample_text_animators(animators: &[TextAnimator], time: MediaTime) -> Vec<SampledAnimator> {
    animators
        .iter()
        .map(|animator| {
            let properties = &animator.properties;
            let pair = |value: alpha2_model::Vec2| [value.x, value.y];
            let color =
                |value: alpha2_model::Rgba| [value.red, value.green, value.blue, value.alpha];
            SampledAnimator {
                selector: sample_selector(&animator.selector, time),
                offset: properties.offset.as_ref().map(|value| {
                    let bound = alpha2_model::MAX_ANIMATOR_OFFSET;
                    pair(sample_vec2(value, time, &SampleContext::NONE))
                        .map(|axis| axis.clamp(-bound, bound))
                }),
                scale: properties.scale.as_ref().map(|value| {
                    pair(sample_vec2(value, time, &SampleContext::NONE)).map(|axis| axis.max(0.0))
                }),
                rotation_degrees: properties
                    .rotation_degrees
                    .as_ref()
                    .map(|value| sample_scalar(value, time, &SampleContext::NONE)),
                opacity: properties
                    .opacity
                    .as_ref()
                    .map(|value| sample_scalar(value, time, &SampleContext::NONE).clamp(0.0, 1.0)),
                fill: properties
                    .fill
                    .as_ref()
                    .map(|value| color(sample_rgba(value, time))),
                stroke: properties
                    .stroke
                    .as_ref()
                    .map(|value| color(sample_rgba(value, time))),
                stroke_width: properties.stroke_width.as_ref().map(|value| {
                    sample_scalar(value, time, &SampleContext::NONE)
                        .clamp(0.0, alpha2_model::MAX_TEXT_STROKE_EXTENT)
                }),
                tracking: properties
                    .tracking
                    .as_ref()
                    .map(|value| sample_scalar(value, time, &SampleContext::NONE)),
                advance_follows_scale: properties.advance_follows_scale,
                reveal: properties.reveal.as_ref().map(|reveal| SampledReveal {
                    progress: sample_scalar(&reveal.progress, time, &SampleContext::NONE)
                        .clamp(0.0, 1.0),
                    angle_degrees: sample_scalar(&reveal.angle_degrees, time, &SampleContext::NONE),
                    feather: sample_scalar(&reveal.feather, time, &SampleContext::NONE)
                        .clamp(0.0, alpha2_model::MAX_REVEAL_FEATHER),
                }),
            }
        })
        .collect()
}

fn sample_selector(selector: &TextSelector, time: MediaTime) -> SampledSelector {
    match selector {
        TextSelector::Range {
            based_on,
            units,
            start,
            end,
            offset,
            shape,
            amount,
            easing,
            order,
            seed,
        } => SampledSelector::Range {
            based_on: *based_on,
            units: *units,
            start: sample_scalar(start, time, &SampleContext::NONE),
            end: sample_scalar(end, time, &SampleContext::NONE),
            offset: sample_scalar(offset, time, &SampleContext::NONE),
            shape: *shape,
            amount: sample_scalar(amount, time, &SampleContext::NONE).clamp(0.0, 1.0),
            easing: easing.clone(),
            order: *order,
            seed: *seed,
        },
        TextSelector::Timing { state, ramp, sweep } => SampledSelector::Timing {
            state: *state,
            ramp: *ramp,
            sweep: *sweep,
        },
        TextSelector::Class { class } => SampledSelector::Class {
            class: class.clone(),
        },
        TextSelector::Nth {
            based_on,
            step,
            offset,
            amount,
        } => SampledSelector::Nth {
            based_on: *based_on,
            step: *step,
            offset: *offset,
            amount: sample_scalar(amount, time, &SampleContext::NONE).clamp(0.0, 1.0),
        },
        TextSelector::Wave {
            based_on,
            waveform,
            wavelength,
            phase,
            min,
            max,
        } => SampledSelector::Wave {
            based_on: *based_on,
            waveform: *waveform,
            wavelength: *wavelength,
            phase: sample_scalar(phase, time, &SampleContext::NONE),
            min: sample_scalar(min, time, &SampleContext::NONE).clamp(-1.0, 1.0),
            max: sample_scalar(max, time, &SampleContext::NONE).clamp(-1.0, 1.0),
        },
        TextSelector::Wiggly {
            based_on,
            min_amount,
            max_amount,
            wiggles_per_second,
            correlation,
            temporal_phase,
            spatial_phase,
            seed,
        } => {
            #[expect(clippy::cast_precision_loss, reason = "ticks as seconds")]
            let seconds = time.ticks() as f64 / alpha2_time::TICKS_PER_SECOND as f64;
            let amount = |value| sample_scalar(value, time, &SampleContext::NONE).clamp(-1.0, 1.0);
            SampledSelector::Wiggly {
                based_on: *based_on,
                min_amount: amount(min_amount),
                max_amount: amount(max_amount),
                correlation: *correlation,
                spatial_phase: sample_scalar(spatial_phase, time, &SampleContext::NONE),
                wiggle: seconds * f64::from(*wiggles_per_second)
                    + f64::from(sample_scalar(temporal_phase, time, &SampleContext::NONE)),
                seed: *seed,
            }
        }
    }
}

/// Feeds every value of `animators` to `hash`.
pub fn hash_sampled_animators(hash: &mut StableHash, animators: &[SampledAnimator]) {
    hash.u64(animators.len() as u64);
    for animator in animators {
        hash_selector(hash, &animator.selector);
        let mut option = |values: Option<&[f32]>| match values {
            None => hash.u32(0),
            Some(values) => {
                hash.u32(1);
                for value in values {
                    hash.f32(*value);
                }
            }
        };
        option(animator.offset.as_ref().map(<[f32; 2]>::as_slice));
        option(animator.scale.as_ref().map(<[f32; 2]>::as_slice));
        option(animator.rotation_degrees.as_ref().map(std::slice::from_ref));
        option(animator.opacity.as_ref().map(std::slice::from_ref));
        option(animator.fill.as_ref().map(<[f32; 4]>::as_slice));
        option(animator.stroke.as_ref().map(<[f32; 4]>::as_slice));
        option(animator.tracking.as_ref().map(std::slice::from_ref));
        if animator.advance_follows_scale {
            hash.u32(0xadf5);
        }
        if let Some(width) = animator.stroke_width {
            hash.u32(0x57d7);
            hash.f32(width);
        }
        if let Some(reveal) = animator.reveal {
            hash.u32(0x2e7e);
            for value in [reveal.progress, reveal.angle_degrees, reveal.feather] {
                hash.f32(value);
            }
        }
    }
}

fn hash_selector(hash: &mut StableHash, selector: &SampledSelector) {
    match selector {
        SampledSelector::Range {
            based_on,
            units,
            start,
            end,
            offset,
            shape,
            amount,
            easing,
            order,
            seed,
        } => {
            hash.u32(0);
            hash.u32(*based_on as u32);
            hash.u32(*units as u32);
            hash.u32(*shape as u32);
            for value in [start, end, offset, amount] {
                hash.f32(*value);
            }
            if !matches!(easing, Easing::Linear) {
                hash.u32(0xea5e);
                hash_easing(hash, easing);
            }
            if *order != RangeOrder::Forward {
                hash.u32(0x0de5);
                hash.u32(*order as u32);
                hash.u32(*seed);
            }
        }
        SampledSelector::Timing { state, ramp, sweep } => {
            hash.u32(1);
            hash.u32(*state as u32);
            hash.u64(ramp.ticks().cast_unsigned());
            hash.u32(u32::from(*sweep));
        }
        SampledSelector::Class { class } => {
            hash.u32(2);
            hash.bytes(class.as_bytes());
        }
        SampledSelector::Nth {
            based_on,
            step,
            offset,
            amount,
        } => {
            hash.u32(3);
            hash.u32(*based_on as u32);
            hash.u32(*step);
            hash.u32(*offset);
            hash.f32(*amount);
        }
        SampledSelector::Wave {
            based_on,
            waveform,
            wavelength,
            phase,
            min,
            max,
        } => {
            hash.u32(4);
            hash.u32(*based_on as u32);
            hash.u32(*waveform as u32);
            for value in [wavelength, phase, min, max] {
                hash.f32(*value);
            }
        }
        SampledSelector::Wiggly {
            based_on,
            min_amount,
            max_amount,
            correlation,
            spatial_phase,
            wiggle,
            seed,
        } => {
            hash.u32(5);
            hash.u32(*based_on as u32);
            for value in [min_amount, max_amount, correlation, spatial_phase] {
                hash.f32(*value);
            }
            hash.u64(wiggle.to_bits());
            hash.u32(*seed);
        }
    }
}

fn hash_easing(hash: &mut StableHash, easing: &Easing) {
    match easing {
        Easing::Linear => hash.u32(0),
        Easing::CubicBezier(curve) => {
            hash.u32(1);
            for value in [curve.x1, curve.y1, curve.x2, curve.y2] {
                hash.f32(value);
            }
        }
        Easing::Steps(steps) => {
            hash.u32(2);
            hash.u32(steps.count);
            hash.u32(steps.position as u32);
        }
        Easing::Points { points } => {
            hash.u32(3);
            hash.u64(points.len() as u64);
            for point in points {
                hash.f32(point.x);
                hash.f32(point.y);
            }
        }
    }
}

/// The largest factor any cluster's advance can be widened by under `animators` over a text of
/// `runs`: per animator whose advance follows its scale, `1 + w (s - 1)` with `s` its largest
/// horizontal scale and `w` its largest selection, at least 1 and at least `1 - v` for `v` its
/// least selection below 0 (a scale of 0 selected negatively); their product, at most the
/// largest animator scale, which also bounds a cluster's. 1 when none pushes.
///
/// Keyframes count every value and each eased segment's extremes, so an overshooting curve
/// reserves its overshoot. A value bound to data, which text animators refuse, takes its range's
/// bound.
#[must_use]
pub fn advance_headroom(animators: &[TextAnimator], runs: &[TextRun]) -> f32 {
    let mut headroom = 1.0_f64;
    for animator in animators {
        let properties = &animator.properties;
        let Some(scale) = properties
            .scale
            .as_ref()
            .filter(|_| properties.advance_follows_scale)
        else {
            continue;
        };
        let widest = *ANIMATOR_SCALE.end();
        let largest_scale = match scale {
            Animated::Split { channels } => channels
                .first()
                .map_or(f64::from(widest), |x| largest(x, |value| *value, widest)),
            scale => largest(scale, |value| value.x, widest),
        }
        .max(0.0);
        let mut least = 0.0;
        let selection = match &animator.selector {
            TextSelector::Range { amount, easing, .. } => {
                let amount = largest(amount, |value| *value, 1.0).clamp(0.0, 1.0);
                let [low, high] = easing_output_range(easing);
                least = amount * low.min(0.0);
                amount * high
            }
            TextSelector::Timing { .. } => {
                if runs.iter().any(|run| run.time.is_some()) {
                    1.0
                } else {
                    0.0
                }
            }
            TextSelector::Class { class } => {
                if runs.iter().any(|run| run.class.contains(class)) {
                    1.0
                } else {
                    0.0
                }
            }
            TextSelector::Nth { amount, .. } => {
                largest(amount, |value| *value, 1.0).clamp(0.0, 1.0)
            }
            TextSelector::Wave { min, max, .. }
            | TextSelector::Wiggly {
                min_amount: min,
                max_amount: max,
                ..
            } => {
                let ends = [min, max].map(|value| {
                    [
                        smallest(value, -1.0).clamp(-1.0, 1.0),
                        largest(value, |value| *value, 1.0).clamp(-1.0, 1.0),
                    ]
                });
                least = ends[0][0].min(ends[1][0]).min(0.0);
                ends[0][1].max(ends[1][1])
            }
        };
        headroom *= (1.0 + selection * (largest_scale - 1.0)).max(1.0 - least);
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "at most the cluster scale limit"
    )]
    let headroom = headroom.min(f64::from(*ANIMATOR_SCALE.end())) as f32;
    headroom
}

const ANIMATOR_SCALE: std::ops::RangeInclusive<f32> = alpha2_model::ANIMATOR_SCALE_RANGE;

fn easing_output_range(easing: &Easing) -> [f64; 2] {
    match easing {
        Easing::Linear | Easing::Steps(_) => [0.0, 1.0],
        Easing::CubicBezier(curve) => bezier_output_range(f64::from(curve.y1), f64::from(curve.y2)),
        Easing::Points { points } => alpha2_model::easing_points_range(points),
    }
}

/// The largest `component` an animated value takes, `bound` for one bound to data.
fn largest<T>(animated: &Animated<T>, component: impl Fn(&T) -> f32, bound: f32) -> f64 {
    match animated {
        Animated::Constant { value } => f64::from(component(value)),
        Animated::Keyframes { before, after, .. }
            if [*before, *after].iter().any(|extrapolation| {
                matches!(
                    extrapolation,
                    Extrapolation::Linear | Extrapolation::RepeatOffset
                )
            }) =>
        {
            f64::from(bound)
        }
        Animated::Keyframes { keyframes, .. } => keyframes
            .iter()
            .zip(keyframes.iter().skip(1).map(Some).chain([None]))
            .map(|(left, right)| segment_largest(left, right, &component))
            .fold(f64::NEG_INFINITY, f64::max),
        Animated::Data(_) | Animated::Split { .. } => f64::from(bound),
    }
}

fn smallest(animated: &Animated<f32>, bound: f32) -> f64 {
    match animated {
        Animated::Constant { value } => f64::from(*value),
        Animated::Keyframes { before, after, .. }
            if [*before, *after].iter().any(|extrapolation| {
                matches!(
                    extrapolation,
                    Extrapolation::Linear | Extrapolation::RepeatOffset
                )
            }) =>
        {
            f64::from(bound)
        }
        Animated::Keyframes { keyframes, .. } => keyframes
            .iter()
            .zip(keyframes.iter().skip(1).map(Some).chain([None]))
            .map(|(left, right)| {
                let from = f64::from(left.value);
                let Some(right) = right else {
                    return from;
                };
                let to = f64::from(right.value);
                let [low, high] = match left.interpolation {
                    Interpolation::Hold => return from,
                    Interpolation::ValueBezier(curve) => {
                        return curve.range(left.value, right.value)[0];
                    }
                    Interpolation::Linear | Interpolation::Steps(_) => [0.0, 1.0],
                    Interpolation::CubicBezier(curve) => {
                        bezier_output_range(f64::from(curve.y1), f64::from(curve.y2))
                    }
                    Interpolation::Points { ref points } => {
                        alpha2_model::easing_points_range(points)
                    }
                };
                (from + (to - from) * low).min(from + (to - from) * high)
            })
            .fold(f64::INFINITY, f64::min),
        Animated::Data(_) | Animated::Split { .. } => f64::from(bound),
    }
}

/// The largest `component` from keyframe `left` to `right`, the left value alone for the last.
fn segment_largest<T>(
    left: &Keyframe<T>,
    right: Option<&Keyframe<T>>,
    component: &impl Fn(&T) -> f32,
) -> f64 {
    let from = f64::from(component(&left.value));
    let Some(right) = right else {
        return from;
    };
    let to = f64::from(component(&right.value));
    let [low, high] = match left.interpolation {
        Interpolation::Hold => return from,
        Interpolation::ValueBezier(curve) => {
            return curve.range(component(&left.value), component(&right.value))[1];
        }
        Interpolation::Linear | Interpolation::Steps(_) => [0.0, 1.0],
        Interpolation::CubicBezier(curve) => {
            bezier_output_range(f64::from(curve.y1), f64::from(curve.y2))
        }
        Interpolation::Points { ref points } => alpha2_model::easing_points_range(points),
    };
    (from + (to - from) * low).max(from + (to - from) * high)
}

/// The least and largest output of a `cubic-bezier` with these `y1`, `y2` over its whole
/// parameter range: its ends and where its derivative, a quadratic, is zero.
fn bezier_output_range(y1: f64, y2: f64) -> [f64; 2] {
    let output = |t: f64| {
        let rest = 1.0 - t;
        3.0 * rest * rest * t * y1 + 3.0 * rest * t * t * y2 + t * t * t
    };
    let (d0, d1, d2) = (y1, y2 - y1, 1.0 - y2);
    let (a, b, c) = (d0 - 2.0 * d1 + d2, 2.0 * (d1 - d0), d0);
    let mut roots = [None, None];
    if a.abs() <= f64::EPSILON {
        if b.abs() > f64::EPSILON {
            roots[0] = Some(-c / b);
        }
    } else {
        let discriminant = b * b - 4.0 * a * c;
        if discriminant >= 0.0 {
            let root = discriminant.sqrt();
            roots = [Some((-b + root) / (2.0 * a)), Some((-b - root) / (2.0 * a))];
        }
    }
    roots
        .into_iter()
        .flatten()
        .filter(|t| *t > 0.0 && *t < 1.0)
        .map(output)
        .fold([0.0, 1.0], |[low, high], value| {
            [low.min(value), high.max(value)]
        })
}
