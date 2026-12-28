//! Fixture and behavioral tests for `alpha2.denoise` in both `fast` and `high` modes.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::Path;

use alpha2_plugin_abi::records::Record;
use alpha2_plugin_abi::status;
use alpha2_plugin_denoise::alpha2_plugin_v1;
use alpha2_plugin_sdk::testing::Instance;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 480;

fn resources_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources")
}

fn high_resources() -> HashMap<String, Vec<u8>> {
    let dir = resources_dir();
    ["enc.onnx", "erb_dec.onnx", "df_dec.onnx"]
        .into_iter()
        .map(|name| {
            let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
            (name.to_owned(), bytes)
        })
        .collect()
}

fn make_context(params: &Value) -> String {
    json!({
        "range": { "start": 0, "end": 1_200_000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source",
        "video": null,
        "audio": { "rate": RATE, "channels": "source", "block_frames": BLOCK_FRAMES },
        "frame_rate": null,
        "params": params
    })
    .to_string()
}

fn run_plugin(
    params: &Value,
    resources: HashMap<String, Vec<u8>>,
    channels: u32,
    planes: &[Vec<f32>],
    start_sample: i64,
) -> (Vec<Vec<f32>>, Vec<i64>) {
    assert_eq!(planes.len(), channels as usize);
    let total_frames = planes[0].len();
    assert!(planes.iter().all(|p| p.len() == total_frames));

    // SAFETY: alpha2_plugin_v1 returns the crate's static function table.
    let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), resources) };
    let begin_status = plugin.begin(&make_context(params));
    assert_eq!(
        begin_status,
        status::OK,
        "begin failed: {:?}",
        plugin.take().failure
    );
    assert_eq!(plugin.pass(0, 0), status::OK);

    let mut offset = 0;
    let mut planar_in = Vec::new();
    while offset < total_frames {
        let count = (total_frames - offset).min(BLOCK_FRAMES);
        planar_in.clear();
        for plane in planes {
            planar_in.extend_from_slice(&plane[offset..offset + count]);
        }
        let sample_pos = start_sample + i64::try_from(offset).expect("offset");
        let tick = sample_pos * 120_000 / i64::from(RATE);
        let rc = plugin.audio(
            tick,
            sample_pos,
            u32::try_from(count).expect("count"),
            RATE,
            channels,
            &planar_in,
        );
        assert_eq!(rc, status::OK, "audio failed: {:?}", plugin.take().failure);
        offset += count;
    }

    let end_rc = plugin.end();
    assert_eq!(
        end_rc,
        status::OK,
        "end failed: {:?}",
        plugin.take().failure
    );

    let taken = plugin.take();
    assert!(taken.failure.is_none(), "failure: {:?}", taken.failure);

    let mut out_planes = vec![Vec::new(); channels as usize];
    let mut starts = Vec::new();
    let mut expected_next = start_sample;
    for record in taken.records {
        let Record::AudioBlock {
            output,
            start_sample: block_start,
            frames,
            rate,
            channels: block_ch,
            samples,
        } = record
        else {
            panic!("unexpected record: {record:?}");
        };
        assert_eq!(output, 0);
        assert_eq!(rate, RATE);
        assert_eq!(block_ch, channels);
        assert_eq!(block_start, expected_next);
        let frames_usize = frames as usize;
        assert_eq!(samples.len(), frames_usize * channels as usize);
        for ch in 0..channels as usize {
            out_planes[ch].extend_from_slice(&samples[ch * frames_usize..(ch + 1) * frames_usize]);
        }
        starts.push(block_start);
        expected_next += i64::from(frames);
    }
    (out_planes, starts)
}

