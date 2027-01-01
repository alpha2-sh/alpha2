use super::{segment_tick, wide, wide_ticks};
use crate::TimeCurve;
use crate::curves::{
    AutoTangent, CurveError, WideKey, between_keys, keep_lines, split_at, tangents_of,
};
use alpha2_model::{CubicBezier, Interpolation, TimeKeyframe, TimeMap};
use alpha2_time::{MediaTime, TimeRange};

impl WideKey for TimeKeyframe {
    fn time(&self) -> MediaTime {
        self.time
    }

    fn value(&self) -> f64 {
        wide_ticks(self.source_time)
    }

    fn interpolation(&self) -> &Interpolation {
        &self.interpolation
    }

    fn set_interpolation(&mut self, interpolation: Interpolation) {
        self.interpolation = interpolation;
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a float to integer cast saturates"
    )]
    fn keyed(time: MediaTime, value: f64, interpolation: Interpolation) -> Self {
        Self {
            time,
            source_time: MediaTime(value as i64),
            interpolation,
        }
    }

    fn stored(value: f64) -> f64 {
        libm::floor(value)
    }

    fn shown(left: &Self, right: &Self, tick: i64) -> f64 {
        if tick >= right.time.ticks() {
            return right.value();
        }
        let elapsed = (i128::from(tick) - i128::from(left.time.ticks())).max(0);
        segment_tick(left, right, elapsed).map_or_else(|| left.value(), wide)
    }

    fn keeps_timing(curve: CubicBezier, start: f64, end: f64) -> bool {
        curve
            .turns()
            .into_iter()
            .flatten()
            .all(|turn| turn <= start || turn >= end)
    }
}

/// Inserts a keyframe into `curve` at `time` (within the keyed range), splitting the enclosing
/// segment within 1 tick (no-op if a keyframe already exists at `time`).
///
/// # Errors
/// Returns [`CurveError::NotKeyed`], [`CurveError::OutsideKeys`], [`CurveError::TooManyKeys`],
/// or [`CurveError::OutsideRange`] where a keyframe the cut adds names a source time outside
/// `source` (the clip's source range), or where a keyframe outside would change the passes of the
/// other end; the curve is then left as it was. A `linear` line from an upright end is kept as
/// [`crate::curves::insert_key`] keeps it.
pub fn insert_time_key(
    curve: &mut TimeMap,
    time: MediaTime,
    source: TimeRange,
) -> Result<(), CurveError> {
    let TimeMap::Curve {
        keyframes,
        before,
        after,
    } = curve
    else {
        return Err(CurveError::NotKeyed);
    };
    if keyframes
        .binary_search_by_key(&time, |key| key.time)
        .is_ok()
    {
        return Ok(());
    }
    let (index, _) = between_keys(keyframes.iter().map(|key| key.time), time)?;
    let accepted = |key: &TimeKeyframe| (source.start()..=source.end()).contains(&key.source_time);
    let mut keys = keyframes.clone();
    split_at(&mut keys, index, time, accepted)?;
    let line = TimeCurve {
        keys: keyframes,
        before: *before,
        after: *after,
    };
    let shown = |time: MediaTime| {
        TimeKeyframe::keyed(
            time,
            line.position(wide_ticks(time)).0,
            Interpolation::Linear,
        )
    };
    keep_lines(
        &mut keys,
        (keyframes, index),
        (*before, *after),
        shown,
        accepted,
    )?;
    *keyframes = keys;
    Ok(())
}

/// Writes value-curve handles, in ticks of source time, at the chosen keyframes of a time
/// curve (every keyframe when `keys` is `None`) from their neighbours, as
/// [`crate::curves::auto_tangents`] does for a number. [`AutoTangent::Monotone`] keeps a run
/// of rising keyframes rising and a falling run falling. Other time maps are left alone.
pub fn time_auto_tangents(curve: &mut TimeMap, mode: AutoTangent, keys: Option<&[MediaTime]>) {
    if let TimeMap::Curve { keyframes, .. } = curve {
        tangents_of(keyframes, mode, keys);
    }
}

#[cfg(test)]
#[path = "edits_tests.rs"]
mod tests;
