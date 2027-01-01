use std::collections::VecDeque;

use alpha2_container::{
    ContainerReader, DemuxError, Packet, TrackId, TrackInfo, TrackKind, VideoCodec, VideoTrack,
};
use alpha2_engine::extract::{
    AudioInput, Descriptor, Emitter, ExtractRequest, Extractor, ExtractorError, PassInfo,
    RunContext, VideoInput,
};
use alpha2_engine::{EngineProject, Exporter, QualityProfile, TextTextures};
use alpha2_host_media::encode::SinkLender;
use alpha2_media::{Orientation, Plane, YuvFormat};
use alpha2_model::{
    Clip, ClipId, MediaKind, MediaSource, Project, ProjectId, ProjectSettings, Timeline, Track,
    TrackId as ModelTrackId, TrackKind as ModelTrackKind,
};
use alpha2_time::{FrameRate, TimeRange};
use bytes::Bytes;

use super::*;
use alpha2_host_media::video_stream::{
    BackendError, BackendFrame, BackendImage, BackendKind, FrameFacts, Poll, StreamOptions, Submit,
    SurfaceLease, VideoBackends, VideoDecodeBackend, VideoStream,
};

const SIZE: u32 = 16;

/// Intra frames presented at `first..end` in track units; the one at `t` has luma `16 + 6 t % 216`.
struct Frames {
    tracks: Vec<TrackInfo>,
    next: i64,
    first: i64,
    end: i64,
}

impl ContainerReader for Frames {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn seek(&mut self, _track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        self.next = pts.clamp(self.first, self.end - 1);
        Ok(Some(self.next))
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        if self.next >= self.end {
            return Ok(None);
        }
        let pts = self.next;
        self.next += 1;
        Ok(Some(Packet {
            track,
            pts,
            dts: pts,
            duration: 1,
            keyframe: true,
            data: Bytes::new(),
            discard: (0, 0),
            hidden: false,
            description: 0,
        }))
    }
}

/// Queued packet times, whether input ended, and whether pictures are surfaces.
struct Session(VecDeque<i64>, bool, bool);

#[derive(Debug)]
struct Surface;

impl SurfaceLease for Surface {
    fn retained_bytes(&self) -> u64 {
        0
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct NoImport;

/// Imports nothing and counts its collections.
#[derive(Default)]
struct Collecting(std::sync::atomic::AtomicUsize);

impl SurfaceImport for Collecting {
    fn prepare(
        &self,
        _renderer: &Renderer,
        _fit: SourceFit,
        _color: ColorPolicy,
        _facts: &FrameFacts,
        _lease: &Arc<dyn SurfaceLease>,
    ) -> Result<GpuSource, SurfaceImportError> {
        Err(SurfaceImportError::Failed {
            fault: None,
            message: "not imported".into(),
        })
    }

    fn collect(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl SurfaceImport for NoImport {
    fn prepare(
        &self,
        _renderer: &Renderer,
        _fit: SourceFit,
        _color: ColorPolicy,
        _facts: &FrameFacts,
        _lease: &Arc<dyn SurfaceLease>,
    ) -> Result<GpuSource, SurfaceImportError> {
        Err(SurfaceImportError::Failed {
            fault: None,
            message: "not imported".into(),
        })
    }
}

impl VideoDecodeBackend for Session {
    fn kind(&self) -> BackendKind {
        BackendKind::Software
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.0.push_back(packet.pts);
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        Ok(match self.0.pop_front() {
            Some(pts) => {
                let luma = u8::try_from(16 + 6 * pts % 216).expect("small");
                let plane = |width: u32, value: u8| Plane {
                    bytes: Bytes::from(vec![value; (width * width) as usize]),
                    stride: width,
                    width,
                    height: width,
                };
                let image = if self.2 {
                    BackendImage::Surface(Arc::new(Surface))
                } else {
                    BackendImage::Cpu {
                        format: YuvFormat::I420,
                        planes: vec![
                            plane(SIZE, luma),
                            plane(SIZE / 2, 128),
                            plane(SIZE / 2, 128),
                        ],
                    }
                };
                Poll::Frame(BackendFrame {
                    pts,
                    image,
                    coded: (SIZE, SIZE),
                    visible: None,
                    sample_aspect_ratio: None,
                    color: Some(alpha2_media::ColorMetadata::EXPORT),
                    chroma_location: Some(alpha2_media::ChromaLocation::Left),
                })
            }
            None if self.1 => Poll::Drained,
            None => Poll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.1 = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.clear();
        self.1 = false;
        Ok(())
    }
}

/// Software sessions; their pictures are surfaces when set.
struct Sessions(bool);

impl VideoBackends for Sessions {
    fn open(
        &self,
        _track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        if kind == BackendKind::Hardware {
            return Err(BackendError::Unsupported("software only".into()));
        }
        Ok(Box::new(Session(VecDeque::new(), false, self.0)))
    }
}

/// 30 frames at 30 fps from time 0.
fn reader() -> Box<dyn ContainerReader> {
    late_reader(30, 0, 30)
}

/// Frames at `first..end` on a clock of `timescale` units per second, one frame per unit.
fn late_reader(timescale: u32, first: i64, end: i64) -> Box<dyn ContainerReader> {
    Box::new(frames(timescale, first, end))
}

fn frames(timescale: u32, first: i64, end: i64) -> Frames {
    Frames {
        tracks: vec![TrackInfo {
            id: TrackId(1),
            kind: TrackKind::Video,
            timescale,
            duration: Some(end),
            language: None,
            title: None,
            default: true,
            enabled: true,
            video: Some(VideoTrack {
                codec: VideoCodec::Vp9,
                codec_private: Bytes::new(),
                in_band_parameter_sets: false,
                width: SIZE,
                height: SIZE,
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
        }],
        next: first,
        first,
        end,
    }
}

/// A 16x16 project at 30 fps showing source `v` from `offset` frames in, for `frames` frames.
fn project(offset: i64, frames: i64) -> EngineProject {
    let frame = |count: i64| MediaTime::from_ticks(count * alpha2_time::TICKS_PER_SECOND / 30);
    let source = SourceId::new("v").expect("id");
    let clip = Clip::new(
        ClipId::new("c").expect("id"),
        source.clone(),
        TimeRange::new(frame(0), frame(frames)).expect("range"),
        TimeRange::new(frame(offset), frame(offset + frames)).expect("range"),
    );
    let mut track = Track::new(
        ModelTrackId::new("t").expect("id"),
        "video",
        ModelTrackKind::Video,
    );
    track.clips.push(clip);
    EngineProject::new(Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: ProjectId::new("p").expect("id"),
        name: "export".into(),
        settings: ProjectSettings::new(SIZE, SIZE, FrameRate::new(30, 1).expect("rate"), 48_000)
            .expect("settings"),
        sources: vec![MediaSource::new(source, "asset://v", MediaKind::Video)],
        effect_resources: Vec::new(),
        compositions: Vec::new(),
        timeline: Timeline {
            tracks: vec![track],
        },
        audio: alpha2_model::MasterAudio::default(),
    })
    .expect("project")
}

#[derive(Default)]
struct Collect(Vec<(u64, u8)>);

struct Reports<F>(F);

impl<F: FnMut(u64, u64)> ExportHost for Reports<F> {
    fn report(&mut self, done: u64, total: u64) {
        self.0(done, total);
    }
}

struct Holds<F>(F);

impl<F: FnMut()> ExportHost for Holds<F> {
    fn held(&self) -> bool {
        true
    }

    fn wait_while_held(&mut self) {
        self.0();
    }
}

impl VideoSink for Collect {
    fn write_video(
        &mut self,
        index: u64,
        _time: MediaTime,
        _layout: PixelLayout,
        planes: &[PlaneBuffer],
    ) -> Result<(), EncodeError> {
        let luma = &planes[0];
        let middle = luma.bytes[luma.stride * (luma.height as usize / 2) + luma.width as usize / 2];
        self.0.push((index, middle));
        Ok(())
    }
}

fn export(offset: i64, frames: i64) -> Vec<(u64, u8)> {
    export_from(reader, offset, frames)
}

fn export_from(
    reader: impl Fn() -> Box<dyn ContainerReader> + 'static,
    offset: i64,
    frames: i64,
) -> Vec<(u64, u8)> {
    export_of(&project(offset, frames), reader)
}

fn export_of(
    snapshot: &EngineProject,
    reader: impl Fn() -> Box<dyn ContainerReader> + 'static,
) -> Vec<(u64, u8)> {
    let mut exporter = Exporter::for_project(
        snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let renderer = CpuRenderer::new(2);
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    let mut sink = Collect::default();
    let mut reports = Vec::new();
    // Memory warnings during the export: the budget falls to its floor and every frame still
    // renders.
    let budget = FrameBudget::new(1 << 30);
    export_video(
        snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (&budget, &CancelToken::default()),
        &mut Reports(|done, total| {
            budget.halve();
            reports.push((done, total));
        }),
    )
    .expect("export");
    assert_eq!(
        reports.last(),
        Some(&(sink.0.len() as u64, sink.0.len() as u64))
    );
    sink.0
}

fn shown_through_an_echo(output: &str) -> EngineProject {
    let mut document = project(5, 12).project().clone();
    let look: alpha2_model::Composition = serde_json::from_str(&format!(
        r#"{{ "id": "look", "output": "{output}", "nodes": [
             {{ "id": "clip", "op": {{ "type": "clip" }} }},
             {{ "id": "earlier", "op": {{ "type": "time_offset", "input": "clip", "offset": -8000 }} }},
             {{ "id": "both", "op": {{ "type": "merge", "layers": [ {{ "input": "earlier" }},
               {{ "input": "clip", "opacity": {{ "mode": "constant", "value": 0.5 }} }} ] }} }} ] }}"#
    ))
    .expect("a composition");
    document.timeline.tracks[0].clips[0].composition =
        Some(alpha2_model::ClipComposition::new(look.id.clone()));
    document.compositions = vec![look];
    EngineProject::new(document).expect("project")
}

#[test]
fn a_shifted_clip_read_shows_the_source_frame_of_its_time_through_a_cursor_of_its_own() {
    let plain = export(5, 12);
    let shifted = export_of(&shown_through_an_echo("earlier"), reader);
    assert_eq!(shifted.len(), 12);
    assert!(
        shifted[..2].iter().all(|(_, luma)| *luma < plain[0].1),
        "transparent before the clip: {shifted:?}"
    );
    for index in 2..12 {
        assert_eq!(shifted[index].1, plain[index - 2].1, "frame {index}");
    }
    let both = export_of(&shown_through_an_echo("both"), reader);
    for index in 2..12 {
        let (earlier, now) = (plain[index - 2].1, plain[index].1);
        assert!(
            earlier < both[index].1 && both[index].1 < now,
            "frame {index}: {} between {earlier} and {now}",
            both[index].1
        );
    }
}

#[test]
fn every_frame_renders_once_in_order_with_its_source_frame() {
    let frames = export(5, 10);
    assert_eq!(frames.len(), 10);
    let indices = frames.iter().map(|(index, _)| *index).collect::<Vec<_>>();
    assert_eq!(indices, (0..10).collect::<Vec<_>>());
    // Each output frame shows source frame 5 + i, a distinct luma; the renderer converts to its
    // own range, so only order and distinctness are checked.
    let lumas = frames.iter().map(|(_, luma)| *luma).collect::<Vec<_>>();
    assert!(lumas.windows(2).all(|pair| pair[0] < pair[1]), "{lumas:?}");
}

/// The output frame index at which each run of equal lumas in `frames` starts.
fn changes(frames: &[(u64, u8)]) -> Vec<u64> {
    let mut starts = vec![frames[0].0];
    for pair in frames.windows(2) {
        assert!(pair[0].1 <= pair[1].1, "{frames:?}");
        if pair[1].1 != pair[0].1 {
            starts.push(pair[1].0);
        }
    }
    starts
}

#[test]
fn a_source_whose_video_starts_late_holds_its_first_frame_until_its_time() {
    let frames = export_from(|| late_reader(30, 15, 30), 0, 30);
    assert_eq!(frames.len(), 30);
    assert_eq!(
        changes(&frames),
        [0].into_iter().chain(16..30).collect::<Vec<_>>()
    );
}

#[test]
fn a_late_source_at_twice_the_output_rate_holds_its_first_frame_until_its_time() {
    // Output frame `i` wants source frame `2 i`; the first is at 10, so outputs 0 to 5 show it.
    let frames = export_from(|| late_reader(60, 10, 40), 0, 15);
    assert_eq!(frames.len(), 15);
    assert_eq!(
        changes(&frames),
        [0].into_iter().chain(6..15).collect::<Vec<_>>()
    );
}

#[test]
fn a_cancelled_export_stops() {
    let snapshot = project(0, 5);
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let renderer = CpuRenderer::new(1);
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    let cancel = CancelToken::default();
    cancel.cancel();
    let result = export_video(
        &snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut Collect::default(),
        (&FrameBudget::new(1 << 30), &cancel),
        &mut (),
    );
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
}

#[test]
fn a_held_export_empties_its_sink_before_it_waits_and_a_failure_of_that_stops_it() {
    struct Settling {
        frames: Collect,
        settled: usize,
        fail_at: Option<usize>,
    }

    impl VideoSink for Settling {
        fn write_video(
            &mut self,
            index: u64,
            time: MediaTime,
            layout: PixelLayout,
            planes: &[PlaneBuffer],
        ) -> Result<(), EncodeError> {
            self.frames.write_video(index, time, layout, planes)
        }

        fn settle(&mut self) -> Result<(), EncodeError> {
            if self.fail_at == Some(self.settled) {
                return Err(EncodeError::Adapter("held".into()));
            }
            self.settled += 1;
            Ok(())
        }
    }

    let snapshot = project(0, 5);
    let run = |fail_at: Option<usize>| {
        let mut exporter = Exporter::for_project(
            &snapshot,
            QualityProfile::export(),
            alpha2_media::VideoCodec::H264,
        )
        .expect("exporter");
        let renderer = CpuRenderer::new(1);
        let mut sources = StreamSources::new(|_: &SourceId| {
            VideoStream::open(
                reader(),
                0,
                Arc::new(Sessions(false)),
                StreamOptions::default(),
            )
            .map(|stream| SourceStream::Video(Box::new(stream)))
            .map_err(SourceError::from)
        });
        let mut sink = Settling {
            frames: Collect::default(),
            settled: 0,
            fail_at,
        };
        let mut calls = 0;
        let result = export_video(
            &snapshot,
            &mut exporter,
            (ExportRenderer::Cpu(&renderer), None),
            &mut TextTextures::new(),
            &mut sources,
            &mut sink,
            (&FrameBudget::new(1 << 30), &CancelToken::default()),
            &mut Holds(|| calls += 1),
        );
        assert_eq!(calls, sink.settled);
        (result, calls, sink.frames.0.len())
    };
    let (result, calls, frames) = run(None);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(frames, 5);
    assert!(calls > frames, "{calls} turns for {frames} frames");
    let (result, _, frames) = run(Some(2));
    assert!(matches!(result, Err(ExportError::Encode(_))), "{result:?}");
    assert_eq!(frames, 2);
}

/// Exports a project whose source decodes into surfaces, with the CPU renderer.
fn export_surfaces(import: Option<Arc<dyn SurfaceImport>>) -> Result<(), ExportError> {
    let snapshot = project(0, 3);
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let renderer = CpuRenderer::new(1);
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(true)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    if let Some(import) = import {
        sources = sources.with_surface_import(import);
    }
    export_video(
        &snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut Collect::default(),
        (&FrameBudget::new(1 << 30), &CancelToken::default()),
        &mut (),
    )
    .map(drop)
}

#[test]
fn a_surface_frame_nothing_imports_fails_its_source() {
    let result = export_surfaces(None);
    assert!(
        matches!(&result, Err(ExportError::Source { error, .. }) if error.to_string().contains("nothing here imports")),
        "{result:?}"
    );
}

#[test]
fn the_cpu_renderer_refuses_surface_frames() {
    let result = export_surfaces(Some(Arc::new(NoImport)));
    assert!(
        matches!(&result, Err(ExportError::Source { error, .. }) if error.to_string().contains("CPU renderer cannot draw")),
        "{result:?}"
    );
}

/// Pictures in presentation order, one per packet at the packet's time, released once a window
/// deeper than any corpus file's reordering is full.
#[derive(Default)]
struct Ordered {
    held: std::collections::BinaryHeap<std::cmp::Reverse<i64>>,
    finished: bool,
}

impl VideoDecodeBackend for Ordered {
    fn kind(&self) -> BackendKind {
        BackendKind::Software
    }

    fn presentation_order(&self) -> bool {
        true
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.held.push(std::cmp::Reverse(packet.pts));
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        if self.held.len() <= 16 && !self.finished {
            return Ok(Poll::Pending);
        }
        let Some(std::cmp::Reverse(pts)) = self.held.pop() else {
            return Ok(Poll::Drained);
        };
        let plane = |width: u32| Plane {
            bytes: Bytes::from(vec![128; (width * width) as usize]),
            stride: width,
            width,
            height: width,
        };
        Ok(Poll::Frame(BackendFrame {
            pts,
            image: BackendImage::Cpu {
                format: YuvFormat::I420,
                planes: vec![plane(SIZE), plane(SIZE / 2), plane(SIZE / 2)],
            },
            coded: (SIZE, SIZE),
            visible: None,
            sample_aspect_ratio: None,
            color: Some(alpha2_media::ColorMetadata::EXPORT),
            chroma_location: Some(alpha2_media::ChromaLocation::Left),
        }))
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.finished = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.held.clear();
        self.finished = false;
        Ok(())
    }
}

struct OrderedSessions;

impl VideoBackends for OrderedSessions {
    fn open(
        &self,
        _track: &TrackInfo,
        _kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        Ok(Box::new(Ordered::default()))
    }
}

fn corpus_stream(path: &std::path::Path) -> VideoStream {
    VideoStream::open_file(path, Arc::new(OrderedSessions), StreamOptions::default())
        .expect("opens")
}

/// The source frame the stream cursor shows at each of `times`, asked in the given order.
fn cursor_picks(path: &std::path::Path, frames: &[i64], times: &[MediaTime]) -> Vec<usize> {
    let path = path.to_owned();
    let mut sources = StreamSources::new(move |_: &SourceId| {
        Ok(SourceStream::Video(Box::new(corpus_stream(&path))))
    });
    let need = |media_time| FrameNeed {
        reader: None,
        clip_id: ClipId::new("c").expect("id"),
        source_id: SourceId::new("v").expect("id"),
        media_time,
        following: false,
        reduction: 1,
        covers: false,
    };
    times
        .iter()
        .zip(0_u64..)
        .map(|(&time, index)| {
            let Some(SourceFrame::Cpu(frame)) = sources
                .frame(&need(time), index, &CancelToken::default())
                .expect("decodes")
            else {
                panic!("a CPU frame");
            };
            frames
                .iter()
                .position(|&ticks| ticks == frame.pts.ticks())
                .expect("a source frame")
        })
        .collect()
}

struct RoundedSource {
    name: String,
    path: std::path::PathBuf,
    frames: Vec<i64>,
    slack: i64,
    rates: Vec<(FrameRate, Vec<usize>)>,
}

fn frame_selection_table() -> Vec<RoundedSource> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let table: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("tests/golden/frame-selection-corpus.json"))
            .expect("tests/golden/frame-selection-corpus.json"),
    )
    .expect("json");
    let int = |value: &serde_json::Value| value.as_i64().expect("an integer");
    let list = |value: &serde_json::Value| value.as_array().expect("an array").clone();
    list(&table["sources"])
        .iter()
        .map(|source| (source["file"].as_str().expect("file").to_owned(), source))
        // No in-house reader opens MPEG-TS.
        .filter(|(name, _)| name != "frame-rounding-23976.ts")
        .map(|(name, source)| RoundedSource {
            path: root.join("tests/corpus").join(&name),
            name,
            frames: list(&source["frameTicks"]).iter().map(int).collect(),
            slack: int(&source["slackTicks"]),
            rates: list(&source["rates"])
                .iter()
                .map(|rate| {
                    let part = |name: &str| u32::try_from(int(&rate["rate"][name])).expect(name);
                    let shown = list(&rate["frames"])
                        .iter()
                        .map(|index| usize::try_from(int(index)).expect("index"))
                        .collect();
                    (
                        FrameRate::new(part("num"), part("den")).expect("rate"),
                        shown,
                    )
                })
                .collect(),
        })
        .collect()
}

fn first_frame_times(rate: FrameRate, count: usize) -> Vec<MediaTime> {
    (0..count)
        .map(|index| {
            rate.frame_start(i64::try_from(index).expect("index"))
                .expect("time")
        })
        .collect()
}

#[test]
fn the_stream_cursor_shows_the_frames_of_the_frame_selection_table() {
    let mut replayed = 0;
    for source in frame_selection_table() {
        let RoundedSource {
            name, path, frames, ..
        } = &source;
        assert_eq!(
            corpus_stream(path).presentation_slack().ticks(),
            source.slack,
            "{name}: slack"
        );
        for (frame_rate, expected) in &source.rates {
            let times = first_frame_times(*frame_rate, expected.len());
            let label = format!("{name} at {frame_rate:?}");
            assert_eq!(
                &cursor_picks(path, frames, &times),
                expected,
                "{label}, in order"
            );
            let reversed = times.iter().rev().copied().collect::<Vec<_>>();
            let mut sought = cursor_picks(path, frames, &reversed);
            sought.reverse();
            assert_eq!(&sought, expected, "{label}, in reverse");
            replayed += 1;
        }
    }
    assert_eq!(replayed, 13 * 5);
}

struct CountsFrames {
    descriptor: Descriptor,
    count: f32,
}

impl Extractor for CountsFrames {
    fn describe(&self) -> &Descriptor {
        &self.descriptor
    }

    fn begin(&mut self, _context: &RunContext) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn pass(&mut self, _pass: &PassInfo) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn audio(&mut self, _block: &AudioInput, _out: &mut Emitter) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn video(&mut self, frame: &VideoInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        out.sample("frames", frame.time, &[Some(self.count)]);
        self.count += 1.0;
        Ok(())
    }

    fn end(&mut self, _out: &mut Emitter) -> Result<(), ExtractorError> {
        Ok(())
    }
}

fn held_frame_numbers(
    project: &Project,
    path: &std::path::Path,
    end: i64,
) -> alpha2_model::DataSet {
    let mut extractor = CountsFrames {
        descriptor: serde_json::from_value(serde_json::json!({
            "id": "test.frames", "version": 1,
            "input": { "media": "video", "from": ["source"], "format": "luma8" },
            "outputs": [{ "name": "frames", "kind": "scalars", "interpolation": "hold",
                          "channels": ["n"] }]
        }))
        .expect("a descriptor"),
        count: 0.0,
    };
    let request: ExtractRequest = serde_json::from_value(serde_json::json!({
        "extractor": "test.frames", "version": 1,
        "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": end } },
        "outputs": { "frames": "frames" }
    }))
    .expect("a request");
    let stream = corpus_stream(path);
    let slack = stream.presentation_slack();
    let reader = crate::extract::VideoReader::new(
        stream,
        SourceId::new("v").expect("id"),
        slack,
        (&request.input).into(),
        CancelToken::default(),
    );
    let renderer = alpha2_render::CpuRenderer::new(1);
    let mut supplier =
        crate::extract::ReaderSupplier::<_, VideoStream>::new(&renderer, Some(reader), None);
    crate::extract::run(
        project,
        request,
        &mut extractor,
        &mut supplier,
        None,
        &mut |_| Ok(()),
    )
    .expect("extracts")
    .remove(0)
}

