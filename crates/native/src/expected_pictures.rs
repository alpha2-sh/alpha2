use std::cmp::Ordering;

use alpha2_container::hevc_pictures::{HevcPicture, HevcPictures};
use alpha2_ffmpeg_bridge::packet_bytes;
use rsmpeg::{avcodec::AVPacket, ffi};

use crate::recovery::pts;

/// `FFmpeg`'s HEVC decoder drops a slice it cannot decode, and the pictures that refer to it,
/// without an error.
#[derive(Default)]
pub(crate) struct ExpectedPictures {
    stream: Option<HevcPictures>,
    waiting: Vec<Waiting>,
    access_points: usize,
    access_point: Option<i64>,
    reported: usize,
    reported_until: Option<i64>,
    false_starts: usize,
}

#[derive(Clone, Copy)]
struct Waiting {
    shown: i64,
    access_points: usize,
    access_point: Option<i64>,
}

impl Waiting {
    fn is_due_before(&self, came: &Self) -> bool {
        match self.access_points.cmp(&came.access_points) {
            Ordering::Less => {
                came.access_point.is_some_and(|point| came.shown >= point)
                    || self.shown < came.shown
            }
            Ordering::Equal => self.shown < came.shown,
            Ordering::Greater => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Missing {
    pub(crate) first: i64,
    pub(crate) count: usize,
}

impl ExpectedPictures {
    pub(crate) fn of(codec: ffi::AVCodecID, extradata: &[u8]) -> Self {
        Self {
            stream: (codec == ffi::AV_CODEC_ID_HEVC).then(|| HevcPictures::new(extradata)),
            ..Self::default()
        }
    }

    pub(crate) fn flush(&mut self) {
        self.waiting.clear();
        self.forget_reports();
        self.false_starts = 0;
        if let Some(stream) = &mut self.stream {
            stream.flushed();
        }
    }

    pub(crate) fn sent(&mut self, packet: &AVPacket) {
        if self.stream.is_none() {
            return;
        }
        let flagged = |flag: u32| packet.flags & flag.cast_signed() != 0;
        let shown = pts(packet.pts).filter(|_| !flagged(ffi::AV_PKT_FLAG_DISCARD));
        let starts = flagged(ffi::AV_PKT_FLAG_KEY);
        self.packet(packet_bytes(packet), starts, shown);
    }

    fn packet(&mut self, data: &[u8], starts: bool, shown: Option<i64>) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        match stream.next(data) {
            HevcPicture::BeforeStart if starts && self.false_starts == 0 => self.false_starts = 1,
            HevcPicture::BeforeStart if starts => {
                self.waiting.clear();
                return;
            }
            HevcPicture::None | HevcPicture::BeforeStart | HevcPicture::SkippedLeading => return,
            HevcPicture::MaybeHidden => {
                self.waiting.clear();
                return;
            }
            HevcPicture::Shown {
                random_access,
                after_broken,
                drops_waiting,
            } => {
                if random_access {
                    self.access_points += 1;
                    self.access_point = shown;
                }
                if drops_waiting {
                    self.waiting.clear();
                }
                if after_broken {
                    self.expect(shown);
                }
            }
            HevcPicture::Unreadable => {}
        }
        self.expect(shown);
    }

    fn expect(&mut self, shown: Option<i64>) {
        self.waiting.extend(shown.map(|shown| Waiting {
            shown,
            access_points: self.access_points,
            access_point: self.access_point,
        }));
    }

    pub(crate) fn damage_reported(&mut self, sending: Option<i64>) {
        self.reported += 1;
        self.reported_until = self
            .waiting
            .iter()
            .map(|waiting| waiting.shown)
            .chain(sending)
            .chain(self.reported_until)
            .max();
    }

    fn forget_reports(&mut self) {
        self.reported = 0;
        self.reported_until = None;
    }

    pub(crate) fn came(&mut self, shown: Option<i64>) -> Option<Missing> {
        let shown = shown?;
        let at = self
            .waiting
            .iter()
            .position(|waiting| waiting.shown == shown)?;
        let came = self.waiting.remove(at);
        let missing = self.missing(|waiting| waiting.is_due_before(&came));
        if self.reported_until.is_none_or(|until| shown >= until) {
            self.forget_reports();
        }
        missing
    }

    pub(crate) fn drained(&mut self) -> Option<Missing> {
        self.missing(|_| true)
    }

    fn missing(&mut self, is_due: impl Fn(&Waiting) -> bool) -> Option<Missing> {
        let mut missing = self
            .waiting
            .extract_if(.., |waiting| is_due(waiting))
            .map(|waiting| waiting.shown)
            .collect::<Vec<_>>();
        missing.sort_unstable();
        let first = *missing.first()?;
        let reported = self.reported.min(missing.len());
        self.reported -= reported;
        let count = missing.len() - reported;
        (count > 0).then_some(Missing { first, count })
    }
}

#[cfg(test)]
mod tests {
    use super::{ExpectedPictures, Missing};
    use rsmpeg::ffi;

    const IDR: u8 = 19;
    const TRAIL: u8 = 1;

    fn packet(kind: u8) -> Vec<u8> {
        vec![0, 0, 0, 1, kind << 1, 1, 0x80]
    }

    fn decoding(pictures: &[i64]) -> ExpectedPictures {
        let mut expected = ExpectedPictures::of(ffi::AV_CODEC_ID_HEVC, &[]);
        for (at, pts) in pictures.iter().enumerate() {
            let kind = if at == 0 { IDR } else { TRAIL };
            expected.packet(&packet(kind), at == 0, Some(*pts));
        }
        expected
    }

    #[test]
    fn a_picture_is_missing_once_a_later_one_came_or_the_decoder_is_drained() {
        let mut expected = decoding(&[0, 3, 1, 2, 6, 4, 5]);
        for shown in [0, 1] {
            assert_eq!(expected.came(Some(shown)), None);
        }
        assert_eq!(expected.came(None), None);
        assert_eq!(expected.came(Some(4)), Some(Missing { first: 2, count: 2 }));
        assert_eq!(expected.came(Some(5)), None);
        assert_eq!(expected.drained(), Some(Missing { first: 6, count: 1 }));
        assert_eq!(expected.drained(), None);
    }

    #[test]
    fn times_that_jump_back_at_a_random_access_point_lose_nothing() {
        let mut expected = decoding(&[90, 92, 91]);
        expected.came(Some(90));
        expected.packet(&packet(IDR), true, Some(0));
        expected.packet(&packet(TRAIL), false, Some(1));
        for shown in [91, 92, 0, 1] {
            assert_eq!(expected.came(Some(shown)), None, "{shown}");
        }
        let mut expected = decoding(&[90, 92, 91]);
        expected.came(Some(90));
        expected.packet(&packet(IDR), true, Some(0));
        assert_eq!(expected.came(Some(91)), None);
        assert_eq!(
            expected.came(Some(0)),
            Some(Missing {
                first: 92,
                count: 1
            })
        );
    }

    #[test]
    fn a_flush_and_a_picture_without_a_time_leave_nothing_to_expect() {
        let mut expected = decoding(&[0, 1, 2]);
        expected.flush();
        assert_eq!(expected.drained(), None);
        expected.packet(&packet(TRAIL), false, Some(3));
        expected.packet(&packet(IDR), true, None);
        assert_eq!(expected.drained(), None);
    }

    #[test]
    fn damage_the_decoder_reported_is_not_reported_again() {
        let mut expected = decoding(&[0, 1, 2, 3, 4, 5]);
        expected.came(Some(0));
        expected.damage_reported(None);
        assert_eq!(expected.came(Some(2)), None);
        assert_eq!(expected.came(Some(5)), Some(Missing { first: 3, count: 2 }));
        expected.packet(&packet(TRAIL), false, Some(6));
        expected.packet(&packet(TRAIL), false, Some(7));
        assert_eq!(expected.came(Some(7)), Some(Missing { first: 6, count: 1 }));
    }

    #[test]
    fn a_marked_start_that_is_none_is_missing_unless_every_packet_is_marked() {
        let following = |marked: [bool; 3]| {
            let mut expected = ExpectedPictures::of(ffi::AV_CODEC_ID_HEVC, &[]);
            for (starts, pts) in marked.into_iter().zip(0..) {
                expected.packet(&packet(TRAIL), starts, Some(pts));
            }
            expected.packet(&packet(IDR), true, Some(3));
            expected.came(Some(3))
        };
        let missing = Missing { first: 0, count: 1 };
        assert_eq!(following([true, false, false]), Some(missing));
        assert_eq!(following([true, true, true]), None);
        assert_eq!(following([false, false, false]), None);
    }

    #[test]
    fn other_codecs_are_not_followed() {
        let mut expected = ExpectedPictures::of(ffi::AV_CODEC_ID_H264, &[]);
        expected.packet(&packet(IDR), true, Some(0));
        assert_eq!(expected.drained(), None);
    }
}
