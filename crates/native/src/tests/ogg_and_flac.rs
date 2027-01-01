use alpha2_host_media::remote::SourceLocation;

use super::*;
use crate::decode::{FfmpegAudioDecoder, ProbedSound};
use crate::facts::file_facts;

pub(super) const RATE: u32 = 48_000;

pub(super) struct Sound {
    pub(super) start: i64,
    pub(super) planes: Vec<Vec<f32>>,
}

pub(super) fn sound_from(decoder: &mut impl Decoder, from: Option<i64>, samples: usize) -> Sound {
    let cancel = CancelToken::default();
    let mut event = match from {
        Some(sample) => {
            let request = DecodeRequest {
                source: alpha2_media::SourceId::new("sound").expect("source ID"),
                time: MediaTime::from_ticks(
                    sample * alpha2_time::TICKS_PER_SECOND / i64::from(RATE),
                ),
                kind: alpha2_media::DecodeRequestKind::Seek,
                generation: 1,
            };
            decoder.seek(request, &cancel).expect("seek").event
        }
        None => decoder.decode_next(&cancel).expect("decode"),
    };
    let mut sound = Sound {
        start: 0,
        planes: Vec::new(),
    };
    while let DecodeEvent::Audio(block) = event {
        if sound.planes.is_empty() {
            sound.start = block.start_sample;
            sound.planes = vec![Vec::new(); block.channels.len()];
        }
        for (plane, samples) in sound.planes.iter_mut().zip(&block.channels) {
            plane.extend_from_slice(samples);
        }
        if sound.planes[0].len() >= samples {
            break;
        }
        event = decoder.decode_next(&cancel).expect("decode");
    }
    sound
}

pub(super) fn wrong_cuts(path: &Path, cuts: &[i64], tolerance: f32) -> Vec<(i64, usize)> {
    let open = || NativeAudioDecoder::open(path, RATE).expect("open");
    let whole = sound_from(&mut open(), None, usize::MAX);
    let mut wrong = Vec::new();
    for &cut in cuts {
        let sound = sound_from(&mut open(), Some(cut), 24_000);
        assert_eq!(sound.start, cut, "{}", path.display());
        let from = usize::try_from(cut - whole.start).expect("a cut inside the file");
        let differing = sound.planes[0]
            .iter()
            .zip(&whole.planes[0][from..])
            .filter(|(got, want)| (*got - *want).abs() > tolerance)
            .count();
        if differing > 0 {
            wrong.push((cut, differing));
        }
    }
    wrong
}

fn crc(bytes: &[u8], polynomial: u32, bits: u32) -> u32 {
    let top = 1 << (bits - 1);
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ (u32::from(*byte) << (bits - 8)), |crc, _| {
            let shifted = crc << 1;
            if crc & top == 0 {
                shifted
            } else {
                shifted ^ polynomial
            }
        }) & ((top << 1) - 1)
    })
}

fn flac_of_long_blocks(blocks: u32, damaged: Option<u32>) -> Vec<u8> {
    const VERBATIM: u8 = 0x02;
    const RESERVED: u8 = 0x04;
    const BLOCK: u16 = 65_535;
    let mut file = b"fLaC\x80\0\0\x22".to_vec();
    file.extend(BLOCK.to_be_bytes());
    file.extend(BLOCK.to_be_bytes());
    file.extend([0; 6]);
    let samples = u64::from(blocks) * u64::from(BLOCK);
    file.extend(((u64::from(RATE) << 44) | (15 << 36) | samples).to_be_bytes());
    file.extend([0; 16]);
    let mut noise = 1_u32;
    for block in 0..blocks {
        let mut frame = vec![0xff, 0xf8, 0x7a, 0x08];
        frame.push(u8::try_from(block).expect("fewer than 128 blocks"));
        frame.extend((BLOCK - 1).to_be_bytes());
        frame.push(u8::try_from(crc(&frame, 0x07, 8)).expect("8 bits"));
        frame.push(if damaged == Some(block) {
            RESERVED
        } else {
            VERBATIM
        });
        for _ in 0..BLOCK {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            frame.extend(&noise.to_be_bytes()[..2]);
        }
        let check = u16::try_from(crc(&frame, 0x8005, 16)).expect("16 bits");
        frame.extend(check.to_be_bytes());
        file.extend(frame);
    }
    file
}

#[test]
fn a_cut_in_ogg_plays_the_samples_of_the_whole_file() {
    let flac = [
        0, 48_000, 72_500, 96_000, 130_002, 168_000, 200_000, 216_000, 240_000, 262_142,
    ];
    let vorbis = (0..40).map(|cut| 20_480 + cut * 7_168).collect::<Vec<_>>();
    for (file, cuts) in [
        ("audio-flac-sweep-loud.ogg", &flac[..]),
        ("audio-flac-sweep-quiet.ogg", &flac[..]),
        ("audio-vorbis-bursts.ogg", &vorbis[..]),
    ] {
        assert_eq!(wrong_cuts(&corpus(file), cuts, 1e-4), [], "{file}");
    }
}

