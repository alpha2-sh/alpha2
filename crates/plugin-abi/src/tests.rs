use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::records::{
    AUDIO_BLOCK, DEFAULT_MAX_AUDIO_CHANNELS, DEFAULT_MAX_AUDIO_FRAMES, DEFAULT_MAX_MASK_PIXELS,
    Limits, MASK_FRAME, Record, RecordError, decode, encode, mask_format, records,
};
use crate::{HOST_V1_BASE_BYTES, HostV1, PluginV1};

fn batch(records: &[Record]) -> Vec<u8> {
    let mut out = Vec::new();
    for record in records {
        encode(record, &mut out);
    }
    out
}

fn every_kind() -> Vec<Record> {
    vec![
        Record::Sample {
            output: 0,
            time: -4,
            values: vec![Some(0.25), None, Some(-1.5)],
        },
        // More than 32 channels takes a second mask word.
        Record::Sample {
            output: 3,
            time: i64::MAX,
            values: (0..40)
                .map(|i| (i % 7 != 0).then_some(f32::from(u8::try_from(i).unwrap_or(0))))
                .collect(),
        },
        Record::Sample {
            output: 1,
            time: 0,
            values: Vec::new(),
        },
        Record::Word {
            output: 2,
            start: 100,
            end: 200,
            text: String::from("caf\u{e9}"),
            speaker: Some(String::from("a")),
        },
        Record::Word {
            output: 2,
            start: 200,
            end: 300,
            text: String::from("x"),
            speaker: None,
        },
        Record::Interval {
            output: u16::MAX,
            start: 0,
            end: 48_000,
            label: Some(String::new()),
            score: Some(0.875),
        },
        Record::Interval {
            output: 4,
            start: i64::MIN,
            end: 1,
            label: None,
            score: None,
        },
        Record::AudioBlock {
            output: 0,
            start_sample: -480,
            frames: 3,
            rate: 48_000,
            channels: 2,
            samples: vec![0.25, -0.5, 1.0, -1.0, 0.0, 0.125],
        },
        Record::AudioBlock {
            output: 5,
            start_sample: 0,
            frames: 0,
            rate: 48_000,
            channels: 1,
            samples: Vec::new(),
        },
        Record::MaskFrame {
            output: 1,
            time: 12_000,
            width: 3,
            height: 2,
            format: mask_format::LUMA8,
            data: vec![0, 64, 128, 192, 255, 1],
        },
        Record::MaskFrame {
            output: 6,
            time: 0,
            width: 0,
            height: 0,
            format: mask_format::LUMA8,
            data: Vec::new(),
        },
    ]
}

#[test]
fn every_record_kind_reads_back_as_written() {
    let records = every_kind();
    assert_eq!(decode(&batch(&records)), Ok(records.clone()));
    for record in &records {
        assert_eq!(
            decode(&batch(core::slice::from_ref(record))),
            Ok(vec![record.clone()])
        );
    }
    assert_eq!(decode(&[]), Ok(Vec::new()));
}

#[test]
fn the_layout_is_the_documented_one() {
    let bytes = batch(&[Record::Sample {
        output: 2,
        time: 7,
        values: vec![Some(1.0), None],
    }]);
    let mut expected = vec![1, 0, 2, 0, 24, 0, 0, 0];
    expected.extend_from_slice(&7_i64.to_le_bytes());
    expected.extend_from_slice(&2_u32.to_le_bytes());
    expected.extend_from_slice(&0b10_u32.to_le_bytes());
    expected.extend_from_slice(&1.0_f32.to_le_bytes());
    expected.extend_from_slice(&0.0_f32.to_le_bytes());
    assert_eq!(bytes, expected);

    let audio = batch(&[Record::AudioBlock {
        output: 1,
        start_sample: 480,
        frames: 2,
        rate: 48_000,
        channels: 2,
        samples: vec![0.5, -0.5, 0.25, -0.25],
    }]);
    let mut expected_audio = vec![AUDIO_BLOCK, 0, 1, 0, 36, 0, 0, 0];
    expected_audio.extend_from_slice(&480_i64.to_le_bytes());
    expected_audio.extend_from_slice(&2_u32.to_le_bytes());
    expected_audio.extend_from_slice(&48_000_u32.to_le_bytes());
    expected_audio.extend_from_slice(&2_u32.to_le_bytes());
    for sample in [0.5_f32, -0.5, 0.25, -0.25] {
        expected_audio.extend_from_slice(&sample.to_le_bytes());
    }
    assert_eq!(audio, expected_audio);

    let mask = batch(&[Record::MaskFrame {
        output: 3,
        time: 4_000,
        width: 2,
        height: 2,
        format: mask_format::LUMA8,
        data: vec![0, 128, 255, 42],
    }]);
    let mut expected_mask = vec![MASK_FRAME, 0, 3, 0, 24, 0, 0, 0];
    expected_mask.extend_from_slice(&4_000_i64.to_le_bytes());
    expected_mask.extend_from_slice(&2_u32.to_le_bytes());
    expected_mask.extend_from_slice(&2_u32.to_le_bytes());
    expected_mask.extend_from_slice(&mask_format::LUMA8.to_le_bytes());
    expected_mask.extend_from_slice(&[0, 128, 255, 42]);
    assert_eq!(mask, expected_mask);
}

