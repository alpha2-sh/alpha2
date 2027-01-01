use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use alpha2_container::{
    ContainerReader, DemuxError, Packet, TrackId, TrackInfo, TrackKind, VideoTrack,
};
use bytes::Bytes;

use super::*;

/// One packet: presentation and decode time in frames, keyframe, whether it needs the packet
/// before it (a leading frame of an open GOP), and whether it is hidden (outside every edit).
#[derive(Clone, Copy, Debug)]
struct Script {
    pts: i64,
    dts: i64,
    key: bool,
    leading: bool,
    hidden: bool,
}

const fn packet(pts: i64, dts: i64, key: bool) -> Script {
    Script {
        pts,
        dts,
        key,
        leading: false,
        hidden: false,
    }
}

const fn leading(pts: i64, dts: i64) -> Script {
    Script {
        pts,
        dts,
        key: false,
        leading: true,
        hidden: false,
    }
}

const fn hidden(pts: i64, dts: i64, key: bool) -> Script {
    Script {
        hidden: true,
        ..packet(pts, dts, key)
    }
}

/// A container whose index finds keyframes by decode time when `by_dts`, as MPEG-TS indexes
/// do, else by presentation time.
struct FakeReader {
    tracks: Vec<TrackInfo>,
    packets: Vec<Script>,
    next: usize,
    by_dts: bool,
    /// Bytes of every packet.
    bytes: usize,
    nal_units: bool,
    parts: Vec<(usize, TrackInfo)>,
}

fn track() -> TrackInfo {
    TrackInfo {
        id: TrackId(1),
        kind: TrackKind::Video,
        timescale: 30,
        duration: None,
        language: None,
        title: None,
        default: true,
        enabled: true,
        video: Some(VideoTrack {
            codec: VideoCodec::Vp9,
            codec_private: Bytes::new(),
            in_band_parameter_sets: false,
            width: 16,
            height: 16,
            orientation: Orientation::default(),
            sample_aspect_ratio: None,
            color: None,
            coded_color: None,
            bit_depth: None,
            crop: alpha2_media::ContainerCrop::default(),
            frame_rate: None,
            alpha: false,
            reorder_depth: None,
            largest_packet: None,
        }),
        audio: None,
    }
}

impl FakeReader {
    fn boxed(packets: &[Script], by_dts: bool) -> Box<dyn ContainerReader> {
        Self::of(track(), packets, by_dts, 1)
    }

    fn of(
        track: TrackInfo,
        packets: &[Script],
        by_dts: bool,
        bytes: usize,
    ) -> Box<dyn ContainerReader> {
        Box::new(Self {
            tracks: vec![track],
            packets: packets.to_vec(),
            next: 0,
            by_dts,
            bytes,
            nal_units: false,
            parts: Vec::new(),
        })
    }

    fn with_nal_units(
        track: TrackInfo,
        packets: &[Script],
        by_dts: bool,
    ) -> Box<dyn ContainerReader> {
        Box::new(Self {
            tracks: vec![track],
            packets: packets.to_vec(),
            next: 0,
            by_dts,
            bytes: 7,
            nal_units: true,
            parts: Vec::new(),
        })
    }

    fn joined(packets: &[Script], parts: Vec<(usize, TrackInfo)>) -> Box<dyn ContainerReader> {
        Box::new(Self {
            tracks: vec![track()],
            packets: packets.to_vec(),
            next: 0,
            by_dts: false,
            bytes: 1,
            nal_units: false,
            parts,
        })
    }
}

fn nal_packet(script: Script, first: bool) -> Vec<u8> {
    let kind = match script {
        Script { key: true, .. } if first => 19,
        Script { key: true, .. } => 21,
        Script { leading: true, .. } => 8,
        Script { .. } => 1,
    };
    vec![0, 0, 0, 3, kind << 1, 1, 0xaa]
}

fn is_leading(data: &[u8]) -> bool {
    match data {
        [0, 0, 0, 3, header, _, _] => matches!((header >> 1) & 0x3f, 8 | 9),
        _ => data.first() == Some(&1),
    }
}

impl ContainerReader for FakeReader {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn description(&mut self, _track: TrackId, index: u32) -> Result<TrackInfo, DemuxError> {
        let part = (index as usize).checked_sub(1);
        Ok(part
            .map_or(&self.tracks[0], |part| &self.parts[part].1)
            .clone())
    }

    fn seek(&mut self, _track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        let key = |script: &Script| if self.by_dts { script.dts } else { script.pts };
        let found = self
            .packets
            .iter()
            .enumerate()
            .filter(|(_, script)| script.key && key(script) <= pts)
            .map(|(index, _)| index)
            .next_back()
            .unwrap_or(0);
        self.next = found;
        Ok(self.packets.get(found).map(|script| script.pts))
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        let Some(script) = self.packets.get(self.next).copied() else {
            return Ok(None);
        };
        let first = self.next == 0;
        let part = self
            .parts
            .iter()
            .take_while(|(from, _)| *from <= self.next)
            .count();
        self.next += 1;
        Ok(Some(Packet {
            track,
            pts: script.pts,
            dts: script.dts,
            duration: 1,
            keyframe: script.key,
            data: Bytes::from(if self.nal_units {
                nal_packet(script, first)
            } else {
                vec![u8::from(script.leading); self.bytes.max(1)]
            }),
            discard: (0, 0),
            hidden: script.hidden,
            description: u32::try_from(part).expect("small"),
        }))
    }
}

#[derive(Clone, Copy, Default)]
enum MissingReference {
    // MediaCodec drops a picture whose references it was not given.
    #[default]
    Dropped,
    // VideoToolbox fails it with kVTVideoDecoderReferenceMissingErr.
    Fails,
}

/// What a fake session does.
#[derive(Clone, Default)]
struct Behavior {
    /// Pictures out in presentation order, as `MediaCodec` gives them, else decode order.
    presentation_order: bool,
    /// Hardware sessions refuse to open.
    no_hardware: bool,
    /// The session fails with this error after this many packets.
    fail_after: Option<(usize, BackendError)>,
    kinds_without_a_picture: Vec<BackendKind>,
    /// Packets with this presentation time are damaged.
    corrupt_pts: Option<i64>,
    /// `fail_after` of each session in the order they open, in place of the first session alone
    /// failing.
    sessions: Vec<Option<(usize, BackendError)>>,
    /// A session fails once, then takes packets again.
    fail_once: bool,
    most_sessions: Option<usize>,
    hardware_width: Option<u32>,
    /// The picture with this presentation time fails to decode, as hardware sessions report it.
    picture_fails: Option<i64>,
    missing_reference: MissingReference,
    submitted_pts: Arc<Mutex<Vec<i64>>>,
    cancel_after: Option<(usize, CancelToken)>,
}

struct FakeSession {
    kind: BackendKind,
    size: (u32, u32),
    _open: Arc<()>,
    behavior: Behavior,
    out: VecDeque<i64>,
    held: Vec<i64>,
    since_flush: usize,
    /// Whether the GOP being decoded has the GOP before it decoded too, which its leading
    /// pictures reference.
    has_previous_gop: bool,
    submitted: usize,
    finished: bool,
}

