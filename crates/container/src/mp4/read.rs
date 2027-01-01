//! The MP4/MOV/M4A demuxer.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use alpha2_time::FrameRate;
use bytes::Bytes;

use super::boxes::{RawBox, children};
use super::describe::{self, Family};
use super::fragment::{self, FragmentTrack};
use super::index::{self, Gaps, Index, KEY, Playback};
use super::movie::{self, Brands};
use crate::audio::eac3::eac3_packet_frames;
use crate::audio::layout::{PACKET_SOUND_BYTES, packet_sound, states_its_own_sound};
use crate::parameter_sets::hevc_alpha_layer;
use crate::{
    AudioTrack, ContainerReader, DemuxError, FourCc, Packet, Source, TrackId, TrackInfo, TrackKind,
    VideoCodec, VideoTrack,
};

/// The largest `moov` or `moof` box read into memory.
const MAX_HEADER_BOX: u64 = 256 << 20;

/// Reads MP4, MOV and M4A files: their tracks and each track's packets, timed as `FFmpeg`'s MOV
/// demuxer times them.
pub struct Mp4Reader {
    pub(super) source: Box<dyn Source>,
    pub(super) file_len: u64,
    pub(super) tracks: Vec<TrackInfo>,
    pub(super) states: Vec<TrackState>,
    cut_fragment: bool,
}

pub(super) struct TrackState {
    pub(super) index: Index,
    family: Family,
    kind: TrackKind,
    sample_rate: u32,
    timescale: u32,
    pub(super) next: usize,
    /// Skip-samples for the next packet delivered.
    pending_skip: u32,
    trak_without_tables: movie::Trak,
    first_samples_by_description: Vec<Option<index::Entry>>,
}

impl std::fmt::Debug for Mp4Reader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Mp4Reader")
            .field("tracks", &self.tracks)
            .finish_non_exhaustive()
    }
}

/// A top-level box header: type, offset of the box and of its payload, and its clamped size.
pub(super) struct TopBox {
    pub kind: FourCc,
    pub at: u64,
    pub header: u64,
    pub size: u64,
    pub cut: bool,
}

pub(super) fn read_top_box(
    source: &mut dyn Source,
    at: u64,
    file_len: u64,
) -> Result<Option<TopBox>, DemuxError> {
    if file_len.saturating_sub(at) < 8 {
        return Ok(None);
    }
    source.seek(SeekFrom::Start(at))?;
    let mut head = [0; 16];
    source.read_exact(&mut head[..8])?;
    let declared = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
    let kind = FourCc([head[4], head[5], head[6], head[7]]);
    let remaining = file_len - at;
    let (size, header) = match declared {
        0 => (remaining, 8),
        1 => {
            if remaining < 16 {
                return Ok(None);
            }
            source.read_exact(&mut head[8..16])?;
            let mut wide = [0; 8];
            wide.copy_from_slice(&head[8..16]);
            (u64::from_be_bytes(wide), 16)
        }
        size => (size, 8),
    };
    if size < header {
        return Ok(None);
    }
    Ok(Some(TopBox {
        kind,
        at,
        header,
        size: size.min(remaining),
        cut: size > remaining,
    }))
}

pub(super) fn load(source: &mut dyn Source, top: &TopBox) -> Result<RawBox, DemuxError> {
    if top.size > MAX_HEADER_BOX {
        return Err(DemuxError::Invalid(format!(
            "the {} box is larger than this layer reads",
            top.kind
        )));
    }
    source.seek(SeekFrom::Start(top.at))?;
    let mut bytes = vec![0; usize::try_from(top.size).unwrap_or(usize::MAX)];
    source.read_exact(&mut bytes)?;
    Ok(RawBox {
        kind: top.kind,
        header: usize::try_from(top.header).unwrap_or(8),
        bytes: Bytes::from(bytes),
    })
}

/// The most top-level `moof` boxes a file may have.
const MAX_FRAGMENTS: usize = 1 << 21;

pub(super) struct TopLevel {
    brands: Brands,
    moov: RawBox,
    pub fragments: Vec<TopBox>,
    cut_fragment: bool,
    pub end: u64,
}

/// The top-level boxes the reader keeps.
fn scan(source: &mut dyn Source, file_len: u64) -> Result<TopLevel, DemuxError> {
    scan_until(source, file_len, |_, _| false)
}

