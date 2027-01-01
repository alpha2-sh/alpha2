//! Cutting a clip into parts that each continue its source and time map.

use super::Removal;
use alpha2_model::{
    Clip, ClipId, DataInterpolation, DataSamples, DataSet, DataValues, LoopMode, Project,
    ProjectSettings, TimeMap,
};
use alpha2_time::{MediaTime, TimeRange};
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};

const SHUTTER_SAMPLED_VALUES: &str = "VisualProperties.";

/// Fresh clip ids, unique in the project: `<id>.<n>`.
pub(super) struct IdPool {
    taken: HashSet<String>,
    next_by_stem_and_digits: HashMap<(String, usize), u64>,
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
            next_by_stem_and_digits: HashMap::new(),
        }
    }

    fn fresh(&mut self, base: &ClipId) -> ClipId {
        let given = base.as_str();
        let (mut digits, mut first) = (1, 1_u64);
        loop {
            let end = given.floor_char_boundary(alpha2_model::MAX_ID_BYTES - 1 - digits);
            let stem = &given[..end];
            let next = self
                .next_by_stem_and_digits
                .entry((stem.to_owned(), digits))
                .or_insert(first);
            while *next < first * 10 {
                let id = format!("{stem}.{next}");
                *next += 1;
                if self.taken.insert(id.clone()) {
                    return ClipId::new(id).unwrap_or_else(|_| base.clone());
                }
            }
            digits += 1;
            first *= 10;
        }
    }
}

fn range(start: i64, end: i64) -> Option<TimeRange> {
    TimeRange::new(MediaTime(start), MediaTime(end))
        .ok()
        .filter(|range| !range.is_empty())
}

fn scale_up(value: i64, num: i64, den: i64) -> i64 {
    let floor_of_negated =
        (-(i128::from(value) * i128::from(num))).div_euclid(i128::from(den.max(1)));
    i64::try_from(-floor_of_negated).unwrap_or(i64::MAX)
}

/// One part of `clip` over `window` with `time_map` and `source`, before ids and keyframes.
fn piece(clip: &Clip, window: (i64, i64), source: (i64, i64), time_map: TimeMap) -> Option<Clip> {
    let mut part = clip.clone();
    part.timeline_range = range(window.0, window.1)?;
    part.source_range = range(source.0.min(source.1 - 1), source.1)?;
    part.time_map = time_map;
    Some(part)
}

fn loop_pieces(clip: &Clip, mode: LoopMode, window: (i64, i64)) -> Vec<((i64, i64), LoopPiece)> {
    let t0 = clip.timeline_range.start().ticks();
    let span = clip.source_range.end().ticks() - clip.source_range.start().ticks();
    let mut out = Vec::new();
    let (mut cursor, end) = window;
    while cursor < end {
        let pass = (cursor - t0).div_euclid(span);
        let pass_start = t0 + pass * span;
        let backward = mode == LoopMode::PingPong && pass % 2 == 1;
        let whole = cursor == pass_start && !backward && end - cursor > span;
        let to = if whole {
            end
        } else {
            (pass_start + span).min(end)
        };
        let piece = match (whole, backward) {
            (true, _) => LoopPiece::Passes,
            (false, true) => LoopPiece::Backward { pass_start },
            (false, false) => LoopPiece::Forward { pass_start },
        };
        out.push(((cursor, to), piece));
        cursor = to;
    }
    out
}

enum LoopPiece {
    Passes,
    Forward { pass_start: i64 },
    Backward { pass_start: i64 },
}

pub(super) fn piece_ranges(clip: &Clip, window: (i64, i64)) -> Vec<(i64, i64)> {
    match clip.time_map {
        TimeMap::Loop { mode } => loop_pieces(clip, mode, window)
            .into_iter()
            .map(|(range, _)| range)
            .collect(),
        TimeMap::Forward | TimeMap::Reverse | TimeMap::Freeze { .. } | TimeMap::Curve { .. } => {
            vec![window]
        }
    }
}