impl VideoDecodeBackend for FakeSession {
    fn kind(&self) -> BackendKind {
        self.kind
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        if let Some((after, error)) = &self.behavior.fail_after
            && self.submitted >= *after
        {
            let error = error.clone();
            if self.behavior.fail_once {
                self.behavior.fail_after = None;
            }
            return Err(error);
        }
        if self.out.len() > 4 {
            return Ok(Submit::Busy);
        }
        self.submitted += 1;
        if let Some((after, cancel)) = &self.behavior.cancel_after
            && self.submitted >= *after
        {
            cancel.cancel();
        }
        self.behavior
            .submitted_pts
            .lock()
            .expect("lock")
            .push(packet.pts);
        if self.behavior.corrupt_pts == Some(packet.pts) {
            return Err(BackendError::Corrupt(format!("packet {}", packet.pts)));
        }
        let leading = is_leading(&packet.data);
        if packet.keyframe {
            self.has_previous_gop = self.since_flush > 0;
        }
        if leading && !self.has_previous_gop {
            if matches!(self.behavior.missing_reference, MissingReference::Fails) {
                return Err(BackendError::Corrupt(format!(
                    "packet {}: a reference is missing",
                    packet.pts
                )));
            }
            return Ok(Submit::Accepted);
        }
        self.since_flush += 1;
        if self.behavior.kinds_without_a_picture.contains(&self.kind) {
            return Ok(Submit::Accepted);
        }
        if self.behavior.presentation_order {
            self.held.push(packet.pts);
            self.held.sort_unstable();
            if self.held.len() > 2 {
                let first = self.held.remove(0);
                self.out.push_back(first);
            }
        } else {
            self.out.push_back(packet.pts);
        }
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        if let Some(pts) = self.out.pop_front() {
            crate::recovery::take_frame_delay();
            if self.kind == BackendKind::Hardware && self.behavior.picture_fails == Some(pts) {
                return Err(BackendError::HardwarePicture(format!("picture {pts}")));
            }
            return Ok(Poll::Frame(self.picture(pts)));
        }
        if self.finished {
            if self.held.is_empty() {
                return Ok(Poll::Drained);
            }
            let first = self.held.remove(0);
            return Ok(Poll::Frame(self.picture(first)));
        }
        Ok(Poll::Pending)
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.finished = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.out.clear();
        self.held.clear();
        self.since_flush = 0;
        self.has_previous_gop = false;
        self.finished = false;
        Ok(())
    }
}

impl FakeSession {
    fn picture(&self, pts: i64) -> BackendFrame {
        BackendFrame {
            coded: self.size,
            ..picture(pts)
        }
    }
}

fn picture(pts: i64) -> BackendFrame {
    BackendFrame {
        pts,
        image: BackendImage::Cpu {
            format: YuvFormat::I420,
            planes: Vec::new(),
        },
        coded: (16, 16),
        visible: None,
        sample_aspect_ratio: None,
        color: None,
        chroma_location: None,
    }
}

#[derive(Default)]
struct FakeBackends {
    behavior: Behavior,
    opened: Mutex<Vec<BackendKind>>,
    opened_in_memory: Mutex<Vec<BackendKind>>,
    sessions: Arc<()>,
}

impl VideoBackends for FakeBackends {
    fn open_memory(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        let session = self.open(track, kind)?;
        self.opened_in_memory.lock().expect("lock").push(kind);
        Ok(session)
    }

    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        let size = track
            .video
            .as_ref()
            .map_or((16, 16), |video| (video.width, video.height));
        if self
            .behavior
            .most_sessions
            .is_some_and(|most| Arc::strong_count(&self.sessions) > most)
        {
            return Err(BackendError::Failed("no decoder is free".into()));
        }
        if kind == BackendKind::Hardware
            && (self.behavior.no_hardware
                || self
                    .behavior
                    .hardware_width
                    .is_some_and(|width| width != size.0))
        {
            return Err(BackendError::Unsupported("no hardware decoder".into()));
        }
        let mut opened = self.opened.lock().expect("lock");
        let mut behavior = self.behavior.clone();
        if behavior.sessions.is_empty() {
            // Only the first session fails; its replacement works.
            if !opened.is_empty() {
                behavior.fail_after = None;
            }
        } else {
            behavior.fail_after = behavior.sessions.get(opened.len()).cloned().flatten();
        }
        opened.push(kind);
        Ok(Box::new(FakeSession {
            kind,
            size,
            _open: Arc::clone(&self.sessions),
            behavior,
            out: VecDeque::new(),
            held: Vec::new(),
            since_flush: 0,
            has_previous_gop: false,
            submitted: 0,
            finished: false,
        }))
    }
}

/// I P B B P B B in decode order, presenting 0..=6.
const B_FRAMES: [Script; 7] = [
    packet(0, -1, true),
    packet(3, 0, false),
    packet(1, 1, false),
    packet(2, 2, false),
    packet(6, 3, false),
    packet(4, 4, false),
    packet(5, 5, false),
];

fn open(packets: &[Script], by_dts: bool, behavior: Behavior) -> (VideoStream, Arc<FakeBackends>) {
    open_reader(FakeReader::boxed(packets, by_dts), behavior)
}

fn open_reader(
    reader: Box<dyn ContainerReader>,
    behavior: Behavior,
) -> (VideoStream, Arc<FakeBackends>) {
    let backends = Arc::new(FakeBackends {
        behavior,
        ..FakeBackends::default()
    });
    let stream =
        VideoStream::open(reader, 0, backends.clone(), StreamOptions::default()).expect("open");
    (stream, backends)
}

/// The fake track reordered at most `depth` pictures deep.
fn track_with_depth(depth: usize) -> TrackInfo {
    let mut track = track();
    if let Some(video) = track.video.as_mut() {
        video.reorder_depth = Some(depth);
    }
    track
}

fn frames(stream: &mut VideoStream) -> Vec<i64> {
    let cancel = CancelToken::default();
    let mut shown = Vec::new();
    while let Some(frame) = stream.next(&cancel).expect("next") {
        shown.push(stream.track_units(frame.facts.pts));
    }
    shown
}

fn ticks(frames: i64) -> MediaTime {
    MediaTime::from_ticks(frames * TICKS_PER_SECOND / 30)
}

#[test]
fn decode_order_output_is_put_back_in_presentation_order() {
    for presentation_order in [false, true] {
        let (mut stream, _) = open(
            &B_FRAMES,
            false,
            Behavior {
                presentation_order,
                ..Behavior::default()
            },
        );
        assert_eq!(frames(&mut stream), [0, 1, 2, 3, 4, 5, 6]);
    }
}

#[test]
fn a_hidden_picture_sharing_the_time_of_a_shown_one_is_not_handed_out() {
    let shown_then_hidden = [
        packet(0, 0, true),
        packet(1, 1, false),
        packet(2, 2, false),
        packet(3, 3, false),
        packet(4, 4, false),
        hidden(4, 5, true),
        packet(5, 6, false),
        packet(6, 7, false),
    ];
    let hidden_then_shown = [
        hidden(-1, -1, true),
        hidden(4, 0, true),
        packet(4, 1, false),
        packet(5, 2, false),
        packet(6, 3, false),
    ];
    for presentation_order in [false, true] {
        for (packets, expected) in [
            (&shown_then_hidden[..], &[0, 1, 2, 3, 4, 5, 6][..]),
            (&hidden_then_shown[..], &[4, 5, 6][..]),
        ] {
            let (mut stream, backends) = open(
                packets,
                false,
                Behavior {
                    presentation_order,
                    ..Behavior::default()
                },
            );
            assert_eq!(frames(&mut stream), expected, "{presentation_order}");
            assert_eq!(
                backends.behavior.submitted_pts.lock().expect("lock").len(),
                packets.len(),
                "hidden packets are decoded"
            );
        }
    }
}

#[test]
fn an_mp4_edit_list_hands_out_only_the_frames_inside_its_edits() {
    let shown = (0..30).map(|frame| frame * 512).collect::<Vec<_>>();
    for presentation_order in [false, true] {
        let open = || {
            let reader = alpha2_container::Mp4Reader::open(&alpha2_test_support::corpus(
                "h264-two-edits.mp4",
            ))
            .expect("open");
            open_reader(
                Box::new(reader),
                Behavior {
                    presentation_order,
                    ..Behavior::default()
                },
            )
            .0
        };
        assert_eq!(frames(&mut open()), shown, "{presentation_order}");
        let cancel = CancelToken::default();
        for at in [13, 14, 15, 20] {
            let mut stream = open();
            let frame = stream
                .seek(MediaTime::from_ticks(shown[at] * 120_000 / 15_360), &cancel)
                .expect("seek");
            assert_eq!(stream.track_units(frame.facts.pts), shown[at], "{at}");
            assert_eq!(frames(&mut stream), shown[at + 1..], "{at}");
        }
    }
}

