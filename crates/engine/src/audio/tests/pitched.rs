//! Clips that shift their pitch.

use super::stretched::{Within, sine};
use super::*;

const SECOND: i64 = TICKS_PER_SECOND;

fn shifted(time_map: &TimeMap, source_end: i64, preserve_pitch: bool, cents: f32) -> EngineProject {
    let mut clip = mapped_clip(time_map, SECOND, source_end);
    clip.audio.preserve_pitch = preserve_pitch;
    clip.audio.pitch_cents = cents;
    rate_project(RATE, vec![clip])
}

fn fnv1a_of_a_second_in_uneven_blocks_and_a_seek_back(
    snapshot: &EngineProject,
    provider: &Plane,
) -> u64 {
    let mut renderer = AudioRenderer::new(snapshot, 2, 1_024).expect("renderer");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |renderer: &mut AudioRenderer, from: usize, to: usize| {
        let mut position = from;
        for frames in [1_024, 64, 333, 1, 777].into_iter().cycle() {
            if position >= to {
                break;
            }
            let frames = frames.min(to - position);
            let status = renderer
                .render(
                    snapshot,
                    i64::try_from(position).expect("small"),
                    frames,
                    provider,
                    TransportState::Playing,
                )
                .expect("render");
            assert!(status.is_complete());
            for channel in 0..2 {
                for sample in &renderer.channel(channel)[..frames] {
                    for byte in sample.to_bits().to_le_bytes() {
                        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
            }
            position += frames;
        }
    };
    let rate = RATE as usize;
    mix(&mut renderer, 0, rate);
    mix(&mut renderer, rate * 2 / 5, rate * 3 / 5);
    hash
}

#[test]
fn zero_cents_is_the_read_it_was() {
    let recorded = [
        (
            TimeMap::Forward,
            false,
            SECOND * 3 / 2,
            0xeccd_2580_cfec_13c1,
        ),
        (
            TimeMap::Forward,
            false,
            SECOND * 3 / 4,
            0x2f89_e36c_dcc3_b2f5,
        ),
        (TimeMap::Forward, false, SECOND, 0x3688_2c1f_2773_3709),
        (
            TimeMap::Forward,
            true,
            SECOND * 3 / 2,
            0x6f38_8668_a67a_11a9,
        ),
        (
            TimeMap::Forward,
            true,
            SECOND * 3 / 4,
            0x6e6d_ba09_6ea8_740d,
        ),
        (TimeMap::Forward, true, SECOND, 0x3688_2c1f_2773_3709),
        (
            TimeMap::Reverse,
            false,
            SECOND * 3 / 2,
            0xd7e3_2708_de9d_279d,
        ),
        (
            TimeMap::Reverse,
            false,
            SECOND * 3 / 4,
            0xcbee_b5e0_d71b_e455,
        ),
        (TimeMap::Reverse, false, SECOND, 0x1208_a44a_68c1_a169),
        (
            TimeMap::Reverse,
            true,
            SECOND * 3 / 2,
            0x9272_e1e5_0d7a_0f4d,
        ),
        (
            TimeMap::Reverse,
            true,
            SECOND * 3 / 4,
            0x11ab_ea22_8043_dd1d,
        ),
        (TimeMap::Reverse, true, SECOND, 0x1208_a44a_68c1_a169_u64),
    ];
    let plane = distinct_plane();
    for (time_map, preserve_pitch, source_end, expected) in recorded {
        let hash = fnv1a_of_a_second_in_uneven_blocks_and_a_seek_back(
            &shifted(&time_map, source_end, preserve_pitch, 0.0),
            &plane,
        );
        assert_eq!(
            format!("{hash:016x}"),
            format!("{expected:016x}"),
            "{time_map:?}, preserve_pitch {preserve_pitch}, source {source_end}"
        );
    }
}

fn strongest_whole_hertz_within_40_of(expected: f64, samples: &[f32]) -> f64 {
    let goertzel_power = |frequency: f64| {
        let coefficient = 2.0 * libm::cos(std::f64::consts::TAU * frequency / f64::from(RATE));
        let (mut previous, mut before) = (0.0_f64, 0.0_f64);
        for sample in samples {
            let next = f64::from(*sample) + coefficient * previous - before;
            before = previous;
            previous = next;
        }
        previous * previous + before * before - coefficient * previous * before
    };
    let centre = libm::round(expected);
    (-40..=40)
        .map(|step| centre + f64::from(step))
        .map(|frequency| (frequency, goertzel_power(frequency)))
        .fold((0.0, f64::NEG_INFINITY), |best, candidate| {
            if candidate.1 > best.1 {
                candidate
            } else {
                best
            }
        })
        .0
}

fn semitones(count: f64) -> f64 {
    libm::exp2(count / 12.0)
}

fn assert_a_second_of_440_hz_sounds_at(snapshot: &EngineProject, expected: f64, case: &str) {
    let second = RATE as usize;
    let output = render_all(snapshot, &sine(3), second * 3 / 2, 512);
    let found = strongest_whole_hertz_within_40_of(expected, &output[..second]);
    assert!(
        (found - expected).abs() <= expected * 0.005,
        "{case}: {found} Hz, expected {expected} Hz"
    );
    let rms = |samples: &[f32]| {
        let energy: f64 = samples
            .iter()
            .map(|sample| f64::from(*sample) * f64::from(*sample))
            .sum();
        #[expect(
            clippy::cast_precision_loss,
            reason = "a sample count is far below 2^53"
        )]
        libm::sqrt(energy / samples.len() as f64)
    };
    let tenth = second / 10;
    assert!(
        rms(&output[tenth..second - tenth]) > 0.3,
        "{case}: a 0.5 amplitude tone keeps its level"
    );
    assert!(
        rms(&output[..tenth]) > 0.2 && rms(&output[second - tenth..second]) > 0.2,
        "{case}: the clip sounds from its first tenth to its last"
    );
    assert!(
        output[second..].iter().all(|sample| *sample == 0.0),
        "{case}: nothing sounds past the clip's end"
    );
}

