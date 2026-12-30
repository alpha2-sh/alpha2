//! Text animators applied to a laid-out text: each cluster's selection and resulting state.
//!
//! Selection follows After Effects' text animators. A Range selector counts units
//! (characters, non-space characters, words or lines) in an order, and shapes and eases its
//! range at the ends. A Timing selector picks the characters of runs by the run's time against
//! the current time. A Class selector picks the characters of runs that carry a class. An Nth
//! selector picks every so many units, a Wave selector weighs units by a periodic function of
//! their index, and a Wiggly selector by smooth noise over their index and time. Only integer
//! arithmetic, `+ - * /`, `sqrt` and `libm` enter the selection, so native and wasm agree bit
//! for bit.

use alpha2_eval::{SampledAnimator, SampledSelector};
use alpha2_model::{
    Easing, RangeOrder, RangeShape, RangeUnits, RunState, RunTime, TextAnimator, TextRun,
    TextSelector, TextUnit,
};
use alpha2_text::{
    ClusterState, ColorMix, MAX_CLUSTER_SCALE, RevealEdge, StrokeWidthMix, TextLayout,
};
use alpha2_time::MediaTime;

const _: () = assert!(alpha2_text::MAX_REVEAL_EDGES >= alpha2_model::MAX_TEXT_ANIMATORS);
const _: () = assert!(alpha2_text::MAX_TEXT_SPANS > alpha2_model::MAX_TEXT_RUNS);

/// The selection that `selector` gives each cluster of `layout`, at `time` for a Timing
/// selector: in `[0, 1]`, except where a Range selector's easing leaves that interval and in
/// `[-1, 1]` for a Wave or Wiggly selector. `runs` is empty for a plain string.
#[must_use]
pub fn selection(
    selector: &SampledSelector,
    layout: &TextLayout,
    runs: &[TextRun],
    time: MediaTime,
) -> Vec<f32> {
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
            let (mut unit_of, mut count) = units_of(layout, *based_on);
            if *order != RangeOrder::Forward {
                let (ranks, distinct) = crate::text_selectors::ranks(*order, count, *seed);
                for unit in unit_of.iter_mut().flatten() {
                    *unit = ranks[*unit as usize];
                }
                count = distinct;
            }
            #[allow(clippy::cast_precision_loss)]
            let count_f = count as f32;
            let (mut s, mut e) = match units {
                RangeUnits::Percent => (
                    (start + offset) / 100.0 * count_f,
                    (end + offset) / 100.0 * count_f,
                ),
                RangeUnits::Index => (start + offset, end + offset),
            };
            if s > e {
                std::mem::swap(&mut s, &mut e);
            }
            unit_of
                .iter()
                .map(|unit| {
                    unit.map_or(0.0, |unit| {
                        eased(easing, range_value(*shape, unit, s, e)) * amount
                    })
                })
                .collect()
        }
        SampledSelector::Timing { state, ramp, sweep } => {
            timing(layout, runs, time, *state, *ramp, *sweep)
        }
        SampledSelector::Class { class } => {
            let run_of = run_of_clusters(layout, runs);
            run_of
                .iter()
                .map(|run| {
                    let selected =
                        run.is_some_and(|run| runs[run].class.iter().any(|name| name == class));
                    if selected { 1.0 } else { 0.0 }
                })
                .collect()
        }
        SampledSelector::Nth { based_on, .. }
        | SampledSelector::Wave { based_on, .. }
        | SampledSelector::Wiggly { based_on, .. } => {
            crate::text_selectors::unit_weights(selector, &units_of(layout, *based_on).0)
        }
    }
}

/// Each cluster's unit index under `based_on` (`None` for a cluster in no unit, such as a
/// space under `words`), and the unit count.
fn units_of(layout: &TextLayout, based_on: TextUnit) -> (Vec<Option<u32>>, u32) {
    let clusters = &layout.clusters;
    match based_on {
        TextUnit::Characters => (
            (0..u32::try_from(clusters.len()).unwrap_or(u32::MAX))
                .map(Some)
                .collect(),
            u32::try_from(clusters.len()).unwrap_or(u32::MAX),
        ),
        TextUnit::CharactersExcludingSpaces => {
            let mut next = 0;
            let units = clusters
                .iter()
                .map(|cluster| {
                    (!cluster.is_space).then(|| {
                        next += 1;
                        next - 1
                    })
                })
                .collect();
            (units, next)
        }
        TextUnit::Words => {
            let count = clusters
                .iter()
                .filter_map(|cluster| cluster.word)
                .max()
                .map_or(0, |last| last + 1);
            (clusters.iter().map(|cluster| cluster.word).collect(), count)
        }
        TextUnit::Lines => (
            clusters.iter().map(|cluster| Some(cluster.line)).collect(),
            u32::try_from(layout.lines.len()).unwrap_or(u32::MAX),
        ),
    }
}

