//! Zero-lag forward-backward One-Euro filter for normalized bounding boxes.

use alpha2_plugin_sdk::TICKS_PER_SECOND;

const MIN_CUTOFF_HZ_UNSMOOTHED: f32 = 4.0;
const MIN_CUTOFF_HZ_FULLY_SMOOTHED: f32 = 0.2;
const CUTOFF_HZ_PER_BOX_HEIGHT_PER_SECOND: f32 = 1.0;
const SPEED_ESTIMATE_CUTOFF_HZ: f32 = 1.0;

fn alpha(cutoff_hz: f32, seconds: f32) -> f32 {
    let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff_hz);
    1.0 / (1.0 + tau / seconds)
}

// One-Euro filter (Casiez, Roussel, and Vogel, CHI 2012).
fn one_euro_pass(points: &mut [(i64, [f32; 4])], min_cutoff_hz: f32, aspect: f32) {
    let mut speed = 0.0;
    for index in 1..points.len() {
        let (before, rest) = points.split_at_mut(index);
        let (time_before, previous) = &before[index - 1];
        let (time, current) = &mut rest[0];
        #[expect(clippy::cast_precision_loss, reason = "tick gaps fit inside f32")]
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
            min_cutoff_hz + CUTOFF_HZ_PER_BOX_HEIGHT_PER_SECOND * speed,
            seconds,
        );
        for (value, &old) in current.iter_mut().zip(previous.iter()) {
            *value = old + weight * (*value - old);
        }
    }
}

pub fn smooth_boxes(points: &mut [(i64, [f32; 4])], smoothing: f32, aspect: f32) {
    if smoothing <= 0.0 || points.len() < 3 {
        return;
    }
    let min_cutoff_hz = MIN_CUTOFF_HZ_UNSMOOTHED
        * libm::powf(
            MIN_CUTOFF_HZ_FULLY_SMOOTHED / MIN_CUTOFF_HZ_UNSMOOTHED,
            smoothing,
        );
    one_euro_pass(points, min_cutoff_hz, aspect);
    points.reverse();
    one_euro_pass(points, min_cutoff_hz, aspect);
    points.reverse();
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_wrap,
    clippy::float_cmp,
    reason = "small test indices and exact copied steady values"
)]
mod tests {
    use super::*;

    #[test]
    fn smoothing_reduces_jitter_and_preserves_steady_boxes() {
        let jitter = [
            0.0, 0.005, -0.005, 0.004, -0.004, 0.005, -0.005, 0.0, 0.003, -0.003,
        ];
        let mut points: Vec<(i64, [f32; 4])> = jitter
            .iter()
            .enumerate()
            .map(|(step, &dx)| {
                (
                    step as i64 * TICKS_PER_SECOND / 10,
                    [0.5 + dx, 0.5, 0.2, 0.2],
                )
            })
            .collect();
        let spread = |pts: &[(i64, [f32; 4])]| {
            let max = pts.iter().map(|(_, p)| p[0]).fold(f32::MIN, f32::max);
            let min = pts.iter().map(|(_, p)| p[0]).fold(f32::MAX, f32::min);
            max - min
        };
        let raw_spread = spread(&points);
        smooth_boxes(&mut points, 1.0, 1.0);
        assert!(spread(&points) < 0.25 * raw_spread);

        let mut steady: Vec<(i64, [f32; 4])> = (0..10)
            .map(|step| (step * TICKS_PER_SECOND / 10, [0.3, 0.6, 0.15, 0.25]))
            .collect();
        smooth_boxes(&mut steady, 1.0, 1.0);
        assert!(steady.iter().all(|(_, p)| *p == [0.3, 0.6, 0.15, 0.25]));
    }
}