fn samples_read(snapshot: &EngineProject) -> usize {
    let source = sine(3);
    let mut renderer = AudioRenderer::new(snapshot, 2, 512).expect("renderer");
    for block in 0..(RATE as usize * 3 / 2).div_ceil(512) {
        renderer
            .render(
                snapshot,
                i64::try_from(block * 512).expect("small"),
                512,
                &source,
                TransportState::Playing,
            )
            .expect("render");
    }
    renderer.samples_read
}

#[test]
fn an_octave_up_doubles_the_frequency_and_keeps_the_length() {
    let pitched = shifted(&TimeMap::Forward, SECOND, false, 1_200.0);
    assert_a_second_of_440_hz_sounds_at(&pitched, 880.0, "an octave up");
    assert_eq!(
        samples_read(&pitched),
        samples_read(&shifted(&TimeMap::Forward, SECOND, false, 0.0)),
        "the clip mixes the samples of its second"
    );
}

#[test]
fn an_octave_down_halves_it() {
    let pitched = shifted(&TimeMap::Forward, SECOND, false, -1_200.0);
    assert_a_second_of_440_hz_sounds_at(&pitched, 220.0, "an octave down");
    assert_eq!(
        samples_read(&pitched),
        samples_read(&shifted(&TimeMap::Forward, SECOND, false, 0.0)),
        "the clip mixes the samples of its second"
    );
}

#[test]
fn pitch_and_speed_compose() {
    let fifth = semitones(7.0);
    assert_a_second_of_440_hz_sounds_at(
        &shifted(&TimeMap::Forward, SECOND * 2, false, 700.0),
        440.0 * 2.0 * fifth,
        "twice as fast and a fifth up",
    );
    assert_a_second_of_440_hz_sounds_at(
        &shifted(&TimeMap::Forward, SECOND * 2, true, 700.0),
        440.0 * fifth,
        "twice as fast at its pitch, then a fifth up",
    );
    assert_a_second_of_440_hz_sounds_at(
        &shifted(&TimeMap::Forward, SECOND * 3 / 4, false, -300.0),
        440.0 * 0.75 * semitones(-3.0),
        "slower and a minor third down",
    );
    assert_a_second_of_440_hz_sounds_at(
        &shifted(&TimeMap::Forward, SECOND * 3 / 4, true, -300.0),
        440.0 * semitones(-3.0),
        "slower at its pitch, then a minor third down",
    );
}

