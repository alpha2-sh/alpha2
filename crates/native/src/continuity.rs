use alpha2_container::{DemuxError, MatroskaReader, blocks_lost_between};
use alpha2_ffmpeg_bridge::{DemuxInput, InputBytes};
use alpha2_host_media::watched::Watched;
use alpha2_media::{CancelToken, DecodeError};
use rsmpeg::avcodec::AVPacket;
use rsmpeg::avutil::{av_rescale_q, ra};
use rsmpeg::ffi;

use crate::decode::read_failure;
use crate::recovery::{Recovery, pts};

pub(crate) struct Continuity {
    stage: &'static str,
    doubtful_half_durations: i64,
    cut_off: Option<bool>,
    last: Last,
}

#[derive(Clone, Copy)]
enum Last {
    FileStart,
    Seek,
    Packet(Place),
}

#[derive(Clone, Copy)]
struct Place {
    position: Option<u64>,
    time: i64,
    duration: i64,
}

impl Continuity {
    pub(crate) const fn of_pictures() -> Self {
        Self::new("video packet", 8)
    }

    pub(crate) const fn of_sound() -> Self {
        Self::new("audio packet", 3)
    }

    const fn new(stage: &'static str, doubtful_half_durations: i64) -> Self {
        Self {
            stage,
            doubtful_half_durations,
            cut_off: None,
            last: Last::FileStart,
        }
    }

    pub(crate) fn sought(&mut self) {
        self.last = Last::Seek;
    }

    pub(crate) fn is_corrupt(
        &mut self,
        packet: &AVPacket,
        input: &mut DemuxInput,
        recovery: &mut Recovery,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let corrupt =
            packet.flags & i32::try_from(ffi::AV_PKT_FLAG_CORRUPT).expect("flag fits i32") != 0;
        if self.lost_before(packet, input, cancel)? || corrupt {
            recovery.corrupt(self.stage, pts(packet.pts))?;
        }
        Ok(corrupt)
    }

    fn lost_before(
        &mut self,
        packet: &AVPacket,
        input: &mut DemuxInput,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let Some(time) = pts(packet.dts).or_else(|| pts(packet.pts)) else {
            return Ok(false);
        };
        let here = Place {
            position: u64::try_from(packet.pos).ok(),
            time,
            duration: packet.duration,
        };
        let last = std::mem::replace(&mut self.last, Last::Packet(here));
        if !is_matroska(input) {
            return Ok(false);
        }
        let (after, since, lasted) = match last {
            Last::FileStart => (None, 0, 0),
            Last::Seek | Last::Packet(Place { position: None, .. }) => return Ok(false),
            Last::Packet(last) => (last.position, last.time, last.duration),
        };
        let allowed = match lasted.max(here.duration) {
            0 => tenth_of_a_second(input, packet),
            duration => duration.saturating_mul(self.doubtful_half_durations) / 2,
        };
        if here.position <= after || time.saturating_sub(since) <= allowed {
            return Ok(false);
        }
        blocks_lost(input, after, here.position, cancel)
    }

    pub(crate) fn lost_at_end(
        &mut self,
        input: &mut DemuxInput,
        stream: usize,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        if let Last::Packet(Place {
            position: Some(position),
            ..
        }) = self.last
            && is_matroska(input)
            && blocks_lost(input, Some(position), None, cancel)?
        {
            return Ok(true);
        }
        self.is_cut_off(input, stream, cancel)
    }

    fn is_cut_off(
        &mut self,
        input: &mut DemuxInput,
        stream: usize,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        if let Some(cut_off) = self.cut_off {
            return Ok(cut_off);
        }
        let cut_off = if input.iformat().name().to_bytes().starts_with(b"mov,") {
            let length = length(input)?;
            entries(input, stream).any(|(position, size)| {
                u64::try_from(size)
                    .is_ok_and(|size| size > 0 && position.saturating_add(size) > length)
            })
        } else if is_matroska(input) {
            let length = length(input)?;
            let from = (0..input.streams().len())
                .flat_map(|stream| entries(input, stream))
                .map(|(position, _)| position)
                .filter(|position| *position < length)
                .max();
            of_the_bytes(input, cancel, |bytes| {
                MatroskaReader::new(bytes)?.is_cut_off(from)
            })?
        } else {
            false
        };
        self.cut_off = Some(cut_off);
        Ok(cut_off)
    }
}

fn length(input: &mut DemuxInput) -> Result<u64, DecodeError> {
    input
        .bytes()
        .and_then(|mut bytes| bytes.length())
        .map_err(|error| read_failure(&error))
}

fn tenth_of_a_second(input: &DemuxInput, packet: &AVPacket) -> i64 {
    usize::try_from(packet.stream_index)
        .ok()
        .and_then(|stream| input.streams().get(stream))
        .map_or(0, |stream| av_rescale_q(1, ra(1, 10), stream.time_base))
}

fn is_matroska(input: &DemuxInput) -> bool {
    input.iformat().name().to_bytes().starts_with(b"matroska,")
}

fn blocks_lost(
    input: &mut DemuxInput,
    after: Option<u64>,
    before: Option<u64>,
    cancel: &CancelToken,
) -> Result<bool, DecodeError> {
    of_the_bytes(input, cancel, |bytes| {
        blocks_lost_between(bytes, after, before)
    })
}

fn of_the_bytes(
    input: &mut DemuxInput,
    cancel: &CancelToken,
    ask: impl FnOnce(Watched<InputBytes<'_>>) -> Result<bool, DemuxError>,
) -> Result<bool, DecodeError> {
    let bytes = input.bytes().map_err(|error| read_failure(&error))?;
    let (bytes, failure) = Watched::new(bytes, cancel);
    let answer = ask(bytes);
    if cancel.is_cancelled() {
        return Err(DecodeError::Cancelled);
    }
    match failure.take() {
        Some(error) => Err(read_failure(&error)),
        None => Ok(answer.unwrap_or(false)),
    }
}

fn entries(input: &DemuxInput, stream: usize) -> impl Iterator<Item = (u64, i32)> + '_ {
    (0..input.index_len(stream))
        .filter_map(move |at| input.index_entry(stream, at))
        .filter_map(|entry| Some((u64::try_from(entry.position).ok()?, entry.size)))
}
