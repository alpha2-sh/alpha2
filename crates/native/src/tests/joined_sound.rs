use super::ogg_and_flac::{RATE, sound_from, wrong_cuts};
use super::*;

const LEVEL: f64 = 0.12;
const AAC_NOISE: f32 = 2e-3;

fn level(samples: &[f32], frequency: f64) -> f64 {
    let step = std::f64::consts::TAU * frequency / f64::from(RATE);
    let (sine, cosine) =
        samples
            .iter()
            .zip(0_u32..)
            .fold((0.0, 0.0), |(sine, cosine), (sample, at)| {
                let phase = step * f64::from(at);
                (
                    sine + f64::from(*sample) * phase.sin(),
                    cosine + f64::from(*sample) * phase.cos(),
                )
            });
    let count = f64::from(u32::try_from(samples.len()).expect("a short range"));
    2.0 * sine.hypot(cosine) / count
}

fn plays(file: &str, second: f64, sides: [f64; 2]) {
    let mut decoder = NativeAudioDecoder::open(corpus(file), RATE).expect(file);
    assert_eq!(
        decoder.speakers(),
        alpha2_media::SpeakerLayout::STEREO,
        "{file}"
    );
    assert!(!decoder.speakers_assumed(), "{file}");
    let sound = sound_from(&mut decoder, None, usize::MAX);
    assert_eq!(sound.planes.len(), 2, "{file}");
    assert!(decoder.decode_diagnostics().audio_gaps.is_empty(), "{file}");
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the time is small and positive"
    )]
    let from = (second * f64::from(RATE)) as usize;
    for (side, (plane, frequency)) in sound.planes.iter().zip(sides).enumerate() {
        for tone in [440.0, 660.0, 880.0, 1_100.0] {
            let expected = if (tone - frequency).abs() < 1.0 {
                LEVEL
            } else {
                0.0
            };
            let given = level(&plane[from..from + 9_600], tone);
            assert!(
                (given - expected).abs() < 0.01,
                "{file}: side {side}, {tone} Hz from {second} s: {given}"
            );
        }
    }
}

#[test]
fn each_part_of_joined_sound_keeps_its_pitch_level_and_sides() {
    let first = [440.0, 660.0];
    let second = [880.0, 1_100.0];
    for (file, sides) in [
        ("joined-alac-rates.m4a", [first, second]),
        ("joined-alac-stereo-mono.m4a", [first, [880.0; 2]]),
        ("joined-alac-depths.m4a", [first, second]),
        ("joined-flac-depths.mp4", [first, second]),
        ("joined-aac-alac.m4a", [first, second]),
        ("joined-aac-mono-stereo.m4a", [[440.0; 2], second]),
        ("joined-aac-equal.m4a", [first, second]),
    ] {
        plays(file, 0.15, sides[0]);
        plays(file, 0.7, sides[1]);
        let probed = crate::probe(corpus(file)).expect(file);
        assert_eq!(probed.streams[0].channels, Some(2), "{file}");
    }
}

#[test]
fn a_cut_behind_a_join_plays_the_samples_of_the_whole_file() {
    for file in [
        "joined-alac-rates.m4a",
        "joined-alac-stereo-mono.m4a",
        "joined-alac-depths.m4a",
        "joined-flac-depths.mp4",
        "joined-aac-alac.m4a",
        "joined-aac-mono-stereo.m4a",
        "joined-aac-equal.m4a",
    ] {
        assert_eq!(
            wrong_cuts(&corpus(file), &[9_600, 26_000, 30_000, 38_400], AAC_NOISE),
            [],
            "{file}"
        );
    }
    let cuts = [52_800, 57_600, 72_000, 81_600];
    assert_eq!(wrong_cuts(&corpus("aac-joined.m4a"), &cuts, AAC_NOISE), []);
}