#[test]
fn malformed_batches_name_the_record_and_the_reason() {
    let good = batch(&every_kind()[..1]);
    let patched = |change: fn(&mut Vec<u8>)| {
        let mut bytes = good.clone();
        change(&mut bytes);
        bytes
    };
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (good[..5].to_vec(), "the header ends early"),
        (patched(|b| b[1] = 1), "the reserved header byte is not 0"),
        (patched(|b| b[0] = 9), "unknown record tag"),
        (
            patched(|b| b.truncate(b.len() - 1)),
            "the body is shorter than its length",
        ),
        (
            patched(|b| {
                b[4] += 1;
                b.push(0);
            }),
            "the body is longer than its fields",
        ),
        // The count, at offset 16, claims more values than the body holds.
        (patched(|b| b[16] = 200), "the sample's fields end early"),
        // The lost mask, at offset 20, marks a fourth value of three.
        (
            patched(|b| b[20] |= 0b1000),
            "a lost mask marks a value past the count",
        ),
    ];
    for (bytes, reason) in cases {
        let mut twice = good.clone();
        twice.extend_from_slice(&bytes);
        assert_eq!(
            decode(&twice),
            Err(RecordError { index: 1, reason }),
            "{reason}"
        );
    }
    let mut word = batch(&every_kind()[3..4]);
    let text_at = 8 + 8 + 8 + 8;
    word[text_at] = 0xff;
    assert_eq!(
        decode(&word),
        Err(RecordError {
            index: 0,
            reason: "a text is not UTF-8"
        })
    );
    let mut interval = batch(&every_kind()[6..7]);
    interval[8 + 16] = 2;
    assert_eq!(
        decode(&interval),
        Err(RecordError {
            index: 0,
            reason: "unknown interval flags"
        })
    );
}

#[test]
fn malformed_media_records_are_refused() {
    let mut short_audio_header = vec![AUDIO_BLOCK, 0, 0, 0, 16, 0, 0, 0];
    short_audio_header.extend_from_slice(&[0; 16]);
    assert_eq!(
        decode(&short_audio_header),
        Err(RecordError {
            index: 0,
            reason: "the audio block's fields end early"
        })
    );

    let mut overflow_audio = vec![AUDIO_BLOCK, 0, 0, 0, 20, 0, 0, 0];
    overflow_audio.extend_from_slice(&0_i64.to_le_bytes());
    overflow_audio.extend_from_slice(&u32::MAX.to_le_bytes());
    overflow_audio.extend_from_slice(&48_000_u32.to_le_bytes());
    overflow_audio.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        decode(&overflow_audio),
        Err(RecordError {
            index: 0,
            reason: "the audio block's fields end early"
        })
    );

    let mut trailing_audio = batch(&[Record::AudioBlock {
        output: 0,
        start_sample: 0,
        frames: 1,
        rate: 48_000,
        channels: 1,
        samples: vec![0.0],
    }]);
    trailing_audio[4] = 25;
    trailing_audio.push(0);
    assert_eq!(
        decode(&trailing_audio),
        Err(RecordError {
            index: 0,
            reason: "the body is longer than its fields"
        })
    );

    let mut short_audio_samples = batch(&[Record::AudioBlock {
        output: 0,
        start_sample: 0,
        frames: 2,
        rate: 48_000,
        channels: 1,
        samples: vec![0.0, 0.0],
    }]);
    short_audio_samples[4] = 24;
    short_audio_samples.truncate(short_audio_samples.len() - 4);
    assert_eq!(
        decode(&short_audio_samples),
        Err(RecordError {
            index: 0,
            reason: "the audio block's fields end early"
        })
    );

    let mut bad_mask_format = batch(&[Record::MaskFrame {
        output: 0,
        time: 0,
        width: 1,
        height: 1,
        format: mask_format::LUMA8,
        data: vec![0],
    }]);
    bad_mask_format[8 + 16..8 + 20].copy_from_slice(&1_u32.to_le_bytes());
    assert_eq!(
        decode(&bad_mask_format),
        Err(RecordError {
            index: 0,
            reason: "unknown mask frame format"
        })
    );

    let mut overflow_mask = vec![MASK_FRAME, 0, 0, 0, 20, 0, 0, 0];
    overflow_mask.extend_from_slice(&0_i64.to_le_bytes());
    overflow_mask.extend_from_slice(&u32::MAX.to_le_bytes());
    overflow_mask.extend_from_slice(&u32::MAX.to_le_bytes());
    overflow_mask.extend_from_slice(&mask_format::LUMA8.to_le_bytes());
    assert_eq!(
        decode(&overflow_mask),
        Err(RecordError {
            index: 0,
            reason: "the mask frame's fields end early"
        })
    );

    let mut trailing_mask = batch(&[Record::MaskFrame {
        output: 0,
        time: 0,
        width: 1,
        height: 1,
        format: mask_format::LUMA8,
        data: vec![255],
    }]);
    trailing_mask[4] = 22;
    trailing_mask.push(0);
    assert_eq!(
        decode(&trailing_mask),
        Err(RecordError {
            index: 0,
            reason: "the body is longer than its fields"
        })
    );
}