#[test]
fn a_held_value_is_that_of_the_frame_the_cursor_shows() {
    let mut wrong = Vec::new();
    for source in frame_selection_table() {
        let last_frame = *source.frames.last().expect("frames");
        for (rate, expected) in &source.rates {
            let times = first_frame_times(*rate, expected.len());
            let end = times.last().expect("frames").ticks() + 1;
            let mut project = Project::from_json(
                &serde_json::json!({
                    "schema_version": 1, "id": "p", "name": "P",
                    "settings": { "width": 640, "height": 360, "sample_rate": 48_000,
                                  "frame_rate": { "num": rate.numerator(),
                                                  "den": rate.denominator() } },
                    "sources": [{ "id": "v", "kind": "video", "locator": source.name }],
                    "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [
                        { "id": "c", "source_id": "v",
                          "timeline_range": { "start": 0, "end": end },
                          "source_range": { "start": 0, "end": end } }] }] }
                })
                .to_string(),
            )
            .expect("a project");
            let numbers = held_frame_numbers(&project, &source.path, last_frame + 1);
            project.data = vec![numbers];
            let turn = serde_json::from_value(serde_json::json!({
                "mode": "data", "data": "frames", "channel": "n", "via": { "clip": "c" } }))
            .expect("a binding");
            let index = alpha2_eval::ActiveIndex::build(&project).expect("index");
            let context = index.sample_context(&project);
            let behind = expected
                .iter()
                .zip(&times)
                .filter(|(shown, time)| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let read = alpha2_eval::sample_scalar(&turn, **time, &context) as usize;
                    read != **shown
                })
                .count();
            if behind > 0 {
                wrong.push(format!(
                    "{} at {rate:?}: {behind} of {}",
                    source.name,
                    times.len()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "values of another frame: {wrong:#?}");
}

/// Software sessions over [`Session`] that count how many are alive.
#[derive(Clone, Default)]
struct Counted {
    live: Arc<std::sync::atomic::AtomicUsize>,
    peak: Arc<std::sync::atomic::AtomicUsize>,
    opened: Arc<std::sync::atomic::AtomicUsize>,
}

struct Tracked(Session, Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Tracked {
    fn drop(&mut self) {
        self.1.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl VideoDecodeBackend for Tracked {
    fn kind(&self) -> BackendKind {
        self.0.kind()
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.0.submit(packet)
    }

    fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
        self.0.receive(wait)
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.0.finish_input()
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.flush()
    }
}

impl VideoBackends for Counted {
    fn open(
        &self,
        _track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        use std::sync::atomic::Ordering;
        if kind == BackendKind::Hardware {
            return Err(BackendError::Unsupported("software only".into()));
        }
        let live = self.live.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(live, Ordering::Relaxed);
        self.opened.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(Tracked(
            Session(VecDeque::new(), false, false),
            Arc::clone(&self.live),
        )))
    }
}

/// A 16x16 project at 30 fps of video clips of source `v`: `(start, frames, offset)` in frames.
fn clips_project(clips: &[(i64, i64, i64)]) -> EngineProject {
    let frame = |count: i64| MediaTime::from_ticks(count * alpha2_time::TICKS_PER_SECOND / 30);
    let source = SourceId::new("v").expect("id");
    let mut track = Track::new(
        ModelTrackId::new("t").expect("id"),
        "video",
        ModelTrackKind::Video,
    );
    let mut overlay = Track::new(
        ModelTrackId::new("o").expect("id"),
        "overlay",
        ModelTrackKind::Video,
    );
    let mut end = 0;
    for (index, &(start, frames, offset)) in clips.iter().enumerate() {
        let clip = Clip::new(
            ClipId::new(format!("c{index}")).expect("id"),
            source.clone(),
            TimeRange::new(frame(start), frame(start + frames)).expect("range"),
            TimeRange::new(frame(offset), frame(offset + frames)).expect("range"),
        );
        // Clips that overlap the one before go to the second track.
        if start < end {
            overlay.clips.push(clip);
        } else {
            track.clips.push(clip);
        }
        end = end.max(start + frames);
    }
    EngineProject::new(Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: ProjectId::new("p").expect("id"),
        name: "clips".into(),
        settings: ProjectSettings::new(SIZE, SIZE, FrameRate::new(30, 1).expect("rate"), 48_000)
            .expect("settings"),
        sources: vec![MediaSource::new(source, "asset://v", MediaKind::Video)],
        effect_resources: Vec::new(),
        compositions: Vec::new(),
        timeline: Timeline {
            tracks: vec![track, overlay],
        },
        audio: alpha2_model::MasterAudio::default(),
    })
    .expect("project")
}

/// Exports `snapshot` with sources from [`Counted`] sessions over 60 frames at 30 fps; `managed`
/// closes finished cursors and limits the open streams as a mobile export does.
fn export_counted(snapshot: &EngineProject, sessions: &Counted, managed: bool) -> Vec<(u64, u8)> {
    export_counted_with(snapshot, sessions, managed, None)
}

fn export_counted_with(
    snapshot: &EngineProject,
    sessions: &Counted,
    managed: bool,
    import: Option<Arc<dyn SurfaceImport>>,
) -> Vec<(u64, u8)> {
    export_counted_limited(snapshot, sessions, (managed, None), import).0
}

fn export_counted_limited(
    snapshot: &EngineProject,
    sessions: &Counted,
    (managed, limit): (bool, Option<usize>),
    import: Option<Arc<dyn SurfaceImport>>,
) -> (Vec<(u64, u8)>, u64) {
    let mut exporter = Exporter::for_project(
        snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let renderer = CpuRenderer::new(2);
    let backends = sessions.clone();
    let mut sources = StreamSources::new(move |_: &SourceId| {
        VideoStream::open(
            late_reader(30, 0, 60),
            0,
            Arc::new(backends.clone()),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    if managed {
        let range = exporter.effective_range();
        let crate::cursor::VisualDecodeReads {
            decoder_peak: peak,
            reads,
            ..
        } = crate::cursor::visual_decode_reads(snapshot, range);
        sources = sources
            .with_reads(reads)
            .with_session_limit(limit.unwrap_or(peak + 2));
    }
    if let Some(import) = import {
        sources = sources.with_surface_import(import);
    }
    let mut sink = Collect::default();
    export_video(
        snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (&FrameBudget::new(1 << 30), &CancelToken::default()),
        &mut (),
    )
    .expect("export");
    let handovers = sources.handovers();
    drop(sources);
    (sink.0, handovers)
}

fn peak(sessions: &Counted) -> usize {
    sessions.peak.load(std::sync::atomic::Ordering::Relaxed)
}

#[test]
fn back_to_back_clips_of_one_source_keep_one_session_open() {
    let snapshot = clips_project(&(0..40).map(|clip| (clip, 1, clip)).collect::<Vec<_>>());
    let managed = Counted::default();
    let frames = export_counted(&snapshot, &managed, true);
    assert_eq!(frames.len(), 40);
    assert_eq!(peak(&managed), 1, "sessions open at once");
    assert_eq!(opened(&managed), 1, "sessions opened");
    assert_eq!(
        frames,
        export_counted(&snapshot, &Counted::default(), false)
    );
}

#[test]
fn closing_a_finished_cursor_lets_the_surface_import_collect() {
    let mut document = clips_project(&(0..40).map(|clip| (clip, 1, clip)).collect::<Vec<_>>())
        .project()
        .clone();
    document.sources.clear();
    for clip in &mut document.timeline.tracks[0].clips {
        clip.source_id = SourceId::new(format!("s{}", clip.id)).expect("id");
        document.sources.push(MediaSource::new(
            clip.source_id.clone(),
            "asset://v",
            MediaKind::Video,
        ));
    }
    let snapshot = EngineProject::new(document).expect("project");
    let import = Arc::new(Collecting::default());
    let frames = export_counted_with(
        &snapshot,
        &Counted::default(),
        true,
        Some(Arc::clone(&import) as Arc<dyn SurfaceImport>),
    );
    assert_eq!(frames.len(), 40);
    let collected = import.0.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        collected >= 39,
        "{collected} collections for 39 closed cursors"
    );
}

#[test]
fn overlapping_clips_of_one_source_keep_a_session_each() {
    let snapshot = clips_project(&[(0, 10, 0), (5, 10, 20), (15, 10, 5)]);
    let managed = Counted::default();
    let frames = export_counted(&snapshot, &managed, true);
    assert_eq!(frames.len(), 25);
    assert_eq!(peak(&managed), 2, "sessions open at once");
    assert_eq!(
        frames,
        export_counted(&snapshot, &Counted::default(), false)
    );
}

fn opened(sessions: &Counted) -> usize {
    sessions.opened.load(std::sync::atomic::Ordering::Relaxed)
}

fn second_source_for(snapshot: &EngineProject, clip: usize) -> EngineProject {
    let mut document = snapshot.project().clone();
    let w = SourceId::new("w").expect("id");
    document
        .sources
        .push(MediaSource::new(w.clone(), "asset://w", MediaKind::Video));
    let id = ClipId::new(format!("c{clip}")).expect("id");
    for track in &mut document.timeline.tracks {
        for clip in &mut track.clips {
            if clip.id == id {
                clip.source_id = w.clone();
            }
        }
    }
    EngineProject::new(document).expect("project")
}

#[test]
fn a_forward_cut_of_one_source_takes_over_the_finished_clips_stream() {
    let snapshot = clips_project(&[(0, 20, 0), (20, 20, 35)]);
    let managed = Counted::default();
    let (frames, handovers) = export_counted_limited(&snapshot, &managed, (true, None), None);
    assert_eq!(frames.len(), 40);
    assert_eq!((opened(&managed), handovers), (1, 1));
    let separate = Counted::default();
    assert_eq!(frames, export_counted(&snapshot, &separate, false));
    assert_eq!(opened(&separate), 2);
}

#[test]
fn a_backward_cut_of_one_source_takes_over_the_stream_and_seeks() {
    let snapshot = clips_project(&[(0, 20, 35), (20, 20, 0)]);
    let managed = Counted::default();
    let (frames, handovers) = export_counted_limited(&snapshot, &managed, (true, None), None);
    assert_eq!((opened(&managed), handovers), (1, 1));
    assert_eq!(
        frames,
        export_counted(&snapshot, &Counted::default(), false)
    );
}

#[test]
fn a_source_cut_away_from_and_back_to_keeps_its_stream_across_the_other() {
    let snapshot = second_source_for(&clips_project(&[(0, 15, 0), (15, 15, 0), (30, 15, 20)]), 1);
    let managed = Counted::default();
    let (frames, handovers) = export_counted_limited(&snapshot, &managed, (true, None), None);
    assert_eq!(frames.len(), 45);
    assert_eq!((opened(&managed), handovers), (2, 1));
    assert_eq!(
        frames,
        export_counted(&snapshot, &Counted::default(), false)
    );
}

#[test]
fn a_parked_stream_is_closed_first_when_the_limit_needs_its_slot() {
    let snapshot = second_source_for(&clips_project(&[(0, 15, 0), (15, 15, 0), (30, 15, 20)]), 1);
    let managed = Counted::default();
    let (frames, handovers) = export_counted_limited(&snapshot, &managed, (true, Some(1)), None);
    assert_eq!((opened(&managed), handovers, peak(&managed)), (3, 0, 1));
    assert_eq!(
        frames,
        export_counted(&snapshot, &Counted::default(), false)
    );
}

#[test]
fn a_stream_its_source_reads_no_more_closes_at_its_clips_end() {
    let snapshot = second_source_for(&clips_project(&[(0, 15, 0), (15, 15, 0)]), 0);
    let managed = Counted::default();
    let (_, handovers) = export_counted_limited(&snapshot, &managed, (true, None), None);
    assert_eq!((opened(&managed), handovers, peak(&managed)), (2, 0, 1));
}

#[test]
fn random_reads_over_more_cursors_than_the_limit_show_the_same_frames() {
    let sources = |sessions: &Counted, limit: Option<usize>| {
        let backends = sessions.clone();
        let sources = StreamSources::new(move |_: &SourceId| {
            VideoStream::open(
                late_reader(30, 0, 60),
                0,
                Arc::new(backends.clone()),
                StreamOptions::default(),
            )
            .map(|stream| SourceStream::Video(Box::new(stream)))
            .map_err(SourceError::from)
        });
        match limit {
            Some(limit) => sources.with_session_limit(limit),
            None => sources,
        }
    };
    let (limited, unlimited) = (Counted::default(), Counted::default());
    let (mut few, mut many) = (sources(&limited, Some(3)), sources(&unlimited, None));
    // A fixed pseudo-random walk: one cursor of ten per output frame, at a time 0 to 59 frames in.
    let mut state = 0x2545_f491_u64;
    let mut next = |below: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    let shown = |sources: &mut StreamSources<_>, need: &FrameNeed, index| match sources
        .frame(need, index, &CancelToken::default())
        .expect("decodes")
    {
        Some(SourceFrame::Cpu(frame)) => frame.pts,
        other => panic!("{other:?}"),
    };
    for index in 0..300 {
        let need = FrameNeed {
            reader: None,
            clip_id: ClipId::new(format!("c{}", next(10))).expect("id"),
            source_id: SourceId::new("v").expect("id"),
            media_time: MediaTime::from_ticks(
                i64::try_from(next(60)).expect("small") * alpha2_time::TICKS_PER_SECOND / 30,
            ),
            following: false,
            reduction: 1,
            covers: false,
        };
        assert_eq!(
            shown(&mut few, &need, index),
            shown(&mut many, &need, index)
        );
        assert!(few.open_streams() <= 3, "{} streams", few.open_streams());
    }
    assert!(peak(&limited) <= 3, "{} sessions", peak(&limited));
    assert_eq!(peak(&unlimited), 10);
}

#[test]
fn every_clip_of_an_image_source_shares_one_decoded_still() {
    let opened = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = std::rc::Rc::clone(&opened);
    let still = Arc::new(DecodedVideoFrame {
        pts: MediaTime::ZERO,
        dts: None,
        duration: None,
        visible_rect: alpha2_media::Rect {
            x: 0,
            y: 0,
            width: SIZE,
            height: SIZE,
        },
        sample_aspect_ratio: alpha2_media::SampleAspectRatio { num: 1, den: 1 },
        orientation: Orientation::default(),
        pixel_format: alpha2_media::PixelFormat::Yuv(YuvFormat::I420),
        chroma_location: alpha2_media::ChromaLocation::Left,
        color: Some(alpha2_media::ColorMetadata::EXPORT),
        planes: Vec::new(),
    });
    let mut sources = StreamSources::new(move |_: &SourceId| {
        count.set(count.get() + 1);
        Ok(SourceStream::Still(Arc::new((*still).clone())))
    })
    .with_session_limit(3);
    for clip in 0..50_u64 {
        let need = FrameNeed {
            reader: None,
            clip_id: ClipId::new(format!("c{clip}")).expect("id"),
            source_id: SourceId::new("v").expect("id"),
            media_time: MediaTime::ZERO,
            following: false,
            reduction: 1,
            covers: false,
        };
        sources
            .frame(&need, clip, &CancelToken::default())
            .expect("frame");
    }
    assert_eq!(opened.get(), 1);
}

#[test]
fn the_frames_a_cursor_holds_count_against_the_budget() {
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    assert_eq!(sources.held_bytes(), 0);
    let need = FrameNeed {
        reader: None,
        clip_id: ClipId::new("c").expect("id"),
        source_id: SourceId::new("v").expect("id"),
        media_time: MediaTime::ZERO,
        following: false,
        reduction: 1,
        covers: false,
    };
    sources
        .frame(&need, 0, &CancelToken::default())
        .expect("frame");
    // The frame answered and the one decoded after it, 16x16 I420 each.
    assert_eq!(sources.held_bytes(), 2 * (16 * 16 + 2 * 8 * 8));
}

#[test]
fn a_track_that_declares_alpha_is_reported_as_dropped_once_per_source() {
    use alpha2_media::{Decoder as _, SourceAlpha};
    let open = |_: &SourceId| {
        let mut alpha = frames(30, 0, 60);
        if let Some(video) = alpha.tracks[0].video.as_mut() {
            video.alpha = true;
        }
        VideoStream::open(
            Box::new(alpha),
            0,
            Arc::new(Counted::default()),
            StreamOptions::default(),
        )
        .map_err(SourceError::from)
    };
    let stream = open(&SourceId::new("v").expect("id")).expect("stream");
    assert_eq!(
        stream.streams()[0].alpha.carried(),
        Some(SourceAlpha::BlockAddition)
    );
    assert_eq!(
        stream.dropped_layer().map(|dropped| dropped.code),
        Some("alpha-dropped")
    );
    // Three cursors over one stream slot: every cursor reopens the source many times.
    let snapshot = clips_project(&[(0, 10, 0), (5, 10, 20), (15, 10, 5)]);
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut sources = StreamSources::new(move |source: &SourceId| {
        open(source).map(|stream| SourceStream::Video(Box::new(stream)))
    })
    .with_session_limit(1);
    export_video(
        &snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&CpuRenderer::new(2)), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut Collect::default(),
        (&FrameBudget::new(1 << 30), &CancelToken::default()),
        &mut (),
    )
    .expect("export");
    let dropped = sources.dropped_layers();
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(
        dropped[&SourceId::new("v").expect("id")].code,
        "alpha-dropped"
    );
}

#[test]
fn an_opaque_track_drops_nothing() {
    let stream = VideoStream::open(
        reader(),
        0,
        Arc::new(Counted::default()),
        StreamOptions::default(),
    )
    .expect("stream");
    assert_eq!(stream.dropped_layer(), None);
}

#[test]
fn the_decoders_of_closed_streams_are_reported_once_per_source() {
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    })
    .with_session_limit(1);
    let source = SourceId::new("v").expect("id");
    let expected = BTreeMap::from([(
        source.clone(),
        vec![DecoderReport {
            kind: BackendKind::Software,
            component: None,
            fallbacks: vec![alpha2_host_media::video_stream::DecoderFallback {
                kind: BackendKind::Hardware,
                component: None,
                reason: BackendError::Unsupported("software only".into()).to_string(),
            }],
        }],
    )]);
    assert_eq!(sources.decoders(), BTreeMap::new());
    for (index, clip) in ["a", "b", "c"].into_iter().enumerate() {
        let need = FrameNeed {
            reader: None,
            clip_id: ClipId::new(clip).expect("id"),
            source_id: source.clone(),
            media_time: MediaTime::ZERO,
            following: false,
            reduction: 1,
            covers: false,
        };
        let index = u64::try_from(index).expect("small");
        sources
            .frame(&need, index, &CancelToken::default())
            .expect("frame");
        assert_eq!(
            (sources.open_streams(), sources.decoders()),
            (1, expected.clone())
        );
    }
    sources.retain_cursors(|_| false);
    assert_eq!((sources.open_streams(), sources.decoders()), (0, expected));
    sources.forget(&HashSet::from([source]));
    assert_eq!(sources.decoders(), BTreeMap::new());
}

#[derive(Clone, Default)]
struct Order(Arc<std::sync::Mutex<Vec<String>>>);

impl Order {
    fn push(&self, event: impl Into<String>) {
        self.0.lock().expect("order").push(event.into());
    }

    fn count(&self, event: &str) -> usize {
        let events = self.0.lock().expect("order");
        events
            .iter()
            .filter(|seen| seen.split(' ').next() == Some(event))
            .count()
    }

    fn text(&self) -> String {
        self.0.lock().expect("order").join(", ")
    }
}

struct LendingSink {
    order: Order,
    frames: Collect,
    next: usize,
    lends: usize,
    returned: Arc<std::sync::atomic::AtomicUsize>,
    luma: Arc<std::sync::Mutex<Option<u8>>>,
    full_after: Option<usize>,
    waits: usize,
}

struct Token {
    returned: Arc<std::sync::atomic::AtomicUsize>,
    submitted: bool,
}

impl Drop for Token {
    fn drop(&mut self) {
        if !self.submitted {
            self.returned
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl VideoSink for LendingSink {
    fn write_video(
        &mut self,
        index: u64,
        time: MediaTime,
        layout: PixelLayout,
        planes: &[PlaneBuffer],
    ) -> Result<(), EncodeError> {
        self.order.push(format!("encode {index}"));
        self.frames.write_video(index, time, layout, planes)
    }

    fn settle(&mut self) -> Result<(), EncodeError> {
        self.order.push("settle");
        Ok(())
    }

    fn takes_picture(&self) -> bool {
        self.waits >= 2
            || self
                .full_after
                .is_none_or(|after| self.order.count("encode") < after)
    }

    fn wait_for_sound(&mut self, _limit: std::time::Duration) -> Result<(), EncodeError> {
        self.waits += 1;
        self.order.push("sound");
        Ok(())
    }

    fn lender(&mut self) -> Option<&mut dyn SinkLender> {
        Some(self)
    }
}

impl SinkLender for LendingSink {
    fn lend(&mut self) -> Result<LentBuffer, EncodeError> {
        self.next += 1;
        self.lends += 1;
        let token = Token {
            returned: Arc::clone(&self.returned),
            submitted: false,
        };
        Ok(LentBuffer::new(
            std::ptr::without_provenance_mut(self.next),
            0,
            2,
            Box::new(token),
        ))
    }

    fn write_lent(
        &mut self,
        index: u64,
        _time: MediaTime,
        buffer: LentBuffer,
    ) -> Result<(), EncodeError> {
        let mut token = buffer
            .into_owner()
            .downcast::<Token>()
            .map_err(|_| EncodeError::Adapter("not lent here".into()))?;
        token.submitted = true;
        self.order.push(format!("encode {index}"));
        let luma = self
            .luma
            .lock()
            .expect("luma")
            .take()
            .expect("a finished render");
        self.frames.0.push((index, luma));
        Ok(())
    }
}

struct Targets {
    order: Order,
    gpu: alpha2_gpu::GpuContext,
    planes: HashMap<usize, (wgpu::Texture, wgpu::Texture)>,
    calls: usize,
    refuse_at: Option<usize>,
    finished: usize,
    after_finish: Option<Box<dyn Fn(usize)>>,
    luma: Arc<std::sync::Mutex<Option<u8>>>,
}

impl EncoderTargets for Targets {
    fn planes(&mut self, buffer: &LentBuffer, size: RenderSize) -> Result<LentPlanes, String> {
        self.calls += 1;
        if self.refuse_at == Some(self.calls - 1) {
            return Err("refused".into());
        }
        let device = self.gpu.device();
        let texture = |format, width, height| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("lent plane"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let (luma, chroma) = self
            .planes
            .entry(buffer.surface().addr())
            .or_insert_with(|| {
                (
                    texture(wgpu::TextureFormat::R8Unorm, size.width, size.height),
                    texture(
                        wgpu::TextureFormat::Rg8Unorm,
                        size.width / 2,
                        size.height / 2,
                    ),
                )
            });
        Ok(LentPlanes {
            luma: luma.create_view(&wgpu::TextureViewDescriptor::default()),
            chroma: chroma.create_view(&wgpu::TextureViewDescriptor::default()),
        })
    }

    fn drawn(&mut self) -> wgpu::SubmissionIndex {
        self.gpu.submit(std::iter::empty())
    }

    fn finished(
        &mut self,
        buffer: &LentBuffer,
        _mark: wgpu::SubmissionIndex,
    ) -> Result<(), (ErrorCode, String)> {
        self.finished += 1;
        self.order
            .push(format!("wait {}", buffer.surface().addr() - 1));
        let (luma, _) = &self.planes[&buffer.surface().addr()];
        let row = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let read = self.gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("lent luma"),
            size: u64::from(row * SIZE),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            luma.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            luma.size(),
        );
        let submitted = self.gpu.submit([encoder.finish()]);
        self.gpu
            .map_async(&read.slice(..), wgpu::MapMode::Read, |result| {
                result.expect("map");
            });
        self.gpu
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submitted),
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .map_err(|error| (ErrorCode::Alpha2Error, error.to_string()))?;
        let mapped = read.slice(..).get_mapped_range().expect("mapped");
        let middle = mapped[(SIZE / 2 * row + SIZE / 2) as usize];
        *self.luma.lock().expect("luma") = Some(middle);
        if let Some(after) = &self.after_finish {
            after(self.finished);
        }
        Ok(())
    }
}

type GpuTurn = alpha2_gpu::validation_log::TestTurn<std::sync::MutexGuard<'static, ()>>;

static GPU_TEST_LOCK: std::sync::LazyLock<std::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(()));
static SHARED_GPU: std::sync::OnceLock<Result<alpha2_gpu::GpuContext, String>> =
    std::sync::OnceLock::new();

fn gpu_renderer() -> Option<(GpuTurn, (alpha2_gpu::GpuContext, Renderer))> {
    let turn = GpuTurn::new(
        GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let gpu = alpha2_test_support::available!(
        alpha2_test_support::Capability::GpuRenderer,
        SHARED_GPU
            .get_or_init(|| {
                alpha2_gpu::validation_log::install_unless_off();
                pollster::block_on(alpha2_gpu::GpuContext::request_product())
                    .map_err(|error| format!("no GPU device: {error}"))
            })
            .clone()
    )?;
    let mut renderer = Renderer::new(gpu.clone());
    renderer.register_builtins().expect("built-in effects");
    Some((turn, (gpu, renderer)))
}

struct Lending {
    frames: Vec<(u64, u8)>,
    result: Result<(), ExportError>,
    lends: usize,
    returned: usize,
    calls: usize,
    finished: usize,
    overlapped: u64,
    order: String,
    reports: Vec<(u64, u64, usize)>,
}

struct Scripted<'a> {
    sources: &'a mut dyn SourceFrames,
    order: Order,
    missing: Option<u64>,
    fails_at: Option<u64>,
    held_once_read: u64,
}

impl SourceFrames for Scripted<'_> {
    fn frame(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError> {
        if self.missing == Some(index) {
            self.missing = None;
            return Ok(None);
        }
        if self.fails_at == Some(index) {
            return Err(SourceError::Unusable("broken".into()));
        }
        self.order.push(format!("decode {index}"));
        self.sources.frame(need, index, cancel)
    }

    fn following(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError> {
        self.sources.following(need, index, cancel)
    }

    fn release_finished(&mut self, time: MediaTime) {
        self.sources.release_finished(time);
    }

    fn held_bytes(&self) -> u64 {
        if self.order.count("decode") > 0 {
            self.held_once_read
        } else {
            0
        }
    }
}

struct LendingHost<'a> {
    order: Order,
    run: &'a LendingRun,
    budget: &'a FrameBudget,
    cancel: &'a CancelToken,
    turn: usize,
    held_after: Option<u64>,
    encoded: u64,
    reports: Vec<(u64, u64, usize)>,
}

impl ExportHost for LendingHost<'_> {
    fn held(&self) -> bool {
        !self.run.overlaps || self.held_after.is_some_and(|after| after == self.encoded)
    }

    fn wait_while_held(&mut self) {
        self.order.push("hold");
        self.held_after = None;
        self.turn += 1;
        if self.run.cancel_at_turn == Some(self.turn) {
            self.cancel.cancel();
        }
    }

    fn report(&mut self, done: u64, total: u64) {
        self.encoded = done;
        self.reports.push((done, total, self.order.count("encode")));
        if self.run.halve_after == Some(done) {
            self.budget.halve();
        }
        if self.run.cancel_after == Some(done) {
            self.cancel.cancel();
        }
    }

    fn waiting(&mut self) {
        self.order.push("waiting");
    }
}

const ROOMY: u64 = 1 << 30;

#[derive(Default)]
struct LendingRun {
    frames: i64,
    lend: bool,
    refuse_at: Option<usize>,
    missing_once: Option<u64>,
    cancel_at_turn: Option<usize>,
    overlaps: bool,
    budget: Option<u64>,
    held_once_read: u64,
    halve_after: Option<u64>,
    hold_after: Option<u64>,
    cancel_after: Option<u64>,
    fails_at: Option<u64>,
    after_finish: Option<Box<dyn Fn(usize)>>,
    full_after: Option<usize>,
}

fn export_lending(
    (gpu, renderer): &(alpha2_gpu::GpuContext, Renderer),
    mut run: LendingRun,
) -> Lending {
    let order = Order::default();
    let snapshot = project(0, run.frames);
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    let mut scripted = Scripted {
        sources: &mut sources,
        order: order.clone(),
        missing: run.missing_once,
        fails_at: run.fails_at,
        held_once_read: run.held_once_read,
    };
    let luma = Arc::new(std::sync::Mutex::new(None));
    let mut sink = LendingSink {
        order: order.clone(),
        frames: Collect::default(),
        next: 0,
        lends: 0,
        returned: Arc::default(),
        luma: Arc::clone(&luma),
        full_after: run.full_after,
        waits: 0,
    };
    let mut targets = Targets {
        order: order.clone(),
        gpu: gpu.clone(),
        planes: HashMap::new(),
        calls: 0,
        refuse_at: run.refuse_at,
        finished: 0,
        after_finish: run.after_finish.take(),
        luma,
    };
    let cancel = CancelToken::default();
    let budget = FrameBudget::new(run.budget.unwrap_or(ROOMY));
    let mut host = LendingHost {
        order: order.clone(),
        run: &run,
        budget: &budget,
        cancel: &cancel,
        turn: 0,
        held_after: run.hold_after,
        encoded: 0,
        reports: Vec::new(),
    };
    let result = export_video(
        &snapshot,
        &mut exporter,
        (
            ExportRenderer::Gpu(renderer),
            run.lend.then_some(&mut targets as &mut dyn EncoderTargets),
        ),
        &mut TextTextures::new(),
        &mut scripted,
        &mut sink,
        (&budget, &cancel),
        &mut host,
    );
    Lending {
        frames: sink.frames.0,
        overlapped: result.as_ref().map_or(0, |video| video.frames_overlapped),
        order: order.text(),
        reports: host.reports,
        result: result.map(drop),
        lends: sink.lends,
        returned: sink.returned.load(std::sync::atomic::Ordering::SeqCst),
        calls: targets.calls,
        finished: targets.finished,
    }
}

#[test]
fn frames_drawn_into_lent_buffers_match_the_readback_path() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let read = export_lending(
        &gpu,
        LendingRun {
            frames: 8,
            ..LendingRun::default()
        },
    );
    let lent = export_lending(
        &gpu,
        LendingRun {
            frames: 8,
            lend: true,
            ..LendingRun::default()
        },
    );
    read.result.expect("readback export");
    lent.result.expect("lending export");
    assert_eq!(read.frames.len(), 8);
    assert_eq!(read.lends, 0);
    assert_eq!((lent.lends, lent.finished, lent.returned), (8, 8, 0));
    for ((index, expected), (lent_index, seen)) in read.frames.iter().zip(&lent.frames) {
        assert_eq!(index, lent_index);
        assert!(
            expected.abs_diff(*seen) <= 1,
            "frame {index}: {expected} read back, {seen} lent"
        );
    }
}