/// The value `shape` gives unit `unit` (covering `[unit, unit + 1)`) of a range from `s` to
/// `e` in unit space, `s <= e`.
#[allow(clippy::cast_precision_loss, clippy::many_single_char_names)]
fn range_value(shape: RangeShape, unit: u32, s: f32, e: f32) -> f32 {
    let i = unit as f32;
    #[allow(clippy::float_cmp)]
    if e == s {
        let after = if i + 0.5 > s { 1.0 } else { 0.0 };
        return match shape {
            RangeShape::RampUp => after,
            RangeShape::RampDown => 1.0 - after,
            RangeShape::Square | RangeShape::Triangle | RangeShape::Round | RangeShape::Smooth => {
                0.0
            }
        };
    }
    let ramp = || (i + 0.5 - s) / (e - s);
    let triangle = |u: f32| {
        if (0.0..=1.0).contains(&u) {
            1.0 - (2.0 * u - 1.0).abs()
        } else {
            0.0
        }
    };
    match shape {
        RangeShape::Square => (e.min(i + 1.0) - s.max(i)).clamp(0.0, 1.0),
        RangeShape::RampUp => ramp().clamp(0.0, 1.0),
        RangeShape::RampDown => 1.0 - ramp().clamp(0.0, 1.0),
        RangeShape::Triangle => triangle(ramp()),
        RangeShape::Round => {
            let u = ramp();
            if (0.0..=1.0).contains(&u) {
                let x = 2.0 * u - 1.0;
                (1.0 - x * x).max(0.0).sqrt()
            } else {
                0.0
            }
        }
        RangeShape::Smooth => {
            let t = triangle(ramp());
            t * t * (3.0 - 2.0 * t)
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "an eased selection, near [0, 1]"
)]
fn eased(easing: &Easing, value: f32) -> f32 {
    match easing {
        Easing::Linear => value,
        easing => easing.apply(f64::from(value)) as f32,
    }
}

/// The run each cluster belongs to, by the run holding its first byte; `None` without runs.
fn run_of_clusters(layout: &TextLayout, runs: &[TextRun]) -> Vec<Option<usize>> {
    let mut ends = Vec::with_capacity(runs.len());
    let mut end = 0;
    for run in runs {
        end += run.text.len();
        ends.push(end);
    }
    layout
        .clusters
        .iter()
        .map(|cluster| {
            let run = ends.partition_point(|&end| end <= cluster.bytes.start);
            (run < runs.len()).then_some(run)
        })
        .collect()
}

pub(crate) fn timing_moment(
    runs: &[TextRun],
    animators: &[TextAnimator],
    time: MediaTime,
) -> Option<MediaTime> {
    let ramp = animators
        .iter()
        .filter_map(|animator| match &animator.selector {
            TextSelector::Timing { ramp, .. } => Some(ramp.ticks().max(0)),
            _ => None,
        })
        .max()?;
    let spans = || runs.iter().filter_map(|run| run.time);
    let before = spans().map(|span| span.start.ticks()).min()?;
    let settled = spans().map(|span| span.end.ticks()).max()?;
    let moment = time
        .ticks()
        .min(settled.saturating_add(ramp))
        .max(before.saturating_sub(1));
    Some(MediaTime::from_ticks(moment))
}

/// A Timing selector's selection of each cluster at `time`.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn timing(
    layout: &TextLayout,
    runs: &[TextRun],
    time: MediaTime,
    state: RunState,
    ramp: MediaTime,
    sweep: bool,
) -> Vec<f32> {
    let run_of = run_of_clusters(layout, runs);
    let ramp = ramp.ticks();
    // How far past `at` the time is, faded over the ramp: a step without one.
    let reached = |at: i64| -> f32 {
        let past = time.ticks().saturating_sub(at);
        if ramp <= 0 {
            if past >= 0 { 1.0 } else { 0.0 }
        } else {
            (past as f64 / ramp as f64).clamp(0.0, 1.0) as f32
        }
    };
    // Each run's clusters in order, for a sweep's share of the run.
    let mut place = vec![(0_usize, 0_usize); run_of.len()];
    let mut counts = vec![0_usize; runs.len()];
    for (cluster, run) in run_of.iter().enumerate() {
        if let Some(run) = run {
            place[cluster].0 = counts[*run];
            counts[*run] += 1;
        }
    }
    for (cluster, run) in run_of.iter().enumerate() {
        if let Some(run) = run {
            place[cluster].1 = counts[*run];
        }
    }
    run_of
        .iter()
        .zip(place)
        .map(|(run, (index, count))| {
            let Some(span) = run.and_then(|run| runs[run].time) else {
                return 0.0;
            };
            let (start, end) = (span.start.ticks(), span.end.ticks());
            let (a, b) = if sweep && count > 0 {
                let length = i128::from(end - start);
                let share = |at: usize| {
                    i64::try_from(i128::from(start) + length * at as i128 / count as i128)
                        .unwrap_or(end)
                };
                (share(index), share(index + 1))
            } else {
                (start, end)
            };
            let (begun, ended) = (reached(a), reached(b));
            match state {
                RunState::Upcoming => 1.0 - begun,
                RunState::Active => begun * (1.0 - ended),
                RunState::Spoken => ended,
            }
        })
        .collect()
}