#[test]
fn the_presentation_slack_reads_the_times_of_shown_packets_only() {
    let mut reader = FakeReader::boxed(&[hidden(-1, -1, true), packet(0, 0, false)], false);
    let timestamps = first_timestamps(reader.as_mut(), &track()).expect("timestamps");
    assert_eq!(timestamps, [0]);
}

#[test]
fn a_seek_answers_with_the_frame_shown_at_its_time_and_keeps_the_next() {
    let (mut stream, _) = open(&B_FRAMES, false, Behavior::default());
    let cancel = CancelToken::default();
    let slack = stream.presentation_slack();
    let answer = |stream: &mut VideoStream, time: MediaTime| {
        let frame = stream.seek(time, &cancel).expect("seek");
        stream.track_units(frame.facts.pts)
    };
    assert_eq!(answer(&mut stream, ticks(4)), 4);
    assert_eq!(
        stream
            .peek_pts(&cancel)
            .expect("peek")
            .map(|pts| stream.track_units(pts)),
        Some(5)
    );
    assert_eq!(
        answer(&mut stream, MediaTime::from_ticks(ticks(4).ticks() + 1_000)),
        4
    );
    assert_eq!(
        answer(
            &mut stream,
            MediaTime::from_ticks(ticks(5).ticks() - slack.ticks())
        ),
        5
    );
    assert_eq!(
        answer(
            &mut stream,
            MediaTime::from_ticks(ticks(5).ticks() - slack.ticks() - 1)
        ),
        4
    );
    // Before the first frame, the first; after the last, the last.
    assert_eq!(answer(&mut stream, MediaTime::from_ticks(-10_000)), 0);
    assert_eq!(answer(&mut stream, ticks(100)), 6);
    assert_eq!(frames(&mut stream), Vec::<i64>::new());
    assert_eq!(answer(&mut stream, ticks(2)), 2);
    assert_eq!(frames(&mut stream), [3, 4, 5, 6]);
}

#[test]
fn rounded_times_are_shown_on_their_frame_grid() {
    let milliseconds = |frame: i64| (frame * 1_000 + 15) / 30;
    let packets = (0..60)
        .map(|frame| packet(milliseconds(frame), milliseconds(frame), frame % 32 == 0))
        .collect::<Vec<_>>();
    let mut track = track();
    track.timescale = 1_000;
    let open = || {
        let reader = FakeReader::of(track.clone(), &packets, false, 1);
        open_reader(reader, Behavior::default()).0
    };
    let cancel = CancelToken::default();
    let mut stream = open();
    for frame in 0..60 {
        let next = stream.next(&cancel).expect("next").expect("a frame");
        assert_eq!(next.facts.pts, ticks(frame));
    }
    for late in [-40, 0, 60, 120, 3_997] {
        for frame in (1..59).rev() {
            let time = MediaTime::from_ticks(ticks(frame).ticks() + late);
            let shown = if late < 0 { frame - 1 } else { frame };
            let sought = stream.seek(time, &cancel).expect("seek");
            assert_eq!(sought.facts.pts, ticks(shown), "{frame} and {late}");
            let next = stream.next(&cancel).expect("next").expect("a frame");
            assert_eq!(next.facts.pts, ticks(shown + 1), "after {frame} and {late}");
        }
    }
    let stored_late = alpha2_test_support::corpus("frame-rounding-30-gop32.mkv");
    let reader = alpha2_container::MatroskaReader::open(&stored_late).expect("open");
    let (stream, _) = open_reader(Box::new(reader), Behavior::default());
    let keyframe = |time| stream.keyframe_before(MediaTime::from_ticks(time));
    assert_eq!(keyframe(127_999), Some(MediaTime::ZERO));
    assert_eq!(keyframe(128_000), Some(ticks(32)));
}

#[test]
fn a_seek_steps_back_when_its_keyframe_leads_frames_that_come_later() {
    // Two GOPs; the second keyframe (presented at 12) leads two frames presented before it
    // that need the first GOP. An index by decode time finds it for a time at 11.
    let mut packets = (0..10)
        .map(|index| packet(index, index, index == 0))
        .collect::<Vec<_>>();
    packets.extend([
        packet(12, 10, true),
        leading(10, 11),
        leading(11, 12),
        packet(13, 13, false),
    ]);
    let (mut stream, _) = open(&packets, true, Behavior::default());
    let cancel = CancelToken::default();
    let frame = stream.seek(ticks(11), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 11);
    assert_eq!(frames(&mut stream), [12, 13]);
    // Decoding from the second keyframe alone drops the leading pictures.
    let frame = stream.seek(ticks(12), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 12);
}

fn track_of(codec: VideoCodec) -> TrackInfo {
    let mut track = track();
    if let Some(video) = track.video.as_mut() {
        video.codec = codec;
        let mut record = vec![1; 23];
        record[21] = 0xff;
        record[22] = 0;
        video.codec_private = Bytes::from(record);
    }
    track
}

fn open_gops() -> Vec<Script> {
    let mut packets = (0..10)
        .map(|index| packet(index, index, index == 0))
        .collect::<Vec<_>>();
    packets.extend([packet(12, 10, true), leading(10, 11), leading(11, 12)]);
    packets.extend((13..22).map(|index| packet(index, index, false)));
    packets.extend([packet(24, 22, true), leading(22, 23), leading(23, 24)]);
    packets.extend((25..28).map(|index| packet(index, index, false)));
    packets
}

fn open_hevc(by_dts: bool) -> (VideoStream, Arc<Mutex<Vec<i64>>>) {
    let submitted = Arc::new(Mutex::new(Vec::new()));
    let (stream, _) = open_reader(
        FakeReader::with_nal_units(track_of(VideoCodec::Hevc), &open_gops(), by_dts),
        Behavior {
            missing_reference: MissingReference::Fails,
            submitted_pts: Arc::clone(&submitted),
            ..Behavior::default()
        },
    );
    (stream, submitted)
}

fn taken(submitted: &Mutex<Vec<i64>>) -> Vec<i64> {
    std::mem::take(&mut *submitted.lock().expect("lock"))
}

#[test]
fn a_decode_that_starts_at_a_clean_random_access_picture_leaves_its_skipped_leading_pictures_out() {
    let (mut stream, submitted) = open_hevc(false);
    taken(&submitted);
    let cancel = CancelToken::default();
    let frame = stream.seek(ticks(12), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 12);
    assert_eq!(frames(&mut stream), (13..28).collect::<Vec<_>>());
    let submitted = taken(&submitted);
    assert!(
        !submitted.contains(&10) && !submitted.contains(&11),
        "{submitted:?}"
    );
    assert!(submitted.contains(&22) && submitted.contains(&23));
}

#[test]
fn leading_pictures_are_decoded_when_the_keyframe_before_was_decoded_too() {
    let (mut stream, submitted) = open_hevc(false);
    assert_eq!(frames(&mut stream), (0..28).collect::<Vec<_>>());
    let mut submitted = taken(&submitted);
    submitted.sort_unstable();
    assert_eq!(submitted, (0..28).collect::<Vec<_>>());
}

#[test]
fn a_seek_into_the_leading_pictures_steps_back_and_returns_the_exact_frame() {
    let (mut stream, _) = open_hevc(true);
    let cancel = CancelToken::default();
    let frame = stream.seek(ticks(11), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 11);
    assert_eq!(
        stream
            .peek_pts(&cancel)
            .expect("peek")
            .map(|pts| stream.track_units(pts)),
        Some(12)
    );
    let frame = stream.seek(ticks(23), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 23);
    assert_eq!(frames(&mut stream), [24, 25, 26, 27]);
}

