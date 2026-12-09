//! Detections linked into tracks, tracks laid into slots, and each track smoothed without lag.

use alpha2_plugin_sdk::TICKS_PER_SECOND;

use crate::detect::{Detection, LANDMARKS};
use crate::mesh::OUTLINE_POINTS;

pub const MAX_GAP_TICKS: i64 = TICKS_PER_SECOND;
pub const SLOTS: usize = 8;
const OUTLINE_AT: usize = 2 * (2 + LANDMARKS);
const VALUES_PER_DETECTION: usize = OUTLINE_AT + 2 * OUTLINE_POINTS;
const MIN_CUTOFF_HZ_UNSMOOTHED: f32 = 4.0;
const MIN_CUTOFF_HZ_FULLY_SMOOTHED: f32 = 0.2;
const CUTOFF_HZ_PER_FACE_HEIGHT_PER_SECOND: f32 = 1.0;
const SPEED_ESTIMATE_CUTOFF_HZ: f32 = 1.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub time: i64,
    pub faces: Vec<Detection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub points: Vec<(usize, Detection)>,
}

impl Track {
    fn last(&self) -> &(usize, Detection) {
        &self.points[self.points.len() - 1]
    }

    fn mean_score(&self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "a few thousand detections")]
        let count = self.points.len() as f32;
        self.points.iter().map(|(_, face)| face.score).sum::<f32>() / count
    }
}

fn distance_in_frame_heights(a: &Detection, b: &Detection, aspect: f32) -> f32 {
    libm::hypotf(
        (a.center[0] - b.center[0]) * aspect,
        a.center[1] - b.center[1],
    )
}

