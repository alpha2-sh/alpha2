//! Removes the `user_data_unregistered` SEI `VideoToolbox` writes into its H.264 and HEVC output.
//!
//! The SEI (payload type 5, Apple's UUID `47564adc-5c4c-433f-94ef-c5113cd143a8`)
//! carries encoder state that differs between runs and no decoder reads it, so dropping
//! it makes exports repeatable.

use alpha2_media::VideoCodec;

const APPLE_UUID: [u8; 16] = [
    0x47, 0x56, 0x4a, 0xdc, 0x5c, 0x4c, 0x43, 0x3f, 0x94, 0xef, 0xc5, 0x11, 0x3c, 0xd1, 0x43, 0xa8,
];

const USER_DATA_UNREGISTERED: u32 = 5;

/// `data`, a packet of `codec`, without Apple's SEI NAL units, or `None` when it has none.
///
/// A packet is Annex B when it begins with a four-byte start code or its bytes do not divide into
/// four-byte lengths and their units.
#[must_use]
pub fn strip_bytes(codec: VideoCodec, data: &[u8]) -> Option<Vec<u8>> {
    const LONG_START_CODE: [u8; 4] = [0, 0, 0, 1];
    let units = if data.starts_with(&LONG_START_CODE) {
        annex_b_units(data)
    } else {
        length_prefixed_units(data).unwrap_or_else(|| annex_b_units(data))
    };
    let removed = |unit: &Unit| is_apple_sei(codec, &data[unit.payload.clone()]);
    if !units.iter().any(removed) {
        return None;
    }
    let mut kept = Vec::with_capacity(data.len());
    for unit in units.iter().filter(|unit| !removed(unit)) {
        kept.extend_from_slice(&data[unit.whole.clone()]);
    }
    Some(kept)
}

/// One NAL unit with and without its start code or length prefix.
struct Unit {
    whole: std::ops::Range<usize>,
    payload: std::ops::Range<usize>,
}

fn start_code_length(data: &[u8], at: usize) -> Option<usize> {
    match data.get(at..) {
        Some([0, 0, 1, ..]) => Some(3),
        Some([0, 0, 0, 1, ..]) => Some(4),
        _ => None,
    }
}

/// The NAL units of an Annex B buffer. Zero bytes before the next start code stay with the unit
/// before it (`trailing_zero_8bits`).
fn annex_b_units(data: &[u8]) -> Vec<Unit> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 <= data.len() {
        if let Some(length) = start_code_length(data, at) {
            starts.push((at, at + length));
            at += length;
        } else {
            at += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, &(start, payload))| {
            let end = starts.get(index + 1).map_or(data.len(), |next| next.0);
            Unit {
                whole: start..end,
                payload: payload..end,
            }
        })
        .collect()
}

/// The NAL units of a four-byte length-prefixed buffer, or `None` when a length overruns.
fn length_prefixed_units(data: &[u8]) -> Option<Vec<Unit>> {
    let mut units = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let length = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?);
        let end = (at + 4).checked_add(usize::try_from(length).ok()?)?;
        if end > data.len() {
            return None;
        }
        units.push(Unit {
            whole: at..end,
            payload: at + 4..end,
        });
        at = end;
    }
    Some(units)
}

/// The messages of `unit` when it is an SEI NAL unit (ITU-T H.264 Table 7-1, ITU-T H.265
/// Table 7-1).
fn sei_messages(codec: VideoCodec, unit: &[u8]) -> Option<&[u8]> {
    match (codec, unit) {
        (VideoCodec::H264, [header, messages @ ..]) if header & 0x1f == 6 => Some(messages),
        (VideoCodec::Hevc, [header, _, messages @ ..])
            if matches!((header >> 1) & 0x3f, 39 | 40) =>
        {
            Some(messages)
        }
        _ => None,
    }
}

fn is_apple_sei(codec: VideoCodec, unit: &[u8]) -> bool {
    let Some(messages) = sei_messages(codec, unit) else {
        return false;
    };
    let payload = unescape(messages);
    let mut at = 0;
    let mut messages = 0;
    // A message starts while more than the RBSP trailing bits (0x80) remain.
    while at < payload.len() && payload[at..] != [0x80] {
        let Some((kind, next)) = read_ff_coded(&payload, at) else {
            return false;
        };
        let Some((size, next)) = read_ff_coded(&payload, next) else {
            return false;
        };
        let Some(end) = usize::try_from(size)
            .ok()
            .and_then(|size| next.checked_add(size))
        else {
            return false;
        };
        if kind != USER_DATA_UNREGISTERED
            || end > payload.len()
            || payload.get(next..next + 16) != Some(&APPLE_UUID[..])
        {
            return false;
        }
        messages += 1;
        at = end;
    }
    messages > 0
}

