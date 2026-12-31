use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use alpha2_container::TrackInfo;
use alpha2_engine::AudioNeed;
use alpha2_host_media::audio_stream::{AudioBackends, AudioDecodeBackend, PcmOnly, WithPcm};
use alpha2_host_media::encode::{
    AudioEncodeBackend, AudioEncodeConfig, AudioEncoders, EncodePoll, EncodedPacket, PlaneBuffer,
    VideoEncodeBackend, VideoEncodeConfig, VideoEncoders,
};
use alpha2_host_media::rate_control::AppliedRateControl;
use alpha2_host_media::video_stream::{
    BackendError, BackendKind, Submit, VideoBackends, VideoDecodeBackend,
};
use alpha2_media::{
    DecodeError, DecodeEvent, DecodeRequest, DecodeResult, Decoder, SpeakerLayout, StreamInfo,
};
use alpha2_test_support::ScratchDir;
use bytes::Bytes;
use serde_json::Value;

use super::*;
use crate::{
    Alpha2, EngineConfig, ExportHandle, ExportOutcome, ExportProgress, ExportProgressEvent,
    ExportRequest, ProgressFailure, RendererMode,
};

const RATE: u64 = 48_000;
const SECONDS: u64 = 20;
const FRAMES: u64 = SECONDS * 30;
const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Signal {
    given: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    fn give(&self) {
        *self.given.lock().expect("signal") = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let given = self.given.lock().expect("signal");
        let (given, _) = self
            .changed
            .wait_timeout_while(given, PATIENCE, |given| !*given)
            .expect("signal");
        assert!(*given, "the other lane never came this far");
    }
}

type Watch = Box<dyn Fn(&Stage, &ExportProgressEvent) + Send + Sync>;
type Step = Box<dyn Fn(&Stage, u64) -> Result<(), EncodeError> + Send + Sync>;

struct Stage {
    pictures: AtomicU64,
    sound: AtomicU64,
    signal: Signal,
    handle: OnceLock<Arc<ExportHandle>>,
    engine: OnceLock<Weak<Alpha2>>,
    events: Mutex<Vec<(ExportProgressEvent, u64)>>,
    hardware: bool,
    on_picture: Step,
    on_sound: Step,
    on_event: Watch,
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            pictures: AtomicU64::new(0),
            sound: AtomicU64::new(0),
            signal: Signal::default(),
            handle: OnceLock::new(),
            engine: OnceLock::new(),
            events: Mutex::default(),
            hardware: false,
            on_picture: Box::new(|_, _| Ok(())),
            on_sound: Box::new(|_, _| Ok(())),
            on_event: Box::new(|_, _| ()),
        }
    }
}

impl Stage {
    fn hold_the_other_lane_until_it_is_stopped(&self) {
        self.engine.wait().upgrade().expect("the engine").pause();
        self.signal.give();
    }
}

impl ExportProgress for Stage {
    fn on_progress(&self, event: ExportProgressEvent) -> Result<(), ProgressFailure> {
        (self.on_event)(self, &event);
        self.events
            .lock()
            .expect("events")
            .push((event, self.sound.load(Ordering::SeqCst)));
        Ok(())
    }
}

struct Codecs(Arc<Stage>);

struct Codec {
    stage: Arc<Stage>,
    video: bool,
    hardware: bool,
    submitted: u64,
    queued: VecDeque<i64>,
    ended: bool,
}

impl Codec {
    fn new(stage: &Arc<Stage>, video: bool, hardware: bool) -> Self {
        Self {
            stage: Arc::clone(stage),
            video,
            hardware,
            submitted: 0,
            queued: VecDeque::new(),
            ended: false,
        }
    }

    fn take(&mut self, pts: i64) -> Result<Submit, EncodeError> {
        let (step, count) = if self.video {
            (&self.stage.on_picture, &self.stage.pictures)
        } else {
            (&self.stage.on_sound, &self.stage.sound)
        };
        if self.video && self.stage.hardware && !self.hardware {
            count.fetch_add(1, Ordering::SeqCst);
        } else {
            step(&self.stage, self.submitted)?;
            count.fetch_add(1, Ordering::SeqCst);
        }
        self.submitted += 1;
        self.queued.push_back(pts);
        Ok(Submit::Accepted)
    }

