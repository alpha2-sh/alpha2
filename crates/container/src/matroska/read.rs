//! The Matroska and `WebM` demuxer.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;

use alpha2_time::{MediaTime, TICKS_PER_SECOND};
use bytes::{Bytes, BytesMut};

use super::block::{self, Block, Head};
use super::describe::{self, Described, Encoding, Entry, Parser, Timing, rescale};
use super::ebml::{self, Children, Header, Span, Step, header_at, id, is_level1};
use super::timing::{Clock, Raw};
use crate::audio::Input;
use crate::audio::layout::{packet_sound, states_its_own_sound};
use crate::{
    ContainerReader, DemuxError, MAX_TRACKS, Packet, Source, TrackId, TrackInfo, VideoCodec,
    VideoTrack,
};

/// The largest level-1 element other than a Cluster read into memory.
const MAX_HEADER_ELEMENT: u64 = 64 << 20;
/// The largest block or block group read into memory.
const MAX_BLOCK: u64 = 256 << 20;
/// Packets waiting for a decode time beyond the deepest reordering (16 frames).
const MAX_HELD: usize = 17;
const REORDER_WINDOW: usize = MAX_HELD;
const FIRST_TAIL_SPAN: u64 = 1 << 20;
const CHAINED_CLUSTER_ELEMENTS: usize = 64;
const MAX_FALSE_CLUSTERS: usize = 256;
/// How far stream probing reads (`FFmpeg`'s default `probesize`).
const PROBE_BYTES: u64 = 5_000_000;

/// Reads Matroska and `WebM` files: their tracks and each track's packets, timed as `FFmpeg`'s
/// Matroska demuxer and generic demuxing layer time them.
///
/// Timestamps are in the track's time base, `TimestampScale` nanoseconds (milliseconds by
/// default). Decode times `FFmpeg` leaves unset (the first packets of a reordered H.264, HEVC or
/// MPEG-4 Part 2 stream) are the next packet's decode time less the packet's duration.
pub struct MatroskaReader<'a> {
    input: Input<'a>,
    segment: Segment,
    tracks: Vec<TrackInfo>,
    states: Vec<TrackState>,
    clusters: BTreeMap<u64, u64>,
    /// `CuePoint`s: cluster position and cue time, both of any track.
    cues: Vec<(u64, u64)>,
    ends: Option<Ends>,
}

impl std::fmt::Debug for MatroskaReader<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MatroskaReader")
            .field("tracks", &self.tracks)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    end: u64,
    cut: bool,
    declared_duration: Option<u64>,
    first_cluster: Option<u64>,
    scale: u64,
    duration: Option<MediaTime>,
}

/// Where a scan of blocks stands.
#[derive(Clone, Copy, Debug)]
struct Scan {
    pos: u64,
    cluster: Option<Cluster>,
    stop: Option<u64>,
    last_element: LastElement,
    latest: Option<Seen>,
    cut: bool,
}

#[derive(Clone, Copy, Debug)]
struct Seen {
    time: u64,
    step: u64,
}

impl Scan {
    const fn new(pos: u64, stop: Option<u64>) -> Self {
        Self {
            pos,
            cluster: None,
            stop,
            last_element: LastElement::Nothing,
            latest: None,
            cut: false,
        }
    }

    fn saw(&mut self, time: u64) {
        let step = match self.latest {
            Some(before) if before.time == time => before.step,
            Some(before) => before.time.abs_diff(time),
            None => 0,
        };
        self.latest = Some(Seen { time, step });
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LastElement {
    Nothing,
    WholeCluster,
    CutCluster,
    Other,
}

#[derive(Clone, Copy, Debug)]
struct Cluster {
    /// Where its payload ends; `None` for an unknown size.
    end: Option<u64>,
    timestamp: u64,
}

/// A `SimpleBlock` or `BlockGroup` element found by a scan.
#[derive(Clone, Copy, Debug)]
struct Found {
    /// The element's first byte, which names the block.
    at: u64,
    payload: u64,
    size: u64,
    group: bool,
    cluster_timestamp: u64,
}

#[derive(Clone, Debug, Default)]
struct TrackEnd {
    packets: usize,
    latest: Option<Range<i64>>,
}

#[derive(Debug)]
struct Ends {
    scanned_from: u64,
    tracks: Vec<TrackEnd>,
}

/// A seek's keyframe: the block (by position) and lace it is in, and its presentation time.
type Landing = ((u64, usize), i64);

/// A packet waiting to be handed out, with the block and lace it came from.
struct Pending {
    packet: Packet,
    origin: (u64, usize),
    has_dts: bool,
}

struct TrackState {
    number: u64,
    described: Described,
    track_scale: f64,
    /// The segment's `TimestampScale`, which turns a `DefaultDuration` into ticks.
    segment_scale: u64,
    default_duration: u64,
    stripped: Bytes,
    clock_start: Clock,
    clock: Clock,
    scan: Scan,
    /// The block of the AAC frame `FFmpeg` times before its decoder knows the frame length.
    first_block: Option<u64>,
    /// Packets ready to hand out, and packets waiting for a later decode time.
    ready: VecDeque<Pending>,
    held: VecDeque<Pending>,
    /// Packets before this block and lace are dropped (a seek target).
    skip_until: Option<(u64, usize)>,
    /// The block and lace of the track's first packet, once a scan from the start produced it.
    first_packet: Option<(u64, usize)>,
    /// Whether the track's scan started at the first cluster and has produced nothing yet.
    from_start: bool,
    ended: bool,
    reached: Option<i64>,
}

impl TrackState {
    fn new(entry: &Entry, described: Described, segment: &Segment) -> Self {
        let clock = clock_of(&described);
        Self {
            number: entry.number,
            described,
            track_scale: if entry.track_scale < 0.01 || entry.track_scale.is_nan() {
                1.0
            } else {
                entry.track_scale
            },
            segment_scale: segment.scale,
            default_duration: entry.default_duration,
            stripped: match &entry.encoding {
                Encoding::Stripped(bytes) => bytes.clone(),
                _ => Bytes::new(),
            },
            clock_start: clock.clone(),
            clock,
            scan: Scan::new(segment.first_cluster.unwrap_or(segment.end), None),
            first_block: None,
            ready: VecDeque::new(),
            held: VecDeque::new(),
            skip_until: None,
            first_packet: None,
            from_start: true,
            ended: false,
            reached: None,
        }
    }

    fn needs_first_packet(&self) -> bool {
        let info = &self.described.info;
        let sound = info.audio.as_ref();
        let pictures = info.video.as_ref();
        sound.is_some_and(|audio| states_its_own_sound(audio.codec))
            || pictures.is_some_and(VideoTrack::needs_first_packet)
    }

    fn take_headers(&mut self, packet: &[u8]) {
        let (info, timing) = (&mut self.described.info, &mut self.described.timing);
        if let Some(audio) = &mut info.audio
            && let Some(sound) = packet_sound(audio.codec, packet)
        {
            sound.correct(audio);
            if let Timing::Parsed { rate, .. } = timing {
                *rate = sound.sample_rate;
            }
        }
        if let Some(video) = &mut info.video {
            video.take_sets_of_packet(packet);
            video.take_stream_facts(packet);
            if let Timing::Video { depth, .. } = timing {
                *depth = describe::timed_depth(video.codec, &video.codec_private);
            }
        }
        self.clock_start = clock_of(&self.described);
        self.clock = self.clock_start.clone();
    }

    fn whole_packet(&self, frame: &Bytes) -> Bytes {
        if self.stripped.is_empty() {
            return frame.clone();
        }
        let mut joined = BytesMut::with_capacity(self.stripped.len() + frame.len());
        joined.extend_from_slice(&self.stripped);
        joined.extend_from_slice(frame);
        joined.freeze()
    }

    fn end_window(&self) -> usize {
        match &self.described.timing {
            Timing::Video { depth, .. } if *depth > 0 => REORDER_WINDOW,
            Timing::Video { .. } if is_reordered(&self.described) => REORDER_WINDOW,
            Timing::Parsed {
                parser: Parser::Vorbis(_),
                ..
            } => 2,
            _ => 1,
        }
    }

    fn cluster_time(&self, ticks: u64) -> i64 {
        let scale = i64::try_from(self.described.time_base.0).unwrap_or(1);
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "Matroska times are far below 2^52 ticks"
        )]
        let scaled = (ticks as f64 / self.track_scale) as i64;
        scaled
            .saturating_sub(self.described.delay)
            .saturating_mul(scale)
    }

