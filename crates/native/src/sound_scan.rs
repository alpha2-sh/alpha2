//! Whether copied sound packets play what the source's own playback does.

use rsmpeg::avcodec::AVPacket;
use rsmpeg::ffi;

pub(crate) fn is_outside_edits(packet: &AVPacket) -> bool {
    packet.flags & ffi::AV_PKT_FLAG_DISCARD.cast_signed() != 0
}

#[derive(Default)]
pub(crate) struct SoundScan {
    heard: bool,
    last_decode_time: Option<i64>,
    refusal: Option<&'static str>,
}

impl SoundScan {
    pub(crate) fn push(&mut self, packet: &AVPacket) {
        let outside = is_outside_edits(packet);
        let decode_time = (packet.dts != ffi::AV_NOPTS_VALUE).then_some(packet.dts);
        let refusal = if packet.pts == ffi::AV_NOPTS_VALUE {
            Some("a packet of the source's sound has no presentation time")
        } else if self.heard && outside {
            Some("an edit list hides a part of the source's sound, and a copy would play it")
        } else if decode_time.is_some() && decode_time <= self.last_decode_time {
            Some("the packets of the source's sound go back in time")
        } else {
            None
        };
        self.refusal = self.refusal.or(refusal);
        self.heard |= !outside;
        self.last_decode_time = decode_time.or(self.last_decode_time);
    }

    pub(crate) const fn refusal(&self) -> Option<&'static str> {
        match self.refusal {
            None if !self.heard => Some("no packet of the source's sound is heard"),
            refusal => refusal,
        }
    }
}