fn load_librivox_48k() -> Vec<f32> {
    let wav_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../silence/tests/fixtures/speech.wav");
    let wav = std::fs::read(&wav_path).expect("speech.wav");
    let pcm16: Vec<f64> = wav[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f64::from(i16::from_le_bytes(*pair)) / 32_768.0)
        .collect();

    let half_taps: usize = 12;
    let out_len = pcm16.len() * 3;
    let mut out = vec![0.0_f32; out_len];
    for (n, dst) in out.iter_mut().enumerate() {
        let base = n / 3;
        let center = f64::from(u32::try_from(n).expect("n")) / 3.0;
        let start = base.saturating_sub(half_taps - 1);
        let end = (base + half_taps).min(pcm16.len() - 1);
        let mut acc = 0.0_f64;
        for (k, &sample) in pcm16.iter().enumerate().take(end + 1).skip(start) {
            let x = center - f64::from(u32::try_from(k).expect("k"));
            let sinc = if x.abs() < 1e-6 {
                1.0
            } else {
                let px = PI * x;
                px.sin() / px
            };
            let win = 0.54 + 0.46 * (PI * x / 12.0).cos();
            acc += sample * sinc * win;
        }
        #[expect(clippy::cast_possible_truncation, reason = "audio sample in [-1, 1]")]
        {
            *dst = acc as f32;
        }
    }
    out
}

fn deterministic_noise(len: usize, rms_target: f64, seed: u64) -> Vec<f32> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u1 =
            (f64::from(u32::try_from(state >> 40).expect("24-bit")) + 0.5) / f64::from(1_u32 << 24);
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u2 =
            (f64::from(u32::try_from(state >> 40).expect("24-bit")) + 0.5) / f64::from(1_u32 << 24);
        let g = (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos();
        #[expect(clippy::cast_possible_truncation, reason = "audio noise sample")]
        out.push((g * rms_target) as f32);
    }
    out
}

struct NoisySpeechFixture {
    clean: Vec<f32>,
    mixed: Vec<f32>,
    silence_ranges: Vec<(usize, usize)>,
    speech_ranges: Vec<(usize, usize)>,
}

fn build_noisy_speech_fixture(duration_secs: usize) -> NoisySpeechFixture {
    let speech = load_librivox_48k();
    let total = duration_secs * RATE as usize;
    let mut clean = vec![0.0_f32; total];
    let mut silence_ranges = Vec::new();
    let mut speech_ranges = Vec::new();

    silence_ranges.push((12_000, 44_000));
    let s1_start = 48_000;
    let s1_end = (48_000 + 168_000).min(total);
    let s1_len = s1_end - s1_start;
    clean[s1_start..s1_end].copy_from_slice(&speech[..s1_len]);
    speech_ranges.push((s1_start, s1_end));

    if total > 264_000 {
        silence_ranges.push((220_000, 260_000));
        let s2_start = 264_000;
        let s2_len = (total - s2_start).min(speech.len() - s1_len);
        clean[s2_start..s2_start + s2_len].copy_from_slice(&speech[s1_len..s1_len + s2_len]);
        speech_ranges.push((s2_start, s2_start + s2_len));
    }

    let background = deterministic_noise(total, 0.025, 0x5EED_D00D_1234_5678);
    let mixed: Vec<f32> = clean
        .iter()
        .zip(&background)
        .map(|(&s, &n)| (s + n).clamp(-1.0, 1.0))
        .collect();

    NoisySpeechFixture {
        clean,
        mixed,
        silence_ranges,
        speech_ranges,
    }
}

fn rms(slice: &[f32]) -> f64 {
    let energy: f64 = slice.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    (energy / f64::from(u32::try_from(slice.len()).expect("len"))).sqrt()
}

fn si_sdr_db(reference: &[f32], estimate: &[f32]) -> f64 {
    let dot: f64 = reference
        .iter()
        .zip(estimate)
        .map(|(&r, &e)| f64::from(r) * f64::from(e))
        .sum();
    let ref_energy: f64 = reference.iter().map(|&r| f64::from(r) * f64::from(r)).sum();
    let alpha = dot / (ref_energy + 1e-12);
    let mut target_e = 0.0_f64;
    let mut err_e = 0.0_f64;
    for (&r, &e) in reference.iter().zip(estimate) {
        let t = alpha * f64::from(r);
        let d = f64::from(e) - t;
        target_e += t * t;
        err_e += d * d;
    }
    10.0 * ((target_e + 1e-12) / (err_e + 1e-12)).log10()
}

