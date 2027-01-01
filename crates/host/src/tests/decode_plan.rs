use super::*;
use crate::decode::Acceptance;

fn frame_needs(index: u64, needs: &[(&str, i64)]) -> ExportFrameNeeds {
    let source = SourceId::new("video-source").expect("source ID");
    ExportFrameNeeds {
        index,
        time: MediaTime::from_ticks(i64::try_from(index).expect("index fits") * 4_000),
        needs: needs
            .iter()
            .map(|(clip, ticks)| FrameNeed {
                reader: None,
                clip_id: ClipId::new(*clip).expect("clip ID"),
                source_id: source.clone(),
                media_time: MediaTime::from_ticks(*ticks),
                following: false,
                reduction: 1,
                covers: false,
            })
            .collect(),
    }
}

#[test]
fn a_backward_run_lasts_while_its_cursor_does_not_move_forward() {
    let frames = vec![
        frame_needs(5, &[("a", 20_000), ("b", 0)]),
        frame_needs(6, &[("a", 16_000), ("b", 4_000)]),
        frame_needs(7, &[("a", 12_000)]),
        // A slow reverse asks for one time twice; it is one target.
        frame_needs(8, &[("a", 12_000)]),
        frame_needs(9, &[("a", 8_000)]),
        // A ping-pong turn ends the run.
        frame_needs(10, &[("a", 12_000)]),
    ];
    assert_eq!(
        backward_run(&frames, 5, &cursor_of("a")),
        BackwardRun {
            times: [20_000, 16_000, 12_000, 8_000]
                .map(MediaTime::from_ticks)
                .to_vec(),
            until: 9,
        }
    );
    assert_eq!(
        ticks(&backward_run(&frames, 7, &cursor_of("a")).times),
        [12_000, 8_000]
    );
    // A cursor a frame does not ask for has stopped: its clip ended.
    assert_eq!(backward_run(&frames, 6, &cursor_of("b")).until, 6);
}

#[test]
fn a_decoded_frame_set_from_another_generation_is_refused() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let set = |generation, index| crate::decode::DecodedFrameSet {
        generation,
        index,
        time: MediaTime::ZERO,
        frames: Vec::new(),
        stills: Vec::new(),
        cover: None,
        bytes: 0,
        decode_time: Duration::ZERO,
        stage_timings: alpha2_native::DecodeStageTimings::default(),
        reverse_cache_hits: 0,
        reverse_windows_built: 0,
        reverse_cache_bytes: 0,
        software_decoded_frames: 0,
        hardware_decoded_frames: 0,
        hardware_fallbacks: HardwareFallbackCounts::default(),
        decoder_session_reopens: 0,
        decoder_handovers: 0,
    };
    let mut scheduler = DecodeScheduler::new(2, &project);
    scheduler.generation = 3;
    scheduler.outstanding = 2;
    let stale = scheduler
        .accept(&set(1, 0), 0)
        .expect_err("generation 1 is stale");
    assert!(stale.message.contains("generation 1"), "{stale}");
    assert!(scheduler.accept(&set(3, 0), 0).is_ok());
    assert!(
        scheduler.accept(&set(3, 2), 1).is_err(),
        "a frame out of order"
    );
}

/// The host holds exactly the previous frame's stills.
#[test]
fn a_still_is_decoded_each_time_it_comes_into_the_picture() {
    let kinds = HashMap::from([
        (SourceId::new("a").expect("id"), MediaKind::Image),
        (SourceId::new("b").expect("id"), MediaKind::Image),
        (SourceId::new("v").expect("id"), MediaKind::Video),
    ]);
    let need = |source: &str, clip: &str| alpha2_eval::FrameNeed {
        source_id: SourceId::new(source).expect("id"),
        clip_id: ClipId::new(clip).expect("id"),
        media_time: MediaTime::ZERO,
        reader: None,
        following: false,
        reduction: 1,
        covers: false,
    };
    let names = |needs: &[alpha2_eval::FrameNeed]| {
        needs
            .iter()
            .map(|need| format!("{}/{}", need.source_id.as_str(), need.clip_id.as_str()))
            .collect::<Vec<_>>()
    };
    let ids = |stills: &[SourceId]| {
        stills
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    let frame = vec![
        need("b", "1"),
        need("a", "2"),
        need("a", "3"),
        need("v", "4"),
    ];
    let (stills, asked) = crate::decode::still_needs_for_job(frame.clone(), &kinds, None);
    assert_eq!(ids(&stills), ["a", "b"]);
    assert_eq!(names(&asked), ["b/1", "a/2", "v/4"]);
    let held = [SourceId::new("a").expect("id")];
    let (stills, asked) = crate::decode::still_needs_for_job(frame, &kinds, Some(&held));
    assert_eq!(ids(&stills), ["a", "b"]);
    assert_eq!(names(&asked), ["b/1", "v/4"]);
}

#[test]
fn backward_runs_are_planned_once_and_single_steps_are_left_to_seeks() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    // Clip `a` plays reversed from frame 0; clip `b` wraps a loop at frame 2.
    let horizon = (0..6)
        .zip([8_000, 12_000, 0, 4_000, 8_000, 12_000])
        .map(|(index, loop_time)| {
            frame_needs(
                index,
                &[
                    (
                        "a",
                        40_000 - i64::try_from(index).expect("index fits") * 4_000,
                    ),
                    ("b", loop_time),
                ],
            )
        })
        .collect::<Vec<_>>();
    let mut scheduler = DecodeScheduler::new(2, &project);
    let mut evaluations = 0;
    let mut plan = |scheduler: &mut DecodeScheduler,
                    position: usize,
                    horizon_cache: &mut Option<Vec<ExportFrameNeeds>>| {
        let runs = scheduler
            .plan_backward_runs(&horizon[..], position, horizon_cache, || {
                evaluations += 1;
                Ok(horizon.clone())
            })
            .expect("plans");
        for need in &horizon[position].needs {
            scheduler
                .last_cursor_times
                .insert(crate::decode::decode_cursor_key(need), need.media_time);
        }
        runs
    };
    let mut cache = None;
    let first = plan(&mut scheduler, 0, &mut cache);
    assert_eq!(
        ticks(&first[&cursor_of("a")]),
        [40_000, 36_000, 32_000, 28_000, 24_000, 20_000]
    );
    assert!(!first.contains_key(&cursor_of("b")));
    assert_eq!(scheduler.planned_runs[&cursor_of("a")], 5);
    assert!(plan(&mut scheduler, 1, &mut cache).is_empty());
    // A loop's wrap is one step back and then forward again, so a seek, not a run.
    assert!(plan(&mut scheduler, 2, &mut cache).is_empty());
    assert!(!scheduler.planned_runs.contains_key(&cursor_of("b")));
    assert_eq!(evaluations, 1, "the horizon is evaluated once per refill");
}

