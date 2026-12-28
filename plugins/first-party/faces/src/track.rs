//! Detections linked into tracks, tracks laid into slots, and each track smoothed without lag.

use alpha2_plugin_sdk::TICKS_PER_SECOND;

use crate::detect::{Detection, LANDMARKS};
use crate::mesh::Outline;

pub const MAX_GAP_TICKS: i64 = TICKS_PER_SECOND;
pub const SLOTS: usize = 8;
pub const MAX_DETECTIONS_PER_FRAME: usize = SLOTS * 2;
const BASE_VALUES: usize = 2 * (2 + LANDMARKS);
const MIN_CUTOFF_HZ_UNSMOOTHED: f32 = 4.0;
const MIN_CUTOFF_HZ_FULLY_SMOOTHED: f32 = 0.2;
const CUTOFF_HZ_PER_FACE_HEIGHT_PER_SECOND: f32 = 1.0;
const SPEED_ESTIMATE_CUTOFF_HZ: f32 = 1.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub time: i64,
    pub faces: Vec<Detection>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackPoint {
    pub sample: usize,
    pub face: usize,
    pub detection: Detection,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub points: Vec<TrackPoint>,
}

/// A track's place at one sample: a detection of it, or a point between two of them with score 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldPoint {
    pub sample: usize,
    pub detection: Detection,
}

impl Track {
    fn last(&self) -> &TrackPoint {
        &self.points[self.points.len() - 1]
    }

    fn mean_score(&self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "a few thousand detections")]
        let count = self.points.len() as f32;
        self.points
            .iter()
            .map(|point| point.detection.score)
            .sum::<f32>()
            / count
    }
}

fn distance_in_frame_heights(a: &Detection, b: &Detection, aspect: f32) -> f32 {
    libm::hypotf(
        (a.center[0] - b.center[0]) * aspect,
        a.center[1] - b.center[1],
    )
}

fn median_step(samples: &[Sample]) -> i64 {
    let mut steps: Vec<i64> = samples
        .windows(2)
        .map(|pair| pair[1].time - pair[0].time)
        .collect();
    steps.sort_unstable();
    steps.get(steps.len() / 2).copied().unwrap_or(0)
}

fn longest_gap(samples: &[Sample]) -> i64 {
    MAX_GAP_TICKS + median_step(samples) / 2
}

