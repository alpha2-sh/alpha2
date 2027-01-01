use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use super::*;
use crate::session::{EngineConfig, FontFile, RendererMode, StillEntry};

fn tests_file(name: &str) -> PathBuf {
    crate::extract_cases::tests_dir().join(name)
}

fn session() -> Arc<Alpha2> {
    let engine = Alpha2::new(EngineConfig {
        renderer: RendererMode::Cpu,
        ..EngineConfig::default()
    });
    engine
        .set_fonts(vec![FontFile {
            bytes: std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font"),
            face_index: 0,
        }])
        .expect("fonts");
    engine
}

fn project() -> String {
    std::fs::read_to_string(tests_file("cases/host-parity-layout-project.json")).expect("project")
}

fn assets() -> HashMap<String, String> {
    HashMap::from([(
        "still".to_owned(),
        tests_file("corpus/parity-image.png")
            .to_string_lossy()
            .into_owned(),
    )])
}

fn scratch(name: &str) -> alpha2_test_support::ScratchDir {
    alpha2_test_support::scratch_dir(&format!("frames-{name}"))
}

fn request(size: u32, entries: Vec<FrameEntry>) -> FramesRequest {
    FramesRequest {
        project_json: project(),
        assets: assets(),
        size,
        entries,
        ..FramesRequest::default()
    }
}