pub(super) fn scan_head(source: &mut dyn Source, file_len: u64) -> Result<TopLevel, DemuxError> {
    scan_until(source, file_len, |moov, fragments| {
        !fragments.is_empty()
            || !children(&moov.bytes.slice(moov.header..))
                .iter()
                .any(|child| &child.kind.0 == b"mvex")
    })
}

fn scan_until(
    source: &mut dyn Source,
    file_len: u64,
    enough: impl Fn(&RawBox, &[TopBox]) -> bool,
) -> Result<TopLevel, DemuxError> {
    let mut brands = Brands::default();
    let mut moov = None;
    let mut fragments = Vec::new();
    let mut cut_fragment = false;
    let mut at = 0;
    while let Some(top) = read_top_box(source, at, file_len)? {
        match &top.kind.0 {
            b"ftyp" if moov.is_none() => brands = Brands::of_ftyp(load(source, &top)?.payload()),
            b"moov" if moov.is_none() => moov = Some(load(source, &top)?),
            _ => {}
        }
        at = top.at + top.size;
        if &top.kind.0 == b"moof" {
            if top.cut {
                cut_fragment = true;
                break;
            }
            if fragments.len() == MAX_FRAGMENTS {
                return Err(DemuxError::Invalid(
                    "the file has more fragments than this layer reads".into(),
                ));
            }
            fragments.push(top);
        }
        if moov.as_ref().is_some_and(|moov| enough(moov, &fragments)) {
            break;
        }
    }
    let moov = moov.ok_or_else(|| DemuxError::Invalid("the file has no moov box".into()))?;
    Ok(TopLevel {
        brands,
        moov,
        fragments,
        cut_fragment,
        end: at,
    })
}

pub(super) fn read_fragments(
    source: &mut dyn Source,
    fragments: &[TopBox],
    movie: &movie::Movie,
    states: &mut [TrackState],
    context: &mut index::Context,
) -> Result<(), DemuxError> {
    let in_moov = states
        .iter()
        .map(|state| state.index.entries.len())
        .collect::<Vec<_>>();
    for top in fragments {
        let fragment_box = load(source, top)?;
        let mut views = states
            .iter_mut()
            .zip(&movie.tracks)
            .map(|(state, trak)| FragmentTrack {
                track_id: trak.track_id,
                pseudo_entry: trak.pseudo_entry,
                sample_entries: trak.entries.len(),
                index: &mut state.index,
            })
            .collect::<Vec<_>>();
        fragment::read_moof(
            &fragment_box,
            top.at,
            &movie.trex,
            &mut views,
            context.file_len,
            &mut context.entries_left,
        )?;
    }
    for (state, in_moov) in states.iter_mut().zip(in_moov) {
        let shift = i64::from(state.index.dts_shift);
        state
            .index
            .play_as_stored(in_moov, state.kind, 0, shift.saturating_neg());
    }
    Ok(())
}

impl Mp4Reader {
    /// Opens the MP4 file at `path`.
    ///
    /// # Errors
    /// A file that cannot be read, has no `moov`, or breaks this layer's limits.
    pub fn open(path: &std::path::Path) -> Result<Self, DemuxError> {
        Self::new(std::fs::File::open(path)?)
    }