#[test]
fn a_flush_starts_the_count_again() {
    let (mut stream, submitted) = open_hevc(false);
    let cancel = CancelToken::default();
    let frame = stream.seek(ticks(0), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 0);
    while let Some(frame) = stream.next(&cancel).expect("next") {
        if stream.track_units(frame.facts.pts) >= 13 {
            break;
        }
    }
    assert!(taken(&submitted).contains(&11));
    let frame = stream.seek(ticks(24), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 24);
    let submitted = taken(&submitted);
    assert!(
        !submitted.contains(&22) && !submitted.contains(&23),
        "{submitted:?}"
    );
}

#[test]
fn other_codecs_are_not_classed() {
    for codec in [VideoCodec::H264, VideoCodec::Vp9, VideoCodec::Av1] {
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let (mut stream, _) = open_reader(
            FakeReader::with_nal_units(track_of(codec), &open_gops(), false),
            Behavior {
                submitted_pts: Arc::clone(&submitted),
                ..Behavior::default()
            },
        );
        let cancel = CancelToken::default();
        stream.seek(ticks(12), &cancel).expect("seek");
        frames(&mut stream);
        let submitted = taken(&submitted);
        assert!(
            [10, 11, 22, 23].iter().all(|pts| submitted.contains(pts)),
            "{codec:?}: {submitted:?}"
        );
    }
}