#[must_use]
pub fn link(samples: &[Sample], aspect: f32) -> Vec<Track> {
    let mut tracks: Vec<Track> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let longest = longest_gap(samples);
    for (index, sample) in samples.iter().enumerate() {
        active.retain(|&track| {
            let last = tracks[track].last().sample;
            last + 1 == index || sample.time - samples[last].time <= longest
        });
        let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
        for (slot, &track) in active.iter().enumerate() {
            for (face_index, face) in sample.faces.iter().enumerate() {
                let overlap = tracks[track].last().detection.iou(face);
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
                tracks[active[slot]].points.push(TrackPoint {
                    sample: index,
                    face: face_index,
                    detection: sample.faces[face_index],
                });
            }
        }
        let mut near: Vec<(f32, usize, usize)> = Vec::new();
        for (slot, &track) in active.iter().enumerate() {
            let last = &tracks[track].last().detection;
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
                tracks[active[slot]].points.push(TrackPoint {
                    sample: index,
                    face: face_index,
                    detection: sample.faces[face_index],
                });
            }
        }
        for (face_index, face) in sample.faces.iter().enumerate() {
            if !face_taken[face_index] {
                active.push(tracks.len());
                tracks.push(Track {
                    points: vec![TrackPoint {
                        sample: index,
                        face: face_index,
                        detection: *face,
                    }],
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
    let span = |track: &Track| (track.points[0].sample, track.last().sample);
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

fn values(face: &Detection) -> [f32; BASE_VALUES] {
    let mut out = [0.0; BASE_VALUES];
    out[..2].copy_from_slice(&face.center);
    out[2..4].copy_from_slice(&face.size);
    for (index, landmark) in face.landmarks.iter().enumerate() {
        out[4 + 2 * index..6 + 2 * index].copy_from_slice(landmark);
    }
    out
}

fn with_values(face: &Detection, values: &[f32; BASE_VALUES]) -> Detection {
    let mut landmarks = [[0.0; 2]; LANDMARKS];
    for (index, landmark) in landmarks.iter_mut().enumerate() {
        *landmark = [values[4 + 2 * index], values[5 + 2 * index]];
    }
    Detection {
        center: [values[0], values[1]],
        size: [values[2], values[3]],
        landmarks,
        score: face.score,
    }
}

fn alpha(cutoff_hz: f32, seconds: f32) -> f32 {
    let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff_hz);
    1.0 / (1.0 + tau / seconds)
}

/// The one-euro filter of Casiez, Roussel and Vogel (CHI 2012).
fn one_euro(
    points: &mut [(i64, [f32; BASE_VALUES])],
    mut outlines: Option<&mut [Option<Outline>]>,
    min_cutoff_hz: f32,
    aspect: f32,
) {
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
        if let Some(track_outlines) = outlines.as_deref_mut() {
            let (prev_outlines, next_outlines) = track_outlines.split_at_mut(index);
            if let (Some(prev), Some(curr)) = (&prev_outlines[index - 1], &mut next_outlines[0]) {
                for (point, old) in curr.iter_mut().zip(prev.iter()) {
                    point[0] = old[0] + weight * (point[0] - old[0]);
                    point[1] = old[1] + weight * (point[1] - old[1]);
                }
            }
        }
    }
}

#[must_use]
pub fn smooth(
    track: &Track,
    samples: &[Sample],
    outlines: Option<&[Vec<Option<Outline>>]>,
    smoothing: f32,
    aspect: f32,
) -> (Track, Option<Vec<Option<Outline>>>) {
    let mut track_outlines: Option<Vec<Option<Outline>>> = outlines.map(|by_sample| {
        track
            .points
            .iter()
            .map(|point| by_sample[point.sample][point.face])
            .collect()
    });
    if smoothing <= 0.0 || track.points.len() < 3 {
        return (track.clone(), track_outlines);
    }
    let min_cutoff_hz = MIN_CUTOFF_HZ_UNSMOOTHED
        * libm::powf(
            MIN_CUTOFF_HZ_FULLY_SMOOTHED / MIN_CUTOFF_HZ_UNSMOOTHED,
            smoothing,
        );
    let mut points: Vec<(i64, [f32; BASE_VALUES])> = track
        .points
        .iter()
        .map(|point| (samples[point.sample].time, values(&point.detection)))
        .collect();
    one_euro(
        &mut points,
        track_outlines.as_deref_mut(),
        min_cutoff_hz,
        aspect,
    );
    points.reverse();
    if let Some(list) = track_outlines.as_mut() {
        list.reverse();
    }
    one_euro(
        &mut points,
        track_outlines.as_deref_mut(),
        min_cutoff_hz,
        aspect,
    );
    points.reverse();
    if let Some(list) = track_outlines.as_mut() {
        list.reverse();
    }
    let smoothed = Track {
        points: track
            .points
            .iter()
            .zip(&points)
            .map(|(point, (_, smoothed))| TrackPoint {
                sample: point.sample,
                face: point.face,
                detection: with_values(&point.detection, smoothed),
            })
            .collect(),
    };
    (smoothed, track_outlines)
}

fn between(from: f32, to: f32, share: f32) -> f32 {
    from + share * (to - from)
}

fn share_of_time(samples: &[Sample], from: usize, at: usize, to: usize) -> f32 {
    let ticks = |a: usize, b: usize| {
        #[expect(clippy::cast_precision_loss, reason = "tick gaps far inside an f32")]
        let ticks = (samples[b].time - samples[a].time) as f32;
        ticks
    };
    ticks(from, at) / ticks(from, to)
}

fn held_between(
    samples: &[Sample],
    from: &TrackPoint,
    sample: usize,
    to: &TrackPoint,
) -> HeldPoint {
    let share = share_of_time(samples, from.sample, sample, to.sample);
    let (start, end) = (values(&from.detection), values(&to.detection));
    let held = std::array::from_fn(|index| between(start[index], end[index], share));
    HeldPoint {
        sample,
        detection: Detection {
            score: 0.0,
            ..with_values(&from.detection, &held)
        },
    }
}

fn outline_between(from: &Outline, to: &Outline, share: f32) -> Outline {
    std::array::from_fn(|index| {
        let ([x0, y0], [x1, y1]) = (from[index], to[index]);
        [between(x0, x1, share), between(y0, y1, share)]
    })
}

/// The track at every sample from its first detection to its last. Without an outline of its own, a
/// point takes one from its nearest neighbours that have one, when they are close enough in time
/// for one track.
#[must_use]
pub fn filled(
    track: &Track,
    outlines: Option<&[Option<Outline>]>,
    samples: &[Sample],
) -> (Vec<HeldPoint>, Option<Vec<Option<Outline>>>) {
    let mut points: Vec<HeldPoint> = Vec::new();
    for (index, point) in track.points.iter().enumerate() {
        if let Some(before) = index.checked_sub(1).map(|before| &track.points[before]) {
            points.extend(
                (before.sample + 1..point.sample)
                    .map(|sample| held_between(samples, before, sample, point)),
            );
        }
        points.push(HeldPoint {
            sample: point.sample,
            detection: point.detection,
        });
    }
    let held_outlines = outlines.map(|outlines| {
        let traced: Vec<(usize, Outline)> = track
            .points
            .iter()
            .zip(outlines)
            .filter_map(|(point, outline)| Some((point.sample, (*outline)?)))
            .collect();
        let longest = longest_gap(samples);
        points
            .iter()
            .map(|point| {
                let next = traced.partition_point(|(sample, _)| *sample < point.sample);
                let (after, to) = traced.get(next)?;
                if *after == point.sample {
                    return Some(*to);
                }
                let (before, from) = &traced[next.checked_sub(1)?];
                (samples[*after].time - samples[*before].time <= longest).then(|| {
                    let share = share_of_time(samples, *before, point.sample, *after);
                    outline_between(from, to, share)
                })
            })
            .collect()
    });
    (points, held_outlines)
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
        }
    }

    fn timed(time: i64, faces: Vec<Detection>) -> Sample {
        Sample { time, faces }
    }

    fn at(time_index: i64, faces: Vec<Detection>) -> Sample {
        timed(time_index * TICKS_PER_SECOND / 10, faces)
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
    fn one_sample_a_second_of_fractional_rate_footage_is_one_track() {
        let samples: Vec<Sample> = [0, 116_116, 236_236, 356_356, 476_476, 596_596]
            .map(|time| timed(time, vec![face(0.5, 0.5, 0.9)]))
            .to_vec();
        let tracks = link(&samples, 1.0);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].points.len(), 6);
    }

    #[test]
    fn samples_two_seconds_apart_are_one_track() {
        let samples: Vec<Sample> = (0..3)
            .map(|step| timed(step * 2 * TICKS_PER_SECOND, vec![face(0.5, 0.5, 0.9)]))
            .collect();
        let tracks = link(&samples, 1.0);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].points.len(), 3);
    }

    #[test]
    fn one_miss_at_two_samples_a_second_is_bridged_at_any_frame_rate() {
        for step_ticks in [60_000, 60_060] {
            let samples: Vec<Sample> = (0..6)
                .map(|step| {
                    let seen = (step != 3).then_some(face(0.5, 0.5, 0.9));
                    timed(step * step_ticks, seen.into_iter().collect())
                })
                .collect();
            let tracks = link(&samples, 1.0);
            assert_eq!(tracks.len(), 1, "{step_ticks}");
            assert_eq!(tracks[0].points.len(), 5, "{step_ticks}");
        }
    }

    #[test]
    fn two_misses_at_one_sample_a_second_end_the_track() {
        let samples: Vec<Sample> = (0..8)
            .map(|step| {
                let seen = !(3..5).contains(&step);
                let seen = seen.then_some(face(0.5, 0.5, 0.9));
                timed(step * TICKS_PER_SECOND, seen.into_iter().collect())
            })
            .collect();
        let lengths: Vec<usize> = link(&samples, 1.0)
            .iter()
            .map(|track| track.points.len())
            .collect();
        assert_eq!(lengths, [3, 3]);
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
            let y = track.points[0].detection.center[1];
            assert!(
                track
                    .points
                    .iter()
                    .all(|point| point.detection.center[1] == y)
            );
        }
    }

    #[test]
    fn alternating_scores_with_max_faces_one_keeps_one_unbroken_track() {
        let scores = [
            (0.93_f32, 0.92_f32),
            (0.91, 0.93),
            (0.94, 0.90),
            (0.91, 0.93),
            (0.95, 0.91),
            (0.90, 0.92),
            (0.94, 0.91),
            (0.91, 0.93),
            (0.94, 0.90),
            (0.92, 0.93),
        ];
        let samples: Vec<Sample> = scores
            .iter()
            .enumerate()
            .map(|(step, &(score_a, score_b))| {
                let mut faces = vec![face(0.2, 0.5, score_a), face(0.8, 0.5, score_b)];
                faces.sort_by(|a, b| b.score.total_cmp(&a.score));
                faces.truncate(MAX_DETECTIONS_PER_FRAME);
                at(step as i64, faces)
            })
            .collect();
        let tracks = link(&samples, 16.0 / 9.0);
        assert_eq!(tracks.len(), 2);
        let assigned = slots(&tracks, 1);
        let kept: Vec<&Track> = tracks
            .iter()
            .zip(&assigned)
            .filter_map(|(track, slot)| slot.map(|_| track))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].points.len(), scores.len());
        let indices: Vec<usize> = kept[0].points.iter().map(|point| point.sample).collect();
        assert_eq!(indices, (0..scores.len()).collect::<Vec<_>>());
        assert!(
            kept[0]
                .points
                .iter()
                .all(|point| point.detection.center[0] == 0.2)
        );
    }

    #[test]
    fn nine_faces_at_once_leave_out_the_least_certain() {
        let tracks: Vec<Track> = (0..9)
            .map(|index| Track {
                points: (0..5)
                    .map(|step| TrackPoint {
                        sample: step,
                        face: index,
                        detection: face(0.1 * index as f32, 0.5, 0.95 - 0.01 * index as f32),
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
                .map(|index| TrackPoint {
                    sample: index,
                    face: 0,
                    detection: face(0.5, 0.5, score),
                })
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
        let (smoothed, outlines) = smooth(&tracks[0], &samples, None, 1.0, 1.0);
        assert!(outlines.is_none());
        let spread = |track: &Track| {
            let xs: Vec<f32> = track
                .points
                .iter()
                .map(|point| point.detection.center[0])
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
        let (still, _) = smooth(&link(&steady, 1.0)[0], &steady, None, 1.0, 1.0);
        assert!(
            still
                .points
                .iter()
                .all(|point| point.detection.center == [0.3, 0.6])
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
        let mut samples = Vec::with_capacity(jitter.len());
        let mut outlines_by_sample = Vec::with_capacity(jitter.len());
        for (step, &shift) in jitter.iter().enumerate() {
            let traced = face(0.5 + shift, 0.4 - shift, 0.9);
            let outline: Outline = std::array::from_fn(|index| {
                let [x, y] = offset(index);
                [traced.center[0] + x, traced.center[1] + y]
            });
            samples.push(at(step as i64, vec![traced]));
            outlines_by_sample.push(vec![Some(outline)]);
        }
        let track = &link(&samples, 1.0)[0];
        let (smoothed, smoothed_outlines) =
            smooth(track, &samples, Some(&outlines_by_sample), 0.7, 1.0);
        let (smoothed_untraced, no_outlines) = smooth(track, &samples, None, 0.7, 1.0);
        assert!(no_outlines.is_none());
        let smoothed_outlines = smoothed_outlines.expect("smoothed outlines");
        assert_eq!(smoothed.points, smoothed_untraced.points);
        for (point, outline) in smoothed.points.iter().zip(&smoothed_outlines) {
            let outline = outline.as_ref().expect("an outline");
            for (index, coord) in outline.iter().enumerate() {
                let [x, y] = offset(index);
                assert!(
                    (coord[0] - point.detection.center[0] - x).abs() < 1e-5,
                    "{coord:?}"
                );
                assert!(
                    (coord[1] - point.detection.center[1] - y).abs() < 1e-5,
                    "{coord:?}"
                );
            }
        }
        assert_ne!(
            smoothed.points[1].detection.center,
            track.points[1].detection.center
        );
    }

    #[test]
    fn a_missing_outline_is_skipped_and_the_others_still_smooth() {
        let jitter = [0.0, 0.006, -0.005, 0.004, -0.006, 0.005];
        let mut samples = Vec::with_capacity(jitter.len());
        let mut outlines_by_sample = Vec::with_capacity(jitter.len());
        for (step, &shift) in jitter.iter().enumerate() {
            let traced = face(0.5 + shift, 0.4 - shift, 0.9);
            samples.push(at(step as i64, vec![traced]));
            let outline = (step != 2).then_some([traced.center; crate::mesh::OUTLINE_POINTS]);
            outlines_by_sample.push(vec![outline]);
        }
        let track = &link(&samples, 1.0)[0];
        let (smoothed, outlines) = smooth(track, &samples, Some(&outlines_by_sample), 0.7, 1.0);
        let outlines = outlines.expect("smoothed outlines");
        assert_eq!(outlines.len(), smoothed.points.len());
        assert!(outlines[2].is_none());
        for (step, outline) in outlines.iter().enumerate().filter(|(step, _)| *step != 2) {
            let outline = outline.expect("an outline");
            assert!(
                outline.iter().flatten().all(|value| value.is_finite()),
                "{step}"
            );
        }
        let moved = |step: usize| outlines[step].expect("an outline")[0];
        assert_ne!(moved(1), [0.5 + jitter[1], 0.4 - jitter[1]]);
        assert_ne!(moved(4), [0.5 + jitter[4], 0.4 - jitter[4]]);
    }

    fn track_of(points: &[(usize, Detection)]) -> Track {
        Track {
            points: points
                .iter()
                .map(|&(sample, detection)| TrackPoint {
                    sample,
                    face: 0,
                    detection,
                })
                .collect(),
        }
    }

    #[test]
    fn a_filled_sample_lies_between_its_neighbours_by_time() {
        let samples: Vec<Sample> = [0, 12_000, 48_000, 60_000]
            .map(|time| timed(time, Vec::new()))
            .to_vec();
        let track = track_of(&[(0, face(0.2, 0.4, 0.9)), (3, face(0.6, 0.8, 0.7))]);
        let (points, outlines) = filled(&track, None, &samples);
        assert!(outlines.is_none());
        let samples_held: Vec<usize> = points.iter().map(|point| point.sample).collect();
        assert_eq!(samples_held, [0, 1, 2, 3]);
        for (point, (x, y)) in
            points
                .iter()
                .zip([(0.2, 0.4), (0.28, 0.48), (0.52, 0.72), (0.6, 0.8)])
        {
            let found = &point.detection;
            for at in std::iter::once(&found.center).chain(&found.landmarks) {
                assert!(
                    (at[0] - x).abs() < 1e-6 && (at[1] - y).abs() < 1e-6,
                    "{at:?}"
                );
            }
            assert!((found.size[1] - 0.1).abs() < 1e-6);
        }
        let scores: Vec<f32> = points.iter().map(|point| point.detection.score).collect();
        assert_eq!(scores, [0.9, 0.0, 0.0, 0.7]);
    }

    #[test]
    fn nothing_is_filled_before_the_first_or_after_the_last_detection() {
        let samples: Vec<Sample> = (0..8).map(|step| at(step, Vec::new())).collect();
        let track = track_of(&[(2, face(0.5, 0.5, 0.9)), (5, face(0.5, 0.5, 0.9))]);
        let held: Vec<usize> = filled(&track, None, &samples)
            .0
            .iter()
            .map(|point| point.sample)
            .collect();
        assert_eq!(held, [2, 3, 4, 5]);
    }

    #[test]
    fn a_missing_outline_is_taken_from_its_neighbours() {
        let samples: Vec<Sample> = (0..40).map(|step| at(step, Vec::new())).collect();
        let still = face(0.5, 0.5, 0.9);
        let track = track_of(&[0, 1, 2, 4, 30, 39].map(|sample| (sample, still)));
        let flat = |value: f32| Some([[value; 2]; crate::mesh::OUTLINE_POINTS]);
        let outlines = [flat(0.1), None, flat(0.3), flat(0.5), None, None];
        let (points, held) = filled(&track, Some(&outlines), &samples);
        let held = held.expect("outlines");
        assert_eq!(held.len(), points.len());
        for (sample, expected) in [(0, 0.1), (1, 0.2), (2, 0.3), (3, 0.4), (4, 0.5)] {
            let [x, y] = held[sample].expect("an outline")[7];
            assert!(
                (x - expected).abs() < 1e-6 && x == y,
                "{sample}: {x} against {expected}"
            );
        }
        assert!(held[5..].iter().all(Option::is_none));
        let far = [flat(0.1), None, None, None, flat(0.5), None];
        let (_, held) = filled(&track, Some(&far), &samples);
        assert!(held.expect("outlines")[1..30].iter().all(Option::is_none));
    }

    #[test]
    fn a_track_without_any_outline_has_none() {
        let samples: Vec<Sample> = (0..3).map(|step| at(step, Vec::new())).collect();
        let track = track_of(&[0, 2].map(|sample| (sample, face(0.5, 0.5, 0.9))));
        let (_, held) = filled(&track, Some(&[None, None]), &samples);
        assert_eq!(held, Some(vec![None; 3]));
    }
}