#[test]
fn the_record_iterator_reads_what_decode_reads() {
    let every = batch(&every_kind());
    assert_eq!(
        records(&every, Limits::NONE).collect::<Result<Vec<_>, _>>(),
        decode(&every)
    );
    let mut broken = every.clone();
    broken.extend_from_slice(&[9, 0, 0, 0, 0, 0, 0, 0]);
    let read = records(&broken, Limits::NONE).collect::<Vec<_>>();
    assert_eq!(read.len(), every_kind().len() + 1);
    assert_eq!(
        read.last(),
        Some(&Err(RecordError {
            index: every_kind().len(),
            reason: "unknown record tag"
        }))
    );
}

#[test]
fn a_record_past_the_limits_is_refused() {
    let limits = Limits {
        max_values: 256,
        max_text_bytes: 256,
        max_audio_frames: 64,
        max_audio_channels: 4,
        max_mask_pixels: 16,
    };
    assert_eq!(DEFAULT_MAX_AUDIO_FRAMES, 65_536);
    assert_eq!(DEFAULT_MAX_AUDIO_CHANNELS, 24);
    assert_eq!(DEFAULT_MAX_MASK_PIXELS, 2048 * 2048);
    let sample = |count: usize| Record::Sample {
        output: 0,
        time: 0,
        values: vec![Some(0.5); count],
    };
    let interval = |label: usize| Record::Interval {
        output: 0,
        start: 0,
        end: 1,
        label: Some("a".repeat(label)),
        score: None,
    };
    let word = |speaker: usize| Record::Word {
        output: 0,
        start: 0,
        end: 1,
        text: String::from("a"),
        speaker: Some("b".repeat(speaker)),
    };
    let audio = |frames: u32, channels: u32| Record::AudioBlock {
        output: 0,
        start_sample: 0,
        frames,
        rate: 48_000,
        channels,
        samples: vec![0.0; (frames * channels) as usize],
    };
    let mask = |width: u32, height: u32| Record::MaskFrame {
        output: 0,
        time: 0,
        width,
        height,
        format: mask_format::LUMA8,
        data: vec![0; (width * height) as usize],
    };
    for inside in [
        sample(256),
        interval(256),
        word(256),
        audio(64, 4),
        mask(4, 4),
    ] {
        let bytes = batch(core::slice::from_ref(&inside));
        assert_eq!(
            records(&bytes, limits).collect::<Vec<_>>(),
            vec![Ok(inside)]
        );
    }
    for (past, reason) in [
        (sample(257), "a sample has more values than the host takes"),
        (interval(1 << 20), "a text is longer than the host takes"),
        (word(257), "a text is longer than the host takes"),
        (
            audio(65, 1),
            "an audio block has more frames than the host takes",
        ),
        (
            audio(1, 5),
            "an audio block has more channels than the host takes",
        ),
        (
            mask(5, 4),
            "a mask frame has more pixels than the host takes",
        ),
    ] {
        let bytes = batch(&[sample(1), past]);
        assert_eq!(
            records(&bytes, limits).nth(1),
            Some(Err(RecordError { index: 1, reason }))
        );
    }
}

#[test]
fn the_native_tables_carry_their_size_after_the_abi() {
    use core::mem::{offset_of, size_of};
    assert_eq!(offset_of!(HostV1, abi), 0);
    assert_eq!(offset_of!(HostV1, size), 4);
    assert_eq!(offset_of!(PluginV1, abi), 0);
    assert_eq!(offset_of!(PluginV1, size), 4);
    // On 64-bit targets the size fills the padding before the first pointer.
    #[cfg(target_pointer_width = "64")]
    {
        assert_eq!(offset_of!(HostV1, context), 8);
        assert_eq!(offset_of!(PluginV1, describe), 8);
        assert_eq!(HOST_V1_BASE_BYTES, 48);
        assert_eq!(offset_of!(HostV1, resource_path), 48);
        assert_eq!(size_of::<HostV1>(), 56);
        assert_eq!(size_of::<PluginV1>(), 72);
    }
}
