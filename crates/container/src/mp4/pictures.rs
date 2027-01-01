use std::io::{Read, Seek, SeekFrom};

use super::index::{self, DISCARD, Gaps, HIDDEN, IN_GAP, KEY};
use super::movie::{Edit, Movie, parse_elst};
use super::read::{Mp4Reader, TopBox, load, read_fragments, read_top_box, scan_head};
use crate::{DemuxError, Source, TrackId, TrackKind};

/// The video tracks of an MP4 or MOV file whose pictures `FFmpeg`'s demuxer times otherwise than
/// the file's edit list and composition offsets do (ISO/IEC 14496-12, 8.6.1.3 and 8.6.6).
pub struct PictureEdits {
    reader: Mp4Reader,
    fragments: Option<Fragments>,
    tracks: Vec<TrackId>,
}

struct Fragments {
    movie: Movie,
    context: index::Context,
    next_box: u64,
    decode_delays: Vec<i64>,
}

/// One packet of a track in [`PictureEdits`], with its times in the track's units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditedPicture {
    /// Byte position in the file.
    pub position: u64,
    /// The decode time `FFmpeg` gives the packet.
    pub demuxed_dts: i64,
    /// The presentation time `FFmpeg` gives the packet.
    pub demuxed_pts: i64,
    /// Decoding can start here.
    pub keyframe: bool,
    /// When the packet is decoded.
    pub dts: i64,
    /// When the picture is shown.
    pub pts: i64,
    /// How long the packet lasts from `pts`.
    pub duration: i64,
    /// Whether the picture is shown, or only decoded for others.
    pub shown: bool,
    /// Whether `FFmpeg` reads the packet for an empty edit, in which nothing plays.
    pub in_gap: bool,
}

/// What `FFmpeg`'s demuxer places off the timeline of the MP4 or MOV file `source`, or `None` when
/// it places every picture on it. Of a fragmented file this reads the first fragment only, and the
/// others as [`PictureEdits::picture_at`] needs them.
///
/// # Errors
/// A source that cannot be read, has no `moov`, or breaks this layer's limits.
pub fn picture_edits<R: Read + Seek + Send + 'static>(
    source: R,
) -> Result<Option<PictureEdits>, DemuxError> {
    let mut source: Box<dyn Source> = Box::new(source);
    let file_len = source.seek(SeekFrom::End(0))?;
    if !may_be_misplaced(source.as_mut(), file_len)? {
        return Ok(None);
    }
    let head = scan_head(source.as_mut(), file_len)?;
    let next_box = head.end;
    let fragmented = !head.fragments.is_empty();
    let (movie, context) = Mp4Reader::parse(&head, file_len)?;
    let (reader, context) = Mp4Reader::index(source, &movie, context, &head, Gaps::AsFfmpeg)?;
    let tracks = reader
        .video_tracks()
        .filter(|(at, _)| {
            if fragmented {
                reader.index_of(*at).dts_shift > 0
            } else {
                (0..reader.index_of(*at).entries.len()).any(|entry| reader.is_misplaced(*at, entry))
            }
        })
        .map(|(_, track)| track)
        .collect::<Vec<_>>();
    if tracks.is_empty() {
        return Ok(None);
    }
    let decode_delays = (0..movie.tracks.len())
        .map(|at| i64::from(reader.index_of(at).dts_shift))
        .collect();
    Ok(Some(PictureEdits {
        reader,
        fragments: fragmented.then_some(Fragments {
            movie,
            context,
            next_box,
            decode_delays,
        }),
        tracks,
    }))
}

fn may_be_misplaced(source: &mut dyn Source, file_len: u64) -> Result<bool, DemuxError> {
    let Some(moov) = find(source, 0, file_len, *b"moov")? else {
        return Ok(true);
    };
    let (mut at, end) = contents(&moov);
    while let Some(child) = read_top_box(source, at, end)? {
        at = child.at + child.size;
        let misplaced = match &child.kind.0 {
            b"mvex" => true,
            b"trak" => track_may_be_misplaced(source, &child)?,
            _ => false,
        };
        if misplaced {
            return Ok(true);
        }
    }
    Ok(false)
}

fn track_may_be_misplaced(source: &mut dyn Source, trak: &TopBox) -> Result<bool, DemuxError> {
    let handler = match descendant(source, trak, &[*b"mdia", *b"hdlr"])? {
        Some(hdlr) => load(source, &hdlr)?
            .payload()
            .get(8..12)
            .map(<[u8]>::to_vec),
        None => None,
    };
    if handler.as_deref() != Some(b"vide") {
        return Ok(false);
    }
    let edits = match descendant(source, trak, &[*b"edts", *b"elst"])? {
        Some(elst) => parse_elst(&load(source, &elst)?)?,
        None => Vec::new(),
    };
    let edits = edits
        .iter()
        .skip_while(|edit| edit.media_time == -1)
        .collect::<Vec<_>>();
    let ctts = descendant(source, trak, &[*b"mdia", *b"minf", *b"stbl", *b"ctts"])?;
    let Some(ctts) = ctts else {
        return Ok(!matches!(edits[..], [] | [Edit { media_time: 0, .. }]));
    };
    Ok(match edits[..] {
        [] => load(source, &ctts)?
            .payload()
            .get(8..)
            .unwrap_or_default()
            .as_chunks::<8>()
            .0
            .iter()
            .any(|entry| entry[4] & 0x80 != 0),
        [edit] => {
            let first = TopBox {
                size: ctts.size.min(ctts.header + 16),
                ..ctts
            };
            let offset = load(source, &first)?
                .payload()
                .get(12..16)
                .map(<[u8]>::to_vec);
            let offset = offset.and_then(|offset| <[u8; 4]>::try_from(offset).ok());
            edit.media_time != i64::from(offset.map_or(0, i32::from_be_bytes))
        }
        _ => true,
    })
}

