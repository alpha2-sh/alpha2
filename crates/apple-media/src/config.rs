//! Codec configuration records read and written for the frameworks.

use alpha2_container::parameter_sets::{ParameterSetCodec, sets_of_first_sequence};

/// The first SPS and its PPS of an `avcC` record, and its NAL length size.
/// `CMVideoFormatDescriptionCreateFromH264ParameterSets` refuses several different SPS with -12710
/// (macOS 27.2), and the iOS 26 simulator's decoder fails at the first picture when a PPS names an
/// SPS it was not given.
pub(crate) fn avc_parameter_sets(record: &[u8]) -> Option<(Vec<&[u8]>, usize)> {
    let length_size = usize::from(record.get(4)? & 3) + 1;
    let used = sets_of_first_sequence(ParameterSetCodec::H264, record);
    let mut sets = Vec::new();
    let mut at = 5;
    for mask in [0x1f, 0xff] {
        let count = record.get(at)? & mask;
        at += 1;
        for index in 0..count {
            let (unit, next) = length_prefixed(record, at)?;
            if used.contains(&unit) && (mask == 0xff || index == 0) {
                sets.push(unit);
            }
            at = next;
        }
    }
    Some((sets, length_size))
}

/// The VPS, the first SPS of each layer and the PPS of an `hvcC` record, without the base layer's PPS
/// of another SPS, and its NAL length size.
/// `CMVideoFormatDescriptionCreateFromHEVCParameterSets` refuses several different SPS with -12712
/// (macOS 27.2), and SEI.
pub(crate) fn hevc_parameter_sets(record: &[u8]) -> Option<(Vec<&[u8]>, usize)> {
    let length_size = alpha2_container::parameter_sets::hevc_nal_length_size(record)?;
    let arrays = *record.get(22)?;
    let used = sets_of_first_sequence(ParameterSetCodec::Hevc, record);
    let mut sets = Vec::new();
    let mut layers = Vec::new();
    let mut at = 23;
    for _ in 0..arrays {
        let count = u16::from_be_bytes([*record.get(at + 1)?, *record.get(at + 2)?]);
        at += 3;
        for _ in 0..count {
            let (unit, next) = length_prefixed(record, at)?;
            let header = u16::from_be_bytes([*unit.first()?, *unit.get(1)?]);
            let layer = (header >> 3) & 0x3f;
            let wanted = match (header >> 9) & 0x3f {
                33 if layers.contains(&layer) => false,
                33 => {
                    layers.push(layer);
                    true
                }
                34 => layer != 0 || used.contains(&unit),
                kind => kind == 32,
            };
            if wanted {
                sets.push(unit);
            }
            at = next;
        }
    }
    Some((sets, length_size))
}

fn length_prefixed(record: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let length = usize::from(u16::from_be_bytes([*record.get(at)?, *record.get(at + 1)?]));
    Some((record.get(at + 2..at + 2 + length)?, at + 2 + length))
}

/// The decoder-specific info (`DecoderSpecificInfo`, tag 5) inside an `ES_Descriptor`, which may
/// follow an `esds` box's version and flags.
pub(crate) fn es_specific_info(descriptor: &[u8]) -> Option<&[u8]> {
    // A descriptor: tag, a size in 7-bit groups, then the body.
    fn split(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let (&tag, mut rest) = bytes.split_first()?;
        let mut size = 0_usize;
        for _ in 0..4 {
            let (&byte, tail) = rest.split_first()?;
            rest = tail;
            size = size << 7 | usize::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                break;
            }
        }
        let (body, after) = rest.split_at_checked(size)?;
        Some((tag, body, after))
    }
    let start = if descriptor.first() == Some(&3) { 0 } else { 4 };
    let (tag, es, _) = split(descriptor.get(start..)?)?;
    if tag != 3 {
        return None;
    }
    // ES_ID, then flags naming optional fields: a dependency (2 bytes), a URL, an OCR id (2).
    let flags = *es.get(2)?;
    let mut at = 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + usize::from(*es.get(at)?);
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    let (tag, config, _) = split(es.get(at..)?)?;
    if tag != 4 {
        return None;
    }
    let (tag, specific, _) = split(config.get(13..)?)?;
    (tag == 5).then_some(specific)
}

/// `packet`, a raw AAC-LC frame of the `AudioSpecificConfig` `config`, behind an ADTS header
/// (ISO/IEC 13818-7 6.2). `None` for a config ADTS cannot name.
pub(crate) fn adts_packet(config: &[u8], packet: &[u8]) -> Option<Vec<u8>> {
    let (first, second) = (*config.first()?, *config.get(1)?);
    let object_type = first >> 3;
    let rate_index = (first & 7) << 1 | second >> 7;
    let channels = second >> 3 & 0xf;
    if object_type != 2 || rate_index > 12 || !(1..=7).contains(&channels) {
        return None;
    }
    let size = u32::try_from(packet.len() + 7)
        .ok()
        .filter(|size| *size < 1 << 13)?;
    let [_, high, middle, low] = (size << 5).to_be_bytes();
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&[
        0xff,
        0xf1,
        1 << 6 | rate_index << 2 | channels >> 2,
        channels << 6 | high,
        middle,
        low | 0x1f,
        0xfc,
    ]);
    out.extend_from_slice(packet);
    Some(out)
}