    /// Reads an MP4 file from `source`.
    ///
    /// # Errors
    /// A source that cannot be read, has no `moov`, or breaks this layer's limits.
    pub fn new<R: Read + Seek + Send + 'static>(source: R) -> Result<Self, DemuxError> {
        let mut source: Box<dyn Source> = Box::new(source);
        let file_len = source.seek(SeekFrom::End(0))?;
        let top = scan(source.as_mut(), file_len)?;
        let (movie, context) = Self::parse(&top, file_len)?;
        Ok(Self::index(source, &movie, context, &top, Gaps::Skip)?.0)
    }

    pub(super) fn parse(
        top: &TopLevel,
        file_len: u64,
    ) -> Result<(movie::Movie, index::Context), DemuxError> {
        let moov = &top.moov;
        if movie::has_compressed_header(moov) {
            return Err(DemuxError::Unsupported(
                "compressed QuickTime headers are not read".into(),
            ));
        }
        let movie = movie::parse_moov(&moov.bytes.slice(moov.header..), top.brands)?;
        let context = index::Context {
            movie_timescale: movie.timescale,
            advanced: true,
            file_len,
            entries_left: index::MAX_FILE_ENTRIES,
            gaps: Gaps::Skip,
        };
        Ok((movie, context))
    }

    pub(super) fn index(
        mut source: Box<dyn Source>,
        movie: &movie::Movie,
        mut context: index::Context,
        top: &TopLevel,
        gaps: Gaps,
    ) -> Result<(Self, index::Context), DemuxError> {
        context.gaps = gaps;
        let mut tracks = Vec::with_capacity(movie.tracks.len());
        let mut states = Vec::with_capacity(movie.tracks.len());
        for trak in &movie.tracks {
            let mut trak = trak.clone();
            if trak.timescale == 0 {
                trak.timescale = movie.timescale.max(1);
            }
            let described = describe::describe(&trak, 0)?;
            let layout = index::Layout {
                kind: described.kind,
                family: described.family,
                pcm_frame_bytes: described.pcm_frame_bytes,
                audio: &described.audio_fields,
            };
            let built = index::build(&trak, &layout, &mut context)?;
            tracks.push(TrackInfo {
                id: TrackId(trak.track_id),
                kind: described.kind,
                timescale: trak.timescale,
                duration: None,
                language: describe::language(trak.language),
                title: trak.title.clone(),
                default: trak.enabled,
                enabled: trak.enabled,
                video: described.video,
                audio: described.audio,
            });
            states.push(TrackState {
                index: built,
                family: described.family,
                kind: described.kind,
                sample_rate: 0,
                timescale: trak.timescale,
                next: 0,
                pending_skip: 0,
                trak_without_tables: movie::Trak {
                    tables: movie::Tables::default(),
                    other: Vec::new(),
                    ..trak
                },
                first_samples_by_description: Vec::new(),
            });
        }
        if let Some((track, priming)) = movie.smpb
            && let Some(state) = states.get_mut(track)
        {
            state.index.start_pad = i64::from(priming);
        }
        read_fragments(
            source.as_mut(),
            &top.fragments,
            movie,
            &mut states,
            &mut context,
        )?;
        for (track, state) in tracks.iter_mut().zip(&mut states) {
            if state.family == Family::Aac {
                state.index.skip_samples = state.index.start_pad;
            }
            track.duration = (state.index.duration > 0).then_some(state.index.duration);
            state.first_samples_by_description = state.first_sample_of_each_description();
            state.take_headers(source.as_mut(), context.file_len, 0, track);
            state.sample_rate = track.audio.as_ref().map_or(0, |audio| audio.sample_rate);
            let mut skip = u32::try_from(state.index.skip_samples.max(0)).unwrap_or(u32::MAX);
            if state.index.sound_of_edits {
                let first = (0..state.index.entries.len())
                    .find(|at| !state.hidden(&state.index.entries[*at]));
                skip = first.map_or(0, |at| state.samples_outside_edit(at).0);
            } else {
                state.pending_skip = skip;
            }
            if let Some(audio) = &mut track.audio {
                audio.priming = skip;
            }
            if let Some(video) = &mut track.video {
                video.frame_rate = frame_rate(&state.index, state.timescale);
                video.largest_packet = state.index.entries.iter().map(|entry| entry.size).max();
            }
        }
        let reader = Self {
            source,
            file_len: context.file_len,
            tracks,
            states,
            cut_fragment: top.cut_fragment,
        };
        Ok((reader, context))
    }

    #[cfg(test)]
    pub(crate) fn edit_end(&self, track: TrackId) -> Option<i64> {
        let position = self.tracks.iter().position(|info| info.id == track)?;
        self.states[position].index.edit_end
    }

    fn state(&self, track: TrackId) -> Result<usize, DemuxError> {
        self.tracks
            .iter()
            .position(|info| info.id == track)
            .ok_or(DemuxError::NoSuchTrack(track.0))
    }
}

/// The rate of a track whose samples all last alike but for the last, as `FFmpeg`'s
/// `r_frame_rate` from `stts`.
fn frame_rate(index: &Index, timescale: u32) -> Option<FrameRate> {
    if !index.has_stts {
        return None;
    }
    let mut durations = index.entries.iter().map(|entry| entry.tts.map(|tts| tts.0));
    let first = durations.next()??;
    let count = index.entries.len();
    let constant = index
        .entries
        .iter()
        .take(count.saturating_sub(1))
        .all(|entry| entry.tts.map(|tts| tts.0) == Some(first));
    (constant && first > 0)
        .then(|| FrameRate::new(timescale, first).ok())
        .flatten()
}