#[test]
fn shared_source_clips_keep_independent_decoder_cursors() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let source = SourceId::new("video-source").expect("source ID");
    let first_clip = ClipId::new("clip-a").expect("clip ID");
    let second_clip = ClipId::new("clip-b").expect("clip ID");
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("long-gop.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let cancel = CancelToken::default();

    for (index, (first_time, second_time)) in [
        (MediaTime::ZERO, MediaTime::from_ticks(60_000)),
        (MediaTime::from_ticks(4_000), MediaTime::from_ticks(64_000)),
    ]
    .into_iter()
    .enumerate()
    {
        let decoded = state
            .decode_job(
                DecodeJob {
                    generation: 0,
                    index: u64::try_from(index).expect("index fits"),
                    time: first_time,
                    needs: vec![
                        FrameNeed {
                            reader: None,
                            clip_id: first_clip.clone(),
                            source_id: source.clone(),
                            media_time: first_time,
                            following: false,
                            reduction: 1,
                            covers: false,
                        },
                        FrameNeed {
                            reader: None,
                            clip_id: second_clip.clone(),
                            source_id: source.clone(),
                            media_time: second_time,
                            following: false,
                            reduction: 1,
                            covers: false,
                        },
                    ],
                    reverse_runs: HashMap::new(),
                },
                &cancel,
            )
            .expect("both clip cursors decode");
        assert_eq!(decoded.frames.len(), 2);
        for frame in &decoded.frames {
            let clip = if frame.requested == first_time {
                &first_clip
            } else {
                &second_clip
            };
            let cached = &state
                .decoded
                .get(&(source.clone(), clip.clone(), None))
                .expect("cursor retains decoded frame")
                .frame;
            assert!(Arc::ptr_eq(&frame.frame, cached));
        }
        let backing = Arc::clone(&decoded.frames[0].frame);
        let aliases = [(); 2].map(|()| DecodedSourceFrame {
            source: source.clone(),
            clip: first_clip.clone(),
            requested: first_time,
            kind: MediaKind::Video,
            frame: Arc::clone(&backing),
            following: None,
        });
        assert_eq!(
            unique_decoded_frame_bytes(&aliases),
            backing.retained_bytes()
        );
        assert_eq!(state.decoders.len(), 2);
        assert_eq!(state.decoded.len(), 2);
    }
    assert_eq!(
        state
            .decoded
            .get(&(source.clone(), first_clip, None))
            .expect("first cursor")
            .requested,
        MediaTime::from_ticks(4_000)
    );
    assert_eq!(
        state
            .decoded
            .get(&(source, second_clip, None))
            .expect("second cursor")
            .requested,
        MediaTime::from_ticks(64_000)
    );
}

#[test]
fn repeated_requests_retain_one_physical_decoded_frame() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let source = SourceId::new("video-source").expect("source ID");
    let clip = ClipId::new("clip-a").expect("clip ID");
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("long-gop.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let cancel = CancelToken::default();
    let first_request = MediaTime::from_ticks(2_000);
    let first = state
        .decode_need(
            &FrameNeed {
                reader: None,
                clip_id: clip.clone(),
                source_id: source.clone(),
                media_time: first_request,
                following: false,
                reduction: 1,
                covers: false,
            },
            &cancel,
        )
        .expect("first request decodes")
        .expect("video frame exists");
    assert_eq!(first.frame.pts(), MediaTime::ZERO);

    let alias = state
        .decode_need(
            &FrameNeed {
                reader: None,
                clip_id: clip,
                source_id: source,
                media_time: MediaTime::from_ticks(3_000),
                following: false,
                reduction: 1,
                covers: false,
            },
            &cancel,
        )
        .expect("alias request decodes")
        .expect("aliased video frame exists");
    assert_ne!(first.requested, alias.requested);
    assert_eq!(first.frame.pts(), alias.frame.pts());
    assert!(Arc::ptr_eq(&first.frame, &alias.frame));
}

#[test]
fn installed_frames_are_found_by_a_borrowed_source_and_kept_only_while_asked_for() {
    let video = SourceId::new("video").expect("source ID");
    let other = SourceId::new("other").expect("source ID");
    let at = MediaTime::from_ticks;
    let mut frames = crate::frames::RequestedFrames::default();
    frames.insert(&video, at(0), "video 0");
    frames.insert(&video, at(4_000), "video 4000");
    frames.insert(&other, at(0), "other 0");
    frames.insert(&video, at(0), "video 0 again");
    assert_eq!(frames.get(&video, at(0)), Some(&"video 0 again"));
    assert_eq!(frames.get(&video, at(4_000)), Some(&"video 4000"));
    assert_eq!(frames.get(&other, at(4_000)), None);
    assert!(frames.contains(&other, at(0)));
    assert_eq!(frames.len(), 3);

    frames.retain_needed(&HashSet::from([(&video, at(4_000))]));
    assert_eq!(frames.len(), 1);
    assert_eq!(frames.get(&video, at(4_000)), Some(&"video 4000"));
    assert!(!frames.contains(&video, at(0)));
    assert!(!frames.contains(&other, at(0)));
    frames.retain_needed(&HashSet::new());
    assert_eq!(frames.len(), 0);
    frames.insert(&other, at(0), "other back");
    assert_eq!(frames.get(&other, at(0)), Some(&"other back"));
    frames.clear();
    assert_eq!(frames.len(), 0);
}

#[test]
fn sequential_requests_get_the_frame_presented_at_each_time() {
    // vfr.mp4 presents frames at 0, 4000, 12000, 24000 and 40000 ticks.
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let source = SourceId::new("video-source").expect("source ID");
    let clip = ClipId::new("clip-a").expect("clip ID");
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("vfr.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let cancel = CancelToken::default();
    let presented: Vec<i64> = [2_000, 6_000, 12_000, 20_000, 30_000, 43_000]
        .into_iter()
        .map(|ticks| {
            state
                .decode_need(
                    &FrameNeed {
                        reader: None,
                        clip_id: clip.clone(),
                        source_id: source.clone(),
                        media_time: MediaTime::from_ticks(ticks),
                        following: false,
                        reduction: 1,
                        covers: false,
                    },
                    &cancel,
                )
                .expect("decodes")
                .expect("a video frame")
                .frame
                .pts()
                .ticks()
        })
        .collect();
    assert_eq!(presented, [0, 4_000, 12_000, 12_000, 24_000, 40_000]);
}

fn linear_frame_ticks(name: &str) -> Vec<i64> {
    let cancel = CancelToken::default();
    let mut decoder = alpha2_native::NativeDecoder::open(corpus(name)).expect("linear decoder");
    let mut presented = Vec::new();
    loop {
        match decoder.decode_next(&cancel).expect("linear decode") {
            alpha2_media::DecodeEvent::Video(frame) => presented.push(frame.pts.ticks()),
            alpha2_media::DecodeEvent::EndOfStream => break,
            event => panic!("unexpected {event:?}"),
        }
    }
    presented
}

/// Decodes forward from the first time and seeks to each from the last back; both must agree.
fn shown_source_frames(name: &str, frames: &[i64], times: &[MediaTime]) -> Vec<usize> {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus(name))]);
    let shown = |state: &mut ExportDecodeState, time: MediaTime| {
        let need = FrameNeed {
            reader: None,
            clip_id: ClipId::new("clip-a").expect("clip ID"),
            source_id: SourceId::new("video-source").expect("source ID"),
            media_time: time,
            following: false,
            reduction: 1,
            covers: false,
        };
        let pts = state
            .decode_need(&need, &CancelToken::default())
            .expect("decodes")
            .expect("a video frame")
            .frame
            .pts()
            .ticks();
        frames
            .iter()
            .position(|&frame| frame == pts)
            .expect("a source frame")
    };
    let mut sequential =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let in_order = times
        .iter()
        .map(|&time| shown(&mut sequential, time))
        .collect::<Vec<_>>();
    let mut backward =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let mut sought = times
        .iter()
        .rev()
        .map(|&time| shown(&mut backward, time))
        .collect::<Vec<_>>();
    sought.reverse();
    assert_eq!(in_order, sought, "{name}: decoded in order and sought");
    in_order
}

/// A frame asked for at its floored start may carry a timestamp a few ticks later, from
/// fractional-tick times, millisecond rounding, or a time base finer or coarser than that rounding.
/// The slack comes from the time base alone, at most 61 ticks.
#[test]
fn a_source_at_the_project_rate_shows_each_of_its_frames_once() {
    for (name, rate, count) in [
        ("frame-index-90fps.mov", (90, 1), 30),
        ("frame-index-2997.mkv", (30_000, 1_001), 30),
        ("frame-rounding-2997.mkv", (30_000, 1_001), 60),
        ("frame-rounding-2997-remux.mp4", (30_000, 1_001), 60),
        ("frame-rounding-2997-600.mp4", (30_000, 1_001), 60),
        ("frame-rounding-2997-100.mp4", (30_000, 1_001), 60),
        ("frame-rounding-30-600.mp4", (30, 1), 60),
        ("frame-rounding-30-gop32.mkv", (30, 1), 64),
    ] {
        let rate = alpha2_time::FrameRate::new(rate.0, rate.1).expect("rate");
        let frames = linear_frame_ticks(name);
        assert_eq!(frames.len(), count, "{name}");
        let times = (0..i64::try_from(count).expect("count"))
            .map(|index| rate.frame_start(index).expect("frame start"))
            .collect::<Vec<_>>();
        assert_eq!(
            shown_source_frames(name, &frames, &times),
            (0..count).collect::<Vec<_>>(),
            "{name}"
        );
    }
}

