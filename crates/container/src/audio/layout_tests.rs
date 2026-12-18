use alpha2_media::{Speaker, SpeakerLayout};

use super::BitWriter;
use super::layout::aac_config;
use crate::{
    AacLayout, CodecLayout, ParametricStereo, aac_channel_configuration, aac_parametric_stereo,
    aac_speakers, ac3_speakers, codec_layout, codec_speakers, dts_speakers, flac_comment_speakers,
    flac_description_speakers, speakers_of_mask, wav_fmt_speakers,
};

fn speaker_names(speakers: &[Speaker]) -> Vec<&'static str> {
    speakers.iter().map(|s| s.name()).collect()
}

fn opt_names(speakers: Option<Vec<Speaker>>) -> Option<Vec<&'static str>> {
    speakers.map(|list| speaker_names(&list))
}

fn layout_names(layout: Option<SpeakerLayout>) -> Option<Vec<&'static str>> {
    layout.map(|l| speaker_names(l.speakers()))
}

fn audio_specific_config(object_type: u32, frequency: u32, configuration: u32) -> Vec<u8> {
    let mut writer = BitWriter::default();
    if object_type >= 31 {
        writer.write(5, 31);
        writer.write(6, object_type - 32);
    } else {
        writer.write(5, object_type);
    }
    writer.write(4, frequency);
    if frequency == 15 {
        writer.write(24, 48_000);
    }
    writer.write(4, configuration);
    writer.write(3, 0);
    writer.finish()
}

fn opus_head(channels: u8, family: u8) -> Vec<u8> {
    let mut head = vec![
        0u8;
        if family == 0 {
            19
        } else {
            21 + usize::from(channels)
        }
    ];
    head[..8].copy_from_slice(b"OpusHead");
    head[8] = 1;
    head[9] = channels;
    head[18] = family;
    head
}

fn fmt_chunk(channels: u16, mask: u32, format_tag: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; 40];
    bytes[0..2].copy_from_slice(&format_tag.to_le_bytes());
    bytes[2..4].copy_from_slice(&channels.to_le_bytes());
    bytes[16..18].copy_from_slice(&22_u16.to_le_bytes());
    bytes[20..24].copy_from_slice(&mask.to_le_bytes());
    bytes
}

fn pce_config(front: &str, side: &str, back: &str, lfe: u32, cc: u32, comment: &str) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.write(5, 2);
    writer.write(4, 3);
    writer.write(4, 0);
    writer.write(3, 0);
    writer.write(4, 0);
    writer.write(2, 1);
    writer.write(4, 3);
    writer.write(4, u32::try_from(front.len()).expect("front"));
    writer.write(4, u32::try_from(side.len()).expect("side"));
    writer.write(4, u32::try_from(back.len()).expect("back"));
    writer.write(2, lfe);
    writer.write(3, 0);
    writer.write(4, cc);
    writer.write(3, 0);
    for group in [front, side, back] {
        for (id, ch) in group.chars().enumerate() {
            writer.write(1, u32::from(ch == 'C'));
            writer.write(4, u32::try_from(id).expect("id"));
        }
    }
    for id in 0..lfe {
        writer.write(4, id);
    }
    for id in 0..cc {
        writer.write(1, 0);
        writer.write(4, id);
    }
    writer.align();
    writer.write(8, u32::try_from(comment.len()).expect("comment"));
    for byte in comment.bytes() {
        writer.write(8, u32::from(byte));
    }
    writer.finish()
}

fn ac3_frame(mode: u32, lfe: bool) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.write(16, 0x0b77);
    writer.write(16, 0);
    writer.write(2, 0);
    writer.write(6, 10);
    writer.write(5, 8);
    writer.write(3, 0);
    writer.write(3, mode);
    if mode == 2 {
        writer.write(2, 0);
    } else {
        if mode & 1 != 0 && mode != 1 {
            writer.write(2, 0);
        }
        if mode & 4 != 0 {
            writer.write(2, 0);
        }
    }
    writer.write(1, u32::from(lfe));
    let mut bytes = writer.finish();
    bytes.resize(32, 0);
    bytes
}