const MAX_EAC3_PACKET: u64 = 1 << 20;

impl TrackState {
    fn take_headers(
        &self,
        source: &mut dyn Source,
        file_len: u64,
        description: usize,
        info: &mut TrackInfo,
    ) {
        let mut head = |most| self.first_sample(source, file_len, description, most);
        if let Some(audio) = &mut info.audio
            && states_its_own_sound(audio.codec)
            && let Some(sound) =
                head(PACKET_SOUND_BYTES).and_then(|head| packet_sound(audio.codec, &head))
        {
            sound.correct(audio);
        }
        if let Some(video) = &mut info.video {
            let packet = if video.needs_first_packet() {
                head(u32::MAX).unwrap_or_default()
            } else {
                Vec::new()
            };
            video.take_sets_of_packet(&packet);
            video.take_stream_facts(&packet);
            if video.codec == VideoCodec::Hevc && !packet.is_empty() {
                video.alpha = hevc_alpha_layer(&video.codec_private).unwrap_or(false);
            }
        }
    }

    fn first_sample(
        &self,
        source: &mut dyn Source,
        file_len: u64,
        description: usize,
        most: u32,
    ) -> Option<Vec<u8>> {
        let first = self
            .first_samples_by_description
            .get(description)
            .copied()
            .flatten()?;
        let length = u64::from(first.size.min(most)).min(file_len.saturating_sub(first.pos));
        let mut read = Vec::new();
        source.seek(SeekFrom::Start(first.pos)).ok()?;
        source.take(length).read_to_end(&mut read).ok()?;
        Some(read)
    }

    fn first_sample_of_each_description(&self) -> Vec<Option<index::Entry>> {
        let mut first = vec![None; self.trak_without_tables.entries.len()];
        let mut missing = first.len();
        for entry in &self.index.entries {
            if missing == 0 {
                break;
            }
            if let Some(slot @ None) = first.get_mut(entry.description as usize) {
                *slot = Some(*entry);
                missing -= 1;
            }
        }
        first
    }

    /// The packet times of entry `at`. `data` is its packet, or empty when only its start is
    /// needed, and `len` the packet's size.
    pub(super) fn times(&self, at: usize, data: &[u8], len: u64) -> (i64, i64, i64) {
        let Playback {
            dts,
            pts,
            end,
            cut_from_start,
            cut_from_end,
        } = self.index.entries[at].playback;
        if self.index.sound_of_edits {
            let start = pts.saturating_sub(cut_from_start);
            let end = end.saturating_add(cut_from_end);
            return (start, dts, end.saturating_sub(start));
        }
        let demuxed = self.demuxed_times(at, data, len);
        if self.kind != TrackKind::Video {
            return demuxed;
        }
        let duration = if cut_from_start > 0 {
            end.saturating_sub(pts)
        } else {
            demuxed.2
        };
        (pts, dts, duration)
    }

    pub(super) fn demuxed_times(&self, at: usize, data: &[u8], len: u64) -> (i64, i64, i64) {
        let index = &self.index;
        let entry = index.entries[at];
        let dts = entry.dts;
        let mut duration = match entry.tts {
            Some((delta, _)) if index.has_stts => i64::from(delta),
            _ => 0,
        };
        let pts = match entry.tts {
            Some((_, offset)) if index.has_ctts => dts
                .saturating_add(i64::from(index.dts_shift))
                .saturating_add(i64::from(offset)),
            _ => {
                if duration == 0 {
                    let next = index
                        .entries
                        .get(at + 1)
                        .map_or(index.duration, |next| next.dts);
                    if next >= dts {
                        duration = next.saturating_sub(dts);
                    }
                }
                dts
            }
        };
        match self.family {
            Family::Ac3 => duration = 1536,
            Family::Eac3 => {
                if let Some(samples) = eac3_packet_frames(data) {
                    duration = index::rescale(
                        i64::try_from(samples).unwrap_or(i64::MAX),
                        i64::from(self.timescale),
                        i64::from(self.sample_rate.max(1)),
                    );
                }
            }
            _ => {}
        }
        if duration <= 0 {
            duration = match self.family {
                Family::Pcm(frame) if frame > 0 => {
                    i64::try_from(len).unwrap_or(0) / i64::from(frame)
                }
                _ => duration.max(0),
            };
        }
        (pts, dts, duration)
    }