#[must_use]
pub fn link(samples: &[Sample], aspect: f32) -> Vec<Track> {
    let mut tracks: Vec<Track> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        active.retain(|&track| sample.time - samples[tracks[track].last().0].time <= MAX_GAP_TICKS);
        let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
        for (slot, &track) in active.iter().enumerate() {
            for (face_index, face) in sample.faces.iter().enumerate() {
                let overlap = tracks[track].last().1.iou(face);
                if overlap > 0.0 {
                    pairs.push((overlap, slot, face_index));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut track_taken = vec![false; active.len()];
        let mut face_taken = vec![false; sample.faces.len()];
        for &(_, slot, face_index) in &pairs {
            if !track_taken[slot] && !face_taken[face_index] {
                track_taken[slot] = true;
                face_taken[face_index] = true;
                tracks[active[slot]]
                    .points
                    .push((index, sample.faces[face_index]));
            }
        }
        let mut near: Vec<(f32, usize, usize)> = Vec::new();
        for (slot, &track) in active.iter().enumerate() {
            let last = &tracks[track].last().1;
            for (face_index, face) in sample.faces.iter().enumerate() {
                let apart = distance_in_frame_heights(last, face, aspect);
                if apart < last.size[1].max(face.size[1]) {
                    near.push((apart, slot, face_index));
                }
            }
        }
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for &(_, slot, face_index) in &near {
            if !track_taken[slot] && !face_taken[face_index] {
                track_taken[slot] = true;
                face_taken[face_index] = true;
                tracks[active[slot]]
                    .points
                    .push((index, sample.faces[face_index]));
            }
        }
        for (face_index, face) in sample.faces.iter().enumerate() {
            if !face_taken[face_index] {
                active.push(tracks.len());
                tracks.push(Track {
                    points: vec![(index, *face)],
                });
            }
        }
    }
    if samples.len() > 1 {
        tracks.retain(|track| track.points.len() > 1);
    }
    tracks
}

#[must_use]
pub fn slots(tracks: &[Track], max_faces: usize) -> Vec<Option<usize>> {
    let span = |track: &Track| (track.points[0].0, track.last().0);
    let mut by_score: Vec<usize> = (0..tracks.len()).collect();
    by_score.sort_by(|&a, &b| {
        tracks[b]
            .mean_score()
            .total_cmp(&tracks[a].mean_score())
            .then(span(&tracks[a]).0.cmp(&span(&tracks[b]).0))
            .then(a.cmp(&b))
    });
    let limit = max_faces.min(SLOTS);
    let mut kept: Vec<usize> = Vec::new();
    for candidate in by_score {
        let (first, last) = span(&tracks[candidate]);
        let starts = std::iter::once(first).chain(
            kept.iter()
                .map(|&track| span(&tracks[track]).0)
                .filter(|start| (first..=last).contains(start)),
        );
        let crowded = starts
            .map(|at| {
                kept.iter()
                    .filter(|&&track| {
                        let (from, to) = span(&tracks[track]);
                        from <= at && at <= to
                    })
                    .count()
            })
            .max()
            .unwrap_or(0);
        if crowded < limit {
            kept.push(candidate);
        }
    }
    kept.sort_by_key(|&track| (span(&tracks[track]).0, track));
    let mut free_after: [Option<usize>; SLOTS] = [None; SLOTS];
    let mut assigned = vec![None; tracks.len()];
    for track in kept {
        let (first, last) = span(&tracks[track]);
        let slot = (0..limit).find(|&slot| free_after[slot].is_none_or(|end| end < first));
        if let Some(slot) = slot {
            free_after[slot] = Some(last);
            assigned[track] = Some(slot);
        }
    }
    assigned
}

fn values(face: &Detection) -> [f32; VALUES_PER_DETECTION] {
    let mut out = [0.0; VALUES_PER_DETECTION];
    out[..2].copy_from_slice(&face.center);
    out[2..4].copy_from_slice(&face.size);
    for (index, landmark) in face.landmarks.iter().enumerate() {
        out[4 + 2 * index..6 + 2 * index].copy_from_slice(landmark);
    }
    for (index, point) in face.outline.iter().flatten().enumerate() {
        out[OUTLINE_AT + 2 * index..OUTLINE_AT + 2 + 2 * index].copy_from_slice(point);
    }
    out
}

fn with_values(face: &Detection, values: &[f32; VALUES_PER_DETECTION]) -> Detection {
    let mut landmarks = [[0.0; 2]; LANDMARKS];
    for (index, landmark) in landmarks.iter_mut().enumerate() {
        *landmark = [values[4 + 2 * index], values[5 + 2 * index]];
    }
    Detection {
        center: [values[0], values[1]],
        size: [values[2], values[3]],
        landmarks,
        score: face.score,
        outline: face.outline.map(|_| {
            std::array::from_fn(|index| {
                [
                    values[OUTLINE_AT + 2 * index],
                    values[OUTLINE_AT + 1 + 2 * index],
                ]
            })
        }),
    }
}

fn alpha(cutoff_hz: f32, seconds: f32) -> f32 {
    let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff_hz);
    1.0 / (1.0 + tau / seconds)
}

/// The one-euro filter of Casiez, Roussel and Vogel (CHI 2012).
fn one_euro(points: &mut [(i64, [f32; VALUES_PER_DETECTION])], min_cutoff_hz: f32, aspect: f32) {
    let mut speed = 0.0;
    for index in 1..points.len() {
        let (before, rest) = points.split_at_mut(index);
        let (time_before, previous) = &before[index - 1];
        let (time, current) = &mut rest[0];
        #[expect(clippy::cast_precision_loss, reason = "tick gaps far inside an f32")]
        let seconds = (*time - *time_before).unsigned_abs() as f32 / TICKS_PER_SECOND as f32;
        if seconds <= 0.0 {
            continue;
        }
        let height = previous[3].max(f32::EPSILON);
        let moved = libm::hypotf(
            (current[0] - previous[0]) * aspect,
            current[1] - previous[1],
        );
        speed += alpha(SPEED_ESTIMATE_CUTOFF_HZ, seconds) * (moved / height / seconds - speed);
        let weight = alpha(
            min_cutoff_hz + CUTOFF_HZ_PER_FACE_HEIGHT_PER_SECOND * speed,
            seconds,
        );
        for (value, &old) in current.iter_mut().zip(previous.iter()) {
            *value = old + weight * (*value - old);
        }
    }
}

#[must_use]
pub fn smooth(track: &Track, samples: &[Sample], smoothing: f32, aspect: f32) -> Track {
    if smoothing <= 0.0 || track.points.len() < 3 {
        return track.clone();
    }
    let min_cutoff_hz = MIN_CUTOFF_HZ_UNSMOOTHED
        * libm::powf(
            MIN_CUTOFF_HZ_FULLY_SMOOTHED / MIN_CUTOFF_HZ_UNSMOOTHED,
            smoothing,
        );
    let mut points: Vec<(i64, [f32; VALUES_PER_DETECTION])> = track
        .points
        .iter()
        .map(|(index, face)| (samples[*index].time, values(face)))
        .collect();
    one_euro(&mut points, min_cutoff_hz, aspect);
    points.reverse();
    one_euro(&mut points, min_cutoff_hz, aspect);
    points.reverse();
    Track {
        points: track
            .points
            .iter()
            .zip(&points)
            .map(|((index, face), (_, smoothed))| (*index, with_values(face, smoothed)))
            .collect(),
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "small test indices; values compared are copied, not computed"
)]
mod tests {
    use super::*;

    fn face(x: f32, y: f32, score: f32) -> Detection {
        Detection {
            center: [x, y],
            size: [0.1, 0.1],
            landmarks: [[x, y]; LANDMARKS],
            score,
            outline: None,
        }
    }

    fn at(time_index: i64, faces: Vec<Detection>) -> Sample {
        Sample {
            time: time_index * TICKS_PER_SECOND / 10,
            faces,
        }
    }

    #[test]
    fn a_face_moving_a_little_each_sample_is_one_track() {
        let samples: Vec<Sample> = (0..10)
            .map(|step| at(step, vec![face(0.2 + 0.01 * step as f32, 0.5, 0.9)]))
            .collect();
        let tracks = link(&samples, 16.0 / 9.0);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].points.len(), 10);
    }

    #[test]
    fn a_gap_longer_than_a_second_ends_the_track_and_a_shorter_one_does_not() {
        let mut samples: Vec<Sample> = (0..5)
            .map(|step| at(step, vec![face(0.5, 0.5, 0.9)]))
            .collect();
        samples.extend((5..14).map(|step| at(step, Vec::new())));
        samples.extend((14..20).map(|step| at(step, vec![face(0.5, 0.5, 0.9)])));
        samples.extend((20..31).map(|step| at(step, Vec::new())));
        samples.extend((31..35).map(|step| at(step, vec![face(0.5, 0.5, 0.9)])));
        let tracks = link(&samples, 1.0);
        let lengths: Vec<usize> = tracks.iter().map(|track| track.points.len()).collect();
        assert_eq!(lengths, vec![11, 4]);
    }

    #[test]
    fn a_single_detection_is_dropped_unless_it_is_the_only_sample() {
        let samples = vec![at(0, vec![face(0.5, 0.5, 0.9)]), at(1, Vec::new())];
        assert_eq!(link(&samples, 1.0), Vec::new());
        assert_eq!(link(&samples[..1], 1.0).len(), 1);
    }

    #[test]
    fn two_faces_crossing_keep_their_tracks() {
        let samples: Vec<Sample> = (0..20)
            .map(|step| {
                let x = 0.1 + 0.04 * step as f32;
                at(
                    step,
                    vec![face(x, 0.45, 0.9), face(0.9 - (x - 0.1), 0.53, 0.8)],
                )
            })
            .collect();
        let tracks = link(&samples, 16.0 / 9.0);
        assert_eq!(tracks.len(), 2);
        for track in &tracks {
            assert_eq!(track.points.len(), 20);
            let y = track.points[0].1.center[1];
            assert!(track.points.iter().all(|(_, face)| face.center[1] == y));
        }
    }

    #[test]
    fn nine_faces_at_once_leave_out_the_least_certain() {
        let tracks: Vec<Track> = (0..9)
            .map(|index| Track {
                points: (0..5)
                    .map(|step| {
                        (
                            step,
                            face(0.1 * index as f32, 0.5, 0.95 - 0.01 * index as f32),
                        )
                    })
                    .collect(),
            })
            .collect();
        let assigned = slots(&tracks, 8);
        assert_eq!(assigned[..8], (0..8).map(Some).collect::<Vec<_>>()[..]);
        assert_eq!(assigned[8], None);
    }

    #[test]
    fn slots_are_reused_after_a_track_ends_and_crowds_drop_the_weakest() {
        let track = |from: usize, to: usize, score: f32| Track {
            points: (from..=to)
                .map(|index| (index, face(0.5, 0.5, score)))
                .collect(),
        };
        let tracks = vec![
            track(0, 4, 0.9),
            track(2, 9, 0.8),
            track(5, 9, 0.7),
            track(3, 6, 0.65),
        ];
        assert_eq!(slots(&tracks, 2), vec![Some(0), Some(1), Some(0), None]);
        assert_eq!(slots(&tracks, 8), vec![Some(0), Some(1), Some(0), Some(2)]);
    }

    #[test]
    fn smoothing_removes_jitter_without_moving_a_steady_face() {
        let jitter = [
            0.0, 0.004, -0.004, 0.003, -0.003, 0.004, -0.004, 0.0, 0.002, -0.002,
        ];
        let samples: Vec<Sample> = jitter
            .iter()
            .enumerate()
            .map(|(step, &offset)| at(step as i64, vec![face(0.5 + offset, 0.5, 0.9)]))
            .collect();
        let tracks = link(&samples, 1.0);
        let smoothed = smooth(&tracks[0], &samples, 1.0, 1.0);
        let spread = |track: &Track| {
            let xs: Vec<f32> = track
                .points
                .iter()
                .map(|(_, face)| face.center[0])
                .collect();
            xs.iter().fold(f32::MIN, |a, &b| a.max(b)) - xs.iter().fold(f32::MAX, |a, &b| a.min(b))
        };
        assert!(
            spread(&smoothed) < 0.25 * spread(&tracks[0]),
            "{}",
            spread(&smoothed)
        );
        let steady: Vec<Sample> = (0..10)
            .map(|step| at(step, vec![face(0.3, 0.6, 0.9)]))
            .collect();
        let still = smooth(&link(&steady, 1.0)[0], &steady, 1.0, 1.0);
        assert!(
            still
                .points
                .iter()
                .all(|(_, face)| face.center == [0.3, 0.6])
        );
    }

    #[test]
    fn an_outline_is_smoothed_with_its_face_and_changes_nothing_else() {
        let jitter = [0.0, 0.006, -0.005, 0.004, -0.006, 0.005, 0.0, -0.003];
        let offset = |index: usize| {
            [
                0.01 * (index % 7) as f32 - 0.03,
                0.005 * (index % 5) as f32 - 0.01,
            ]
        };
        let traced = |shift: f32| {
            let mut traced = face(0.5 + shift, 0.4 - shift, 0.9);
            traced.outline = Some(std::array::from_fn(|index| {
                let [x, y] = offset(index);
                [traced.center[0] + x, traced.center[1] + y]
            }));
            traced
        };
        let samples: Vec<Sample> = jitter
            .iter()
            .enumerate()
            .map(|(step, &shift)| at(step as i64, vec![traced(shift)]))
            .collect();
        let track = &link(&samples, 1.0)[0];
        let smoothed = smooth(track, &samples, 0.7, 1.0);
        let untraced = Track {
            points: track
                .points
                .iter()
                .map(|&(index, face)| {
                    let outline = None;
                    (index, Detection { outline, ..face })
                })
                .collect(),
        };
        let smoothed_untraced = smooth(&untraced, &samples, 0.7, 1.0);
        for ((_, with), (_, without)) in smoothed.points.iter().zip(&smoothed_untraced.points) {
            assert_eq!(
                Detection {
                    outline: None,
                    ..*with
                },
                *without
            );
            let outline = with.outline.expect("an outline");
            for (index, point) in outline.iter().enumerate() {
                let [x, y] = offset(index);
                assert!((point[0] - with.center[0] - x).abs() < 1e-5, "{point:?}");
                assert!((point[1] - with.center[1] - y).abs() < 1e-5, "{point:?}");
            }
        }
        assert_ne!(smoothed.points[1].1.center, track.points[1].1.center);
    }
}
