//! The slots' values on the shared time grid, rounded, as the two outputs' samples.

use alpha2_plugin_sdk::{Emitter, MAX_DATA_COORDINATE, MAX_DATA_VALUES};

use crate::detect::{Detection, LANDMARKS};
use crate::mesh::OUTLINE_POINTS;
use crate::track::{SLOTS, Sample, Track};

pub const POINTS_PER_SLOT: usize = 2 + LANDMARKS;
pub const SCALARS_PER_SLOT: usize = 3;
const FOUR_DECIMALS: f64 = 1e4;
const NEVER_HELD_PLACE: [f32; 2] = [0.5, 0.5];
pub const OUTLINE_OUTPUTS: [&str; SLOTS] = [
    "oval0", "oval1", "oval2", "oval3", "oval4", "oval5", "oval6", "oval7",
];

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

fn detections_by_slot(
    samples: usize,
    tracks: &[Track],
    slots: &[Option<usize>],
) -> Vec<Vec<Option<Detection>>> {
    let mut table = vec![vec![None; samples]; SLOTS];
    for (track, slot) in tracks.iter().zip(slots) {
        if let Some(slot) = slot {
            for &(index, face) in &track.points {
                table[*slot][index] = Some(face);
            }
        }
    }
    table
}

fn nearest_in_time(column: &[Option<Detection>], samples: &[Sample]) -> Vec<Option<Detection>> {
    let mut before: Vec<Option<usize>> = Vec::with_capacity(column.len());
    let mut last = None;
    for (index, face) in column.iter().enumerate() {
        if face.is_some() {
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
                    let time = samples[index].time;
                    if time - samples[b].time <= samples[a].time - time {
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

fn samples_per_emitted(samples: usize) -> usize {
    let most = MAX_DATA_VALUES / (SLOTS * POINTS_PER_SLOT * 2);
    samples.div_ceil(most).max(1)
}

pub fn emit(
    out: &mut Emitter,
    samples: &[Sample],
    tracks: &[Track],
    slots: &[Option<usize>],
    frame: (f32, f32),
    outlines: bool,
) {
    let table = detections_by_slot(samples.len(), tracks, slots);
    let places: Vec<Vec<Option<Detection>>> = table
        .iter()
        .map(|column| nearest_in_time(column, samples))
        .collect();
    let mut points = Vec::with_capacity(SLOTS * POINTS_PER_SLOT * 2);
    let mut scalars = Vec::with_capacity(SLOTS * SCALARS_PER_SLOT);
    let mut outline = Vec::with_capacity(OUTLINE_POINTS * 2);
    for index in (0..samples.len()).step_by(samples_per_emitted(samples.len())) {
        points.clear();
        scalars.clear();
        for slot in 0..SLOTS {
            let present = table[slot][index];
            let place = present.or(places[slot][index]);
            let center = place.map_or(NEVER_HELD_PLACE, |face| face.center);
            let size = present.map_or([0.0, 0.0], |face| face.size);
            points.extend(center.iter().chain(&size).map(|&v| Some(coordinate(v))));
            for landmark in 0..LANDMARKS {
                let at = place.map_or(NEVER_HELD_PLACE, |face| face.landmarks[landmark]);
                points.extend(at.iter().map(|&v| Some(coordinate(v))));
            }
            let roll = place.map_or(0.0, |face| clockwise_roll_degrees(&face, frame.0, frame.1));
            scalars.extend([
                Some(if present.is_some() { 1.0 } else { 0.0 }),
                Some(round(present.map_or(0.0, |face| face.score))),
                Some(round(roll)),
            ]);
            if outlines {
                outline.clear();
                let collapsed = [center; OUTLINE_POINTS];
                let held = present.and_then(|face| face.outline).unwrap_or(collapsed);
                outline.extend(held.iter().flatten().map(|&v| Some(coordinate(v))));
                out.sample(OUTLINE_OUTPUTS[slot], samples[index].time, &outline);
            }
        }
        let time = samples[index].time;
        out.sample("faces", time, &points);
        out.sample("presence", time, &scalars);
    }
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
            outline: None,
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
}