fn at(time_ticks: i64) -> FrameEntry {
    FrameEntry {
        time_ticks,
        path: None,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Frame(FrameResult),
    Failed(u32, String),
}

struct Listener(Mutex<Sender<Heard>>);

impl FramesListener for Listener {
    fn on_frame(&self, frame: FrameResult) -> Result<(), ListenerFailure> {
        let _ = self.0.lock().expect("sender").send(Heard::Frame(frame));
        Ok(())
    }

    fn on_failed(&self, index: u32, code: String, _reason: String) -> Result<(), ListenerFailure> {
        let _ = self
            .0
            .lock()
            .expect("sender")
            .send(Heard::Failed(index, code));
        Ok(())
    }
}

fn run(
    engine: &Alpha2,
    request: FramesRequest,
) -> (Result<FramesSummary, Alpha2Error>, Vec<Heard>) {
    let (send, heard) = channel();
    let handle = engine
        .frames(request, Arc::new(Listener(Mutex::new(send))))
        .expect("started");
    let outcome = pollster::block_on(handle.outcome());
    (outcome, heard.try_iter().collect())
}

fn still_pixels(engine: &Alpha2, size: StillSize, time_ticks: i64, directory: &Path) -> Vec<u8> {
    let output = directory.join(format!("still-{time_ticks}.png"));
    let answer: serde_json::Value = serde_json::from_str(
        &engine
            .stills(StillsRequest {
                project_json: project(),
                assets: assets(),
                stills: vec![StillEntry {
                    time_ticks,
                    output_path: output.to_string_lossy().into_owned(),
                }],
                overwrite: true,
                size: Some(size),
                ..StillsRequest::default()
            })
            .expect("still"),
    )
    .expect("JSON");
    assert_eq!(answer["stills"][0]["width"], size.width);
    assert_eq!(answer["stills"][0]["height"], size.height);
    alpha2_host_media::stills::decode_still(&std::fs::read(output).expect("png"))
        .expect("decodes")
        .rgba
}

#[test]
fn frames_come_in_time_order_with_the_index_they_were_asked_at() {
    let engine = session();
    let (outcome, heard) = run(&engine, request(96, vec![at(60_000), at(0), at(30_000)]));
    let summary = outcome.expect("frames");
    assert_eq!((summary.made, summary.failed), (3, 0));
    assert_eq!(summary.renderer, "cpu");
    assert!(summary.renderer_open_ms.is_some());
    let order = heard
        .iter()
        .map(|heard| match heard {
            Heard::Frame(frame) => (frame.index, frame.time_ticks, frame.width, frame.height),
            Heard::Failed(index, code) => panic!("{index}: {code}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [(1, 0, 96, 54), (2, 30_000, 96, 54), (0, 60_000, 96, 54)]
    );
    let (again, _) = run(&engine, request(96, vec![at(0)]));
    assert_eq!(again.expect("frames").renderer_open_ms, None);
    assert_eq!(engine.kept().opened(), 1);
}

#[test]
fn a_frame_is_the_still_of_its_time_at_the_size() {
    let engine = session();
    let directory = scratch("still");
    let written = directory.join("frame.png");
    let (outcome, heard) = run(
        &engine,
        request(
            100,
            vec![
                at(30_000),
                FrameEntry {
                    time_ticks: 30_000,
                    path: Some(written.to_string_lossy().into_owned()),
                },
            ],
        ),
    );
    outcome.expect("frames");
    let Heard::Frame(frame) = &heard[0] else {
        panic!("{heard:?}");
    };
    assert_eq!((frame.width, frame.height), (100, 56));
    assert_eq!(frame.frame_time_ticks, 30_000);
    assert_eq!(frame.pixels.len(), 100 * 56 * 4);
    let still = still_pixels(
        &engine,
        StillSize {
            width: 100,
            height: 56,
        },
        30_000,
        &directory,
    );
    assert!(frame.pixels == still, "the picture is the still's pixels");
    let Heard::Frame(file) = &heard[1] else {
        panic!("{heard:?}");
    };
    assert_eq!(file.pixels, Vec::<u8>::new());
    let png = alpha2_host_media::stills::decode_still(&std::fs::read(&written).expect("png"))
        .expect("decodes");
    assert!(png.rgba == still, "the PNG holds the same pixels");
    let (large, heard) = run(&engine, request(4096, vec![at(0)]));
    large.expect("frames");
    assert!(
        matches!(&heard[0], Heard::Frame(frame) if (frame.width, frame.height) == (192, 108)),
        "a canvas smaller than the size keeps its size"
    );
}

#[test]
fn a_still_at_a_size_draws_the_project_at_that_canvas() {
    let engine = session();
    let directory = scratch("sized");
    let size = StillSize {
        width: 63,
        height: 41,
    };
    let pixels = still_pixels(&engine, size, 0, &directory);
    assert_eq!(pixels.len(), 63 * 41 * 4);
    for width in [0, alpha2_model::MAX_CANVAS_DIMENSION + 1] {
        let refused = engine.stills(StillsRequest {
            project_json: project(),
            stills: vec![StillEntry {
                time_ticks: 0,
                output_path: directory.join("never.png").to_string_lossy().into_owned(),
            }],
            size: Some(StillSize { width, height: 10 }),
            ..StillsRequest::default()
        });
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems == &["a still's size is 1 to 16384 pixels each way"]),
            "{refused:?}"
        );
    }
}

struct Holding {
    sent: Mutex<Sender<u32>>,
    release: Arc<Barrier>,
}

impl FramesListener for Holding {
    fn on_frame(&self, frame: FrameResult) -> Result<(), ListenerFailure> {
        let _ = self.sent.lock().expect("sender").send(frame.index);
        self.release.wait();
        Ok(())
    }

    fn on_failed(&self, index: u32, _code: String, _reason: String) -> Result<(), ListenerFailure> {
        panic!("entry {index} failed");
    }
}

#[test]
fn a_cancel_in_a_callback_ends_the_batch_after_it() {
    let engine = session();
    let (sent, received): (Sender<u32>, Receiver<u32>) = channel();
    let release = Arc::new(Barrier::new(2));
    let handle = engine
        .frames(
            request(64, vec![at(0), at(10_000), at(20_000)]),
            Arc::new(Holding {
                sent: Mutex::new(sent),
                release: Arc::clone(&release),
            }),
        )
        .expect("started");
    assert_eq!(received.recv_timeout(Duration::from_secs(60)), Ok(0));
    handle.cancel();
    release.wait();
    let outcome = pollster::block_on(handle.outcome());
    assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
    assert!(received.try_recv().is_err(), "no picture after the cancel");
}

#[test]
fn a_frame_that_fails_reports_its_index_and_the_rest_go_on() {
    let engine = session();
    let directory = scratch("fails");
    let taken = directory.join("taken.png");
    std::fs::write(&taken, b"already here").expect("file");
    let (outcome, heard) = run(
        &engine,
        request(
            64,
            vec![
                at(0),
                FrameEntry {
                    time_ticks: 10_000,
                    path: Some(taken.to_string_lossy().into_owned()),
                },
                at(20_000),
            ],
        ),
    );
    let summary = outcome.expect("frames");
    assert_eq!((summary.made, summary.failed), (2, 1));
    let told = heard
        .iter()
        .map(|heard| match heard {
            Heard::Frame(frame) => (frame.index, String::new()),
            Heard::Failed(index, code) => (*index, code.clone()),
        })
        .collect::<Vec<_>>();
    assert_eq!(told[0], (0, String::new()));
    assert_eq!(told[1].0, 1);
    assert_ne!(told[1].1, "");
    assert_eq!(told[2], (2, String::new()));
    assert_eq!(std::fs::read(&taken).expect("file"), b"already here");
}

#[test]
fn a_request_that_cannot_run_is_refused_before_it_starts() {
    let engine = session();
    let refused = |request: FramesRequest| match engine
        .frames(request, Arc::new(Listener(Mutex::new(channel().0))))
    {
        Err(Alpha2Error::InvalidInput { problems }) => problems.join("; "),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("started"),
    };
    assert_eq!(refused(request(64, vec![])), "frames names no entry");
    assert_eq!(
        refused(request(0, vec![at(0)])),
        "a picture's size is 1 to 16384 pixels, not 0"
    );
    assert_eq!(
        refused(request(64, vec![at(-1)])),
        "a picture's time is from 0, not -1"
    );
    let twice = FrameEntry {
        time_ticks: 0,
        path: Some("same.png".into()),
    };
    assert_eq!(
        refused(request(64, vec![twice.clone(), twice])),
        "two pictures write one file: same.png"
    );
    let to = |path: &str| FrameEntry {
        time_ticks: 0,
        path: Some(path.into()),
    };
    assert_eq!(
        refused(request(64, vec![to("same.png"), to("SAME.a2probe1.png")])),
        "two pictures write one file: same.png and SAME.a2probe1.png (SAME.a2probe1.png is a name an output uses for itself)"
    );
}

fn source_project(kind: &str) -> String {
    serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "s", "locator": "s", "kind": kind},
            {"id": "made", "kind": "adjustment"}],
        "timeline": {"tracks": []}
    })
    .to_string()
}