/// Each cluster's state under `animators` at `time`, in pixels of a `font_size`-pixel font,
/// and a hash of the states. The hash is 0 when every state is identity, so the text draws as
/// it would without animators. `base_fill` and `base_stroke` are where color mixes start.
///
/// No selector counts the ellipsis of a clamped text. It takes the state of the cluster before
/// it, so it moves and fades with the text it ends. No selector counts the clusters of a
/// [`TextRun::generated`] run either; they keep the identity state.
#[must_use]
pub fn cluster_states(
    layout: &TextLayout,
    runs: &[TextRun],
    animators: &[SampledAnimator],
    time: MediaTime,
    font_size: f32,
) -> (Vec<ClusterState>, u64) {
    if runs.iter().any(|run| run.generated) {
        let generated = run_of_clusters(layout, runs)
            .into_iter()
            .map(|run| run.is_some_and(|run| runs[run].generated))
            .collect::<Vec<_>>();
        let kept = runs
            .iter()
            .filter(|run| !run.generated)
            .cloned()
            .collect::<Vec<_>>();
        let (states, hash) = cluster_states(
            &without_clusters(layout, &generated),
            &kept,
            animators,
            time,
            font_size,
        );
        let mut states = states.into_iter();
        let all = generated
            .iter()
            .map(|&generated| {
                if generated {
                    ClusterState::IDENTITY
                } else {
                    states.next().unwrap_or(ClusterState::IDENTITY)
                }
            })
            .collect();
        return (all, hash);
    }
    let Some(mark) = layout.clusters.iter().position(|cluster| cluster.ellipsis) else {
        return text_states(layout, runs, animators, time, font_size);
    };
    let mut text = layout.clone();
    text.clusters.remove(mark);
    for line in &mut text.lines {
        let shift = |index: usize| index - usize::from(index > mark);
        line.clusters = shift(line.clusters.start)..shift(line.clusters.end);
    }
    let (mut states, hash) = text_states(&text, runs, animators, time, font_size);
    let before = mark
        .checked_sub(1)
        .map_or(ClusterState::IDENTITY, |index| states[index]);
    states.insert(mark, before);
    (states, hash)
}

fn without_clusters(layout: &TextLayout, dropped: &[bool]) -> TextLayout {
    let mut clusters = Vec::with_capacity(layout.clusters.len());
    let mut lines = Vec::<alpha2_text::LineInfo>::new();
    let (mut removed_bytes, mut words, mut line_of) = (0, Vec::<u32>::new(), None);
    for (cluster, &dropped) in layout.clusters.iter().zip(dropped) {
        if dropped {
            removed_bytes += cluster.bytes.len();
            continue;
        }
        let mut kept = cluster.clone();
        kept.bytes = kept.bytes.start - removed_bytes..kept.bytes.end - removed_bytes;
        kept.word = cluster.word.map(|word| {
            let at = words
                .iter()
                .position(|&held| held == word)
                .unwrap_or_else(|| {
                    words.push(word);
                    words.len() - 1
                });
            u32::try_from(at).unwrap_or(u32::MAX)
        });
        if line_of != Some(cluster.line) {
            line_of = Some(cluster.line);
            let line = &layout.lines[cluster.line as usize];
            lines.push(alpha2_text::LineInfo {
                clusters: clusters.len()..clusters.len(),
                ..line.clone()
            });
        }
        kept.line = u32::try_from(lines.len() - 1).unwrap_or(u32::MAX);
        clusters.push(kept);
        if let Some(line) = lines.last_mut() {
            line.clusters.end = clusters.len();
        }
    }
    TextLayout {
        clusters,
        lines,
        font_size: layout.font_size,
    }
}