/// Rounded timestamps of one frame rate are put back on its grid, which leaves 2 ticks. Else the
/// slack is the rounding they show, or half the time base unit (at most 61 ticks).
#[test]
fn a_source_is_given_the_slack_its_timestamps_show() {
    for (name, slack) in [
        ("frame-rounding-2997.mkv", 2),
        ("frame-rounding-2997-remux.mp4", 2),
        ("frame-rounding-2997-600.mp4", 2),
        ("frame-rounding-2997-100.mp4", 601),
        // Exact frames keep the time base's slack, so a frame that starts later than a time is not
        // shown at it.
        ("frame-rounding-30-600.mp4", 61),
        ("frame-rounding-vfr-90000.mp4", 2),
        ("frame-rounding-vfr-ms.mkv", 61),
        // Only the first 64 frames are read, and they are exact.
        ("frame-rounding-joined.mp4", 2),
        ("frame-rounding-30-gop32.mkv", 2),
    ] {
        let decoder = alpha2_native::NativeDecoder::open(corpus(name)).expect("decoder");
        assert_eq!(
            decoder.presentation_deadline(MediaTime::ZERO),
            MediaTime::from_ticks(slack),
            "{name}"
        );
    }
}

/// `tests/golden/frame-selection-corpus.json` is also run by the mobile stream cursor and the
/// browser decoders. `ALPHA2_UPDATE_GOLDENS=1` rewrites it.
#[test]
fn the_frame_selection_table_is_the_native_exports() {
    const RATES: [(u32, u32); 5] = [(24, 1), (25, 1), (30_000, 1_001), (30, 1), (60, 1)];
    let sources = [
        "frame-rounding-2997.mkv",
        "frame-rounding-2997-remux.mp4",
        "frame-rounding-2997-600.mp4",
        "frame-rounding-2997-100.mp4",
        "frame-rounding-30-600.mp4",
        "frame-rounding-vfr-90000.mp4",
        "frame-rounding-vfr-ms.mkv",
        "frame-rounding-joined.mp4",
        "frame-rounding-30-gop32.mkv",
        "frame-rounding-23976.mkv",
        "frame-rounding-23976-remux.mp4",
        "frame-rounding-23976.ts",
        "frame-rounding-60.webm",
        "frame-rounding-late.mkv",
    ]
    .into_iter()
    .map(|name| {
        let frames = linear_frame_ticks(name);
        let last = *frames.last().expect("frames");
        let slack = alpha2_native::NativeDecoder::open(corpus(name))
            .expect("decoder")
            .presentation_deadline(MediaTime::ZERO)
            .ticks();
        let rates = RATES
            .into_iter()
            .map(|(num, den)| {
                let rate = alpha2_time::FrameRate::new(num, den).expect("rate");
                let mut times = Vec::new();
                while let Some(time) = rate
                    .frame_start(i64::try_from(times.len()).expect("frames"))
                    .filter(|time| time.ticks() <= last)
                {
                    times.push(time);
                }
                let shown = shown_source_frames(name, &frames, &times);
                for (time, &index) in times.iter().zip(&shown) {
                    let expected = frames
                        .iter()
                        .rposition(|&frame| frame <= time.ticks() + slack)
                        .unwrap_or(0);
                    assert_eq!(index, expected, "{name} at {num}/{den}, {time}");
                }
                json!({ "rate": { "num": num, "den": den }, "frames": shown })
            })
            .collect::<Vec<_>>();
        json!({ "file": name, "slackTicks": slack, "frameTicks": frames, "rates": rates })
    })
    .collect::<Vec<_>>();
    let table = json!({
        "description": "The source frame (an index into frameTicks, a linear decode's frame times) a native export shows at each project frame of five rates, for sources in tests/corpus whose time bases round their frames or hold them exactly or whose video starts after time zero, and the presentation slack each is given. A time before the first frame shows the first frame. Generated by crates/host/src/tests/decode_plan.rs (ALPHA2_UPDATE_GOLDENS=1 rewrites it), which also runs the synchronous supply against it; crates/host-pipeline/src/export/run_tests.rs runs the mobile stream cursor and packages/js/alpha2/test/frame-selection.test.mjs the browser decoders.",
        "sources": sources,
    });
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&table).expect("serializes")
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/frame-selection-corpus.json");
    if env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        std::fs::write(&path, &text).expect("writes the table");
        return;
    }
    let pinned = std::fs::read_to_string(&path).expect("tests/golden/frame-selection-corpus.json");
    assert!(
        pinned == text,
        "tests/golden/frame-selection-corpus.json differs from the native export's frames; rerun with ALPHA2_UPDATE_GOLDENS=1 after an intended change"
    );
}

/// The synchronous supply (stills, and exports with the pipeline off) against the same table.
#[test]
fn the_synchronous_supply_shows_the_frames_of_the_frame_selection_table() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/frame-selection-corpus.json");
    let table: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("the table")).expect("json");
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let int = |value: &Value| value.as_i64().expect("an integer");
    for source in table["sources"].as_array().expect("sources") {
        let name = source["file"].as_str().expect("file");
        let frames = source["frameTicks"]
            .as_array()
            .expect("frameTicks")
            .iter()
            .map(int)
            .collect::<Vec<_>>();
        let assets = HashMap::from([("video-source".to_owned(), corpus(name))]);
        let picks = |times: &mut dyn Iterator<Item = MediaTime>| {
            let mut supply = crate::frames::NativeFrames::new(
                RenderSize::new(64, 48).expect("size"),
                crate::frames::next_cache_scope(),
                &project,
                &crate::tests::locations(&assets),
                std::sync::Arc::default(),
                CancelToken::default(),
            )
            .expect("frames");
            let need = |media_time| FrameNeed {
                reader: None,
                clip_id: ClipId::new("clip-a").expect("clip ID"),
                source_id: SourceId::new("video-source").expect("source ID"),
                media_time,
                following: false,
                reduction: 1,
                covers: false,
            };
            times
                .map(|time| {
                    let need = need(time);
                    supply
                        .supply(&renderer, std::slice::from_ref(&need))
                        .expect("supplies");
                    let pts = supply.decoded[&crate::decode::decode_cursor_key(&need)]
                        .frame
                        .pts
                        .ticks();
                    frames
                        .iter()
                        .position(|&frame| frame == pts)
                        .expect("a source frame")
                })
                .collect::<Vec<_>>()
        };
        for rate in source["rates"].as_array().expect("rates") {
            let frame_rate = alpha2_time::FrameRate::new(
                u32::try_from(int(&rate["rate"]["num"])).expect("num"),
                u32::try_from(int(&rate["rate"]["den"])).expect("den"),
            )
            .expect("rate");
            let expected = rate["frames"]
                .as_array()
                .expect("frames")
                .iter()
                .map(|index| usize::try_from(int(index)).expect("index"))
                .collect::<Vec<_>>();
            let times = (0..expected.len())
                .map(|index| {
                    frame_rate
                        .frame_start(i64::try_from(index).expect("index"))
                        .expect("time")
                })
                .collect::<Vec<_>>();
            assert_eq!(
                picks(&mut times.iter().copied()),
                expected,
                "{name} at {frame_rate:?}, in order"
            );
            let mut sought = picks(&mut times.iter().rev().copied());
            sought.reverse();
            assert_eq!(sought, expected, "{name} at {frame_rate:?}, in reverse");
        }
    }
}

