use super::*;

const FRAME: i64 = 4_000;

struct Cut {
    clip: &'static str,
    source: &'static str,
    at: i64,
    frames: i64,
    from: i64,
    backward: bool,
}

const fn cut(clip: &'static str, source: &'static str, at: i64, frames: i64, from: i64) -> Cut {
    Cut {
        clip,
        source,
        at,
        frames,
        from,
        backward: false,
    }
}

impl Cut {
    fn key(&self) -> crate::decode::DecodeCursorKey {
        (
            SourceId::new(self.source).expect("source ID"),
            ClipId::new(self.clip).expect("clip ID"),
            None,
        )
    }

    fn media(&self, frame: i64) -> Option<MediaTime> {
        let offset = frame - self.at;
        (0..self.frames).contains(&offset).then(|| {
            let source_frame = if self.backward {
                self.from - offset
            } else {
                self.from + offset
            };
            MediaTime::from_ticks(source_frame * FRAME)
        })
    }

    fn read(&self) -> alpha2_eval::SourceRead {
        let (source_id, clip_id, reader) = self.key();
        alpha2_eval::SourceRead {
            source_id,
            clip_id,
            reader,
            span: TimeRange::new(
                MediaTime::from_ticks(self.at * FRAME),
                MediaTime::from_ticks((self.at + self.frames) * FRAME),
            )
            .expect("span"),
        }
    }
}

fn cut_state(sessions: usize) -> ExportDecodeState {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([
        ("video-source".to_owned(), corpus("h264-bt709-copy.mp4")),
        ("other".to_owned(), corpus("h264-long-gop.mp4")),
        ("third".to_owned(), corpus("h264-long-gop.mp4")),
    ]);
    let locations = crate::tests::locations(&assets);
    let mut state =
        ExportDecodeState::new_with_limits(&project, &locations, 1, sessions, 128 << 20)
            .expect("decode state");
    for added in ["other", "third"] {
        let source = SourceId::new(added).expect("source ID");
        state.paths.insert(source.clone(), locations[added].clone());
        state.kinds.insert(source, MediaKind::Video);
    }
    state
}

#[derive(Debug, Default)]
struct Decoded {
    pictures: Vec<Vec<(String, Vec<u8>)>>,
    seeks: u64,
}

fn decode_cuts(state: &mut ExportDecodeState, cuts: &[Cut], knows_reads: bool) -> Decoded {
    if knows_reads {
        state.reads = Arc::new(crate::decode::CursorReads::new(
            cuts.iter().map(Cut::read).collect(),
        ));
    }
    let end = cuts
        .iter()
        .map(|cut| cut.at + cut.frames)
        .max()
        .unwrap_or(0);
    let cancel = CancelToken::default();
    let mut decoded = Decoded::default();
    for frame in 0..end {
        let needs = cuts
            .iter()
            .filter_map(|cut| {
                let (source_id, clip_id, reader) = cut.key();
                cut.media(frame).map(|media_time| FrameNeed {
                    reader,
                    clip_id,
                    source_id,
                    media_time,
                    following: false,
                    reduction: 1,
                })
            })
            .collect();
        let reverse_runs = cuts
            .iter()
            .filter(|cut| cut.backward && cut.media(frame).is_some())
            .map(|cut| {
                let times = (frame..cut.at + cut.frames)
                    .filter_map(|later| cut.media(later))
                    .collect();
                (cut.key(), times)
            })
            .collect();
        let set = state
            .decode_job(
                DecodeJob {
                    generation: 0,
                    index: u64::try_from(frame).expect("frame"),
                    time: MediaTime::from_ticks(frame * FRAME),
                    needs,
                    reverse_runs,
                },
                &cancel,
            )
            .expect("decodes");
        assert!(state.decoders.len() <= state.max_sessions, "frame {frame}");
        decoded.seeks += set.stage_timings.seeks;
        decoded.pictures.push(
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
                .collect(),
        );
    }
    decoded
}

