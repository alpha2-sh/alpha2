use alpha2_container::MatroskaReader;
use alpha2_ffmpeg_bridge::DemuxInput;
use alpha2_host_media::ends::media_ends;
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::watched::Watched;
use alpha2_media::{CancelToken, DecodeError};
use alpha2_time::MediaTime;
use rsmpeg::avcodec::AVPacket;

use crate::decode::read_failure;

pub(crate) struct FileEnd {
    source: SourceLocation,
    cut_off: Option<bool>,
}

impl FileEnd {
    pub(crate) const fn new(source: SourceLocation) -> Self {
        Self {
            source,
            cut_off: None,
        }
    }

    pub(crate) fn measured(&self, cancel: &CancelToken) -> Result<Option<MediaTime>, DecodeError> {
        match media_ends(&self.source, cancel) {
            Ok(ends) => Ok(ends.and_then(|ends| ends.file)),
            Err(DecodeError::Cancelled) => Err(DecodeError::Cancelled),
            Err(_) => Ok(None),
        }
    }

    pub(crate) fn cuts_packet(
        &mut self,
        input: &mut DemuxInput,
        packet: &AVPacket,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let Ok(position) = u64::try_from(packet.pos) else {
            return Ok(false);
        };
        let end = position.saturating_add(u64::try_from(packet.size).unwrap_or(0));
        let stream = usize::try_from(packet.stream_index).map_err(|_| DecodeError::OutOfRange)?;
        Ok(end >= length(input)? && self.is_cut_off(input, stream, cancel)?)
    }

    pub(crate) fn is_cut_off(
        &mut self,
        input: &mut DemuxInput,
        stream: usize,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        if let Some(cut_off) = self.cut_off {
            return Ok(cut_off);
        }
        let format = input.iformat().name().to_bytes().to_vec();
        let cut_off = if format.starts_with(b"mov,") {
            let length = length(input)?;
            entries(input, stream).any(|(position, size)| {
                u64::try_from(size)
                    .is_ok_and(|size| size > 0 && position.saturating_add(size) > length)
            })
        } else if format.starts_with(b"matroska,") {
            let length = length(input)?;
            let from = (0..input.streams().len())
                .flat_map(|stream| entries(input, stream))
                .map(|(position, _)| position)
                .filter(|position| *position < length)
                .max();
            matroska_is_cut_off(input, from, cancel)?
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

fn matroska_is_cut_off(
    input: &mut DemuxInput,
    from: Option<u64>,
    cancel: &CancelToken,
) -> Result<bool, DecodeError> {
    let bytes = input.bytes().map_err(|error| read_failure(&error))?;
    let (bytes, failure) = Watched::new(bytes, cancel);
    let cut_off = MatroskaReader::new(bytes).and_then(|mut reader| reader.is_cut_off(from));
    if cancel.is_cancelled() {
        return Err(DecodeError::Cancelled);
    }
    match failure.take() {
        Some(error) => Err(read_failure(&error)),
        None => Ok(cut_off.unwrap_or(false)),
    }
}

fn entries(input: &DemuxInput, stream: usize) -> impl Iterator<Item = (u64, i32)> + '_ {
    (0..input.index_len(stream))
        .filter_map(move |at| input.index_entry(stream, at))
        .filter_map(|entry| Some((u64::try_from(entry.position).ok()?, entry.size)))
}