fn source_request(kind: &str, file: &str, size: u32, entries: Vec<FrameEntry>) -> FramesRequest {
    FramesRequest {
        project_json: source_project(kind),
        assets: HashMap::from([(
            "s".to_owned(),
            tests_file(file).to_string_lossy().into_owned(),
        )]),
        from: FramesFrom::Source {
            source_id: "s".into(),
        },
        size,
        entries,
        ..FramesRequest::default()
    }
}

fn pictures(heard: Vec<Heard>) -> Vec<FrameResult> {
    heard
        .into_iter()
        .map(|heard| match heard {
            Heard::Frame(frame) => frame,
            Heard::Failed(index, code) => panic!("{index}: {code}"),
        })
        .collect()
}

#[test]
fn a_still_source_answers_its_picture_at_every_time() {
    let engine = session();
    let (outcome, heard) = run(
        &engine,
        source_request(
            "image",
            "corpus/exif-orientation-1.jpg",
            1000,
            vec![at(0), at(10_000_000), at(60_000)],
        ),
    );
    let summary = outcome.expect("frames");
    assert_eq!((summary.made, summary.failed), (3, 0));
    let pictures = pictures(heard);
    for picture in &pictures {
        assert_eq!(
            (picture.width, picture.height, picture.frame_time_ticks),
            (64, 48, 0)
        );
        assert_eq!(picture.pixels.len(), 64 * 48 * 4);
        assert_eq!(picture.pixels, pictures[0].pixels);
    }
}

#[test]
fn a_still_source_comes_displayed_and_scaled_to_the_size() {
    let engine = session();
    let shown = |file: &str, size: u32| {
        let (outcome, heard) = run(&engine, source_request("image", file, size, vec![at(0)]));
        outcome.expect("frames");
        let picture = pictures(heard).remove(0);
        (picture.width, picture.height)
    };
    assert_eq!(shown("corpus/exif-orientation-6.jpg", 1000), (64, 48));
    assert_eq!(shown("corpus/exif-orientation-6.jpg", 32), (32, 24));
    assert_eq!(shown("corpus/exif-orientation-1.jpg", 32), (32, 24));
}