fn decoded_with_and_without_handover(
    cuts: &[Cut],
    sessions: usize,
) -> (ExportDecodeState, Decoded, Decoded) {
    let mut state = cut_state(sessions);
    let decoded = decode_cuts(&mut state, cuts, true);
    let mut apart = cut_state(cuts.len());
    let opened = decode_cuts(&mut apart, cuts, false);
    assert_eq!(apart.handovers, 0);
    assert_eq!(
        decoded.pictures, opened.pictures,
        "the frames do not change"
    );
    (state, decoded, opened)
}

#[test]
fn the_next_cut_of_a_source_takes_the_finished_cuts_session_and_decodes_on() {
    let (state, decoded, opened) = decoded_with_and_without_handover(
        &[
            cut("a", "video-source", 0, 9, 0),
            cut("b", "video-source", 9, 9, 12),
        ],
        8,
    );
    assert_eq!(state.handovers, 1);
    assert_eq!(state.session_reopens, 0);
    assert_eq!(decoded.seeks, 1);
    assert_eq!(opened.seeks, 2);
    assert_eq!(
        state.software_decoded_frames, 21,
        "the cut decodes only the frames it skips"
    );
    assert_eq!(state.decoders.len(), 1);
}

#[test]
fn a_backward_cut_takes_the_session_and_seeks_it() {
    let (state, decoded, _) = decoded_with_and_without_handover(
        &[
            cut("a", "video-source", 0, 9, 30),
            cut("b", "video-source", 9, 9, 0),
        ],
        8,
    );
    assert_eq!(state.handovers, 1);
    assert_eq!(decoded.seeks, 2);
    assert_eq!(state.decoders.len(), 1);
}

#[test]
fn a_source_cut_away_from_keeps_its_session_parked_for_its_next_cut() {
    let (state, decoded, opened) = decoded_with_and_without_handover(
        &[
            cut("a1", "video-source", 0, 6, 0),
            cut("b", "other", 6, 6, 0),
            cut("a2", "video-source", 12, 6, 15),
        ],
        8,
    );
    assert_eq!(state.handovers, 1);
    assert_eq!(decoded.seeks, 2);
    assert_eq!(opened.seeks, 3);
    assert_eq!(
        state.decoders.keys().cloned().collect::<Vec<_>>(),
        [cut("a2", "video-source", 12, 6, 15).key()],
        "the other source is read no more, so its session closed"
    );
}

#[test]
fn cuts_read_at_once_never_take_each_others_session() {
    let (state, decoded, _) = decoded_with_and_without_handover(
        &[
            cut("a", "video-source", 0, 12, 0),
            cut("b", "video-source", 6, 12, 30),
        ],
        8,
    );
    assert_eq!(state.handovers, 0);
    assert_eq!(decoded.seeks, 2);
}

#[test]
fn of_several_parked_sessions_the_one_that_decodes_on_is_taken() {
    let (state, decoded, _) = decoded_with_and_without_handover(
        &[
            cut("a1", "video-source", 0, 6, 0),
            cut("a2", "video-source", 0, 6, 40),
            cut("a3", "video-source", 6, 6, 20),
        ],
        8,
    );
    assert_eq!(state.handovers, 1);
    assert_eq!(decoded.seeks, 2, "a3 decodes on from where a1 stopped");
}

#[test]
fn a_reverse_cut_hands_over_its_session_without_its_window() {
    let reverse = Cut {
        backward: true,
        ..cut("a", "video-source", 0, 9, 20)
    };
    let (state, _, _) =
        decoded_with_and_without_handover(&[reverse, cut("b", "video-source", 9, 9, 14)], 8);
    assert_eq!(state.handovers, 1);
    assert!(state.reverse_windows_built > 0);
    assert!(state.reverse_windows.is_empty());
    assert_eq!(state.reverse_cache_bytes, 0);
}