#[test]
fn a_refused_buffer_turns_lending_off_and_its_frame_is_read_back() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let read = export_lending(
        &gpu,
        LendingRun {
            frames: 8,
            ..LendingRun::default()
        },
    );
    let lent = export_lending(
        &gpu,
        LendingRun {
            frames: 8,
            lend: true,
            refuse_at: Some(2),
            ..LendingRun::default()
        },
    );
    lent.result.expect("export");
    assert_eq!(
        (lent.lends, lent.calls, lent.finished, lent.returned),
        (3, 3, 2, 1)
    );
    assert_eq!(lent.frames.len(), 8);
    for ((index, expected), (lent_index, seen)) in read.frames.iter().zip(&lent.frames) {
        assert_eq!(index, lent_index);
        assert!(expected.abs_diff(*seen) <= 1, "frame {index}");
    }
}

#[test]
fn a_waiting_turn_keeps_its_buffer_and_a_cancel_gives_it_back() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let waited = export_lending(
        &gpu,
        LendingRun {
            frames: 6,
            lend: true,
            missing_once: Some(3),
            ..LendingRun::default()
        },
    );
    waited.result.expect("export");
    assert_eq!(waited.frames.len(), 6);
    assert_eq!((waited.lends, waited.returned, waited.finished), (6, 0, 6));
    assert_eq!(waited.calls, 7, "the waiting turn and its retry both drew");
    let cancelled = export_lending(
        &gpu,
        LendingRun {
            frames: 6,
            lend: true,
            missing_once: Some(3),
            cancel_at_turn: Some(5),
            ..LendingRun::default()
        },
    );
    assert!(
        matches!(cancelled.result, Err(ExportError::Cancelled)),
        "{:?}",
        cancelled.result
    );
    assert_eq!((cancelled.lends, cancelled.returned), (4, 1));
}

