//! Slotted `objects`, `presence`, and `appearances` output emission.

use alpha2_plugin_sdk::{Emitter, MAX_DATA_COORDINATE, MAX_DATA_VALUES, Range};

use crate::coco;
use crate::track::{SLOTS, Sample, Track};
use crate::vit::TrackedBox;

pub const POINTS_PER_SLOT: usize = 2;
pub const SCALARS_PER_SLOT: usize = 3;
const FOUR_DECIMALS: f64 = 1e4;
const NEVER_HELD_PLACE: [f32; 2] = [0.5, 0.5];

#[derive(Clone, Copy, Debug)]
struct SlotEntry {
    center: [f32; 2],
    size: [f32; 2],
    score: f32,
    class_id: Option<usize>,
}

fn round(value: f32) -> f32 {
    #[expect(clippy::cast_possible_truncation, reason = "rounded to four decimals")]
    let rounded = (libm::round(f64::from(value) * FOUR_DECIMALS) / FOUR_DECIMALS) as f32;
    rounded
}

fn coordinate(value: f32) -> f32 {
    round(value.clamp(-MAX_DATA_COORDINATE, MAX_DATA_COORDINATE))
}

fn samples_per_emitted(sample_count: usize) -> usize {
    let max_point_samples = MAX_DATA_VALUES / (SLOTS * POINTS_PER_SLOT * 2);
    let max_scalar_samples = MAX_DATA_VALUES / (SLOTS * SCALARS_PER_SLOT);
    let most = max_point_samples.min(max_scalar_samples);
    sample_count.div_ceil(most).max(1)
}

fn nearest_in_time(column: &[Option<SlotEntry>], times: &[i64]) -> Vec<Option<SlotEntry>> {
    let mut before: Vec<Option<usize>> = Vec::with_capacity(column.len());
    let mut last = None;
    for (index, item) in column.iter().enumerate() {
        if item.is_some() {
            last = Some(index);
        }
        before.push(last);
    }
    let mut after = vec![None; column.len()];
    let mut next = None;
    for index in (0..column.len()).rev() {
        if column[index].is_some() {
            next = Some(index);
        }
        after[index] = next;
    }
    (0..column.len())
        .map(|index| {
            let pick = match (before[index], after[index]) {
                (Some(b), Some(a)) => {
                    let time = times[index];
                    if time - times[b] <= times[a] - time {
                        b
                    } else {
                        a
                    }
                }
                (Some(only), None) | (None, Some(only)) => only,
                (None, None) => return None,
            };
            column[pick]
        })
        .collect()
}

fn emit_grid(out: &mut Emitter, times: &[i64], table: &[Vec<Option<SlotEntry>>]) {
    let places: Vec<Vec<Option<SlotEntry>>> = table
        .iter()
        .map(|column| nearest_in_time(column, times))
        .collect();
    let mut points = Vec::with_capacity(SLOTS * POINTS_PER_SLOT * 2);
    let mut scalars = Vec::with_capacity(SLOTS * SCALARS_PER_SLOT);
    let step = samples_per_emitted(times.len());
    for index in (0..times.len()).step_by(step) {
        points.clear();
        scalars.clear();
        for slot in 0..SLOTS {
            let present = table[slot][index];
            let place = present.or(places[slot][index]);
            let center = place.map_or(NEVER_HELD_PLACE, |entry| entry.center);
            let size = present.map_or([0.0, 0.0], |entry| entry.size);
            points.extend([
                Some(coordinate(center[0])),
                Some(coordinate(center[1])),
                Some(coordinate(size[0])),
                Some(coordinate(size[1])),
            ]);
            #[expect(
                clippy::cast_precision_loss,
                reason = "COCO class IDs 0..80 fit in f32"
            )]
            let class_id = present.and_then(|entry| entry.class_id).map(|id| id as f32);
            scalars.extend([
                Some(if present.is_some() { 1.0 } else { 0.0 }),
                Some(round(present.map_or(0.0, |entry| entry.score))),
                class_id,
            ]);
        }
        let time = times[index];
        out.sample("objects", time, &points);
        out.sample("presence", time, &scalars);
    }
}

