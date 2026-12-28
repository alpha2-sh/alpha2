use super::Resampler;

fn noise(count: usize) -> Vec<f32> {
    let mut state = 0x9e37_79b9_u32;
    (0..count)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 - 0.5
        })
        .collect()
}

fn divided(resampler: &Resampler, target: i64) -> (i64, usize) {
    let numerator = i128::from(target) * i128::from(resampler.source_step);
    let step = i128::from(resampler.target_step);
    let phases = i128::from(resampler.phases);
    let mut index = numerator.div_euclid(step);
    let mut phase = (numerator.rem_euclid(step) * phases * 2 + step).div_euclid(step * 2);
    if phase == phases {
        index += 1;
        phase = 0;
    }
    (
        i64::try_from(index).expect("an index"),
        usize::try_from(phase).expect("a phase"),
    )
}

fn resample_by_division(
    resampler: &Resampler,
    input: &[f32],
    input_start: i64,
    target_start: i64,
    output: &mut [f32],
) {
    let half = resampler.half_taps();
    let taps = usize::try_from(2 * half).expect("taps");
    for (n, sample) in (target_start..).zip(output) {
        let (index, phase) = divided(resampler, n);
        if half == 0 {
            *sample = usize::try_from(index - input_start)
                .ok()
                .and_then(|at| input.get(at).copied())
                .unwrap_or(0.0);
            continue;
        }
        let row = &resampler.table[phase * taps..(phase + 1) * taps];
        let mut sum = 0.0_f64;
        for (offset, weight) in (index - half + 1 - input_start..).zip(row) {
            if let Some(value) = usize::try_from(offset).ok().and_then(|at| input.get(at)) {
                sum += f64::from(*weight) * f64::from(*value);
            }
        }
        *sample = sum as f32;
    }
}

const PAIRS: [(u32, u32); 15] = [
    (48_000, 48_000),
    (44_100, 48_000),
    (48_000, 44_100),
    (96_000, 48_000),
    (48_000, 96_000),
    (8_000, 48_000),
    (48_000, 8_000),
    (192_000, 48_000),
    (22_050, 48_000),
    (11_025, 44_100),
    (44_101, 48_000),
    (47_999, 48_000),
    (48_000, 47_999),
    (767_999, 48_000),
    (31_337, 96_000),
];

#[test]
fn stepped_positions_give_the_bits_of_divided_ones() {
    let length = if cfg!(miri) { 2_000 } else { 60_000 };
    let input = noise(length);
    let end = i64::try_from(length).expect("a length");
    let pairs = if cfg!(miri) { &PAIRS[..2] } else { &PAIRS[..] };
    let mut shared = 0;
    for &(source, target) in pairs {
        let resampler = Resampler::new(source, target).expect("rates");
        shared += usize::from(resampler.phases < resampler.target_step);
        assert_eq!(
            Resampler::half_taps_of(source, target),
            resampler.half_taps()
        );
        for (input_start, target_start) in [
            (0, 0),
            (0, -500),
            (-300, -70),
            (1_000_000, resampler.target_at_or_after(1_000_000) - 40),
            (
                170_000_000_000,
                resampler.target_at_or_after(170_000_000_000) + 123,
            ),
            (0, resampler.target_at_or_after(end) - 700),
            (0, 1_000_000_000),
        ] {
            for count in [1, 3, 4, 1_024] {
                let (mut want, mut got) = (vec![9.0; count], vec![7.0; count]);
                resample_by_division(&resampler, &input, input_start, target_start, &mut want);
                resampler.resample(&input, input_start, target_start, &mut got);
                let differ = got
                    .iter()
                    .zip(&want)
                    .position(|(got, want)| got.to_bits() != want.to_bits());
                assert_eq!(
                    differ, None,
                    "{source} to {target}, input at {input_start}, {count} from {target_start}"
                );
            }
        }
    }
    assert!(cfg!(miri) || shared >= 4, "{shared} pairs share phases");
}

#[test]
#[ignore = "a measurement"]
fn time_per_sample() {
    let input = noise(480_000);
    for (source, target) in [
        (48_000, 48_000),
        (44_100, 48_000),
        (96_000, 48_000),
        (44_101, 48_000),
    ] {
        let resampler = Resampler::new(source, target).expect("rates");
        let last = resampler.target_known_before(480_000);
        let mut output = vec![0.0_f32; 1_024];
        let mut time = |stepped: bool| {
            (0..15)
                .map(|_| {
                    let started = std::time::Instant::now();
                    let mut at = 0;
                    while at + 1_024 <= last {
                        let span = resampler.source_span(at..at + 1_024);
                        let from = span.start.max(0);
                        let window = &input[usize::try_from(from).expect("an index")
                            ..usize::try_from(span.end).expect("an index")];
                        if stepped {
                            resampler.resample(window, from, at, &mut output);
                        } else {
                            resample_by_division(&resampler, window, from, at, &mut output);
                        }
                        std::hint::black_box(&output);
                        at += 1_024;
                    }
                    started.elapsed().as_secs_f64() * 1e9 / at as f64
                })
                .fold(f64::MAX, f64::min)
        };
        println!(
            "{source} to {target}: {:.2} ns a sample divided, {:.2} ns stepped",
            time(false),
            time(true)
        );
    }
}