#[test]
fn fast_mode_denoises_speech_with_zero_onnx_resources() {
    let fixture = build_noisy_speech_fixture(6);
    let (out, _) = run_plugin(
        &json!({ "quality": "fast", "strength": 1.0 }),
        HashMap::new(),
        1,
        std::slice::from_ref(&fixture.mixed),
        0,
    );
    let denoised = &out[0];
    assert_eq!(denoised.len(), fixture.mixed.len());

    let (sil_start, sil_end) = fixture.silence_ranges[1];
    let in_noise = rms(&fixture.mixed[sil_start..sil_end]);
    let out_noise = rms(&denoised[sil_start..sil_end]);
    let drop_db = 20.0 * (in_noise / out_noise.max(1e-9)).log10();
    assert!(
        drop_db >= 12.0,
        "fast mode noise drop {drop_db:.2} dB < 12 dB (in={in_noise}, out={out_noise})"
    );

    let (sp_start, sp_end) = fixture.speech_ranges[0];
    let clean_rms = rms(&fixture.clean[sp_start..sp_end]);
    let wet_rms = rms(&denoised[sp_start..sp_end]);
    let ratio = wet_rms / clean_rms;
    let in_snr_db = 20.0 * (clean_rms / in_noise.max(1e-9)).log10();
    let out_snr_db = 20.0 * (wet_rms / out_noise.max(1e-9)).log10();
    assert!(
        (0.5..=1.2).contains(&ratio),
        "fast mode did not preserve speech level: ratio={ratio:.3}"
    );
    assert!(
        out_snr_db >= in_snr_db + 10.0,
        "fast mode segmental SNR did not improve by >= 10 dB: {in_snr_db:.2} -> {out_snr_db:.2} dB"
    );
}

#[test]
fn fast_mode_keeps_peaks_of_a_source_above_full_scale() {
    let speech = load_librivox_48k();
    let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
    let gain = 3.0 / peak(&speech);
    let loud: Vec<f32> = speech.iter().map(|sample| sample * gain).collect();
    let (out, _) = run_plugin(
        &json!({ "quality": "fast", "strength": 1.0 }),
        HashMap::new(),
        1,
        std::slice::from_ref(&loud),
        0,
    );
    assert!(peak(&out[0]) > 1.0, "peak {}", peak(&out[0]));
}

#[test]
fn fast_mode_strength_zero_is_bit_identical_and_preserves_odd_lengths() {
    for len in [1_usize, 17, 479, 480, 481, 1_457] {
        let left = deterministic_noise(len, 0.2, 0x1111 + len as u64);
        let right = deterministic_noise(len, 0.2, 0x2222 + len as u64);

        let (out_zero, _) = run_plugin(
            &json!({ "quality": "fast", "strength": 0.0 }),
            HashMap::new(),
            2,
            &[left.clone(), right.clone()],
            1_000,
        );
        assert_eq!(out_zero[0].len(), len);
        assert_eq!(out_zero[1].len(), len);
        for (&a, &b) in left.iter().zip(&out_zero[0]) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        for (&a, &b) in right.iter().zip(&out_zero[1]) {
            assert_eq!(a.to_bits(), b.to_bits());
        }

        let (out_wet, _) = run_plugin(
            &json!({ "quality": "fast", "strength": 1.0, "vad_grace_ms": 120 }),
            HashMap::new(),
            2,
            &[left, right],
            1_000,
        );
        assert_eq!(out_wet[0].len(), len);
        assert_eq!(out_wet[1].len(), len);
    }
}

#[test]
fn fast_mode_zero_sample_av_lag() {
    let speech = load_librivox_48k();
    let clip = speech[..RATE as usize * 2].to_vec();
    let (out, _) = run_plugin(
        &json!({ "quality": "fast", "strength": 1.0 }),
        HashMap::new(),
        1,
        std::slice::from_ref(&clip),
        0,
    );
    let wet = &out[0];
    assert_eq!(wet.len(), clip.len());

    let mut best_lag: isize = 0;
    let mut best_corr = f64::NEG_INFINITY;
    for lag in -600_isize..=600 {
        let mut acc = 0.0_f64;
        for (i, &sample) in clip.iter().enumerate().take(clip.len() - 1_000).skip(1_000) {
            let j = i.checked_add_signed(lag).expect("in range");
            acc += f64::from(sample) * f64::from(wet[j]);
        }
        if acc > best_corr {
            best_corr = acc;
            best_lag = lag;
        }
    }
    assert!(
        best_lag.abs() <= 4,
        "fast mode residual lag {best_lag} samples exceeds tolerance"
    );
}