#[test]
fn a_source_without_a_picture_is_refused_before_it_starts() {
    let engine = session();
    let refused = |request: FramesRequest| match engine
        .frames(request, Arc::new(Listener(Mutex::new(channel().0))))
    {
        Err(Alpha2Error::InvalidInput { problems }) => problems.join("; "),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("started"),
    };
    let audio = source_request("audio", "corpus/audio-gap.mkv", 64, vec![at(0)]);
    assert_eq!(
        refused(audio),
        "source s is audio and has no picture to read"
    );
    let mut adjustment = source_request("image", "corpus/parity-image.png", 64, vec![at(0)]);
    adjustment.from = FramesFrom::Source {
        source_id: "made".into(),
    };
    assert_eq!(
        refused(adjustment),
        "source made is adjustment and has no picture to read"
    );
    let mut missing = source_request("image", "corpus/parity-image.png", 64, vec![at(0)]);
    missing.from = FramesFrom::Source {
        source_id: "gone".into(),
    };
    assert_eq!(refused(missing), "the project has no source gone");
}

#[test]
fn source_pictures_are_drawn_on_the_kept_renderer() {
    let engine = session();
    let request = || {
        source_request(
            "image",
            "corpus/exif-orientation-6.jpg",
            32,
            vec![at(0), at(120_000)],
        )
    };
    let (outcome, _) = run(&engine, request());
    let first = outcome.expect("frames");
    assert!(first.renderer_open_ms.is_some(), "{first:?}");
    let (outcome, _) = run(&engine, request());
    let second = outcome.expect("frames");
    assert_eq!(second.renderer_open_ms, None);
    assert_eq!(engine.kept().opened(), 1);
}

#[test]
fn a_source_picture_is_close_to_the_picture_an_extractor_is_given() {
    let file = tests_file("corpus/exif-orientation-6.jpg");
    let still = alpha2_host_media::stills::decode_still(&std::fs::read(&file).expect("jpeg"))
        .expect("decodes");
    let given = alpha2_host_pipeline::extract::present_for_extraction(
        &alpha2_render::CpuRenderer::new(1),
        Arc::new(still.into_video_frame()),
        alpha2_time::MediaTime::ZERO,
        32,
    )
    .expect("presented");
    for renderer in [RendererMode::Cpu, RendererMode::Auto] {
        let engine = Alpha2::new(EngineConfig {
            renderer,
            ..EngineConfig::default()
        });
        let (outcome, heard) = run(
            &engine,
            source_request("image", "corpus/exif-orientation-6.jpg", 32, vec![at(0)]),
        );
        outcome.expect("frames");
        let picture = pictures(heard).remove(0);
        assert_eq!((picture.width, picture.height), (given.width, given.height));
        let difference = picture
            .pixels
            .iter()
            .zip(&given.rgba)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / f64::from(u32::try_from(picture.pixels.len()).expect("small"));
        assert!(
            difference < 2.0,
            "{renderer:?}: mean difference {difference}"
        );
    }
}

#[test]
fn a_source_is_one_clip_filling_a_canvas_of_its_displayed_shape() {
    let cancel = CancelToken::default();
    let probe = |name: &str| shown(&tests_file(&format!("corpus/{name}")), &cancel).expect("probe");
    let wide = probe("h264-bt709-vui-sar.mp4");
    assert_eq!(wide.size, (171, 96));
    assert_eq!(probe("h264-bt709-transverse.mp4").size, (96, 128));
    assert_eq!(probe("exif-orientation-6.jpg").size, (64, 48));
    let project = Project::from_json(&source_project("video")).expect("project");
    let id = SourceId::new("s").expect("id");
    let clip = clip_project(&project, (&id, MediaKind::Video), wide, 100).expect("clip");
    assert_eq!((clip.settings.width, clip.settings.height), (100, 56));
    assert_eq!(clip.settings.frame_rate.numerator(), 120_000);
    assert_eq!(
        project_problems(&clip.to_json().expect("json")),
        Vec::<String>::new()
    );
    let duration = wide.end_ticks.expect("end");
    assert_eq!(clip_time(MediaKind::Video, wide, 4_000), 4_000);
    assert_eq!(
        clip_time(MediaKind::Video, wide, duration + 9),
        duration - 1
    );
    assert_eq!(clip_time(MediaKind::Image, wide, 4_000), 0);
}

