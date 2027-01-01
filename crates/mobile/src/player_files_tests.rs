use std::path::{Path, PathBuf};

use alpha2_host_pipeline::export::SourceFrames;

use super::cut_tests::{Decoders, decoders_opened, one_second_of};
use super::tests::{ids, project_json, test_session};
use super::*;

fn replace_keeping_length_and_date(path: &Path, with: &[u8]) {
    let before = std::fs::metadata(path).expect("metadata");
    let length = usize::try_from(before.len()).expect("length");
    let mut bytes = with.to_vec();
    bytes.resize(length, 0);
    let next = path.with_extension("next");
    std::fs::write(&next, bytes).expect("write");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&next)
        .and_then(|next| next.set_modified(before.modified().expect("date")))
        .expect("set the date");
    std::fs::rename(&next, path).expect("replace");
}

fn stamped(request: &PlayerRequest) -> Showing {
    let mut showing = Showing::new(request.clone(), Vec::new(), 0).expect("loads");
    showing.stamp_files();
    showing
}

fn stale_between(previous: &Showing, next: &Showing) -> HashSet<SourceId> {
    sources_with_replaced_files(previous, next, &HashSet::new())
}

#[test]
fn a_source_whose_file_was_replaced_under_its_name_is_stale() {
    let directory = alpha2_test_support::scratch_dir("player-replaced-files");
    let file = |name: &str| {
        let path = directory.join(name);
        std::fs::write(&path, name).expect("write");
        path
    };
    let text = |path: &PathBuf| path.to_string_lossy().into_owned();
    let (video, image) = (file("video"), file("image"));
    let sources = [("a", "a.mp4"), ("c", "c.svg"), ("d", "d.mp4")];
    let request = PlayerRequest {
        project_json: project_json(&sources),
        assets: HashMap::from([
            ("a".to_owned(), text(&video)),
            ("d".to_owned(), text(&file("other"))),
        ]),
        resources: HashMap::from([(
            "c".to_owned(),
            HashMap::from([("image.png".to_owned(), text(&image))]),
        )]),
        ..PlayerRequest::default()
    };
    let mut shown = stamped(&request);
    for (replaced, source) in [(&video, "a"), (&image, "c")] {
        let same = stamped(&request);
        assert!(stale_between(&shown, &same).is_empty());
        replace_keeping_length_and_date(replaced, b"new");
        let next = stamped(&request);
        assert_eq!(stale_between(&shown, &next), ids(&[source]), "{source}");
        shown = next;
    }
    std::fs::remove_file(&video).expect("remove");
    let gone = stamped(&request);
    assert_eq!(stale_between(&shown, &gone), ids(&["a"]));
    assert!(stale_between(&gone, &stamped(&request)).is_empty());
    std::fs::write(&video, "back").expect("write");
    let back = stamped(&request);
    assert_eq!(stale_between(&gone, &back), ids(&["a"]));
}

#[test]
fn an_update_opens_only_the_file_that_was_replaced_again() {
    let directory = alpha2_test_support::scratch_dir("player-replaced-video");
    let corpus = crate::extract_cases::tests_dir().join("corpus");
    let copy = |name: &str| {
        let path = directory.join(name);
        std::fs::copy(corpus.join("h264-long-gop.mp4"), &path).expect("copy");
        path
    };
    let files = [copy("a.mp4"), copy("b.mp4")];
    let engine = Alpha2::new(crate::EngineConfig::default());
    let decoders = Decoders::default();
    let mut session = test_session(&engine);
    session.video = Some(Arc::new(decoders.clone()));
    let shared = Arc::new(Shared::default());
    let mut state = State::new(&session, one_second_of(&files), &shared);
    let mut index = 0;
    let mut opened = |state: &mut State| {
        for tick in [0, one_second_of(&files).end.ticks() / 2] {
            let time = MediaTime::from_ticks(tick);
            for need in state.showing.snapshot.frame_needs(time).expect("needs") {
                index += 1;
                state
                    .sources
                    .frame(&need, index, &CancelToken::default())
                    .expect("a frame");
            }
        }
        decoders_opened(&decoders)
    };
    assert_eq!(opened(&mut state), 2);
    let update = |state: &mut State| {
        let next = Command::Update(Box::new(one_second_of(&files)), 0);
        state.apply(next, &session, &shared);
    };
    update(&mut state);
    assert_eq!(opened(&mut state), 2, "no file changed");
    let bytes = std::fs::read(&files[1]).expect("read");
    replace_keeping_length_and_date(&files[1], &bytes);
    update(&mut state);
    assert_eq!(opened(&mut state), 3, "one file changed");
}