/// Otherwise a sped-up clip decodes every source frame; the browser adapters seek the same way.
#[test]
fn a_long_jump_forward_seeks_instead_of_decoding_every_frame_between() {
    // vfr-rising.mp4: 30 fps with a keyframe each second for 6 s, then 60 fps.
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus("vfr-rising.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let cancel = CancelToken::default();
    let decode = |state: &mut ExportDecodeState, ticks: i64| {
        let before = state.software_decoded_frames;
        let frame = state
            .decode_need(
                &FrameNeed {
                    reader: None,
                    clip_id: ClipId::new("clip-a").expect("clip ID"),
                    source_id: SourceId::new("video-source").expect("source ID"),
                    media_time: MediaTime::from_ticks(ticks),
                    following: false,
                    reduction: 1,
                    covers: false,
                },
                &cancel,
            )
            .expect("decodes")
            .expect("a video frame");
        (
            frame.frame.pts().ticks(),
            state.software_decoded_frames - before,
        )
    };
    decode(&mut state, 0);
    let (pts, decoded) = decode(&mut state, 240_000);
    assert_eq!(pts, 240_000);
    assert!(decoded <= 4, "{decoded} frames decoded over two keyframes");
    let (pts, decoded) = decode(&mut state, 612_000);
    assert_eq!(pts, 612_000);
    assert!(decoded <= 4, "{decoded} frames decoded for a 3 s jump");
}

#[test]
fn a_sped_up_clip_decodes_from_the_keyframe_nearest_each_frame() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let long = [2, 40, 41, 59].as_slice();
    for (name, frames, gop, refill, speeds) in [
        ("h264-pcm-index-first.mov", 300, 30, 8, long),
        ("h264-pcm-index-first.mkv", 300, 30, 8, long),
        ("h264-frame-count-30.mp4", 30, 10, 10, &[2, 29]),
    ] {
        let assets = HashMap::from([("video-source".to_owned(), corpus(name))]);
        let open = || {
            let mut state = ExportDecodeState::new(&project, &crate::tests::locations(&assets))
                .expect("decode state");
            state.decoder_threads = 4;
            state
        };
        for &speed in speeds {
            let mut state = open();
            let mut single = open();
            presented(&mut state, "clip-a", 0);
            assert_eq!(
                state.decoders[&cursor_of("clip-a")].refill().ticks(),
                refill * 4_000
            );
            let most = speed.min(gop - 1 + usize::try_from(refill).expect("a count"));
            for frame in (speed..frames).step_by(speed) {
                let time = i64::try_from(frame).expect("fits") * 4_000;
                let before = state.software_decoded_frames;
                let pts = presented(&mut state, "clip-a", time);
                assert!((pts - time).abs() <= 60, "{name}: {pts} for {time}");
                let decoded =
                    usize::try_from(state.software_decoded_frames - before).expect("a count");
                assert!(decoded <= most, "{name} at {speed}x: {decoded} for {time}");
                presented(&mut single, &format!("at-{frame}"), time);
                let shown = |state: &ExportDecodeState, clip: &str| {
                    let frame = &state.decoded[&cursor_of(clip)].frame;
                    frame.as_cpu().expect("a software picture").clone()
                };
                assert!(
                    shown(&state, "clip-a") == shown(&single, &format!("at-{frame}")),
                    "{name} at {speed}x: {time}"
                );
            }
        }
    }
}

/// long-gop.mp4 has 33 frames at 30 fps, keyframes at 0 and 30.
fn long_gop_state(frames: u64) -> ExportDecodeState {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus("long-gop.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    presented(&mut state, "probe", 0);
    let frame_bytes = state.decoded[&cursor_of("probe")].frame.retained_bytes();
    state.max_reverse_cache_bytes = frames * frame_bytes;
    state
}

#[test]
fn a_backward_run_is_decoded_a_window_at_a_time() {
    let mut state = long_gop_state(10);
    let times = (0..29).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    let first = state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .expect("the run's first frame decodes");
    assert_eq!(first.frames[0].frame.pts().ticks(), times[0]);
    assert_eq!(first.reverse_windows_built, 1);
    for &time in &times[1..] {
        assert_eq!(presented(&mut state, "reverse", time), time);
        assert!(state.reverse_cache_bytes <= state.max_reverse_cache_bytes);
    }
    // Three windows each decoded forward once, not a window rebuilt by a seek per frame.
    assert_eq!(state.reverse_windows_built, 3);
    assert_eq!(state.reverse_cache_hits, 29);
}

#[test]
fn a_forward_turn_reuses_the_window_and_then_releases_it() {
    let mut state = long_gop_state(10);
    let times = (0..12).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    state
        .decode_job(run_job("pingpong", &times), &CancelToken::default())
        .expect("the run starts");
    for &time in &times[1..] {
        presented(&mut state, "pingpong", time);
    }
    let hits = state.reverse_cache_hits;
    assert_eq!(presented(&mut state, "pingpong", 4_000), 4_000);
    assert_eq!(state.reverse_cache_hits, hits + 1);
    assert_eq!(presented(&mut state, "pingpong", 48_000), 48_000);
    assert_eq!(state.reverse_cache_bytes, 0);
    assert!(state.reverse_windows.is_empty());
    assert!(state.reverse_plans.is_empty());
}

#[test]
fn past_the_last_frame_the_last_frame_is_presented() {
    // long-gop.mp4's last frame is at 128 000 ticks.
    let mut state = long_gop_state(10);
    for ticks in [128_000, 131_999, 132_000, 600_000] {
        assert_eq!(presented(&mut state, "forward", ticks), 128_000);
    }
    let times = [240_000, 200_000, 132_000, 128_000, 124_000];
    state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .expect("a run past the end decodes");
    for (&time, expected) in times[1..].iter().zip([128_000, 128_000, 128_000, 124_000]) {
        assert_eq!(presented(&mut state, "reverse", time), expected);
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_run_that_requires_hardware_is_windowed_to_the_surface_cap() {
    let times = (0..6).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    let mut state = long_gop_state(10);
    state.hardware_required = true;
    state.reverse_hardware_surfaces = 2;
    state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .expect("a windowed run decodes");
    for &time in &times[1..] {
        assert_eq!(presented(&mut state, "reverse", time), time);
    }
    assert_eq!(state.reverse_windows_built, 3, "six frames, two a window");

    let mut state = long_gop_state(10);
    state.hardware_required = true;
    state.reverse_hardware_surfaces = 0;
    let error = state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .err()
        .expect("a strict run without surfaces fails");
    assert!(
        error.message.contains("ALPHA2_REVERSE_DECODE_SURFACES"),
        "{error}"
    );
}

#[test]
fn a_reverse_window_falls_back_to_software_instead_of_failing_the_export() {
    let mut state = long_gop_state(10);
    state.reverse_window_unsupported_after = Some(1);
    let decoded = state
        .decode_job(
            run_job("reverse", &[8_000, 4_000, 0]),
            &CancelToken::default(),
        )
        .expect("an unimportable surface degrades instead of aborting");

    assert_eq!(decoded.frames[0].frame.pts().ticks(), 8_000);
    assert_eq!(decoded.reverse_windows_built, 1);
    assert_eq!(
        decoded
            .hardware_fallbacks
            .entries()
            .find(|(reason, _)| *reason == "unsupportedSurfaceFormat")
            .map(|(_, count)| count),
        Some(1),
        "the typed reason is recorded, not swallowed"
    );
    assert!(
        state
            .software_only
            .contains(&SourceId::new("video-source").expect("source ID")),
        "the source is pinned to software so later cursors do not retry it"
    );
    assert_eq!(presented(&mut state, "reverse", 4_000), 4_000);
    assert_eq!(state.reverse_cache_hits, 2);
}

#[test]
fn a_shard_past_its_sessions_evicts_the_least_recently_used_and_reopens_it() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus("long-gop.mp4"))]);
    let mut state = ExportDecodeState::new_with_limits(
        &project,
        &crate::tests::locations(&assets),
        1,
        2,
        128 << 20,
    )
    .expect("decode state");
    // long-gop.mp4 presents a frame every 4 000 ticks; three cursors take turns on two sessions.
    for frame in 0..6 {
        for clip in ["a", "b", "c"] {
            let ticks = frame * 4_000;
            assert_eq!(
                presented(&mut state, clip, ticks),
                ticks,
                "{clip} at {ticks}"
            );
            assert!(state.decoders.len() <= 2);
            assert_eq!(state.session_use.len(), state.decoders.len());
            assert!(
                state
                    .decoded
                    .keys()
                    .all(|cursor| state.decoders.contains_key(cursor))
            );
        }
    }

    let mut state = long_gop_state(10);
    state.max_sessions = 2;
    let times = (0..20).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .expect("the run's first frame decodes");
    assert!(state.reverse_cache_bytes > 0);
    presented(&mut state, "x", 0);
    presented(&mut state, "y", 0);
    assert!(!state.decoders.contains_key(&cursor_of("reverse")));
    assert_eq!(state.reverse_cache_bytes, 0);
    assert!(state.reverse_windows.is_empty());
    for &time in &times[1..] {
        assert_eq!(presented(&mut state, "reverse", time), time);
        assert!(state.decoders.len() <= 2);
        assert!(state.reverse_cache_bytes <= state.max_reverse_cache_bytes);
        let held = state
            .reverse_windows
            .values()
            .map(crate::decode::ReverseWindow::bytes)
            .sum::<u64>();
        assert_eq!(state.reverse_cache_bytes, held);
    }
}