/// An SEI payload type or size (`0xff` bytes adding 255 each, then the last
/// byte), and the offset after it.
fn read_ff_coded(data: &[u8], mut at: usize) -> Option<(u32, usize)> {
    let mut value = 0_u32;
    loop {
        let byte = *data.get(at)?;
        at += 1;
        value = value.checked_add(u32::from(byte))?;
        if byte != 0xff {
            return Some((value, at));
        }
    }
}

fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &byte in data {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `VideoToolbox` SEI as written at the head of an export: Apple's UUID, then 29 bytes of
    /// encoder state, still escaped.
    const APPLE_SEI: &[u8] = &[
        0x06, 0x05, 0x2d, 0x47, 0x56, 0x4a, 0xdc, 0x5c, 0x4c, 0x43, 0x3f, 0x94, 0xef, 0xc5, 0x11,
        0x3c, 0xd1, 0x43, 0xa8, 0x01, 0x00, 0x00, 0x03, 0x00, 0x01, 0x03, 0x00, 0x00, 0x03, 0x00,
        0x01, 0x02, 0x00, 0x07, 0x43, 0x60, 0x0b, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x08,
        0xb0, 0xba, 0x0c, 0x03, 0x91, 0x2b, 0x01, 0x80,
    ];
    /// The same message at the head of an HEVC export, as written.
    const APPLE_HEVC_SEI: &[u8] = &[
        0x4e, 0x01, 0x05, 0x32, 0x47, 0x56, 0x4a, 0xdc, 0x5c, 0x4c, 0x43, 0x3f, 0x94, 0xef, 0xc5,
        0x11, 0x3c, 0xd1, 0x43, 0xa8, 0x01, 0x00, 0x00, 0x03, 0x00, 0x01, 0x03, 0x00, 0x00, 0x03,
        0x00, 0x01, 0x02, 0x01, 0x31, 0x2d, 0x00, 0x0b, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
        0x10, 0x18, 0x3c, 0x0c, 0x03, 0x91, 0x3f, 0x01, 0x0d, 0xff, 0xff, 0xff, 0xff, 0x80,
    ];
    const HEVC_IDR: &[u8] = &[0x28, 0x01, 0xaf, 0x1d];
    const HEVC_SLICE: &[u8] = &[0x02, 0x01, 0xd0, 0x09];
    const IDR: &[u8] = &[0x25, 0xb8, 0x20, 0x01, 0x3f, 0x8d];
    const SLICE: &[u8] = &[0x21, 0xe1, 0x04, 0x42];
    /// A recovery-point SEI (payload type 6), which decoders read.
    const RECOVERY_POINT: &[u8] = &[0x06, 0x06, 0x01, 0xc4, 0x80];

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&[0_u8, 0, 0, 1][..], unit].concat())
            .collect()
    }

    fn length_prefixed(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&u32::try_from(unit.len()).unwrap().to_be_bytes()[..], unit].concat())
            .collect()
    }

    #[test]
    fn the_apple_user_data_sei_is_removed() {
        assert_eq!(
            strip_bytes(VideoCodec::H264, &annex_b(&[APPLE_SEI, IDR, SLICE])),
            Some(annex_b(&[IDR, SLICE]))
        );
        let mut short = vec![0, 0, 1];
        short.extend_from_slice(APPLE_SEI);
        short.extend_from_slice(&annex_b(&[IDR]));
        assert_eq!(strip_bytes(VideoCodec::H264, &short), Some(annex_b(&[IDR])));
        assert_eq!(
            strip_bytes(VideoCodec::H264, &annex_b(&[IDR, APPLE_SEI])),
            Some(annex_b(&[IDR]))
        );
        assert_eq!(
            strip_bytes(VideoCodec::H264, &length_prefixed(&[APPLE_SEI, IDR])),
            Some(length_prefixed(&[IDR]))
        );
        let mut two = APPLE_SEI[..APPLE_SEI.len() - 1].to_vec();
        two.extend_from_slice(&APPLE_SEI[1..]);
        assert!(is_apple_sei(VideoCodec::H264, &two));
    }

    #[test]
    fn other_sei_and_slices_are_untouched() {
        for packet in [
            annex_b(&[IDR, SLICE]),
            annex_b(&[RECOVERY_POINT, IDR]),
            length_prefixed(&[RECOVERY_POINT, SLICE]),
            Vec::new(),
        ] {
            assert_eq!(
                strip_bytes(VideoCodec::H264, &packet),
                None,
                "{packet:02x?}"
            );
        }
        // Apple's message beside another in one unit is kept whole.
        let mut mixed = RECOVERY_POINT[..RECOVERY_POINT.len() - 1].to_vec();
        mixed.extend_from_slice(&APPLE_SEI[1..]);
        assert!(!is_apple_sei(VideoCodec::H264, &mixed));
        assert_eq!(
            strip_bytes(VideoCodec::H264, &annex_b(&[&mixed, APPLE_SEI, IDR])),
            Some(annex_b(&[&mixed, IDR]))
        );
        let mut other = APPLE_SEI.to_vec();
        other[3] ^= 1;
        assert_eq!(
            strip_bytes(VideoCodec::H264, &annex_b(&[&other, IDR])),
            None
        );
        // Trailing zero bytes before the next start code stay with their unit.
        let mut padded = annex_b(&[APPLE_SEI, IDR]);
        padded.extend_from_slice(&[0, 0]);
        padded.extend_from_slice(&annex_b(&[SLICE]));
        let mut expected = annex_b(&[IDR]);
        expected.extend_from_slice(&[0, 0]);
        expected.extend_from_slice(&annex_b(&[SLICE]));
        assert_eq!(strip_bytes(VideoCodec::H264, &padded), Some(expected));
    }

    fn hevc(data: &[u8]) -> Option<Vec<u8>> {
        strip_bytes(VideoCodec::Hevc, data)
    }

    #[test]
    fn the_apple_user_data_sei_is_removed_from_hevc() {
        let mut suffix = APPLE_HEVC_SEI.to_vec();
        suffix[0] = 40 << 1;
        let mut of_the_alpha_layer = APPLE_HEVC_SEI.to_vec();
        of_the_alpha_layer[1] = 0x09;
        for sei in [APPLE_HEVC_SEI, &suffix, &of_the_alpha_layer] {
            assert_eq!(
                hevc(&annex_b(&[sei, HEVC_IDR, HEVC_SLICE])),
                Some(annex_b(&[HEVC_IDR, HEVC_SLICE]))
            );
            assert_eq!(
                hevc(&length_prefixed(&[HEVC_IDR, sei])),
                Some(length_prefixed(&[HEVC_IDR]))
            );
        }
    }

    #[test]
    fn hevc_messages_about_the_picture_are_kept() {
        let mastering_display = [&[0x4e, 0x01, 137, 24][..], &[0x11; 24], &[0x80]].concat();
        let light_level = [0x4e, 0x01, 144, 4, 0x03, 0xe8, 0x01, 0x90, 0x80];
        let alpha_information = [0x4e, 0x01, 0xa5, 0x04, 0x10, 0x00, 0x7f, 0x90, 0x80];
        let kept: [&[u8]; 4] = [
            &mastering_display,
            &light_level,
            &alpha_information,
            HEVC_IDR,
        ];
        assert_eq!(hevc(&annex_b(&kept)), None);
        assert_eq!(hevc(&length_prefixed(&kept)), None);
        let [first, second, third, last] = kept;
        assert_eq!(
            hevc(&length_prefixed(&[
                first,
                second,
                third,
                APPLE_HEVC_SEI,
                last
            ])),
            Some(length_prefixed(&kept))
        );
    }

    #[test]
    fn a_unit_is_read_as_its_codec_has_it() {
        let hevc_slice_with_an_h264_sei_header = [&[0x06, 0x01][..], &APPLE_SEI[1..]].concat();
        assert_eq!(hevc(&annex_b(&[&hevc_slice_with_an_h264_sei_header])), None);
        assert_eq!(hevc(&annex_b(&[APPLE_SEI])), None);
        let h264_slice_with_an_hevc_sei_header = APPLE_HEVC_SEI;
        assert_eq!(
            strip_bytes(
                VideoCodec::H264,
                &annex_b(&[h264_slice_with_an_hevc_sei_header])
            ),
            None
        );
    }

    #[test]
    fn a_length_that_looks_like_a_start_code_is_a_length() {
        let mut parameter_set = vec![0x40, 0x01];
        parameter_set.resize(0x140, 0x5a);
        let packet = length_prefixed(&[&parameter_set, APPLE_HEVC_SEI, HEVC_IDR]);
        assert!(packet.starts_with(&[0, 0, 1]));
        assert_eq!(
            hevc(&packet),
            Some(length_prefixed(&[&parameter_set, HEVC_IDR]))
        );
    }
}
