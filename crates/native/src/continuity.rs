use alpha2_container::{DemuxError, MatroskaReader, blocks_lost_between, whole_blocks_lost_after};
use alpha2_ffmpeg_bridge::{DemuxInput, InputBytes};
use alpha2_host_media::ends::media_ends;
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::watched::Watched;
use alpha2_media::{CancelToken, DecodeError};
use alpha2_time::MediaTime;
use rsmpeg::avcodec::AVPacket;
use rsmpeg::avutil::{av_rescale_q, ra};
use rsmpeg::ffi;

use crate::decode::read_failure;
use crate::recovery::{DecodePolicy, Recovery, pts};

pub(crate) struct Continuity {
    source: SourceLocation,
    stage: &'static str,
    doubtful_half_durations: i64,
    cut_off: Option<bool>,
    last: Last,
}

pub(crate) enum Judged {
    Whole,
    Corrupt,
    Cut,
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
    pub(crate) const fn of_pictures(source: SourceLocation) -> Self {
        Self::new(source, "video packet", 8)
    }

    pub(crate) const fn of_sound(source: SourceLocation) -> Self {
        Self::new(source, "audio packet", 3)
    }

    const fn new(
        source: SourceLocation,
        stage: &'static str,
        doubtful_half_durations: i64,
    ) -> Self {
        Self {
            source,
            stage,
            doubtful_half_durations,
            cut_off: None,
            last: Last::FileStart,
        }
    }

    pub(crate) fn sought(&mut self) {
        self.last = Last::Seek;
    }

    pub(crate) fn judge(
        &mut self,
        packet: &AVPacket,
        input: &mut DemuxInput,
        recovery: &mut Recovery,
        cancel: &CancelToken,
    ) -> Result<Judged, DecodeError> {
        let corrupt =
            packet.flags & i32::try_from(ffi::AV_PKT_FLAG_CORRUPT).expect("flag fits i32") != 0;
        let lost = self.lost_before(packet, input, cancel)?;
        if corrupt
            && !lost
            && recovery.policy == DecodePolicy::Strict
            && self.cuts(packet, input, cancel)?
        {
            recovery.cut_off(pts(packet.pts), self.measured_end(cancel)?)?;
            return Ok(Judged::Cut);
        }
        if lost || corrupt {
            recovery.corrupt(self.stage, pts(packet.pts))?;
        }
        Ok(if corrupt {
            Judged::Corrupt
        } else {
            Judged::Whole
        })
    }

    fn cuts(
        &mut self,
        packet: &AVPacket,
        input: &mut DemuxInput,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let Ok(position) = u64::try_from(packet.pos) else {
            return Ok(false);
        };
        let end = position.saturating_add(u64::try_from(packet.size).unwrap_or(0));
        let stream = usize::try_from(packet.stream_index).map_err(|_| DecodeError::OutOfRange)?;
        Ok(end >= length(input)? && self.is_cut_off(input, stream, cancel)?)
    }

    fn measured_end(&self, cancel: &CancelToken) -> Result<Option<MediaTime>, DecodeError> {
        match media_ends(&self.source, cancel) {
            Ok(ends) => Ok(ends.and_then(|ends| ends.file)),
            Err(DecodeError::Cancelled) => Err(DecodeError::Cancelled),
            Err(_) => Ok(None),
        }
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

    pub(crate) fn end(
        &mut self,
        input: &mut DemuxInput,
        stream: usize,
        recovery: &mut Recovery,
        cancel: &CancelToken,
    ) -> Result<(), DecodeError> {
        let after = match self.last {
            Last::Packet(Place { position, .. }) if is_matroska(input) => position,
            _ => None,
        };
        if self.is_cut_off(input, stream, cancel)? {
            let lost = after.map(|after| {
                of_the_bytes(input, cancel, |bytes| whole_blocks_lost_after(bytes, after))
            });
            let end = if lost.transpose()? == Some(true) {
                None
            } else {
                self.measured_end(cancel)?
            };
            return recovery.cut_off(None, end);
        }
        if after.is_some() && blocks_lost(input, after, None, cancel)? {
            return recovery.cut_off(None, None);
        }
        Ok(())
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