fn same_frames(expected: &Lending, seen: &Lending) {
    assert_eq!(expected.frames.len(), seen.frames.len());
    for ((index, expected), (seen_index, seen)) in expected.frames.iter().zip(&seen.frames) {
        assert_eq!(index, seen_index);
        assert!(
            expected.abs_diff(*seen) <= 1,
            "frame {index}: {expected} and {seen}"
        );
    }
}

fn overlapping(frames: i64, lend: bool) -> LendingRun {
    LendingRun {
        frames,
        lend,
        overlaps: true,
        ..LendingRun::default()
    }
}

#[test]
fn one_frame_in_flight_draws_the_same_frames_in_another_order() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let read = export_lending(
        &gpu,
        LendingRun {
            frames: 8,
            ..LendingRun::default()
        },
    );
    let low = export_lending(
        &gpu,
        LendingRun {
            budget: Some(super::super::budget::MIN_FRAME_BYTES),
            held_once_read: super::super::budget::MIN_FRAME_BYTES,
            ..overlapping(8, true)
        },
    );
    let roomy = export_lending(&gpu, overlapping(8, true));
    for (run, overlapped, order) in [
        (
            &low,
            0,
            "decode 0, wait 0, encode 0, decode 1, wait 1, encode 1, decode 2",
        ),
        (
            &roomy,
            7,
            "decode 0, decode 1, wait 0, encode 0, decode 2, wait 1, encode 1",
        ),
    ] {
        assert!(run.result.is_ok(), "{:?}", run.result);
        assert!(run.order.starts_with(order), "{}", run.order);
        assert!(run.order.ends_with("wait 7, encode 7"), "{}", run.order);
        assert_eq!(run.overlapped, overlapped);
        assert_eq!((run.lends, run.finished, run.returned), (8, 8, 0));
        same_frames(&read, run);
    }
}

#[test]
fn a_readback_export_overlaps_the_same_way() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let one_at_a_time = export_lending(
        &gpu,
        LendingRun {
            frames: 4,
            ..LendingRun::default()
        },
    );
    let overlapped = export_lending(&gpu, overlapping(4, false));
    assert!(overlapped.result.is_ok(), "{:?}", overlapped.result);
    assert_eq!(
        overlapped.order,
        "decode 0, decode 1, encode 0, decode 2, encode 1, decode 3, encode 2, encode 3"
    );
    assert_eq!(overlapped.overlapped, 3);
    assert_eq!(one_at_a_time.frames, overlapped.frames);
}

#[test]
fn a_halved_budget_goes_back_to_one_frame_at_a_time() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let run = export_lending(
        &gpu,
        LendingRun {
            budget: Some(2 * super::super::budget::MIN_FRAME_BYTES),
            held_once_read: super::super::budget::MIN_FRAME_BYTES,
            halve_after: Some(2),
            ..overlapping(6, true)
        },
    );
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(
        run.order,
        "decode 0, decode 1, wait 0, encode 0, decode 2, wait 1, encode 1, wait 2, encode 2, \
         decode 3, wait 3, encode 3, decode 4, wait 4, encode 4, decode 5, wait 5, encode 5"
    );
    assert_eq!(run.overlapped, 2);
}

#[test]
fn a_hold_finishes_the_drawn_frame_first() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let run = export_lending(
        &gpu,
        LendingRun {
            hold_after: Some(2),
            ..overlapping(5, true)
        },
    );
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(
        run.order,
        "decode 0, decode 1, wait 0, encode 0, decode 2, wait 1, encode 1, wait 2, encode 2, \
         settle, hold, decode 3, decode 4, wait 3, encode 3, wait 4, encode 4"
    );
}

#[test]
fn a_full_sink_gets_the_drawn_frame_and_no_other_until_the_sound_comes() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let run = export_lending(
        &gpu,
        LendingRun {
            full_after: Some(2),
            ..overlapping(5, true)
        },
    );
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(
        run.order,
        "decode 0, decode 1, wait 0, encode 0, decode 2, wait 1, encode 1, wait 2, encode 2, \
         sound, waiting, sound, waiting, decode 3, decode 4, wait 3, encode 3, wait 4, encode 4"
    );
}

#[test]
fn a_refused_target_mid_export_keeps_the_order() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let read = export_lending(&gpu, overlapping(5, false));
    let run = export_lending(
        &gpu,
        LendingRun {
            refuse_at: Some(2),
            ..overlapping(5, true)
        },
    );
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(
        run.order,
        "decode 0, decode 1, wait 0, encode 0, decode 2, wait 1, encode 1, decode 3, encode 2, \
         decode 4, encode 3, encode 4"
    );
    assert_eq!((run.lends, run.finished, run.returned), (3, 2, 1));
    same_frames(&read, &run);
}

#[test]
fn progress_counts_encoded_frames() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    for lend in [true, false] {
        let run = export_lending(&gpu, overlapping(4, lend));
        assert_eq!(run.reports, [(1, 4, 1), (2, 4, 2), (3, 4, 3), (4, 4, 4)]);
    }
}

#[test]
fn a_failure_with_a_frame_in_flight_drops_it() {
    let Some((_turn, gpu)) = gpu_renderer() else {
        return;
    };
    let failed = export_lending(
        &gpu,
        LendingRun {
            fails_at: Some(3),
            ..overlapping(6, true)
        },
    );
    assert!(
        matches!(failed.result, Err(ExportError::Source { .. })),
        "{:?}",
        failed.result
    );
    let cancelled = export_lending(
        &gpu,
        LendingRun {
            cancel_after: Some(2),
            ..overlapping(6, true)
        },
    );
    assert!(
        matches!(cancelled.result, Err(ExportError::Cancelled)),
        "{:?}",
        cancelled.result
    );
    for run in [&failed, &cancelled] {
        assert!(run.order.ends_with("wait 1, encode 1"), "{}", run.order);
        assert_eq!((run.lends, run.finished, run.returned), (3, 2, 1));
        assert_eq!(run.reports.len(), 2);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_device_lost_after_the_last_lent_frame_fails_the_export_at_its_end() {
    let _turn = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let opened = pollster::block_on(alpha2_gpu::GpuContext::adapters_by_preference_on(
        wgpu::Backends::VULKAN,
    ))
    .into_iter()
    .find_map(|(_, adapter)| alpha2_gpu::lossy::lossy_vulkan(adapter));
    let Some((gpu, switch)) = alpha2_test_support::available!(
        alpha2_test_support::Capability::Vulkan,
        opened.ok_or("no Vulkan 1.2 device")
    ) else {
        return;
    };
    let mut renderer = Renderer::new(gpu.clone());
    renderer.register_builtins().expect("built-in effects");
    let gpu = (gpu, renderer);
    let run = |lost_after| {
        let switch = switch.clone();
        export_lending(
            &gpu,
            LendingRun {
                frames: 4,
                lend: true,
                after_finish: Some(Box::new(move |finished| {
                    if finished == lost_after {
                        switch.lose_now();
                    }
                })),
                ..LendingRun::default()
            },
        )
    };
    run(usize::MAX)
        .result
        .expect("control: a device that stays");
    let lost = run(4);
    assert_eq!(lost.frames.len(), 4);
    assert!(
        matches!(&lost.result, Err(ExportError::Engine(error)) if error.code() == ErrorCode::GpuDeviceLost),
        "{:?}",
        lost.result
    );
}

fn slowed(interpolation: alpha2_model::FrameInterpolation) -> EngineProject {
    let mut slowed = project(0, 12).project().clone();
    slowed.settings.blend_space = alpha2_model::BlendSpace::SrgbEncoded;
    let clip = &mut slowed.timeline.tracks[0].clips[0];
    clip.source_range =
        TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(16_000)).expect("range");
    clip.frame_interpolation = interpolation;
    EngineProject::new(slowed).expect("project")
}

#[test]
fn a_slowed_mixing_clip_exports_the_weighted_sum_of_its_frames() {
    let lumas = |interpolation| {
        export_of(&slowed(interpolation), reader)
            .into_iter()
            .map(|(_, luma)| i32::from(luma))
            .collect::<Vec<_>>()
    };
    let held = lumas(alpha2_model::FrameInterpolation::Hold);
    let mixed = lumas(alpha2_model::FrameInterpolation::Mix);
    assert_eq!((held.len(), mixed.len()), (12, 12));
    for (index, (held, mixed)) in (0..).zip(held.iter().zip(&mixed)) {
        assert!(
            (held - (16 + 6 * (index / 3))).abs() <= 1,
            "held frame {index}: {held}"
        );
        assert!(
            (mixed - (16 + 2 * index)).abs() <= 1,
            "mixed frame {index}: {mixed}"
        );
    }
}

fn vfr_cursor() -> StreamSources<impl FnMut(&SourceId) -> Result<SourceStream, SourceError> + use<>>
{
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/vfr.mp4");
    StreamSources::new(move |_: &SourceId| Ok(SourceStream::Video(Box::new(corpus_stream(&path)))))
}

fn vfr_need(ticks: i64, following: bool) -> FrameNeed {
    FrameNeed {
        reader: None,
        clip_id: ClipId::new("c").expect("id"),
        source_id: SourceId::new("v").expect("id"),
        media_time: MediaTime::from_ticks(ticks),
        following,
        reduction: 1,
        covers: false,
    }
}

fn shown_at(sources: &mut dyn SourceFrames, ticks: i64) -> i64 {
    sources
        .frame(&vfr_need(ticks, false), 0, &CancelToken::default())
        .expect("decodes")
        .expect("a frame")
        .pts()
        .ticks()
}

fn pair_at(sources: &mut dyn SourceFrames, ticks: i64) -> (i64, Option<i64>) {
    let need = vfr_need(ticks, true);
    let cancel = CancelToken::default();
    let shown = sources
        .frame(&need, 0, &cancel)
        .expect("decodes")
        .expect("a frame");
    let after = sources.following(&need, 0, &cancel).expect("decodes");
    (shown.pts().ticks(), after.map(|frame| frame.pts().ticks()))
}

#[test]
fn a_stream_cursor_answers_the_frame_after_the_one_it_shows() {
    let mut sources = vfr_cursor();
    let pairs = [
        0, 2_000, 4_000, 6_000, 12_000, 20_000, 24_000, 30_000, 40_000, 43_000,
    ]
    .map(|ticks| pair_at(&mut sources, ticks));
    assert_eq!(
        pairs,
        [
            (0, Some(4_000)),
            (0, Some(4_000)),
            (4_000, Some(12_000)),
            (4_000, Some(12_000)),
            (12_000, Some(24_000)),
            (12_000, Some(24_000)),
            (24_000, Some(40_000)),
            (24_000, Some(40_000)),
            (40_000, None),
            (40_000, None),
        ]
    );

    let mut sources = vfr_cursor();
    assert_eq!(pair_at(&mut sources, 0), (0, Some(4_000)));
    assert_eq!(shown_at(&mut sources, 2_000), 0);
    assert_eq!(shown_at(&mut sources, 4_000), 4_000);
    assert_eq!(shown_at(&mut sources, 12_000), 12_000);
    assert_eq!(pair_at(&mut sources, 24_000), (24_000, Some(40_000)));
}

struct SeekCounted(Frames, Arc<std::sync::atomic::AtomicUsize>);

impl ContainerReader for SeekCounted {
    fn tracks(&self) -> &[TrackInfo] {
        self.0.tracks()
    }

    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.seek(track, pts)
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        self.0.next_packet(track)
    }
}

