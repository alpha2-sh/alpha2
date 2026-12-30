use alpha2_ffmpeg_bridge::DemuxInput;
use alpha2_media::{CancelToken, DecodeError};

use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::watched::Watched;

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

    pub(crate) fn is_cut_off(
        &mut self,
        input: &DemuxInput,
        stream: usize,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        if let Some(cut_off) = self.cut_off {
            return Ok(cut_off);
        }
        let demuxer = input.iformat();
        let format = demuxer.name().to_bytes();
        let cut_off = if format.starts_with(b"mov,") {
            let length = self.length()?;
            entries(input, stream).any(|(position, size)| {
                u64::try_from(size)
                    .is_ok_and(|size| size > 0 && position.saturating_add(size) > length)
            })
        } else if format.starts_with(b"matroska,") {
            let length = self.length()?;
            let from = (0..input.streams().len())
                .flat_map(|stream| entries(input, stream))
                .map(|(position, _)| position)
                .filter(|position| *position < length)
                .max();
            self.matroska_is_cut_off(from, cancel)?
        } else {
            false
        };
        self.cut_off = Some(cut_off);
        Ok(cut_off)
    }

    fn length(&self) -> Result<u64, DecodeError> {
        self.source
            .byte_length()
            .map_err(|error| read_failure(&error))
    }

    fn matroska_is_cut_off(
        &self,
        from: Option<u64>,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let (opened, failure) = match &self.source {
            SourceLocation::File(path) => {
                let file = std::fs::File::open(path).map_err(|error| read_failure(&error))?;
                let (file, failure) = Watched::new(file, cancel);
                (alpha2_container::MatroskaReader::new(file), failure)
            }
            SourceLocation::Remote(object) => {
                let (reader, failure) = Watched::new(object.reader(), cancel);
                (alpha2_container::MatroskaReader::new(reader), failure)
            }
        };
        let cut_off = opened.and_then(|mut reader| reader.is_cut_off(from));
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        match failure.take() {
            Some(error) => Err(read_failure(&error)),
            None => Ok(cut_off.unwrap_or(false)),
        }
    }
}

fn entries(input: &DemuxInput, stream: usize) -> impl Iterator<Item = (u64, i32)> + '_ {
    (0..input.index_len(stream))
        .filter_map(move |at| input.index_entry(stream, at))
        .filter_map(|entry| Some((u64::try_from(entry.position).ok()?, entry.size)))
}