fn copy_source_state(sessions: usize) -> ExportDecodeState {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus("h264-bt709-copy.mp4"))]);
    ExportDecodeState::new_with_limits(
        &project,
        &crate::tests::locations(&assets),
        1,
        sessions,
        128 << 20,
    )
    .expect("decode state")
}

fn frame_job(frame: u64, clips: &[&str]) -> DecodeJob {
    let time = MediaTime::from_ticks(i64::try_from(frame).expect("frame") * 4_000);
    DecodeJob {
        generation: 0,
        index: frame,
        time,
        needs: clips
            .iter()
            .map(|clip| {
                let (source_id, clip_id, reader) = cursor_of(clip);
                FrameNeed {
                    reader,
                    clip_id,
                    source_id,
                    media_time: time,
                    following: false,
                    reduction: 1,
                    covers: false,
                }
            })
            .collect(),
        reverse_runs: HashMap::new(),
    }
}

fn pictures(set: &crate::decode::DecodedFrameSet) -> Vec<(String, Vec<u8>)> {
    set.frames
        .iter()
        .map(|frame| {
            let alpha2_native::NativeVideoFrame::Cpu(picture) = &*frame.frame else {
                panic!("a software session decodes on the CPU");
            };
            let bytes = picture
                .planes
                .iter()
                .flat_map(|plane| plane.bytes.iter().copied())
                .collect();
            (frame.clip.as_str().to_owned(), bytes)
        })
        .collect()
}

/// The shard closes the cursor read next the latest, so a frame reopens at most two sessions;
/// least-recently-used would reopen every one.
#[test]
fn a_shard_short_of_one_session_reopens_at_most_two_a_frame_and_decodes_the_same_pictures() {
    const SESSIONS: usize = 3;
    let clips = ["a", "b", "c", "d"];
    let mut short = copy_source_state(SESSIONS);
    let mut roomy = copy_source_state(clips.len());
    let cancel = CancelToken::default();
    let mut reopened = Vec::new();
    for frame in 0..30 {
        let decoded = short
            .decode_job(frame_job(frame, &clips), &cancel)
            .expect("decodes short");
        let expected = roomy
            .decode_job(frame_job(frame, &clips), &cancel)
            .expect("decodes with room");
        assert_eq!(pictures(&decoded), pictures(&expected), "frame {frame}");
        assert!(short.decoders.len() <= SESSIONS);
        reopened.push(decoded.decoder_session_reopens);
        assert_eq!(expected.decoder_session_reopens, 0, "frame {frame}");
    }
    assert_eq!(reopened[0], 0, "the first frame opens each cursor once");
    assert!(
        reopened[1..].iter().all(|count| *count <= 2),
        "{reopened:?}"
    );
    assert!(reopened[1..].iter().any(|count| *count > 0), "{reopened:?}");
    assert_eq!(short.session_reopens, reopened.iter().sum::<u64>());
}

#[test]
fn a_cursor_past_its_last_read_is_parked_while_its_source_is_read_and_then_closed() {
    let mut state = copy_source_state(8);
    let span =
        |end: i64| TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(end)).expect("span");
    let read = |clip: &str, end: i64| {
        let (source_id, clip_id, reader) = cursor_of(clip);
        alpha2_eval::SourceRead {
            source_id,
            clip_id,
            reader,
            span: span(end),
            pictures: 1,
        }
    };
    state.reads = Arc::new(crate::decode::CursorReads::new(vec![
        read("short", 3 * 4_000),
        read("long", 6 * 4_000),
    ]));
    let cancel = CancelToken::default();
    for frame in 0..8 {
        let clips: &[&str] = match frame {
            0..3 => &["long", "short"],
            3..6 => &["long"],
            _ => &[],
        };
        state
            .decode_job(frame_job(frame, clips), &cancel)
            .expect("decodes");
        assert_eq!(
            state.decoders.contains_key(&cursor_of("short")),
            frame < 6,
            "frame {frame}"
        );
        assert_eq!(
            state.decoders.contains_key(&cursor_of("long")),
            frame < 6,
            "frame {frame}"
        );
        assert_eq!(state.decoded.len(), state.decoders.len());
    }
    assert_eq!(state.session_reopens, 0);
    assert_eq!(state.handovers, 0);
}

#[test]
fn an_evicted_backward_cursor_builds_its_window_again_from_the_rest_of_its_run() {
    let mut state = long_gop_state(10);
    state.max_sessions = 2;
    let cancel = CancelToken::default();
    let times = (0..20).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    state
        .decode_job(run_job("reverse", &times), &cancel)
        .expect("the run's first frame decodes");
    let window_bytes = state.reverse_cache_bytes;
    assert!(window_bytes > 0);
    let mut others = frame_job(1, &["x", "y"]);
    for need in &mut others.needs {
        need.media_time = MediaTime::ZERO;
    }
    state.decode_job(others, &cancel).expect("decodes x and y");
    assert!(!state.decoders.contains_key(&cursor_of("reverse")));
    assert_eq!(state.reverse_cache_bytes, 0);
    assert!(state.reverse_plans.contains_key(&cursor_of("reverse")));
    let mut next = frame_job(2, &["reverse"]);
    next.needs[0].media_time = MediaTime::from_ticks(times[1]);
    let decoded = state.decode_job(next, &cancel).expect("decodes on");
    assert_eq!(decoded.frames[0].frame.pts().ticks(), times[1]);
    assert_eq!(decoded.decoder_session_reopens, 1);
    assert_eq!(state.reverse_cache_bytes, window_bytes);
    assert_eq!(
        state
            .reverse_windows
            .values()
            .map(crate::decode::ReverseWindow::bytes)
            .sum::<u64>(),
        window_bytes
    );
}

#[test]
fn the_reverse_cache_counts_every_shards_windows() {
    let worker = decode_worker_over(corpus("long-gop.mp4"), 2, |config| {
        config.max_sessions = 2;
        config.reverse_cache_bytes = 64 << 20;
    });
    let times = (0..8).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    for (index, clip) in [(0, "ra"), (1, "rb")] {
        let mut job = run_job(clip, &times);
        job.index = index;
        worker.send(job).expect("the pool takes the job");
    }
    let started = Instant::now();
    let mut sets = Vec::new();
    while sets.len() < 2 {
        assert!(started.elapsed() < Duration::from_secs(30));
        if let Some(set) = worker
            .result_timeout(Duration::from_millis(10))
            .expect("decodes")
        {
            worker.release(set.bytes);
            sets.push(set.reverse_cache_bytes);
        }
    }
    assert!(sets[0] > 0);
    assert_eq!(sets[1], 2 * sets[0]);
}

