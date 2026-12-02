use super::{
    PRESET_POINTS, PRESET_TOLERANCE, Spring, easing_equation, easing_names, named, sampled, spring,
};
use crate::{Easing, MAX_EASING_POINTS, StepPosition, Steps};

fn fnv(easing: &Easing) -> u64 {
    let Easing::Points { points } = easing else {
        panic!("a table: {easing:?}");
    };
    points
        .iter()
        .flat_map(|point| [point.x.to_bits(), point.y.to_bits()])
        .flat_map(u32::to_le_bytes)
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

#[test]
fn every_name_is_an_easing_and_no_other_is() {
    let names = easing_names();
    assert_eq!(names.len(), 37);
    for name in &names {
        let easing = named(name).unwrap_or_else(|| panic!("{name}"));
        assert!(easing.is_valid(), "{name}: {easing:?}");
        assert_eq!(easing.apply(1.0).to_bits(), 1.0_f64.to_bits(), "{name}");
    }
    assert_eq!(named("linear"), Some(Easing::Linear));
    assert_eq!(
        named("step-start"),
        Some(Easing::Steps(Steps {
            count: 1,
            position: StepPosition::Start
        }))
    );
    for unknown in [
        "",
        "easeIn",
        "ease-in-",
        "ease-in-zoom",
        "ease-up-quad",
        "in-quad",
    ] {
        assert_eq!(named(unknown), None, "{unknown}");
        assert_eq!(easing_equation(unknown, 0.5), None, "{unknown}");
    }
    assert_eq!(easing_equation("ease", 0.5), None);
}

#[test]
fn the_exact_presets_match_their_equations() {
    for name in [
        "ease-in-quad",
        "ease-out-quad",
        "ease-in-cubic",
        "ease-out-cubic",
        "ease-in-back",
        "ease-out-back",
    ] {
        let easing = named(name).expect("a preset");
        assert!(matches!(easing, Easing::CubicBezier(_)), "{name}");
        for step in 0..=1024 {
            let progress = f64::from(step) / 1024.0;
            let exact = easing_equation(name, progress).expect("a family name");
            assert!(
                (easing.apply(progress) - exact).abs() < 1e-7,
                "{name} at {progress}: {} {exact}",
                easing.apply(progress)
            );
        }
    }
}

#[test]
fn every_table_is_within_its_tolerance() {
    let mut worst = (0.0_f64, String::new());
    let mut longest = (0, String::new());
    for name in easing_names() {
        let Some(Easing::Points { points }) = named(&name) else {
            continue;
        };
        assert!(points.len() <= PRESET_POINTS, "{name}: {}", points.len());
        if points.len() > longest.0 {
            longest = (points.len(), name.clone());
        }
        let easing = Easing::Points { points };
        for step in 0..=4096 {
            let progress = f64::from(step) / 4096.0;
            let exact = easing_equation(&name, progress).expect("a family name");
            let error = (easing.apply(progress) - exact).abs();
            if error > worst.0 {
                worst = (error, name.clone());
            }
            // `expo` jumps by 2^-10 at its flat end; the table crosses it in 1/65536.
            assert!(
                error <= PRESET_TOLERANCE,
                "{name} at {progress}: {} {exact}",
                easing.apply(progress)
            );
        }
    }
    println!(
        "the table furthest from its equation is {} by {:e}; the longest is {} with {} points",
        worst.1, worst.0, longest.1, longest.0
    );
}

#[test]
fn a_table_follows_its_function_and_stops_at_its_limits() {
    let square = |x: f64| x * x;
    let Easing::Points { points } = sampled(square, 1e-3, 256) else {
        panic!("a table");
    };
    assert!(crate::easing_points_valid(&points));
    assert!(points.len() > 4 && points.len() < 64, "{}", points.len());
    assert!(points.iter().all(|point| point.x > 0.0 && point.x < 1.0));
    let table = Easing::Points { points };
    for step in 0..=1000 {
        let x = f64::from(step) / 1000.0;
        assert!((table.apply(x) - square(x)).abs() <= 1e-3, "{x}");
    }
    assert_eq!(
        sampled(|x| x, 1e-6, 64),
        Easing::Points { points: Vec::new() },
        "a straight line needs no point"
    );
    let Easing::Points { points } = sampled(square, 0.0, 5) else {
        panic!("a table");
    };
    assert_eq!(points.len(), 5);
    let Easing::Points { points } = sampled(|x| libm::sin(40.0 * x), 0.0, usize::MAX) else {
        panic!("a table");
    };
    assert_eq!(points.len(), MAX_EASING_POINTS);
    let Easing::Points { points } = sampled(|_| f64::NAN, 1e-3, 64) else {
        panic!("a table");
    };
    assert_eq!(points, Vec::new());
}

#[test]
fn a_table_is_the_same_bytes_on_every_run() {
    let hashes = ["ease-in-out-sine", "ease-out-elastic", "ease-in-bounce"]
        .map(|name| fnv(&named(name).expect("a preset")));
    assert_eq!(
        hashes.map(|hash| format!("{hash:#018x}")),
        [
            "0x95405857e36b0e0e",
            "0x54ef5f67f8bbf3a8",
            "0xf89edb6ba74e996d"
        ]
    );
}

fn firm() -> Spring {
    Spring {
        mass: 1.0,
        stiffness: 100.0,
        damping: 10.0,
        velocity: 0.0,
    }
}

#[test]
fn a_spring_settles_where_it_says() {
    for (damping, velocity) in [
        (10.0, 0.0),
        (20.0, 0.0),
        (45.0, 0.0),
        (6.0, 8.0),
        (20.0, -30.0),
    ] {
        let given = Spring {
            damping,
            velocity,
            ..firm()
        };
        let made = spring(given, PRESET_TOLERANCE, PRESET_POINTS).expect("a spring that settles");
        let settle = made.settle_seconds;
        assert!(settle > 0.05 && settle < 10.0, "{given:?}: {settle}");
        for step in 0..=2000 {
            let after = settle * (1.0 + f64::from(step) / 200.0);
            assert!(
                (given.position(after) - 1.0).abs() < 0.001,
                "{given:?} at {after}: {}",
                given.position(after)
            );
        }
        let before = settle - settle / 500.0;
        let reach = (0..=20)
            .map(|step| before - f64::from(step) * settle / 10_000.0)
            .map(|seconds| (given.position(seconds) - 1.0).abs())
            .fold(0.0, f64::max);
        assert!(
            reach >= 0.0009,
            "{given:?}: only {reach} from 1 just before {settle}"
        );
        assert!(made.easing.is_valid());
        for step in 0..=1000 {
            let progress = f64::from(step) / 1000.0;
            let exact = given.position(progress * settle);
            assert!(
                (made.easing.apply(progress) - exact).abs() <= 0.002,
                "{given:?} at {progress}: {} {exact}",
                made.easing.apply(progress)
            );
        }
        assert!(given.position(0.0).abs() < 1e-12);
        let slope = (given.position(1e-6) - given.position(0.0)) / 1e-6;
        assert!((slope - velocity).abs() < 1e-3, "{given:?}: {slope}");
    }
}

#[test]
fn a_spring_with_more_damping_overshoots_less() {
    let peak = |damping: f64| {
        let given = Spring { damping, ..firm() };
        (0..=4000)
            .map(|step| given.position(f64::from(step) / 1000.0))
            .fold(0.0, f64::max)
    };
    let peaks = [2.0, 6.0, 12.0, 19.0].map(peak);
    assert!(peaks.windows(2).all(|pair| pair[0] > pair[1]), "{peaks:?}");
    assert!(peaks[0] > 1.5 && peaks[3] < 1.01, "{peaks:?}");
    assert!(
        peak(20.0) <= 1.0 + 1e-12,
        "critical damping does not overshoot"
    );
    assert!(peak(60.0) <= 1.0 + 1e-12, "more damping does not either");
}

#[test]
fn a_spring_that_cannot_be_or_does_not_settle_has_no_easing() {
    for refused in [
        Spring {
            mass: 0.0,
            ..firm()
        },
        Spring {
            stiffness: -1.0,
            ..firm()
        },
        Spring {
            damping: 0.0,
            ..firm()
        },
        Spring {
            damping: f64::NAN,
            ..firm()
        },
        Spring {
            velocity: f64::INFINITY,
            ..firm()
        },
        Spring {
            mass: 1e6,
            damping: 1.0,
            ..firm()
        },
        Spring {
            damping: 1e9,
            ..firm()
        },
    ] {
        assert_eq!(spring(refused, 1e-3, 64), None, "{refused:?}");
    }
}