#[test]
fn cancelling_frames_while_paused_returns_aborted_without_resume() {
    let engine = session();
    engine.pause();
    let (send, _heard) = channel();
    let handle = engine
        .frames(
            request(64, vec![at(0), at(4_000)]),
            Arc::new(Listener(Mutex::new(send))),
        )
        .expect("started");
    std::thread::sleep(Duration::from_millis(50));
    assert!(!handle.is_finished());
    let (done_tx, done_rx) = channel();
    let waiter = {
        let handle = Arc::clone(&handle);
        std::thread::spawn(move || {
            let outcome = pollster::block_on(handle.outcome());
            let _ = done_tx.send(outcome);
        })
    };
    let started = Instant::now();
    handle.cancel();
    let outcome = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("cancel while paused did not unblock frames");
    assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
    waiter.join().expect("waiter");
}

#[test]
fn a_provider_source_is_pictured_or_refused_before_it_starts() {
    let engine = session();
    for (format, kind, file) in [
        ("animated_image", "video", "corpus/extensions/animation.gif"),
        ("svg", "image", "corpus/extensions/shapes.svg"),
    ] {
        let mut project: serde_json::Value =
            serde_json::from_str(&source_project(kind)).expect("JSON");
        project["sources"][0]["provider"] = serde_json::json!({ "format": format });
        let request = FramesRequest {
            project_json: project.to_string(),
            ..source_request(kind, file, 64, vec![at(0)])
        };
        let (send, heard) = channel();
        let outcome = match engine.frames(request, Arc::new(Listener(Mutex::new(send)))) {
            Err(Alpha2Error::InvalidInput { .. }) => continue,
            Err(other) => panic!("{format}: {other:?}"),
            Ok(handle) => pollster::block_on(handle.outcome()),
        };
        let heard: Vec<Heard> = heard.try_iter().collect();
        assert!(
            matches!(&outcome, Ok(summary) if summary.made == 1),
            "{format}: accepted, then {outcome:?} with {heard:?}"
        );
    }
}

#[test]
fn stills_are_checked_as_the_host_checks_them_before_any_render() {
    let engine = session();
    let directory = scratch("still-checks");
    let path = |name: &str| directory.join(name).to_string_lossy().into_owned();
    let entry = |time_ticks: i64, output: &str| StillEntry {
        time_ticks,
        output_path: path(output),
    };
    let cases = [
        (
            "two stills to one file",
            vec![entry(0, "same.png"), entry(30_000, "same.png")],
        ),
        ("a negative time", vec![entry(-1, "negative.png")]),
        (
            "more than 256 stills",
            (0..257)
                .map(|index| entry(0, &format!("many-{index}.png")))
                .collect(),
        ),
    ];
    let mut unchecked = Vec::new();
    for (case, stills) in cases {
        let answer = engine.stills(StillsRequest {
            project_json: project(),
            assets: assets(),
            stills,
            size: Some(StillSize {
                width: 64,
                height: 36,
            }),
            ..StillsRequest::default()
        });
        let written = std::fs::read_dir(&directory).expect("directory").count();
        if !matches!(answer, Err(Alpha2Error::InvalidInput { .. })) || written != 0 {
            unchecked.push(format!("{case}: {answer:?}, {written} files written"));
        }
        for file in std::fs::read_dir(&directory).expect("directory") {
            std::fs::remove_file(file.expect("entry").path()).expect("remove");
        }
    }
    assert!(unchecked.is_empty(), "{unchecked:#?}");
}

