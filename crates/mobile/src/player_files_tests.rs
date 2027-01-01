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

#[test]
fn a_source_whose_file_was_replaced_under_its_name_is_stale() {
    let directory = alpha2_test_support::scratch_dir("player-replaced-files");
    let file = |name: &str| {
        let path = directory.join(name);
        std::fs::write(&path, name).expect("write");
        path
    };
    let text = |path: &PathBuf| path.to_string_lossy().into_owned();
    let (video, first, second, image) =
        (file("video"), file("first"), file("second"), file("image"));
    let sources = [("a", "a.mp4"), ("b", "b"), ("c", "c.svg"), ("d", "d.mp4")];
    let request = PlayerRequest {
        project_json: project_json(&sources),
        assets: HashMap::from([
            ("a".to_owned(), text(&video)),
            ("d".to_owned(), text(&file("other"))),
        ]),
        frames: HashMap::from([(
            "b".to_owned(),
            vec![text(&first), String::new(), text(&second)],
        )]),
        resources: HashMap::from([(
            "c".to_owned(),
            HashMap::from([("image.png".to_owned(), text(&image))]),
        )]),
        ..PlayerRequest::default()
    };
    let mut shown = stamped(&request);
    for (replaced, source) in [(&video, "a"), (&second, "b"), (&image, "c")] {
        let same = stamped(&request);
        assert!(sources_with_replaced_files(&shown, &same).is_empty());
        replace_keeping_length_and_date(replaced, b"new");
        let next = stamped(&request);
        assert_eq!(
            sources_with_replaced_files(&shown, &next),
            ids(&[source]),
            "{source}"
        );
        shown = next;
    }
    std::fs::remove_file(&video).expect("remove");
    let gone = stamped(&request);
    assert_eq!(sources_with_replaced_files(&shown, &gone), ids(&["a"]));
    assert!(sources_with_replaced_files(&gone, &stamped(&request)).is_empty());
    std::fs::write(&video, "back").expect("write");
    let back = stamped(&request);
    assert_eq!(sources_with_replaced_files(&gone, &back), ids(&["a"]));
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

#[test]
#[ignore = "a measurement"]
fn measure_the_stamps_of_a_thousand_frames() {
    const FRAMES: usize = 1_000;
    const UPDATES: usize = 60;

    let directory = alpha2_test_support::scratch_dir("player-thousand-frames");
    let frames = (0..FRAMES)
        .map(|frame| {
            let path = directory.join(format!("{frame:04}.png"));
            std::fs::write(&path, "frame").expect("write");
            path.to_string_lossy().into_owned()
        })
        .collect::<Vec<_>>();
    let request = PlayerRequest {
        frames: HashMap::from([("sequence".to_owned(), frames)]),
        ..PlayerRequest::default()
    };
    let taken = (0..UPDATES)
        .map(|_| {
            let started = Instant::now();
            drop(FileStamps::of(&request));
            started.elapsed().as_secs_f64() * 1_000.0
        })
        .collect::<Vec<_>>();
    crate::measurements::measured(&format!(
        "stamps of {FRAMES} files: {}",
        crate::measurements::Spread::of(&taken)
    ));
}
