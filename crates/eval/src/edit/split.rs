//! Cutting a clip into parts that each continue its source and time map.

use alpha2_model::{
    Clip, ClipId, DataInterpolation, DataSet, DataValues, LoopMode, Project, TimeMap,
};
use alpha2_time::{MediaTime, TimeRange};
use std::collections::HashSet;

const SHUTTER_SAMPLED_VALUES: &str = "VisualProperties.";

/// Fresh clip ids, unique in the project: `<id>.<n>`.
pub(super) struct IdPool {
    taken: HashSet<String>,
}

impl IdPool {
    pub(super) fn new(project: &Project) -> Self {
        Self {
            taken: project
                .timeline
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter().map(|clip| clip.id.as_str().to_owned()))
                .collect(),
        }
    }

    fn fresh(&mut self, base: &ClipId) -> ClipId {
        let mut index = 1_u64;
        loop {
            let suffix = format!(".{index}");
            let given = base.as_str();
            let end = given.floor_char_boundary(alpha2_model::MAX_ID_BYTES - suffix.len());
            let id = format!("{}{suffix}", &given[..end]);
            if self.taken.insert(id.clone()) {
                return ClipId::new(id).unwrap_or_else(|_| base.clone());
            }
            index += 1;
        }
    }
}

fn range(start: i64, end: i64) -> Option<TimeRange> {
    TimeRange::new(MediaTime(start), MediaTime(end))
        .ok()
        .filter(|range| !range.is_empty())
}

/// `floor(value * num / den)` in wide integers.
fn scale(value: i64, num: i64, den: i64) -> i64 {
    i64::try_from((i128::from(value) * i128::from(num)).div_euclid(i128::from(den.max(1))))
        .unwrap_or(i64::MAX)
}

/// One part of `clip` over `window` with `time_map` and `source`, before ids and keyframes.
fn piece(clip: &Clip, window: (i64, i64), source: (i64, i64), time_map: TimeMap) -> Option<Clip> {
    let mut part = clip.clone();
    part.timeline_range = range(window.0, window.1)?;
    part.source_range = range(source.0, source.1)?;
    part.time_map = time_map;
    Some(part)
}

/// The pieces showing `window` of `clip`. That is one clip, or for a loop a head for a partial
/// pass, whole passes as a loop and, for a ping-pong starting backward, a reversed pass.
pub(super) fn pieces(clip: &Clip, window: (i64, i64)) -> Vec<Clip> {
    let (t0, t1) = (
        clip.timeline_range.start().ticks(),
        clip.timeline_range.end().ticks(),
    );
    let (s0, s1) = (
        clip.source_range.start().ticks(),
        clip.source_range.end().ticks(),
    );
    let (length, span) = (t1 - t0, s1 - s0);
    let (a, b) = window;
    match &clip.time_map {
        TimeMap::Forward => {
            let from = s0 + scale(a - t0, span, length);
            let to = s0 + scale(b - t0, span, length);
            piece(clip, window, (from, to), TimeMap::Forward)
                .into_iter()
                .collect()
        }
        TimeMap::Reverse => {
            let from = s0 + scale(t1 - b, span, length);
            let to = s0 + scale(t1 - a, span, length);
            piece(clip, window, (from, to), TimeMap::Reverse)
                .into_iter()
                .collect()
        }
        TimeMap::Freeze { .. } | TimeMap::Curve { .. } => {
            piece(clip, window, (s0, s1), clip.time_map.clone())
                .into_iter()
                .collect()
        }
        TimeMap::Loop { mode } => {
            let mut out = Vec::new();
            let mut cursor = a;
            while cursor < b {
                let pass = (cursor - t0).div_euclid(span);
                let pass_start = t0 + pass * span;
                let pass_end = (pass_start + span).min(b);
                let backward = *mode == LoopMode::PingPong && pass % 2 == 1;
                if cursor == pass_start && !backward && b - cursor > span {
                    // Whole passes from a forward pass: one loop over the rest.
                    out.extend(piece(clip, (cursor, b), (s0, s1), clip.time_map.clone()));
                    break;
                }
                let phase = (cursor - pass_start, pass_end - pass_start);
                let (map, source) = if backward {
                    (TimeMap::Reverse, (s1 - phase.1, s1 - phase.0))
                } else {
                    (TimeMap::Forward, (s0 + phase.0, s0 + phase.1))
                };
                out.extend(piece(clip, (cursor, pass_end), source, map));
                cursor = pass_end;
            }
            out
        }
    }
}

