//! Which access units of an HEVC stream a decoder shows a picture for.

use crate::parameter_sets::{
    Bits, annex_b_units, configuration_units, hevc_nal_length_size, unescape,
};

/// What a decoder makes of an access unit, as [`HevcPictures::next`] tells it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HevcPicture {
    /// No picture of the base layer.
    None,
    /// The units do not parse. Only damage writes that.
    Unreadable,
    /// A picture before the first random access point of the decode.
    BeforeStart,
    /// A random access skipped leading picture of the point a decode or a sequence starts at. It
    /// is not output and may refer to pictures that are not there (ITU-T H.265 8.1.3).
    SkippedLeading,
    /// A picture the decoder outputs.
    Shown {
        /// A random access point: every picture before it in decoding order is output before it
        /// (7.4.2.2).
        random_access: bool,
        /// Units before it do not parse: an MPEG-TS packet can begin with a broken access unit,
        /// whose picture is lost.
        after_broken: bool,
        /// Pictures decoded before this one and not output yet may be dropped (C.5.2.2).
        drops_waiting: bool,
    },
    /// The stream may mark pictures as not to be output (`output_flag_present_flag`).
    MaybeHidden,
}

/// Follows the access units of an HEVC stream in decoding order.
#[derive(Clone, Debug)]
pub struct HevcPictures {
    length_size: Option<usize>,
    hides: bool,
    sequence: Sequence,
    skips_leading: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Sequence {
    Unstarted,
    Running,
    Ended,
}

const LAST_TRAILING: u8 = 5;
const RASL_N: u8 = 8;
const RASL_R: u8 = 9;
const FIRST_IRAP: u8 = 16;
const LAST_IRAP: u8 = 23;
const CRA: u8 = 21;
const FIRST_NON_VCL: u8 = 32;
const PPS: u8 = 34;
const END_OF_SEQUENCE: u8 = 36;
const END_OF_BITSTREAM: u8 = 37;
const RESERVED_NON_VCL: std::ops::RangeInclusive<u8> = 41..=47;

struct Unit<'a> {
    kind: u8,
    layer: u8,
    bytes: &'a [u8],
}

impl<'a> Unit<'a> {
    fn of(bytes: &'a [u8]) -> Option<Self> {
        let [first, second, ..] = *bytes else {
            return None;
        };
        let (forbidden, temporal_id_plus1) = (first & 0x80 != 0, second & 7);
        (!forbidden && temporal_id_plus1 != 0).then_some(Self {
            kind: (first >> 1) & 0x3f,
            layer: (first & 1) << 5 | second >> 3,
            bytes,
        })
    }

    fn hides_pictures(&self) -> bool {
        let read = || {
            let payload = unescape(self.bytes.get(2..)?);
            let mut bits = Bits::new(&payload);
            let (_pps, _sps) = (bits.ue()?, bits.ue()?);
            let _dependent_slice_segments_enabled = bits.flag()?;
            bits.flag()
        };
        self.kind == PPS && self.layer == 0 && read().unwrap_or(false)
    }

    fn no_output_of_prior_pictures(&self) -> bool {
        self.bytes.get(2).is_some_and(|byte| byte & 0x40 != 0)
    }
}

fn units(packet: &[u8], length_size: Option<usize>) -> Vec<Option<&[u8]>> {
    let Some(length_size) = length_size else {
        return annex_b_units(packet).into_iter().map(Some).collect();
    };
    let mut units = Vec::new();
    let mut at = 0;
    while at < packet.len() {
        let unit = packet.get(at..at + length_size).and_then(|length| {
            let length = length
                .iter()
                .fold(0_usize, |length, byte| length << 8 | usize::from(*byte));
            at += length_size;
            packet.get(at..at.checked_add(length)?)
        });
        units.push(unit);
        let Some(unit) = unit else {
            break;
        };
        at += unit.len();
    }
    units
}

