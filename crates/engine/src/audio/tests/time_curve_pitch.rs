use alpha2_model::Extrapolation;

use super::time_curves::{
    SECOND, bend, fade_samples, lines, mixed_clip_over, plane_of, position_plane, same_bits,
    time_key,
};
use super::*;

pub(super) fn ramp(from: f32, to: f32) -> (TimeMap, i64) {
    let third = 80_000.0;
    #[allow(clippy::cast_possible_truncation)]
    let source_end = (f64::from(from + to) * 120_000.0) as i64;
    let map = TimeMap::Curve {
        keyframes: vec![
            time_key(0, 0, bend(from * third, -to * third)),
            time_key(2 * SECOND, source_end, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Linear,
    };
    (map, source_end + SECOND / 10)
}

fn ramped(from: f32, to: f32, preserve_pitch: bool, pitch_cents: f32) -> EngineProject {
    let (map, source_end) = ramp(from, to);
    let mut clip = mapped_clip(&map, 2 * SECOND, source_end);
    clip.audio.preserve_pitch = preserve_pitch;
    clip.audio.pitch_cents = pitch_cents;
    rate_project(RATE, vec![clip])
}

fn windows(output: &[f32]) -> impl Iterator<Item = (f64, f64)> + '_ {
    let window = RATE as usize / 4;
    (0..output.len() / window).map(move |index| {
        #[allow(clippy::cast_precision_loss)]
        let middle = (index as f64 + 0.5) * 0.25;
        (
            middle,
            stretched::frequency(&output[index * window..(index + 1) * window]),
        )
    })
}

#[test]
fn a_preserved_ramp_keeps_its_pitch() {
    let source = stretched::sine(3);
    let total = RATE as usize * 2;
    let output = render_all(&ramped(0.5, 2.0, true, 0.0), &source, total, 512);
    for (middle, heard) in windows(&output) {
        assert!(
            (heard - 440.0).abs() < 440.0 * 0.005,
            "around {middle} s: {heard} Hz"
        );
    }
}

#[test]
fn a_preserved_clip_keeps_picture_alignment_on_a_curve() {
    let click = RATE as usize * 6 / 5;
    let source = Plane(AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::MONO,
        channels: vec![impulse_at(click, RATE as usize * 3).0.channels[0].clone()],
    });
    let total = RATE as usize * 2;
    let output = render_all(&ramped(0.5, 2.0, true, 0.0), &source, total, 512);
    let (mut weight, mut moment) = (0.0_f64, 0.0_f64);
    for (index, sample) in output.iter().enumerate() {
        let energy = f64::from(*sample) * f64::from(*sample);
        weight += energy;
        #[allow(clippy::cast_precision_loss)]
        {
            moment += energy * index as f64;
        }
    }
    let centroid = moment / weight;
    let shown = (-0.5 + libm::sqrt(0.25 + 4.0 * 0.375 * 1.2)) / 0.75;
    let expected = shown * f64::from(RATE);
    assert!(
        (centroid - expected).abs() <= f64::from(RATE) * 0.010 + 2.0,
        "at {centroid}, expected {expected}"
    );
}

#[test]
fn blocks_and_seeks_give_a_preserved_curve_the_same_samples() {
    let plane = distinct_plane();
    let total = RATE as usize * 3 / 4;
    for (preserve_pitch, pitch_cents) in [(true, 0.0), (true, 300.0), (false, -500.0)] {
        let mut clip = mixed_clip_over(SECOND / 2);
        clip.audio.preserve_pitch = preserve_pitch;
        clip.audio.pitch_cents = pitch_cents;
        let snapshot = rate_project(RATE, vec![clip]);
        let straight = render_all(&snapshot, &plane, total, 512);
        assert!(straight.iter().any(|sample| *sample != 0.0));
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % bound as u64).expect("small")
        };
        for _ in 0..8 {
            let frames = 1 + below(512);
            let at = below(total - frames);
            renderer
                .render(
                    &snapshot,
                    i64::try_from(at).expect("small"),
                    frames,
                    &plane,
                    TransportState::Playing,
                )
                .expect("render");
            assert!(
                same_bits(&renderer.channel(0)[..frames], &straight[at..at + frames]),
                "{preserve_pitch} {pitch_cents}: {frames} samples at {at}"
            );
        }
    }
}

#[test]
fn needs_cover_a_preserved_curve_read() {
    let plane = distinct_plane();
    let total = i64::from(RATE) * 3 / 4;
    for (preserve_pitch, pitch_cents) in [(true, 0.0), (true, 300.0), (false, -500.0)] {
        let mut clip = mixed_clip_over(SECOND / 2);
        clip.audio.preserve_pitch = preserve_pitch;
        clip.audio.pitch_cents = pitch_cents;
        let snapshot = rate_project(RATE, vec![clip]);
        let mut start = 0;
        while start < total {
            let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
            let needs = renderer.audio_needs(&snapshot, start, 512).expect("needs");
            let within = stretched::Within {
                plane: &plane,
                needs,
            };
            let status = renderer
                .render(&snapshot, start, 512, &within, TransportState::Playing)
                .expect("render");
            assert!(
                status.is_complete(),
                "{preserve_pitch} {pitch_cents}: from {start}"
            );
            start += 7_001;
        }
    }
}

