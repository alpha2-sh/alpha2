use std::io::{Read, Seek, SeekFrom};

use bytes::Bytes;

use super::boxes::{Reader, children};
use super::describe::describe;
use super::movie::{Brands, Trak, parse_elst, parse_stsd};
use super::pictures::{contents, descendant, find};
use super::read::{TopBox, load, read_top_box};
use crate::{DemuxError, FourCc, MAX_TRACKS, Source, TrackId};

/// What the sample descriptions and the edit list of an MP4 or MOV sound track say, without its
/// packets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundTrack {
    /// The track.
    pub id: TrackId,
    /// The format of each of its sample descriptions.
    pub formats: Vec<FourCc>,
    /// The edits that play sound; 0 without an edit list.
    pub edits: usize,
}

/// The sound tracks of the MP4 or MOV file `source`, read from box headers, sample descriptions and
/// edit lists alone.
///
/// # Errors
/// A source that cannot be read, or a damaged box among those read.
pub fn sound_tracks<R: Read + Seek + Send + 'static>(
    mut source: R,
) -> Result<Vec<SoundTrack>, DemuxError> {
    let file_len = source.seek(SeekFrom::End(0))?;
    let Some(moov) = find(&mut source, 0, file_len, *b"moov")? else {
        return Ok(Vec::new());
    };
    let (mut at, end) = contents(&moov);
    let mut tracks = Vec::new();
    while let Some(child) = read_top_box(&mut source, at, end)? {
        at = child.at + child.size;
        if &child.kind.0 == b"trak" && tracks.len() < MAX_TRACKS {
            tracks.extend(sound_track(&mut source, &child)?);
        }
    }
    Ok(tracks)
}

/// Whether the sample descriptions of a sound track need decoders of different settings, by its
/// `stsd` box and the payload of the file's `ftyp` box. Descriptions that say the same in other
/// words, such as another bit rate, do not count; one this layer cannot read does.
#[must_use]
pub fn sound_settings_change(ftyp: &[u8], stsd: &[u8]) -> bool {
    let boxes = children(&Bytes::copy_from_slice(stsd));
    let Some(stsd) = boxes.first().filter(|found| &found.kind.0 == b"stsd") else {
        return false;
    };
    let mut trak = Trak {
        handler: *b"soun",
        ..Trak::default()
    };
    if parse_stsd(stsd, &mut trak, Brands::of_ftyp(ftyp)).is_err() {
        return trak.entries.len() > 1;
    }
    let sound = |entry| {
        describe(&trak, entry)
            .ok()
            .and_then(|described| described.audio)
    };
    let first = sound(0);
    (1..trak.entries.len()).any(|entry| first.is_none() || sound(entry) != first)
}

fn sound_track(source: &mut dyn Source, trak: &TopBox) -> Result<Option<SoundTrack>, DemuxError> {
    let Some(hdlr) = descendant(source, trak, &[*b"mdia", *b"hdlr"])? else {
        return Ok(None);
    };
    if load(source, &hdlr)?.payload().get(8..12) != Some(b"soun") {
        return Ok(None);
    }
    let Some(tkhd) = descendant(source, trak, &[*b"tkhd"])? else {
        return Ok(None);
    };
    let tkhd = load(source, &tkhd)?;
    let mut header = Reader::new(tkhd.payload(), "tkhd");
    let (version, _) = header.version_flags()?;
    header.skip(if version == 1 { 16 } else { 8 })?;
    let id = TrackId(header.u32()?);
    let mut formats = Vec::new();
    if let Some(stsd) = descendant(source, trak, &[*b"mdia", *b"minf", *b"stbl", *b"stsd"])? {
        let (at, end) = contents(&stsd);
        let mut entry = at + 8;
        while let Some(found) = read_top_box(source, entry, end)? {
            entry = found.at + found.size;
            formats.push(found.kind);
        }
    }
    let edits = match descendant(source, trak, &[*b"edts", *b"elst"])? {
        Some(elst) => parse_elst(&load(source, &elst)?)?,
        None => Vec::new(),
    };
    Ok(Some(SoundTrack {
        id,
        formats,
        edits: edits.iter().filter(|edit| edit.media_time >= 0).count(),
    }))
}
