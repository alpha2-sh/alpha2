use std::collections::VecDeque;

use crate::convert::shown_timestamp;
use crate::recovery::pts;
use alpha2_ffmpeg_bridge::DecodedFrame;
use rsmpeg::avcodec::AVPacket;

const DECODER_DELAY_AT_MOST: usize = 128;

#[derive(Default)]
pub(crate) struct PictureTimes {
    sent: Option<SentPackets>,
    last: Option<i64>,
}

#[derive(Default)]
struct SentPackets {
    times: VecDeque<i64>,
    forgotten: usize,
    last_trigger: Option<usize>,
}

#[derive(Clone, Copy)]
struct PictureFacts {
    shown: Option<i64>,
    trigger_packet: Option<i64>,
    duration: i64,
    reorder: usize,
}

// FFmpeg's `avidec.c`, and `matroskadec.c` for `V_MS/VFW/FOURCC`, set a packet's `dts` alone.
pub(crate) fn stores_decode_order(first: Option<&AVPacket>) -> bool {
    first.is_some_and(|packet| pts(packet.pts).is_none() && pts(packet.dts).is_some())
}

impl PictureTimes {
    pub(crate) fn new(decode_order: bool) -> Self {
        Self {
            sent: decode_order.then(SentPackets::default),
            last: None,
        }
    }

    pub(crate) fn flush(&mut self) {
        *self = Self::new(self.sent.is_some());
    }

    pub(crate) fn sent(&mut self, packet: &AVPacket) {
        if let Some((sent, time)) = self.sent.as_mut().zip(pts(packet.dts)) {
            sent.push(time);
        }
    }

    pub(crate) fn place(
        &mut self,
        frame: &mut DecodedFrame,
        reorder: i32,
        usual_duration: Option<i64>,
    ) {
        let time = self.time(PictureFacts {
            shown: shown_timestamp(frame),
            trigger_packet: pts(frame.pkt_dts),
            duration: (frame.duration > 0)
                .then_some(frame.duration)
                .or(usual_duration)
                .unwrap_or(1),
            reorder: usize::try_from(reorder).unwrap_or(0),
        });
        if let Some(time) = time {
            frame.set_best_effort_timestamp(time);
        }
    }

    fn time(&mut self, facts: PictureFacts) -> Option<i64> {
        let time = match &mut self.sent {
            Some(sent) => sent.shown(facts),
            None => facts.shown,
        };
        let after_last = |step: i64| self.last.map(|last| last.saturating_add(step));
        let time = match time {
            Some(time) if self.sent.is_some() => time.max(after_last(1).unwrap_or(i64::MIN)),
            Some(time) => time,
            None => after_last(facts.duration)?,
        };
        self.last = Some(time);
        Some(time)
    }
}

impl SentPackets {
    fn push(&mut self, time: i64) {
        self.times.push_back(time);
        if self.times.len() > DECODER_DELAY_AT_MOST {
            self.times.pop_front();
            self.forgotten += 1;
        }
    }

    fn shown(&mut self, facts: PictureFacts) -> Option<i64> {
        let sent = self.forgotten + self.times.len();
        let trigger = match facts.trigger_packet {
            Some(time) => {
                let held = self.times.iter().rposition(|&sent| sent == time)?;
                self.forgotten + held
            }
            None => self
                .last_trigger
                .map_or(sent, |draining| sent.max(draining + 1)),
        };
        self.last_trigger = Some(trigger);
        let shown = trigger.saturating_sub(facts.reorder);
        self.times.get(shown.checked_sub(self.forgotten)?).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{PictureFacts, PictureTimes, SentPackets};

    fn facts(shown: Option<i64>, trigger_packet: Option<i64>) -> PictureFacts {
        PictureFacts {
            shown,
            trigger_packet,
            duration: 1,
            reorder: 2,
        }
    }

    fn decode_order(times: &[i64]) -> PictureTimes {
        let mut sent = SentPackets::default();
        for &time in times {
            sent.push(time);
        }
        PictureTimes {
            sent: Some(sent),
            last: None,
        }
    }

    #[test]
    fn pictures_take_unevenly_stored_times_in_order_to_the_last_one_drained() {
        let stored = [0, 20, 40, 100, 120, 140];
        let mut times = decode_order(&stored);
        let triggers = [Some(40), Some(100), Some(120), Some(140), None, None];
        let shown = triggers.map(|packet| times.time(facts(packet, packet)).expect("a time"));
        assert_eq!(shown, stored);
    }

    #[test]
    fn a_few_packets_after_a_seek_drain_to_their_own_times() {
        let mut times = decode_order(&[60, 61]);
        assert_eq!(times.time(facts(None, None)), Some(60));
        assert_eq!(times.time(facts(None, None)), Some(61));
        let mut empty = decode_order(&[]);
        assert_eq!(empty.time(facts(None, None)), None);
    }

    #[test]
    fn a_picture_without_a_time_follows_the_last_one() {
        let mut times = PictureTimes::new(false);
        assert_eq!(times.time(facts(None, None)), None);
        assert_eq!(times.time(facts(Some(30), None)), Some(30));
        assert_eq!(times.time(facts(None, None)), Some(31));
        assert_eq!(times.time(facts(Some(20), None)), Some(20));
        times.flush();
        assert_eq!(times.time(facts(None, None)), None);
    }

    #[test]
    fn the_packets_kept_are_bounded() {
        let stored = (0..1_000).collect::<Vec<_>>();
        let mut times = decode_order(&stored);
        assert!(times.sent.as_ref().expect("sent").times.len() <= super::DECODER_DELAY_AT_MOST);
        assert_eq!(times.time(facts(None, Some(999))), Some(997));
        assert_eq!(times.time(facts(None, None)), Some(998));
    }
}
