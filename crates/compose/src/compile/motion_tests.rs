use alpha2_model::{Animated, CubicBezier, Extrapolation, Interpolation, Keyframe};
use alpha2_time::MediaTime;

use super::windowed;

fn key(time: i64, value: f32, interpolation: Interpolation) -> Keyframe<f32> {
    Keyframe {
        time: MediaTime::from_ticks(time),
        value,
        interpolation,
    }
}

fn line(keys: &[(i64, f32)]) -> Animated<f32> {
    Animated::keyed(
        keys.iter()
            .map(|&(time, value)| key(time, value, Interpolation::Linear))
            .collect(),
    )
}

fn at(animation: &Animated<f32>, time: i64) -> f32 {
    alpha2_eval::sample_scalar(
        animation,
        MediaTime::from_ticks(time),
        &alpha2_eval::SampleContext::NONE,
    )
}

fn times(animation: &Animated<f32>) -> Vec<i64> {
    match animation {
        Animated::Keyframes { keyframes, .. } => {
            keyframes.iter().map(|key| key.time.ticks()).collect()
        }
        other => panic!("keyed opacity, got {other:?}"),
    }
}

fn assert_ascending(animation: &Animated<f32>) {
    let times = times(animation);
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]), "{times:?}");
}

fn close(left: f32, right: f32) -> bool {
    (left - right).abs() < 1e-6
}

#[test]
fn a_linear_segment_crossing_the_end_keeps_its_value_until_the_end() {
    let opacity = line(&[(0, 1.0), (1_000, 0.0)]);
    let shown = windowed(&opacity, 0, 500, 1_000);
    assert_ascending(&shown);
    for time in [0, 250, 499] {
        assert!(
            close(at(&shown, time), at(&opacity, time)),
            "{time}: {shown:?}"
        );
    }
    assert!(close(at(&shown, 500), 0.0));
    assert!(close(at(&shown, 900), 0.0));
}

#[test]
fn a_linear_segment_crossing_a_late_start_is_not_flattened() {
    let opacity = line(&[(0, 0.0), (1_000, 1.0)]);
    let shown = windowed(&opacity, 200, 1_000, 1_000);
    assert_ascending(&shown);
    assert!(close(at(&shown, 100), 0.0));
    for time in [200, 600, 999] {
        assert!(
            close(at(&shown, time), at(&opacity, time)),
            "{time}: {shown:?}"
        );
    }
}

#[test]
fn linear_extrapolation_past_a_late_start_keeps_moving() {
    let opacity = Animated::Keyframes {
        keyframes: vec![
            key(0, 0.0, Interpolation::Linear),
            key(100, 0.1, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Linear,
    };
    let shown = windowed(&opacity, 200, 800, 1_000);
    assert_ascending(&shown);
    for time in [200, 500, 799] {
        assert!(
            close(at(&shown, time), at(&opacity, time)),
            "{time}: {shown:?}"
        );
    }
    assert!(close(at(&shown, 800), 0.0));
}

#[test]
fn a_fade_in_only_child_ending_early_keeps_ascending_keys() {
    let opacity = line(&[(100, 0.0), (200, 1.0), (500, 1.0)]);
    let shown = windowed(&opacity, 100, 500, 1_000);
    assert_ascending(&shown);
    assert_eq!(times(&shown), [0, 100, 200, 499, 500]);
    assert!(close(at(&shown, 150), 0.5));
    assert!(close(at(&shown, 499), 1.0));
    assert!(close(at(&shown, 500), 0.0));
}

#[test]
fn a_one_tick_window_holds_its_start_value() {
    let opacity = line(&[(0, 0.0), (1_000, 1.0)]);
    let shown = windowed(&opacity, 100, 101, 1_000);
    assert_eq!(times(&shown), [0, 100, 101]);
    assert!(close(at(&shown, 100), 0.1));
    assert!(close(at(&shown, 101), 0.0));
}

#[test]
fn a_key_one_tick_before_the_end_becomes_the_held_last_value() {
    let opacity = line(&[(0, 1.0), (499, 0.5), (1_000, 0.0)]);
    let shown = windowed(&opacity, 0, 500, 1_000);
    assert_eq!(times(&shown), [0, 499, 500]);
    assert!(close(at(&shown, 499), 0.5));
    assert!(close(at(&shown, 500), 0.0));
}

#[test]
fn a_fade_out_ending_at_zero_on_the_end_keeps_its_keys() {
    let opacity = line(&[(0, 1.0), (300, 1.0), (500, 0.0)]);
    let shown = windowed(&opacity, 0, 500, 1_000);
    assert_eq!(times(&shown), [0, 300, 500]);
    assert!(close(at(&shown, 400), 0.5));
}

#[test]
fn a_window_over_the_whole_length_keeps_the_animation() {
    let opacity = line(&[(0, 0.0), (300, 1.0)]);
    assert_eq!(windowed(&opacity, 0, 1_000, 1_000), opacity);
}

#[test]
fn a_constant_opacity_ending_early_steps_on_and_off() {
    let shown = windowed(&Animated::Constant { value: 1.0 }, 100, 500, 1_000);
    assert_eq!(times(&shown), [0, 100, 500]);
    assert!(close(at(&shown, 499), 1.0));
    assert!(close(at(&shown, 500), 0.0));
}

#[test]
fn an_eased_segment_crossing_a_window_keeps_its_curve() {
    let curve = CubicBezier::new(0.42, 0.0, 0.58, 1.0);
    let opacity = Animated::keyed(vec![
        key(0, 0.0, Interpolation::CubicBezier(curve)),
        key(1_000, 1.0, Interpolation::Linear),
    ]);
    let shown = windowed(&opacity, 200, 700, 1_000);
    for time in [200, 300, 450, 600, 699] {
        assert!(
            close(at(&shown, time), at(&opacity, time)),
            "{} at {time}, not {}",
            at(&shown, time),
            at(&opacity, time)
        );
    }
    assert!(close(at(&shown, 199), 0.0));
    assert!(close(at(&shown, 700), 0.0));
}