fn text_states(
    layout: &TextLayout,
    runs: &[TextRun],
    animators: &[SampledAnimator],
    time: MediaTime,
    font_size: f32,
) -> (Vec<ClusterState>, u64) {
    let mut states = vec![ClusterState::IDENTITY; layout.clusters.len()];
    // Rotation is summed in degrees and turned into radians once.
    let mut degrees = vec![0.0_f32; states.len()];
    for animator in animators {
        let weights = selection(&animator.selector, layout, runs, time);
        for ((state, degrees), weight) in states.iter_mut().zip(&mut degrees).zip(weights) {
            if weight == 0.0 {
                continue;
            }
            let share = weight.clamp(0.0, 1.0);
            if let Some([x, y]) = animator.offset {
                state.offset[0] += weight * x * font_size;
                state.offset[1] += weight * y * font_size;
            }
            if let Some(scale) = animator.scale {
                for (axis, target) in state.scale.iter_mut().zip(scale) {
                    *axis *= (1.0 + weight * (target - 1.0)).max(0.0);
                }
                if animator.advance_follows_scale {
                    state.advance_scale *= (1.0 + weight * (scale[0] - 1.0)).max(0.0);
                }
            }
            if let Some(rotation) = animator.rotation_degrees {
                *degrees += weight * rotation;
            }
            if let Some(opacity) = animator.opacity {
                state.opacity *= 1.0 + share * (opacity - 1.0);
            }
            if let Some(target) = animator.fill.filter(|_| share > 0.0) {
                state.fill = Some(mix_toward(state.fill, target, share));
            }
            if let Some(target) = animator.stroke.filter(|_| share > 0.0) {
                state.stroke = Some(mix_toward(state.stroke, target, share));
            }
            if let Some(width) = animator.stroke_width.filter(|_| share > 0.0) {
                state.stroke_width = Some(widened(state.stroke_width, width * font_size, share));
            }
            if let Some(tracking) = animator.tracking {
                state.tracking += weight * tracking * font_size;
            }
            if let Some(reveal) = animator.reveal {
                let progress = 1.0 + share * (reveal.progress - 1.0);
                if progress < 1.0
                    && let Some(slot) = state.reveals.iter_mut().find(|slot| slot.is_none())
                {
                    let angle = reveal.angle_degrees.to_radians();
                    *slot = Some(RevealEdge {
                        direction: [libm::cosf(angle), libm::sinf(angle)],
                        progress: progress.max(0.0),
                        feather: reveal.feather * font_size,
                    });
                }
            }
        }
    }
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut feed = |value: f32| {
        for byte in value.to_bits().to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    let mut identity = true;
    for (state, degrees) in states.iter_mut().zip(degrees) {
        state.rotation = degrees.to_radians();
        state.opacity = state.opacity.clamp(0.0, 1.0);
        // Scales of several animators multiply; the product keeps one animator's limit.
        state.scale = state.scale.map(|axis| axis.min(MAX_CLUSTER_SCALE));
        state.advance_scale = state.advance_scale.min(MAX_CLUSTER_SCALE);
        identity &= state.is_identity();
        let mixes = [state.fill, state.stroke].map(|mix| {
            mix.map_or([1.0, 0.0, 0.0, 0.0, 0.0], |mix| {
                [mix.keep, mix.add[0], mix.add[1], mix.add[2], mix.add[3]]
            })
        });
        for value in state
            .offset
            .into_iter()
            .chain(state.scale)
            .chain([state.rotation, state.opacity, state.tracking])
            .chain(mixes.into_iter().flatten())
        {
            feed(value);
        }
        if state.advance_scale.to_bits() != 1.0_f32.to_bits() {
            feed(state.advance_scale);
        }
        if let Some(mix) = state.stroke_width {
            feed(mix.keep);
            feed(mix.add);
        }
        for edge in state.reveals.iter().flatten() {
            for value in [
                edge.direction[0],
                edge.direction[1],
                edge.progress,
                edge.feather,
            ] {
                feed(value);
            }
        }
    }
    (states, if identity { 0 } else { hash.max(1) })
}

/// The highlight's steps at `time` over a text of `runs`: the byte ranges of the timed runs that
/// have started, in the order they started (ties in text order), each with the eased progress of
/// its slide, the first at 1. Earlier steps a step at 1 replaces are left out. Empty before the
/// first run starts, and with [`alpha2_model::HighlightGap::Hide`] once the current run ended.
#[must_use]
pub fn highlight_steps(
    runs: &[TextRun],
    time: MediaTime,
    highlight: &alpha2_model::TextHighlight,
) -> Vec<(std::ops::Range<usize>, f32)> {
    let mut start = 0;
    let mut started = runs
        .iter()
        .filter_map(|run| {
            let bytes = start..start + run.text.len();
            start = bytes.end;
            run.time
                .filter(|span| span.start <= time)
                .map(|span| (span, bytes))
        })
        .collect::<Vec<_>>();
    started.sort_by_key(|(span, bytes)| (span.start, bytes.start));
    let Some((current, _)) = started.last() else {
        return Vec::new();
    };
    let hide = highlight.gap == alpha2_model::HighlightGap::Hide;
    if hide && time >= current.end {
        return Vec::new();
    }
    let mut steps = Vec::<(std::ops::Range<usize>, f32)>::with_capacity(started.len());
    let mut previous: Option<RunTime> = None;
    for (span, bytes) in started {
        let jumps = previous.is_none_or(|previous| hide && span.start > previous.end);
        let progress = if jumps || highlight.transition <= MediaTime::ZERO {
            1.0
        } else {
            #[expect(clippy::cast_precision_loss, reason = "ticks within ten seconds")]
            let linear =
                (time.ticks() - span.start.ticks()) as f64 / highlight.transition.ticks() as f64;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "eased progress near [0, 1]"
            )]
            let eased = highlight.easing.apply(linear) as f32;
            if linear >= 1.0 {
                1.0
            } else {
                eased.clamp(0.0, 1.0)
            }
        };
        if progress >= 1.0 {
            steps.clear();
        }
        steps.push((bytes, progress));
        previous = Some(span);
    }
    if steps.len() > alpha2_text::MAX_HIGHLIGHT_STEPS {
        steps.drain(..steps.len() - alpha2_text::MAX_HIGHLIGHT_STEPS);
        steps[0].1 = 1.0;
    }
    steps
}