#[test]
fn a_hardware_session_that_cannot_open_is_replaced_by_software() {
    let (mut stream, backends) = open(
        &B_FRAMES,
        false,
        Behavior {
            no_hardware: true,
            ..Behavior::default()
        },
    );
    assert!(!stream.on_hardware());
    assert_eq!(frames(&mut stream), [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [BackendKind::Software]
    );
}

#[test]
fn a_hardware_session_failing_mid_stream_is_replaced_once_without_gaps_or_repeats() {
    let (mut stream, backends) = open(
        &B_FRAMES,
        false,
        Behavior {
            fail_after: Some((4, BackendError::Failed("decoder fault".into()))),
            ..Behavior::default()
        },
    );
    assert_eq!(frames(&mut stream), [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [BackendKind::Hardware, BackendKind::Software]
    );
}

#[test]
fn a_lost_session_is_reopened_of_the_same_kind_where_the_stream_was() {
    let (mut stream, backends) = open(
        &B_FRAMES,
        false,
        Behavior {
            fail_after: Some((5, BackendError::SessionLost("backgrounded".into()))),
            presentation_order: true,
            ..Behavior::default()
        },
    );
    assert_eq!(frames(&mut stream), [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [BackendKind::Hardware, BackendKind::Hardware]
    );
}

#[test]
fn a_damaged_packet_fails_a_strict_decode_and_is_skipped_by_a_tolerant_one() {
    let packets = (0..8)
        .map(|index| packet(index, index, index == 0))
        .collect::<Vec<_>>();
    let behavior = Behavior {
        corrupt_pts: Some(3),
        ..Behavior::default()
    };
    let (mut strict, _) = open(&packets, false, behavior.clone());
    let cancel = CancelToken::default();
    let mut result = Ok(Some(()));
    while let Ok(Some(())) = result {
        result = strict.next(&cancel).map(|frame| frame.map(|_| ()));
    }
    assert!(matches!(result, Err(DecodeError::Damaged(_))), "{result:?}");

    let backends = Arc::new(FakeBackends {
        behavior,
        ..FakeBackends::default()
    });
    let mut tolerant = VideoStream::open(
        FakeReader::boxed(&packets, false),
        0,
        backends,
        StreamOptions {
            policy: DecodePolicy::Tolerant,
            ..StreamOptions::default()
        },
    )
    .expect("open");
    assert_eq!(frames(&mut tolerant), [0, 1, 2, 4, 5, 6, 7]);
    assert_eq!(tolerant.recovery().diagnostics.corrupt_packets.len(), 1);
}

#[test]
fn the_reorder_buffer_releases_a_run_once_a_later_picture_arrives() {
    let mut buffer = ReorderBuffer::default();
    for pts in [0, 3, 1, 2] {
        buffer.arrive(picture(pts));
    }
    assert_eq!(buffer.take().map(|frame| frame.pts), Some(0));
    assert_eq!(buffer.take().map(|frame| frame.pts), None);
    buffer.arrive(picture(6));
    let released = std::iter::from_fn(|| buffer.take().map(|frame| frame.pts)).collect::<Vec<_>>();
    assert_eq!(released, [1, 2, 3]);
    buffer.drain();
    assert_eq!(buffer.take().map(|frame| frame.pts), Some(6));
    assert!(buffer.is_empty());
}

#[test]
fn track_units_round_to_ticks_as_ffmpeg_does() {
    assert_eq!(to_media_time(1_001, 30_000), MediaTime::from_ticks(4_004));
    assert_eq!(to_media_time(1, 90_000), MediaTime::from_ticks(1));
    assert_eq!(to_media_time(-1_024, 44_100), MediaTime::from_ticks(-2_786));
}

#[test]
fn a_seek_steps_back_keyframe_by_keyframe_however_far_the_frames_lead() {
    // The second keyframe (decoded at 200, presented at 330) leads 130 frames presented before it
    // that need the first GOP, more than four seconds of them.
    let mut packets = (0..200)
        .map(|index| packet(index, index, index == 0))
        .collect::<Vec<_>>();
    packets.push(packet(330, 200, true));
    packets.extend((200..330).map(|pts| leading(pts, pts + 1)));
    let (mut stream, _) = open(&packets, true, Behavior::default());
    let cancel = CancelToken::default();
    let frame = stream.seek(ticks(329), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 329);
    assert_eq!(frames(&mut stream), [330]);
}

#[test]
fn a_declared_reorder_depth_orders_pictures_a_run_cannot() {
    // I P P B B B B in decode order: two anchors ahead of their B-pictures, two deep.
    let script = [
        packet(0, -2, true),
        packet(3, -1, false),
        packet(6, 0, false),
        packet(1, 1, false),
        packet(2, 2, false),
        packet(4, 3, false),
        packet(5, 4, false),
    ];
    let (mut stream, _) = open_reader(
        FakeReader::of(track_with_depth(2), &script, false, 1),
        Behavior::default(),
    );
    assert_eq!(frames(&mut stream), [0, 1, 2, 3, 4, 5, 6]);
    let mut buffer = ReorderBuffer::new(Some(2));
    for pts in [0, 3, 6, 1] {
        buffer.arrive(picture(pts));
    }
    let released = std::iter::from_fn(|| buffer.take().map(|frame| frame.pts)).collect::<Vec<_>>();
    assert_eq!(released, [0, 1]);
}

#[test]
fn a_session_in_presentation_order_is_not_held_back() {
    struct InOrder(Box<dyn VideoDecodeBackend>);
    impl VideoDecodeBackend for InOrder {
        fn kind(&self) -> BackendKind {
            self.0.kind()
        }
        fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
            self.0.submit(packet)
        }
        fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
            self.0.receive(wait)
        }
        fn presentation_order(&self) -> bool {
            true
        }
        fn finish_input(&mut self) -> Result<(), BackendError> {
            self.0.finish_input()
        }
        fn flush(&mut self) -> Result<(), BackendError> {
            self.0.flush()
        }
    }
    let session = FakeBackends::default()
        .open(&track(), BackendKind::Hardware)
        .expect("session");
    let session = InOrder(session);
    assert_eq!(reorder_depth(&session, &track_with_depth(4)), Some(0));
    assert_eq!(
        reorder_depth(session.0.as_ref(), &track_with_depth(4)),
        Some(4)
    );
}

#[test]
fn the_presentation_slack_reads_no_more_than_16_mib_of_first_packets() {
    // Eight exact 2 MiB frames, then frames of the same period rounded to 16 units.
    let bytes = 2 << 20;
    let exact = usize::try_from(alpha2_time::ROUNDING_SCAN_BYTES).expect("bytes") / bytes;
    assert_eq!(exact, 8);
    let mut timestamps = (0..8).map(|index| index * 640).collect::<Vec<i64>>();
    let mut last = timestamps[exact - 1];
    for step in [624, 656, 624, 656] {
        last += step;
        timestamps.push(last);
    }
    let script = timestamps
        .iter()
        .enumerate()
        .map(|(index, &pts)| packet(pts, pts, index == 0))
        .collect::<Vec<_>>();
    let mut track = track();
    track.timescale = 16_000;
    let (stream, _) = open_reader(
        FakeReader::of(track.clone(), &script, false, bytes),
        Behavior::default(),
    );
    let slack = |times: &[i64]| PictureClock::of(times, 1, 16_000).slack();
    let (scanned, unbounded) = (slack(&timestamps[..exact]), slack(&timestamps));
    assert_ne!(scanned, unbounded, "the frames past 16 MiB show a rounding");
    assert_eq!(stream.presentation_slack(), scanned);
    // Small frames: the scan sees the millisecond rounding.
    let (stream, _) = open_reader(
        FakeReader::of(track, &script, false, 1),
        Behavior::default(),
    );
    assert_eq!(stream.presentation_slack(), unbounded);
}

#[test]
fn the_sps_window_applies_only_to_a_buffer_of_the_sps_coded_size() {
    let (mut stream, _) = open(&B_FRAMES, false, Behavior::default());
    stream.coding.crop = Some(CropWindow {
        coded_width: 1920,
        coded_height: 1088,
        left: 0,
        right: 0,
        top: 0,
        bottom: 8,
    });
    let shown = |stream: &VideoStream, coded: (u32, u32), visible: Option<Rect>| {
        let mut frame = picture(0);
        frame.coded = coded;
        frame.visible = visible;
        stream.facts(frame).facts.visible_rect
    };
    let rect = |width, height| Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    assert_eq!(shown(&stream, (1920, 1088), None), rect(1920, 1080));
    assert_eq!(
        shown(&stream, (1920, 1088), Some(rect(1920, 1088))),
        rect(1920, 1080)
    );
    // Cropped by the session already.
    assert_eq!(shown(&stream, (1920, 1080), None), rect(1920, 1080));
    // Another size (an SPS sent in band): the session's rect, else the whole buffer.
    assert_eq!(
        shown(&stream, (1280, 736), Some(rect(1280, 720))),
        rect(1280, 720)
    );
    assert_eq!(shown(&stream, (1280, 736), None), rect(1280, 736));
}

#[test]
fn a_hardware_picture_failure_keeps_the_decoder_text() {
    let mut recovery = Recovery::new((1, 30));
    recovery.policy = DecodePolicy::Tolerant;
    recovery
        .corrupt_with_detail("video receive", None, Some("surface lost".into()))
        .expect("tolerated");
    assert_eq!(
        recovery.diagnostics.corrupt_packets[0].detail.as_deref(),
        Some("surface lost")
    );
}

/// Intra frames presented at `0..count`.
fn intra(count: i64) -> Vec<Script> {
    (0..count).map(|index| packet(index, index, true)).collect()
}

#[test]
fn a_session_lost_again_and_again_is_replaced_while_the_stream_moves_on() {
    let lost = Some((5, BackendError::SessionLost("backgrounded".into())));
    let (mut stream, backends) = open(
        &intra(60),
        false,
        Behavior {
            sessions: vec![lost; 40],
            ..Behavior::default()
        },
    );
    assert_eq!(frames(&mut stream), (0..60).collect::<Vec<_>>());
    assert!(backends.opened.lock().expect("lock").len() > 4);
}

#[test]
fn losses_without_progress_still_fail_the_stream() {
    // After the first, each session takes one packet: the one at the resume point, which it drops.
    let lost = |after| Some((after, BackendError::SessionLost("backgrounded".into())));
    let (mut stream, _) = open_reader(
        FakeReader::of(track_with_depth(0), &intra(10), false, 1),
        Behavior {
            sessions: [vec![lost(2)], vec![lost(1); 10]].concat(),
            ..Behavior::default()
        },
    );
    let cancel = CancelToken::default();
    stream.next(&cancel).expect("frame 0");
    stream.next(&cancel).expect("frame 1");
    let mut result = Ok(Some(()));
    for _ in 0..20 {
        result = stream.next(&cancel).map(|frame| frame.map(|_| ()));
        if result.is_err() {
            break;
        }
    }
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn a_long_catch_up_after_a_lost_session_gets_a_budget_per_frame() {
    // One keyframe, then 200 frames: the replacement decodes all of them again to resume.
    let mut packets = intra(1);
    packets.extend((1..201).map(|index| packet(index, index, false)));
    let lost = Some((200, BackendError::SessionLost("backgrounded".into())));
    let (mut stream, _) = open(
        &packets,
        false,
        Behavior {
            sessions: vec![lost, None],
            ..Behavior::default()
        },
    );
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
    crate::recovery::FRAME_DELAY.with(|delay| delay.set(Duration::from_millis(100)));
    let shown = frames(&mut stream);
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(None));
    crate::recovery::FRAME_DELAY.with(|delay| delay.set(Duration::ZERO));
    assert_eq!(shown, (0..201).collect::<Vec<_>>());
}

#[test]
fn a_seek_after_a_failed_resume_answers_the_frame_at_its_time() {
    let mut stream = VideoStream::open(
        FakeReader::boxed(&intra(20), false),
        0,
        Arc::new(FakeBackends {
            behavior: Behavior {
                sessions: vec![
                    Some((11, BackendError::SessionLost("backgrounded".into()))),
                    Some((1, BackendError::Failed("decoder fault".into()))),
                ],
                fail_once: true,
                ..Behavior::default()
            },
            ..FakeBackends::default()
        }),
        StreamOptions {
            preference: DecodePreference::Software,
            ..StreamOptions::default()
        },
    )
    .expect("open");
    let cancel = CancelToken::default();
    let mut result = Ok(Some(()));
    while let Ok(Some(())) = result {
        result = stream.next(&cancel).map(|frame| frame.map(|_| ()));
    }
    assert!(matches!(result, Err(DecodeError::Adapter(_))), "{result:?}");
    let frame = stream.seek(ticks(0), &cancel).expect("seek");
    assert_eq!(stream.track_units(frame.facts.pts), 0);
}

#[test]
fn a_hardware_picture_failure_is_concealed_under_the_tolerant_policy_and_replaced_under_strict() {
    let behavior = Behavior {
        picture_fails: Some(3),
        ..Behavior::default()
    };
    let backends = Arc::new(FakeBackends {
        behavior: behavior.clone(),
        ..FakeBackends::default()
    });
    let mut tolerant = VideoStream::open(
        FakeReader::boxed(&intra(8), false),
        0,
        backends.clone(),
        StreamOptions {
            policy: DecodePolicy::Tolerant,
            ..StreamOptions::default()
        },
    )
    .expect("open");
    assert_eq!(frames(&mut tolerant), [0, 1, 2, 4, 5, 6, 7]);
    assert_eq!(tolerant.recovery().diagnostics.corrupt_packets.len(), 1);
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [BackendKind::Hardware]
    );
    let (mut strict, backends) = open(&intra(8), false, behavior);
    assert_eq!(frames(&mut strict), (0..8).collect::<Vec<_>>());
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [BackendKind::Hardware, BackendKind::Software]
    );
}

fn one_gop(count: i64) -> Vec<Script> {
    (0..count)
        .map(|index| packet(index, index, index == 0))
        .collect()
}

