use super::{CubicBezier, ValueBezier, settle_time_handles, time_handles_valid};

struct Seeded(u64);

impl Seeded {
    #[expect(
        clippy::cast_precision_loss,
        reason = "53 bits of the state as a fraction"
    )]
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "test values well inside f32"
    )]
    fn within(&mut self, low: f64, high: f64) -> f32 {
        (low + (high - low) * self.next()) as f32
    }

    fn time_handles(&mut self) -> (f32, f32) {
        loop {
            let pair = (self.within(0.0, 4.0 / 3.0), self.within(-1.0 / 3.0, 1.0));
            if time_handles_valid(pair.0, pair.1) {
                return pair;
            }
        }
    }

    fn stalling_time_handles(&mut self) -> (f32, f32) {
        loop {
            let x2 = self.within(-0.3, 0.6);
            // Time stands still at one moment where (x1 - x2)^2 = x1 (1 - x2); solved for x1.
            let sum = 1.0 + f64::from(x2);
            let root = (sum * sum - 4.0 * f64::from(x2) * f64::from(x2)).sqrt();
            let mut x1 = narrowed(f64::midpoint(sum, root));
            for _ in 0..4 {
                if time_handles_valid(x1, x2) {
                    return (x1, x2);
                }
                x1 = x1.next_down();
            }
        }
    }

    fn part(&mut self) -> (f64, f64) {
        loop {
            let (a, b) = (self.next(), self.next());
            if (a - b).abs() > 0.02 {
                return (a.min(b), a.max(b));
            }
        }
    }
}

fn least_time_speed(x1: f32, x2: f32) -> f64 {
    (0..=256)
        .map(|step| super::slope(f64::from(step) / 256.0, f64::from(x1), f64::from(x2)))
        .fold(f64::INFINITY, f64::min)
}

const POINTS: u32 = 1000;

#[test]
fn a_part_of_a_value_curve_shows_the_same_values() {
    let mut seeded = Seeded(0x5eed_0001);
    let mut worst: f64 = 0.0;
    for case in 0..2000 {
        let (from, to) = (seeded.within(-1e3, 1e3), seeded.within(-1e3, 1e3));
        let (leave, arrive) = (seeded.within(-2e3, 2e3), seeded.within(-2e3, 2e3));
        let curve = if case % 2 == 0 {
            ValueBezier::unweighted(leave, arrive)
        } else {
            let (x1, x2) = seeded.time_handles();
            ValueBezier::weighted(x1, leave, x2, arrive)
        };
        let [low, high] = curve.range(from, to);
        let scale = (high - low).max(1.0);
        let steady = curve
            .weights()
            .is_none_or(|(x1, x2)| least_time_speed(x1, x2) > 0.05);
        for _ in 0..5 {
            let (start, end) = seeded.part();
            let (part_from, part_to, part) = curve.between(from, to, start, end);
            assert!(part.is_valid(), "{curve:?} {start}..{end}: {part:?}");
            assert_eq!(part.weights().is_some(), curve.weights().is_some());
            assert_eq!(
                f64::from(part_from).to_bits(),
                f64::from(narrowed(curve.value(from, to, start))).to_bits()
            );
            assert_eq!(
                f64::from(part_to).to_bits(),
                f64::from(narrowed(curve.value(from, to, end))).to_bits()
            );
            if !steady {
                continue;
            }
            for step in 0..=POINTS {
                let local = f64::from(step) / f64::from(POINTS);
                let whole = curve.value(from, to, start + (end - start) * local);
                let shown = part.value(part_from, part_to, local);
                let error = (shown - whole).abs() / scale;
                worst = worst.max(error);
                assert!(
                    error < 1e-6,
                    "{curve:?} {from}..{to} part {start}..{end} at {local}: {shown} {whole}"
                );
            }
        }
    }
    println!("worst error of a value curve's part, relative to its range: {worst:e}");
}