impl HevcPictures {
    /// The pictures of the stream `extradata` (`hvcC` or Annex B) describes.
    #[must_use]
    pub fn new(extradata: &[u8]) -> Self {
        let sets = configuration_units(true, extradata).unwrap_or_else(|| annex_b_units(extradata));
        Self {
            length_size: hevc_nal_length_size(extradata),
            hides: sets
                .into_iter()
                .filter_map(Unit::of)
                .any(|set| set.hides_pictures()),
            sequence: Sequence::Unstarted,
            skips_leading: false,
        }
    }

    /// The decoder was flushed: the next packet starts a decode.
    pub fn flushed(&mut self) {
        self.sequence = Sequence::Unstarted;
        self.skips_leading = false;
    }

    /// What a decoder makes of `packet`, the access unit after the last one given.
    pub fn next(&mut self, packet: &[u8]) -> HevcPicture {
        let (mut picture, mut readable) = (None, true);
        let units = units(packet, self.length_size);
        readable &= !units.is_empty() || packet.is_empty();
        for unit in units {
            let unit = match unit {
                Some([] | [_]) => continue,
                Some(bytes) => Unit::of(bytes),
                None => None,
            };
            let Some(unit) = unit else {
                readable = false;
                continue;
            };
            if unit.layer != 0 {
                continue;
            }
            match unit.kind {
                0..FIRST_NON_VCL if picture.is_none() => {
                    picture = Some(self.picture(&unit, !readable));
                }
                PPS => self.hides |= unit.hides_pictures(),
                END_OF_SEQUENCE | END_OF_BITSTREAM if self.sequence == Sequence::Running => {
                    self.sequence = Sequence::Ended;
                }
                kind if RESERVED_NON_VCL.contains(&kind) => readable = false,
                _ => {}
            }
        }
        match picture {
            Some(HevcPicture::SkippedLeading) => HevcPicture::SkippedLeading,
            _ if self.hides => HevcPicture::MaybeHidden,
            Some(picture) => picture,
            None if readable => HevcPicture::None,
            None => HevcPicture::Unreadable,
        }
    }

