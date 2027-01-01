use super::block;
use super::ebml::{self, header_at, id};
use crate::audio::Input;
use crate::{DemuxError, Source};

const MAX_BLOCK_HEADER: u64 = 9;
const MAX_ELEMENT_HEADER: u64 = 12;
const ZEROS_PEEK: usize = 1 << 12;

/// Whether the Matroska or `WebM` file in `source` holds blocks of a track between two that a
/// demuxer gave one after the other, or bytes that are no elements. A demuxer drops both without
/// an error, up to the next Cluster it finds.
///
/// `after` and `before` are where the payloads of the two blocks start: `None` for the start of
/// the file and for the end of its Segment. Only element headers are read.
///
/// # Errors
/// A read failure.
pub fn blocks_lost_between(
    source: impl Source,
    after: Option<u64>,
    before: Option<u64>,
) -> Result<bool, DemuxError> {
    Ok(walk(source, after, before)? != Found::Nothing)
}

/// Whether the file in `source` holds blocks of a track after the one whose payload starts at
/// `after`, or bytes that are no elements. A block that the end of the file cuts does not count.
///
/// # Errors
/// A read failure.
pub fn whole_blocks_lost_after(source: impl Source, after: u64) -> Result<bool, DemuxError> {
    Ok(walk(source, Some(after), None)? == Found::Lost)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Nothing,
    Lost,
    CutByTheEnd,
}

fn walk(source: impl Source, after: Option<u64>, before: Option<u64>) -> Result<Found, DemuxError> {
    let Some(named) = after.or(before) else {
        return Ok(Found::Nothing);
    };
    let mut input = Input::new(Box::new(source))?;
    input.set_reads_only_headers(true);
    let Some((track, _)) = ebml::read_number(input.peek(named, 8)?) else {
        return Ok(Found::Nothing);
    };
    let end = match before {
        Some(before) => before,
        None => segment_end(&mut input)?,
    };
    let mut at = match after {
        Some(after) => match block_end(&mut input, after)? {
            Some(end) => end,
            None => return Ok(Found::Nothing),
        },
        None => 0,
    };
    let length = input.len();
    let reaching = |at: u64| {
        if before.is_none() && at > length {
            Found::CutByTheEnd
        } else {
            Found::Lost
        }
    };
    let mut in_cluster = true;
    let mut last = None;
    while at < end {
        let Some(header) = header_at(&mut input, at)? else {
            match after_zeros(&mut input, at, end)? {
                Some(next) => at = next,
                None => return Ok(reaching(at + MAX_ELEMENT_HEADER)),
            }
            continue;
        };
        in_cluster = header.id == id::CLUSTER || in_cluster && !ebml::is_level1(header.id);
        last = Some(header.id);
        let payload = at + header.len as u64;
        if Some(payload) == before {
            return Ok(Found::Nothing);
        }
        if matches!(header.id, id::SEGMENT | id::CLUSTER | id::BLOCK_GROUP) {
            at = payload;
            continue;
        }
        let Some(size) = header.size else {
            return Ok(Found::Lost);
        };
        if matches!(header.id, id::SIMPLE_BLOCK | id::BLOCK) {
            let head = block::head(input.peek(payload, 16)?);
            if size > 0 && head.is_none_or(|head| head.track == track) {
                return Ok(reaching(payload.saturating_add(size)));
            }
        }
        at = payload.saturating_add(size);
    }
    Ok(match last {
        _ if before.is_none() && !(in_cluster && at > end) => Found::Nothing,
        Some(element) if is_written_in_clusters(element) => reaching(at),
        _ => Found::Lost,
    })
}

fn is_written_in_clusters(element: u32) -> bool {
    matches!(
        element,
        id::CLUSTER_TIMESTAMP
            | id::SIMPLE_BLOCK
            | id::BLOCK
            | id::BLOCK_DURATION
            | id::BLOCK_ADDITIONS
            | id::REFERENCE_BLOCK
            | id::DISCARD_PADDING
    )
}

fn segment_end(input: &mut Input) -> Result<u64, DemuxError> {
    let mut at = 0;
    while let Some(header) = header_at(input, at)? {
        let payload = at + header.len as u64;
        let end = header.size.map(|size| payload.saturating_add(size));
        match (header.id, end) {
            (id::SEGMENT, Some(end)) => return Ok(end.min(input.len())),
            (_, None) => break,
            (_, Some(end)) => at = end,
        }
    }
    Ok(input.len())
}

fn block_end(input: &mut Input, payload: u64) -> Result<Option<u64>, DemuxError> {
    let from = payload.saturating_sub(MAX_BLOCK_HEADER);
    let length = usize::try_from(payload - from).unwrap_or(0);
    let before = input.peek(from, length)?;
    let size = (0..before.len()).rev().find_map(|at| {
        let header = ebml::header(&before[at..])?;
        (matches!(header.id, id::SIMPLE_BLOCK | id::BLOCK) && at + header.len == before.len())
            .then_some(header.size?)
    });
    Ok(size.map(|size| payload.saturating_add(size)))
}

fn after_zeros(input: &mut Input, start: u64, end: u64) -> Result<Option<u64>, DemuxError> {
    let mut at = start;
    while at < end {
        let window = input.peek(at, ZEROS_PEEK)?;
        let zeros = window.iter().take_while(|byte| **byte == 0).count();
        at += zeros as u64;
        if zeros < window.len() || zeros == 0 {
            break;
        }
    }
    Ok((at > start).then_some(at.min(end)))
}