#[test]
fn video_cursors_stay_within_the_planned_sessions_when_provider_only_shards_exist() {
    let worker = decode_worker_over(corpus("long-gop.mp4"), 2, |config| {
        config.decoder_shards = 1;
        config.max_sessions = 1;
    });
    let need = |clip: &str, ticks: i64| FrameNeed {
        reader: None,
        clip_id: ClipId::new(clip).expect("clip ID"),
        source_id: SourceId::new("video-source").expect("source ID"),
        media_time: MediaTime::from_ticks(ticks),
        following: false,
        reduction: 1,
        covers: false,
    };
    for index in 0..3_u64 {
        let ticks = i64::try_from(index).expect("index fits") * 4_000;
        worker
            .send(DecodeJob {
                generation: 0,
                index,
                time: MediaTime::from_ticks(ticks),
                needs: vec![need("c1", ticks), need("c2", ticks)],
                reverse_runs: HashMap::new(),
            })
            .expect("the pool takes the job");
    }
    let started = Instant::now();
    let mut reopens = 0;
    let mut sets = 0;
    while sets < 3 {
        assert!(started.elapsed() < Duration::from_secs(30));
        if let Some(set) = worker
            .result_timeout(Duration::from_millis(10))
            .expect("decodes")
        {
            worker.release(set.bytes);
            reopens += set.decoder_session_reopens;
            sets += 1;
        }
    }
    assert!(
        reopens > 0,
        "two cursors over one planned session never had to share it"
    );
}

fn placed(
    placement: &mut crate::decode::ShardPlacement,
    clips: &[&str],
    stills: &[&str],
) -> Vec<usize> {
    let kinds = stills
        .iter()
        .map(|still| (SourceId::new(*still).expect("source ID"), MediaKind::Image))
        .chain([(
            SourceId::new("video-source").expect("source ID"),
            MediaKind::Video,
        )])
        .collect::<HashMap<_, _>>();
    let needs = clips
        .iter()
        .map(|clip| ("video-source", *clip))
        .chain(stills.iter().map(|still| (*still, "still-clip")))
        .map(|(source, clip)| FrameNeed {
            reader: None,
            clip_id: ClipId::new(clip).expect("clip ID"),
            source_id: SourceId::new(source).expect("source ID"),
            media_time: MediaTime::ZERO,
            following: false,
            reduction: 1,
            covers: false,
        })
        .collect::<Vec<_>>();
    placement
        .place(&needs, &[], &kinds, |_| None::<()>, |_| false)
        .0
}

/// Placed by a hash, two clips could share a shard and leave the other idle, or a shard could get
/// more cursors than sessions and reopen a decoder every frame.
#[test]
fn decode_shards_share_the_cursors_that_read_together() {
    use crate::decode::ShardPlacement;
    let mut placement = ShardPlacement::new(vec![4, 4]);
    let shards = placed(&mut placement, &["video-clip-a", "video-clip-b"], &[]);
    assert_ne!(shards[0], shards[1]);
    assert_eq!(placed(&mut placement, &["video-clip-b"], &[]), [shards[1]]);

    let clips = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8"];
    for shares in [vec![4, 4], vec![3, 3, 2], vec![2, 2, 2, 2]] {
        let mut placement = ShardPlacement::new(shares.clone());
        let shards = placed(&mut placement, &clips, &[]);
        let mut per_shard = vec![0; shares.len()];
        for shard in shards {
            per_shard[shard] += 1;
        }
        assert_eq!(per_shard, shares);
    }

    let mut placement = ShardPlacement::new(vec![4, 4]);
    let shards = placed(&mut placement, &["c1", "c2", "c3"], &[]);
    let lighter = usize::from(shards.iter().filter(|&&shard| shard == 0).count() > 1);
    let with_still = placed(&mut placement, &["c1", "c2", "c3"], &["still"]);
    assert_eq!(with_still[3], lighter);
    assert_eq!(placement.shard_of(&cursor_of("c1")), Some(shards[0]));
}

fn placed_cursors(
    placement: &mut crate::decode::ShardPlacement,
    cursors: &[(&str, &str)],
    finished: &[&str],
) -> Vec<usize> {
    let kinds = cursors
        .iter()
        .map(|(source, _)| (SourceId::new(*source).expect("source ID"), MediaKind::Video))
        .collect::<HashMap<_, _>>();
    let needs = cursors
        .iter()
        .map(|(source, clip)| FrameNeed {
            reader: None,
            clip_id: ClipId::new(*clip).expect("clip ID"),
            source_id: SourceId::new(*source).expect("source ID"),
            media_time: MediaTime::ZERO,
            following: false,
            reduction: 1,
            covers: false,
        })
        .collect::<Vec<_>>();
    placement
        .place(
            &needs,
            &[],
            &kinds,
            |_| None::<()>,
            |cursor| finished.contains(&cursor.1.as_str()),
        )
        .0
}

#[test]
fn a_cut_goes_to_the_shard_of_the_finished_cursor_of_its_source() {
    let mut placement = crate::decode::ShardPlacement::new(vec![2, 2, 2]);
    let reading = [("a", "x"), ("b", "b1"), ("c", "c1")];
    let first = placed_cursors(
        &mut placement,
        &[&[("a", "a1")], &reading[..]].concat(),
        &[],
    );
    assert_eq!(first, [0, 1, 2, 0]);
    let cut = placed_cursors(
        &mut placement,
        &[&[("a", "a2")], &reading[..]].concat(),
        &["a1"],
    );
    assert_eq!(
        cut,
        [0, 1, 2, 0],
        "a2 takes a1's shard, not the least placed one"
    );
    let apart = placed_cursors(
        &mut placement,
        &[&[("a", "a3")], &reading[..]].concat(),
        &[],
    );
    assert_eq!(
        apart[0], 1,
        "with no finished cursor of its source, the least placed shard"
    );
    let again = placed_cursors(&mut placement, &[("a", "a4"), ("a", "x")], &["a2", "a3"]);
    assert_eq!(again[0], 1, "the latest finished cursor's shard");

    let mut placement = crate::decode::ShardPlacement::new(vec![1, 1]);
    assert_eq!(
        placed_cursors(&mut placement, &[("a", "a1"), ("z", "z1")], &[]),
        [0, 1]
    );
    assert_eq!(
        placed_cursors(
            &mut placement,
            &[("a", "a1"), ("b", "b1"), ("z", "z2")],
            &["z1"]
        ),
        [0, 1, 0],
        "z1's shard is full"
    );
}

#[test]
fn decoder_cursors_and_file_stills_stay_on_the_shards_that_hold_sessions() {
    let mut placement = crate::decode::ShardPlacement::new(vec![2, 1, 0, 0]);
    let shards = placed(&mut placement, &["c1", "c2", "c3", "c4", "c5"], &["still"]);
    assert!(shards.iter().all(|&shard| shard < 2), "{shards:?}");
}