/// Samples at 48 kHz an Opus packet decodes to, from its TOC byte (RFC 6716 3.1).
pub(crate) fn opus_packet_frames(packet: &[u8]) -> Option<usize> {
    let toc = *packet.first()?;
    let config = usize::from(toc >> 3);
    let frame = match config {
        0..=11 => [480, 960, 1_920, 2_880][config % 4],
        12..=15 => [480, 960][config % 2],
        _ => [120, 240, 480, 960][config % 4],
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => usize::from(packet.get(1)? & 0x3f),
    };
    Some(frame * count)
}

/// Samples an MPEG audio Layer III frame decodes to: 1152 for MPEG-1, 576 for MPEG-2 and 2.5.
pub(crate) fn mp3_packet_frames(packet: &[u8]) -> Option<usize> {
    let header = packet.get(..2)?;
    if header[0] != 0xff || header[1] & 0xe0 != 0xe0 {
        return None;
    }
    Some(if header[1] >> 3 & 3 == 3 { 1_152 } else { 576 })
}

/// An MPEG-4 descriptor: its tag, a four-byte expandable size, then `body`.
fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len()).unwrap_or(u32::MAX);
    let mut out = vec![tag];
    for shift in [21, 14, 7] {
        out.push(0x80 | ((size >> shift) & 0x7f) as u8);
    }
    out.push((size & 0x7f) as u8);
    out.extend_from_slice(body);
    out
}

/// An `ES_Descriptor` carrying `specific` (the decoder-specific info) for `object_type` in
/// stream type `stream_type` (ISO/IEC 14496-1 7.2.6.5).
pub(crate) fn es_descriptor(object_type: u8, stream_type: u8, specific: &[u8]) -> Vec<u8> {
    let mut config = vec![object_type, stream_type << 2 | 1];
    config.extend_from_slice(&[0; 11]); // bufferSizeDB, maxBitrate, avgBitrate
    config.extend_from_slice(&descriptor(5, specific));
    let mut es = vec![0, 1, 0]; // ES_ID 1, no dependence, URL or OCR stream
    es.extend_from_slice(&descriptor(4, &config));
    es.extend_from_slice(&descriptor(6, &[2])); // SLConfigDescriptor, predefined MP4
    descriptor(3, &es)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_frame_counts_come_from_their_headers() {
        assert_eq!(opus_packet_frames(&[0xfc]), Some(960));
        assert_eq!(opus_packet_frames(&[0x7b, 0x03]), Some(2_880));
        assert_eq!(opus_packet_frames(&[0x09]), Some(1_920));
        assert_eq!(mp3_packet_frames(&[0xff, 0xfb]), Some(1_152));
        assert_eq!(mp3_packet_frames(&[0xff, 0xf3]), Some(576));
        assert_eq!(mp3_packet_frames(&[0xff, 0xe3]), Some(576));
        assert_eq!(mp3_packet_frames(&[0x49, 0x44]), None);
    }

    #[test]
    fn an_adts_header_names_the_config_and_the_size() {
        let packet = adts_packet(&[0x13, 0x10], &[0xab; 300]).expect("stereo at 24 kHz");
        assert_eq!(packet.len(), 307);
        assert_eq!(packet[..7], [0xff, 0xf1, 0x58, 0x80, 0x26, 0x7f, 0xfc]);
        assert_eq!(adts_packet(&[0x2b, 0x11, 0x88], &[0xab; 300]), None);
        assert_eq!(adts_packet(&[0x13, 0x00], &[0xab; 300]), None);
        assert_eq!(adts_packet(&[0x13, 0x10], &[0xab; 8_185]), None);
    }

    #[test]
    fn es_descriptor_sizes_nest() {
        let es = es_descriptor(0x40, 5, &[0x12, 0x10]);
        assert_eq!(es_specific_info(&es), Some(&[0x12, 0x10][..]));
        let mut boxed = vec![0; 4];
        boxed.extend_from_slice(&es);
        assert_eq!(es_specific_info(&boxed), Some(&[0x12, 0x10][..]));
        assert_eq!(es[0], 3);
        assert_eq!(usize::from(es[4]), es.len() - 5);
        assert_eq!(
            &es[es.len() - 13..es.len() - 6],
            &[5, 0x80, 0x80, 0x80, 2, 0x12, 0x10]
        );
    }
}