pub(super) const fn contents(parent: &TopBox) -> (u64, u64) {
    (parent.at + parent.header, parent.at + parent.size)
}

pub(super) fn find(
    source: &mut dyn Source,
    mut at: u64,
    end: u64,
    kind: [u8; 4],
) -> Result<Option<TopBox>, DemuxError> {
    while let Some(found) = read_top_box(source, at, end)? {
        if found.kind.0 == kind {
            return Ok(Some(found));
        }
        at = found.at + found.size;
    }
    Ok(None)
}

pub(super) fn descendant(
    source: &mut dyn Source,
    parent: &TopBox,
    path: &[[u8; 4]],
) -> Result<Option<TopBox>, DemuxError> {
    let (mut at, mut end) = contents(parent);
    let mut found = None;
    for kind in path {
        let Some(child) = find(source, at, end, *kind)? else {
            return Ok(None);
        };
        (at, end) = contents(&child);
        found = Some(child);
    }
    Ok(found)
}

impl PictureEdits {
    /// The tracks with a misplaced picture.
    #[must_use]
    pub fn tracks(&self) -> &[TrackId] {
        &self.tracks
    }

    /// Whether the file is fragmented, so that [`Self::pictures`] holds what was read so far.
    #[must_use]
    pub const fn is_fragmented(&self) -> bool {
        self.fragments.is_some()
    }

    /// The packets of `track` in the order `FFmpeg` reads them; none for an unknown track.
    #[must_use]
    pub fn pictures(&self, track: TrackId) -> Vec<EditedPicture> {
        let Some(at) = self.reader.position(track) else {
            return Vec::new();
        };
        (0..self.reader.index_of(at).entries.len())
            .map(|entry| self.reader.picture(at, entry))
            .collect()
    }

    /// How much later than the file `FFmpeg` shows the pictures of `track`, by the fragments read so
    /// far.
    #[must_use]
    pub fn delay(&self, track: TrackId) -> i64 {
        self.reader
            .position(track)
            .map_or(0, |at| i64::from(self.reader.index_of(at).dts_shift))
    }

    /// The packet of `track` at byte `position`, for which this reads on to the fragment that
    /// holds it.
    ///
    /// # Errors
    /// A fragment that cannot be read or breaks this layer's limits.
    pub fn picture_at(
        &mut self,
        track: TrackId,
        position: u64,
    ) -> Result<Option<EditedPicture>, DemuxError> {
        let Some(at) = self.reader.position(track) else {
            return Ok(None);
        };
        loop {
            if let Some(entry) = self.reader.entry_at(at, position) {
                let mut picture = self.reader.picture(at, entry);
                if let Some(fragments) = &self.fragments {
                    picture.dts = picture
                        .demuxed_dts
                        .saturating_sub(fragments.decode_delays[at])
                        .min(picture.pts);
                }
                return Ok(Some(picture));
            }
            if !self.read_next_fragment(position)? {
                return Ok(None);
            }
        }
    }

    fn read_next_fragment(&mut self, position: u64) -> Result<bool, DemuxError> {
        let Some(fragments) = &mut self.fragments else {
            return Ok(false);
        };
        let file_len = self.reader.file_len;
        while fragments.next_box <= position {
            let Some(top) =
                read_top_box(self.reader.source.as_mut(), fragments.next_box, file_len)?
            else {
                return Ok(false);
            };
            fragments.next_box = top.at.saturating_add(top.size);
            if is_whole_fragment(&top) {
                read_fragments(
                    self.reader.source.as_mut(),
                    &[top],
                    &fragments.movie,
                    &mut self.reader.states,
                    &mut fragments.context,
                )?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn is_whole_fragment(top: &TopBox) -> bool {
    &top.kind.0 == b"moof" && !top.cut
}

impl Mp4Reader {
    fn position(&self, track: TrackId) -> Option<usize> {
        self.tracks.iter().position(|info| info.id == track)
    }

    fn index_of(&self, at: usize) -> &index::Index {
        &self.states[at].index
    }

    fn video_tracks(&self) -> impl Iterator<Item = (usize, TrackId)> + '_ {
        self.tracks
            .iter()
            .enumerate()
            .filter(|(_, info)| info.kind == TrackKind::Video)
            .map(|(at, info)| (at, info.id))
    }

    fn entry_at(&mut self, at: usize, position: u64) -> Option<usize> {
        let state = &mut self.states[at];
        let entries = &state.index.entries;
        let found = if entries
            .get(state.next)
            .is_some_and(|entry| entry.pos == position)
        {
            state.next
        } else {
            entries.iter().rposition(|entry| entry.pos == position)?
        };
        state.next = found + 1;
        Some(found)
    }

    fn is_misplaced(&self, at: usize, entry: usize) -> bool {
        let picture = self.picture(at, entry);
        let demuxed_shown = self.index_of(at).entries[entry].flags & DISCARD == 0;
        picture.shown != demuxed_shown || (picture.shown && picture.pts != picture.demuxed_pts)
    }

    fn picture(&self, at: usize, entry: usize) -> EditedPicture {
        let state = &self.states[at];
        let indexed = state.index.entries[entry];
        let demuxed = state.demuxed_times(entry, &[], 0);
        let (pts, dts, duration) = state.times(entry, &[], 0);
        EditedPicture {
            position: indexed.pos,
            demuxed_dts: demuxed.1,
            demuxed_pts: demuxed.0,
            keyframe: indexed.flags & KEY != 0,
            dts,
            pts,
            duration,
            shown: indexed.flags & HIDDEN == 0,
            in_gap: indexed.flags & IN_GAP != 0,
        }
    }
}