#[test]
fn a_cancelled_seek_leaves_the_frame_it_reached() {
    let gop = one_gop(40);
    for after in [1, 2, 6, 15] {
        let cancel = CancelToken::default();
        let (mut stream, _) = open(
            &gop,
            false,
            Behavior {
                cancel_after: Some((after, cancel.clone())),
                ..Behavior::default()
            },
        );
        let error = stream.seek(ticks(30), &cancel).expect_err("cancelled");
        assert!(matches!(error, DecodeError::Cancelled), "{error:?}");
        let reached = stream
            .take_passed()
            .map(|frame| stream.track_units(frame.facts.pts));
        let decoded = i64::try_from(after).expect("small");
        match reached {
            Some(reached) => assert!(reached < decoded, "{reached} of {after} packets"),
            None => assert!(after <= 2, "no frame after {after} packets"),
        }
        assert!(stream.take_passed().is_none(), "handed out once");
        let after_reached = reached.map_or(0, |reached| reached + 1);
        assert_eq!(
            frames(&mut stream),
            (after_reached..40).collect::<Vec<_>>(),
            "the stream goes on after the frame it reached"
        );
    }
}

#[test]
fn a_frame_reached_is_dropped_when_the_stream_is_read_or_flushed() {
    let gop = one_gop(40);
    let reads: [fn(&mut VideoStream); 3] = [
        |stream| {
            stream.peek_pts(&CancelToken::default()).expect("peek");
        },
        |stream| {
            stream.next(&CancelToken::default()).expect("next");
        },
        |stream| Decoder::flush(stream).expect("flush"),
    ];
    for read in reads {
        let cancel = CancelToken::default();
        let (mut stream, _) = open(
            &gop,
            false,
            Behavior {
                cancel_after: Some((10, cancel.clone())),
                ..Behavior::default()
            },
        );
        stream.seek(ticks(30), &cancel).expect_err("cancelled");
        read(&mut stream);
        assert!(stream.take_passed().is_none());
    }
}

fn coded_as(width: u32, codec_private: &'static [u8]) -> TrackInfo {
    let mut track = track();
    if let Some(video) = track.video.as_mut() {
        video.width = width;
        video.codec_private = Bytes::from_static(codec_private);
    }
    track
}

fn two_parts(second: TrackInfo) -> Box<dyn ContainerReader> {
    let packets = (0..8)
        .map(|at| packet(at, at, at % 2 == 0))
        .collect::<Vec<_>>();
    FakeReader::joined(&packets, vec![(4, second)])
}

fn sizes(stream: &mut VideoStream) -> Vec<(i64, u32)> {
    let cancel = CancelToken::default();
    let mut shown = Vec::new();
    while let Some(frame) = stream.next(&cancel).expect("next") {
        let pts = stream.track_units(frame.facts.pts);
        shown.push((pts, frame.facts.visible_rect.width));
    }
    shown
}

fn seek_to(stream: &mut VideoStream, pts: i64) -> (i64, u32) {
    let frame = stream
        .seek(to_media_time(pts, 30), &CancelToken::default())
        .expect("seek");
    (
        stream.track_units(frame.facts.pts),
        frame.facts.visible_rect.width,
    )
}

#[test]
fn a_join_drains_before_it_opens_and_changes_the_size() {
    for presentation_order in [false, true] {
        let (mut stream, backends) = open_reader(
            two_parts(coded_as(32, b"")),
            Behavior {
                presentation_order,
                most_sessions: Some(1),
                ..Behavior::default()
            },
        );
        let expected = (0..8).map(|at| (at, if at < 4 { 16 } else { 32 }));
        assert_eq!(sizes(&mut stream), expected.collect::<Vec<_>>());
        assert_eq!(backends.opened.lock().expect("lock").len(), 2);
    }
}

#[test]
fn a_seek_over_a_join_decodes_with_the_landing_packets_description() {
    let (mut stream, backends) = open_reader(
        two_parts(coded_as(32, b"")),
        Behavior {
            most_sessions: Some(1),
            ..Behavior::default()
        },
    );
    assert_eq!(seek_to(&mut stream, 6), (6, 32));
    assert_eq!(backends.opened.lock().expect("lock").len(), 2);
    assert_eq!(seek_to(&mut stream, 7), (7, 32));
    assert_eq!(backends.opened.lock().expect("lock").len(), 2);
    assert_eq!(seek_to(&mut stream, 1), (1, 16));
    assert_eq!(seek_to(&mut stream, 3), (3, 16));
    let ahead = stream
        .peek_pts(&CancelToken::default())
        .expect("the frame after the join")
        .expect("a frame");
    assert_eq!(stream.track_units(ahead), 4);
}

#[test]
fn a_description_of_the_same_facts_opens_no_session() {
    let (mut stream, backends) = open_reader(two_parts(track()), Behavior::default());
    assert_eq!(frames(&mut stream), (0..8).collect::<Vec<_>>());
    assert_eq!(backends.opened.lock().expect("lock").len(), 1);
}

#[test]
fn a_join_keeps_the_software_choice() {
    let (mut stream, backends) = open_reader(
        two_parts(coded_as(16, b"another record")),
        Behavior {
            fail_after: Some((2, BackendError::Failed("broken".into()))),
            ..Behavior::default()
        },
    );
    assert_eq!(frames(&mut stream), (0..8).collect::<Vec<_>>());
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [
            BackendKind::Hardware,
            BackendKind::Software,
            BackendKind::Software
        ]
    );
}

#[test]
fn a_part_the_hardware_refuses_goes_on_in_software() {
    let (mut stream, backends) = open_reader(
        two_parts(coded_as(32, b"")),
        Behavior {
            hardware_width: Some(16),
            most_sessions: Some(1),
            ..Behavior::default()
        },
    );
    let expected = (0..8).map(|at| (at, if at < 4 { 16 } else { 32 }));
    assert_eq!(sizes(&mut stream), expected.collect::<Vec<_>>());
    assert!(!stream.on_hardware());
    assert_eq!(
        backends.opened.lock().expect("lock")[0],
        BackendKind::Hardware
    );
}

#[test]
fn a_part_that_cannot_be_read_fails_after_the_frames_before_it() {
    let mut second = track();
    second.video = None;
    let (mut stream, _backends) = open_reader(two_parts(second), Behavior::default());
    let cancel = CancelToken::default();
    for pts in 0..4 {
        let frame = stream.next(&cancel).expect("next").expect("a frame");
        assert_eq!(stream.track_units(frame.facts.pts), pts);
    }
    for _ in 0..2 {
        assert!(matches!(
            stream.next(&cancel),
            Err(DecodeError::Unsupported(_))
        ));
    }
    assert_eq!(seek_to(&mut stream, 1), (1, 16));
}

fn software_first(
    packets: &[Script],
    behavior: Behavior,
) -> (Result<VideoStream, DecodeError>, Arc<FakeBackends>) {
    let backends = Arc::new(FakeBackends {
        behavior,
        ..FakeBackends::default()
    });
    let options = StreamOptions {
        preference: DecodePreference::SoftwareFirst,
        in_memory: true,
        ..StreamOptions::default()
    };
    let stream = VideoStream::open(
        FakeReader::boxed(packets, false),
        0,
        backends.clone(),
        options,
    );
    (stream, backends)
}

#[test]
fn a_stream_that_software_cannot_go_on_with_continues_in_hardware_from_the_same_picture() {
    let (stream, backends) = software_first(
        &B_FRAMES,
        Behavior {
            fail_after: Some((4, BackendError::Failed("not this profile".into()))),
            ..Behavior::default()
        },
    );
    let mut stream = stream.expect("open");
    assert_eq!(frames(&mut stream), (0..7).collect::<Vec<_>>());
    let tried = [BackendKind::Software, BackendKind::Hardware];
    assert_eq!(*backends.opened.lock().expect("lock"), tried);
    assert_eq!(*backends.opened_in_memory.lock().expect("lock"), tried);
}