    const fn is_played(&self) -> bool {
        self.described.info.video.is_some() || self.described.info.audio.is_some()
    }

    /// The packets `FFmpeg`'s stream probing reads of this track before it knows enough: the
    /// frames its decoder takes to show a picture and settle the reorder depth, one for audio.
    fn probe_packets(&self) -> usize {
        match (&self.described.timing, &self.described.info.video) {
            (Timing::Video { depth, .. }, Some(video)) => match video.codec {
                VideoCodec::H264 if *depth == 0 => 8,
                VideoCodec::H264 => depth + 2,
                _ => depth + 1,
            },
            (_, None) if self.described.info.audio.is_some() => 1,
            _ => 0,
        }
    }
}

fn start_at(starts: &[(u64, i64)], target: i64) -> usize {
    starts
        .iter()
        .rposition(|(_, time)| *time <= target)
        .unwrap_or(0)
}

fn clock_of(described: &Described) -> Clock {
    Clock::new(
        described.timing.clone(),
        described.intra,
        described.decode_times,
        is_reordered(described),
        described.time_base,
    )
}

fn is_reordered(described: &Described) -> bool {
    matches!(
        described.info.video.as_ref().map(|video| video.codec),
        Some(VideoCodec::H264 | VideoCodec::Hevc)
    )
}

fn is_cluster_child(element: u32) -> bool {
    const POSITION: u32 = 0xA7;
    const PREVIOUS_SIZE: u32 = 0xAB;
    const ENCRYPTED_BLOCK: u32 = 0xAF;
    const SILENT_TRACKS: u32 = 0x5854;
    const VOID: u32 = 0xEC;
    matches!(
        element,
        id::CLUSTER_TIMESTAMP
            | id::SIMPLE_BLOCK
            | id::BLOCK_GROUP
            | id::CRC32
            | POSITION
            | PREVIOUS_SIZE
            | ENCRYPTED_BLOCK
            | SILENT_TRACKS
            | VOID
    )
}

fn invalid(reason: impl Into<String>) -> DemuxError {
    DemuxError::Invalid(reason.into())
}

/// The payload of the element at `pos` with header `header`, at most `limit` bytes.
fn load(input: &mut Input, pos: u64, header: Header, limit: u64) -> Result<Bytes, DemuxError> {
    let size = header.size.unwrap_or(0);
    if size > limit {
        return Err(invalid(format!(
            "a Matroska element of {size} bytes is larger than this layer reads"
        )));
    }
    let start = pos + header.len as u64;
    let available = input.len().saturating_sub(start).min(size);
    let length = usize::try_from(available).map_err(|_| invalid("an element is too large"))?;
    Ok(Bytes::copy_from_slice(input.exact(start, length)?))
}

/// The position of the next Cluster ID at or after `pos`, before `end`.
fn resync(input: &mut Input, mut pos: u64, end: u64) -> Result<Option<u64>, DemuxError> {
    const CLUSTER: [u8; 4] = [0x1f, 0x43, 0xb6, 0x75];
    while pos < end {
        let window = input.peek(pos, 1 << 16)?;
        if window.len() < 4 {
            return Ok(None);
        }
        if let Some(found) = window.windows(4).position(|bytes| bytes == CLUSTER) {
            return Ok(Some(pos + found as u64));
        }
        pos += window.len() as u64 - 3;
    }
    Ok(None)
}