    fn give(&mut self) -> EncodePoll {
        match self.queued.pop_front() {
            Some(pts) => EncodePoll::Packet(EncodedPacket {
                pts,
                dts: pts,
                keyframe: true,
                data: Bytes::from_static(&[1; 16]),
            }),
            None if self.ended => EncodePoll::Drained,
            None => EncodePoll::Pending,
        }
    }
}

impl VideoEncodeBackend for Codec {
    fn name(&self) -> &'static str {
        "stand-in pictures"
    }

    fn hardware(&self) -> bool {
        self.hardware
    }

    fn timescale(&self) -> u32 {
        90_000
    }

    fn submit(
        &mut self,
        pts: i64,
        _planes: &[PlaneBuffer],
        _keyframe: bool,
    ) -> Result<Submit, EncodeError> {
        self.take(pts)
    }

    fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
        Ok(self.give())
    }

    fn finish_input(&mut self) -> Result<(), EncodeError> {
        self.ended = true;
        Ok(())
    }

    fn codec_private(&self) -> Option<Bytes> {
        Some(Bytes::from_static(&[1, 0, 0, 0]))
    }

    fn applied_rate_control(&self) -> AppliedRateControl {
        AppliedRateControl::Bitrate
    }
}

impl AudioEncodeBackend for Codec {
    fn name(&self) -> &'static str {
        "stand-in sound"
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn frame_size(&self) -> usize {
        1_024
    }

    fn bitrate(&self) -> u32 {
        128_000
    }

    fn submit(&mut self, pts: i64, _planes: &[Vec<f32>]) -> Result<Submit, EncodeError> {
        self.take(pts)
    }

    fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
        Ok(self.give())
    }

    fn finish_input(&mut self) -> Result<(), EncodeError> {
        self.ended = true;
        Ok(())
    }

    fn codec_private(&self) -> Option<Bytes> {
        Some(Bytes::from_static(&[0x11, 0x90]))
    }

    fn priming(&self) -> u32 {
        0
    }
}

impl VideoEncoders for Codecs {
    fn open(&self, config: &VideoEncodeConfig) -> Result<Box<dyn VideoEncodeBackend>, EncodeError> {
        let hardware = self.0.hardware && !config.software;
        Ok(Box::new(Codec::new(&self.0, true, hardware)))
    }
}

impl AudioEncoders for Codecs {
    fn open(
        &self,
        _config: &AudioEncodeConfig,
    ) -> Result<Box<dyn AudioEncodeBackend>, EncodeError> {
        self.0.sound.store(0, Ordering::SeqCst);
        Ok(Box::new(Codec::new(&self.0, false, false)))
    }
}

impl VideoBackends for Codecs {
    fn open(
        &self,
        _track: &TrackInfo,
        _kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        Err(BackendError::Unsupported("no decoders".into()))
    }
}

impl AudioBackends for Codecs {
    fn open(&self, track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        WithPcm(PcmOnly).open(track)
    }
}

