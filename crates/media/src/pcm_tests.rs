use serde_json::Value;

use crate::{PcmSampleFormat, pcm_integer};

fn corpus() -> Value {
    serde_json::from_str(include_str!("../../../tests/cases/pcm-integer-corpus.json"))
        .expect("PCM corpus is JSON")
}

#[expect(clippy::float_cmp, reason = "a tie is exactly half a step")]
fn round_half_even(value: f64) -> f64 {
    let floor = value.floor();
    let above = value - floor;
    if above > 0.5 || (above == 0.5 && floor.rem_euclid(2.0) != 0.0) {
        floor + 1.0
    } else {
        floor
    }
}

fn reference(sample: f32, bits: u32) -> i64 {
    if sample.is_nan() {
        return 0;
    }
    let full_scale = 2.0_f64.powi(i32::try_from(bits).unwrap() - 1);
    let rounded = round_half_even(f64::from(sample) * full_scale);
    #[expect(clippy::cast_possible_truncation, reason = "clamped to 32 bits")]
    let integer = rounded.clamp(-full_scale, full_scale - 1.0) as i64;
    integer
}

fn sample_of(case: &Value) -> f32 {
    let bits = u32::from_str_radix(case["sampleBits"].as_str().expect("hex bits"), 16)
        .expect("32-bit hex");
    f32::from_bits(bits)
}

#[test]
fn integer_pcm_rounds_to_nearest_even_and_clips() {
    for bits in [16_u32, 24] {
        let full_scale = f64::from(1_u32 << (bits - 1));
        let mut samples = vec![
            0.0_f32,
            -0.0,
            1.0,
            -1.0,
            1.5,
            -1.5,
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::MIN_POSITIVE,
            0.999_999_94,
            -0.999_999_94,
        ];
        for step in -5_i32..=5 {
            for half in [0.0, 0.5] {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "exact in f32 at these sizes"
                )]
                let at = ((f64::from(step) + half) / full_scale) as f32;
                samples.extend([at, 1.0 - at, at - 1.0]);
            }
        }
        for sample in samples {
            assert_eq!(
                i64::from(pcm_integer(sample, bits)),
                reference(sample, bits),
                "{sample:e} at {bits} bits"
            );
        }
    }
    assert_eq!(pcm_integer(0.5 / 32_768.0, 16), 0);
    assert_eq!(pcm_integer(1.5 / 32_768.0, 16), 2);
    assert_eq!(pcm_integer(2.5 / 32_768.0, 16), 2);
    assert_eq!(pcm_integer(-0.5 / 32_768.0, 16), 0);
    assert_eq!(pcm_integer(-1.5 / 32_768.0, 16), -2);
    assert_eq!(pcm_integer(1.0, 16), 32_767);
    assert_eq!(pcm_integer(-1.0, 16), -32_768);
    assert_eq!(pcm_integer(2.0, 24), 8_388_607);
    assert_eq!(pcm_integer(-2.0, 24), -8_388_608);
    assert_eq!(pcm_integer(f32::NAN, 24), 0);
}

#[test]
fn the_conversion_matches_the_shared_corpus() {
    let corpus = corpus();
    let cases = corpus["cases"].as_array().expect("cases");
    assert_ne!(cases.len(), 0);
    for case in cases {
        let sample = sample_of(case);
        for (bits, key) in [(16_u32, "s16"), (24, "s24")] {
            let expected = case[key].as_i64().expect("integer");
            assert_eq!(i64::from(pcm_integer(sample, bits)), expected, "{case}");
            assert_eq!(reference(sample, bits), expected, "{case}");
        }
    }
}

#[test]
fn samples_interleave_in_the_plane_order_given() {
    let left = [0.25_f32, -1.0];
    let right = [1.0_f32, 0.5 / 32_768.0];
    let planes: [&[f32]; 2] = [&left, &right];

    let mut float = Vec::new();
    PcmSampleFormat::F32.interleave(&planes, &[0, 1], 2, &mut float);
    let expected: Vec<u8> = [0.25_f32, 1.0, -1.0, 0.5 / 32_768.0]
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    assert_eq!(float, expected);

    let mut sixteen = Vec::new();
    PcmSampleFormat::S16.interleave(&planes, &[1, 0], 2, &mut sixteen);
    let expected: Vec<u8> = [32_767_i16, 8_192, 0, -32_768]
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    assert_eq!(sixteen, expected);

    let mut twenty_four = vec![0xee];
    PcmSampleFormat::S24.interleave(&planes, &[0], 2, &mut twenty_four);
    assert_eq!(
        twenty_four,
        [0xee, 0x00, 0x00, 0x20, 0x00, 0x00, 0x80],
        "appended after what the buffer held, three bytes a sample"
    );
    for format in [
        PcmSampleFormat::F32,
        PcmSampleFormat::S24,
        PcmSampleFormat::S16,
    ] {
        assert_eq!(usize::from(format.bits()), format.bytes() * 8);
    }
}