fn eac3_frame(
    dependent: bool,
    mode: u32,
    lfe: bool,
    channel_map: Option<u32>,
    blocks: u32,
    size: usize,
) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.write(16, 0x0b77);
    writer.write(2, u32::from(dependent));
    writer.write(3, 0);
    writer.write(11, u32::try_from(size / 2 - 1).expect("size"));
    writer.write(2, 0);
    writer.write(2, blocks);
    writer.write(3, mode);
    writer.write(1, u32::from(lfe));
    writer.write(5, 16);
    writer.write(5, 27);
    writer.write(1, 0);
    if mode == 0 {
        writer.write(5, 27);
        writer.write(1, 0);
    }
    if dependent {
        writer.write(1, u32::from(channel_map.is_some()));
        if let Some(map) = channel_map {
            writer.write(16, map);
        }
    }
    let mut bytes = writer.finish();
    bytes.resize(size, 0);
    bytes
}

fn dts_frame(mode: u32, lfe: u32, extension: Option<u32>) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.write(32, 0x7ffe_8001);
    writer.write(1, 1);
    writer.write(5, 31);
    writer.write(1, 0);
    writer.write(7, 15);
    writer.write(14, 1023);
    writer.write(6, mode);
    writer.write(4, 13);
    writer.write(5, 15);
    writer.write(1, 0);
    writer.write(4, 0);
    writer.write(3, extension.unwrap_or(0));
    writer.write(1, u32::from(extension.is_some()));
    writer.write(1, 0);
    writer.write(2, lfe);
    let mut bytes = writer.finish();
    bytes.resize(1024, 0);
    bytes
}

fn vorbis_comment_block(comments: &[&str]) -> Vec<u8> {
    let vendor = b"alpha2";
    let mut block = Vec::new();
    block.extend_from_slice(&u32::try_from(vendor.len()).expect("vendor").to_le_bytes());
    block.extend_from_slice(vendor);
    block.extend_from_slice(
        &u32::try_from(comments.len())
            .expect("comments")
            .to_le_bytes(),
    );
    for comment in comments {
        block.extend_from_slice(&u32::try_from(comment.len()).expect("len").to_le_bytes());
        block.extend_from_slice(comment.as_bytes());
    }
    block
}

fn flac_head(comments: &[&str]) -> Vec<u8> {
    let mut stream_info = [0u8; 34];
    stream_info[12] = 0b0000_0110;
    let block = vorbis_comment_block(comments);
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    out.extend_from_slice(&[0, 0, 0, 34]);
    out.extend_from_slice(&stream_info);
    let len = block.len();
    out.push(0x80 | 4);
    out.push(u8::try_from((len >> 16) & 0xff).expect("hi"));
    out.push(u8::try_from((len >> 8) & 0xff).expect("mid"));
    out.push(u8::try_from(len & 0xff).expect("lo"));
    out.extend_from_slice(&block);
    out
}

#[test]
fn channel_mask_names_speakers_in_bit_order() {
    assert_eq!(
        speaker_names(&speakers_of_mask(0x7)),
        vec!["FL", "FR", "FC"]
    );
    assert_eq!(
        speaker_names(&speakers_of_mask(0x33)),
        vec!["FL", "FR", "BL", "BR"]
    );
    assert_eq!(
        speaker_names(&speakers_of_mask((1_u64 << 20) | (1_u64 << 35))),
        vec!["UNK", "LFE2"]
    );
}

#[test]
fn wav_extensible_channel_mask_matches_channel_count() {
    assert_eq!(
        layout_names(wav_fmt_speakers(&fmt_chunk(3, 0x7, 0xfffe), 3)),
        Some(vec!["FL", "FR", "FC"])
    );
    assert_eq!(
        layout_names(wav_fmt_speakers(&fmt_chunk(4, 0x33, 0xfffe), 4)),
        Some(vec!["FL", "FR", "BL", "BR"])
    );
    assert_eq!(wav_fmt_speakers(&fmt_chunk(4, 0x7, 0xfffe), 4), None);
    assert_eq!(wav_fmt_speakers(&fmt_chunk(2, 0, 0xfffe), 2), None);
    assert_eq!(wav_fmt_speakers(&fmt_chunk(2, 0x3, 1), 2), None);
}