#[test]
fn two_stills_at_two_times_to_two_files_render() {
    let engine = session();
    let directory = scratch("still-pair");
    let path = |name: &str| directory.join(name).to_string_lossy().into_owned();
    engine
        .stills(StillsRequest {
            project_json: project(),
            assets: assets(),
            stills: vec![
                StillEntry {
                    time_ticks: 0,
                    output_path: path("first.png"),
                },
                StillEntry {
                    time_ticks: 30_000,
                    output_path: path("second.png"),
                },
            ],
            size: Some(StillSize {
                width: 64,
                height: 36,
            }),
            ..StillsRequest::default()
        })
        .expect("stills");
    assert!(directory.join("first.png").is_file());
    assert!(directory.join("second.png").is_file());
}

struct Asking {
    engine: Arc<Alpha2>,
    ask: fn(&Arc<Alpha2>, &Path),
    directory: PathBuf,
    given: Mutex<Vec<u32>>,
}

impl FramesListener for Asking {
    fn on_frame(&self, frame: FrameResult) -> Result<(), ListenerFailure> {
        (self.ask)(&self.engine, &self.directory);
        self.given.lock().expect("lock").push(frame.index);
        Ok(())
    }

    fn on_failed(&self, index: u32, code: String, reason: String) -> Result<(), ListenerFailure> {
        panic!("entry {index} failed: {code} {reason}");
    }
}