type BoxedOpener = Box<dyn FnMut(&SourceId) -> Result<SourceStream, SourceError>>;

fn noting_opener(
    name: &'static str,
    opened: &std::rc::Rc<std::cell::RefCell<Vec<(&'static str, String)>>>,
    seeks: &Arc<std::sync::atomic::AtomicUsize>,
) -> BoxedOpener {
    let (opened, seeks) = (std::rc::Rc::clone(opened), Arc::clone(seeks));
    Box::new(move |source: &SourceId| {
        opened.borrow_mut().push((name, source.as_str().to_owned()));
        VideoStream::open(
            Box::new(SeekCounted(frames(30, 0, 60), Arc::clone(&seeks))),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    })
}

fn need_of(source: &str, frame: i64) -> FrameNeed {
    FrameNeed {
        reader: None,
        clip_id: ClipId::new(format!("clip-{source}")).expect("id"),
        source_id: SourceId::new(source).expect("id"),
        media_time: MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30),
        following: false,
        reduction: 1,
        covers: false,
    }
}

fn shown_frame(sources: &mut StreamSources<BoxedOpener>, source: &str, frame: i64) -> MediaTime {
    match sources
        .frame(
            &need_of(source, frame),
            u64::try_from(frame).expect("frame"),
            &CancelToken::default(),
        )
        .expect("decodes")
    {
        Some(shown) => shown.pts(),
        None => panic!("no frame"),
    }
}

fn source_set(ids: &[&str]) -> HashSet<SourceId> {
    ids.iter()
        .map(|id| SourceId::new(*id).expect("id"))
        .collect()
}

#[test]
fn forgetting_a_source_closes_its_cursors_and_keeps_the_others() {
    let opened = std::rc::Rc::default();
    let seeks = Arc::default();
    let mut sources = StreamSources::new(noting_opener("first", &opened, &seeks));
    for frame in 0..2 {
        shown_frame(&mut sources, "a", frame);
        shown_frame(&mut sources, "b", frame);
    }
    assert_eq!(sources.open_streams(), 2);
    let seeks_before = seeks.load(std::sync::atomic::Ordering::Relaxed);

    sources.forget(&source_set(&["a"]));
    assert_eq!(sources.open_streams(), 1);
    assert_eq!(
        shown_frame(&mut sources, "b", 2),
        MediaTime::from_ticks(2 * alpha2_time::TICKS_PER_SECOND / 30)
    );
    assert_eq!(
        seeks.load(std::sync::atomic::Ordering::Relaxed),
        seeks_before,
        "the kept cursor went on without a seek"
    );
    assert_eq!(opened.borrow().len(), 2);
    assert_eq!(
        shown_frame(&mut sources, "a", 2),
        MediaTime::from_ticks(2 * alpha2_time::TICKS_PER_SECOND / 30)
    );
    assert_eq!(
        opened.borrow().last(),
        Some(&("first", "a".to_owned())),
        "the forgotten source opened again"
    );
}

#[test]
fn a_new_opener_serves_the_sources_opened_after_it() {
    let opened = std::rc::Rc::default();
    let seeks = Arc::default();
    let mut sources = StreamSources::new(noting_opener("first", &opened, &seeks));
    shown_frame(&mut sources, "a", 0);
    shown_frame(&mut sources, "b", 0);
    sources.set_opener(noting_opener("second", &opened, &seeks));
    sources.forget(&source_set(&["a"]));
    shown_frame(&mut sources, "a", 1);
    shown_frame(&mut sources, "b", 1);
    shown_frame(&mut sources, "c", 1);
    assert_eq!(
        *opened.borrow(),
        [
            ("first", "a".to_owned()),
            ("first", "b".to_owned()),
            ("second", "a".to_owned()),
            ("second", "c".to_owned()),
        ]
    );
}

#[test]
fn cursors_of_reads_that_are_gone_close() {
    let opened = std::rc::Rc::default();
    let seeks = Arc::default();
    let mut sources = StreamSources::new(noting_opener("first", &opened, &seeks));
    shown_frame(&mut sources, "a", 0);
    shown_frame(&mut sources, "b", 0);
    sources.retain_cursors(|(source, ..)| source.as_str() == "b");
    assert_eq!(sources.open_streams(), 1);
    shown_frame(&mut sources, "b", 1);
    assert_eq!(opened.borrow().len(), 2);
}

#[test]
fn releasing_sources_drops_their_frames_and_keeps_the_others() {
    let renderer = CpuRenderer::new(1);
    let opened = std::rc::Rc::default();
    let seeks = Arc::default();
    let mut sources = StreamSources::new(noting_opener("first", &opened, &seeks));
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    let needs = [need_of("a", 0), need_of("b", 0)];
    cache
        .fill(
            ExportRenderer::Cpu(&renderer),
            RenderSize::new(SIZE, SIZE).expect("size"),
            alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
            (0, &needs),
            &mut sources,
            &CancelToken::default(),
        )
        .expect("fill");
    cache.unpin();
    assert!(cache.holds("a", 0) && cache.holds("b", 0));
    cache.release_sources(&source_set(&["a"]));
    assert!(!cache.holds("a", 0));
    assert!(cache.holds("b", 0));
    cache.clear();
    assert!(!cache.holds("b", 0));
}

#[test]
fn a_layer_scaled_up_by_an_edit_is_prepared_again() {
    let renderer = CpuRenderer::new(1);
    let opened = std::rc::Rc::default();
    let seeks = Arc::default();
    let mut sources = StreamSources::new(noting_opener("first", &opened, &seeks));
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    let mut stored = |reduction| {
        let need = FrameNeed {
            reduction,
            covers: false,
            ..need_of("a", 0)
        };
        cache
            .fill(
                ExportRenderer::Cpu(&renderer),
                RenderSize::new(SIZE, SIZE).expect("size"),
                alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
                (0, &[need]),
                &mut sources,
                &CancelToken::default(),
            )
            .expect("fill");
        cache.unpin();
        cache
            .provider()
            .texture_for(&SourceId::new("a").expect("id"), MediaTime::ZERO)
            .and_then(alpha2_render::SourceView::cpu_source)
            .expect("a CPU picture")
            .settled(&renderer)
            .retained_bytes()
    };
    let full = u64::from(SIZE * SIZE) * 8;
    assert_eq!(stored(4), full / 16);
    assert_eq!(stored(8), full / 16, "a picture larger than needed is kept");
    assert_eq!(stored(2), full / 4);
    assert_eq!(stored(1), full);
}

struct Gops {
    tracks: Vec<TrackInfo>,
    decode_order: Vec<i64>,
    gop: i64,
    next: usize,
}

impl Gops {
    fn boxed(count: i64, gop: i64, b_frames: bool) -> Box<dyn ContainerReader> {
        let mut decode_order = (0..count).collect::<Vec<_>>();
        if b_frames {
            for start in (0..count).step_by(usize::try_from(gop).expect("gop")) {
                let mut pair = start + 1;
                while pair + 1 < (start + gop).min(count) {
                    decode_order.swap(
                        usize::try_from(pair).expect("index"),
                        usize::try_from(pair + 1).expect("index"),
                    );
                    pair += 2;
                }
            }
        }
        Box::new(Self {
            tracks: frames(30, 0, count).tracks,
            decode_order,
            gop,
            next: 0,
        })
    }
}

impl ContainerReader for Gops {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn seek(&mut self, _track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        let last = i64::try_from(self.decode_order.len()).expect("count") - 1;
        let keyframe = pts.clamp(0, last) / self.gop * self.gop;
        self.next = usize::try_from(keyframe).expect("index");
        Ok(Some(keyframe))
    }

    fn keyframe_before(&self, _track: TrackId, pts: i64) -> Option<i64> {
        Some(pts.min(i64::try_from(self.decode_order.len()).ok()? - 1) / self.gop * self.gop)
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        let Some(&pts) = self.decode_order.get(self.next) else {
            return Ok(None);
        };
        let dts = i64::try_from(self.next).expect("index");
        self.next += 1;
        Ok(Some(Packet {
            track,
            pts,
            dts,
            duration: 1,
            keyframe: pts % self.gop == 0,
            data: Bytes::new(),
            discard: (0, 0),
            hidden: false,
            description: 0,
        }))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Seen {
    Submit(i64),
    Flush,
}

#[derive(Clone, Default)]
struct Watched {
    seen: Arc<std::sync::Mutex<Vec<Seen>>>,
    cancel_after: Arc<std::sync::Mutex<Option<(usize, CancelToken)>>>,
}

impl Watched {
    fn cancel_after(&self, packets: usize) -> CancelToken {
        let cancel = CancelToken::default();
        *self.cancel_after.lock().expect("lock") = Some((packets, cancel.clone()));
        cancel
    }

    fn take_seen(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.seen.lock().expect("lock"))
    }

    fn sources(
        &self,
        count: i64,
        gop: i64,
        b_frames: bool,
    ) -> StreamSources<impl FnMut(&SourceId) -> Result<SourceStream, SourceError> + use<>> {
        let backends = self.clone();
        StreamSources::new(move |_: &SourceId| {
            VideoStream::open(
                Gops::boxed(count, gop, b_frames),
                0,
                Arc::new(backends.clone()),
                StreamOptions::default(),
            )
            .map(|stream| SourceStream::Video(Box::new(stream)))
            .map_err(SourceError::from)
        })
    }
}

struct WatchedSession(Session, Watched);

impl VideoDecodeBackend for WatchedSession {
    fn kind(&self) -> BackendKind {
        self.0.kind()
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.1
            .seen
            .lock()
            .expect("lock")
            .push(Seen::Submit(packet.pts));
        let mut cancel_after = self.1.cancel_after.lock().expect("lock");
        if let Some((left, cancel)) = cancel_after.as_mut() {
            *left = left.saturating_sub(1);
            if *left == 0 {
                cancel.cancel();
                *cancel_after = None;
            }
        }
        self.0.submit(packet)
    }

    fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
        self.0.receive(wait)
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.0.finish_input()
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.1.seen.lock().expect("lock").push(Seen::Flush);
        self.0.flush()
    }
}

impl VideoBackends for Watched {
    fn open(
        &self,
        _track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        if kind == BackendKind::Hardware {
            return Err(BackendError::Unsupported("software only".into()));
        }
        Ok(Box::new(WatchedSession(
            Session(VecDeque::new(), false, false),
            self.clone(),
        )))
    }
}

fn frame_time(frames: i64) -> MediaTime {
    MediaTime::from_ticks(frames * alpha2_time::TICKS_PER_SECOND / 30)
}

fn answered<F>(
    sources: &mut StreamSources<F>,
    time: MediaTime,
    cancel: &CancelToken,
) -> Result<i64, SourceError>
where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    let need = FrameNeed {
        reader: None,
        clip_id: ClipId::new("c").expect("id"),
        source_id: SourceId::new("v").expect("id"),
        media_time: time,
        following: false,
        reduction: 1,
        covers: false,
    };
    match sources.frame(&need, 0, cancel)? {
        Some(SourceFrame::Cpu(frame)) => Ok(frame.pts.ticks() * 30 / alpha2_time::TICKS_PER_SECOND),
        other => panic!("{other:?}"),
    }
}

fn submitted(seen: &[Seen]) -> Vec<i64> {
    seen.iter()
        .filter_map(|seen| match seen {
            Seen::Submit(pts) => Some(*pts),
            Seen::Flush => None,
        })
        .collect()
}

#[test]
fn a_request_after_a_cancelled_one_continues_when_it_is_ahead() {
    let watched = Watched::default();
    let mut sources = watched.sources(90, 30, false);
    let cancel = watched.cancel_after(12);
    answered(&mut sources, frame_time(20), &cancel).expect_err("cancelled");
    let before = submitted(&watched.take_seen());
    let last_before = *before.last().expect("packets");
    assert_eq!(
        answered(&mut sources, frame_time(25), &CancelToken::default()),
        Ok(25)
    );
    let seen = watched.take_seen();
    assert!(!seen.contains(&Seen::Flush), "{seen:?}");
    let after = submitted(&seen);
    assert_eq!(
        after.first(),
        Some(&(last_before + 1)),
        "{before:?} then {after:?}"
    );
    assert!(
        after.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{after:?}"
    );
    assert!(after.last().is_some_and(|last| *last <= 27), "{after:?}");
}

#[test]
fn a_request_behind_a_cancelled_one_seeks() {
    let watched = Watched::default();
    let mut sources = watched.sources(90, 30, false);
    let cancel = watched.cancel_after(15);
    answered(&mut sources, frame_time(20), &cancel).expect_err("cancelled");
    watched.take_seen();
    assert_eq!(
        answered(&mut sources, frame_time(5), &CancelToken::default()),
        Ok(5)
    );
    assert_eq!(watched.take_seen().first(), Some(&Seen::Flush));
}

#[test]
fn a_cancel_before_any_frame_leaves_the_cursor_empty() {
    let watched = Watched::default();
    let mut sources = watched.sources(90, 30, false);
    let cancel = watched.cancel_after(1);
    answered(&mut sources, frame_time(20), &cancel).expect_err("cancelled");
    watched.take_seen();
    assert_eq!(
        answered(&mut sources, frame_time(21), &CancelToken::default()),
        Ok(21)
    );
    let seen = watched.take_seen();
    assert_eq!(seen.first(), Some(&Seen::Flush), "{seen:?}");
    assert_eq!(submitted(&seen).first(), Some(&0), "{seen:?}");
}

#[test]
fn the_frame_answered_after_a_cancel_is_the_frame_a_fresh_seek_answers() {
    const FRAMES: i64 = 150;
    const GOP: i64 = 12;
    let watched = Watched::default();
    let mut sources = watched.sources(FRAMES, GOP, true);
    let fresh = |time: MediaTime| {
        let mut sources = Watched::default().sources(FRAMES, GOP, true);
        answered(&mut sources, time, &CancelToken::default()).expect("decodes")
    };
    let mut state = 0x9e37_79b9_u64;
    let mut next = |below: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        i64::try_from(state % below).expect("small")
    };
    let frame_ticks = alpha2_time::TICKS_PER_SECOND / 30;
    let mut continued = 0;
    for _ in 0..1_000 {
        let first = MediaTime::from_ticks(
            next(u64::try_from(FRAMES).expect("count")) * frame_ticks
                + next(u64::try_from(frame_ticks).expect("ticks")),
        );
        let packets = usize::try_from(next(40) + 1).expect("small");
        let cancel = watched.cancel_after(packets);
        let cancelled = match answered(&mut sources, first, &cancel) {
            Ok(frame) => {
                assert_eq!(frame, fresh(first), "uncancelled at {first:?}");
                false
            }
            Err(_) => true,
        };
        *watched.cancel_after.lock().expect("lock") = None;
        watched.take_seen();
        let then = MediaTime::from_ticks(
            first.ticks()
                + (next(30) - 10) * frame_ticks
                + next(u64::try_from(frame_ticks).expect("ticks")),
        );
        let frame = answered(&mut sources, then, &CancelToken::default()).expect("decodes");
        if cancelled && !watched.take_seen().contains(&Seen::Flush) {
            continued += 1;
        }
        assert_eq!(
            frame,
            fresh(then),
            "after a cancel at {first:?} by {packets} packets, at {then:?}"
        );
    }
    assert!(
        continued > 50,
        "{continued} requests after a cancel went on without a seek"
    );
}

fn v_need(time: MediaTime) -> FrameNeed {
    FrameNeed {
        reader: None,
        clip_id: ClipId::new("c").expect("id"),
        source_id: SourceId::new("v").expect("id"),
        media_time: time,
        following: false,
        reduction: 1,
        covers: false,
    }
}

fn frame_number(frame: &SourceFrame) -> i64 {
    frame.pts().ticks() * 30 / alpha2_time::TICKS_PER_SECOND
}

type Shown = (i64, Range<i64>);

fn answered_passing<F>(
    sources: &mut StreamSources<F>,
    time: MediaTime,
    cancel: &CancelToken,
) -> (Result<i64, SourceError>, Vec<Shown>)
where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    let mut passed = Vec::new();
    let answer = sources
        .frame_passing(&v_need(time), 0, cancel, &mut |frame| {
            passed.push((frame_number(&frame.frame), frame.shown));
        })
        .map(|frame| frame.as_ref().map(frame_number).expect("a frame"));
    (answer, passed)
}

