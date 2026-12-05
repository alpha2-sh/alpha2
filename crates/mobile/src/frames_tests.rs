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

fn scratch(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("alpha2-frames-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("directory");
    directory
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
    alpha2_host_core::stills::decode_still(&std::fs::read(output).expect("png"))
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
    let png = alpha2_host_core::stills::decode_still(&std::fs::read(&written).expect("png"))
        .expect("decodes");
    assert!(png.rgba == still, "the PNG holds the same pixels");
    let (large, heard) = run(&engine, request(4096, vec![at(0)]));
    large.expect("frames");
    assert!(
        matches!(&heard[0], Heard::Frame(frame) if (frame.width, frame.height) == (192, 108)),
        "a canvas smaller than the size keeps its size"
    );
    let _ = std::fs::remove_dir_all(directory);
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
    let _ = std::fs::remove_dir_all(directory);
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
fn a_cancel_stops_after_the_frame_in_hand() {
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
    let _ = std::fs::remove_dir_all(directory);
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
}

fn source_request(kind: &str, file: &str, size: u32, entries: Vec<FrameEntry>) -> FramesRequest {
    FramesRequest {
        project_json: serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48000},
            "sources": [{"id": "s", "locator": "s", "kind": kind},
                {"id": "made", "kind": "adjustment"}],
            "timeline": {"tracks": []}
        })
        .to_string(),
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
    assert_eq!(summary.renderer_open_ms, None);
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