#[test]
fn a_reversed_clip_shifts_the_same_way() {
    for (source_end, preserve_pitch, cents, expected) in [
        (SECOND, false, 1_200.0, 880.0),
        (SECOND, true, -1_200.0, 220.0),
        (SECOND * 2, false, 700.0, 440.0 * 2.0 * semitones(7.0)),
        (SECOND * 2, true, 700.0, 440.0 * semitones(7.0)),
    ] {
        assert_a_second_of_440_hz_sounds_at(
            &shifted(&TimeMap::Reverse, source_end, preserve_pitch, cents),
            expected,
            &format!("reversed, source {source_end}, preserve_pitch {preserve_pitch}, {cents}"),
        );
    }
}

fn pitched_cases() -> Vec<(TimeMap, i64, bool, f32)> {
    let mut cases = Vec::new();
    for time_map in [TimeMap::Forward, TimeMap::Reverse] {
        for (source_end, preserve_pitch, cents) in [
            (SECOND, false, 500.0),
            (SECOND * 5 / 4, true, -300.0),
            (SECOND / 2, true, 1_100.0),
            (SECOND * 2, false, -2_400.0),
        ] {
            cases.push((time_map.clone(), source_end, preserve_pitch, cents));
        }
    }
    cases
}

#[test]
fn a_pitched_read_is_position_pure() {
    let plane = distinct_plane();
    let total = RATE as usize * 3 / 5;
    for (time_map, source_end, preserve_pitch, cents) in pitched_cases() {
        let case = format!("{time_map:?}, source {source_end}, {preserve_pitch}, {cents}");
        let snapshot = shifted(&time_map, source_end, preserve_pitch, cents);
        let straight = render_all(&snapshot, &plane, total, 512);
        assert!(straight.iter().any(|sample| *sample != 0.0), "{case}");
        for (block, total) in [(333, total), (1_024, total), (1, 150)] {
            let blocked = render_all(&snapshot, &plane, total, block);
            assert!(
                blocked
                    .iter()
                    .zip(&straight)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{case}, blocks of {block}"
            );
        }
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        for at in [total * 5 / 8, total / 3, total - 512] {
            renderer
                .render(
                    &snapshot,
                    i64::try_from(at).expect("small"),
                    512,
                    &plane,
                    TransportState::Playing,
                )
                .expect("render");
            assert!(
                renderer.channel(0)[..512]
                    .iter()
                    .zip(&straight[at..])
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{case}, a seek to {at}"
            );
        }
    }
}

#[test]
fn audio_needs_cover_a_pitched_read() {
    let plane = distinct_plane();
    for (time_map, source_end, preserve_pitch, cents) in pitched_cases() {
        let snapshot = shifted(&time_map, source_end, preserve_pitch, cents);
        for start in [0, 7_000, 30_000, 47_800] {
            let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
            let needs = renderer.audio_needs(&snapshot, start, 512).expect("needs");
            let within = Within {
                plane: &plane,
                needs,
            };
            let status = renderer
                .render(&snapshot, start, 512, &within, TransportState::Playing)
                .expect("render");
            assert!(
                status.is_complete(),
                "{time_map:?}, source {source_end}, {preserve_pitch}, {cents}, from {start}"
            );
        }
    }
}