#[test]
fn frames_passed_are_offered_in_order_and_the_answer_is_unchanged() {
    const FRAMES: i64 = 90;
    const GOP: i64 = 30;
    let fresh = |ticks: i64| {
        let mut sources = Watched::default().sources(FRAMES, GOP, true);
        answered(
            &mut sources,
            MediaTime::from_ticks(ticks),
            &CancelToken::default(),
        )
        .expect("decodes")
    };
    let watched = Watched::default();
    let mut sources = watched.sources(FRAMES, GOP, true);
    let (answer, seeking) = answered_passing(&mut sources, frame_time(56), &CancelToken::default());
    assert_eq!(answer, Ok(fresh(frame_time(56).ticks())));
    assert_eq!(
        seeking.iter().map(|(frame, _)| *frame).collect::<Vec<_>>(),
        (30..56).collect::<Vec<_>>()
    );
    let cancel = watched.cancel_after(4);
    let (cancelled, before_cancel) = answered_passing(&mut sources, frame_time(70), &cancel);
    cancelled.expect_err("cancelled");
    let (answer, going_on) =
        answered_passing(&mut sources, frame_time(75), &CancelToken::default());
    assert_eq!(answer, Ok(fresh(frame_time(75).ticks())));
    let continued = before_cancel
        .iter()
        .chain(&going_on)
        .map(|(frame, _)| *frame)
        .collect::<Vec<_>>();
    assert_eq!(continued.first(), Some(&57), "{continued:?}");
    assert!(
        continued.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{continued:?}"
    );
    assert_eq!(continued.last(), Some(&74), "{continued:?}");
    for (frame, shown) in seeking.iter().chain(&before_cancel).chain(&going_on) {
        assert!(!shown.is_empty(), "{frame}: {shown:?}");
        assert_eq!(fresh(shown.start), *frame, "{shown:?}");
        assert_eq!(fresh(shown.end - 1), *frame, "{shown:?}");
        assert_ne!(fresh(shown.end), *frame, "{shown:?}");
    }
}

fn fill_at<F>(
    cache: &mut SourceFrameCache,
    renderer: &CpuRenderer,
    sources: &mut StreamSources<F>,
    time: MediaTime,
) where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    cache
        .fill(
            ExportRenderer::Cpu(renderer),
            RenderSize::new(SIZE, SIZE).expect("size"),
            alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
            (0, &[v_need(time)]),
            sources,
            &CancelToken::default(),
        )
        .expect("fill");
    cache.unpin();
}

fn generation_at(cache: &SourceFrameCache, ticks: i64) -> Option<u64> {
    match &cache.store {
        Store::Cpu(store) => store.generation("v", ticks),
        Store::Gpu(store) => store.generation("v", ticks),
    }
}

#[test]
fn the_kept_frames_stay_within_their_share() {
    let renderer = CpuRenderer::new(1);
    let watched = Watched::default();
    let mut sources = watched.sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    cache.keep_passed(u64::MAX);
    fill_at(&mut cache, &renderer, &mut sources, frame_time(29));
    let frame_bytes = cache.passed_bytes() / 29;
    assert!(frame_bytes > 0);

    let mut sources = watched.sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    cache.keep_passed(4 * frame_bytes);
    fill_at(&mut cache, &renderer, &mut sources, frame_time(28));
    assert!(cache.passed_bytes() <= 4 * frame_bytes);
    let kept = (0..28)
        .filter(|frame| {
            cache
                .passed
                .kept
                .iter()
                .any(|kept| kept.shown.contains(&frame_time(*frame).ticks()))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kept,
        (24..28).collect::<Vec<_>>(),
        "the nearest the target are kept"
    );
    watched.take_seen();
    for frame in (24..28).rev() {
        let time = MediaTime::from_ticks(frame_time(frame).ticks() + 7);
        let kept = cache
            .passed
            .kept
            .iter()
            .find(|kept| kept.shown.contains(&time.ticks()))
            .map(|kept| kept.shown.start)
            .expect("kept");
        fill_at(&mut cache, &renderer, &mut sources, time);
        let answer = generation_at(&cache, time.ticks());
        assert!(answer.is_some(), "frame {frame}");
        assert_eq!(answer, generation_at(&cache, kept), "frame {frame}");
    }
    assert_eq!(watched.take_seen(), Vec::new());
    fill_at(&mut cache, &renderer, &mut sources, frame_time(23));
    assert!(cache.passed_bytes() <= 4 * frame_bytes);
    assert_eq!(watched.take_seen().first(), Some(&Seen::Flush));
    cache.keep_passed(0);
    assert_eq!(cache.passed_bytes(), 0);
    assert!(!cache.holds("v", frame_time(22).ticks()));
}

#[test]
fn a_backward_drag_inside_one_keyframe_interval_decodes_it_once() {
    let renderer = CpuRenderer::new(1);
    let watched = Watched::default();
    let mut sources = watched.sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    cache.keep_passed(1 << 23);
    let half_frame = alpha2_time::TICKS_PER_SECOND / 60;
    let mut time = frame_time(29).ticks();
    fill_at(
        &mut cache,
        &renderer,
        &mut sources,
        MediaTime::from_ticks(time),
    );
    let seek = submitted(&watched.take_seen());
    assert_eq!(seek.iter().min(), Some(&0), "{seek:?}");
    time -= half_frame;
    while time >= 0 {
        fill_at(
            &mut cache,
            &renderer,
            &mut sources,
            MediaTime::from_ticks(time),
        );
        time -= half_frame;
    }
    assert_eq!(watched.take_seen(), Vec::new());
}

#[test]
fn an_export_keeps_no_frame_passed_on_the_way() {
    let renderer = CpuRenderer::new(1);
    let watched = Watched::default();
    let mut sources = watched.sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    fill_at(&mut cache, &renderer, &mut sources, frame_time(28));
    assert_eq!(cache.passed_bytes(), 0);
    assert!(!cache.holds("v", frame_time(27).ticks()));
}

#[test]
fn a_request_behind_a_cancelled_seek_in_its_keyframe_interval_decodes_on() {
    let watched = Watched::default();
    let mut sources = watched.sources(150, 150, true);
    let cancel = watched.cancel_after(30);
    answered(&mut sources, frame_time(140), &cancel).expect_err("cancelled");
    watched.take_seen();
    let cancel = watched.cancel_after(30);
    answered(&mut sources, frame_time(139), &cancel).expect_err("cancelled");
    assert_eq!(
        answered(&mut sources, frame_time(138), &CancelToken::default()),
        Ok(138)
    );
    let seen = watched.take_seen();
    assert!(!seen.contains(&Seen::Flush), "{seen:?}");
    assert_eq!(
        answered(&mut sources, frame_time(100), &CancelToken::default()),
        Ok(100)
    );
    assert_eq!(watched.take_seen().first(), Some(&Seen::Flush));
}

#[test]
fn a_request_after_a_seek_cancelled_before_its_first_frame_decodes_on_in_its_interval() {
    let watched = Watched::default();
    let mut sources = watched.sources(90, 30, true);
    let cancel = watched.cancel_after(1);
    answered(&mut sources, frame_time(20), &cancel).expect_err("cancelled");
    watched.take_seen();
    assert_eq!(
        answered(&mut sources, frame_time(19), &CancelToken::default()),
        Ok(19)
    );
    let seen = watched.take_seen();
    assert!(!seen.contains(&Seen::Flush), "{seen:?}");
    assert!(!submitted(&seen).contains(&0), "{seen:?}");
}

fn packets_of_a_clip_at(speed: i64, gop: i64) -> (i64, i64) {
    const SHOWN: i64 = 30;
    const READ_AHEAD: i64 = 3;
    let watched = Watched::default();
    let mut sources = watched.sources(speed * SHOWN, gop, false);
    let mut enough = 0;
    for shown in 0..SHOWN {
        let frame = shown * speed;
        assert_eq!(
            answered(&mut sources, frame_time(frame), &CancelToken::default()),
            Ok(frame)
        );
        enough += (frame % gop + 1).min(speed) + READ_AHEAD;
    }
    let packets = submitted(&watched.take_seen()).len();
    (i64::try_from(packets).expect("packets"), enough)
}

#[test]
fn a_sped_up_clip_decodes_from_the_keyframe_nearest_each_frame() {
    for (speed, gop) in [
        (4, 30),
        (40, 1),
        (59, 1),
        (61, 1),
        (40, 30),
        (59, 30),
        (61, 30),
    ] {
        let (packets, enough) = packets_of_a_clip_at(speed, gop);
        assert!(
            packets <= enough,
            "{speed}x of {gop}: {packets} packets, not {enough}"
        );
    }
}

#[test]
fn export_error_preserves_engine_error_codes_in_source_chain() {
    for (engine_error, expected) in [
        (
            EngineError::Render(alpha2_render::RenderError::GpuDeviceLost),
            ErrorCode::GpuDeviceLost,
        ),
        (
            EngineError::Render(alpha2_render::RenderError::GpuTimeout),
            ErrorCode::GpuTimeout,
        ),
        (
            EngineError::Render(alpha2_render::RenderError::ExternalTextureSync(Some(
                alpha2_media::GpuFault::DeviceHung,
            ))),
            ErrorCode::GpuDeviceHung,
        ),
        (
            EngineError::Render(alpha2_render::RenderError::UnknownEffect),
            ErrorCode::EffectError,
        ),
    ] {
        let error = ExportError::Engine(engine_error);
        assert_eq!(ErrorCode::of(&error), Some(expected));
    }
}

struct MemoryCapable(Arc<std::sync::atomic::AtomicUsize>);

impl VideoBackends for MemoryCapable {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        Sessions(true).open(track, kind)
    }

    fn open_memory(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Sessions(false).open(track, kind)
    }
}

struct Refusing {
    answer: SurfaceImportError,
    imports_first: Option<DecodedVideoFrame>,
    asked: std::sync::atomic::AtomicUsize,
    fallbacks: std::sync::atomic::AtomicUsize,
}

impl Refusing {
    fn new(answer: SurfaceImportError) -> Self {
        Self {
            answer,
            imports_first: None,
            asked: std::sync::atomic::AtomicUsize::new(0),
            fallbacks: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.asked.load(std::sync::atomic::Ordering::Relaxed),
            self.fallbacks.load(std::sync::atomic::Ordering::Relaxed),
        )
    }
}

impl SurfaceImport for Refusing {
    fn prepare(
        &self,
        renderer: &Renderer,
        fit: SourceFit,
        color: ColorPolicy,
        _facts: &FrameFacts,
        _lease: &Arc<dyn SurfaceLease>,
    ) -> Result<GpuSource, SurfaceImportError> {
        let asked = self
            .asked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match &self.imports_first {
            Some(frame) if asked == 0 => {
                prepare_gpu(renderer, fit, color, frame).map_err(|message| {
                    SurfaceImportError::Failed {
                        fault: None,
                        message,
                    }
                })
            }
            _ => Err(self.answer.clone()),
        }
    }

    fn note_fallback(&self) {
        self.fallbacks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

fn refusing_sources(
    import: &Arc<Refusing>,
    memory_opens: &Arc<std::sync::atomic::AtomicUsize>,
) -> StreamSources<BoxedOpener> {
    let memory_opens = Arc::clone(memory_opens);
    let open: BoxedOpener = Box::new(move |_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(MemoryCapable(Arc::clone(&memory_opens))),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    StreamSources::new(open).with_surface_import(Arc::clone(import) as Arc<dyn SurfaceImport>)
}

fn export_on_gpu(
    renderer: &Renderer,
    sources: &mut dyn SourceFrames,
) -> (Result<(), ExportError>, Vec<(u64, u8)>) {
    let snapshot = project(0, 3);
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut sink = Collect::default();
    let result = export_video(
        &snapshot,
        &mut exporter,
        (ExportRenderer::Gpu(renderer), None),
        &mut TextTextures::new(),
        sources,
        &mut sink,
        (&FrameBudget::new(1 << 30), &CancelToken::default()),
        &mut (),
    );
    (result.map(drop), sink.0)
}

#[test]
fn a_refused_surface_switches_its_stream_to_memory_and_counts_every_frame_after() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let mut in_memory = StreamSources::new(|_: &SourceId| {
        VideoStream::open(
            reader(),
            0,
            Arc::new(Sessions(false)),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    });
    let (expected, frames) = export_on_gpu(&renderer, &mut in_memory);
    expected.expect("the export from memory");
    let import = Arc::new(Refusing::new(SurfaceImportError::Refused(
        "this device cannot import the buffer".into(),
    )));
    let memory_opens = Arc::default();
    let (result, refused) = export_on_gpu(&renderer, &mut refusing_sources(&import, &memory_opens));
    result.expect("an export whose surfaces are refused");
    assert_eq!(refused, frames, "the frames drawn from memory");
    assert_eq!(
        import.counts(),
        (1, 3),
        "imports asked, frames drawn from memory"
    );
    assert_eq!(memory_opens.load(std::sync::atomic::Ordering::Relaxed), 1);
}

struct FullHdSession(Session);

impl VideoDecodeBackend for FullHdSession {
    fn kind(&self) -> BackendKind {
        self.0.kind()
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.0.submit(packet)
    }

    fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
        let mut poll = self.0.receive(wait)?;
        if let Poll::Frame(frame) = &mut poll {
            let plane = |width: u32, height: u32| Plane {
                bytes: Bytes::from(vec![128; (width * height) as usize]),
                stride: width,
                width,
                height,
            };
            frame.coded = (1920, 1080);
            frame.image = BackendImage::Cpu {
                format: YuvFormat::I420,
                planes: vec![plane(1920, 1080), plane(960, 540), plane(960, 540)],
            };
        }
        Ok(poll)
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.0.finish_input()
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.flush()
    }
}

struct FullHd;

impl VideoBackends for FullHd {
    fn open(
        &self,
        _track: &TrackInfo,
        _kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        Ok(Box::new(FullHdSession(Session(
            VecDeque::new(),
            false,
            false,
        ))))
    }
}
fn a_second_layer_from(second: i64, (width, height): (u32, u32)) -> EngineProject {
    let frame = |count: i64| count * alpha2_time::TICKS_PER_SECOND / 30;
    let clip = |id: &str, source: &str, first: i64| {
        serde_json::json!({
            "id": id, "source_id": source,
            "timeline_range": { "start": frame(first), "end": frame(6) },
            "source_range": { "start": frame(first), "end": frame(6) },
            "visual": { "opacity": { "mode": "constant", "value": 0.5 } }
        })
    };
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": width, "height": height,
                      "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "asset://v" },
            { "id": "w", "kind": "video", "locator": "asset://w" }
        ],
        "timeline": { "tracks": [
            { "id": "below", "name": "Below", "kind": "video", "clips": [clip("c", "v", 0)] },
            { "id": "above", "name": "Above", "kind": "video", "clips": [clip("d", "w", second)] }
        ] }
    });
    EngineProject::new(Project::from_json(&document.to_string()).expect("a project"))
        .expect("project")
}
fn export_within(
    renderer: &Renderer,
    snapshot: &EngineProject,
    budget: &FrameBudget,
    after_frame: impl Fn(u64),
) -> (Result<(), ExportError>, usize) {
    let mut exporter = Exporter::for_project(
        snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut sources = StreamSources::new(|_: &SourceId| {
        VideoStream::open(reader(), 0, Arc::new(FullHd), StreamOptions::default())
            .map(|stream| SourceStream::Video(Box::new(stream)))
            .map_err(SourceError::from)
    });
    let mut sink = Collect::default();
    let result = export_video(
        snapshot,
        &mut exporter,
        (ExportRenderer::Gpu(renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (budget, &CancelToken::default()),
        &mut Reports(|done, _| after_frame(done)),
    );
    (result.map(drop), sink.0.len())
}
#[test]
fn a_4k_export_goes_on_when_a_second_layer_starts_after_a_memory_warning() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let snapshot = a_second_layer_from(3, (3840, 2160));
    for warned in [false, true] {
        let budget = FrameBudget::new(256 << 20);
        let (result, frames) = export_within(&renderer, &snapshot, &budget, |done| {
            if warned && done == 2 {
                budget.halve();
            }
        });
        assert!(
            result.is_ok() && frames == 6,
            "warned: {warned}, {frames} frames, then {result:?}"
        );
    }
}
#[test]
fn a_1080p_export_goes_on_when_a_second_layer_starts_at_the_budgets_floor() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let snapshot = a_second_layer_from(3, (1920, 1080));
    let (result, frames) = export_within(&renderer, &snapshot, &FrameBudget::new(0), |_| {});
    assert!(
        result.is_ok() && frames == 6,
        "{frames} frames, then {result:?}"
    );
}
#[test]
fn a_4k_export_of_two_layers_starts_with_500_mb_free() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let snapshot = a_second_layer_from(0, (3840, 2160));
    let (result, frames) =
        export_within(&renderer, &snapshot, &FrameBudget::new(125_000_000), |_| {});
    assert!(
        result.is_ok() && frames == 6,
        "{frames} frames, then {result:?}"
    );
}
#[test]
fn a_1080p_export_of_two_layers_goes_on_through_memory_warnings() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let snapshot = a_second_layer_from(0, (1920, 1080));
    for warnings in 0..=3 {
        let budget = FrameBudget::new(256 << 20);
        let (result, frames) = export_within(&renderer, &snapshot, &budget, |done| {
            if done <= warnings {
                budget.halve();
            }
        });
        assert!(
            result.is_ok() && frames == 6,
            "{warnings} warnings, {frames} frames, then {result:?}"
        );
    }
}