#[test]
fn aac_codec_headers_lay_out_planes_like_ffmpeg() {
    let aac_cases: &[(u32, u32, &[&str])] = &[
        (1, 1, &["FC"]),
        (3, 3, &["FL", "FR", "FC"]),
        (4, 4, &["FL", "FR", "FC", "BC"]),
        (6, 6, &["FL", "FR", "FC", "LFE", "BL", "BR"]),
        (7, 8, &["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"]),
        (11, 7, &["FL", "FR", "FC", "LFE", "BL", "BR", "BC"]),
        (12, 8, &["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"]),
        (
            13,
            24,
            &[
                "FL", "FR", "FC", "LFE", "BL", "BR", "FLC", "FRC", "BC", "SL", "SR", "TC", "TFL",
                "TFC", "TFR", "TBL", "TBC", "TBR", "LFE2", "TSL", "TSR", "BFC", "BFL", "BFR",
            ],
        ),
        (14, 8, &["FL", "FR", "FC", "LFE", "BL", "BR", "TFL", "TFR"]),
    ];
    for &(configuration, channels, expected) in aac_cases {
        let config = audio_specific_config(2, 3, configuration);
        assert_eq!(
            aac_channel_configuration(&config),
            Some(u8::try_from(configuration).expect("cfg"))
        );
        assert_eq!(
            opt_names(codec_speakers(Some("aac"), Some(&config), channels, None)),
            Some(expected.to_vec())
        );
    }
    assert_eq!(
        aac_channel_configuration(&audio_specific_config(42, 15, 5)),
        Some(5)
    );
    assert_eq!(
        codec_speakers(Some("aac"), Some(&audio_specific_config(2, 3, 0)), 6, None),
        None
    );
    assert_eq!(
        opt_names(codec_speakers(
            Some("aac"),
            Some(&audio_specific_config(2, 3, 0)),
            2,
            None
        )),
        Some(vec!["FL", "FR"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("aac"), None, 3, None)),
        Some(vec!["FL", "FR", "FC"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("aac"), None, 8, None)),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"])
    );
    assert_eq!(codec_speakers(Some("aac"), None, 7, None), None);
}

#[test]
fn opus_vorbis_flac_and_mp3_headers_lay_out_planes_like_ffmpeg() {
    assert_eq!(
        opt_names(codec_speakers(
            Some("opus"),
            Some(&opus_head(3, 1)),
            3,
            None
        )),
        Some(vec!["FL", "FR", "FC"])
    );
    assert_eq!(
        opt_names(codec_speakers(
            Some("opus"),
            Some(&opus_head(6, 1)),
            6,
            None
        )),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR"])
    );
    assert_eq!(
        opt_names(codec_speakers(
            Some("opus"),
            Some(&opus_head(2, 0)),
            2,
            None
        )),
        Some(vec!["FL", "FR"])
    );
    assert_eq!(
        codec_speakers(Some("opus"), Some(&opus_head(4, 2)), 4, None),
        None
    );
    assert_eq!(
        codec_speakers(Some("opus"), Some(&opus_head(4, 0)), 4, None),
        None
    );
    assert_eq!(
        opt_names(codec_speakers(Some("vorbis"), None, 7, None)),
        Some(vec!["FL", "FR", "FC", "LFE", "BC", "SL", "SR"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("flac"), None, 5, None)),
        Some(vec!["FL", "FR", "FC", "SL", "SR"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("flac"), None, 4, None)),
        Some(vec!["FL", "FR", "BL", "BR"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("mp3"), None, 1, None)),
        Some(vec!["FC"])
    );
    assert_eq!(codec_speakers(Some("ac3"), None, 6, None), None);
    assert_eq!(codec_speakers(Some("vorbis"), None, 9, None), None);
}