    fn samples_outside_edit(&self, at: usize) -> (u32, u32) {
        let entry = &self.index.entries[at];
        if !self.index.sound_of_edits || self.hidden(entry) {
            return (0, 0);
        }
        let samples = |units: i64| {
            let (rate, timescale) = (i64::from(self.sample_rate), i64::from(self.timescale));
            u32::try_from(index::rescale(units, rate, timescale)).unwrap_or(u32::MAX)
        };
        (
            samples(entry.playback.cut_from_start),
            samples(entry.playback.cut_from_end),
        )
    }

    fn hidden(&self, entry: &index::Entry) -> bool {
        let flag = if self.kind == TrackKind::Video || self.index.sound_of_edits {
            index::HIDDEN
        } else {
            index::DISCARD
        };
        entry.flags & flag != 0
    }

    fn keyframe(&self, at: usize) -> bool {
        self.index.entries[at].flags & KEY != 0
            || matches!(
                self.family,
                Family::IntraOnly | Family::Pcm(_) | Family::Ac3 | Family::Eac3
            )
            || self.kind == TrackKind::Other
    }

    fn keyframe_before(&self, pts: i64) -> Option<usize> {
        let entries = &self.index.entries;
        let starts_by = |at: usize| {
            let start = if self.index.sound_of_edits {
                entries[at].playback.pts
            } else {
                self.times(at, &[], 0).0
            };
            start <= pts
        };
        let shown = (0..entries.len())
            .rev()
            .find(|at| !self.hidden(&entries[*at]) && starts_by(*at))
            .unwrap_or(0);
        (0..=shown)
            .rev()
            .find(|at| self.keyframe(*at) && starts_by(*at))
    }

    fn stored(&self, file_len: u64) -> &[index::Entry] {
        let entries = &self.index.entries;
        let missing = entries
            .iter()
            .position(|entry| u64::from(entry.size) > file_len.saturating_sub(entry.pos));
        &entries[..missing.unwrap_or(entries.len())]
    }

    /// Skip-samples after seeking to entry `at`: what is left of the priming.
    fn skip_after_seek(&self, at: usize) -> u32 {
        if self.kind != TrackKind::Audio || self.sample_rate == 0 || self.index.sound_of_edits {
            return 0;
        }
        let entries = &self.index.entries;
        let elapsed = index::rescale(
            entries[at].dts.saturating_sub(entries[0].dts),
            i64::from(self.sample_rate),
            i64::from(self.timescale),
        );
        u32::try_from(self.index.start_pad.saturating_sub(elapsed).max(0)).unwrap_or(u32::MAX)
    }
}

impl ContainerReader for Mp4Reader {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn description(&mut self, track: TrackId, index: u32) -> Result<TrackInfo, DemuxError> {
        let (info, state) = self
            .tracks
            .iter()
            .zip(&self.states)
            .find(|(info, _)| info.id == track)
            .ok_or(DemuxError::NoSuchTrack(track.0))?;
        if index == 0 {
            return Ok(info.clone());
        }
        let entry = index as usize;
        let described = describe::describe(&state.trak_without_tables, entry)?;
        if entry >= state.trak_without_tables.entries.len() || described.kind != info.kind {
            return Err(DemuxError::Invalid(format!(
                "sample description {index} of track {} is not one alpha2 reads",
                track.0
            )));
        }
        let mut described = TrackInfo {
            video: described.video.map(|video| VideoTrack {
                frame_rate: info.video.as_ref().and_then(|video| video.frame_rate),
                largest_packet: info.video.as_ref().and_then(|video| video.largest_packet),
                ..video
            }),
            audio: described.audio.map(|audio| AudioTrack {
                priming: info.audio.as_ref().map_or(0, |audio| audio.priming),
                ..audio
            }),
            ..info.clone()
        };
        state.take_headers(self.source.as_mut(), self.file_len, entry, &mut described);
        Ok(described)
    }