#[test]
fn a_surface_failure_that_loses_the_device_fails_the_export_with_its_fault() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let import = Arc::new(Refusing::new(SurfaceImportError::Failed {
        fault: Some(alpha2_media::GpuFault::DeviceLost),
        message: "vkQueueSubmit failed: ERROR_DEVICE_LOST".into(),
    }));
    let memory_opens = Arc::default();
    let (result, _) = export_on_gpu(&renderer, &mut refusing_sources(&import, &memory_opens));
    assert!(
        matches!(
            &result,
            Err(ExportError::Render {
                code: ErrorCode::GpuDeviceLost,
                message,
            }) if message.contains("ERROR_DEVICE_LOST")
        ),
        "{result:?}"
    );
    assert_eq!(memory_opens.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn a_surface_failure_that_spares_the_device_reads_its_stream_from_memory() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let import = Arc::new(Refusing::new(SurfaceImportError::Failed {
        fault: None,
        message: "vkGetAndroidHardwareBufferPropertiesANDROID failed: \
                  ERROR_INVALID_EXTERNAL_HANDLE"
            .into(),
    }));
    let memory_opens = Arc::default();
    let (result, frames) = export_on_gpu(&renderer, &mut refusing_sources(&import, &memory_opens));
    result.expect("an export whose surfaces cannot be imported");
    assert_eq!(import.counts(), (1, frames.len()));
    assert_eq!(memory_opens.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn a_following_need_reads_both_frames_from_memory_after_either_is_refused() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let mut first = VideoStream::open(
        reader(),
        0,
        Arc::new(Sessions(false)),
        StreamOptions::default(),
    )
    .expect("stream");
    let first = first
        .seek(MediaTime::ZERO, &CancelToken::default())
        .expect("frame")
        .to_cpu()
        .expect("planes");
    for (imports_first, counts) in [(None, (1, 2)), (Some(first), (2, 2))] {
        let import = Arc::new(Refusing {
            imports_first,
            ..Refusing::new(SurfaceImportError::Refused("refused".into()))
        });
        let memory_opens = Arc::default();
        let mut sources = refusing_sources(&import, &memory_opens);
        let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Gpu(&renderer), 1 << 24);
        let need = FrameNeed {
            following: true,
            ..need_of("v", 0)
        };
        cache
            .fill(
                ExportRenderer::Gpu(&renderer),
                RenderSize::new(SIZE, SIZE).expect("size"),
                alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
                (0, std::slice::from_ref(&need)),
                &mut sources,
                &CancelToken::default(),
            )
            .expect("fill");
        assert_eq!(
            import.counts(),
            counts,
            "imports asked, frames read from memory"
        );
        assert_eq!(memory_opens.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(
            cache.holds("v", 0) && cache.follows("v", 0),
            "the frame and the one after are both kept"
        );
    }
}

const STILL: u32 = 64;

fn rgba_still(width: u32, height: u32) -> Arc<DecodedVideoFrame> {
    let bytes = vec![200_u8; (width * height * 4) as usize];
    Arc::new(DecodedVideoFrame {
        pts: MediaTime::ZERO,
        dts: None,
        duration: None,
        visible_rect: alpha2_media::Rect {
            x: 0,
            y: 0,
            width,
            height,
        },
        sample_aspect_ratio: alpha2_media::SampleAspectRatio { num: 1, den: 1 },
        orientation: Orientation::default(),
        pixel_format: alpha2_media::PixelFormat::Rgba8,
        chroma_location: alpha2_media::ChromaLocation::Left,
        color: None,
        planes: vec![Plane {
            bytes: Bytes::from(bytes),
            stride: width * 4,
            width,
            height,
        }],
    })
}

fn generations_at(
    sources: &mut StreamSources<impl FnMut(&SourceId) -> Result<SourceStream, SourceError>>,
    times: &[MediaTime],
) -> Vec<Option<u64>> {
    let renderer = CpuRenderer::new(1);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    times
        .iter()
        .map(|time| {
            fill_at(&mut cache, &renderer, sources, *time);
            generation_at(&cache, time.ticks())
        })
        .collect()
}

#[test]
fn a_still_is_prepared_once_however_often_it_is_shown() {
    let still = rgba_still(SIZE, SIZE);
    let mut sources =
        StreamSources::new(move |_: &SourceId| Ok(SourceStream::Still(Arc::clone(&still))));
    let same = generations_at(&mut sources, &[frame_time(0); 3]);
    assert_eq!(same, [same[0]; 3], "control: one time, one preparation");
    let shown = generations_at(&mut sources, &[0, 1, 2].map(frame_time));
    assert!(shown[0].is_some());
    assert_eq!(shown, [shown[0]; 3]);
}

#[test]
fn a_held_video_frame_is_prepared_once_however_often_it_is_shown() {
    let third = alpha2_time::TICKS_PER_SECOND / 90;
    let at =
        |frame: i64, thirds: i64| MediaTime::from_ticks(frame_time(frame).ticks() + thirds * third);
    let watched = Watched::default();
    let mut sources = watched.sources(60, 30, true);
    let shown = generations_at(&mut sources, &[at(3, 0), at(3, 1), at(3, 2), at(4, 0)]);
    assert_eq!(shown[..3], [shown[0]; 3]);
    assert_ne!(
        shown[3], shown[0],
        "control: the next frame is another picture"
    );
}

fn fill_needs<F>(
    cache: &mut SourceFrameCache,
    renderer: &CpuRenderer,
    sources: &mut StreamSources<F>,
    needs: &[FrameNeed],
) where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    cache
        .fill(
            ExportRenderer::Cpu(renderer),
            RenderSize::new(SIZE, SIZE).expect("size"),
            alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
            (0, needs),
            sources,
            &CancelToken::default(),
        )
        .expect("fill");
    cache.unpin();
}

#[test]
fn two_clips_of_one_source_keep_each_others_held_frames() {
    let third = alpha2_time::TICKS_PER_SECOND / 90;
    let renderer = CpuRenderer::new(1);
    let mut sources = Watched::default().sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    let generations = [0, 1, 2]
        .map(|thirds| {
            let needs = [("c", 3), ("d", 40)].map(|(clip, frame)| FrameNeed {
                clip_id: ClipId::new(clip).expect("id"),
                ..v_need(MediaTime::from_ticks(
                    frame_time(frame).ticks() + thirds * third,
                ))
            });
            fill_needs(&mut cache, &renderer, &mut sources, &needs);
            needs.map(|need| generation_at(&cache, need.media_time.ticks()).expect("held"))
        })
        .to_vec();
    assert_ne!(generations[0][0], generations[0][1]);
    assert_eq!(generations, [generations[0]; 3]);
}

#[test]
fn a_low_budget_keeps_the_frame_in_use() {
    let third = alpha2_time::TICKS_PER_SECOND / 90;
    let renderer = CpuRenderer::new(1);
    let mut sources = Watched::default().sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 0);
    let shown = [0, 1, 2].map(|thirds| {
        let held = MediaTime::from_ticks(frame_time(3).ticks() + thirds * third);
        let moving = FrameNeed {
            clip_id: ClipId::new("d").expect("id"),
            ..v_need(frame_time(40 + thirds))
        };
        cache.follow(&FrameBudget::new(0), 0);
        fill_needs(
            &mut cache,
            &renderer,
            &mut sources,
            &[v_need(held), moving.clone()],
        );
        [held, moving.media_time].map(|time| generation_at(&cache, time.ticks()).expect("held"))
    });
    assert_eq!(shown.map(|[held, _]| held), [shown[0][0]; 3]);
    assert!(
        shown[0][1] < shown[1][1] && shown[1][1] < shown[2][1],
        "control: every moving picture is another"
    );
}

#[cfg(feature = "providers")]
#[test]
fn a_picture_of_an_animated_image_is_prepared_once_while_it_is_held() {
    let project = Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": SIZE, "height": SIZE,
                          "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "asset://v",
                          "provider": { "format": "animated_image" } }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [{
                "id": "c", "source_id": "v",
                "timeline_range": { "start": 0, "end": 12_000 },
                "source_range": { "start": 0, "end": 12_000 }
            }] }] }
        })
        .to_string(),
    )
    .expect("a project");
    let providers = crate::providers::ProviderMedia::new(
        std::sync::Arc::new(alpha2_extensions::Registry::with_defaults()),
        &EngineProject::new(project.clone()).expect("a valid project"),
        crate::providers::ProviderFiles {
            originals: HashMap::from([(
                "v".to_owned(),
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/corpus/gif-alpha.gif")
                    .into(),
            )]),
            ..crate::providers::ProviderFiles::default()
        },
        (SIZE, SIZE),
        1 << 24,
    );
    let mut sources = StreamSources::new(|_: &SourceId| {
        Err(SourceError::Unusable("not from an extension".into()))
    })
    .with_providers(Arc::new(providers));
    let times = [0, 6, 12, 18, 24, 30, 36]
        .map(|ms| MediaTime::from_ticks(ms * alpha2_time::TICKS_PER_SECOND / 1_000));
    let shown = generations_at(&mut sources, &times);
    assert_eq!(shown[..5], [shown[0]; 5]);
    assert_eq!(shown[5..], [shown[5]; 2]);
    assert_ne!(shown[0], shown[5], "the next picture starts at 30 ms");
}

fn uploads(renderer: &Renderer) -> (u64, u64) {
    let diagnostics = renderer.diagnostics();
    (
        diagnostics.upload_textures.created + diagnostics.upload_textures.reused,
        diagnostics.source_conversions,
    )
}