#[test]
fn aac_program_config_element_matches_ffmpeg_assignments() {
    let declared = |config: &[u8]| match aac_speakers(config) {
        AacLayout::Declared(speakers) => Some(speaker_names(&speakers)),
        AacLayout::Unspecified | AacLayout::Invalid => None,
    };
    assert_eq!(
        declared(&pce_config("C", "", "C", 0, 0, "")),
        Some(vec!["FL", "FR", "BL", "BR"])
    );
    assert_eq!(
        declared(&pce_config("SC", "", "C", 1, 0, "")),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR"])
    );
    assert_eq!(
        declared(&pce_config("SC", "", "CS", 0, 0, "")),
        Some(vec!["FL", "FR", "FC", "BL", "BR", "BC"])
    );
    assert_eq!(
        declared(&pce_config("SC", "", "CC", 1, 0, "")),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"])
    );
    assert_eq!(
        declared(&pce_config("SC", "", "", 0, 1, "alpha2")),
        Some(vec!["FL", "FR", "FC"])
    );
    assert_eq!(
        aac_speakers(&pce_config("CS", "", "", 1, 0, "")),
        AacLayout::Unspecified
    );
    assert_eq!(
        aac_speakers(&pce_config("SC", "C", "", 0, 0, "")),
        AacLayout::Unspecified
    );
    assert_eq!(
        codec_speakers(
            Some("aac"),
            Some(&pce_config("CS", "", "", 1, 0, "")),
            4,
            None
        ),
        None
    );
    assert_eq!(
        codec_layout(
            Some("aac"),
            Some(&pce_config("CS", "", "", 1, 0, "")),
            4,
            None
        ),
        CodecLayout::Unspecified
    );
    let full = pce_config("SC", "", "C", 0, 0, "");
    let truncated = &full[..5];
    assert_eq!(aac_speakers(truncated), AacLayout::Invalid);
    assert_eq!(codec_speakers(Some("aac"), Some(truncated), 5, None), None);

    let mut ps = BitWriter::default();
    ps.write(5, 29);
    ps.write(4, 6);
    ps.write(4, 1);
    ps.write(4, 3);
    ps.write(5, 2);
    ps.write(3, 0);
    let ps_bytes = ps.finish();
    assert_eq!(declared(&ps_bytes), Some(vec!["FL", "FR"]));
    assert_eq!(
        opt_names(codec_speakers(Some("aac"), Some(&ps_bytes), 2, None)),
        Some(vec!["FL", "FR"])
    );
}

#[test]
fn ac3_and_eac3_frames_lay_out_planes_like_ffmpeg() {
    assert_eq!(
        opt_names(ac3_speakers(&ac3_frame(7, true))),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );
    assert_eq!(
        opt_names(ac3_speakers(&ac3_frame(4, false))),
        Some(vec!["FL", "FR", "BC"])
    );
    assert_eq!(
        opt_names(ac3_speakers(&ac3_frame(0, false))),
        Some(vec!["FL", "FR"])
    );
    assert_eq!(
        opt_names(codec_speakers(
            Some("ac3"),
            None,
            6,
            Some(&ac3_frame(7, true))
        )),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );

    let independent = eac3_frame(false, 7, true, None, 3, 64);
    let back_pair = eac3_frame(true, 2, false, Some(1 << 9), 3, 64);
    let mut packet = Vec::new();
    packet.extend_from_slice(&independent);
    packet.extend_from_slice(&back_pair);
    assert_eq!(
        opt_names(ac3_speakers(&packet)),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("eac3"), None, 8, Some(&packet))),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"])
    );

    let other_blocks = eac3_frame(true, 2, false, Some(1 << 9), 2, 64);
    let mut mismatched = Vec::new();
    mismatched.extend_from_slice(&independent);
    mismatched.extend_from_slice(&other_blocks);
    assert_eq!(
        opt_names(ac3_speakers(&mismatched)),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );

    let unmapped = eac3_frame(true, 2, false, None, 3, 64);
    let mut with_unmapped = Vec::new();
    with_unmapped.extend_from_slice(&independent);
    with_unmapped.extend_from_slice(&unmapped);
    assert_eq!(ac3_speakers(&with_unmapped).map(|s| s.len()), Some(6));

    assert_eq!(ac3_speakers(&back_pair), None);
    assert_eq!(
        codec_speakers(Some("eac3"), None, 2, Some(&back_pair)),
        None
    );
    assert_eq!(
        codec_speakers(Some("ac3"), None, 5, Some(&ac3_frame(7, true))),
        None
    );
}