    fn descriptions(&self, track: TrackId) -> Vec<u32> {
        let mut used = self
            .tracks
            .iter()
            .zip(&self.states)
            .filter(|(info, _)| info.id == track)
            .flat_map(|(_, state)| &state.index.entries)
            .map(|entry| entry.description)
            .collect::<Vec<_>>();
        used.dedup();
        used.sort_unstable();
        used.dedup();
        used
    }

    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        let position = self.state(track)?;
        let state = &mut self.states[position];
        if state.index.entries.is_empty() {
            state.next = 0;
            return Ok(None);
        }
        let chosen = state.keyframe_before(pts).unwrap_or(0);
        state.next = chosen;
        state.pending_skip = state.skip_after_seek(chosen);
        Ok(Some(state.times(chosen, &[], 0).0))
    }

    fn keyframe_before(&self, track: TrackId, pts: i64) -> Option<i64> {
        let state = &self.states[self.state(track).ok()?];
        if state.kind != TrackKind::Video || state.index.entries.is_empty() {
            return None;
        }
        let at = state.keyframe_before(pts)?;
        Some(state.times(at, &[], 0).0)
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        let position = self.state(track)?;
        let state = &self.states[position];
        let at = state.next;
        let Some(entry) = state.index.entries.get(at).copied() else {
            if !self.cut_fragment {
                return Ok(None);
            }
            return Err(DemuxError::Truncated {
                track: track.0,
                at: at.checked_sub(1).map(|last| {
                    let len = u64::from(state.index.entries[last].size);
                    let (pts, _, duration) = state.times(last, &[], len);
                    pts.saturating_add(duration)
                }),
            });
        };
        let len = u64::from(entry.size);
        if len > self.file_len.saturating_sub(entry.pos) {
            return Err(DemuxError::Truncated {
                track: track.0,
                at: Some(state.times(at, &[], len).0),
            });
        }
        let mut data = vec![0; usize::try_from(entry.size).unwrap_or(0)];
        self.source.seek(SeekFrom::Start(entry.pos))?;
        self.source.read_exact(&mut data)?;
        let state = &mut self.states[position];
        let (pts, dts, duration) = state.times(at, &data, len);
        let keyframe = state.keyframe(at);
        let hidden = state.hidden(&entry);
        state.next = at + 1;
        let skip = std::mem::take(&mut state.pending_skip);
        let (before, after) = state.samples_outside_edit(at);
        Ok(Some(Packet {
            track,
            pts,
            dts,
            duration,
            keyframe,
            data: Bytes::from(data),
            discard: (skip.max(before), after),
            hidden,
            description: entry.description,
        }))
    }

    fn is_cut_short(&mut self) -> Result<bool, DemuxError> {
        let file_len = self.file_len;
        let lacks_samples =
            |state: &TrackState| state.stored(file_len).len() < state.index.entries.len();
        Ok(self.cut_fragment || self.states.iter().any(lacks_samples))
    }

    fn last_presented(&mut self, track: TrackId) -> Result<Option<Range<i64>>, DemuxError> {
        let state = &self.states[self.state(track)?];
        if state.kind != TrackKind::Video {
            return crate::walked_last(self, track);
        }
        let shown = state.stored(self.file_len).iter();
        Ok(shown
            .filter(|entry| !state.hidden(entry))
            .map(|entry| entry.playback.pts..entry.playback.end)
            .max_by_key(|shown| shown.end))
    }

    fn presented_end(&mut self, track: TrackId) -> Result<Option<i64>, DemuxError> {
        let position = self.state(track)?;
        let state = &self.states[position];
        let shown = state
            .stored(self.file_len)
            .iter()
            .enumerate()
            .filter(|(_, entry)| !state.hidden(entry));
        if state.kind == TrackKind::Video {
            return Ok(shown.map(|(_, entry)| entry.playback.end).max());
        }
        let latest = if state.family == Family::Eac3 {
            // Only the frame headers tell how many samples an E-AC-3 packet holds.
            let Some((at, entry)) = shown.max_by_key(|(at, _)| state.times(*at, &[], 0).0) else {
                return Ok(None);
            };
            let len = u64::from(entry.size);
            let mut data = Vec::new();
            self.source.seek(SeekFrom::Start(entry.pos))?;
            (&mut self.source)
                .take(len.min(MAX_EAC3_PACKET))
                .read_to_end(&mut data)?;
            let (pts, _, duration) = state.times(at, &data, len);
            Some(pts.saturating_add(duration))
        } else {
            shown
                .map(|(at, entry)| {
                    let len = self.file_len.saturating_sub(entry.pos);
                    let (pts, _, duration) = state.times(at, &[], len.min(u64::from(entry.size)));
                    let end = pts.saturating_add(duration);
                    if state.index.sound_of_edits {
                        end.min(entry.playback.end)
                    } else {
                        end
                    }
                })
                .max()
        };
        Ok(match state.index.edit_end {
            Some(limit) => latest.map(|end| end.min(limit)),
            None => latest,
        })
    }
}