fn exported_uploads(
    renderer: &Renderer,
    snapshot: &EngineProject,
    mut sources: StreamSources<impl FnMut(&SourceId) -> Result<SourceStream, SourceError>>,
) -> (usize, u64, u64) {
    let mut exporter = Exporter::for_project(
        snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut sink = Collect::default();
    let before = uploads(renderer);
    export_video(
        snapshot,
        &mut exporter,
        (ExportRenderer::Gpu(renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (&FrameBudget::new(1 << 30), &CancelToken::default()),
        &mut (),
    )
    .expect("export");
    let after = uploads(renderer);
    (sink.0.len(), after.0 - before.0, after.1 - before.1)
}

fn photo_project(frames: i64, frozen: bool) -> EngineProject {
    let mut document = project(0, frames).project().clone();
    document.sources[0].kind = MediaKind::Image;
    if frozen {
        document.timeline.tracks[0].clips[0].time_map = alpha2_model::TimeMap::Freeze {
            source_time: MediaTime::ZERO,
        };
    }
    EngineProject::new(document).expect("project")
}

#[test]
fn an_export_uploads_a_photo_once() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let still = rgba_still(STILL, STILL);
    let sources = || {
        let still = Arc::clone(&still);
        StreamSources::new(move |_: &SourceId| Ok(SourceStream::Still(Arc::clone(&still))))
    };
    let frozen = exported_uploads(&renderer, &photo_project(30, true), sources());
    let shown = exported_uploads(&renderer, &photo_project(30, false), sources());
    assert_eq!(frozen, (30, 1, 1), "control");
    assert_eq!(shown, (30, 1, 1));
}

#[test]
fn an_export_uploads_every_video_frame_once() {
    let Some((_turn, (_gpu, renderer))) = gpu_renderer() else {
        return;
    };
    let sources = |rate: u32| {
        StreamSources::new(move |_: &SourceId| {
            VideoStream::open(
                late_reader(rate, 0, i64::from(rate) * 2),
                0,
                Arc::new(Sessions(false)),
                StreamOptions::default(),
            )
            .map(|stream| SourceStream::Video(Box::new(stream)))
            .map_err(SourceError::from)
        })
    };
    let mut document = project(0, 30).project().clone();
    document.settings.frame_rate = FrameRate::new(60, 1).expect("rate");
    let sixty = EngineProject::new(document).expect("project");
    let same_rate = exported_uploads(&renderer, &sixty, sources(60));
    let held = exported_uploads(&renderer, &sixty, sources(24));
    assert_eq!(same_rate.2, 60, "control: one conversion for each frame");
    assert_eq!(held.2, 24);
}

fn reversed(frames: i64, output_rate: i64) -> Project {
    let mut document = clips_project(&[(0, frames, 0)]).project().clone();
    document.timeline.tracks[0].clips[0].time_map = alpha2_model::TimeMap::Reverse;
    document.settings.frame_rate =
        FrameRate::new(u32::try_from(output_rate).expect("small"), 1).expect("rate");
    document
}

fn export_watched(document: Project, frames: i64, budget: u64) -> (Vec<(u64, u8)>, usize) {
    let snapshot = EngineProject::new(document).expect("project");
    let watched = Watched::default();
    let mut sources = watched.sources(frames, 30, true);
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut sink = Collect::default();
    export_video(
        &snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&CpuRenderer::new(2)), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (&FrameBudget::new(budget), &CancelToken::default()),
        &mut (),
    )
    .expect("export");
    (sink.0, submitted(&watched.take_seen()).len())
}

#[test]
fn a_reversed_clip_is_decoded_about_once_and_shows_the_same_frames() {
    const FRAMES: i64 = 60;
    let forward = clips_project(&[(0, FRAMES, 0)]).project().clone();
    let (forward, forward_packets) = export_watched(forward, FRAMES, 1 << 30);
    let (reversed, reversed_packets) = export_watched(reversed(FRAMES, 30), FRAMES, 1 << 30);
    assert_eq!(
        reversed
            .iter()
            .rev()
            .map(|(_, luma)| *luma)
            .collect::<Vec<_>>(),
        forward.iter().map(|(_, luma)| *luma).collect::<Vec<_>>()
    );
    assert_eq!(forward_packets, 60);
    assert!(reversed_packets <= 110, "{reversed_packets} packets");
}

#[test]
fn a_reversed_clip_at_twice_its_rate_keeps_its_frames() {
    const FRAMES: i64 = 60;
    let (once, _) = export_watched(reversed(FRAMES, 30), FRAMES, 1 << 30);
    let (twice, packets) = export_watched(reversed(FRAMES, 60), FRAMES, 1 << 30);
    assert_eq!(twice.len(), 2 * once.len());
    let mut shown = twice.iter().map(|(_, luma)| *luma).collect::<Vec<_>>();
    shown.dedup();
    assert_eq!(
        shown,
        once.iter().map(|(_, luma)| *luma).collect::<Vec<_>>()
    );
    assert!(packets <= 110, "{packets} packets");
}

#[test]
fn a_forward_layer_beside_a_reversed_one_keeps_nothing_of_its_own() {
    let renderer = CpuRenderer::new(1);
    let mut sources = Watched::default().sources(120, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    let shown = |output: i64| {
        let forward = FrameNeed {
            clip_id: ClipId::new("forward").expect("id"),
            ..v_need(frame_time(5 + 4 * output))
        };
        [v_need(frame_time(100 - output)), forward]
    };
    for output in 0..3 {
        let needs = shown(output);
        cache.keep_passed_backward(&needs, 1 << 24);
        fill_needs(&mut cache, &renderer, &mut sources, &needs);
    }
    let kept = cache
        .passed
        .kept
        .iter()
        .map(|kept| kept.shown.start)
        .collect::<Vec<_>>();
    assert!(
        kept.iter().any(|time| *time < frame_time(98).ticks()),
        "{kept:?}"
    );
    assert!(
        kept.iter().all(|time| *time > frame_time(80).ticks()),
        "{kept:?}"
    );
}

#[test]
fn passed_frames_give_way_to_the_working_set() {
    let renderer = CpuRenderer::new(1);
    let mut sources = Watched::default().sources(60, 30, true);
    let mut cache = SourceFrameCache::for_renderer(ExportRenderer::Cpu(&renderer), 1 << 24);
    for output in 0..2 {
        let needs = [v_need(frame_time(50 - output))];
        cache.keep_passed_backward(&needs, 1 << 24);
        fill_needs(&mut cache, &renderer, &mut sources, &needs);
    }
    assert!(cache.passed_bytes() > 0);
    let working_set = cache.last_working_set_bytes();
    match &mut cache.store {
        Store::Cpu(store) => store.set_video_byte_budget(2 * working_set),
        Store::Gpu(_) => unreachable!("a CPU renderer"),
    }
    let needs = [0, 1].map(|clip| FrameNeed {
        clip_id: ClipId::new(format!("new{clip}")).expect("id"),
        ..v_need(frame_time(clip))
    });
    cache.keep_passed_backward(&needs, 1 << 24);
    fill_needs(&mut cache, &renderer, &mut sources, &needs);
    assert_eq!(cache.passed_bytes(), 0);
    assert!((0..2).all(|clip| cache.holds("v", frame_time(clip).ticks())));
}

#[test]
fn an_earlier_time_of_the_frame_answered_last_decodes_nothing() {
    let watched = Watched::default();
    let mut sources = watched.sources(60, 30, true);
    let cancel = CancelToken::default();
    let half = alpha2_time::TICKS_PER_SECOND / 60;
    let late = MediaTime::from_ticks(frame_time(20).ticks() + half);
    assert_eq!(answered(&mut sources, late, &cancel), Ok(20));
    watched.take_seen();
    assert_eq!(answered(&mut sources, frame_time(20), &cancel), Ok(20));
    assert_eq!(watched.take_seen(), []);
    assert_eq!(answered(&mut sources, frame_time(21), &cancel), Ok(21));
    assert!(!watched.take_seen().contains(&Seen::Flush));
    assert_eq!(answered(&mut sources, frame_time(19), &cancel), Ok(19));
    assert!(watched.take_seen().contains(&Seen::Flush));
}

struct Played {
    opened: usize,
    handovers: u64,
    packets: Vec<usize>,
}

const FIRST_PIECE: i64 = 50;
const SECOND_PIECE: i64 = 20;

fn played_forward(snapshot: &EngineProject, frames: impl IntoIterator<Item = i64>) -> Played {
    let watched = Watched::default();
    let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (count, backends) = (Arc::clone(&opened), watched.clone());
    let whole = snapshot.timeline_range().expect("clips");
    let mut sources = StreamSources::new(move |_: &SourceId| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        VideoStream::open(
            Gops::boxed(120, 60, false),
            0,
            Arc::new(backends.clone()),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    })
    .with_session_limit(3)
    .with_reads(crate::cursor::visual_decode_reads(snapshot, whole).reads);
    let packets = frames
        .into_iter()
        .map(|frame| {
            let time = frame_time(frame);
            sources.park_finished(time);
            for need in snapshot.frame_needs(time).expect("needs") {
                let index = u64::try_from(frame).expect("frame");
                sources
                    .frame(&need, index, &CancelToken::default())
                    .expect("a frame");
            }
            submitted(&watched.take_seen()).len()
        })
        .collect();
    Played {
        opened: opened.load(std::sync::atomic::Ordering::Relaxed),
        handovers: sources.handovers(),
        packets,
    }
}

#[test]
fn a_plain_split_reads_on_in_the_open_stream() {
    let split = clips_project(&[
        (0, FIRST_PIECE, 0),
        (FIRST_PIECE, SECOND_PIECE, FIRST_PIECE),
    ]);
    let played = played_forward(&split, 0..FIRST_PIECE + SECOND_PIECE);
    assert_eq!((played.opened, played.handovers), (1, 1));
    let cut = usize::try_from(FIRST_PIECE).expect("frame");
    assert_eq!(played.packets[cut], 1);
}

#[test]
fn a_seek_back_reads_the_parked_stream_of_its_own_clip() {
    let apart = second_source_for(&clips_project(&[(0, 20, 0), (20, 20, 0), (40, 20, 20)]), 1);
    let there = 0..30;
    let back_and_on = 10..60;
    let played = played_forward(&apart, there.chain(back_and_on));
    assert_eq!((played.opened, played.handovers), (2, 1));
    let last_clip = &played.packets[30 + 30..];
    assert!(
        last_clip.iter().all(|packets| *packets <= 1),
        "{last_clip:?}"
    );
}

#[derive(Clone, Default)]
struct OpenedOn {
    watched: Watched,
    opened: Arc<std::sync::Mutex<Vec<(SourceId, std::thread::ThreadId)>>>,
    refused: Option<SourceId>,
    held: Option<Arc<std::sync::Barrier>>,
}

impl OpenedOn {
    fn sources(
        &self,
        snapshot: &EngineProject,
        limit: usize,
    ) -> StreamSources<super::super::ahead::BoxedOpener> {
        let whole = snapshot.timeline_range().expect("clips");
        let backends = self.clone();
        StreamSources::shared(Arc::new(move |source: &SourceId| {
            let thread = std::thread::current().id();
            let mut opened = backends.opened.lock().expect("lock");
            opened.push((source.clone(), thread));
            drop(opened);
            if let Some(held) = &backends.held
                && std::thread::current().name() == Some("alpha2-open-ahead")
            {
                held.wait();
                held.wait();
            }
            if backends.refused.as_ref() == Some(source) {
                return Err(SourceError::Unusable("no such file".into()));
            }
            VideoStream::open(
                Gops::boxed(120, 60, false),
                0,
                Arc::new(backends.watched.clone()),
                StreamOptions::default(),
            )
            .map(|stream| SourceStream::Video(Box::new(stream)))
            .map_err(SourceError::from)
        }))
        .with_session_limit(limit)
        .with_reads(crate::cursor::visual_decode_reads(snapshot, whole).reads)
    }

    fn opened_here(&self) -> Vec<String> {
        let here = std::thread::current().id();
        let opened = self.opened.lock().expect("lock");
        let on_this = opened.iter().filter(|(_, thread)| *thread == here);
        on_this.map(|(source, _)| source.to_string()).collect()
    }

    fn opened(&self) -> usize {
        self.opened.lock().expect("lock").len()
    }
}

const AHEAD: i64 = 15;

fn settled<F>(sources: &StreamSources<F>) {
    while sources
        .opening
        .as_ref()
        .is_some_and(|opening| !opening.is_finished())
    {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

struct Playing<'a, F> {
    sources: StreamSources<F>,
    snapshot: &'a EngineProject,
    looped: Option<TimeRange>,
    index: u64,
}

impl<'a, F> Playing<'a, F>
where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    const fn new(sources: StreamSources<F>, snapshot: &'a EngineProject) -> Self {
        Self {
            sources,
            snapshot,
            looped: None,
            index: 0,
        }
    }

    fn play(&mut self, frames: impl IntoIterator<Item = i64>) -> Result<(), SourceError> {
        for frame in frames {
            let time = frame_time(frame);
            self.index += 1;
            self.sources.park_finished(time);
            for need in self.snapshot.frame_needs(time).expect("needs") {
                self.sources
                    .frame(&need, self.index, &CancelToken::default())?;
            }
            let window = (time, frame_time(frame + AHEAD));
            self.sources.open_ahead(self.snapshot, window, self.looped);
            settled(&self.sources);
        }
        Ok(())
    }
}

#[test]
fn a_cut_to_another_file_finds_it_open() {
    let split = clips_project(&[
        (0, FIRST_PIECE, 0),
        (FIRST_PIECE, SECOND_PIECE, FIRST_PIECE),
    ]);
    let other = second_source_for(&split, 1);
    let files = OpenedOn::default();
    let mut playing = Playing::new(files.sources(&other, 3), &other);
    playing.play(0..FIRST_PIECE).expect("plays");
    assert_eq!((files.opened(), files.opened_here()), (2, vec!["v".into()]));
    files.watched.take_seen();
    playing.play(FIRST_PIECE..=FIRST_PIECE).expect("plays");
    assert!(submitted(&files.watched.take_seen()).len() <= 1);
    assert_eq!(files.opened(), 2);
}

#[test]
fn a_plain_split_opens_nothing_ahead() {
    let split = clips_project(&[(0, 20, 0), (20, 20, 20), (40, 20, 40)]);
    let files = OpenedOn::default();
    let mut playing = Playing::new(files.sources(&split, 3), &split);
    playing.play(0..60).expect("plays");
    assert_eq!((files.opened(), playing.sources.handovers()), (1, 2));
}

#[test]
fn jumps_inside_one_file_take_turns_on_two_streams() {
    let jumps = clips_project(&[(0, 20, 0), (20, 20, 95), (40, 20, 5), (60, 20, 90)]);
    let files = OpenedOn::default();
    let mut playing = Playing::new(files.sources(&jumps, 3), &jumps);
    playing.play(0..80).expect("plays");
    assert_eq!((files.opened(), files.opened_here()), (2, vec!["v".into()]));
    assert_eq!(playing.sources.open_streams(), 2);
}

#[test]
fn a_loop_finds_its_start_open() {
    let one = clips_project(&[(0, 40, 70)]);
    let files = OpenedOn::default();
    let mut playing = Playing::new(files.sources(&one, 3), &one);
    playing.looped = one.timeline_range();
    playing.play(0..40).expect("plays");
    for _ in 0..3 {
        files.watched.take_seen();
        playing.play(0..1).expect("plays");
        assert!(submitted(&files.watched.take_seen()).len() <= 1);
        playing.play(1..40).expect("plays");
    }
    assert_eq!((files.opened(), files.opened_here()), (2, vec!["v".into()]));
}

#[test]
fn no_more_streams_than_the_limit_are_open() {
    let mut cuts = clips_project(&(0..6).map(|clip| (clip * 20, 20, 0)).collect::<Vec<_>>())
        .project()
        .clone();
    cuts.sources.clear();
    for clip in &mut cuts.timeline.tracks[0].clips {
        clip.source_id = SourceId::new(format!("s{}", clip.id)).expect("id");
        let source = clip.source_id.clone();
        cuts.sources
            .push(MediaSource::new(source, "asset://v", MediaKind::Video));
    }
    let cuts = EngineProject::new(cuts).expect("project");
    for (limit, ahead) in [(3, 5), (2, 5), (1, 0)] {
        let files = OpenedOn::default();
        let mut playing = Playing::new(files.sources(&cuts, limit), &cuts);
        for frame in 0..120 {
            playing.play(frame..=frame).expect("plays");
            assert!(playing.sources.open_streams() <= limit, "at frame {frame}");
        }
        assert_eq!(files.opened(), 6);
        assert_eq!(files.opened_here().len(), 6 - ahead, "limit {limit}");
    }
}

#[test]
fn a_failed_opening_ahead_is_reported_when_its_frame_is_due() {
    let split = clips_project(&[(0, 20, 0), (20, 20, 20)]);
    let other = second_source_for(&split, 1);
    let files = OpenedOn {
        refused: Some(SourceId::new("w").expect("id")),
        ..OpenedOn::default()
    };
    let mut playing = Playing::new(files.sources(&other, 3), &other);
    playing.play(0..20).expect("the first clip plays");
    assert_eq!(files.opened(), 2, "tried once ahead");
    let error = playing.play(20..21).expect_err("no file");
    assert_eq!(error.to_string(), "no such file");
    assert_eq!(files.opened_here(), ["v", "w"]);
}

#[test]
fn an_opening_ahead_given_up_is_neither_waited_for_nor_used() {
    let split = clips_project(&[(0, 20, 0), (20, 20, 20)]);
    let other = second_source_for(&split, 1);
    let held = Arc::new(std::sync::Barrier::new(2));
    let files = OpenedOn {
        held: Some(Arc::clone(&held)),
        ..OpenedOn::default()
    };
    let mut sources = files.sources(&other, 4);
    let need = |frame: i64| {
        other
            .frame_needs(frame_time(frame))
            .expect("needs")
            .remove(0)
    };
    let cancel = CancelToken::default();
    sources.frame(&need(10), 0, &cancel).expect("a frame");
    sources.open_ahead(&other, (frame_time(10), frame_time(25)), None);
    held.wait();
    assert_eq!(sources.opening_ahead(), Some(&decode_cursor_key(&need(20))));
    sources.cancel_ahead();
    assert_eq!(sources.opening_ahead(), None);
    sources.frame(&need(20), 1, &cancel).expect("a frame");
    assert_eq!(files.opened_here(), ["v", "w"]);
    assert_eq!(sources.open_streams(), 3);
    held.wait();
    settled(&sources);
    sources.frame(&need(21), 2, &cancel).expect("a frame");
    sources.open_ahead(&other, (frame_time(21), frame_time(36)), None);
    assert_eq!(sources.open_streams(), 2);
}

#[test]
fn a_frame_due_while_its_stream_is_opened_waits_for_it() {
    let split = clips_project(&[(0, 20, 0), (20, 20, 20)]);
    let other = second_source_for(&split, 1);
    let held = Arc::new(std::sync::Barrier::new(2));
    let files = OpenedOn {
        held: Some(Arc::clone(&held)),
        ..OpenedOn::default()
    };
    let mut sources = files.sources(&other, 3);
    let need = |frame: i64| {
        other
            .frame_needs(frame_time(frame))
            .expect("needs")
            .remove(0)
    };
    let cancel = CancelToken::default();
    sources.frame(&need(10), 0, &cancel).expect("a frame");
    sources.open_ahead(&other, (frame_time(10), frame_time(25)), None);
    held.wait();
    let superseded = CancelToken::default();
    superseded.cancel();
    let error = sources.frame(&need(20), 1, &superseded).map(|_| ());
    assert!(matches!(error, Err(SourceError::Cancelled)), "{error:?}");
    let released = std::thread::spawn(move || held.wait());
    sources.frame(&need(20), 1, &cancel).expect("a frame");
    released.join().expect("released");
    assert_eq!(files.opened_here(), ["v"]);
}

struct ReshapedCover<S> {
    under: S,
    changes_at: i64,
    under_read_at: Vec<u64>,
}

impl<S: SourceFrames> SourceFrames for ReshapedCover<S> {
    fn frame(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError> {
        if need.source_id.as_str() == "v" {
            self.under_read_at.push(index);
            return self.under.frame(need, index, cancel);
        }
        let height = if need.media_time < frame_time(self.changes_at) {
            SIZE
        } else {
            SIZE / 2
        };
        let mut frame = (*rgba_still(SIZE, height)).clone();
        frame.pts = need.media_time;
        let length = frame.planes[0].bytes.len();
        frame.planes[0].bytes = Bytes::from(vec![255; length]);
        Ok(Some(SourceFrame::Cpu(Arc::new(frame))))
    }

    fn release_finished(&mut self, time: MediaTime) {
        self.under.release_finished(time);
    }
}

#[derive(Default)]
struct WholeLuma(Vec<Vec<u8>>);

impl VideoSink for WholeLuma {
    fn write_video(
        &mut self,
        _index: u64,
        _time: MediaTime,
        _layout: PixelLayout,
        planes: &[PlaneBuffer],
    ) -> Result<(), EncodeError> {
        self.0.push(planes[0].bytes.clone());
        Ok(())
    }
}

fn covered_from(start: i64) -> EngineProject {
    let under = clips_project(&[(0, 60, 0)]);
    let mut project = under.project().clone();
    let source = SourceId::new("over").expect("id");
    let shown = TimeRange::new(frame_time(start), frame_time(60)).expect("range");
    project.timeline.tracks[1].clips.push(Clip::new(
        ClipId::new("over").expect("id"),
        source.clone(),
        shown,
        shown,
    ));
    project
        .sources
        .push(MediaSource::new(source, "asset://over", MediaKind::Video));
    EngineProject::new(project).expect("project")
}

fn export_reshaped(snapshot: &EngineProject, changes_at: i64) -> (Vec<Vec<u8>>, Vec<u64>, usize) {
    let sessions = Counted::default();
    let backends = sessions.clone();
    let mut exporter = Exporter::for_project(
        snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let reads = crate::cursor::visual_decode_reads(snapshot, exporter.drawn_range());
    let under = StreamSources::new(move |_: &SourceId| {
        VideoStream::open(
            late_reader(30, 0, 60),
            0,
            Arc::new(backends.clone()),
            StreamOptions::default(),
        )
        .map(|stream| SourceStream::Video(Box::new(stream)))
        .map_err(SourceError::from)
    })
    .with_reads(reads.reads)
    .with_session_limit(reads.decoder_peak);
    let mut sources = ReshapedCover {
        under,
        changes_at,
        under_read_at: Vec::new(),
    };
    let mut sink = WholeLuma::default();
    export_video(
        snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&CpuRenderer::new(1)), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (&FrameBudget::new(1 << 30), &CancelToken::default()),
        &mut (),
    )
    .expect("export");
    (sink.0, sources.under_read_at, opened(&sessions))
}

#[test]
fn what_a_picture_stops_covering_is_read_and_drawn_from_that_frame_on() {
    let unstated = covered_from(20);
    let mut stated = unstated.clone();
    stated.set_opaque_sources(HashMap::from([(
        SourceId::new("over").expect("id"),
        OpaqueSource {
            size: (SIZE, SIZE),
            pixel_aspect: (1, 1),
        },
    )]));
    for changes_at in [20, 30, 59] {
        let (wanted, every_frame, _) = export_reshaped(&unstated, changes_at);
        assert_eq!(every_frame, (0..60).collect::<Vec<_>>());
        let (drawn, under_read_at, opened) = export_reshaped(&stated, changes_at);
        let edges = |frames: &[Vec<u8>]| {
            let edge = |frame: &Vec<u8>| (frame[0], frame[frame.len() / 2]);
            frames.iter().map(edge).collect::<Vec<_>>()
        };
        assert_eq!(edges(&drawn), edges(&wanted), "changed at {changes_at}");
        let changes_at = u64::try_from(changes_at).expect("frame");
        assert_eq!(
            under_read_at,
            (0..20).chain(changes_at..60).collect::<Vec<_>>(),
            "the picture changes at {changes_at}"
        );
        assert!(opened <= 2, "{opened} sessions");
    }
    let (_, under_read_at, _) = export_reshaped(&stated, 60);
    assert_eq!(under_read_at, (0..20).collect::<Vec<_>>());
}