#[expect(clippy::cast_possible_truncation, reason = "the rounding under test")]
fn narrowed(value: f64) -> f32 {
    value as f32
}

#[test]
fn a_part_of_a_timing_curve_is_exact_outside_the_box_too() {
    let mut seeded = Seeded(0x5eed_0002);
    let mut cases = vec![
        (CubicBezier::new(0.9, 0.0, 0.0, 1.0), (0.0, 0.6)),
        (CubicBezier::new(0.9, 0.0, 0.0, 1.0), (0.6, 1.0)),
        (CubicBezier::new(0.9, -0.5, 0.0, 1.5), (0.6, 1.0)),
        (CubicBezier::new(1.2, 0.0, 0.9, 1.0), (0.1, 0.5)),
    ];
    for _ in 0..2000 {
        let (x1, x2) = seeded.time_handles();
        let curve = CubicBezier::new(x1, seeded.within(-2.0, 3.0), x2, seeded.within(-2.0, 3.0));
        for _ in 0..5 {
            cases.push((curve, seeded.part()));
        }
    }
    let mut worst: f64 = 0.0;
    for (curve, (start, end)) in cases {
        let (low, high) = (curve.apply(start), curve.apply(end));
        let Some(part) = curve.between(start, end) else {
            assert!((high - low).abs() < 1e-9, "{curve:?} {start}..{end}");
            continue;
        };
        assert!(part.is_valid(), "{curve:?} {start}..{end}: {part:?}");
        if least_time_speed(curve.x1, curve.x2) <= 0.05 || (high - low).abs() < 1e-3 {
            continue;
        }
        for step in 0..=POINTS {
            let local = f64::from(step) / f64::from(POINTS);
            let whole = curve.apply(start + (end - start) * local);
            let shown = low + (high - low) * part.apply(local);
            worst = worst.max((shown - whole).abs());
            assert!(
                (shown - whole).abs() < 1e-6,
                "{curve:?} part {start}..{end} at {local}: {shown} {whole}"
            );
        }
    }
    println!("worst error of a timing curve's part: {worst:e}");
}

#[test]
fn an_unweighted_curve_stays_unweighted_under_subdivision() {
    let curve = ValueBezier::unweighted(0.75, -1.5);
    let (from, to, part) = curve.between(1.0, 3.0, 0.25, 0.5);
    assert_eq!(part.weights(), None);
    assert!((f64::from(from) - curve.value(1.0, 3.0, 0.25)).abs() < 1e-6);
    assert!((f64::from(to) - curve.value(1.0, 3.0, 0.5)).abs() < 1e-6);
    let whole = curve.between(1.0, 3.0, 0.0, 1.0);
    assert_eq!(whole, (1.0, 3.0, curve));
}