fn silence(path: &std::path::Path) {
    let bytes = u32::try_from(RATE * SECONDS * 4).expect("a short file");
    let mut file = Vec::new();
    file.extend(b"RIFF");
    file.extend((36 + bytes).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(2_u16.to_le_bytes());
    file.extend(48_000_u32.to_le_bytes());
    file.extend((48_000_u32 * 4).to_le_bytes());
    file.extend(4_u16.to_le_bytes());
    file.extend(16_u16.to_le_bytes());
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    let header = u32::try_from(file.len()).expect("a header");
    let tone = (0..bytes / 4).flat_map(|sample| {
        let value = if sample / 50 % 2 == 0 {
            3_000_i16
        } else {
            -3_000
        };
        [value.to_le_bytes(), value.to_le_bytes()].concat()
    });
    file.extend(tone);
    assert_eq!(file.len(), (header + bytes) as usize);
    std::fs::write(path, file).expect("wav");
}

struct Started {
    engine: Arc<Alpha2>,
    handle: Arc<ExportHandle>,
    stage: Arc<Stage>,
    output: std::path::PathBuf,
    _folder: ScratchDir,
}

impl Started {
    fn outcome(&self) -> Result<ExportOutcome, Alpha2Error> {
        let (done, wait) = std::sync::mpsc::channel();
        let handle = Arc::clone(&self.handle);
        std::thread::spawn(move || {
            let _ = done.send(pollster::block_on(handle.outcome()));
        });
        wait.recv_timeout(2 * PATIENCE).expect("the export settles")
    }

    fn encoded(&self) -> (u64, u64) {
        (
            self.stage.pictures.load(Ordering::SeqCst),
            self.stage.sound.load(Ordering::SeqCst),
        )
    }
}

fn start(name: &str, stage: Stage, (video, loudness): (bool, bool)) -> Started {
    let stage = Arc::new(stage);
    let codecs = Arc::new(Codecs(Arc::clone(&stage)));
    let engine = Alpha2::with_platform(
        EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        },
        Arc::new(crate::platform::MediaPlatform {
            name: "test",
            media: crate::export::MediaBackends {
                video_decoders: codecs.clone(),
                audio_decoders: codecs.clone(),
                video_encoders: codecs.clone(),
                audio_encoders: codecs,
            },
            video_codecs: Vec::new,
            audio_codecs: Vec::new,
        }),
    );
    let _ = stage.engine.set(Arc::downgrade(&engine));
    let folder = alpha2_test_support::scratch_dir(&format!("lanes-{name}"));
    let sound = folder.join("sound.wav");
    silence(&sound);
    let tests = crate::extract_cases::tests_dir();
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    let end = i64::try_from(SECONDS).expect("seconds") * alpha2_time::TICKS_PER_SECOND;
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        for range in ["timeline_range", "source_range"] {
            track["clips"][0][range]["end"] = end.into();
        }
    }
    let path = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
    let output = folder.join(if video { "out.mkv" } else { "out.m4a" });
    let request = ExportRequest {
        project_json: project.to_string(),
        assets: HashMap::from([
            (
                "image-source".to_owned(),
                path(tests.join("corpus/cross_topology_parity.png")),
            ),
            ("audio-source".to_owned(), path(sound)),
        ]),
        output_path: path(output.clone()),
        video_codec: video.then(|| "vp9".into()),
        audio_codec: Some("aac".into()),
        include_audio: true,
        include_video: Some(video),
        loudness: loudness.then_some(crate::export_options::LoudnessTarget {
            target_lufs: -14.0,
            true_peak_ceiling_dbtp: None,
        }),
        ..ExportRequest::default()
    };
    let handle = engine
        .export(request, Arc::clone(&stage) as Arc<dyn ExportProgress>)
        .expect("starts");
    let _ = stage.handle.set(Arc::clone(&handle));
    Started {
        engine,
        handle,
        stage,
        output,
        _folder: folder,
    }
}

fn after(frame: u64) -> Step {
    Box::new(move |stage, at| {
        if at >= frame {
            stage.signal.wait();
        }
        Ok(())
    })
}

const WHOLE_SOUND: u64 = (RATE * SECONDS).div_ceil(1_024);

#[test]
fn an_export_reports_from_its_first_second() {
    for (video, loudness) in [(true, false), (true, true), (false, false), (false, true)] {
        let export = start(
            &format!("first-{video}-{loudness}"),
            Stage {
                on_sound: after(8),
                on_event: Box::new(|stage, _| stage.signal.give()),
                ..Stage::default()
            },
            (video, loudness),
        );
        export.outcome().expect("exports");
        let events = export.stage.events.lock().expect("events");
        assert!(events[0].1 <= 8, "{:?}", events[0]);
        let (last, _) = events.last().expect("an event");
        let passes = if loudness { 2 } else { 1 };
        assert_eq!(
            *last,
            ExportProgressEvent {
                frames_done: if video { FRAMES } else { 0 },
                frames_total: if video { FRAMES } else { 0 },
                sound_done: passes * RATE * SECONDS,
                sound_total: passes * RATE * SECONDS,
            }
        );
        for pair in events.windows(2) {
            let [(before, _), (now, _)] = pair else {
                continue;
            };
            assert!(
                before.frames_done <= now.frames_done && before.sound_done <= now.sound_done,
                "{before:?} then {now:?}"
            );
        }
    }
}

