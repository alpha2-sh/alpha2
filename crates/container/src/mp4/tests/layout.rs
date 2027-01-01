use std::time::Instant;

use alpha2_media::ContainerCrop;

use super::corpus_dir;
use crate::{iso_chnl_speakers, mov_chan_speakers, mp4_moov_speakers, mp4_video_crop};

fn names(layout: Option<alpha2_media::SpeakerLayout>) -> Option<Vec<&'static str>> {
    layout.map(|layout| layout.speakers().iter().map(|s| s.name()).collect())
}

fn boxed(kind: [u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body_len: usize = parts.iter().map(|part| part.len()).sum();
    let total = u32::try_from(8 + body_len).expect("box fits u32");
    let mut out = Vec::with_capacity(8 + body_len);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&kind);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn chan_body(tag: u32, bitmap: u32, labels: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(12 + labels.len() * 20);
    bytes.extend_from_slice(&tag.to_be_bytes());
    bytes.extend_from_slice(&bitmap.to_be_bytes());
    bytes.extend_from_slice(&u32::try_from(labels.len()).expect("labels").to_be_bytes());
    for &label in labels {
        bytes.extend_from_slice(&label.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
    }
    bytes
}

fn chnl_body(configuration: u8, rest: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + rest.len());
    bytes.push(1);
    bytes.push(configuration);
    bytes.extend_from_slice(rest);
    bytes
}

fn nested_v1_sample_entries(depth: usize) -> Vec<u8> {
    let mut inner: Vec<u8> = Vec::new();
    for _ in 0..depth {
        let mut entry_body = vec![0u8; 28];
        entry_body[8] = 0;
        entry_body[9] = 1;
        let stsd = boxed(*b"stsd", &[&[0u8; 8], &inner]);
        let free = boxed(*b"free", &[&[0u8; 8]]);
        entry_body.extend_from_slice(&free);
        entry_body.extend_from_slice(&stsd);
        inner = boxed(*b"sowt", &[&entry_body]);
    }
    boxed(
        *b"moov",
        &[&boxed(*b"trak", &[&boxed(*b"stsd", &[&[0u8; 8], &inner])])],
    )
}

#[test]
fn mov_chan_declares_layout_like_ffmpeg() {
    assert_eq!(
        names(mov_chan_speakers(&chan_body((114 << 16) | 3, 0, &[]), 3)),
        Some(vec!["FC", "FL", "FR"])
    );
    assert_eq!(
        names(mov_chan_speakers(&chan_body((108 << 16) | 4, 0, &[]), 4)),
        Some(vec!["FL", "FR", "BL", "BR"])
    );
    assert_eq!(
        mov_chan_speakers(&chan_body((114 << 16) | 3, 0, &[]), 4),
        None
    );
    assert_eq!(mov_chan_speakers(&chan_body(147 << 16, 0, &[]), 2), None);
    assert_eq!(
        mov_chan_speakers(&chan_body((190 << 16) | 2, 0, &[]), 2),
        None
    );
    assert_eq!(
        mov_chan_speakers(&chan_body((107 << 16) | 4, 0, &[]), 4),
        None
    );
    assert_eq!(
        names(mov_chan_speakers(&chan_body(0x10000, 0x7, &[]), 3)),
        Some(vec!["FL", "FR", "FC"])
    );
    assert_eq!(mov_chan_speakers(&chan_body(0x10000, 0x7, &[]), 2), None);
    assert_eq!(
        names(mov_chan_speakers(&chan_body(0, 0, &[3, 1, 2]), 3)),
        Some(vec!["FC", "FL", "FR"])
    );
    assert_eq!(
        names(mov_chan_speakers(&chan_body(0, 0, &[35, 36, 37, 99]), 4)),
        Some(vec!["WL", "WR", "LFE2", "UNK"])
    );
    assert_eq!(mov_chan_speakers(&chan_body(0, 0, &[3, 1]), 3), None);
}

#[test]
fn iso_chnl_declares_layout_like_ffmpeg() {
    assert_eq!(
        names(iso_chnl_speakers(&chnl_body(3, &[0; 8]), 3)),
        Some(vec!["FC", "FL", "FR"])
    );
    assert_eq!(
        names(iso_chnl_speakers(&chnl_body(6, &[0; 8]), 6)),
        Some(vec!["FC", "FL", "FR", "SL", "SR", "LFE"])
    );
    assert_eq!(
        names(iso_chnl_speakers(
            &chnl_body(6, &[0, 0, 0, 0, 0, 0, 0, 0b10_0000]),
            5
        )),
        Some(vec!["FC", "FL", "FR", "SL", "SR"])
    );
    assert_eq!(iso_chnl_speakers(&chnl_body(3, &[0; 8]), 4), None);
    assert_eq!(iso_chnl_speakers(&chnl_body(8, &[0; 8]), 2), None);
    assert_eq!(
        iso_chnl_speakers(&chnl_body(3, &[0, 0, 0, 0, 0, 0, 0, 0b1000]), 2),
        None
    );
    assert_eq!(
        names(iso_chnl_speakers(&chnl_body(0, &[0, 1, 8, 9]), 4)),
        Some(vec!["FL", "FR", "BL", "BR"])
    );
    assert_eq!(
        names(iso_chnl_speakers(&chnl_body(0, &[126, 0, 0, 0, 2, 50]), 3)),
        Some(vec!["UNK", "FC", "UNK"])
    );
    assert_eq!(iso_chnl_speakers(&chnl_body(0, &[0, 1]), 3), None);
    assert_eq!(iso_chnl_speakers(&chnl_body(0, &[127, 127]), 2), None);
    assert_eq!(iso_chnl_speakers(&[2, 0, 0, 1], 2), None);
}

#[test]
fn mp4_moov_short_chnl_and_chan_boxes_do_not_panic() {
    for extra in 0..=3 {
        let pad = vec![0u8; extra];
        let mut trak_body = boxed(*b"chnl", &[&pad]);
        trak_body.extend_from_slice(&[0u8; 8]);
        let moov = boxed(*b"moov", &[&boxed(*b"trak", &[&trak_body])]);
        assert_eq!(mp4_moov_speakers(&moov, 1, 2), None);

        let mut chan_trak = boxed(*b"chan", &[&pad]);
        chan_trak.extend_from_slice(&[0u8; 8]);
        let chan_moov = boxed(*b"moov", &[&boxed(*b"trak", &[&chan_trak])]);
        assert_eq!(mp4_moov_speakers(&chan_moov, 1, 2), None);
    }
}

#[test]
fn mp4_moov_nested_v1_sample_entries_return_none_immediately() {
    let moov = nested_v1_sample_entries(40);
    let started = Instant::now();
    assert_eq!(mp4_moov_speakers(&moov, 1, 2), None);
    assert!(
        started.elapsed().as_millis() < 200,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn mp4_moov_deeply_nested_wave_boxes_respect_depth_budget() {
    let depth = 100_000_usize;
    let mut moov = Vec::with_capacity(16 + depth * 8);
    let total = u32::try_from(16 + depth * 8).expect("total");
    moov.extend_from_slice(&total.to_be_bytes());
    moov.extend_from_slice(b"moov");
    moov.extend_from_slice(&u32::try_from(8 + depth * 8).expect("trak").to_be_bytes());
    moov.extend_from_slice(b"trak");
    for level in 0..depth {
        let size = u32::try_from((depth - level) * 8).expect("wave");
        moov.extend_from_slice(&size.to_be_bytes());
        moov.extend_from_slice(b"wave");
    }
    assert_eq!(mp4_moov_speakers(&moov, 1, 2), None);
}

#[test]
fn mp4_moov_reads_quicktime_v1_and_iso_v1_sample_entries() {
    let chan_box = boxed(*b"chan", &[&[0u8; 4], &chan_body((114 << 16) | 3, 0, &[])]);
    let mut qt_entry_body = vec![0u8; 44];
    qt_entry_body[8..10].copy_from_slice(&1_u16.to_be_bytes());
    qt_entry_body.extend_from_slice(&chan_box);
    let qt_entry = boxed(*b"sowt", &[&qt_entry_body]);
    let qt_moov = boxed(
        *b"moov",
        &[&boxed(
            *b"trak",
            &[&boxed(
                *b"mdia",
                &[&boxed(
                    *b"minf",
                    &[&boxed(
                        *b"stbl",
                        &[&boxed(*b"stsd", &[&[0u8; 8], &qt_entry])],
                    )],
                )],
            )],
        )],
    );
    assert_eq!(
        names(mp4_moov_speakers(&qt_moov, 1, 3)),
        Some(vec!["FC", "FL", "FR"])
    );

    let chnl_box = boxed(*b"chnl", &[&[0u8; 4], &chnl_body(3, &[0; 8])]);
    let pcm_box = boxed(*b"pcmC", &[&[0u8; 6]]);
    let mut iso_entry_body = vec![0u8; 28];
    iso_entry_body[8..10].copy_from_slice(&1_u16.to_be_bytes());
    iso_entry_body.extend_from_slice(&chnl_box);
    iso_entry_body.extend_from_slice(&pcm_box);
    let iso_entry = boxed(*b"ipcm", &[&iso_entry_body]);
    let iso_moov = boxed(
        *b"moov",
        &[&boxed(
            *b"trak",
            &[&boxed(
                *b"mdia",
                &[&boxed(
                    *b"minf",
                    &[&boxed(
                        *b"stbl",
                        &[&boxed(*b"stsd", &[&[0u8; 8], &iso_entry])],
                    )],
                )],
            )],
        )],
    );
    assert_eq!(
        names(mp4_moov_speakers(&iso_moov, 1, 3)),
        Some(vec!["FC", "FL", "FR"])
    );
}

#[test]
fn mp4_moov_handles_truncated_entry_short_tkhd_and_malformed_sizes() {
    let mut tkhd_payload = vec![0u8; 84];
    tkhd_payload[12..16].copy_from_slice(&1_u32.to_be_bytes());
    let tkhd = boxed(*b"tkhd", &[&tkhd_payload]);
    let stsd_header = [0, 0, 0, 0, 0, 0, 0, 1];
    let short_entry = boxed(*b"lpcm", &[]);
    let truncated_entry = boxed(
        *b"moov",
        &[&boxed(
            *b"trak",
            &[
                &tkhd,
                &boxed(
                    *b"mdia",
                    &[&boxed(
                        *b"minf",
                        &[&boxed(
                            *b"stbl",
                            &[&boxed(*b"stsd", &[&stsd_header, &short_entry])],
                        )],
                    )],
                ),
            ],
        )],
    );
    assert_eq!(mp4_moov_speakers(&truncated_entry, 1, 3), None);

    let short_header = boxed(
        *b"moov",
        &[&boxed(
            *b"trak",
            &[
                &boxed(*b"tkhd", &[&[0u8; 4]]),
                &boxed(*b"chan", &[&[0u8; 4], &chan_body((114 << 16) | 3, 0, &[])]),
            ],
        )],
    );
    assert_eq!(
        names(mp4_moov_speakers(&short_header, 1, 3)),
        Some(vec!["FC", "FL", "FR"])
    );

    let bad_size = [0, 0, 0, 4, b't', b'r', b'a', b'k'];
    let bad_moov = boxed(*b"moov", &[&bad_size]);
    assert_eq!(mp4_moov_speakers(&bad_moov, 1, 2), None);
}

#[test]
fn mp4_moov_handles_every_truncation_of_corpus_mov_files() {
    for (name, channels) in [("audio-lcr.mov", 3_u32), ("audio-ambisonic.mov", 4)] {
        let bytes = std::fs::read(corpus_dir().join(name)).expect(name);
        let mut moov_at = 0_usize;
        while &bytes[moov_at + 4..moov_at + 8] != b"moov" {
            let size = u32::from_be_bytes([
                bytes[moov_at],
                bytes[moov_at + 1],
                bytes[moov_at + 2],
                bytes[moov_at + 3],
            ]) as usize;
            moov_at += size;
        }
        let moov = &bytes[moov_at..];
        for len in 0..=moov.len() {
            let _ = mp4_moov_speakers(&moov[..len], 1, channels);
        }
    }
}

#[test]
fn a_track_is_named_by_its_place_among_the_audio_tracks() {
    let trak = |handler: [u8; 4], entries: u8, layout: &[u8]| {
        let mut entry = vec![0_u8; 28];
        entry.extend_from_slice(layout);
        let stsd = boxed(
            *b"stsd",
            &[&[0, 0, 0, 0, 0, 0, 0, entries], &boxed(*b"sowt", &[&entry])],
        );
        let mdia = boxed(
            *b"mdia",
            &[
                &boxed(*b"mdhd", &[&[0; 24]]),
                &boxed(*b"hdlr", &[&[0; 8], &handler, &[0; 13]]),
                &boxed(*b"minf", &[&boxed(*b"stbl", &[&stsd])]),
            ],
        );
        let tkhd = boxed(*b"tkhd", &[&[7_u8; 84]]);
        boxed(*b"trak", &[&tkhd, &mdia])
    };
    let layout = |tag: u32| boxed(*b"chan", &[&[0u8; 4], &chan_body(tag, 0, &[])]);
    let mpeg_5_1_d = layout((124 << 16) | 6);
    let mpeg_5_1_a = layout((121 << 16) | 6);
    let moov = boxed(
        *b"moov",
        &[
            &trak(*b"vide", 1, &[]),
            &trak(*b"soun", 0, &mpeg_5_1_a),
            &trak(*b"soun", 1, &mpeg_5_1_d),
            &trak(*b"soun", 1, &[]),
            &trak(*b"soun", 1, &mpeg_5_1_a),
        ],
    );
    let speakers = |number| names(mp4_moov_speakers(&moov, number, 6));
    let film = Some(vec!["FC", "FL", "FR", "SL", "SR", "LFE"]);
    let wave = Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"]);
    assert_eq!(speakers(1), film);
    assert_eq!(speakers(2), None);
    assert_eq!(speakers(3), wave);
    assert_eq!(speakers(9), wave);
}

#[test]
fn a_sample_table_gives_the_crop_the_reader_gives() {
    let stsd = |file: &[u8]| {
        let at = file
            .windows(4)
            .position(|name| name == b"stsd")
            .expect("stsd");
        let size = u32::from_be_bytes(file[at - 4..at].try_into().expect("size")) as usize;
        file[at + 4..at - 4 + size].to_vec()
    };
    let crop = ContainerCrop {
        top: 8,
        bottom: 16,
        left: 10,
        right: 20,
    };
    for (name, expected) in [
        ("h264-clap.mp4", Some(crop)),
        ("h264-clap-turned.mp4", Some(crop)),
        ("h264-bt709-copy.mp4", None),
    ] {
        let path = corpus_dir().join(name);
        let file = std::fs::read(&path).expect("corpus");
        assert_eq!(mp4_video_crop(&stsd(&file)), expected, "{name}");
        let reader = crate::open(&path).expect("open");
        let video = reader.tracks()[0].video.clone().expect("video");
        assert_eq!(video.crop, expected.unwrap_or_default(), "{name}");
    }
    let file = std::fs::read(corpus_dir().join("h264-clap.mp4")).expect("corpus");
    let table = stsd(&file);
    for length in 0..table.len() {
        let _ = mp4_video_crop(&table[..length]);
    }
}