pub(super) fn part_count(clip: &Clip, windows: &[(i64, i64)]) -> usize {
    windows
        .iter()
        .map(|window| piece_ranges(clip, *window).len())
        .sum()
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
            let from = s0 + scale_up(a - t0, span, length);
            let to = s0 + scale_up(b - t0, span, length);
            piece(clip, window, (from, to), TimeMap::Forward)
                .into_iter()
                .collect()
        }
        TimeMap::Reverse => {
            let from = s0 + scale_up(t1 - b, span, length);
            let to = s0 + scale_up(t1 - a, span, length);
            piece(clip, window, (from, to), TimeMap::Reverse)
                .into_iter()
                .collect()
        }
        TimeMap::Freeze { .. } | TimeMap::Curve { .. } => {
            piece(clip, window, (s0, s1), clip.time_map.clone())
                .into_iter()
                .collect()
        }
        TimeMap::Loop { mode } => loop_pieces(clip, *mode, window)
            .into_iter()
            .filter_map(|((from, to), shown)| {
                let (source, time_map) = match shown {
                    LoopPiece::Passes => ((s0, s1), clip.time_map.clone()),
                    LoopPiece::Forward { pass_start } => (
                        (s0 + from - pass_start, s0 + to - pass_start),
                        TimeMap::Forward,
                    ),
                    LoopPiece::Backward { pass_start } => (
                        (s1 - (to - pass_start), s1 - (from - pass_start)),
                        TimeMap::Reverse,
                    ),
                };
                piece(clip, (from, to), source, time_map)
            })
            .collect(),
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
                let advanced = scale_up(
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

/// The parts of `clip` that show `window` of its timeline range, as [`super::EditRequest::SplitAt`]
/// cuts them. The first keeps the clip's id, and each further part of a loop takes one of
/// `next_id`. `settings` are those of the clip's project.
pub fn clip_window(
    clip: &Clip,
    window: TimeRange,
    settings: &ProjectSettings,
    mut next_id: impl FnMut() -> ClipId,
) -> Vec<Clip> {
    let start = window.start().max(clip.timeline_range.start()).ticks();
    let end = window.end().min(clip.timeline_range.end()).ticks();
    if start >= end {
        return Vec::new();
    }
    let reach = settings.shutter_reach(clip.motion_blur);
    let mut ids = IdPool {
        taken: HashSet::from([clip.id.as_str().to_owned()]),
        next_by_stem_and_digits: HashMap::new(),
    };
    let mut cut = parts(clip, &[(start, end)], reach, &mut ids, &mut Vec::new());
    for part in cut.iter_mut().skip(1) {
        let (made, given) = (part.id.clone(), next_id());
        part.for_each_timeline_value_mut(&mut |_, value| {
            value.via_clips_mut(&mut |via| {
                if *via == made {
                    via.clone_from(&given);
                }
            });
        });
        part.id = given;
    }
    cut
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

type Row = Vec<Option<f32>>;

fn cut_samples(samples: &mut DataSamples, removal: &Removal) {
    if samples.times.is_empty() {
        return;
    }
    let known = crate::data::KnownSamples::default();
    let width = samples.values.len() / samples.times.len();
    let channels = samples.channels.len().max(1);
    let arity = width / channels;
    let row = |sample: usize| &samples.values[sample * width..(sample + 1) * width];
    let mut entries: BTreeMap<i64, Row> = samples
        .times
        .iter()
        .enumerate()
        .filter_map(|(sample, time)| Some((removal.new_time(time.ticks())?, row(sample).to_vec())))
        .collect();
    let held = |channel: usize, tick: i64| -> Row {
        known
            .sample(samples, channel, arity, MediaTime(tick))
            .map_or_else(
                || vec![None; arity],
                |values| values.into_iter().map(Some).collect(),
            )
    };
    let lost = |channel: usize, tick: i64| {
        samples
            .times
            .partition_point(|time| time.ticks() <= tick)
            .checked_sub(1)
            .is_some_and(|sample| row(sample)[channel * arity].is_none())
    };
    let first_known: Vec<Option<i64>> = (0..channels)
        .map(|channel| {
            let sample = known.of(samples, channel, arity).first()?;
            Some(samples.times[*sample].ticks())
        })
        .collect();
    let linear = samples.interpolation == DataInterpolation::Linear;
    let first = samples.times[0].ticks();
    for &(from, to) in removal.ranges() {
        let start_removed = first_known
            .iter()
            .flatten()
            .any(|known| (from..to).contains(known));
        if ((linear && from > first) || (start_removed && from > 0))
            && let Some(at) = removal.new_time(from - 1)
            && !entries.contains_key(&at)
        {
            let row = (0..channels).flat_map(|channel| held(channel, from - 1));
            entries.insert(at, row.collect());
        }
        let Some(at) = removal.new_time(to) else {
            continue;
        };
        let row = (0..channels)
            .flat_map(|channel| held(channel, to))
            .collect();
        match entries.entry(at) {
            Entry::Occupied(mut kept) if kept.get().contains(&None) => {
                kept.insert(row);
            }
            Entry::Occupied(_) => {}
            Entry::Vacant(free) => {
                free.insert(row);
            }
        }
        if linear
            && (0..channels).any(|channel| lost(channel, to))
            && let Some(at) = removal.new_time(to.saturating_add(1))
            && !entries.contains_key(&at)
        {
            let row = (0..channels).flat_map(|channel| {
                if lost(channel, to) {
                    vec![None; arity]
                } else {
                    held(channel, to.saturating_add(1))
                }
            });
            entries.insert(at, row.collect());
        }
    }
    samples.times = entries.keys().copied().map(MediaTime).collect();
    samples.values = entries.into_values().flatten().collect();
}

pub(super) fn cut_data(set: &mut DataSet, removal: &Removal) {
    match &mut set.values {
        DataValues::Points(samples)
        | DataValues::Scalars(samples)
        | DataValues::Similarity(samples) => {
            cut_samples(samples, removal);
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
fn cut_item(start: &mut MediaTime, end: &mut MediaTime, removal: &Removal, instants: bool) -> bool {
    let windows = removal.kept_windows_ticks(start.ticks(), end.ticks().max(start.ticks() + 1));
    let (Some(first), Some(last)) = (windows.first(), windows.last()) else {
        return false;
    };
    let from = first.0 - removal.shift_of(first.0);
    let to = if end.ticks() == start.ticks() {
        from
    } else {
        last.1 - 1 - removal.shift_of(last.1 - 1) + 1
    };
    *start = MediaTime(from);
    *end = MediaTime(to);
    instants || from < to
}
