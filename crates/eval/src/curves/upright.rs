use super::{CurveError, WideKey};
use alpha2_model::{Extrapolation, Interpolation, MAX_KEYFRAMES, PointKeyframe, Vec2};
use alpha2_time::MediaTime;

pub(crate) trait LineKey: Clone {
    fn time(&self) -> MediaTime;
    fn interpolation(&self) -> &Interpolation;
    fn is_level_with(&self, other: &Self) -> bool;
    fn leave_straight(&mut self);
    fn arrive_straight(&mut self) {}
}

impl<K: WideKey> LineKey for K {
    fn time(&self) -> MediaTime {
        WideKey::time(self)
    }

    fn interpolation(&self) -> &Interpolation {
        WideKey::interpolation(self)
    }

    fn is_level_with(&self, other: &Self) -> bool {
        self.value().to_bits() == other.value().to_bits()
    }

    fn leave_straight(&mut self) {
        self.set_interpolation(Interpolation::Linear);
    }
}

impl LineKey for PointKeyframe {
    fn time(&self) -> MediaTime {
        self.time
    }

    fn interpolation(&self) -> &Interpolation {
        &self.interpolation
    }

    fn is_level_with(&self, other: &Self) -> bool {
        self.value == other.value
    }

    fn leave_straight(&mut self) {
        self.interpolation = Interpolation::Linear;
        self.out_tangent = Vec2::default();
    }

    fn arrive_straight(&mut self) {
        self.in_tangent = Vec2::default();
    }
}

fn is_upright(interpolation: &Interpolation, at_end: bool) -> bool {
    let (run, rise) = match interpolation {
        Interpolation::CubicBezier(curve) if at_end => (1.0 - curve.x2, 1.0 - curve.y2),
        Interpolation::CubicBezier(curve) => (curve.x1, curve.y1),
        Interpolation::ValueBezier(curve) => match (curve.weights(), at_end) {
            (Some((_, x2)), true) => (1.0 - x2, curve.arrive),
            (Some((x1, _)), false) => (x1, curve.leave),
            (None, _) => return false,
        },
        _ => return false,
    };
    run == 0.0 && rise != 0.0
}

const fn repeats(side: Extrapolation) -> bool {
    !matches!(side, Extrapolation::Hold | Extrapolation::Linear)
}

pub(crate) fn keep_lines<K: LineKey>(
    keys: &mut Vec<K>,
    (before, cut): (&[K], usize),
    sides: (Extrapolation, Extrapolation),
    shown: impl Fn(MediaTime) -> K,
    accepted: impl Fn(&K) -> bool,
) -> Result<(), CurveError> {
    let [first, .., last] = before else {
        return Ok(());
    };
    let (left, right) = (&before[cut], &before[cut + 1]);
    let length = right.time().ticks() - left.time().ticks();
    let line = |edge: &K, at_end: bool| {
        let (side, other) = if at_end {
            (sides.1, sides.0)
        } else {
            (sides.0, sides.1)
        };
        if side != Extrapolation::Linear || !is_upright(left.interpolation(), at_end) {
            return Ok(None);
        }
        let out = if at_end { length } else { -length };
        let key = edge
            .time()
            .ticks()
            .checked_add(out)
            .map(|time| shown(MediaTime(time)));
        match key {
            Some(key) if key.is_level_with(edge) => Ok(None),
            Some(key) if accepted(&key) && !repeats(other) => Ok(Some(key)),
            _ => Err(CurveError::OutsideRange),
        }
    };
    let leading = if cut == 0 { line(first, false)? } else { None };
    let trailing = if cut + 2 == before.len() {
        line(last, true)?
    } else {
        None
    };
    if keys.len() + usize::from(leading.is_some()) + usize::from(trailing.is_some()) > MAX_KEYFRAMES
    {
        return Err(CurveError::TooManyKeys);
    }
    if let Some(key) = trailing {
        if let Some(edge) = keys.last_mut() {
            edge.leave_straight();
        }
        keys.push(key);
    }
    if let Some(key) = leading {
        keys[0].arrive_straight();
        keys.insert(0, key);
    }
    Ok(())
}
