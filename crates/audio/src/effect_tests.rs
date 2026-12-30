#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "test signals from small indices"
)]

use alpha2_time::MediaTime;

use crate::*;

const RATE: u32 = 48_000;

fn context(sample_position: i64) -> ProcessCtx {
    ProcessCtx {
        position: MediaTime(0),
        sample_position,
        sample_rate: RATE,
        transport: TransportState::Playing,
    }
}

fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f32::from(u16::try_from(state >> 16).expect("16 bits")) / 65_536.0 - 0.5
        })
        .collect()
}

fn tone(hertz: f64, amplitude: f64, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|index| {
            let phase = core::f64::consts::TAU * hertz * index as f64 / f64::from(RATE);
            (amplitude * libm::sin(phase)) as f32
        })
        .collect()
}

fn fnv(planes: &[Vec<f32>]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for sample in planes.iter().flatten() {
        for byte in sample.to_bits().to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn program_then_key_in_blocks(
    processor: &mut dyn Processor,
    inputs: &[&[Vec<f32>; 2]],
    block: usize,
) -> [Vec<f32>; 2] {
    let frames = inputs[0][0].len();
    let mut output = [vec![0.0_f32; frames], vec![0.0_f32; frames]];
    for start in (0..frames).step_by(block) {
        let end = (start + block).min(frames);
        let planes: Vec<&[f32]> = inputs
            .iter()
            .flat_map(|pair| [&pair[0][start..end], &pair[1][start..end]])
            .collect();
        let (left, right) = output.split_at_mut(1);
        processor.process(
            &context(i64::try_from(start).expect("small")),
            &planes,
            &mut [&mut left[0][start..end], &mut right[0][start..end]],
        );
    }
    output
}

fn mono(processor: &mut dyn Processor, input: &[f32]) -> Vec<f32> {
    let mut output = vec![0.0_f32; input.len()];
    processor.process(&context(0), &[input], &mut [&mut output]);
    output
}

fn same_bits(left: &[f32], right: &[f32]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.to_bits() == right.to_bits())
}

#[test]
fn the_compressor_with_defaults_is_the_compressor_it_was() {
    let recorded = [
        (
            CompressorSettings::new(-24.0, 4.0, 5.0, 80.0),
            0x0e3e_7246_f993_935b_u64,
        ),
        (
            CompressorSettings::new(-30.0, 8.0, 1.0, 50.0).lookahead(3.0),
            0x04a1_48e0_af02_87a8,
        ),
        (
            CompressorSettings::new(-12.0, 1.5, 20.0, 200.0),
            0x806e_4c3e_092f_13af,
        ),
    ];
    let input = [noise(4_800, 11), noise(4_800, 12)];
    for (settings, expected) in recorded {
        let mut compressor = Compressor::new(settings);
        compressor.prepare(RATE, 128);
        let output = program_then_key_in_blocks(&mut compressor, &[&input], 128);
        assert_eq!(
            fnv(&output),
            expected,
            "{settings:?} against the output recorded before the knee, makeup and detectors"
        );
    }
}

fn steady_gain_db(processor: &mut dyn Processor, level_db: f64) -> f64 {
    processor.prepare(RATE, 4_096);
    let level = libm::pow(10.0, level_db / 20.0) as f32;
    let settle = (processor.history_samples(SettlingHorizon::Exact) as usize).max(4_096) * 2;
    let output = mono(processor, &vec![level; settle]);
    20.0 * libm::log10(f64::from(output[settle - 1]) / f64::from(level))
}

fn compressor_gain_db(level_db: f64, (threshold, ratio, knee): (f64, f64, f64)) -> f64 {
    let over = level_db - threshold;
    if 2.0 * over < -knee {
        0.0
    } else if knee > 0.0 && 2.0 * over.abs() <= knee {
        (1.0 / ratio - 1.0) * (over + knee / 2.0) * (over + knee / 2.0) / (2.0 * knee)
    } else {
        threshold + over / ratio - level_db
    }
}

#[test]
fn the_static_curve_matches_its_definition() {
    for knee in [0.0_f32, 12.0] {
        for ratio in [1.5_f32, 4.0, 20.0] {
            for step in 0..13_i8 {
                let level_db = -36.0 + 2.0 * f64::from(step);
                let mut compressor = Compressor::new(CompressorSettings {
                    knee_db: knee,
                    ..CompressorSettings::new(-24.0, ratio, 1.0, 20.0)
                });
                let found = steady_gain_db(&mut compressor, level_db);
                let expected =
                    compressor_gain_db(level_db, (-24.0, f64::from(ratio), f64::from(knee)));
                assert!(
                    (found - expected).abs() <= 0.01,
                    "knee {knee} dB, ratio {ratio}, level {level_db} dB: {found:.4} dB, not \
                     {expected:.4} dB"
                );
            }
        }
    }
}

#[test]
fn the_knee_joins_both_segments_without_a_step() {
    let gain_at = |level_db: f64| {
        let mut compressor = Compressor::new(CompressorSettings {
            knee_db: 12.0,
            ..CompressorSettings::new(-24.0, 4.0, 1.0, 20.0)
        });
        steady_gain_db(&mut compressor, level_db)
    };
    for edge in [-30.0, -18.0] {
        let gains: Vec<f64> = (-2..=2_i8)
            .map(|step| gain_at(edge + 0.05 * f64::from(step)))
            .collect();
        let slopes: Vec<f64> = gains.windows(2).map(|pair| pair[1] - pair[0]).collect();
        for pair in slopes.windows(2) {
            assert!(
                (pair[1] - pair[0]).abs() <= 1.0e-3,
                "the slope steps from {} to {} dB per 0.05 dB at {edge} dB",
                pair[0],
                pair[1]
            );
        }
    }
}

#[test]
fn makeup_gain_is_applied_after_reduction() {
    let with_makeup = |makeup_db: f32, level_db: f64| {
        let mut compressor = Compressor::new(CompressorSettings {
            makeup_db,
            ..CompressorSettings::new(-24.0, 4.0, 1.0, 20.0)
        });
        steady_gain_db(&mut compressor, level_db)
    };
    for level_db in [-40.0, -12.0] {
        let plain = with_makeup(0.0, level_db);
        for makeup_db in [6.0_f32, -9.0] {
            let found = with_makeup(makeup_db, level_db);
            assert!(
                (found - (plain + f64::from(makeup_db))).abs() <= 0.001,
                "{makeup_db} dB of makeup at {level_db} dB gives {found:.4} dB over {plain:.4} dB"
            );
        }
    }
}

#[test]
fn an_rms_detector_reads_a_sine_3_db_below_its_peak() {
    let settings = |detector| CompressorSettings {
        detector,
        ..CompressorSettings::new(-40.0, 2.0, 100.0, 100.0)
    };
    let reduction_db = |detector| {
        let mut compressor = Compressor::new(settings(detector));
        compressor.prepare(RATE, 4_096);
        let input = tone(1_000.0, 0.5, RATE as usize * 4);
        let output = mono(&mut compressor, &input);
        let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
        let tail = input.len() - 4_800..;
        20.0 * libm::log10(f64::from(peak(&output[tail.clone()])) / f64::from(peak(&input[tail])))
    };
    let level_db = |reduction_db: f64| -40.0 - reduction_db / (1.0 - 1.0 / 2.0);
    let rms = level_db(reduction_db(Detector::Rms));
    let expected = 20.0 * libm::log10(0.5) - 10.0 * libm::log10(2.0);
    assert!(
        (rms - expected).abs() <= 0.05,
        "the RMS detector reads {rms:.3} dB for a sine of {expected:.3} dB RMS"
    );
}

#[test]
fn a_detector_filter_makes_a_band_trigger_reduction() {
    let filtered = || {
        let mut compressor = Compressor::new(CompressorSettings {
            detector_filter: Some(DetectorFilter {
                kind: BiquadKind::HighPass,
                frequency_hz: 3_000.0,
                q: 0.707,
            }),
            ..CompressorSettings::new(-30.0, 8.0, 1.0, 50.0)
        });
        compressor.prepare(RATE, 4_096);
        compressor
    };
    let low = tone(200.0, 0.25, 9_600);
    let high = tone(6_000.0, 0.25, 9_600);
    assert!(
        same_bits(&mono(&mut filtered(), &low), &low),
        "a 200 Hz tone under the detector's band passes untouched"
    );
    let compressed = mono(&mut filtered(), &high);
    let peak = compressed[4_800..]
        .iter()
        .fold(0.0_f32, |peak, x| peak.max(x.abs()));
    assert!(
        peak < 0.125,
        "a 6 kHz tone is compressed to a peak of {peak}"
    );
}

#[test]
fn the_expander_curve_matches_its_definition() {
    for (ratio, range) in [(1.5_f32, 96.0_f32), (2.0, 96.0), (4.0, 20.0)] {
        for step in 0..9_i8 {
            let level_db = -60.0 + 5.0 * f64::from(step);
            let mut expander = Expander::new(ExpanderSettings {
                range_db: range,
                ..ExpanderSettings::new(-40.0, ratio, 1.0, 20.0)
            });
            let found = steady_gain_db(&mut expander, level_db);
            let under = -40.0 - level_db;
            let expected = if under <= 0.0 {
                0.0
            } else {
                -(under * (f64::from(ratio) - 1.0)).min(f64::from(range))
            };
            assert!(
                (found - expected).abs() <= 0.01,
                "ratio {ratio}, range {range} dB, level {level_db} dB: {found:.4} dB, not \
                 {expected:.4} dB"
            );
        }
    }
}

fn gate_gain(hold_ms: f32, lookahead_ms: f32, sounding: usize, frames: usize) -> Vec<f32> {
    let mut gate = Expander::new(ExpanderSettings {
        hold_ms,
        lookahead_ms,
        ..ExpanderSettings::new(-30.0, 100.0, 1.0, 20.0)
    })
    .keyed();
    gate.prepare(RATE, frames);
    let program = [vec![1.0_f32; frames], vec![1.0_f32; frames]];
    let mut key = [vec![0.0_f32; frames], vec![0.0_f32; frames]];
    for plane in &mut key {
        plane[..sounding].fill(0.5);
    }
    let [gain, _] = program_then_key_in_blocks(&mut gate, &[&program, &key], 512);
    gain
}

fn first_fall(gain: &[f32], from: usize) -> usize {
    from + gain[from..]
        .windows(2)
        .position(|pair| pair[1] < pair[0])
        .expect("the gate closes")
        + 1
}

#[test]
fn a_gate_holds_for_its_hold_time_before_releasing() {
    let sounding = 4_800;
    let without_hold = first_fall(&gate_gain(0.0, 0.0, sounding, 24_000), sounding);
    for (hold_ms, hold_samples) in [(5.0_f32, 240_usize), (50.0, 2_400)] {
        let gain = gate_gain(hold_ms, 0.0, sounding, 24_000);
        let released = first_fall(&gain, sounding);
        assert_eq!(
            released - without_hold,
            hold_samples,
            "a hold of {hold_ms} ms releases that many samples later"
        );
        let held = &gain[without_hold - 1..released];
        assert!(
            held.iter().all(|gain| gain.to_bits() == held[0].to_bits()),
            "the gain does not move while held"
        );
    }
}

#[test]
fn lookahead_opens_the_gate_before_the_transient() {
    let transient_at = 4_800;
    let through_a_gate = |lookahead_ms: f32| {
        let mut gate = Expander::new(ExpanderSettings {
            lookahead_ms,
            ..ExpanderSettings::new(-30.0, 100.0, 1.0, 20.0)
        });
        gate.prepare(RATE, 9_600);
        let mut input = vec![0.0_f32; 9_600];
        input[transient_at..].fill(0.5);
        let delay = gate.latency_samples() as usize;
        mono(&mut gate, &input)[transient_at + delay]
    };
    let ahead = through_a_gate(10.0);
    assert!(
        (0.4995..=0.5).contains(&ahead),
        "with a lookahead the first transient sample is {ahead}"
    );
    let late = through_a_gate(0.0);
    assert!(late < 0.05, "without one it is {late}");
}

#[test]
fn a_delay_repeats_at_its_time_with_its_feedback() {
    let (feedback, mix) = (0.5_f32, 0.25_f32);
    let mut delay = Delay::new(10.0, feedback, mix);
    delay.prepare(RATE, 512);
    let length = 480;
    let mut input = vec![0.0_f32; length * 8];
    input[0] = 1.0;
    input[7] = -0.375;
    let output = mono(&mut delay, &input);
    let mut line = vec![0.0_f32; length];
    let expected: Vec<f32> = input
        .iter()
        .enumerate()
        .map(|(index, &sample)| {
            let delayed = line[index % length];
            line[index % length] = sample + feedback * delayed;
            sample * (1.0 - mix) + delayed * mix
        })
        .collect();
    assert!(
        same_bits(&output, &expected),
        "the delay follows its recurrence"
    );
    assert_eq!(output[length].to_bits(), 0.25_f32.to_bits());
    assert_eq!(output[length * 3].to_bits(), 0.062_5_f32.to_bits());
    assert_eq!(output[length + 1].to_bits(), 0.0_f32.to_bits());
    assert_eq!(delay.latency_samples(), 0);
}

#[test]
fn a_matrix_applies_its_four_gains() {
    let left: Vec<f32> = (0..64_u8)
        .map(|index| f32::from(index) / 64.0 - 0.25)
        .collect();
    let right: Vec<f32> = (0..64_u8)
        .map(|index| 0.5 - f32::from(index) / 128.0)
        .collect();
    let pair = [left.clone(), right.clone()];
    let through = |matrix: Matrix| {
        let mut matrix = matrix;
        matrix.prepare(RATE, 64);
        program_then_key_in_blocks(&mut matrix, &[&pair], 64)
    };
    let cases: [(&str, [f32; 2], [f32; 2]); 5] = [
        ("identity", [1.0, 0.0], [0.0, 1.0]),
        ("swap", [0.0, 1.0], [1.0, 0.0]),
        ("mono", [0.5, 0.5], [0.5, 0.5]),
        ("side only", [0.5, -0.5], [-0.5, 0.5]),
        ("polarity", [-1.0, 0.0], [0.0, -1.0]),
    ];
    for (name, left_gains, right_gains) in cases {
        let row = |gains: [f32; 2]| -> Vec<f32> {
            left.iter()
                .zip(&right)
                .map(|(&l, &r)| gains[0] * l + gains[1] * r)
                .collect()
        };
        let output = through(Matrix::new(left_gains, right_gains));
        assert!(
            same_bits(&output[0], &row(left_gains)) && same_bits(&output[1], &row(right_gains)),
            "{name}"
        );
    }
    let identity = through(Matrix::new([1.0, 0.0], [0.0, 1.0]));
    assert!(same_bits(&identity[0], &left) && same_bits(&identity[1], &right));
}

#[test]
fn a_matrix_in_a_mono_mix_is_the_fold_of_its_stereo_result() {
    let input: Vec<f32> = (0..64_u8)
        .map(|index| f32::from(index) / 64.0 - 0.5)
        .collect();
    for (left, right) in [
        ([1.0_f32, 0.0_f32], [0.0_f32, 1.0_f32]),
        ([0.5, 0.25], [-0.25, 2.0]),
        ([0.5, -0.5], [-0.5, 0.5]),
    ] {
        let mut matrix = Matrix::new(left, right);
        matrix.prepare(RATE, 64);
        let pair = [input.clone(), input.clone()];
        let stereo = program_then_key_in_blocks(&mut matrix, &[&pair], 64);
        let folded: Vec<f32> = stereo[0]
            .iter()
            .zip(&stereo[1])
            .map(|(l, r)| (l + r) * 0.5)
            .collect();
        let single = mono(&mut matrix, &input);
        let unsigned_zeros =
            |samples: &[f32]| -> Vec<f32> { samples.iter().map(|sample| sample + 0.0).collect() };
        assert!(
            same_bits(&unsigned_zeros(&single), &unsigned_zeros(&folded)),
            "{left:?} over {right:?} in one channel"
        );
    }
}

type Make = fn() -> Box<dyn Processor>;

const NEW_PROCESSORS: [(&str, Make, bool); 5] = [
    (
        "a soft-knee RMS compressor with a detector filter",
        || {
            Box::new(Compressor::new(CompressorSettings {
                knee_db: 6.0,
                makeup_db: 3.0,
                lookahead_ms: 2.0,
                detector: Detector::Rms,
                detector_filter: Some(DetectorFilter {
                    kind: BiquadKind::BandPass,
                    frequency_hz: 2_000.0,
                    q: 1.0,
                }),
                ..CompressorSettings::new(-30.0, 4.0, 2.0, 40.0)
            }))
        },
        false,
    ),
    (
        "an expander",
        || {
            Box::new(Expander::new(ExpanderSettings {
                range_db: 40.0,
                hold_ms: 2.0,
                lookahead_ms: 1.0,
                detector_filter: Some(DetectorFilter {
                    kind: BiquadKind::HighPass,
                    frequency_hz: 200.0,
                    q: 0.707,
                }),
                ..ExpanderSettings::new(-20.0, 3.0, 1.0, 30.0)
            }))
        },
        false,
    ),
    (
        "a keyed expander",
        || Box::new(Expander::new(ExpanderSettings::new(-20.0, 3.0, 1.0, 30.0)).keyed()),
        true,
    ),
    ("a delay", || Box::new(Delay::new(7.0, 0.6, 0.4)), false),
    (
        "a matrix",
        || Box::new(Matrix::new([0.75, -0.25], [0.5, 1.5])),
        false,
    ),
];

fn played(
    make: Make,
    keyed: bool,
    rate: u32,
    input: &[Vec<f32>; 2],
    block: usize,
) -> [Vec<f32>; 2] {
    let mut processor = make();
    processor.prepare(rate, block);
    if keyed {
        let key = [noise(input[0].len(), 31), noise(input[0].len(), 32)];
        program_then_key_in_blocks(processor.as_mut(), &[input, &key], block)
    } else {
        program_then_key_in_blocks(processor.as_mut(), &[input], block)
    }
}

#[test]
fn each_new_processor_is_the_same_in_any_block_size() {
    let input = [noise(3_000, 21), noise(3_000, 22)];
    for (name, make, keyed) in NEW_PROCESSORS {
        let whole = played(make, keyed, RATE, &input, 3_000);
        for block in [1, 31, 256] {
            let pieces = played(make, keyed, RATE, &input, block);
            assert!(
                same_bits(&pieces[0], &whole[0]) && same_bits(&pieces[1], &whole[1]),
                "{name} in blocks of {block}"
            );
        }
        assert!(
            whole[0].iter().any(|&sample| sample != 0.0),
            "{name} sounds"
        );
    }
}

#[test]
fn each_new_processor_prepares_at_every_project_rate() {
    for rate in [8_000, 44_100, 48_000, 96_000] {
        let input = [noise(rate as usize / 4, 5), noise(rate as usize / 4, 6)];
        for (name, make, keyed) in NEW_PROCESSORS {
            let output = played(make, keyed, rate, &input, 512);
            assert!(
                output.iter().flatten().all(|sample| sample.is_finite()),
                "{name} at {rate} Hz"
            );
        }
    }
}

#[test]
fn each_new_processor_counts_a_non_finite_sample_as_silence() {
    let clean = [noise(2_000, 41), noise(2_000, 42)];
    for (name, make, keyed) in NEW_PROCESSORS {
        let mut silenced = clean.clone();
        let mut poisoned = clean.clone();
        for (index, bad) in [
            (100, f32::NAN),
            (700, f32::INFINITY),
            (701, f32::NEG_INFINITY),
        ] {
            silenced[0][index] = 0.0;
            poisoned[0][index] = bad;
        }
        let expected = played(make, keyed, RATE, &silenced, 128);
        let output = played(make, keyed, RATE, &poisoned, 128);
        assert!(
            same_bits(&output[0], &expected[0]) && same_bits(&output[1], &expected[1]),
            "{name}"
        );
    }
}

#[test]
fn each_new_processor_saves_loads_and_resets_its_history() {
    let input = [noise(4_000, 51), noise(4_000, 52)];
    let key = [noise(4_000, 53), noise(4_000, 54)];
    let halves = |pair: &[Vec<f32>; 2], range: std::ops::Range<usize>| {
        [pair[0][range.clone()].to_vec(), pair[1][range].to_vec()]
    };
    for (name, make, keyed) in NEW_PROCESSORS {
        let run = |processor: &mut dyn Processor, range: std::ops::Range<usize>| {
            let program = halves(&input, range.clone());
            let key = halves(&key, range);
            if keyed {
                program_then_key_in_blocks(processor, &[&program, &key], 128)
            } else {
                program_then_key_in_blocks(processor, &[&program], 128)
            }
        };
        let mut whole = make();
        whole.prepare(RATE, 128);
        let first = run(whole.as_mut(), 0..2_000);
        let state = whole.save_state();
        let second = run(whole.as_mut(), 2_000..4_000);

        let mut resumed = make();
        resumed.prepare(RATE, 128);
        resumed.load_state(&state).expect("its own state");
        let continued = run(resumed.as_mut(), 2_000..4_000);
        assert!(
            same_bits(&continued[0], &second[0]) && same_bits(&continued[1], &second[1]),
            "{name} continues from a saved state"
        );

        whole.reset();
        let again = run(whole.as_mut(), 0..2_000);
        assert!(
            same_bits(&again[0], &first[0]) && same_bits(&again[1], &first[1]),
            "{name} starts over after a reset"
        );
        if !state.as_bytes().is_empty() {
            let mut truncated = state.as_bytes().to_vec();
            truncated.pop();
            assert_eq!(
                resumed.load_state(&StateBlob::new(truncated)),
                Err(StateError::Mismatch),
                "{name} refuses a truncated state"
            );
        }
    }
}

#[test]
fn a_keyed_expander_follows_its_key_not_its_program() {
    let gain = gate_gain(0.0, 0.0, 4_800, 24_000);
    assert!(gain[4_000] > 0.99, "open while the key sounds");
    assert!(gain[23_999] < 0.01, "closed after the key stops");
}