#[test]
fn a_loudness_target_moves_the_sound_count_from_the_measuring_pass() {
    let export = start("measured", Stage::default(), (false, true));
    export.outcome().expect("exports");
    let events = export.stage.events.lock().expect("events");
    let measuring = events
        .iter()
        .filter(|(event, encoded)| *encoded == 0 && event.sound_done > 0)
        .map(|(event, _)| event.sound_done)
        .collect::<Vec<_>>();
    assert!(measuring.len() > 100, "{} events", measuring.len());
    assert_eq!(measuring.last(), Some(&(RATE * SECONDS)));
}

#[test]
fn a_failed_picture_stops_the_sound_and_is_the_error() {
    let export = start(
        "picture-fails",
        Stage {
            on_picture: Box::new(|stage, at| {
                if at == 3 {
                    stage.hold_the_other_lane_until_it_is_stopped();
                    return Err(EncodeError::Adapter("the pictures broke".into()));
                }
                Ok(())
            }),
            on_sound: after(8),
            ..Stage::default()
        },
        (true, false),
    );
    let outcome = export.outcome();
    assert!(
        matches!(&outcome, Err(Alpha2Error::Failed { reason, .. }) if reason.contains("the pictures broke")),
        "{outcome:?}"
    );
    let (pictures, sound) = export.encoded();
    assert_eq!(pictures, 3);
    assert!(sound < WHOLE_SOUND, "{sound} of {WHOLE_SOUND}");
    assert!(!export.output.exists());
}

#[test]
fn a_failed_sound_stops_the_pictures_and_is_the_error() {
    let export = start(
        "sound-fails",
        Stage {
            on_picture: after(3),
            on_sound: Box::new(|stage, at| {
                if at == 20 {
                    stage.hold_the_other_lane_until_it_is_stopped();
                    return Err(EncodeError::Adapter("the sound broke".into()));
                }
                Ok(())
            }),
            ..Stage::default()
        },
        (true, false),
    );
    let outcome = export.outcome();
    assert!(
        matches!(&outcome, Err(Alpha2Error::Failed { reason, .. }) if reason.contains("the sound broke")),
        "{outcome:?}"
    );
    let (pictures, sound) = export.encoded();
    assert_eq!(sound, 20);
    assert!(pictures < FRAMES, "{pictures} of {FRAMES}");
    assert!(!export.output.exists());
}

#[test]
fn a_panic_in_the_sound_is_internal() {
    let export = start(
        "sound-panics",
        Stage {
            on_picture: after(3),
            on_sound: Box::new(|stage, at| {
                if at == 20 {
                    stage.hold_the_other_lane_until_it_is_stopped();
                    panic!("the codec fell over");
                }
                Ok(())
            }),
            ..Stage::default()
        },
        (true, false),
    );
    let outcome = export.outcome();
    assert!(
        matches!(&outcome, Err(Alpha2Error::Failed { code, reason, .. })
            if code == "INTERNAL" && reason.contains("the codec fell over")),
        "{outcome:?}"
    );
    assert!(export.encoded().0 < FRAMES);
    assert!(!export.output.exists());
}

#[test]
fn a_cancel_ends_both_lanes() {
    let export = start(
        "cancelled",
        Stage {
            on_sound: after(8),
            on_event: Box::new(|stage, event| {
                if event.frames_done == 3 {
                    stage.handle.wait().cancel();
                    stage.signal.give();
                }
            }),
            ..Stage::default()
        },
        (true, false),
    );
    let outcome = export.outcome();
    assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
    let (pictures, sound) = export.encoded();
    assert!(pictures < FRAMES, "{pictures} of {FRAMES}");
    assert!(sound < WHOLE_SOUND, "{sound} of {WHOLE_SOUND}");
    assert!(!export.output.exists());
}