    fn picture(&mut self, unit: &Unit<'_>, after_broken: bool) -> HevcPicture {
        // ITU-T H.265 7.4.2.2: the leading pictures of a random access point come before its
        // trailing ones.
        self.skips_leading &= unit.kind > LAST_TRAILING;
        match unit.kind {
            FIRST_IRAP..=LAST_IRAP => {
                let before = self.sequence;
                let starts = unit.kind != CRA || before != Sequence::Running;
                self.skips_leading = starts;
                self.sequence = Sequence::Running;
                HevcPicture::Shown {
                    random_access: true,
                    after_broken,
                    drops_waiting: starts
                        && before != Sequence::Unstarted
                        && (unit.no_output_of_prior_pictures() || unit.kind == CRA),
                }
            }
            RASL_N | RASL_R if self.skips_leading || self.sequence == Sequence::Unstarted => {
                HevcPicture::SkippedLeading
            }
            _ if self.sequence == Sequence::Unstarted => HevcPicture::BeforeStart,
            _ => HevcPicture::Shown {
                random_access: false,
                after_broken,
                drops_waiting: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HevcPicture, HevcPictures};
    use crate::parameter_sets::hevc_nal_length_size;

    const SHOWN: HevcPicture = HevcPicture::Shown {
        random_access: false,
        after_broken: false,
        drops_waiting: false,
    };
    const ACCESS: HevcPicture = HevcPicture::Shown {
        random_access: true,
        after_broken: false,
        drops_waiting: false,
    };
    const ACCESS_ALONE: HevcPicture = HevcPicture::Shown {
        random_access: true,
        after_broken: false,
        drops_waiting: true,
    };
    const AUD: (u8, u8) = (35, 0);
    const SEI: (u8, u8) = (39, 0);
    const CRA: (u8, u8) = (21, 0);
    const IDR: (u8, u8) = (19, 0);
    const TRAIL: (u8, u8) = (1, 0);
    const RASL: (u8, u8) = (8, 0);
    const END: (u8, u8) = (36, 0);

    fn record(length_size: u8) -> Vec<u8> {
        let mut record = vec![1; 23];
        record[21] = 0xfc | (length_size - 1);
        record[22] = 0;
        record
    }

    fn header(kind: u8, layer: u8) -> [u8; 2] {
        [kind << 1 | layer >> 5, (layer & 31) << 3 | 1]
    }

    fn packet(length_size: usize, units: &[(u8, u8)]) -> Vec<u8> {
        let mut packet = Vec::new();
        for &(kind, layer) in units {
            let unit = [&header(kind, layer)[..], &[0x80]].concat();
            packet.extend_from_slice(&unit.len().to_be_bytes()[8 - length_size..]);
            packet.extend_from_slice(&unit);
        }
        packet
    }

    fn follow(packets: &[&[(u8, u8)]]) -> Vec<HevcPicture> {
        let mut pictures = HevcPictures::new(&record(4));
        packets
            .iter()
            .map(|units| pictures.next(&packet(4, units)))
            .collect()
    }

    #[test]
    fn leading_pictures_are_skipped_only_after_the_point_a_sequence_starts_at() {
        let skipped = HevcPicture::SkippedLeading;
        assert_eq!(
            follow(&[&[AUD, SEI, CRA], &[RASL], &[TRAIL], &[CRA], &[(9, 0)]]),
            [ACCESS, skipped, SHOWN, ACCESS, SHOWN]
        );
        assert_eq!(
            follow(&[&[IDR], &[TRAIL, END], &[CRA], &[RASL], &[CRA], &[RASL]]),
            [ACCESS, SHOWN, ACCESS_ALONE, skipped, ACCESS, SHOWN]
        );
        assert_eq!(
            follow(&[&[CRA], &[RASL], &[TRAIL], &[RASL]]),
            [ACCESS, skipped, SHOWN, SHOWN]
        );
        let without_earlier = packet(4, &[IDR])
            .into_iter()
            .map(|byte| if byte == 0x80 { 0xc0 } else { byte })
            .collect::<Vec<_>>();
        let mut pictures = HevcPictures::new(&record(4));
        assert_eq!(pictures.next(&without_earlier), ACCESS);
        assert_eq!(pictures.next(&without_earlier), ACCESS_ALONE);
        for broken_link in 16..=18 {
            assert_eq!(
                follow(&[&[IDR], &[(broken_link, 0)], &[RASL]]),
                [ACCESS, ACCESS, skipped]
            );
        }
        assert_eq!(
            follow(&[&[RASL], &[TRAIL], &[IDR], &[TRAIL]]),
            [skipped, HevcPicture::BeforeStart, ACCESS, SHOWN]
        );
        let mut pictures = HevcPictures::new(&record(4));
        pictures.next(&packet(4, &[CRA]));
        pictures.next(&packet(4, &[CRA]));
        pictures.flushed();
        pictures.next(&packet(4, &[CRA]));
        assert_eq!(pictures.next(&packet(4, &[RASL])), skipped);
    }

    #[test]
    fn a_packet_is_judged_by_the_first_picture_unit_of_the_base_layer() {
        assert_eq!(
            follow(&[&[IDR], &[AUD, SEI], &[(21, 1), (8, 1)], &[(8, 1), TRAIL]]),
            [ACCESS, HevcPicture::None, HevcPicture::None, SHOWN]
        );
        for (length_size, bytes) in [(2, 2), (1, 1)] {
            let mut pictures = HevcPictures::new(&record(length_size));
            assert_eq!(pictures.next(&packet(bytes, &[SEI, IDR])), ACCESS);
        }
        let annex_b = [&[0, 0, 0, 1][..], &header(19, 0), &[0x80, 0, 0, 1, 0x02, 1]].concat();
        assert_eq!(HevcPictures::new(&[]).next(&annex_b), ACCESS);
    }

    #[test]
    fn broken_units_are_not_taken_for_a_packet_without_a_picture() {
        let mut pictures = HevcPictures::new(&record(4));
        pictures.next(&packet(4, &[IDR]));
        let whole = packet(4, &[SEI, TRAIL]);
        let temporal_id_zero = [&[0, 0, 0, 3][..], &[1 << 1, 0, 0x80]].concat();
        let forbidden_bit = [&[0, 0, 0, 3][..], &[0x82, 1, 0x80]].concat();
        for broken in [
            &whole[..whole.len() - 1],
            &[0, 0, 0],
            &temporal_id_zero,
            &forbidden_bit,
            &packet(4, &[(44, 0)]),
        ] {
            assert_eq!(pictures.next(broken), HevcPicture::Unreadable, "{broken:?}");
        }
        assert_eq!(pictures.next(&[]), HevcPicture::None);
        assert_eq!(
            pictures.next(&[&forbidden_bit, &whole[..]].concat()),
            HevcPicture::Shown {
                random_access: false,
                after_broken: true,
                drops_waiting: false
            }
        );
        assert_eq!(pictures.next(&[&whole[..], &forbidden_bit].concat()), SHOWN);
    }

    #[test]
    fn a_stream_that_can_hide_pictures_is_told_apart() {
        let pps = |output_flag_present: u8| {
            let payload = 0b1100_0000 | output_flag_present << 4;
            [&header(34, 0)[..], &[payload, 0x80]].concat()
        };
        let in_record = |unit: &[u8]| {
            let mut record = record(4);
            record[22] = 1;
            record.extend_from_slice(&[34, 0, 1, 0, u8::try_from(unit.len()).expect("short")]);
            record.extend_from_slice(unit);
            record
        };
        let idr = packet(4, &[IDR]);
        assert_eq!(HevcPictures::new(&in_record(&pps(0))).next(&idr), ACCESS);
        assert_eq!(
            HevcPictures::new(&in_record(&pps(1))).next(&idr),
            HevcPicture::MaybeHidden
        );
        let mut pictures = HevcPictures::new(&record(4));
        let with_set = [&[0, 0, 0, 4][..], &pps(1), &idr].concat();
        assert_eq!(pictures.next(&idr), ACCESS);
        assert_eq!(pictures.next(&with_set), HevcPicture::MaybeHidden);
        assert_eq!(pictures.next(&idr), HevcPicture::MaybeHidden);
    }

    #[test]
    fn corpus_files_start_at_their_sync_samples_and_hide_nothing() {
        use crate::{TrackKind, default_track};
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        for name in [
            "hevc-open-gop.mp4",
            "hevc-alpha.mov",
            "hevc-hvc1.mp4",
            "hevc-topleft.mp4",
            "hevc-main10-hlg.mp4",
        ] {
            let mut reader = crate::open(&corpus.join(name)).expect(name);
            let index = default_track(reader.tracks(), TrackKind::Video).expect(name);
            let track = reader.tracks()[index].clone();
            let video = track.video.expect(name);
            assert!(hevc_nal_length_size(&video.codec_private).is_some());
            let mut whole = HevcPictures::new(&video.codec_private);
            let mut skipped_after_seek = 0;
            let mut from_keyframe = whole.clone();
            while let Some(packet) = reader.next_packet(track.id).expect(name) {
                let class = whole.next(&packet.data);
                assert!(
                    matches!(class, HevcPicture::Shown { .. }),
                    "{name}: {class:?} at {}",
                    packet.pts
                );
                let mut started = HevcPictures::new(&video.codec_private);
                let starts = matches!(started.next(&packet.data), HevcPicture::Shown { .. });
                assert_eq!(packet.keyframe, starts, "{name}: packet at {}", packet.pts);
                if starts {
                    from_keyframe.flushed();
                }
                let sought = from_keyframe.next(&packet.data);
                skipped_after_seek += usize::from(sought == HevcPicture::SkippedLeading);
            }
            assert_eq!(
                skipped_after_seek > 0,
                name == "hevc-open-gop.mp4",
                "{name}"
            );
        }
    }
}
