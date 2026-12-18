#![no_main]

//! Curve services on any animated number a project can hold. The first eight bytes of an input
//! choose the services and the rest is the number as JSON.

use alpha2_eval::curves::{
    AutoTangent, auto_tangents, insert_key, materialize, range, sample, segments, to_timing_curves,
    to_value_curves,
};
use alpha2_model::{Animated, Domain, Interpolation};
use alpha2_time::{MediaTime, TimeRange};
use libfuzzer_sys::fuzz_target;

fn keys(animation: &Animated<f32>) -> Vec<(i64, f32)> {
    match animation {
        Animated::Keyframes { keyframes, .. } => keyframes
            .iter()
            .map(|keyframe| (keyframe.time.ticks(), keyframe.value))
            .collect(),
        _ => Vec::new(),
    }
}

fn span(animation: &Animated<f32>) -> Option<TimeRange> {
    let keys = keys(animation);
    let (first, last) = (keys.first()?.0, keys.last()?.0);
    let reach = last.checked_sub(first)?.clamp(1, 1 << 20);
    TimeRange::new(
        MediaTime(first.checked_sub(reach)?),
        MediaTime(last.checked_add(reach)?),
    )
    .ok()
}

fuzz_target!(|data: &[u8]| {
    let Some((choices, json)) = data.split_first_chunk::<8>() else {
        return;
    };
    let Ok(mut animation) = serde_json::from_slice::<Animated<f32>>(json) else {
        return;
    };
    if !animation.is_valid() {
        return;
    }
    for choice in choices {
        let Some(shown) = span(&animation) else {
            return;
        };
        let before = animation.clone();
        match choice % 7 {
            0 => {
                let held = keys(&animation);
                let (first, last) = (held[0].0, held[held.len() - 1].0);
                let offset = i128::from(choice / 7) * i128::from(last - first) / 36;
                let time = MediaTime(first + i64::try_from(offset).unwrap_or(0));
                let old = sample(&animation, &[time])[0].value;
                if insert_key(&mut animation, time, Domain::ANY).is_ok() {
                    let stepped = keys(&before).len() + 1 != keys(&animation).len();
                    let at = |animation: &Animated<f32>, tick: i64| {
                        sample(animation, &[MediaTime(tick)])[0].value.to_bits()
                    };
                    assert_eq!(at(&animation, time.ticks()), old.to_bits());
                    for (tick, _) in held {
                        assert!(stepped || at(&animation, tick) == at(&before, tick));
                    }
                }
            }
            1 => to_value_curves(&mut animation),
            2 => {
                let _ = to_timing_curves(&mut animation);
            }
            3 => {
                let mode = [
                    AutoTangent::Smooth,
                    AutoTangent::Monotone,
                    AutoTangent::Flat,
                    AutoTangent::Linear,
                ][usize::from(choice / 7) % 4];
                auto_tangents(&mut animation, mode, None);
            }
            4 => {
                let _ = materialize(&mut animation, shown);
            }
            5 => {
                let [low, high] = range(&animation, shown);
                assert!(low.is_finite() && high.is_finite() && low <= high);
            }
            _ => {
                let times = [shown.start(), MediaTime(shown.end().ticks() - 1)];
                for sampled in sample(&animation, &times) {
                    assert!(sampled.value.is_finite() && sampled.velocity.is_finite());
                }
                let moving = segments(&animation)
                    .iter()
                    .filter(|segment| segment.controls.is_some())
                    .count();
                let curved = match &animation {
                    Animated::Keyframes { keyframes, .. } => keyframes
                        .iter()
                        .rev()
                        .skip(1)
                        .filter(|keyframe| {
                            matches!(
                                keyframe.interpolation,
                                Interpolation::CubicBezier(_) | Interpolation::ValueBezier(_)
                            )
                        })
                        .count(),
                    _ => 0,
                };
                assert_eq!(moving, curved);
            }
        }
        assert!(animation.is_valid(), "{before:?} became {animation:?}");
    }
});
