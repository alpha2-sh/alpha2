//! The slots' values on the shared time grid, rounded, as the two outputs' samples.

use alpha2_plugin_sdk::{Emitter, MAX_DATA_COORDINATE, MAX_DATA_VALUES};

use crate::detect::{Detection, LANDMARKS};
use crate::mesh::{OUTLINE_POINTS, Outline};
use crate::track::{SLOTS, Sample, Track};

pub const POINTS_PER_SLOT: usize = 2 + LANDMARKS;
pub const SCALARS_PER_SLOT: usize = 3;
const FOUR_DECIMALS: f64 = 1e4;
const NEVER_HELD_PLACE: [f32; 2] = [0.5, 0.5];
pub const OUTLINE_OUTPUTS: [&str; SLOTS] = [
    "oval0", "oval1", "oval2", "oval3", "oval4", "oval5", "oval6", "oval7",
];

pub struct EmittedTrack {
    pub slot: usize,
    pub track: Track,
    pub outlines: Option<Vec<Option<Outline>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotEntry {
    sample: usize,
    track: usize,
    point: usize,
}

fn round(value: f32) -> f32 {
    #[expect(clippy::cast_possible_truncation, reason = "rounded to four decimals")]
    let rounded = (libm::round(f64::from(value) * FOUR_DECIMALS) / FOUR_DECIMALS) as f32;
    rounded
}

fn coordinate(value: f32) -> f32 {
    round(value.clamp(-MAX_DATA_COORDINATE, MAX_DATA_COORDINATE))
}

#[must_use]
pub fn clockwise_roll_degrees(face: &Detection, width: f32, height: f32) -> f32 {
    let [right, left] = [face.landmarks[0], face.landmarks[1]];
    libm::atan2f((left[1] - right[1]) * height, (left[0] - right[0]) * width).to_degrees()
}

fn entries_by_slot(emitted: &[EmittedTrack]) -> [Vec<SlotEntry>; SLOTS] {
    let mut slots: [Vec<SlotEntry>; SLOTS] = std::array::from_fn(|_| Vec::new());
    for (track_idx, item) in emitted.iter().enumerate() {
        let entries = &mut slots[item.slot];
        for (point_idx, point) in item.track.points.iter().enumerate() {
            entries.push(SlotEntry {
                sample: point.sample,
                track: track_idx,
                point: point_idx,
            });
        }
    }
    for entries in &mut slots {
        entries.sort_by_key(|entry| entry.sample);
    }
    slots
}

fn nearest_entry(
    entries: &[SlotEntry],
    cursor: usize,
    sample_index: usize,
    samples: &[Sample],
) -> Option<SlotEntry> {
    let before = cursor
        .checked_sub(1)
        .and_then(|idx| entries.get(idx))
        .copied();
    let after = entries.get(cursor).copied();
    match (before, after) {
        (Some(b), Some(a)) => {
            let time = samples[sample_index].time;
            if time - samples[b.sample].time <= samples[a.sample].time - time {
                Some(b)
            } else {
                Some(a)
            }
        }
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    }
}

fn samples_per_emitted(samples: usize) -> usize {
    let most = MAX_DATA_VALUES / (SLOTS * POINTS_PER_SLOT * 2);
    samples.div_ceil(most).max(1)
}

pub fn emit(
    out: &mut Emitter,
    samples: &[Sample],
    emitted: &[EmittedTrack],
    frame: (f32, f32),
    outlines: bool,
) {
    let slot_entries = entries_by_slot(emitted);
    let mut cursors = [0usize; SLOTS];
    let mut points = Vec::with_capacity(SLOTS * POINTS_PER_SLOT * 2);
    let mut scalars = Vec::with_capacity(SLOTS * SCALARS_PER_SLOT);
    let mut outline = Vec::with_capacity(OUTLINE_POINTS * 2);
    for index in (0..samples.len()).step_by(samples_per_emitted(samples.len())) {
        points.clear();
        scalars.clear();
        for slot in 0..SLOTS {
            let entries = &slot_entries[slot];
            let cursor = &mut cursors[slot];
            while entries
                .get(*cursor)
                .is_some_and(|entry| entry.sample < index)
            {
                *cursor += 1;
            }
            let present = entries
                .get(*cursor)
                .filter(|entry| entry.sample == index)
                .copied();
            let place = present.or_else(|| nearest_entry(entries, *cursor, index, samples));
            let present_face = present.map(|e| emitted[e.track].track.points[e.point].detection);
            let place_face = place.map(|e| emitted[e.track].track.points[e.point].detection);
            let center = place_face.map_or(NEVER_HELD_PLACE, |face| face.center);
            let size = present_face.map_or([0.0, 0.0], |face| face.size);
            points.extend(center.iter().chain(&size).map(|&v| Some(coordinate(v))));
            for landmark in 0..LANDMARKS {
                let at = place_face.map_or(NEVER_HELD_PLACE, |face| face.landmarks[landmark]);
                points.extend(at.iter().map(|&v| Some(coordinate(v))));
            }
            let roll =
                place_face.map_or(0.0, |face| clockwise_roll_degrees(&face, frame.0, frame.1));
            scalars.extend([
                Some(if present_face.is_some() { 1.0 } else { 0.0 }),
                Some(round(present_face.map_or(0.0, |face| face.score))),
                Some(round(roll)),
            ]);
            if outlines {
                outline.clear();
                let held = outline_or_collapsed(emitted, present, center);
                outline.extend(held.iter().flatten().map(|&v| Some(coordinate(v))));
                out.sample(OUTLINE_OUTPUTS[slot], samples[index].time, &outline);
            }
        }
        let time = samples[index].time;
        out.sample("faces", time, &points);
        out.sample("presence", time, &scalars);
    }
}

fn outline_or_collapsed(
    emitted: &[EmittedTrack],
    present: Option<SlotEntry>,
    center: [f32; 2],
) -> Outline {
    present
        .and_then(|e| emitted[e.track].outlines.as_ref().and_then(|v| v[e.point]))
        .unwrap_or([center; OUTLINE_POINTS])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_to_four_decimals() {
        assert!((round(0.123_46) - 0.1235).abs() < 1e-7);
        assert!((round(-0.123_44) + 0.1234).abs() < 1e-7);
        assert_eq!(coordinate(40.0), MAX_DATA_COORDINATE);
    }

    #[test]
    fn a_level_eye_line_has_no_roll_and_a_lower_left_eye_turns_clockwise() {
        let mut face = Detection {
            center: [0.5, 0.5],
            size: [0.1, 0.1],
            landmarks: [
                [0.4, 0.5],
                [0.6, 0.5],
                [0.5, 0.55],
                [0.45, 0.6],
                [0.55, 0.6],
            ],
            score: 0.9,
        };
        assert!(clockwise_roll_degrees(&face, 100.0, 100.0).abs() < 1e-4);
        face.landmarks[1] = [0.6, 0.7];
        assert!((clockwise_roll_degrees(&face, 100.0, 100.0) - 45.0).abs() < 1e-3);
        assert!((clockwise_roll_degrees(&face, 200.0, 100.0) - 26.565).abs() < 1e-2);
    }

    #[test]
    fn the_emitted_grid_stays_within_the_data_limit() {
        let per_sample = SLOTS * POINTS_PER_SLOT * 2;
        for samples in [
            1,
            1000,
            MAX_DATA_VALUES / per_sample,
            MAX_DATA_VALUES / per_sample + 1,
            200_000,
        ] {
            assert!(
                samples.div_ceil(samples_per_emitted(samples)) * per_sample <= MAX_DATA_VALUES,
                "{samples}"
            );
        }
        assert_eq!(samples_per_emitted(1000), 1);
    }

    #[test]
    fn slot_index_tables_hold_only_emitted_track_points() {
        let face = Detection {
            center: [0.5, 0.5],
            size: [0.1, 0.1],
            landmarks: [[0.5, 0.5]; LANDMARKS],
            score: 0.9,
        };
        let emitted = vec![EmittedTrack {
            slot: 0,
            track: Track {
                points: vec![
                    crate::track::TrackPoint {
                        sample: 0,
                        face: 0,
                        detection: face,
                    },
                    crate::track::TrackPoint {
                        sample: 999,
                        face: 0,
                        detection: face,
                    },
                ],
            },
            outlines: None,
        }];
        let entries = entries_by_slot(&emitted);
        let held_bytes: usize = entries
            .iter()
            .map(|slot| slot.len() * size_of::<SlotEntry>())
            .sum();
        assert_eq!(entries[0].len(), 2);
        assert!(entries[1..].iter().all(Vec::is_empty));
        assert!(held_bytes < size_of::<Outline>());
    }

    #[test]
    fn a_face_without_an_outline_collapses_it_to_the_centre() {
        let face = Detection {
            center: [0.4, 0.6],
            size: [0.1, 0.1],
            landmarks: [[0.4, 0.6]; LANDMARKS],
            score: 0.9,
        };
        let point = |sample| crate::track::TrackPoint {
            sample,
            face: 0,
            detection: face,
        };
        let traced = [[0.25, 0.75]; OUTLINE_POINTS];
        let emitted = vec![EmittedTrack {
            slot: 0,
            track: Track {
                points: vec![point(0), point(1)],
            },
            outlines: Some(vec![Some(traced), None]),
        }];
        let entry = |point| SlotEntry {
            sample: point,
            track: 0,
            point,
        };
        let center = [0.4, 0.6];
        assert_eq!(
            outline_or_collapsed(&emitted, Some(entry(0)), center),
            traced
        );
        assert_eq!(
            outline_or_collapsed(&emitted, Some(entry(1)), center),
            [center; OUTLINE_POINTS]
        );
        assert_eq!(
            outline_or_collapsed(&emitted, None, center),
            [center; OUTLINE_POINTS]
        );
    }
}