#[test]
fn a_pause_holds_both_lanes() {
    let export = start(
        "paused",
        Stage {
            on_picture: after(3),
            on_sound: after(8),
            ..Stage::default()
        },
        (true, false),
    );
    export.engine.pause();
    export.stage.signal.give();
    let until = Instant::now() + PATIENCE;
    while !export.handle.is_held() {
        assert!(Instant::now() < until, "the export does not hold");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut held = export.encoded();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = export.encoded();
        if now == held {
            break;
        }
        assert!(
            Instant::now() < until,
            "a lane goes on while the app is paused"
        );
        held = now;
    }
    assert!(held.0 < FRAMES && held.1 < WHOLE_SOUND, "{held:?}");
    assert!(export.handle.is_held());
    export.engine.resume();
    export.outcome().expect("exports");
    assert_eq!(export.encoded(), (FRAMES, WHOLE_SOUND));
}

#[test]
fn a_retry_on_software_repeats_the_sound() {
    let export = start(
        "retried",
        Stage {
            hardware: true,
            on_picture: Box::new(|stage, at| {
                if at == 3 {
                    stage.signal.give();
                    return Err(EncodeError::Adapter("the session broke".into()));
                }
                Ok(())
            }),
            on_sound: after(8),
            ..Stage::default()
        },
        (true, false),
    );
    let outcome = export.outcome().expect("exports on the software encoder");
    let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
    assert_eq!(report["softwareRetry"], true, "{report}");
    assert_eq!(export.encoded(), (3 + FRAMES, WHOLE_SOUND));
    let events = export.stage.events.lock().expect("events");
    let (last, _) = events.last().expect("an event");
    assert_eq!(
        (last.frames_done, last.sound_done),
        (FRAMES, RATE * SECONDS)
    );
}

struct Constant {
    next: i64,
}

impl Constant {
    fn block(&mut self) -> DecodeEvent {
        let start_sample = self.next;
        self.next += 4_096;
        DecodeEvent::Audio(AudioBlock {
            start_sample,
            sample_rate: 48_000,
            speakers: SpeakerLayout::STEREO,
            channels: vec![vec![0.5; 4_096]; 2],
        })
    }
}

impl Decoder for Constant {
    fn streams(&self) -> &[StreamInfo] {
        &[]
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        _cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        self.next =
            alpha2_host_pipeline::audio_windows::ticks_to_samples(request.time.ticks(), 48_000);
        Ok(DecodeResult {
            request,
            event: self.block(),
        })
    }

    fn decode_next(&mut self, _cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        Ok(self.block())
    }
}

impl WindowedAudioDecoder for Constant {
    fn channels(&self) -> usize {
        2
    }

    fn speakers(&self) -> SpeakerLayout {
        SpeakerLayout::STEREO
    }
}

fn read(seconds: i64) -> Vec<AudioNeed> {
    vec![AudioNeed {
        source_id: SourceId::new("v").expect("id"),
        stream: None,
        source_range: alpha2_time::TimeRange::new(
            alpha2_time::MediaTime::ZERO,
            alpha2_time::MediaTime::from_ticks(seconds * alpha2_time::TICKS_PER_SECOND),
        )
        .expect("range"),
    }]
}

#[test]
fn a_memory_warning_shrinks_the_sound_windows() {
    const CEILING: u64 = 256 << 20;

    let cancel = CancelToken::default();
    let frames = FrameBudget::new(128 << 20);
    let mut windows = ShrinkingWindows::new(
        WindowedAudioSources::new(48_000, CEILING, Arc::new(|_, _| Ok(Constant { next: 0 }))),
        &frames,
    );
    windows.prepare(&read(1), &cancel).expect("fits");
    assert_eq!(windows.windows.byte_budget.bytes, 128 << 20);
    frames.halve();
    windows.prepare(&read(1), &cancel).expect("fits");
    assert_eq!(windows.windows.byte_budget.bytes, 64 << 20);
    windows
        .prepare(&read(200), &cancel)
        .expect("a read over the shrunk budget still mixes");
    assert_eq!(windows.windows.byte_budget.bytes, CEILING);
    assert!(windows.windows.retained_bytes > 64 << 20);
    let refused = windows.prepare(&read(2_000), &cancel);
    assert!(refused.is_err(), "a read over the whole budget is refused");
}