/// Reads the EBML header and returns where the Segment's payload starts and ends.
fn open_segment(input: &mut Input) -> Result<(u64, u64, bool), DemuxError> {
    let Some(head) = header_at(input, 0)? else {
        return Err(invalid("the file has no EBML header"));
    };
    if head.id != id::EBML {
        return Err(invalid("the file has no EBML header"));
    }
    let body = load(input, 0, head, 1 << 16)?;
    let mut doc_type = String::from("(none)");
    let (mut read_version, mut max_size, mut max_id, mut doc_read) = (1, 8, 4, 1);
    for (element, value) in Children::new(&body) {
        let number = || ebml::uint(value).unwrap_or(0);
        match element {
            id::EBML_READ_VERSION => read_version = number(),
            id::EBML_MAX_SIZE_LENGTH => max_size = number(),
            id::EBML_MAX_ID_LENGTH => max_id = number(),
            id::DOC_TYPE => doc_type = ebml::string(value),
            id::DOC_TYPE_READ_VERSION => doc_read = number(),
            _ => {}
        }
    }
    if read_version > 1 || max_size > 8 || max_id > 4 || doc_read > 3 {
        return Err(DemuxError::Unsupported(format!(
            "EBML read version {read_version}, doc type {doc_type} version {doc_read} is not read"
        )));
    }
    let mut pos = head.len as u64 + head.size.unwrap_or(0);
    let file_len = input.len();
    loop {
        let Some(found) = header_at(input, pos)? else {
            return Err(invalid("the file has no Matroska segment"));
        };
        let payload = pos + found.len as u64;
        if found.id == id::SEGMENT {
            let end = found
                .size
                .map_or(file_len, |size| payload.saturating_add(size));
            return Ok((payload, end.min(file_len), end > file_len));
        }
        match found.size {
            Some(size) => pos = payload.saturating_add(size),
            None => return Err(invalid("the file has no Matroska segment")),
        }
    }
}

/// The level-1 elements the reader keeps.
#[derive(Default)]
struct Headers {
    scale: Option<u64>,
    duration: Option<f64>,
    entries: Option<Vec<Entry>>,
    /// The Tracks element holds more than [`MAX_TRACKS`] entries.
    too_many_tracks: bool,
    cues: Option<Vec<(u64, u64)>>,
    seeks: Vec<(u32, u64)>,
}

impl Headers {
    fn take(&mut self, element: u32, body: &[u8], start: u64) {
        match element {
            id::INFO if self.scale.is_none() => {
                let mut scale = 1_000_000;
                for (child, value) in Children::new(body) {
                    match child {
                        id::TIMESTAMP_SCALE => scale = ebml::uint(value).unwrap_or(0),
                        id::DURATION => self.duration = ebml::float(value),
                        _ => {}
                    }
                }
                self.scale = Some(if scale == 0 { 1_000_000 } else { scale });
            }
            id::TRACKS if self.entries.is_none() => {
                let mut entries = Vec::new();
                let mut within = true;
                for (_, entry) in Children::new(body).filter(|(child, _)| *child == id::TRACK_ENTRY)
                {
                    if entries.len() == MAX_TRACKS {
                        within = false;
                        break;
                    }
                    entries.push(describe::entry(entry));
                }
                self.too_many_tracks = !within;
                self.entries = Some(entries);
            }
            id::CUES if self.cues.is_none() => self.cues = Some(cues(body, start)),
            id::SEEK_HEAD => self.seeks.extend(seeks(body)),
            _ => {}
        }
    }
}

/// The level-1 elements before the first Cluster, then those the `SeekHead`s point to that are
/// still missing, and where the first Cluster is.
fn read_headers(
    input: &mut Input,
    start: u64,
    end: u64,
) -> Result<(Headers, Option<u64>), DemuxError> {
    let mut headers = Headers::default();
    let mut first_cluster = None;
    let mut pos = start;
    while pos < end {
        let Some(found) = header_at(input, pos)? else {
            first_cluster = resync(input, pos + 1, end)?;
            break;
        };
        if found.id == id::CLUSTER {
            first_cluster = Some(pos);
            break;
        }
        let Some(size) = found.size else {
            break;
        };
        if matches!(found.id, id::INFO | id::TRACKS | id::CUES | id::SEEK_HEAD) {
            let body = load(input, pos, found, MAX_HEADER_ELEMENT)?;
            headers.take(found.id, &body, start);
        }
        pos = pos + found.len as u64 + size;
    }
    for (element, position) in std::mem::take(&mut headers.seeks) {
        let missing = match element {
            id::INFO => headers.scale.is_none(),
            id::TRACKS => headers.entries.is_none(),
            id::CUES => headers.cues.is_none(),
            _ => false,
        };
        let at = start.saturating_add(position);
        if !missing || at >= end {
            continue;
        }
        if let Some(found) = header_at(input, at)?
            && found.id == element
            && found.size.is_some()
        {
            let body = load(input, at, found, MAX_HEADER_ELEMENT)?;
            headers.take(element, &body, start);
        }
    }
    Ok((headers, first_cluster))
}

fn seeks(body: &[u8]) -> Vec<(u32, u64)> {
    Children::new(body)
        .filter(|(element, _)| *element == id::SEEK)
        .filter_map(|(_, seek)| {
            let (mut target, mut position) = (None, None);
            for (element, value) in Children::new(seek) {
                match element {
                    id::SEEK_ID => target = ebml::uint(value),
                    id::SEEK_POSITION => position = ebml::uint(value),
                    _ => {}
                }
            }
            Some((u32::try_from(target?).ok()?, position?))
        })
        .collect()
}

/// The most cue positions kept; later ones are ignored, since cues only shorten seeks.
const MAX_CUE_POSITIONS: usize = 1 << 20;

const MAX_CLUSTER_POSITIONS: usize = 1 << 20;

fn cues(body: &[u8], start: u64) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for (element, point) in Children::new(body) {
        if found.len() >= MAX_CUE_POSITIONS {
            break;
        }
        if element != id::CUE_POINT {
            continue;
        }
        let mut time = 0;
        let mut positions = Vec::new();
        for (child, value) in Children::new(point) {
            match child {
                id::CUE_TIME => time = ebml::uint(value).unwrap_or(0),
                id::CUE_TRACK_POSITIONS => {
                    for (inner, number) in Children::new(value) {
                        if inner == id::CUE_CLUSTER_POSITION
                            && let Some(position) = ebml::uint(number)
                        {
                            positions.push(start.saturating_add(position));
                        }
                    }
                }
                _ => {}
            }
        }
        let room = MAX_CUE_POSITIONS - found.len();
        found.extend(
            positions
                .into_iter()
                .take(room)
                .map(|position| (position, time)),
        );
    }
    found
}

/// The `Info` `Duration` of `duration` segment ticks of `scale` nanoseconds, truncated to whole
/// microseconds as `FFmpeg` stores a file's duration, then rounded to ticks.
fn segment_duration(duration: f64, scale: u64) -> Option<MediaTime> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a timestamp scale is far below 2^52"
    )]
    let micros = (duration * scale as f64 / 1_000.0).trunc();
    if !micros.is_finite() || micros <= 0.0 || micros >= 9.0e15 {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "whole and within range, checked above"
    )]
    let micros = micros as i64;
    let ticks = (i128::from(micros) * i128::from(TICKS_PER_SECOND) + 500_000) / 1_000_000;
    i64::try_from(ticks).ok().map(MediaTime::from_ticks)
}