/// `mix` (or the color unchanged) mixed toward the straight sRGB `target` by `weight`, in
/// premultiplied linear light.
fn mix_toward(mix: Option<ColorMix>, target: [f32; 4], weight: f32) -> ColorMix {
    let mix = mix.unwrap_or(ColorMix {
        keep: 1.0,
        add: [0.0; 4],
    });
    let target = premultiplied_linear(target);
    ColorMix {
        keep: mix.keep * (1.0 - weight),
        add: std::array::from_fn(|channel| {
            mix.add[channel] * (1.0 - weight) + target[channel] * weight
        }),
    }
}

fn widened(mix: Option<StrokeWidthMix>, reach: f32, weight: f32) -> StrokeWidthMix {
    let mix = mix.unwrap_or(StrokeWidthMix {
        keep: 1.0,
        add: 0.0,
    });
    StrokeWidthMix {
        keep: mix.keep * (1.0 - weight),
        add: mix.add * (1.0 - weight) + reach * weight,
    }
}

/// Straight sRGB to premultiplied linear light, as paint stops convert.
fn premultiplied_linear(color: [f32; 4]) -> [f32; 4] {
    let alpha = color[3].clamp(0.0, 1.0);
    let linear = |value: f32| {
        let value = value.clamp(0.0, 1.0);
        if value >= 1.0 {
            1.0
        } else if value <= 0.040_45 {
            value / 12.92
        } else {
            libm::powf((value + 0.055) / 1.055, 2.4)
        }
    };
    [
        linear(color[0]) * alpha,
        linear(color[1]) * alpha,
        linear(color[2]) * alpha,
        alpha,
    ]
}

#[cfg(test)]
#[path = "text_animation_tests.rs"]
mod tests;