#[test]
fn parked_sessions_give_way_first_when_sessions_run_short() {
    let (state, _, _) = decoded_with_and_without_handover(
        &[
            cut("a1", "video-source", 0, 6, 0),
            cut("b1", "other", 6, 6, 0),
            cut("a2", "video-source", 12, 6, 15),
            cut("b2", "other", 18, 6, 10),
        ],
        1,
    );
    assert_eq!(state.handovers, 0);
    assert_eq!(state.session_reopens, 0);

    let (state, decoded, _) = decoded_with_and_without_handover(
        &[
            cut("a1", "video-source", 0, 6, 0),
            cut("b1", "other", 0, 6, 0),
            cut("t", "third", 6, 6, 0),
            cut("b2", "other", 12, 6, 10),
            cut("a2", "video-source", 18, 6, 2),
        ],
        2,
    );
    assert_eq!(state.handovers, 1);
    assert_eq!(
        decoded.seeks, 4,
        "short of a session for t, a1, whose source is read later, gives way; b2 decodes on from b1"
    );
}

fn cut_export(output: &Path, shared: bool, fixture: &str) -> Request {
    let second = if shared { "cuts" } else { "cuts-apart" };
    let span = |start: i64, end: i64| json!({"start": start * FRAME, "end": end * FRAME});
    let clip = |id: &str, source: &str, at: i64, from: i64| {
        json!({"id": id, "source_id": source,
            "timeline_range": span(at, at + 9), "source_range": span(from, from + 9)})
    };
    let request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "cuts",
        "project": {
            "schema_version": 1, "id": "cuts", "name": "Cuts",
            "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [
                {"id": "cuts", "locator": "fixture://cuts", "kind": "video"},
                {"id": "cuts-apart", "locator": "fixture://cuts-apart", "kind": "video"}
            ],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                clip("a", "cuts", 0, 0), clip("b", second, 9, 12)
            ]}]}
        },
        "assets": {"cuts": corpus(fixture), "cuts-apart": corpus(fixture)},
        "startTicks": 0, "endTicks": 18 * FRAME,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "videoQuality": "very-high",
        "output": output
    });
    parse_request(&request.to_string()).expect("request")
}

fn exports_hand_the_cut_over(host: &mut Host, fixture: &str) {
    let directory = scratch_directory("decoder-handover");
    let shared = directory.join("shared.mp4");
    let result = host
        .handle(cut_export(&shared, true, fixture), &mut |_| Ok(()))
        .expect("export");
    let performance = &result["performance"];
    assert_eq!(performance["decoderHandovers"], 1, "{performance}");
    assert_eq!(performance["decodeSeeks"], 1, "{performance}");
    assert_eq!(performance["decoderSessionReopens"], 0, "{performance}");
    let apart = directory.join("apart.mp4");
    let result = host
        .handle(cut_export(&apart, false, fixture), &mut |_| Ok(()))
        .expect("export");
    let performance = &result["performance"];
    assert_eq!(performance["decoderHandovers"], 0, "{performance}");
    assert_eq!(performance["decodeSeeks"], 2, "{performance}");
    assert_eq!(
        std::fs::read(&shared).expect("shared"),
        std::fs::read(&apart).expect("apart"),
        "a handed over session decodes the same frames"
    );
}

#[test]
fn an_export_hands_a_cut_the_session_of_the_cut_before() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    exports_hand_the_cut_over(&mut host, "h264-bt709-copy.mp4");
}

#[test]
fn a_hardware_decoded_export_hands_a_cut_the_session_of_the_cut_before() {
    let _gpu = gpu_test_lock();
    let mut host = match create_gpu_test_host(VideoDecodePolicy::HardwareRequired) {
        Ok(host) => host,
        Err(error) => {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::HardwareDecodeImport,
                "the hardware-required host was refused: {}",
                error.message
            );
            return;
        }
    };
    exports_hand_the_cut_over(&mut host, "h264-bt709-copy.mp4");
}