impl<'a> MatroskaReader<'a> {
    #[cfg(test)]
    pub(super) fn clusters_seen(&self) -> usize {
        self.clusters.len()
    }

    /// Opens the Matroska or `WebM` file at `path`.
    ///
    /// # Errors
    /// A file that cannot be read, is not Matroska, or breaks this layer's limits.
    pub fn open(path: &std::path::Path) -> Result<Self, DemuxError> {
        Self::new(std::fs::File::open(path)?)
    }

    /// Reads a Matroska or `WebM` file from `source`.
    ///
    /// # Errors
    /// A source that cannot be read, is not Matroska, or breaks this layer's limits.
    pub fn new(source: impl Source + 'a) -> Result<Self, DemuxError> {
        let source: Box<dyn Source + 'a> = Box::new(source);
        let mut input = Input::new(source)?;
        let (start, end, cut) = open_segment(&mut input)?;
        let (headers, first_cluster) = read_headers(&mut input, start, end)?;
        let scale = headers.scale.unwrap_or(1_000_000);
        let segment = Segment {
            end,
            cut,
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a float cast saturates, and a duration is not negative"
            )]
            declared_duration: headers.duration.map(|duration| duration as u64),
            first_cluster,
            scale,
            duration: headers
                .duration
                .and_then(|duration| segment_duration(duration, scale)),
        };
        let mut tracks = Vec::new();
        let mut states = Vec::new();
        if headers.too_many_tracks {
            return Err(DemuxError::Invalid(
                "the file has more tracks than this layer reads".into(),
            ));
        }
        for entry in headers.entries.unwrap_or_default() {
            if !describe::listed(&entry) {
                continue;
            }
            let described = describe::describe(&entry, segment.scale)?;
            tracks.push(described.info.clone());
            states.push(TrackState::new(&entry, described, &segment));
        }
        let mut cues = headers.cues.unwrap_or_default();
        cues.retain(|(position, _)| *position >= start && *position < end);
        cues.sort_unstable();
        cues.dedup();
        let mut reader = Self {
            input,
            segment,
            tracks,
            states,
            clusters: BTreeMap::new(),
            cues,
            ends: None,
        };
        reader.probe_headers()?;
        reader.probe()?;
        Ok(reader)
    }

    fn state(&self, track: TrackId) -> Result<usize, DemuxError> {
        self.tracks
            .iter()
            .position(|info| info.id == track)
            .ok_or(DemuxError::NoSuchTrack(track.0))
    }

    /// Whether the file ends before the media its Segment declares, by the rule of
    /// [`DemuxError::Truncated`]. Reads element headers from the cluster at byte `from` to the end,
    /// or from the first one when no cluster can start there.
    ///
    /// # Errors
    /// A read failure.
    pub fn is_cut_off(&mut self, from: Option<u64>) -> Result<bool, DemuxError> {
        let start = self.segment.first_cluster.unwrap_or(self.segment.end);
        let inside = start..self.input.len();
        let from = from.filter(|from| inside.contains(from)).unwrap_or(start);
        let mut scan = Scan::new(from, None);
        while let Some(found) = self.next_block(&mut scan)? {
            self.see(&found, &mut scan)?;
        }
        Ok(scan.cut)
    }

    fn see(&mut self, found: &Found, scan: &mut Scan) -> Result<Option<Head>, DemuxError> {
        let head = self.block_head(found)?;
        if let Some(head) = &head {
            scan.saw(
                found
                    .cluster_timestamp
                    .saturating_add_signed(i64::from(head.relative)),
            );
        }
        Ok(head)
    }

    /// The next block element `scan` reaches, of any track.
    fn next_block(&mut self, scan: &mut Scan) -> Result<Option<Found>, DemuxError> {
        if scan.cut {
            return Ok(None);
        }
        let found = self.find_block(scan)?;
        if found.is_none() && scan.stop.is_none_or(|stop| scan.pos < stop) {
            scan.cut |= self.ends_early(scan);
        }
        Ok(found)
    }

    fn ends_early(&self, scan: &Scan) -> bool {
        match scan.last_element {
            LastElement::Nothing => self.segment.cut,
            LastElement::CutCluster => true,
            LastElement::Other => false,
            LastElement::WholeCluster => {
                let picture = self
                    .states
                    .iter()
                    .map(|state| state.default_duration.div_ceil(self.segment.scale))
                    .max()
                    .unwrap_or(0);
                let reached = scan.latest.map_or(0, |seen| {
                    seen.time.saturating_add(seen.step.max(picture) + 1)
                });
                self.segment.cut
                    && self
                        .segment
                        .declared_duration
                        .is_none_or(|declared| reached < declared)
            }
        }
    }

    fn find_block(&mut self, scan: &mut Scan) -> Result<Option<Found>, DemuxError> {
        let segment_end = self.segment.end;
        loop {
            if scan.stop.is_some_and(|stop| scan.pos >= stop) {
                return Ok(None);
            }
            if let Some(cluster) = scan.cluster.as_mut() {
                let mut walk = Span {
                    pos: scan.pos,
                    end: cluster.end.unwrap_or(segment_end),
                };
                let found = match walk.next(&mut self.input)? {
                    Step::Element(found) => found,
                    Step::End => {
                        scan.pos = walk.end;
                        scan.cluster = None;
                        continue;
                    }
                    Step::Unreadable => {
                        scan.cluster = None;
                        match resync(&mut self.input, scan.pos + 1, segment_end)? {
                            Some(next) => scan.pos = next,
                            None => return Ok(None),
                        }
                        continue;
                    }
                };
                if cluster.end.is_none() && is_level1(found.header.id) {
                    scan.cluster = None;
                    continue;
                }
                let Some(size) = found.header.size else {
                    scan.cluster = None;
                    match resync(&mut self.input, scan.pos + 1, segment_end)? {
                        Some(next) => scan.pos = next,
                        None => return Ok(None),
                    }
                    continue;
                };
                if found.payload.saturating_add(size) > self.input.len() {
                    scan.pos = segment_end;
                    scan.cluster = None;
                    scan.cut = true;
                    return Ok(None);
                }
                scan.pos = walk.pos;
                match found.header.id {
                    id::CLUSTER_TIMESTAMP => {
                        let bytes = load(&mut self.input, found.at, found.header, 8)?;
                        cluster.timestamp = ebml::uint(&bytes).unwrap_or(0);
                    }
                    id::SIMPLE_BLOCK | id::BLOCK_GROUP => {
                        return Ok(Some(Found {
                            at: found.at,
                            payload: found.payload,
                            size: found.size,
                            group: found.header.id == id::BLOCK_GROUP,
                            cluster_timestamp: cluster.timestamp,
                        }));
                    }
                    _ => {}
                }
            } else {
                if scan.pos >= segment_end {
                    return Ok(None);
                }
                let Some(found) = header_at(&mut self.input, scan.pos)? else {
                    match resync(&mut self.input, scan.pos + 1, segment_end)? {
                        Some(next) => scan.pos = next,
                        None => return Ok(None),
                    }
                    continue;
                };
                let payload = scan.pos + found.len as u64;
                if found.id == id::CLUSTER {
                    let end = found
                        .size
                        .map(|size| payload.saturating_add(size).min(segment_end));
                    scan.last_element = if found
                        .size
                        .is_some_and(|size| payload.saturating_add(size) > self.input.len())
                    {
                        LastElement::CutCluster
                    } else {
                        LastElement::WholeCluster
                    };
                    let timestamp = self.cluster_timestamp(payload, end)?;
                    self.remember_cluster(scan.pos, timestamp);
                    scan.cluster = Some(Cluster { end, timestamp });
                    scan.pos = payload;
                    continue;
                }
                scan.last_element = LastElement::Other;
                match found.size {
                    Some(size) => scan.pos = payload.saturating_add(size),
                    None => return Ok(None),
                }
            }
        }
    }

    /// The timestamp of the cluster whose payload starts at `payload`, from its elements before
    /// the first block (0 without one, as `FFmpeg` defaults it).
    fn cluster_timestamp(&mut self, payload: u64, end: Option<u64>) -> Result<u64, DemuxError> {
        let mut span = Span {
            pos: payload,
            end: end.unwrap_or(self.segment.end),
        };
        while let Step::Element(found) = span.next(&mut self.input)? {
            match (found.header.id, found.header.size) {
                (id::CLUSTER_TIMESTAMP, Some(_)) => {
                    let bytes = load(&mut self.input, found.at, found.header, 8)?;
                    return Ok(ebml::uint(&bytes).unwrap_or(0));
                }
                (id::SIMPLE_BLOCK | id::BLOCK_GROUP, _) | (_, None) => break,
                (element, Some(_)) if is_level1(element) => break,
                _ => {}
            }
        }
        Ok(0)
    }

    fn block_head(&mut self, found: &Found) -> Result<Option<Head>, DemuxError> {
        if !found.group {
            return Ok(block::head(self.input.peek(found.payload, 16)?));
        }
        let mut span = Span {
            pos: found.payload,
            end: found.payload + found.size,
        };
        while let Step::Element(child) = span.next(&mut self.input)? {
            if child.header.id == id::BLOCK {
                return Ok(block::head(self.input.peek(child.payload, 16)?));
            }
        }
        Ok(None)
    }

    /// The next block of the track at `index` after `scan`, read whole.
    fn next_track_block(
        &mut self,
        index: usize,
        scan: &mut Scan,
    ) -> Result<Option<(Found, Block)>, DemuxError> {
        let number = self.states[index].number;
        while let Some(found) = self.next_block(scan)? {
            let Some(head) = self.see(&found, scan)? else {
                continue;
            };
            if head.track != number {
                continue;
            }
            if let Some(parsed) = self.read_block(index, &found)? {
                return Ok(Some((found, parsed)));
            }
        }
        Ok(None)
    }

    fn read_block(&mut self, index: usize, found: &Found) -> Result<Option<Block>, DemuxError> {
        if found.size > MAX_BLOCK {
            return Err(invalid(format!(
                "a Matroska block of {} bytes is larger than this layer reads",
                found.size
            )));
        }
        let length = usize::try_from(found.size).map_err(|_| invalid("a block is too large"))?;
        let data = Bytes::copy_from_slice(self.input.exact(found.payload, length)?);
        let number = self.states[index].number;
        Ok(block::parse(&data, found.group)?.filter(|block| block.track == number))
    }

    /// The packets of `block`, timed by `clock`.
    fn packets_of(
        state: &TrackState,
        clock: &mut Clock,
        found: &Found,
        block: &Block,
        first: bool,
    ) -> Vec<Pending> {
        let described = &state.described;
        let (num, _) = described.time_base;
        let scale = i64::try_from(num).unwrap_or(1);
        let relative = i64::from(block.relative);
        let mut timecode = (relative >= 0 || found.cluster_timestamp >= relative.unsigned_abs())
            .then(|| {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let cluster = (found.cluster_timestamp as f64 / state.track_scale) as u64;
                #[allow(clippy::cast_sign_loss, clippy::cast_possible_wrap)]
                let time = cluster
                    .wrapping_add(relative as u64)
                    .wrapping_sub(described.delay as u64) as i64;
                time
            });
        let laces = block.frames.len() as u64;
        let mut duration = block.duration;
        if duration == 0 && state.default_duration != 0 {
            duration = state
                .default_duration
                .saturating_mul(laces)
                .checked_div(state.segment_scale)
                .unwrap_or(0);
        }
        let rate = state
            .described
            .info
            .audio
            .as_ref()
            .map_or(0, |audio| audio.sample_rate);
        let discard = if block.discard_padding == 0 {
            (0, 0)
        } else {
            let samples = rescale(block.discard_padding, i64::from(rate), 1_000_000_000);
            let clamp = |value: i64| u32::try_from(value.max(0)).unwrap_or(u32::MAX);
            if samples > 0 {
                (0, clamp(samples))
            } else {
                (clamp(samples.saturating_neg()), 0)
            }
        };
        let mut out = Vec::with_capacity(block.frames.len());
        for (lace, frame) in block.frames.iter().enumerate() {
            let lace_u = lace as u64;
            let lace_duration = (u128::from(duration) * u128::from(lace_u + 1) / u128::from(laces))
                .saturating_sub(u128::from(duration) * u128::from(lace_u) / u128::from(laces));
            let lace_duration = i64::try_from(lace_duration).unwrap_or(i64::MAX);
            let data = state.whole_packet(frame);
            let this_timecode = timecode;
            timecode = timecode
                .and_then(|time| (lace_duration != 0).then(|| time.wrapping_add(lace_duration)));
            if data.is_empty() {
                continue;
            }
            let times = clock.times(&Raw {
                timecode: this_timecode,
                duration: lace_duration,
                keyframe: block.keyframe && lace == 0,
                data: &data,
                first: first && lace == 0,
            });
            let has_dts = times.dts.is_some();
            let pts = times.pts.or(times.dts).unwrap_or(0);
            out.push(Pending {
                packet: Packet {
                    track: state.described.info.id,
                    pts: pts.saturating_mul(scale),
                    dts: times.dts.unwrap_or(pts).saturating_mul(scale),
                    duration: times.duration.saturating_mul(scale),
                    keyframe: times.keyframe,
                    data,
                    discard,
                    hidden: false,
                    description: 0,
                },
                origin: (found.at, lace),
                has_dts,
            });
        }
        out
    }

    /// Reads the next block of the track at `index` into its queues; false at its end.
    fn advance(&mut self, index: usize) -> Result<bool, DemuxError> {
        let mut scan = self.states[index].scan;
        let next = self.next_track_block(index, &mut scan)?;
        self.states[index].scan = scan;
        let Some((found, block)) = next else {
            let state = &mut self.states[index];
            state.ended = true;
            while let Some(mut pending) = state.held.pop_front() {
                pending.packet.dts = pending.packet.pts;
                state.ready.push_back(pending);
            }
            return Ok(false);
        };
        let first = self.is_first_block(index, found.at);
        let state = &mut self.states[index];
        let mut clock = state.clock.clone();
        let produced = Self::packets_of(state, &mut clock, &found, &block, first);
        state.clock = clock;
        if state.from_start
            && let Some(pending) = produced.first()
        {
            state.first_packet = state.first_packet.or(Some(pending.origin));
            state.from_start = false;
        }
        for pending in produced {
            if pending.has_dts {
                let mut next_dts = pending.packet.dts;
                for held in state.held.iter_mut().rev() {
                    next_dts = next_dts.saturating_sub(held.packet.duration.max(1));
                    held.packet.dts = next_dts;
                }
                state.ready.extend(state.held.drain(..));
                state.ready.push_back(pending);
            } else {
                state.held.push_back(pending);
                // Reordering never holds more back; a stream without timestamps does not wait.
                if state.held.len() > MAX_HELD {
                    for mut held in state.held.drain(..) {
                        held.packet.dts = held.packet.pts;
                        state.ready.push_back(held);
                    }
                }
            }
        }
        Ok(true)
    }

    /// Rewinds the track at `index` to `pos` (a cluster or the first one) with a fresh clock.
    fn restart(&mut self, index: usize, pos: u64, skip_until: Option<(u64, usize)>) {
        let from_start = Some(pos) == self.segment.first_cluster;
        let state = &mut self.states[index];
        state.scan = Scan::new(pos, None);
        state.clock = state.clock_start.clone();
        state.ready.clear();
        state.held.clear();
        state.skip_until = skip_until;
        state.from_start = from_start;
        state.ended = false;
        state.reached = None;
    }

    /// The next packet of the track at `index`, past any seek target's predecessors.
    fn next_pending(&mut self, index: usize) -> Result<Option<Pending>, DemuxError> {
        loop {
            let state = &mut self.states[index];
            if let Some(pending) = state.ready.pop_front() {
                if let Some(target) = state.skip_until {
                    if pending.origin != target {
                        continue;
                    }
                    state.skip_until = None;
                }
                return Ok(Some(Self::with_codec_delay(state, pending)));
            }
            if state.ended || !self.advance(index)? {
                let state = &mut self.states[index];
                if state.ready.is_empty() {
                    return Ok(None);
                }
            }
        }
    }

    /// `pending` with the track's `CodecDelay` as its skip-samples when it is the track's first
    /// packet, as `FFmpeg` marks the first packet it reads of a track with an initial padding.
    fn with_codec_delay(state: &TrackState, mut pending: Pending) -> Pending {
        let priming = state
            .described
            .info
            .audio
            .as_ref()
            .map_or(0, |audio| audio.priming);
        if priming > 0 && state.first_packet == Some(pending.origin) {
            pending.packet.discard.0 = priming;
        }
        pending
    }

    /// Cluster positions a seek may start from, with their time in the track's units.
    fn seek_starts(&mut self, index: usize, target: i64) -> Result<Vec<(u64, i64)>, DemuxError> {
        let known = self.known_starts(index);
        let Some(&(from, _)) = known.get(start_at(&known, target)) else {
            return Ok(known);
        };
        self.input.set_reads_only_headers(true);
        let discovered = self.discover_clusters(index, from, target);
        self.input.set_reads_only_headers(false);
        if discovered? {
            Ok(self.known_starts(index))
        } else {
            Ok(known)
        }
    }

    fn known_starts(&self, index: usize) -> Vec<(u64, i64)> {
        let Some(first) = self.segment.first_cluster else {
            return Vec::new();
        };
        let time = |ticks: u64| self.states[index].cluster_time(ticks);
        let mut starts = vec![(first, i64::MIN)];
        starts.extend(self.cues.iter().map(|(pos, ticks)| (*pos, time(*ticks))));
        starts.extend(
            self.clusters
                .iter()
                .map(|(pos, ticks)| (*pos, time(*ticks))),
        );
        starts.sort_unstable();
        starts.dedup_by_key(|start| start.0);
        starts
    }

    fn remember_cluster(&mut self, pos: u64, timestamp: u64) {
        self.clusters.insert(pos, timestamp);
        if self.clusters.len() <= MAX_CLUSTER_POSITIONS {
            return;
        }
        let last = self.clusters.pop_last();
        self.clusters = std::mem::take(&mut self.clusters)
            .into_iter()
            .step_by(2)
            .chain(last)
            .collect();
    }

    fn discover_clusters(
        &mut self,
        index: usize,
        from: u64,
        target: i64,
    ) -> Result<bool, DemuxError> {
        let is_cluster = header_at(&mut self.input, from)?.is_some_and(|at| at.id == id::CLUSTER);
        let Some(mut pos) = is_cluster.then_some(from).or(self.segment.first_cluster) else {
            return Ok(false);
        };
        let mut new = false;
        while pos < self.segment.end {
            let Some(found) = header_at(&mut self.input, pos)? else {
                break;
            };
            let payload = pos + found.len as u64;
            let Some(size) = found.size else {
                break;
            };
            if found.id == id::CLUSTER {
                let end = payload.saturating_add(size).min(self.segment.end);
                let timestamp = self.cluster_timestamp(payload, Some(end))?;
                new |= !self.clusters.contains_key(&pos);
                self.remember_cluster(pos, timestamp);
                if self.states[index].cluster_time(timestamp) > target {
                    break;
                }
            }
            pos = payload.saturating_add(size);
        }
        Ok(new)
    }

    fn keyframe_from(
        &mut self,
        index: usize,
        pos: u64,
        target: i64,
        stop: Option<u64>,
    ) -> Result<Option<Landing>, DemuxError> {
        let mut scan = Scan::new(pos, stop);
        let mut clock = self.states[index].clock_start.clone();
        let mut best = None;
        let mut past_target = 0;
        let mut from_start = Some(pos) == self.segment.first_cluster;
        while let Some((found, block)) = self.next_track_block(index, &mut scan)? {
            let first = self.is_first_block(index, found.at);
            let produced = Self::packets_of(&self.states[index], &mut clock, &found, &block, first);
            let state = &mut self.states[index];
            if from_start && let Some(pending) = produced.first() {
                state.first_packet = state.first_packet.or(Some(pending.origin));
                from_start = false;
            }
            for pending in produced {
                let past = pending.packet.pts > target;
                past_target = if past { past_target + 1 } else { 0 };
                if past && (pending.packet.keyframe || past_target > MAX_HELD) {
                    return Ok(best);
                }
                if pending.packet.keyframe {
                    best = Some((pending.origin, pending.packet.pts));
                }
            }
        }
        Ok(best)
    }

    fn chains_as_cluster(&mut self, pos: u64) -> Result<bool, DemuxError> {
        let file_end = self.input.len().min(self.segment.end);
        let Some(head) = header_at(&mut self.input, pos)? else {
            return Ok(false);
        };
        if head.id != id::CLUSTER {
            return Ok(false);
        }
        let payload = pos + head.len as u64;
        let end = head.size.map(|size| payload.saturating_add(size));
        if let Some(end) = end.filter(|end| *end <= file_end) {
            let next = header_at(&mut self.input, end)?;
            return Ok(end == file_end || next.is_some_and(|next| is_level1(next.id)));
        }
        let mut span = Span {
            pos: payload,
            end: file_end,
        };
        for _ in 0..CHAINED_CLUSTER_ELEMENTS {
            let at = span.pos;
            match span.next(&mut self.input)? {
                Step::Element(found) => {
                    if is_level1(found.header.id) {
                        return Ok(end.is_none() && at > payload);
                    }
                    if !is_cluster_child(found.header.id) || found.header.size.is_none() {
                        return Ok(false);
                    }
                }
                Step::End => return Ok(true),
                Step::Unreadable => return Ok(file_end - at < 12),
            }
        }
        Ok(true)
    }

    fn cluster_after(&mut self, from: u64, limit: u64) -> Result<Option<u64>, DemuxError> {
        let mut pos = from;
        for _ in 0..MAX_FALSE_CLUSTERS {
            let Some(found) = resync(&mut self.input, pos, limit)?.filter(|found| *found < limit)
            else {
                return Ok(None);
            };
            if self.chains_as_cluster(found)? {
                return Ok(Some(found));
            }
            pos = found + 1;
        }
        Ok(self.segment.first_cluster)
    }

    fn ends_from(&mut self, from: u64) -> Result<Vec<TrackEnd>, DemuxError> {
        let windows = self
            .states
            .iter()
            .map(TrackState::end_window)
            .collect::<Vec<_>>();
        let known = |index: usize| {
            let end = self.ends.as_ref()?.tracks[index].clone();
            (end.packets >= windows[index]).then_some(end)
        };
        let known = (0..windows.len()).map(known).collect::<Vec<_>>();
        let mut ends = known
            .iter()
            .map(|end| end.clone().unwrap_or_default())
            .collect::<Vec<_>>();
        let mut clocks = self
            .states
            .iter()
            .map(|state| state.clock_start.clone())
            .collect::<Vec<_>>();
        let mut scan = Scan::new(from, None);
        while let Some(found) = self.next_block(&mut scan)? {
            let Some(head) = self.block_head(&found)? else {
                continue;
            };
            let Some(index) = self
                .states
                .iter()
                .position(|state| state.number == head.track && state.is_played())
                .filter(|index| known[*index].is_none())
            else {
                continue;
            };
            let Some(block) = self.read_block(index, &found)? else {
                continue;
            };
            let first = self.is_first_block(index, found.at);
            let packets = Self::packets_of(
                &self.states[index],
                &mut clocks[index],
                &found,
                &block,
                first,
            );
            for pending in packets {
                let end = &mut ends[index];
                end.packets += 1;
                let until = crate::packet_end(&self.states[index].described.info, &pending.packet);
                end.latest = crate::later(end.latest.take(), Some(pending.packet.pts..until));
            }
        }
        Ok(ends)
    }

    fn tail_end(&mut self, index: usize) -> Result<Option<Range<i64>>, DemuxError> {
        let Some(first) = self.segment.first_cluster else {
            return Ok(None);
        };
        let wanted = self.states[index].end_window();
        let mut span = FIRST_TAIL_SPAN;
        loop {
            if let Some(ends) = &self.ends
                && (ends.scanned_from <= first || ends.tracks[index].packets >= wanted)
            {
                return Ok(ends.tracks[index].latest.clone());
            }
            let scanned = self.ends.as_ref().map(|ends| ends.scanned_from);
            let last_cue = self.cues.last().map(|(pos, _)| *pos);
            let from = match (scanned, last_cue) {
                (None, Some(cue)) if self.chains_as_cluster(cue)? => Some(cue),
                _ => {
                    let limit = scanned.unwrap_or(self.segment.end);
                    let reach = self.segment.end.saturating_sub(limit).saturating_mul(2);
                    let target = self.segment.end.saturating_sub(span.max(reach));
                    span = span.saturating_mul(2);
                    if target <= first {
                        Some(first)
                    } else {
                        let cue = self.cues.partition_point(|(pos, _)| *pos < target);
                        match self.cues.get(cue).map(|(pos, _)| *pos) {
                            Some(cue) if cue < limit && self.chains_as_cluster(cue)? => Some(cue),
                            _ => self.cluster_after(target, limit)?,
                        }
                    }
                }
            };
            if let Some(from) = from {
                let tracks = self.ends_from(from)?;
                self.ends = Some(Ends {
                    scanned_from: from,
                    tracks,
                });
            }
        }
    }

    /// Whether the block at `at` holds the frame `FFmpeg` times before its decoder knows the
    /// frame length (see [`Self::probe`]).
    fn is_first_block(&self, index: usize, at: u64) -> bool {
        self.states[index].first_block == Some(at)
    }

    fn probe_headers(&mut self) -> Result<(), DemuxError> {
        for (state, track) in self.states.iter_mut().zip(&mut self.tracks) {
            if let Some(video) = &mut state.described.info.video {
                video.take_stream_facts(&[]);
                track.video = Some(video.clone());
            }
        }
        let mut missing = (0..self.states.len())
            .filter(|index| self.states[*index].needs_first_packet())
            .collect::<Vec<_>>();
        let start = self.segment.first_cluster.unwrap_or(self.segment.end);
        let mut scan = Scan::new(start, None);
        while !missing.is_empty() {
            let Some(found) = self.next_block(&mut scan)? else {
                break;
            };
            if found.at.saturating_sub(start) > PROBE_BYTES {
                break;
            }
            let Some(head) = self.block_head(&found)? else {
                continue;
            };
            let Some(at) = missing
                .iter()
                .position(|index| self.states[*index].number == head.track)
            else {
                continue;
            };
            let index = missing.swap_remove(at);
            let Ok(Some(block)) = self.read_block(index, &found) else {
                continue;
            };
            let state = &mut self.states[index];
            if let Some(frame) = block.frames.first() {
                state.take_headers(&state.whole_packet(frame));
            }
            self.tracks[index] = state.described.info.clone();
        }
        Ok(())
    }

    /// Reads blocks in file order, as `FFmpeg`'s stream probing does, until every track has had
    /// the packets probing waits for. An AAC track whose second packet comes later gets its first
    /// packet handed out before the decoder told its frame length, so without a block duration
    /// that packet has none.
    fn probe(&mut self) -> Result<(), DemuxError> {
        let aac = |state: &TrackState| matches!(state.described.timing, Timing::Aac { .. });
        if !self.states.iter().any(aac) {
            return Ok(());
        }
        let needs = self
            .states
            .iter()
            .map(TrackState::probe_packets)
            .collect::<Vec<_>>();
        let mut counts = vec![0_usize; self.states.len()];
        let mut first = vec![None; self.states.len()];
        let start = self.segment.first_cluster.unwrap_or(self.segment.end);
        let mut scan = Scan::new(start, None);
        while counts.iter().zip(&needs).any(|(count, need)| count < need) {
            let Some(found) = self.next_block(&mut scan)? else {
                break;
            };
            if found.at.saturating_sub(start) > PROBE_BYTES {
                break;
            }
            let Some(head) = self.block_head(&found)? else {
                continue;
            };
            if let Some(index) = self
                .states
                .iter()
                .position(|state| state.number == head.track)
            {
                first[index] = first[index].or(Some(found.at));
                counts[index] += head.laces;
            }
        }
        for (index, state) in self.states.iter_mut().enumerate() {
            if aac(state) && counts[index] < 2 {
                state.first_block = first[index];
            }
        }
        Ok(())
    }
}