fn placed_with_providers(
    placement: &mut crate::decode::ShardPlacement,
    needs: &[(&str, &str)],
) -> Vec<usize> {
    let kinds = needs
        .iter()
        .map(|(source, _)| {
            let kind = if source.starts_with("still") {
                MediaKind::Image
            } else {
                MediaKind::Video
            };
            (SourceId::new(*source).expect("source ID"), kind)
        })
        .collect::<HashMap<_, _>>();
    let needs = needs
        .iter()
        .map(|(source, clip)| FrameNeed {
            reader: None,
            clip_id: ClipId::new(*clip).expect("clip ID"),
            source_id: SourceId::new(*source).expect("source ID"),
            media_time: MediaTime::ZERO,
            following: false,
            reduction: 1,
            covers: false,
        })
        .collect::<Vec<_>>();
    let provider_source = |(source, clip, _): &crate::decode::DecodeCursorKey| {
        if source.as_str().starts_with("seq") {
            Some((source.clone(), None))
        } else if source.as_str().starts_with("anim") {
            Some((source.clone(), Some(clip.clone())))
        } else {
            None
        }
    };
    placement
        .place(&needs, &[], &kinds, provider_source, |_| false)
        .0
}

fn per_shard(shards: &[usize], count: usize) -> Vec<usize> {
    let mut per_shard = vec![0; count];
    for &shard in shards {
        per_shard[shard] += 1;
    }
    per_shard
}

#[test]
fn provider_needs_spread_over_every_shard_each_frame() {
    let mut placement = crate::decode::ShardPlacement::new(vec![1, 0, 0, 0]);
    let six = [
        ("seq1", "a"),
        ("seq2", "b"),
        ("seq3", "c"),
        ("seq4", "d"),
        ("seq5", "e"),
        ("seq6", "f"),
    ];
    let shards = placed_with_providers(&mut placement, &six);
    assert_eq!(per_shard(&shards, 4), [2, 2, 1, 1]);
    let shards = placed_with_providers(&mut placement, &six[2..]);
    assert_eq!(per_shard(&shards, 4), [1, 1, 1, 1]);

    let shards = placed_with_providers(
        &mut placement,
        &[("video", "v"), ("seq1", "a"), ("seq2", "b"), ("seq3", "c")],
    );
    assert_eq!(shards[0], 0);
    assert_eq!(per_shard(&shards, 4), [1, 1, 1, 1]);
}

#[test]
fn provider_needs_of_one_open_source_share_a_shard() {
    let mut placement = crate::decode::ShardPlacement::new(vec![2, 0]);
    let shards = placed_with_providers(
        &mut placement,
        &[("seq1", "a"), ("seq2", "c"), ("seq1", "b")],
    );
    assert_eq!(shards[0], shards[2]);
    assert_ne!(shards[0], shards[1]);
    let shards = placed_with_providers(&mut placement, &[("anim1", "a"), ("anim1", "b")]);
    assert_ne!(shards[0], shards[1]);
}

#[test]
fn a_file_still_goes_to_a_shard_with_sessions_whatever_the_provider_work() {
    let mut placement = crate::decode::ShardPlacement::new(vec![1, 0, 0]);
    let shards = placed_with_providers(
        &mut placement,
        &[("seq1", "a"), ("seq2", "b"), ("seq3", "c"), ("still", "s")],
    );
    assert_eq!(shards[3], 0);
    assert_eq!(per_shard(&shards, 3), [2, 1, 1]);
}

/// The stall watch does not see this wait, so a missing wake would hang the export silently.
#[test]
fn a_full_decode_budget_waits_for_a_release_or_a_cancellation() {
    let budget = Arc::new(DecodeBudget {
        limit: 16.into(),
        state: Mutex::new(DecodeBudgetState::default()),
        available: Condvar::new(),
    });
    let cancel = CancelToken::default();
    budget.reserve(12, &cancel).expect("fits");
    let waiting = |bytes: u64, cancel: CancelToken| {
        let budget = Arc::clone(&budget);
        let (done, reserved) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(budget.reserve(bytes, &cancel));
        });
        reserved
    };
    let reserved = waiting(8, cancel.clone());
    assert!(
        reserved.recv_timeout(Duration::from_millis(100)).is_err(),
        "12 + 8 bytes do not fit 16"
    );
    budget.release(12);
    reserved
        .recv_timeout(Duration::from_secs(10))
        .expect("the release woke the wait")
        .expect("8 bytes fit once 12 are released");
    assert_eq!(budget.peak_bytes(), 12);

    let stopped = CancelToken::default();
    let reserved = waiting(9, stopped.clone());
    assert!(reserved.recv_timeout(Duration::from_millis(100)).is_err());
    stopped.cancel();
    budget.cancel();
    let error = reserved
        .recv_timeout(Duration::from_secs(10))
        .expect("the cancellation woke the wait")
        .expect_err("a cancelled wait reserves nothing");
    assert!(error.message.contains("cancelled"), "{error}");
    budget.release(8);
    assert_eq!(budget.state.lock().expect("budget").bytes, 0);
}

#[test]
fn an_oversized_frame_set_waits_for_an_empty_queue_and_is_then_held_alone() {
    let budget = Arc::new(DecodeBudget {
        limit: 16.into(),
        state: Mutex::new(DecodeBudgetState::default()),
        available: Condvar::new(),
    });
    budget
        .reserve(10, &CancelToken::default())
        .expect("a set within the budget");
    let (reserved, waited) = mpsc::channel();
    let waiting = {
        let budget = Arc::clone(&budget);
        std::thread::spawn(move || {
            let result = budget.reserve(40, &CancelToken::default());
            let _ = reserved.send(());
            result
        })
    };
    assert!(
        waited.recv_timeout(Duration::from_millis(200)).is_err(),
        "an oversized set waits while the queue holds another"
    );
    budget.release(10);
    waiting.join().expect("join").expect("admitted alone");
    assert_eq!((budget.peak_bytes(), budget.oversized_sets()), (40, 1));
    budget.release(40);
    budget
        .reserve(16, &CancelToken::default())
        .expect("the exact budget fits");
    assert_eq!(budget.oversized_sets(), 1);
}

#[test]
fn a_cancel_wakes_a_frame_set_waiting_for_the_queue() {
    let budget = Arc::new(DecodeBudget {
        limit: 16.into(),
        state: Mutex::new(DecodeBudgetState::default()),
        available: Condvar::new(),
    });
    budget
        .reserve(16, &CancelToken::default())
        .expect("a full queue");
    let cancel = CancelToken::default();
    let waiting = {
        let (budget, cancel) = (Arc::clone(&budget), cancel.clone());
        std::thread::spawn(move || budget.reserve(40, &cancel))
    };
    std::thread::sleep(Duration::from_millis(50));
    cancel.cancel();
    budget.cancel();
    let error = waiting.join().expect("join").expect_err("cancelled");
    assert!(error.message.contains("cancelled"), "{error}");
}

fn two_video_project(end: i64) -> Value {
    let clip = |id: &str, source: &str, start: i64| {
        json!({"id": id, "source_id": source,
               "timeline_range": {"start": start, "end": end},
               "source_range": {"start": start, "end": end}})
    };
    json!({
        "schema_version": 1, "id": "queue", "name": "Queue",
        "settings": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": [{"id": "one", "locator": "asset://one", "kind": "video"},
                    {"id": "two", "locator": "asset://two", "kind": "video"}],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [clip("a", "one", 0)]},
            {"id": "v2", "name": "V2", "kind": "video", "clips": [clip("b", "two", end / 2)]}
        ]}
    })
}

fn two_video_export(project: &Value, end: i64, output: &Path, decode_queue: u64) -> Request {
    parse_request(
        &json!({
            "protocolVersion": 2, "operation": "export", "requestId": "Q",
            "project": project,
            "assets": {"one": corpus("h264-long-gop.mp4"), "two": corpus("h264-long-gop.mp4")},
            "startTicks": 0, "endTicks": end,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "memory": {"decodeQueueBytes": decode_queue},
            "output": output
        })
        .to_string(),
    )
    .expect("request")
}