fn span_bounds(times: &[i64], first: usize, last: usize, range: Range) -> (i64, i64) {
    let start = times[first].clamp(range.start, range.end);
    let raw_end = if last + 1 < times.len() {
        times[last + 1]
    } else {
        range.end
    };
    let end = raw_end.clamp(start, range.end);
    (start, end)
}

pub fn emit_detect(
    out: &mut Emitter,
    samples: &[Sample],
    tracks: &[Track],
    slots: &[Option<usize>],
    range: Range,
) {
    let times: Vec<i64> = samples.iter().map(|sample| sample.time).collect();
    let mut table = vec![vec![None; samples.len()]; SLOTS];
    let mut intervals: Vec<(i64, i64, usize, String, f32)> = Vec::new();
    for (track, slot) in tracks.iter().zip(slots) {
        let Some(slot) = *slot else {
            continue;
        };
        for &(index, det) in &track.points {
            table[slot][index] = Some(SlotEntry {
                center: det.center,
                size: det.size,
                score: det.score,
                class_id: Some(det.class_id),
            });
        }
        let (start, end) = span_bounds(&times, track.points[0].0, track.last().0, range);
        let name = coco::class_name(track.class_id).unwrap_or("object");
        intervals.push((
            start,
            end,
            slot,
            format!("obj{slot}:{name}"),
            round(track.mean_score()),
        ));
    }
    emit_grid(out, &times, &table);
    intervals.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    for (start, end, _, label, score) in intervals {
        out.interval("appearances", start, end, Some(&label), Some(score));
    }
}

pub fn emit_track(out: &mut Emitter, times: &[i64], tracked: &[Option<TrackedBox>], range: Range) {
    let mut table = vec![vec![None; times.len()]; SLOTS];
    for (index, item) in tracked.iter().enumerate() {
        table[0][index] = item.map(|entry| SlotEntry {
            center: entry.center,
            size: entry.size,
            score: entry.score,
            class_id: None,
        });
    }
    emit_grid(out, times, &table);

    let mut index = 0usize;
    while index < tracked.len() {
        if tracked[index].is_none() {
            index += 1;
            continue;
        }
        let first = index;
        let mut score_sum = 0.0_f32;
        while index < tracked.len() {
            if let Some(entry) = tracked[index] {
                score_sum += entry.score;
                index += 1;
            } else {
                break;
            }
        }
        let last = index - 1;
        #[expect(clippy::cast_precision_loss, reason = "span length fits inside f32")]
        let mean_score = score_sum / (last - first + 1) as f32;
        let (start, end) = span_bounds(times, first, last, range);
        out.interval(
            "appearances",
            start,
            end,
            Some("obj0"),
            Some(round(mean_score)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emitted_grid_stays_within_max_data_values() {
        let points_per_sample = SLOTS * POINTS_PER_SLOT * 2;
        let scalars_per_sample = SLOTS * SCALARS_PER_SLOT;
        for count in [
            1,
            1000,
            MAX_DATA_VALUES / points_per_sample,
            MAX_DATA_VALUES / points_per_sample + 1,
            250_000,
        ] {
            let emitted = count.div_ceil(samples_per_emitted(count));
            assert!(emitted * points_per_sample <= MAX_DATA_VALUES, "{count}");
            assert!(emitted * scalars_per_sample <= MAX_DATA_VALUES, "{count}");
        }
        assert_eq!(samples_per_emitted(1000), 1);
    }

    #[test]
    fn coordinate_rounds_to_four_decimals_and_clamps() {
        assert!((round(0.123_46) - 0.1235).abs() < 1e-7);
        assert!((round(-0.123_44) + 0.1234).abs() < 1e-7);
        assert_eq!(coordinate(40.0), MAX_DATA_COORDINATE);
    }
}