impl ContainerReader for MatroskaReader<'_> {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn file_duration(&self) -> Option<MediaTime> {
        self.segment.duration
    }

    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        let index = self.state(track)?;
        let starts = self.seek_starts(index, pts)?;
        let begin = self.segment.first_cluster.unwrap_or(self.segment.end);
        let mut at = start_at(&starts, pts);
        // A retry stops where the attempt after it started: that one already read the rest and
        // found no keyframe at or before `pts`, so one seek reads the file at most once.
        let mut stop = None;
        while let Some(&(pos, _)) = starts.get(at) {
            if let Some((origin, found)) = self.keyframe_from(index, pos, pts, stop)? {
                self.restart(index, pos, Some(origin));
                return Ok(Some(found));
            }
            if at == 0 {
                break;
            }
            stop = Some(pos);
            at -= 1;
        }
        self.restart(index, begin, None);
        let first = self.next_pending(index)?;
        let state = &mut self.states[index];
        Ok(first.map(|pending| {
            let pts = pending.packet.pts;
            state.ready.push_front(pending);
            pts
        }))
    }

    fn keyframe_before(&self, track: TrackId, pts: i64) -> Option<i64> {
        let index = self.state(track).ok()?;
        if self.tracks[index].kind != crate::TrackKind::Video {
            return None;
        }
        self.cues
            .iter()
            .rev()
            .map(|(_, ticks)| self.states[index].cluster_time(*ticks))
            .find(|time| *time <= pts)
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        let index = self.state(track)?;
        let next = self.next_pending(index)?.map(|pending| pending.packet);
        let state = &mut self.states[index];
        match &next {
            Some(packet) => state.reached = Some(packet.pts.saturating_add(packet.duration)),
            None if state.scan.cut => {
                return Err(DemuxError::Truncated {
                    track: track.0,
                    at: state.reached,
                });
            }
            None => {}
        }
        Ok(next)
    }

    fn is_cut_short(&mut self) -> Result<bool, DemuxError> {
        if self.ends.is_none()
            && let Some(played) = self.states.iter().position(TrackState::is_played)
        {
            self.tail_end(played)?;
        }
        let near_the_end = self.ends.as_ref().map(|ends| ends.scanned_from);
        self.is_cut_off(near_the_end)
    }

    fn presented_end(&mut self, track: TrackId) -> Result<Option<i64>, DemuxError> {
        Ok(self.last_presented(track)?.map(|last| last.end))
    }

    fn last_presented(&mut self, track: TrackId) -> Result<Option<Range<i64>>, DemuxError> {
        let index = self.state(track)?;
        if !self.states[index].is_played() {
            return crate::walked_last(self, track);
        }
        self.tail_end(index)
    }
}