fn finish_beside(name: &str, ask: fn(&Arc<Alpha2>, &Path)) -> Option<u64> {
    let engine = session();
    let directory = scratch(name);
    let listener = Arc::new(Asking {
        engine: Arc::clone(&engine),
        ask,
        directory: directory.to_path_buf(),
        given: Mutex::default(),
    });
    let handle = engine
        .frames(
            request(64, vec![at(0), at(10_000), at(20_000)]),
            Arc::clone(&listener) as Arc<dyn FramesListener>,
        )
        .expect("started");
    let until = Instant::now() + Duration::from_secs(60);
    while !handle.is_finished() {
        assert!(Instant::now() < until, "the batch does not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    let summary = pollster::block_on(handle.outcome()).expect("frames");
    assert_eq!((summary.made, summary.failed), (3, 0));
    assert_eq!(*listener.given.lock().expect("lock"), [0, 1, 2]);
    assert_eq!(engine.kept().opened(), 1);
    engine.kept().jobs()
}

#[test]
fn a_slow_listener_does_not_close_the_decoders() {
    let jobs = finish_beside("ask-nothing", |_, _| {
        std::thread::sleep(Duration::from_millis(50));
    });
    assert_eq!(jobs, Some(1));
}

#[test]
fn frames_whose_listener_asks_for_a_still_finish() {
    finish_beside("ask-still", |engine, directory| {
        let size = StillSize {
            width: 64,
            height: 36,
        };
        still_pixels(engine, size, 0, directory);
    });
}

#[test]
fn frames_whose_listener_waits_for_other_frames_finish() {
    finish_beside("ask-frames", |engine, _| {
        let (outcome, heard) = run(engine, request(32, vec![at(0), at(10_000)]));
        assert_eq!(outcome.expect("frames").made, 2);
        assert_eq!(heard.len(), 2);
    });
}

#[test]
fn a_listener_that_panics_ends_the_batch_as_internal() {
    let engine = session();
    let handle = engine
        .frames(
            request(64, vec![at(0), at(10_000), at(20_000)]),
            Arc::new(Asking {
                engine: Arc::clone(&engine),
                ask: |_, _| panic!("the app broke"),
                directory: PathBuf::new(),
                given: Mutex::default(),
            }),
        )
        .expect("started");
    let outcome = pollster::block_on(handle.outcome());
    assert!(
        matches!(&outcome, Err(Alpha2Error::Failed { code, reason, .. })
            if code == "INTERNAL" && reason.contains("the app broke")),
        "{outcome:?}"
    );
    let (again, _) = run(&engine, request(64, vec![at(0)]));
    assert_eq!(again.expect("frames").made, 1);
}

#[test]
fn a_time_before_the_last_picture_of_a_late_track_is_not_clamped() {
    let late = shown(
        &tests_file("corpus/late-video.mp4"),
        &CancelToken::default(),
    )
    .expect("probe");
    for (asked, read) in [
        (239_999, 239_999),
        (288_000, 288_000),
        (299_999, 299_999),
        (300_000, 299_999),
    ] {
        assert_eq!(clip_time(MediaKind::Video, late, asked), read);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn peak_memory() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .expect("status")
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.trim().strip_suffix("kB")?.trim().parse::<u64>().ok())
        .expect("VmHWM")
        * 1024
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn gif_of_40_one_pixel_frames_on_a_1080p_canvas() -> Vec<u8> {
    let mut bytes = b"GIF89a\x80\x07\x38\x04\x80\0\0\x10\x20\x30\xff\xff\xff".to_vec();
    for frame in 0..40_u8 {
        bytes.extend_from_slice(b"\x21\xf9\x04\x04\x0a\0\0\0\x2c");
        bytes.extend_from_slice(&[frame, 0, 0, 0, 1, 0, 1, 0, 0]);
        bytes.extend_from_slice(b"\x02\x02\x44\x01\0");
    }
    bytes.push(0x3b);
    bytes
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn animated_images_shown_together_fit_the_provider_budget_of_a_still() {
    crate::own_process::in_own_process(|| {
        const SOURCES: usize = 4;
        const FRAME_BYTES: u64 = 1920 * 1080 * 4;
        let engine = session();
        let directory = scratch("animations");
        let gif = directory.join("tiny.gif");
        std::fs::write(&gif, gif_of_40_one_pixel_frames_on_a_1080p_canvas()).expect("gif");
        let still = |shown: usize| {
            let ids = (0..shown).map(|id| format!("a{id}")).collect::<Vec<_>>();
            let project = serde_json::json!({
                "schema_version": 1, "id": "animations", "name": "Animations",
                "settings": {"width": 192, "height": 108, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                "sources": ids.iter().map(|id| serde_json::json!({
                    "id": id, "locator": format!("asset://{id}"), "kind": "video",
                    "provider": {"format": "animated_image"}
                })).collect::<Vec<_>>(),
                "timeline": {"tracks": ids.iter().map(|id| serde_json::json!({
                    "id": format!("t-{id}"), "name": id, "kind": "video", "clips": [{
                        "id": format!("c-{id}"), "source_id": id,
                        "timeline_range": {"start": 0, "end": 480_000},
                        "source_range": {"start": 0, "end": 480_000}}]
                })).collect::<Vec<_>>()}
            });
            let output = directory.join(format!("{shown}.png"));
            engine
                .stills(StillsRequest {
                    project_json: project.to_string(),
                    assets: ids
                        .iter()
                        .map(|id| (id.clone(), gif.to_string_lossy().into_owned()))
                        .collect(),
                    stills: vec![StillEntry {
                        time_ticks: 0,
                        output_path: output.to_string_lossy().into_owned(),
                    }],
                    overwrite: true,
                    size: Some(StillSize {
                        width: 192,
                        height: 108,
                    }),
                    ..StillsRequest::default()
                })
                .expect("still");
            peak_memory()
        };
        let before = peak_memory();
        let one = still(1) - before;
        let several = still(SOURCES) - before;
        std::fs::remove_dir_all(&directory).ok();
        let budget = 256 << 20;
        let shown_uploaded_and_decoding = SOURCES as u64 * 4 * FRAME_BYTES;
        let allowed = budget + shown_uploaded_and_decoding;
        assert!(
            several <= allowed,
            "{several} bytes held for {SOURCES} files and {one} for one, more than {allowed}"
        );
    });
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod lost_devices {
    use super::*;
    use crate::own_process::in_own_process;

    const PICTURES: u32 = 5;
    const WATCHDOG_NO_TEST_REACHES_MS: u32 = 1_000_000;

    fn gpu_session() -> Option<Arc<Alpha2>> {
        alpha2_gpu::set_watchdog_ms(WATCHDOG_NO_TEST_REACHES_MS);
        let engine = Alpha2::new(EngineConfig {
            renderer: RendererMode::Gpu,
            ..EngineConfig::default()
        });
        engine
            .set_fonts(vec![FontFile {
                bytes: std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font"),
                face_index: 0,
            }])
            .expect("fonts");
        engine.kept().lossy.enable();
        let opened = five_frames(&engine, &project());
        if engine.kept().lossy.newest().is_none() {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::Vulkan,
                "no Vulkan 1.2 device: {opened:?}"
            );
            return None;
        }
        assert_eq!(opened, Ok((PICTURES, 0, vec![])));
        Some(engine)
    }

    fn picture_project() -> String {
        let second = serde_json::json!({"start": 0, "end": 120_000});
        serde_json::json!({
            "schema_version": 1, "id": "picture", "name": "Picture",
            "settings": {"width": 192, "height": 108, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48_000},
            "sources": [{"id": "still", "locator": "fixture://still", "kind": "image"}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "c", "source_id": "still", "timeline_range": second,
                    "source_range": second}]}]}
        })
        .to_string()
    }

    fn five_frames(engine: &Alpha2, project: &str) -> Result<(u32, u32, Vec<String>), String> {
        let request = FramesRequest {
            project_json: project.to_owned(),
            ..request(
                64,
                (0..PICTURES)
                    .map(|index| at(i64::from(index) * 5_000))
                    .collect(),
            )
        };
        let (outcome, heard) = run(engine, request);
        let failures = heard
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Frame(_) => None,
                Heard::Failed(_, code) => Some(code),
            })
            .collect();
        outcome
            .map(|summary| (summary.made, summary.failed, failures))
            .map_err(|error| error.to_string())
    }

    fn five_stills(engine: &Alpha2, (name, project): (&str, &str)) -> Result<String, String> {
        let directory = scratch(name);
        let stills = (0..PICTURES)
            .map(|index| StillEntry {
                time_ticks: i64::from(index) * 5_000,
                output_path: directory
                    .join(format!("{index}.png"))
                    .to_string_lossy()
                    .into_owned(),
            })
            .collect();
        engine
            .stills(StillsRequest {
                project_json: project.to_owned(),
                assets: assets(),
                stills,
                ..StillsRequest::default()
            })
            .map_err(|error| error.to_string())
    }

    fn goes_on(name: &str, project: &str) {
        let Some(engine) = gpu_session() else {
            return;
        };
        let whole = Ok((PICTURES, 0, vec![]));
        let newest = || engine.kept().lossy.newest().expect("a switch");
        let before = newest().submissions();
        assert_eq!(five_frames(&engine, project), whole, "without a loss");
        let frames = newest().submissions() - before;
        for lost_after in [1, frames / 2, frames - 1] {
            let opened = engine.kept().opened();
            newest().lose_after_submissions(lost_after);
            assert_eq!(
                five_frames(&engine, project),
                whole,
                "lost after {lost_after} of {frames} submissions"
            );
            assert_eq!(engine.kept().opened(), opened + 1);
            newest().lose_after_submissions(lost_after);
            five_stills(&engine, (name, project)).expect("stills with one loss");
            assert_eq!(engine.kept().opened(), opened + 2);
        }
        assert_eq!(five_frames(&engine, project), whole, "after the losses");
    }

    #[test]
    fn a_batch_of_pictures_goes_on_with_a_new_device_when_the_first_is_lost() {
        in_own_process(|| {
            goes_on("lost-pictures", &picture_project());
        });
    }

    #[test]
    fn a_batch_with_text_goes_on_with_a_new_device_when_the_first_is_lost() {
        in_own_process(|| {
            goes_on("lost-text", &project());
        });
    }

    #[test]
    fn a_second_loss_in_a_batch_fails_the_remaining_pictures() {
        in_own_process(|| {
            let Some(engine) = gpu_session() else {
                return;
            };
            let lossy = &engine.kept().lossy;
            lossy.lose_next_after(1);
            lossy.newest().expect("a switch").lose_after_submissions(1);
            let opened = engine.kept().opened();
            let (made, failed, codes) =
                five_frames(&engine, &picture_project()).expect("a batch with failures");
            assert_eq!(made + failed, PICTURES);
            assert!(failed > 0);
            assert!(
                codes.iter().all(|code| code == "GPU_DEVICE_LOST"),
                "{codes:?}"
            );
            assert_eq!(engine.kept().opened(), opened + 1);
            assert_eq!(
                five_frames(&engine, &picture_project()),
                Ok((PICTURES, 0, vec![])),
                "the next batch"
            );
        });
    }
}