#[test]
fn each_stretch_restarts_its_grains() {
    let source = position_plane();
    let half = SECOND / 2;
    let top = SECOND * 3 / 8;
    let mut clip = mapped_clip(
        &lines(&[(0, 0), (half, top), (2 * half, 0)], Extrapolation::Hold),
        2 * half,
        top + SECOND / 10,
    );
    clip.audio.preserve_pitch = true;
    let total = RATE as usize;
    let output = render_all(&rate_project(RATE, vec![clip]), &source, total, 512);
    let (turn, fade) = (total / 2, fade_samples());
    #[allow(clippy::cast_precision_loss)]
    let shown = |sample: usize| {
        let from_turn = sample.abs_diff(turn) as f32;
        (turn as f32 - from_turn) * 0.75 / RAMP_SAMPLES as f32
    };
    #[allow(clippy::cast_precision_loss)]
    let slack = (RATE as f32 * 0.010 + 64.0) / RAMP_SAMPLES as f32;
    for sample in (2_048..total - 2_048).step_by(97) {
        if sample.abs_diff(turn) < fade {
            continue;
        }
        assert!(
            (output[sample] - shown(sample)).abs() <= slack,
            "sample {sample}: {} for {}",
            output[sample],
            shown(sample)
        );
    }
    #[allow(clippy::cast_precision_loss)]
    let least = 0.5 / fade as f32;
    for sample in [turn - 1, turn] {
        assert!(
            output[sample] <= (shown(sample) + slack) * least,
            "sample {sample}: {}",
            output[sample]
        );
    }
}

#[test]
fn a_hold_inside_a_preserved_stretch_is_silent() {
    let source = plane_of(vec![1.0; RATE as usize]);
    let fifth = SECOND / 5;
    let mut held = lines(
        &[
            (0, fifth),
            (fifth, 2 * fifth),
            (2 * fifth, 2 * fifth),
            (3 * fifth, 3 * fifth),
        ],
        Extrapolation::Hold,
    );
    let TimeMap::Curve { keyframes, .. } = &mut held else {
        panic!("a curve");
    };
    keyframes[1].interpolation = Interpolation::Hold;
    let mut clip = mapped_clip(&held, 3 * fifth, 4 * fifth);
    clip.audio.preserve_pitch = true;
    let total = RATE as usize * 3 / 5;
    let output = render_all(&rate_project(RATE, vec![clip]), &source, total, 512);
    let (stops, starts, fade) = (RATE as usize / 5, RATE as usize * 2 / 5, fade_samples());
    assert!(output[stops..starts].iter().all(|sample| *sample == 0.0));
    for moving in [0..stops - fade, starts + fade..total] {
        assert!(
            output[moving.clone()]
                .iter()
                .all(|sample| (sample - 1.0).abs() < 1e-4),
            "{moving:?}"
        );
    }
    for offset in 0..fade {
        #[allow(clippy::cast_precision_loss)]
        let gain = (offset as f32 + 0.5) / fade as f32;
        assert!((output[stops - 1 - offset] - gain).abs() < 1e-4, "{offset}");
        assert!((output[starts + offset] - gain).abs() < 1e-4, "{offset}");
    }
}

#[test]
fn preserved_curve_clips_count_against_the_effect_budget() {
    let clip = |preserve_pitch, pitch_cents| {
        let (map, source_end) = ramp(0.5, 1.5);
        let mut clip = mapped_clip(&map, 2 * SECOND, source_end);
        clip.audio.preserve_pitch = preserve_pitch;
        clip.audio.pitch_cents = pitch_cents;
        clip
    };
    let load = |clip| project(vec![track("a1", vec![clip])], vec!["tone"]).audio_effect_load();
    assert_eq!(load(clip(true, 0.0)).effects, 1);
    assert_eq!(load(clip(true, 0.0)).delay_ticks, 0);
    assert_eq!(load(clip(false, 100.0)).effects, 1);
    assert_eq!(load(clip(true, 100.0)).effects, 1);
    assert_eq!(load(clip(false, 0.0)).effects, 0);
}

#[test]
fn a_shifted_ramp_moves_by_its_cents() {
    let source = stretched::sine(3);
    let total = RATE as usize * 2;
    let ratio = libm::exp2(700.0 / 1_200.0);
    let kept = render_all(&ramped(0.5, 1.5, true, 700.0), &source, total, 512);
    for (middle, heard) in windows(&kept) {
        let expected = 440.0 * ratio;
        assert!(
            (heard - expected).abs() < expected * 0.01,
            "kept, around {middle} s: {heard} Hz, expected {expected}"
        );
    }
    let moved = render_all(&ramped(0.5, 1.5, false, 700.0), &source, total, 512);
    for (middle, heard) in windows(&moved) {
        let expected = 440.0 * ratio * (0.5 + middle / 2.0);
        assert!(
            (heard - expected).abs() < expected * 0.01,
            "moved, around {middle} s: {heard} Hz, expected {expected}"
        );
    }
}