#[test]
fn settled_time_handles_are_always_valid() {
    let mut seeded = Seeded(0x5eed_0003);
    let (mut moved, mut farthest) = (0_u32, 0.0_f64);
    for case in 0..10_000 {
        let (x1, x2) = if case % 2 == 0 {
            seeded.time_handles()
        } else {
            seeded.stalling_time_handles()
        };
        let curve = CubicBezier::new(x1, 0.0, x2, 1.0);
        let (start, end) = seeded.part();
        let (u, v) = (
            curve.time().parameter_within(start),
            curve.time().parameter_within(end),
        );
        let points = [0.0, f64::from(x1), f64::from(x2), 1.0];
        let x = [
            super::blossom(points, u, u, u),
            super::blossom(points, u, u, v),
            super::blossom(points, u, v, v),
            super::blossom(points, v, v, v),
        ];
        let width = x[3] - x[0];
        let exact = ((x[1] - x[0]) / width, (x[2] - x[0]) / width);
        let settled = settle_time_handles(exact.0, exact.1);
        assert!(
            time_handles_valid(settled.0, settled.1),
            "{curve:?} {start}..{end}: {settled:?}"
        );
        let distance = (f64::from(settled.0) - f64::from(narrowed(exact.0)))
            .abs()
            .max((f64::from(settled.1) - f64::from(narrowed(exact.1))).abs());
        if distance > 0.0 {
            moved += 1;
            farthest = farthest.max(distance);
        }
    }
    println!("{moved} of 10000 parts needed their time handles moved, at most by {farthest:e}");
    assert!(farthest < 1e-5, "{farthest}");
    for (x1, x2) in [(1.5, 0.5), (0.5, -0.5), (-0.25, 1.25), (4.0, -3.0)] {
        let settled = settle_time_handles(x1, x2);
        assert!(time_handles_valid(settled.0, settled.1), "({x1}, {x2})");
    }
    assert_eq!(settle_time_handles(0.25, 0.75), (0.25, 0.75));
    assert_eq!(settle_time_handles(-1e-12, 1.0 + 1e-12), (0.0, 1.0));
    let stalling = (1.168_751_310_795_711_3, 0.964_200_052_164_331_4);
    assert!(!time_handles_valid(
        narrowed(stalling.0),
        narrowed(stalling.1)
    ));
    let settled = settle_time_handles(stalling.0, stalling.1);
    assert!(time_handles_valid(settled.0, settled.1));
    assert!((f64::from(settled.0) - stalling.0).abs() < 1e-6);
    assert!((f64::from(settled.1) - stalling.1).abs() < 1e-6);
}

#[test]
fn a_reversed_curve_plays_backwards() {
    let mut seeded = Seeded(0x5eed_0004);
    for _ in 0..200 {
        let (x1, x2) = seeded.time_handles();
        if least_time_speed(x1, x2) <= 0.05 {
            continue;
        }
        let timing = CubicBezier::new(x1, seeded.within(-2.0, 3.0), x2, seeded.within(-2.0, 3.0));
        let value =
            ValueBezier::weighted(x1, seeded.within(-4.0, 4.0), x2, seeded.within(-4.0, 4.0));
        let thirds = ValueBezier::unweighted(value.leave, value.arrive);
        assert!(timing.reversed().is_valid() && value.reversed().is_valid());
        assert_eq!(thirds.reversed().weights(), None);
        for step in 0..=64 {
            let progress = f64::from(step) / 64.0;
            let backwards = 1.0 - timing.reversed().apply(1.0 - progress);
            assert!(
                (backwards - timing.apply(progress)).abs() < 1e-5,
                "{timing:?} at {progress}"
            );
            for curve in [value, thirds] {
                let backwards = curve.reversed().value(2.0, -1.0, 1.0 - progress);
                assert!(
                    (backwards - curve.value(-1.0, 2.0, progress)).abs() < 1e-5,
                    "{curve:?} at {progress}"
                );
            }
        }
    }
}

#[test]
fn a_rebased_value_curve_keeps_its_control_points() {
    let curve = ValueBezier::weighted(0.25, 0.5, 0.75, -1.0);
    let rebased = curve.rebased(1.0, 3.0, 1.25, 2.5);
    assert_eq!(rebased, ValueBezier::weighted(0.25, 0.25, 0.75, -0.5));
}

#[test]
fn a_timing_curves_slope_is_its_rise_over_its_run() {
    let curve = CubicBezier::new(0.25, 0.5, 0.5, 0.75);
    assert!((curve.slope(0.0) - 2.0).abs() < 1e-9);
    assert!((curve.slope(1.0) - 0.5).abs() < 1e-9);
    for step in 1..64 {
        let progress = f64::from(step) / 64.0;
        let numeric = (curve.apply(progress + 1e-6) - curve.apply(progress - 1e-6)) / 2e-6;
        assert!((curve.slope(progress) - numeric).abs() < 1e-4, "{progress}");
    }
    let upright = CubicBezier::new(0.0, 0.5, 1.0, 0.5);
    assert_eq!(upright.slope(0.0).to_bits(), f64::MAX.to_bits());
}