#[test]
fn an_export_whose_frame_set_outgrows_the_decode_queue_budget_completes() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("decode-queue-oversized");
    let end = 2 * alpha2_time::TICKS_PER_SECOND;
    let project = two_video_project(end);
    let output = directory.join("out.mp4");
    // Less than one frame of the source: every set is held alone.
    let result = host
        .handle(two_video_export(&project, end, &output, 1), &mut |_| Ok(()))
        .expect("the export completes");
    assert_eq!(result["frames"], 60, "{result}");
    let performance = &result["performance"];
    assert!(
        performance["decodeQueueOversizedSets"]
            .as_u64()
            .is_some_and(|sets| sets >= 30),
        "{performance}"
    );
    assert!(output.is_file());
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn admission_counts_one_decoded_frame_set_and_refuses_before_any_output() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("decode-queue-admission");
    let end = 2 * alpha2_time::TICKS_PER_SECOND;
    let project = two_video_project(end);
    crate::memory::injected::CAPACITY.with(|capacity| {
        capacity.set(Some(alpha2_os::MemoryCapacity {
            physical_bytes: Some(64 << 30),
            // Below one readback of this small export.
            available_bytes: Some(64 << 10),
            ..alpha2_os::MemoryCapacity::default()
        }));
    });
    let error = host
        .handle(
            two_video_export(&project, end, &directory.join("out.mp4"), 1 << 30),
            &mut |_| Ok(()),
        )
        .expect_err("the machine cannot hold it");
    crate::memory::injected::CAPACITY.with(|capacity| capacity.set(None));
    assert_eq!(error.code, "RESOURCE_LIMIT", "{}", error.message);
    assert_eq!(
        error.failure.as_ref().expect("a failure report")["stage"],
        "machine-memory"
    );
    let queue: u64 = error
        .message
        .split("decode queue ")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or_else(|| panic!("{}", error.message));
    assert!(
        queue > 0 && queue.is_multiple_of(2),
        "two videos read at once: {}",
        error.message
    );
    let left = std::fs::read_dir(&directory)
        .expect("directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect::<Vec<_>>();
    assert!(left.is_empty(), "{left:?}");
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn composition_readers_of_one_source_keep_their_own_cursors() {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let source = SourceId::new("video-source").expect("source ID");
    let clip = ClipId::new("clip-a").expect("clip ID");
    let reader = |id: &str| Some(alpha2_model::NodeId::new(id).expect("node ID"));
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("long-gop.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let cancel = CancelToken::default();
    for (index, (early, late)) in [(0, 60_000), (4_000, 64_000)].into_iter().enumerate() {
        let need = |step: &str, ticks: i64| FrameNeed {
            clip_id: clip.clone(),
            reader: reader(step),
            source_id: source.clone(),
            media_time: MediaTime::from_ticks(ticks),
            following: false,
            reduction: 1,
            covers: false,
        };
        state
            .decode_job(
                DecodeJob {
                    generation: 0,
                    index: u64::try_from(index).expect("index fits"),
                    time: MediaTime::from_ticks(early),
                    needs: vec![need("early", early), need("late", late)],
                    reverse_runs: HashMap::new(),
                },
                &cancel,
            )
            .expect("both readers decode");
    }
    assert_eq!(state.decoders.len(), 2, "one decoder per reading step");
    for (step, ticks) in [("early", 4_000), ("late", 64_000)] {
        assert_eq!(
            state
                .decoded
                .get(&(source.clone(), clip.clone(), reader(step)))
                .expect("the step's cursor")
                .requested,
            MediaTime::from_ticks(ticks)
        );
    }
}

#[test]
fn the_decode_plan_sizes_software_decode_from_what_conform_probed() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("decode-plan-size");
    let mut request = json!({
        "protocolVersion": 2, "requestId": "sized", "operation": "export",
        "project": conform_project(&json!({})),
        "assets": {"video": corpus("h264-bt709-copy.mp4")},
        "startTicks": 0, "endTicks": 120_000,
        "frameRate": {"num": 12, "den": 1},
        "videoCodec": "mpeg4-part2",
        "output": directory.join("out.mp4")
    });
    request["project"]["settings"]["width"] = json!(128);
    request["project"]["settings"]["height"] = json!(96);
    crate::export_decode::SOURCE_REPROBES.with(|count| count.set(0));
    let result = host
        .handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export");
    assert_eq!(result["videoEncoderHardware"], json!(false), "{result}");
    assert_eq!(
        result["performance"]["maxSourceFramePixels"],
        json!(128 * 96),
        "{}",
        result["performance"]
    );
    assert_eq!(
        crate::export_decode::SOURCE_REPROBES.with(std::cell::Cell::get),
        0,
        "the decode plan opened a source conform had probed"
    );
    std::fs::remove_dir_all(&directory).ok();
}

fn reversed_clip_costs(before: i64) -> (u64, u64) {
    const FRAME: i64 = 4_000;
    const REVERSED: i64 = 29;
    let mut clips = vec![json!({
        "id": "reversed",
        "source_id": "video",
        "timeline_range": { "start": before * FRAME, "end": (before + REVERSED) * FRAME },
        "source_range": { "start": 0, "end": REVERSED * FRAME },
        "time_map": { "type": "reverse" }
    })];
    let mut sources = vec![json!({ "id": "video", "kind": "video", "locator": "asset://video" })];
    if before > 0 {
        clips.insert(
            0,
            json!({
                "id": "solid",
                "source_id": "solid",
                "timeline_range": { "start": 0, "end": before * FRAME },
                "source_range": { "start": 0, "end": before * FRAME }
            }),
        );
        sources.push(json!({
            "id": "solid",
            "kind": "generated",
            "generator": { "type": "fill", "paint": {
                "type": "solid", "color": { "red": 0, "green": 0, "blue": 0, "alpha": 1 }
            } }
        }));
    }
    let project: Project = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "reverse",
        "name": "Reverse",
        "settings": {
            "width": 64, "height": 48, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000
        },
        "sources": sources,
        "timeline": { "tracks": [{ "id": "v", "name": "V", "kind": "video", "clips": clips }] }
    }))
    .expect("project");
    let snapshot = alpha2_engine::EngineProject::new(project.clone()).expect("engine project");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let mut exporter = alpha2_engine::Exporter::new(
        &snapshot,
        TimeRange::new(
            MediaTime::ZERO,
            MediaTime::from_ticks((before + REVERSED) * FRAME),
        )
        .expect("range"),
        rate,
        alpha2_engine::QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let mut config =
        decode_worker_config(alpha2_host_pipeline::providers::ProviderMedia::none(), 1);
    config.reverse_cache_bytes = 1 << 28;
    let assets = HashMap::from([("video".to_owned(), corpus("long-gop.mp4"))]);
    let worker = crate::decode::DecodeWorker::spawn(
        &project,
        &crate::tests::locations(&assets),
        &config,
        CancelToken::default(),
        PipelineFailure::default(),
    )
    .expect("decode worker");
    let mut metrics = ExportMetrics::default();
    let mut scheduler = DecodeScheduler::new(2, &project);
    scheduler
        .refill(&exporter, &snapshot, &worker, &mut metrics)
        .expect("the first frames are asked for");
    let (mut seeks, mut windows) = (0, 0);
    while let Some((index, _)) = exporter.take_next().expect("a frame") {
        let decoded = loop {
            if let Some(decoded) = worker
                .result_timeout(Duration::from_millis(10))
                .expect("decodes")
            {
                break decoded;
            }
        };
        assert_eq!(
            scheduler.accept(&decoded, index).expect("in order"),
            Acceptance::Accepted
        );
        worker.release(decoded.bytes);
        seeks += decoded.stage_timings.seeks;
        windows += decoded.reverse_windows_built;
        scheduler
            .refill(&exporter, &snapshot, &worker, &mut metrics)
            .expect("the next frame is asked for");
    }
    (seeks, windows)
}

#[test]
fn a_reversed_clip_seeks_once_per_window_wherever_it_starts() {
    let costs = [0, 1, 2, 10].map(|before| (before, reversed_clip_costs(before)));
    assert!(
        costs
            .iter()
            .all(|(_, (seeks, windows))| (*seeks, *windows) == (1, 1)),
        "frames before the clip, (seeks, windows): {costs:?}"
    );
}