#[test]
fn dts_core_lays_out_planes_like_ffmpeg() {
    assert_eq!(
        opt_names(dts_speakers(&dts_frame(9, 1, None))),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );
    assert_eq!(
        opt_names(dts_speakers(&dts_frame(7, 0, None))),
        Some(vec!["FL", "FR", "FC", "BC"])
    );
    assert_eq!(
        opt_names(dts_speakers(&dts_frame(9, 1, Some(2)))),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );
    let core = dts_frame(9, 1, None);
    let swapped: Vec<u8> = (0..core.len()).map(|index| core[index ^ 1]).collect();
    assert_eq!(
        opt_names(dts_speakers(&swapped)),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );
    assert_eq!(
        opt_names(codec_speakers(Some("dts"), None, 6, Some(&core))),
        Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"])
    );
    assert_eq!(dts_speakers(&dts_frame(9, 1, Some(0))), None);
    assert_eq!(dts_speakers(&dts_frame(9, 1, Some(6))), None);
    let mut substream = core;
    substream.extend_from_slice(&[0x64, 0x58, 0x20, 0x25, 0, 0, 0, 0]);
    assert_eq!(dts_speakers(&substream), None);
    assert_eq!(dts_speakers(&dts_frame(9, 3, None)), None);
    let mut hd_only = vec![0x64, 0x58, 0x20, 0x25];
    hd_only.resize(64, 0);
    assert_eq!(dts_speakers(&hd_only), None);
}

#[test]
fn flac_channel_mask_comment_matches_ffmpeg_strtol_rules() {
    let four_zero = Some(vec!["FL", "FR", "FC", "BC"]);
    assert_eq!(
        layout_names(flac_comment_speakers(
            &vorbis_comment_block(&["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107"]),
            4
        )),
        four_zero
    );
    for value in ["263", "0407", "0X107", " +0x107;0x33", "263 speakers"] {
        let entry = format!("waveformatextensible_channel_mask={value}");
        assert_eq!(
            layout_names(flac_comment_speakers(
                &vorbis_comment_block(&["TITLE=x", &entry]),
                4
            )),
            four_zero,
            "{value}"
        );
    }
    assert_eq!(
        layout_names(flac_comment_speakers(
            &vorbis_comment_block(&[
                "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107",
                "WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x33",
            ]),
            4
        )),
        four_zero
    );
    for value in ["0", "0x40000", "-263", "0x7", "speakers"] {
        let entry = format!("WAVEFORMATEXTENSIBLE_CHANNEL_MASK={value}");
        assert_eq!(
            flac_comment_speakers(&vorbis_comment_block(&[&entry]), 4),
            None,
            "{value}"
        );
    }
    assert_eq!(
        layout_names(flac_description_speakers(
            &flac_head(&["WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x107"]),
            4
        )),
        four_zero
    );
}

fn sync_extension_config(ps_present: Option<u32>) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.write(5, 2);
    writer.write(4, 7);
    writer.write(4, 1);
    writer.write(3, 0);
    writer.write(11, 0x2b7);
    writer.write(5, 5);
    writer.write(1, 1);
    writer.write(4, 4);
    if let Some(flag) = ps_present {
        writer.write(11, 0x548);
        writer.write(1, flag);
    }
    writer.finish()
}

fn rate_and_count(config: &[u8]) -> Option<(u32, u32)> {
    crate::mp4::describe::audio_specific_config(config)
}

#[test]
fn mono_sbr_without_parametric_stereo_signalling_stays_one_channel() {
    for config in [
        &[0x2b, 0x09, 0x88, 0x00][..],
        &[0x13, 0x88, 0x56, 0xe5, 0xa0][..],
    ] {
        assert_eq!(
            (
                rate_and_count(config).map(|(_, count)| count),
                aac_parametric_stereo(Some(config))
            ),
            (Some(1), ParametricStereo::Possible),
            "{config:02x?}"
        );
    }
    assert_eq!(rate_and_count(&[0x2b, 0x09, 0x88, 0x00]), Some((48_000, 1)));
    assert_eq!(
        rate_and_count(&[0x13, 0x88, 0x56, 0xe5, 0xa0]),
        Some((44_100, 1))
    );
}

#[test]
fn signalled_parametric_stereo_on_a_mono_core_is_two_channels() {
    let v2 = sync_extension_config(Some(1));
    assert_eq!(
        (rate_and_count(&v2), aac_parametric_stereo(Some(&v2))),
        (Some((44_100, 2)), ParametricStereo::Signalled)
    );
    let ruled_out = sync_extension_config(Some(0));
    assert_eq!(
        (
            rate_and_count(&ruled_out),
            aac_parametric_stereo(Some(&ruled_out))
        ),
        (Some((44_100, 1)), ParametricStereo::Absent)
    );
    let explicit = [0xeb, 0x09, 0x88, 0x00];
    assert_eq!(
        (
            rate_and_count(&explicit),
            aac_parametric_stereo(Some(&explicit))
        ),
        (Some((48_000, 2)), ParametricStereo::Signalled)
    );
}