#[test]
fn high_mode_denoises_multi_chunk_speech_and_respects_attenuation_limit() {
    let fixture = build_noisy_speech_fixture(7);
    let (out_full, _) = run_plugin(
        &json!({ "quality": "high", "strength": 1.0, "attenuation_limit_db": 100 }),
        high_resources(),
        1,
        std::slice::from_ref(&fixture.mixed),
        0,
    );
    let denoised = &out_full[0];
    assert_eq!(denoised.len(), fixture.mixed.len());

    let (sil_start, sil_end) = fixture.silence_ranges[1];
    let in_noise = rms(&fixture.mixed[sil_start..sil_end]);
    let out_noise = rms(&denoised[sil_start..sil_end]);
    let drop_db = 20.0 * (in_noise / out_noise.max(1e-9)).log10();
    assert!(
        drop_db >= 15.0,
        "high mode noise drop {drop_db:.2} dB < 15 dB (in={in_noise}, out={out_noise})"
    );

    let (sp_start, sp_end) = fixture.speech_ranges[0];
    let in_sisdr = si_sdr_db(
        &fixture.clean[sp_start..sp_end],
        &fixture.mixed[sp_start..sp_end],
    );
    let out_sisdr = si_sdr_db(
        &fixture.clean[sp_start..sp_end],
        &denoised[sp_start..sp_end],
    );
    assert!(
        out_sisdr > in_sisdr + 4.0,
        "high mode SI-SDR gain insufficient: in={in_sisdr:.2} dB, out={out_sisdr:.2} dB"
    );

    let (out_limited, _) = run_plugin(
        &json!({ "quality": "high", "strength": 1.0, "attenuation_limit_db": 12 }),
        high_resources(),
        1,
        std::slice::from_ref(&fixture.mixed),
        0,
    );
    let lim_noise = rms(&out_limited[0][sil_start..sil_end]);
    let lim_drop_db = 20.0 * (in_noise / lim_noise.max(1e-9)).log10();
    assert!(
        (6.0..=13.5).contains(&lim_drop_db),
        "attenuation_limit_db=12 produced {lim_drop_db:.2} dB drop (expected ~10-12 dB)"
    );
    assert!(
        drop_db > lim_drop_db + 3.0,
        "uncapped ({drop_db:.2} dB) should attenuate more than 12 dB cap ({lim_drop_db:.2} dB)"
    );
}

#[test]
fn high_mode_chunk_seam_has_no_click_discontinuity() {
    let len = RATE as usize * 6;
    let background = deterministic_noise(len, 0.015, 0xCAFE_BABE_0001);
    let signal: Vec<f32> = (0..len)
        .map(|i| {
            let t = f64::from(u32::try_from(i).expect("i")) / f64::from(RATE);
            let tone = 0.25 * (2.0 * PI * 330.0 * t).sin() + 0.15 * (2.0 * PI * 660.0 * t).sin();
            #[expect(clippy::cast_possible_truncation, reason = "signal clamped to [-1, 1]")]
            {
                (tone + f64::from(background[i])).clamp(-1.0, 1.0) as f32
            }
        })
        .collect();

    let (out, _) = run_plugin(
        &json!({ "quality": "high", "strength": 1.0 }),
        high_resources(),
        1,
        &[signal],
        0,
    );
    let wet = &out[0];
    assert_eq!(wet.len(), len);

    let seam_start = 449 * BLOCK_FRAMES;
    let seam_end = 450 * BLOCK_FRAMES;
    let ref_max_diff = wet[seam_start - 4_800..seam_start - 480]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    let seam_max_diff = wet[seam_start - 64..seam_end + 64]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        seam_max_diff <= ref_max_diff * 2.5 + 0.01,
        "seam click detected: seam_max_diff={seam_max_diff}, ref_max_diff={ref_max_diff}"
    );

    let speech = load_librivox_48k();
    let speech_len = RATE as usize * 6;
    let speech_noise = deterministic_noise(speech_len, 0.015, 0xCAFE_BABE_0002);
    let mixed_speech: Vec<f32> = speech[..speech_len]
        .iter()
        .zip(&speech_noise)
        .map(|(&s, &n)| (s + n).clamp(-1.0, 1.0))
        .collect();
    let (out_sp, _) = run_plugin(
        &json!({ "quality": "high", "strength": 1.0 }),
        high_resources(),
        1,
        &[mixed_speech],
        0,
    );
    let sp_wet = &out_sp[0];
    let sp_ref_diff = sp_wet[seam_start - 9_600..seam_start - 480]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    let sp_seam_diff = sp_wet[seam_start - 64..seam_end + 64]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        sp_seam_diff <= sp_ref_diff * 2.0 + 0.02,
        "speech seam click detected: seam={sp_seam_diff}, ref={sp_ref_diff}"
    );
}