#[test]
fn a_table_rewritten_in_place_is_read_again() {
    let Some(gpu) = alpha2_test_support::available!(
        alpha2_test_support::Capability::GpuRenderer,
        pollster::block_on(alpha2_gpu::GpuContext::request_product())
    ) else {
        return;
    };
    let renderer = Renderer::new(gpu);
    let directory = alpha2_test_support::scratch_dir("player-rewritten-table");
    let table = directory.join("grade.cube");
    let corpus = crate::extract_cases::tests_dir().join("corpus");
    std::fs::copy(corpus.join("parity-grade.cube"), &table).expect("copy");
    let shared = Shared::default();
    let error = || shared.error.lock().expect("error").take();
    let mut registered = HashMap::new();
    let mut show = || {
        let graded = super::tests::graded("asset://grade", Some(&table));
        register_resources(&mut registered, &renderer, &graded, &shared);
        registered.len()
    };
    assert_eq!((show(), error()), (1, None));
    std::fs::write(&table, "no table").expect("rewrite");
    assert_eq!(show(), 0);
    assert!(error().is_some_and(|error| error.starts_with("effect resource grade")));
}

fn sequence_of(frames: &[PathBuf]) -> PlayerRequest {
    let names = (0..frames.len())
        .map(|frame| frame.to_string())
        .collect::<Vec<_>>();
    let range = serde_json::json!({"start": 0, "end": second(frames.len()).ticks()});
    let mut project: serde_json::Value =
        serde_json::from_str(&project_json(&[("b", "sequence://b")])).expect("JSON");
    project["sources"][0]["provider"] = serde_json::json!({
        "format": "image_sequence", "frames": names, "frame_rate": {"num": 1, "den": 1}
    });
    let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
    clip["timeline_range"] = range.clone();
    clip["source_range"] = range;
    let paths = frames
        .iter()
        .map(|path| path.to_string_lossy().into_owned());
    PlayerRequest {
        project_json: project.to_string(),
        frames: HashMap::from([("b".to_owned(), paths.collect())]),
        ..PlayerRequest::default()
    }
}

fn second(at: usize) -> MediaTime {
    MediaTime::from_ticks(alpha2_time::TICKS_PER_SECOND * i64::try_from(at).expect("seconds"))
}

fn read_frames(showing: &Showing, count: usize) -> ProviderMedia {
    let providers = showing.providers();
    for frame in 0..count {
        for need in showing.snapshot.frame_needs(second(frame)).expect("needs") {
            let cursor = alpha2_host_pipeline::cursor::decode_cursor_key(&need);
            providers
                .frame(&cursor, need.media_time, 0, &CancelToken::default())
                .expect("a frame");
        }
    }
    providers
}

#[test]
fn a_sequence_is_stale_when_a_frame_it_read_was_replaced() {
    let directory = alpha2_test_support::scratch_dir("player-replaced-frames");
    let corpus = crate::extract_cases::tests_dir().join("corpus");
    let frames = ["a", "b", "c"].map(|name| {
        let path = directory.join(name).with_extension("png");
        std::fs::copy(corpus.join("parity-image.png"), &path).expect("copy");
        path
    });
    let request = sequence_of(&frames);
    let shown = stamped(&request);
    let providers = read_frames(&shown, 2);
    let stale =
        || sources_with_replaced_files(&shown, &stamped(&request), &providers.changed_frames());
    assert!(stale().is_empty());
    let bytes = std::fs::read(&frames[1]).expect("read");
    replace_keeping_length_and_date(&frames[2], &bytes);
    assert!(
        stale().is_empty(),
        "no picture of the third frame was shown"
    );
    replace_keeping_length_and_date(&frames[1], &bytes);
    assert_eq!(stale(), ids(&["b"]));
}

#[test]
#[ignore = "a measurement"]
fn measure_the_stamps_an_update_takes_of_a_thousand_frames() {
    const FRAMES: usize = 1_000;
    const UPDATES: usize = 60;

    let directory = alpha2_test_support::scratch_dir("player-thousand-frames");
    let picture = crate::extract_cases::tests_dir().join("corpus/parity-image.png");
    let frames = (0..FRAMES)
        .map(|frame| {
            let path = directory.join(format!("{frame:04}.png"));
            std::fs::copy(&picture, &path).expect("copy");
            path
        })
        .collect::<Vec<_>>();
    let showing = stamped(&sequence_of(&frames));
    for read in [30, FRAMES] {
        let providers = read_frames(&showing, read);
        let taken = (0..UPDATES)
            .map(|_| {
                let started = Instant::now();
                assert!(providers.changed_frames().is_empty());
                started.elapsed().as_secs_f64() * 1_000.0
            })
            .collect::<Vec<_>>();
        crate::measurements::measured(&format!(
            "stamps of {FRAMES} files, {read} read: {}",
            crate::measurements::Spread::of(&taken)
        ));
    }
}