#[test]
fn plain_aac_lc_leaves_parametric_stereo_to_the_decoder_only_when_mono() {
    assert_eq!(
        (
            rate_and_count(&[0x11, 0x88]),
            aac_parametric_stereo(Some(&[0x11, 0x88]))
        ),
        (Some((48_000, 1)), ParametricStereo::Possible)
    );
    assert_eq!(
        aac_parametric_stereo(Some(&[0x11, 0x90])),
        ParametricStereo::Absent
    );
    assert_eq!(
        aac_parametric_stereo(Some(&[0x11, 0x88, 0x56, 0xe5, 0x00])),
        ParametricStereo::Absent
    );
    assert_eq!(aac_parametric_stereo(None), ParametricStereo::Possible);
    assert_eq!(
        aac_parametric_stereo(Some(&[0x11])),
        ParametricStereo::Absent
    );
}

#[test]
fn explicit_sample_rates_parse_and_reserved_ones_do_not() {
    assert_eq!(
        rate_and_count(&audio_specific_config(2, 15, 2)),
        Some((48_000, 2))
    );
    assert_eq!(
        aac_channel_configuration(&audio_specific_config(42, 15, 5)),
        Some(5)
    );
    for index in [13, 14] {
        assert_eq!(rate_and_count(&audio_specific_config(2, index, 2)), None);
    }
    let mut zero = BitWriter::default();
    zero.write(5, 2);
    zero.write(4, 15);
    zero.write(24, 0);
    zero.write(4, 2);
    zero.write(3, 0);
    assert_eq!(rate_and_count(&zero.finish()), None);
}

#[test]
fn a_short_explicit_sbr_config_reads_its_core_and_output_rates() {
    let config = aac_config(&[0x2b, 0x11, 0x88]).expect("parses");
    assert_eq!(
        (
            config.core_rate,
            config.core_frame,
            config.output_rate,
            config.channels
        ),
        (24_000, 1_024, 48_000, 2)
    );
    let explicit = aac_config(&[0x2b, 0x09, 0x88, 0x00]).expect("parses");
    assert_eq!(
        (
            explicit.core_rate,
            explicit.core_frame,
            explicit.output_rate
        ),
        (24_000, 1_024, 48_000)
    );
}

#[test]
fn an_in_band_program_config_keeps_its_rate_without_speakers() {
    assert_eq!(rate_and_count(&[0x11, 0x80]), Some((48_000, 0)));
    assert_eq!(aac_speakers(&[0x11, 0x80]), AacLayout::Invalid);
}

#[test]
fn a_dependent_frame_after_an_ac3_core_adds_its_speakers() {
    let mut packet = ac3_frame(7, true);
    packet.resize(320, 0);
    packet.extend_from_slice(&eac3_frame(true, 2, false, Some(1 << 9), 3, 64));
    assert_eq!(
        opt_names(ac3_speakers(&packet)),
        Some(vec!["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"])
    );
}

#[test]
fn an_ac3_core_keeps_its_speakers_without_a_matching_dependent_frame() {
    let core = Some(vec!["FL", "FR", "FC", "LFE", "SL", "SR"]);
    let mut other_blocks = ac3_frame(7, true);
    other_blocks.resize(320, 0);
    other_blocks.extend_from_slice(&eac3_frame(true, 2, false, Some(1 << 9), 0, 64));
    assert_eq!(opt_names(ac3_speakers(&other_blocks)), core);
    let mut short = ac3_frame(7, true);
    short.extend_from_slice(&eac3_frame(true, 2, false, Some(1 << 9), 3, 64));
    assert_eq!(opt_names(ac3_speakers(&short)), core);
}

#[test]
fn ac3_frame_sizes_follow_the_bit_rate_and_sample_rate() {
    assert_eq!(
        [(0, 0), (0, 1), (1, 1), (37, 1), (37, 2), (30, 1)]
            .map(|(code, rate)| super::layout::ac3_frame_words(code, rate)),
        [64, 69, 70, 1394, 1920, 975]
    );
}