#[test]
fn high_mode_preserves_exact_non_multiple_lengths_and_strength_zero() {
    for len in [1_usize, 100, 479, 481, 480 * 500 + 37] {
        let left = deterministic_noise(len, 0.1, 0x3333 + len as u64);
        let right = deterministic_noise(len, 0.1, 0x4444 + len as u64);
        let (out, _) = run_plugin(
            &json!({ "quality": "high", "strength": 1.0 }),
            high_resources(),
            2,
            &[left.clone(), right.clone()],
            250,
        );
        assert_eq!(out[0].len(), len);
        assert_eq!(out[1].len(), len);

        if len <= 481 {
            let (out_zero, _) = run_plugin(
                &json!({ "quality": "high", "strength": 0.0 }),
                high_resources(),
                2,
                &[left.clone(), right.clone()],
                250,
            );
            for (&a, &b) in left.iter().zip(&out_zero[0]) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
            for (&a, &b) in right.iter().zip(&out_zero[1]) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
        }
    }
}

#[test]
fn mismatched_and_invalid_params_are_refused() {
    let cases = [
        (
            json!({ "quality": "high", "vad_grace_ms": 50 }),
            "vad_grace_ms",
        ),
        (json!({ "vad_grace_ms": 0 }), "vad_grace_ms"),
        (
            json!({ "quality": "fast", "attenuation_limit_db": 20 }),
            "attenuation_limit_db",
        ),
        (json!({ "quality": "ultra" }), "quality"),
        (json!({ "quality": "fast", "strength": 1.5 }), "strength"),
        (
            json!({ "quality": "high", "attenuation_limit_db": 3 }),
            "attenuation_limit_db",
        ),
        (
            json!({ "quality": "fast", "vad_grace_ms": 600 }),
            "vad_grace_ms",
        ),
        (json!({ "quality": "fast", "unknown": 1 }), "unknown"),
    ];

    for (params, expected_key) in cases {
        let resources = if params.get("quality").and_then(Value::as_str) == Some("fast") {
            HashMap::new()
        } else {
            high_resources()
        };
        // SAFETY: alpha2_plugin_v1 returns the crate's static function table.
        let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), resources) };
        let rc = plugin.begin(&make_context(&params));
        assert_eq!(rc, status::FAILED, "expected failure for {params}");
        let msg = plugin.take().failure.expect("failure message");
        assert!(
            msg.contains(expected_key),
            "failure '{msg}' did not name '{expected_key}'"
        );
    }
}

#[test]
fn channels_in_parallel_give_the_same_samples() {
    let speech = load_librivox_48k();
    let length = 6 * RATE as usize;
    let planes: Vec<Vec<f32>> = (0_u8..6)
        .map(|channel| {
            speech
                .iter()
                .cycle()
                .skip(usize::from(channel) * 7_919)
                .take(length)
                .map(|sample| sample * (1.0 - 0.1 * f32::from(channel)))
                .collect()
        })
        .collect();
    let params = json!({ "quality": "high" });
    let (together, _) = run_plugin(&params, high_resources(), 6, &planes, 0);
    for (channel, plane) in planes.iter().enumerate() {
        let (alone, _) = run_plugin(&params, high_resources(), 1, std::slice::from_ref(plane), 0);
        assert!(alone[0] == together[channel], "channel {channel}");
    }
}