#[test]
fn loops_and_freezes_ignore_pitch() {
    let plane = distinct_plane();
    let total = RATE as usize;
    for time_map in [
        TimeMap::Loop {
            mode: LoopMode::Repeat,
        },
        TimeMap::Loop {
            mode: LoopMode::PingPong,
        },
        TimeMap::Freeze {
            source_time: MediaTime(SECOND / 8),
        },
    ] {
        let plain = render_all(
            &shifted(&time_map, SECOND / 4, false, 0.0),
            &plane,
            total,
            512,
        );
        for preserve_pitch in [false, true] {
            let pitched = render_all(
                &shifted(&time_map, SECOND / 4, preserve_pitch, 700.0),
                &plane,
                total,
                512,
            );
            assert!(
                pitched
                    .iter()
                    .zip(&plain)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{time_map:?}, preserve_pitch {preserve_pitch}"
            );
        }
    }
}

#[test]
fn whole_octaves_that_cancel_a_speed_leave_one_stage() {
    let plane = distinct_plane();
    let total = RATE as usize;
    let same = |left: &EngineProject, right: &EngineProject, case: &str| {
        let left = render_all(left, &plane, total, 512);
        let right = render_all(right, &plane, total, 512);
        assert!(
            left.iter()
                .zip(&right)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "{case}"
        );
    };
    for time_map in [TimeMap::Forward, TimeMap::Reverse] {
        same(
            &shifted(&time_map, SECOND * 2, true, 1_200.0),
            &shifted(&time_map, SECOND * 2, false, 0.0),
            "kept at double speed and raised an octave is the resampled read",
        );
        same(
            &shifted(&time_map, SECOND * 2, false, -1_200.0),
            &shifted(&time_map, SECOND * 2, true, 0.0),
            "double speed lowered an octave is the stretched read",
        );
        same(
            &shifted(&time_map, SECOND / 2, true, -1_200.0),
            &shifted(&time_map, SECOND / 2, false, 0.0),
            "kept at half speed and lowered an octave is the resampled read",
        );
    }
}

#[test]
fn a_pitched_clip_counts_one_effect() {
    let plane = distinct_plane();
    for (source_end, preserve_pitch, cents, stretches) in [
        (SECOND, false, 500.0, true),
        (SECOND, true, -300.0, true),
        (SECOND * 2, false, -1_200.0, true),
        (SECOND * 2, true, 700.0, true),
        (SECOND * 2, true, 1_200.0, false),
        (SECOND, false, 0.0, false),
    ] {
        let mut clip = mapped_clip(&TimeMap::Forward, SECOND, source_end);
        clip.audio.preserve_pitch = preserve_pitch;
        clip.audio.pitch_cents = cents;
        let project = project(vec![track("a1", vec![clip])], vec!["tone"]);
        let load = project.audio_effect_load();
        let case = format!("source {source_end}, preserve_pitch {preserve_pitch}, {cents}");
        assert_eq!(load.effects, usize::from(stretches), "{case}");
        assert_eq!(load.delay_ticks, 0, "{case}");
        let snapshot = EngineProject::new(project).expect("valid project");
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        renderer
            .render(&snapshot, 0, 512, &plane, TransportState::Playing)
            .expect("render");
        assert_eq!(
            renderer.stretches.slots.len(),
            load.effects,
            "{case}: the renderer holds what the budget counts"
        );
    }
}

#[test]
fn a_changed_pitch_restarts_the_stretch() {
    let plane = distinct_plane();
    let before = shifted(&TimeMap::Forward, SECOND * 5 / 4, true, 500.0);
    for (preserve_pitch, cents) in [(true, 700.0), (false, 500.0), (true, 0.0)] {
        let after = shifted(&TimeMap::Forward, SECOND * 5 / 4, preserve_pitch, cents);
        let mut renderer = AudioRenderer::new(&before, 2, 512).expect("renderer");
        renderer
            .render(&before, 0, 512, &plane, TransportState::Playing)
            .expect("render");
        renderer
            .render(&after, 512, 512, &plane, TransportState::Playing)
            .expect("render");
        let fresh = render_all(&after, &plane, 1_024, 512);
        assert!(
            renderer.channel(0)[..512]
                .iter()
                .zip(&fresh[512..])
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "preserve_pitch {preserve_pitch}, {cents}"
        );
    }
}
