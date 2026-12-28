//! Multi-object per-class track linking, fixed-slot assignment, and box smoothing.

use alpha2_plugin_sdk::TICKS_PER_SECOND;

use crate::smooth::smooth_boxes;
use crate::yolox::Detection;

pub const MAX_GAP_TICKS: i64 = TICKS_PER_SECOND;
pub const SLOTS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub time: i64,
    pub detections: Vec<Detection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub class_id: usize,
    pub points: Vec<(usize, Detection)>,
}

impl Track {
    #[must_use]
    pub fn last(&self) -> &(usize, Detection) {
        &self.points[self.points.len() - 1]
    }

    #[must_use]
    pub fn mean_score(&self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "track length fits inside f32")]
        let count = self.points.len() as f32;
        self.points.iter().map(|(_, det)| det.score).sum::<f32>() / count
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
            let last = tracks[track].last().0;
            last + 1 == index || sample.time - samples[last].time <= longest
        });
        let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
        for (slot, &track) in active.iter().enumerate() {
            let track_class = tracks[track].class_id;
            let last = &tracks[track].last().1;
            for (det_index, det) in sample.detections.iter().enumerate() {
                if det.class_id != track_class {
                    continue;
                }
                let overlap = last.iou(det);
                if overlap > 0.0 {
                    pairs.push((overlap, slot, det_index));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut track_taken = vec![false; active.len()];
        let mut det_taken = vec![false; sample.detections.len()];
        for &(_, slot, det_index) in &pairs {
            if !track_taken[slot] && !det_taken[det_index] {
                track_taken[slot] = true;
                det_taken[det_index] = true;
                tracks[active[slot]]
                    .points
                    .push((index, sample.detections[det_index]));
            }
        }
        let mut near: Vec<(f32, usize, usize)> = Vec::new();
        for (slot, &track) in active.iter().enumerate() {
            if track_taken[slot] {
                continue;
            }
            let track_class = tracks[track].class_id;
            let last = &tracks[track].last().1;
            for (det_index, det) in sample.detections.iter().enumerate() {
                if det_taken[det_index] || det.class_id != track_class {
                    continue;
                }
                let apart = distance_in_frame_heights(last, det, aspect);
                if apart < last.size[1].max(det.size[1]) {
                    near.push((apart, slot, det_index));
                }
            }
        }
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for &(_, slot, det_index) in &near {
            if !track_taken[slot] && !det_taken[det_index] {
                track_taken[slot] = true;
                det_taken[det_index] = true;
                tracks[active[slot]]
                    .points
                    .push((index, sample.detections[det_index]));
            }
        }
        for (det_index, det) in sample.detections.iter().enumerate() {
            if !det_taken[det_index] {
                active.push(tracks.len());
                tracks.push(Track {
                    class_id: det.class_id,
                    points: vec![(index, *det)],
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
pub fn slots(tracks: &[Track], max_objects: usize) -> Vec<Option<usize>> {
    let span = |track: &Track| (track.points[0].0, track.last().0);
    let mut by_score: Vec<usize> = (0..tracks.len()).collect();
    by_score.sort_by(|&a, &b| {
        tracks[b]
            .mean_score()
            .total_cmp(&tracks[a].mean_score())
            .then(span(&tracks[a]).0.cmp(&span(&tracks[b]).0))
            .then(a.cmp(&b))
    });
    let limit = max_objects.min(SLOTS);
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

#[must_use]
pub fn smooth(track: &Track, samples: &[Sample], smoothing: f32, aspect: f32) -> Track {
    let mut boxes: Vec<(i64, [f32; 4])> = track
        .points
        .iter()
        .map(|(index, det)| {
            (
                samples[*index].time,
                [det.center[0], det.center[1], det.size[0], det.size[1]],
            )
        })
        .collect();
    smooth_boxes(&mut boxes, smoothing, aspect);
    Track {
        class_id: track.class_id,
        points: track
            .points
            .iter()
            .zip(&boxes)
            .map(|((index, det), (_, vals))| {
                (
                    *index,
                    Detection {
                        center: [vals[0], vals[1]],
                        size: [vals[2], vals[3]],
                        score: det.score,
                        class_id: det.class_id,
                    },
                )
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn det(x: f32, y: f32, score: f32, class_id: usize) -> Detection {
        Detection {
            center: [x, y],
            size: [0.1, 0.1],
            score,
            class_id,
        }
    }

    fn timed(time: i64, detections: Vec<Detection>) -> Sample {
        Sample { time, detections }
    }

    fn at(step: i64, detections: Vec<Detection>) -> Sample {
        timed(step * TICKS_PER_SECOND / 10, detections)
    }

    #[test]
    fn different_classes_do_not_link_into_the_same_track() {
        let samples = vec![
            at(0, vec![det(0.5, 0.5, 0.9, 0)]),
            at(1, vec![det(0.5, 0.5, 0.9, 0), det(0.5, 0.5, 0.85, 2)]),
            at(2, vec![det(0.5, 0.5, 0.9, 2)]),
        ];
        let tracks = link(&samples, 1.0);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].class_id, 0);
        assert_eq!(tracks[0].points.len(), 2);
        assert_eq!(tracks[1].class_id, 2);
        assert_eq!(tracks[1].points.len(), 2);
    }

    #[test]
    fn gap_longer_than_one_second_ends_track_and_drops_blips() {
        let mut samples: Vec<Sample> = (0..4)
            .map(|step| at(step, vec![det(0.5, 0.5, 0.9, 0)]))
            .collect();
        samples.extend((4..16).map(|step| at(step, Vec::new())));
        samples.push(at(16, vec![det(0.5, 0.5, 0.9, 0)]));
        let tracks = link(&samples, 1.0);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].points.len(), 4);
    }

    #[test]
    fn one_sample_a_second_of_fractional_rate_footage_is_one_track() {
        let samples: Vec<Sample> = [0, 116_116, 236_236, 356_356, 476_476, 596_596]
            .map(|time| timed(time, vec![det(0.5, 0.5, 0.9, 0)]))
            .to_vec();
        let tracks = link(&samples, 1.0);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].points.len(), 6);
    }

    #[test]
    fn samples_two_seconds_apart_are_one_track() {
        let samples: Vec<Sample> = (0..3)
            .map(|step| timed(step * 2 * TICKS_PER_SECOND, vec![det(0.5, 0.5, 0.9, 0)]))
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
                    let seen = (step != 3).then_some(det(0.5, 0.5, 0.9, 0));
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
                let seen = seen.then_some(det(0.5, 0.5, 0.9, 0));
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
    fn single_frame_range_keeps_single_detection() {
        let samples = vec![at(0, vec![det(0.5, 0.5, 0.9, 0)])];
        let tracks = link(&samples, 1.0);
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn slot_assignment_reuses_ended_slots_and_respects_max_objects() {
        let mk = |from: usize, to: usize, score: f32| Track {
            class_id: 0,
            points: (from..=to).map(|i| (i, det(0.5, 0.5, score, 0))).collect(),
        };
        let tracks = vec![mk(0, 4, 0.9), mk(2, 9, 0.8), mk(5, 9, 0.7), mk(3, 6, 0.65)];
        assert_eq!(slots(&tracks, 2), vec![Some(0), Some(1), Some(0), None]);
        assert_eq!(slots(&tracks, 8), vec![Some(0), Some(1), Some(0), Some(2)]);
    }
}