#[test]
fn a_stream_neither_kind_reads_names_both_refusals() {
    let failing = |reason: &str| Some((0, BackendError::Failed(reason.into())));
    let (stream, _) = software_first(
        &B_FRAMES,
        Behavior {
            sessions: vec![failing("no Main 10"), failing("no codec left")],
            ..Behavior::default()
        },
    );
    let error = stream
        .expect("open")
        .next(&CancelToken::default())
        .expect_err("neither decodes")
        .to_string();
    assert!(
        error.contains("software: no Main 10") && error.contains("hardware: no codec left"),
        "{error}"
    );
}

#[test]
fn a_stream_every_kind_calls_unsupported_is_unsupported_after_the_opening_too() {
    let unsupported = |reason: &str| Some((0, BackendError::Unsupported(reason.into())));
    let failed = Some((0, BackendError::Failed("a codec fault".into())));
    for (sessions, all_unsupported) in [
        (
            vec![unsupported("High 4:4:4"), unsupported("10 bits")],
            true,
        ),
        (vec![unsupported("High 4:4:4"), failed.clone()], false),
        (vec![failed, unsupported("10 bits")], false),
    ] {
        let (stream, _) = software_first(
            &B_FRAMES,
            Behavior {
                sessions,
                ..Behavior::default()
            },
        );
        let error = stream
            .expect("open")
            .next(&CancelToken::default())
            .expect_err("neither decodes");
        assert_eq!(
            matches!(error, DecodeError::Unsupported(_)),
            all_unsupported,
            "{error:?}"
        );
    }
}

#[test]
fn a_decoder_that_gives_no_picture_is_replaced_and_the_last_one_is_an_error() {
    let silent = |kinds: &[BackendKind]| {
        let behavior = Behavior {
            kinds_without_a_picture: kinds.to_vec(),
            ..Behavior::default()
        };
        open(&B_FRAMES, false, behavior).0
    };
    let mut stream = silent(&[BackendKind::Hardware]);
    assert_eq!(frames(&mut stream), (0..7).collect::<Vec<_>>());
    assert!(!stream.on_hardware());
    assert_eq!(
        stream.decoder_report().fallbacks[0].reason,
        "the decoder gave no picture"
    );
    for seeks in [false, true] {
        let mut stream = silent(&[BackendKind::Hardware, BackendKind::Software]);
        let cancel = CancelToken::default();
        let shown = if seeks {
            stream.seek(ticks(3), &cancel).map(Some)
        } else {
            stream.next(&cancel)
        };
        assert!(
            matches!(shown, Err(DecodeError::Unsupported(_))),
            "{shown:?}"
        );
    }
}

#[test]
fn damage_a_software_decoder_finds_is_not_given_to_hardware() {
    let (stream, backends) = software_first(
        &B_FRAMES,
        Behavior {
            fail_after: Some((2, BackendError::Corrupt("a broken slice".into()))),
            ..Behavior::default()
        },
    );
    let mut stream = stream.expect("open");
    let cancel = CancelToken::default();
    let error = loop {
        match stream.next(&cancel) {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the damage was not told"),
            Err(error) => break error,
        }
    };
    assert!(error.to_string().contains("video send"), "{error}");
    assert_eq!(
        *backends.opened.lock().expect("lock"),
        [BackendKind::Software]
    );
}

struct CutOff(Box<dyn ContainerReader>);

impl ContainerReader for CutOff {
    fn tracks(&self) -> &[TrackInfo] {
        self.0.tracks()
    }

    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        self.0.seek(track, pts)
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        self.0
            .next_packet(track)?
            .map(Some)
            .ok_or(DemuxError::Truncated {
                track: track.0,
                at: Some(20),
            })
    }
}

#[test]
fn a_cut_off_file_fails_a_strict_decode_and_ends_a_tolerant_one() {
    let open = |policy| {
        let (mut stream, _) = open_reader(
            Box::new(CutOff(FakeReader::boxed(&intra(20), false))),
            Behavior::default(),
        );
        stream.recovery.policy = policy;
        stream
    };
    let cancel = CancelToken::default();
    let mut strict = open(DecodePolicy::Strict);
    let mut held = 0;
    let error = loop {
        match strict.next(&cancel) {
            Ok(Some(_)) => held += 1,
            Ok(None) => panic!("ended as if it were whole"),
            Err(error) => break error.to_string(),
        }
    };
    assert_eq!(held, 20);
    assert!(error.contains("end of file"), "{error}");
    for index in (0..20).rev() {
        let frame = strict.seek(ticks(index), &cancel).expect("a held picture");
        assert_eq!(frame.facts.pts, ticks(index));
    }
    strict
        .seek(ticks(21), &cancel)
        .expect_err("past the last picture");

    let mut tolerant = open(DecodePolicy::Tolerant);
    assert_eq!(frames(&mut tolerant), (0..20).collect::<Vec<_>>());
    tolerant.seek(ticks(15), &cancel).expect("seek");
    assert_eq!(frames(&mut tolerant).last(), Some(&19));
    let recorded = &tolerant.recovery.diagnostics;
    assert_eq!(recorded.corrupt_packets.len(), 1);
    assert_eq!(recorded.corrupt_packets[0].stage, "end of file");
    assert_eq!(recorded.corrupt_packets[0].pts, Some(20));
    assert_eq!(recorded.video_gaps, []);
}

struct FallsSilent {
    inner: FakeBackends,
    after: usize,
    error: Option<BackendError>,
}

struct Silent {
    inner: Box<dyn VideoDecodeBackend>,
    left: usize,
    error: Option<BackendError>,
}

impl VideoBackends for FallsSilent {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        let inner = self.inner.open(track, kind)?;
        if kind == BackendKind::Software {
            return Ok(inner);
        }
        Ok(Box::new(Silent {
            inner,
            left: self.after,
            error: self.error.clone(),
        }))
    }
}

impl VideoDecodeBackend for Silent {
    fn kind(&self) -> BackendKind {
        self.inner.kind()
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        if self.left == 0 {
            return self.error.take().map_or(Ok(Submit::Busy), Err);
        }
        self.left -= 1;
        self.inner.submit(packet)
    }

    fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
        if self.left == 0 {
            crate::recovery::VIRTUAL_CLOCK.with(|clock| {
                clock.set(clock.get().map(|now| now + Duration::from_millis(10)));
            });
            return Ok(Poll::Pending);
        }
        self.inner.receive(wait)
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.inner.finish_input()
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.inner.flush()
    }
}

fn falling_silent<T>(
    preference: DecodePreference,
    error: Option<BackendError>,
    read: impl FnOnce(&mut VideoStream) -> T,
) -> (T, Vec<BackendKind>) {
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
    let backends = Arc::new(FallsSilent {
        inner: FakeBackends::default(),
        after: 4,
        error,
    });
    let packets = (0..9)
        .map(|index| packet(index, index, index == 0))
        .collect::<Vec<_>>();
    let mut stream = VideoStream::open(
        FakeReader::boxed(&packets, false),
        0,
        Arc::clone(&backends) as Arc<dyn VideoBackends>,
        StreamOptions {
            preference,
            ..StreamOptions::default()
        },
    )
    .expect("opens");
    let answer = read(&mut stream);
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(None));
    let opened = backends.inner.opened.lock().expect("lock").clone();
    (answer, opened)
}

#[test]
fn a_silent_hardware_decoder_is_replaced_like_one_that_fails() {
    let both = vec![BackendKind::Hardware, BackendKind::Software];
    for error in [Some(BackendError::Failed("decoder fault".into())), None] {
        let (shown, opened) = falling_silent(DecodePreference::Auto, error.clone(), frames);
        assert_eq!(shown, (0..9).collect::<Vec<_>>(), "{error:?}");
        assert_eq!(opened, both, "{error:?}");
        let (found, opened) = falling_silent(DecodePreference::Auto, error.clone(), |stream| {
            let frame = stream
                .seek(ticks(6), &CancelToken::default())
                .expect("seek");
            stream.track_units(frame.facts.pts)
        });
        assert_eq!((found, opened), (6, both.clone()), "{error:?}");
    }
}

