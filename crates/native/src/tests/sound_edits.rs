use super::ogg_and_flac::{RATE, sound_from, wrong_cuts};
use super::*;

const AAC_NOISE: f32 = 2e-3;

struct Edited {
    path: PathBuf,
    pieces: Vec<(usize, usize, usize)>,
}

fn edited(directory: &Path, file: &str, priming: u32, edits: &[(u32, u32)]) -> Edited {
    let bytes = std::fs::read(corpus(file)).expect("fixture");
    let listed = edits
        .iter()
        .map(|(milliseconds, from)| (*milliseconds, priming + from))
        .collect::<Vec<_>>();
    let path = directory.join(format!("{}-{file}", edits.len()));
    let bytes = alpha2_test_support::mp4::with_sound_edits(&bytes, &listed);
    std::fs::write(&path, bytes).expect("write");
    let mut start = 0;
    let pieces = edits
        .iter()
        .map(|(milliseconds, from)| {
            let length = (milliseconds * (RATE / 1_000)) as usize;
            start += length;
            (start - length, length, *from as usize)
        })
        .collect();
    Edited { path, pieces }
}

#[test]
fn every_edit_plays_the_samples_it_names() {
    let directory = scratch_dir("sound-edits");
    let long: &[(u32, u32)] = &[(300, 30_117), (400, 5_760), (250, 52_331), (11, 9_000)];
    let short: &[(u32, u32)] = &[(40, 1_000), (30, 2_777), (25, 333)];
    let alac: &[(u32, u32)] = &[(300, 30_117), (200, 5_760), (250, 20_331)];
    for (file, priming, edits, tolerance) in [
        ("recovery-aac.m4a", 1_024, long, AAC_NOISE),
        ("audio-alac.m4a", 0, alac, 1e-6),
        ("audio-quad.mov", 0, short, 1e-6),
    ] {
        let open = |path: &Path| NativeAudioDecoder::open(path, RATE).expect("open");
        let whole = sound_from(&mut open(&corpus(file)), None, usize::MAX);
        assert_eq!(whole.start, 0, "{file}");
        let Edited { path, pieces } = edited(&directory, file, priming, edits);
        let (last, length, _) = pieces[pieces.len() - 1];
        let mut decoder = open(&path);
        let end = i64::try_from(last + length).expect("short");
        let end = MediaTime::from_ticks(end * alpha2_time::TICKS_PER_SECOND / i64::from(RATE));
        assert_eq!(decoder.stated_end(), Some(end), "{file}");
        let sound = sound_from(&mut decoder, None, usize::MAX);
        assert_eq!(sound.planes[0].len(), last + length, "{file}");
        for &(start, length, from) in &pieces {
            for (given, source) in sound.planes.iter().zip(&whole.planes) {
                let off = given[start..start + length]
                    .iter()
                    .zip(&source[from..])
                    .map(|(given, wanted)| (given - wanted).abs())
                    .fold(0.0, f32::max);
                assert!(off <= tolerance, "{file}: {off} off in the edit at {start}");
            }
        }
        let cuts = pieces
            .iter()
            .flat_map(|(start, length, _)| [*start, start + 1, start + length / 2])
            .map(|cut| i64::try_from(cut).expect("short") / 2 * 2)
            .collect::<Vec<_>>();
        assert_eq!(wrong_cuts(&path, &cuts, tolerance), [], "{file}");
    }
}