#[test]
fn every_link_of_a_chained_ogg_file_plays_at_its_place() {
    let chained = corpus("audio-chained.oga");
    let joins = [0_i64, 28_800, 412_800, 508_800];
    let end = 537_600;
    let seconds = |samples: i64| {
        MediaTime::from_ticks(samples * alpha2_time::TICKS_PER_SECOND / i64::from(RATE))
    };
    let facts = file_facts(chained.as_path(), false, &CancelToken::default()).expect("facts");
    assert_eq!(facts.end, Some(seconds(end)));
    assert_eq!(facts.probe.duration, facts.end);
    assert_eq!(facts.probe.streams[0].duration, facts.end);

    let mut decoder = NativeAudioDecoder::open(chained.as_path(), RATE).expect("open");
    assert_eq!(decoder.stated_end(), Some(seconds(end)));
    let whole = sound_from(&mut decoder, None, usize::MAX);
    assert_eq!(whole.start, 0);
    assert_eq!(i64::try_from(whole.planes[0].len()), Ok(end));
    assert_eq!(decoder.decode_diagnostics().audio_gaps, []);
    for (index, file) in [
        (0, "audio-opus-pages.ogg"),
        (2, "audio-flac-pages.ogg"),
        (3, "audio-opus.ogg"),
    ] {
        let mut decoder = NativeAudioDecoder::open(corpus(file), RATE).expect("open");
        let alone = &sound_from(&mut decoder, None, usize::MAX).planes[0];
        let from = usize::try_from(joins[index]).expect("small");
        let played = &whole.planes[0][from..from + alone.len()];
        assert!(played == alone, "{file}");
    }
    let vorbis = &whole.planes[0][28_800..412_800];
    let level = vorbis.iter().map(|sample| sample * sample).sum::<f32>() / 384_000.0;
    assert!((0.005..0.02).contains(&level), "{level}");

    let cuts = joins
        .into_iter()
        .flat_map(|join| [join - 4_800, join - 32, join, join + 32, join + 9_600])
        .filter(|cut| *cut >= 0)
        .collect::<Vec<_>>();
    assert_eq!(wrong_cuts(&chained, &cuts, 1e-4), []);
}

#[test]
fn a_flac_file_of_very_long_blocks_is_read_from_any_place() {
    let directory = scratch_dir("flac-of-long-blocks");
    let path = directory.join("long-blocks.flac");
    std::fs::write(&path, flac_of_long_blocks(13, None)).expect("write");
    assert_eq!(wrong_cuts(&path, &[7_200, 240_000, 720_000], 1e-4), []);
}

#[test]
fn a_damaged_flac_block_is_a_gap_as_ffmpegs_reader_records_it() {
    let directory = scratch_dir("damaged-flac");
    let path = directory.join("damaged.flac");
    std::fs::write(&path, flac_of_long_blocks(5, Some(2))).expect("write");

    let mut strict = NativeAudioDecoder::open(path.as_path(), RATE).expect("open");
    let cancel = CancelToken::default();
    let refused = loop {
        match strict.decode_next(&cancel) {
            Ok(DecodeEvent::Audio(_)) => {}
            outcome => break outcome,
        }
    };
    assert!(
        matches!(refused, Err(DecodeError::Damaged(_))),
        "{refused:?}"
    );

    for rate in [RATE, 44_100] {
        let probed = ProbedSound::open(SourceLocation::from(path.as_path()), None).expect("probe");
        let mut want = FfmpegAudioDecoder::over(probed, rate).expect("open");
        want.set_decode_policy(DecodePolicy::Tolerant);
        let mut got = NativeAudioDecoder::open(path.as_path(), rate).expect("open");
        got.set_decode_policy(DecodePolicy::Tolerant);
        let given = sound_from(&mut got, None, usize::MAX);
        let wanted = sound_from(&mut want, None, usize::MAX);
        assert!(given.planes == wanted.planes, "at {rate} Hz");
        let gaps = |diagnostics: &DecodeDiagnostics| {
            let places = |gap: &ConcealedAudioGap| (gap.start_sample, gap.end_sample);
            diagnostics
                .audio_gaps
                .iter()
                .map(places)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            gaps(got.decode_diagnostics()),
            gaps(want.decode_diagnostics())
        );
        assert_eq!(gaps(got.decode_diagnostics()).len(), 1);
        assert_eq!(got.decode_diagnostics().corrupt_packets.len(), 1);
    }
}

#[test]
fn ogg_and_flac_files_give_the_samples_of_ffmpegs_reader_from_their_start() {
    let mut files = std::fs::read_dir(corpus(""))
        .expect("corpus")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|kind| kind == "ogg" || kind == "flac")
        })
        .collect::<Vec<_>>();
    files.sort();
    assert!(files.len() == 12, "{files:?}");
    for path in files {
        let name = path.display();
        let probed =
            || ProbedSound::open(SourceLocation::from(path.as_path()), None).expect("probe");
        assert!(probed().is_read_by_the_container_reader(), "{name}");
        for rate in [RATE, 44_100] {
            let mut want = FfmpegAudioDecoder::over(probed(), rate).expect("open");
            let mut got = NativeAudioDecoder::open(path.as_path(), rate).expect("open");
            assert_eq!(got.streams(), want.streams(), "{name}");
            assert_eq!(got.speakers(), want.speakers(), "{name}");
            assert_eq!(got.speakers_assumed(), want.speakers_assumed(), "{name}");
            assert_eq!(got.stated_end(), want.stated_end(), "{name}");
            let want = sound_from(&mut want, None, usize::MAX);
            let got = sound_from(&mut got, None, usize::MAX);
            assert_eq!(got.start, want.start, "{name} at {rate} Hz");
            assert!(got.planes == want.planes, "{name} at {rate} Hz");
        }
    }
}