#[test]
fn a_silent_decoder_without_a_replacement_ends_the_decode() {
    let (error, opened) = falling_silent(DecodePreference::Hardware, None, |stream| {
        let cancel = CancelToken::default();
        loop {
            match stream.next(&cancel) {
                Ok(frame) => assert!(frame.is_some(), "ended as if it were whole"),
                Err(error) => break error.to_string(),
            }
        }
    });
    assert!(error.contains("decode progress budget exceeded"), "{error}");
    assert_eq!(opened, [BackendKind::Hardware]);
}

struct NoHardware(FakeBackends);

impl VideoBackends for NoHardware {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        if kind == BackendKind::Hardware {
            return Err(BackendError::Unsupported("profile 110".into()));
        }
        self.0.open(track, kind)
    }
}

#[test]
fn the_refusal_of_the_hardware_reaches_the_user() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&lines);
    alpha2_os::set_diagnostic_sink(Some(Arc::new(move |line: &str| {
        kept.lock().expect("lines").push(line.to_owned());
    })));
    let refused = NoHardware(FakeBackends::default());
    let mut stream = VideoStream::open(
        FakeReader::boxed(&intra(5), false),
        0,
        Arc::new(refused),
        StreamOptions::default(),
    )
    .expect("software opens");
    let at_the_opening = stream.decoder_report();
    assert_eq!(frames(&mut stream), [0, 1, 2, 3, 4]);
    let (mut stream, _) = open(
        &intra(9),
        false,
        Behavior {
            fail_after: Some((4, BackendError::Failed("fault at packet 4".into()))),
            ..Behavior::default()
        },
    );
    let whole = stream.decoder_report();
    assert_eq!(frames(&mut stream).len(), 9);
    let midway = stream.decoder_report();
    alpha2_os::set_diagnostic_sink(None);

    let fallback = |error: BackendError| DecoderFallback {
        kind: BackendKind::Hardware,
        component: None,
        reason: error.to_string(),
    };
    let report = |kind, fallbacks| DecoderReport {
        kind,
        component: None,
        fallbacks,
    };
    assert_eq!(
        at_the_opening,
        report(
            BackendKind::Software,
            vec![fallback(BackendError::Unsupported("profile 110".into()))]
        )
    );
    assert_eq!(whole, report(BackendKind::Hardware, vec![]));
    assert_eq!(
        midway,
        report(
            BackendKind::Software,
            vec![fallback(BackendError::Failed("fault at packet 4".into()))]
        )
    );
    let lines = lines.lock().expect("lines");
    for reason in ["profile 110", "fault at packet 4"] {
        let told = lines.iter().filter(|line| line.contains(reason)).count();
        assert_eq!(told, 1, "{reason}: {lines:?}");
    }
}

struct Freezes(FakeBackends, Duration, usize);

struct Freezing(Box<dyn VideoDecodeBackend>, Duration, usize);

impl VideoBackends for Freezes {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        Ok(Box::new(Freezing(
            self.0.open(track, kind)?,
            self.1,
            self.2,
        )))
    }
}

impl VideoDecodeBackend for Freezing {
    fn kind(&self) -> BackendKind {
        self.0.kind()
    }

    fn presentation_order(&self) -> bool {
        self.0.presentation_order()
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.0.submit(packet)
    }

    fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
        let answer = self.0.receive(wait)?;
        if matches!(answer, Poll::Frame(_)) {
            self.2 = self.2.wrapping_sub(1);
            if self.2 == 0 {
                crate::recovery::VIRTUAL_CLOCK
                    .with(|clock| clock.set(clock.get().map(|now| now + self.1)));
            }
        }
        Ok(answer)
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.0.finish_input()
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.flush()
    }
}

fn read_frozen(presentation_order: bool, seconds: u64, at: usize) -> Result<usize, String> {
    let mut stream = VideoStream::open(
        FakeReader::boxed(&B_FRAMES, false),
        0,
        Arc::new(Freezes(
            FakeBackends {
                behavior: Behavior {
                    presentation_order,
                    ..Behavior::default()
                },
                ..FakeBackends::default()
            },
            Duration::from_secs(seconds),
            at,
        )),
        StreamOptions::default(),
    )
    .expect("open");
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
    let cancel = CancelToken::default();
    let mut shown = 0;
    let outcome = loop {
        match stream.next(&cancel) {
            Ok(Some(_)) => shown += 1,
            Ok(None) => break Ok(shown),
            Err(error) => break Err(error.to_string()),
        }
    };
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(None));
    outcome
}

#[test]
fn a_video_decode_goes_on_after_the_app_was_frozen_for_eleven_seconds() {
    for presentation_order in [false, true] {
        for seconds in [9, 11] {
            for at in 1..=B_FRAMES.len() {
                assert_eq!(
                    read_frozen(presentation_order, seconds, at),
                    Ok(B_FRAMES.len()),
                    "{seconds} s at picture {at}, presentation order {presentation_order}"
                );
            }
        }
    }
}

fn open_corpus(name: &str, behavior: Behavior) -> (VideoStream, Arc<FakeBackends>) {
    let reader = alpha2_container::open(&alpha2_test_support::corpus(name)).expect(name);
    open_reader(reader, behavior)
}

fn every_picture(stream: &mut VideoStream) -> Vec<(i64, u32)> {
    let frame = stream.track().timescale / 30;
    sizes(stream)
        .into_iter()
        .map(|(pts, width)| (pts / i64::from(frame), width))
        .collect()
}

#[test]
fn a_key_picture_with_other_parameter_sets_drains_and_opens_a_session_for_them() {
    for name in [
        "h264-two-parts-crop-in-band.mp4",
        "hevc-two-parts-crop-in-band.mp4",
    ] {
        let (mut stream, backends) = open_corpus(
            name,
            Behavior {
                most_sessions: Some(1),
                ..Behavior::default()
            },
        );
        let expected = (0..60).map(|at| (at, if at < 30 { 320 } else { 312 }));
        assert_eq!(
            every_picture(&mut stream),
            expected.collect::<Vec<_>>(),
            "{name}"
        );
        assert_eq!(backends.opened.lock().expect("lock").len(), 2, "{name}");

        let mut shown = |at: i64, sessions: usize| {
            let time = to_media_time(at, 30);
            let frame = stream.seek(time, &CancelToken::default()).expect("seek");
            assert_eq!(frame.facts.pts, time, "{name}");
            let opened = backends.opened.lock().expect("lock").len();
            assert_eq!(opened, sessions, "{name} at {at}");
            frame.facts.visible_rect.width
        };
        assert_eq!(shown(35, 2), 312, "{name}");
        assert_eq!(shown(5, 3), 320, "{name}");
        assert_eq!(shown(59, 4), 312, "{name}");
        assert_eq!(shown(20, 5), 320, "{name}");
        assert_eq!(shown(29, 6), 320, "{name}");
    }
}

#[test]
fn a_sequence_the_pictures_do_not_use_opens_no_session() {
    for name in ["h264-two-sps.mp4", "hevc-two-sps.mp4"] {
        let (mut stream, backends) = open_corpus(name, Behavior::default());
        assert_eq!(every_picture(&mut stream).len(), 15, "{name}");
        assert_eq!(backends.opened.lock().expect("lock").len(), 1, "{name}");
    }
}

#[test]
fn parameter_sets_repeated_in_the_packets_open_no_session() {
    for name in [
        "h264-full-range.mp4",
        "h264-full-range-sets-in-band.mp4",
        "hevc-full-range.mp4",
        "hevc-full-range-sets-in-band.mp4",
    ] {
        let (mut stream, backends) = open_corpus(name, Behavior::default());
        assert_eq!(every_picture(&mut stream).len(), 30, "{name}");
        assert_eq!(backends.opened.lock().expect("lock").len(), 1, "{name}");
    }
}