/// `clip` cut to the windows in `keep`, at their old timeline positions. A window that is the
/// whole clip keeps the clip; other parts get fresh ids recorded in `created`, and their
/// bindings through the clip read through the part.
pub(super) fn parts(
    clip: &Clip,
    keep: &[(i64, i64)],
    reach: (i64, i64),
    ids: &mut IdPool,
    created: &mut Vec<super::Created>,
) -> Vec<Clip> {
    let whole = (
        clip.timeline_range.start().ticks(),
        clip.timeline_range.end().ticks(),
    );
    if keep == [whole] {
        return vec![clip.clone()];
    }
    let mut out = Vec::new();
    let mut first = true;
    for window in keep {
        for mut part in pieces(clip, *window) {
            let window = (
                part.timeline_range.start().ticks(),
                part.timeline_range.end().ticks(),
            );
            if first {
                first = false;
            } else {
                part.id = ids.fresh(&clip.id);
                created.push(super::Created {
                    id: part.id.clone(),
                    from: clip.id.clone(),
                });
            }
            if let Some(composition) = &mut part.composition {
                let advanced = scale(
                    window.0 - whole.0,
                    i64::from(composition.scale.num),
                    i64::from(composition.scale.den),
                );
                composition.offset = MediaTime(composition.offset.ticks() + advanced);
            }
            fades(&mut part, whole, window);
            let new_id = part.id.clone();
            let sampled = (
                window.0.saturating_add(reach.0),
                window.1.saturating_add(reach.1),
            );
            part.for_each_timeline_value_mut(&mut |at, value| {
                value.keep_window(if at.starts_with(SHUTTER_SAMPLED_VALUES) {
                    sampled
                } else {
                    window
                });
                value.via_clips_mut(&mut |via| {
                    if *via == clip.id {
                        via.clone_from(&new_id);
                    }
                });
            });
            out.push(part);
        }
    }
    out
}

/// Keeps fades where they were, so a part keeps a fade only where the fade lies inside it.
fn fades(part: &mut Clip, whole: (i64, i64), window: (i64, i64)) {
    if window.0 != whole.0 {
        part.audio.fade_in = MediaTime::ZERO;
    }
    if window.1 != whole.1 {
        part.audio.fade_out = MediaTime::ZERO;
    }
}

/// `part` moved left by `delta` ticks with every keyframe.
pub(super) fn moved(mut part: Clip, delta: i64) -> Clip {
    if delta == 0 {
        return part;
    }
    let (start, end) = (
        part.timeline_range.start().ticks(),
        part.timeline_range.end().ticks(),
    );
    part.timeline_range = TimeRange::new(MediaTime(start - delta), MediaTime(end - delta))
        .unwrap_or(part.timeline_range);
    part.for_each_timeline_value_mut(&mut |_, value| value.shift(-delta));
    part
}

/// A timeline-anchored set with the removed ranges cut out and later times moved left. A sample
/// set keeps, at each cut, the value read just after it (and a linear set the value just before
/// it), so both kept sides read as before.
pub(super) fn cut_data(set: &mut DataSet, removal: &[(i64, i64)]) {
    let new_time = |tick: i64| super::new_time(tick, removal);
    match &mut set.values {
        DataValues::Points(samples)
        | DataValues::Scalars(samples)
        | DataValues::Similarity(samples) => {
            // No sample means nothing to move or hold.
            if samples.times.is_empty() {
                return;
            }
            let width = samples.values.len() / samples.times.len();
            let channels = samples.channels.len().max(1);
            let arity = width / channels;
            let mut entries: Vec<(i64, Vec<Option<f32>>)> = Vec::new();
            for (index, time) in samples.times.iter().enumerate() {
                if let Some(tick) = new_time(time.ticks()) {
                    entries.push((
                        tick,
                        samples.values[index * width..(index + 1) * width].to_vec(),
                    ));
                }
            }
            // A linear set also keys the tick before each cut, so the line before it keeps its
            // slope; the pair one tick apart is the step.
            let linear = samples.interpolation == DataInterpolation::Linear;
            let first = samples.times[0].ticks();
            for (from, to) in removal {
                let before = (linear && *from > first).then_some(from - 1);
                for read in before.into_iter().chain([*to]) {
                    let Some(at) = new_time(read) else { continue };
                    if entries.iter().any(|(tick, _)| *tick == at) {
                        continue;
                    }
                    let held = (0..channels)
                        .flat_map(|channel| {
                            crate::sample_channel(samples, channel, arity, MediaTime(read))
                                .map_or_else(
                                    || vec![None; arity],
                                    |values| values.into_iter().map(Some).collect(),
                                )
                        })
                        .collect::<Vec<_>>();
                    entries.push((at, held));
                }
            }
            entries.sort_by_key(|(tick, _)| *tick);
            samples.times = entries.iter().map(|(tick, _)| MediaTime(*tick)).collect();
            samples.values = entries.into_iter().flat_map(|(_, values)| values).collect();
        }
        DataValues::Words(words) => {
            words.retain_mut(|word| cut_item(&mut word.start, &mut word.end, removal, false));
            words.sort_by_key(|word| (word.start, word.end));
        }
        DataValues::Intervals(intervals) => {
            intervals.retain_mut(|item| cut_item(&mut item.start, &mut item.end, removal, true));
            intervals.sort_by_key(|item| (item.start, item.end));
        }
    }
}

/// An item's edges moved past removed ranges; `false` drops it when nothing of it stays.
fn cut_item(
    start: &mut MediaTime,
    end: &mut MediaTime,
    removal: &[(i64, i64)],
    instants: bool,
) -> bool {
    let windows =
        super::kept_windows_ticks(start.ticks(), end.ticks().max(start.ticks() + 1), removal);
    let (Some(first), Some(last)) = (windows.first(), windows.last()) else {
        return false;
    };
    let from = first.0 - super::shift_of(first.0, removal);
    let to = if end.ticks() == start.ticks() {
        from
    } else {
        last.1 - 1 - super::shift_of(last.1 - 1, removal) + 1
    };
    *start = MediaTime(from);
    *end = MediaTime(to);
    instants || from < to
}
