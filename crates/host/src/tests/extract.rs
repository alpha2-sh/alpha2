use super::requests::{SERVE_CHILD, ServeChild};
use super::*;
use std::sync::OnceLock;

use alpha2_engine::extract::fixtures::{digest_values, fnv1a};
use alpha2_test_support::in_own_process;

const VIDEO: &str = "h264-bt709-copy.mp4";

fn project() -> Value {
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 320, "height": 180, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [
            { "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 60_000 }, "source_range": { "start": 0, "end": 60_000 } }
        ] }] }
    })
}

fn descriptor() -> Value {
    serde_json::to_value(alpha2_engine::extract::fixtures::digest_descriptor(
        alpha2_engine::extract::fixtures::video_input(
            alpha2_engine::extract::VideoFormat::Luma8,
            960,
        ),
    ))
    .expect("descriptor")
}

pub(super) fn extract(id: &str, end: i64) -> String {
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "extract",
        "project": project(),
        "assets": { "v": corpus(VIDEO) },
        "descriptor": descriptor(),
        "request": {
            "extractor": "alpha2.test.digest", "version": 1,
            "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": end }, "size": 64 },
            "outputs": { "digest": "frames" }
        }
    })
    .to_string()
}

/// Answers every step of `id` as the digest fixture would, until the response; returns it and
/// how many steps came. `misbehave(seq)` replaces an ack.
fn run_client(
    serving: &mut ServeChild,
    id: &str,
    mut misbehave: impl FnMut(u64, &Value) -> Option<Option<String>>,
) -> (Value, u64) {
    let mut steps = 0;
    loop {
        let (message, attachments) = serving.message_with_attachments(Duration::from_secs(120));
        if message["type"] == "state" || message["type"] == "progress" || message["requestId"] != id
        {
            continue;
        }
        if message["type"] != "extract.step" {
            return (message, steps);
        }
        steps += 1;
        let seq = message["seq"].as_u64().expect("seq");
        if let Some(replacement) = misbehave(seq, &message) {
            if let Some(ack) = replacement {
                serving.write(&ack);
            }
            continue;
        }
        answer_step(serving, id, &message, &attachments);
    }
}

fn answer_step(serving: &mut ServeChild, id: &str, message: &Value, attachments: &[u8]) {
    let delivered = match message["step"].as_str() {
        Some("video") => Some(&message["time"]),
        Some("audio") => Some(&message["start"]),
        _ => None,
    };
    let emits = delivered.map_or_else(
        || json!([]),
        |time| {
            let [hi, lo] = digest_values(fnv1a(attachments.iter().copied()));
            json!([{ "output": "digest", "time": time, "values": [hi, lo] }])
        },
    );
    serving.write(&json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": id, "seq": message["seq"], "emits": emits }).to_string());
}

fn run_recording(serving: &mut ServeChild, id: &str) -> (Value, Vec<Value>) {
    let mut seen = Vec::new();
    loop {
        let (message, attachments) = serving.message_with_attachments(Duration::from_secs(120));
        if message["type"] == "state" || message["requestId"] != id {
            continue;
        }
        if message["type"] == "progress" {
            let mut report = message.clone();
            let fields = report.as_object_mut().expect("object");
            for envelope in ["protocolVersion", "type", "requestId", "phase"] {
                fields.remove(envelope);
            }
            assert_eq!(message["phase"], "extract", "{message}");
            seen.push(report);
            continue;
        }
        if message["type"] != "extract.step" {
            return (message, seen);
        }
        seen.push(message["step"].clone());
        answer_step(serving, id, &message, &attachments);
    }
}

/// The same run in process, with the Rust digest fixture over the host-core reader.
fn in_process(end: i64) -> Vec<alpha2_model::DataSet> {
    in_process_of(
        VIDEO,
        &json!({ "from": "source", "source_id": "v", "range": { "start": 0, "end": end }, "size": 64 }),
    )
}

pub(super) fn in_process_of(video: &str, input: &Value) -> Vec<alpha2_model::DataSet> {
    let project = alpha2_model::Project::from_json(&project().to_string()).expect("project");
    let request: alpha2_engine::extract::ExtractRequest = serde_json::from_value(json!({
        "extractor": "alpha2.test.digest", "version": 1,
        "input": input,
        "outputs": { "digest": "frames" }
    }))
    .expect("request");
    let mut extractor = alpha2_engine::extract::fixtures::Digest::new(
        alpha2_engine::extract::fixtures::video_input(
            alpha2_engine::extract::VideoFormat::Luma8,
            960,
        ),
    );
    let renderer = alpha2_render::CpuRenderer::new(1);
    let decoder = alpha2_native::NativeDecoder::open(corpus(video)).expect("decoder");
    let slack = decoder.presentation_slack();
    let reader = alpha2_host_pipeline::extract::VideoReader::new(
        decoder,
        SourceId::new("v").expect("id"),
        slack,
        (&request.input).into(),
        alpha2_media::CancelToken::default(),
    );
    let mut supplier = alpha2_host_pipeline::extract::ReaderSupplier::<
        _,
        alpha2_native::NativeAudioDecoder,
    >::new(&renderer, Some(reader), None);
    alpha2_host_pipeline::extract::run(
        &project,
        request,
        &mut extractor,
        &mut supplier,
        None,
        &mut |_| Ok(()),
    )
    .expect("run")
}

#[test]
fn an_extraction_reads_the_picture_on_screen_where_an_edit_begins() {
    let digests = |video: &str, start: i64, end: i64| {
        let input = json!({
            "from": "source", "source_id": "v", "range": { "start": start, "end": end }, "size": 64
        });
        let sets = in_process_of(video, &input);
        let alpha2_model::DataValues::Scalars(samples) = &sets[0].values else {
            panic!("scalars");
        };
        samples.clone()
    };
    let edited = digests("h264-edit-mid-picture.mp4", 0, 8_000);
    let whole = digests(VIDEO, 15 * 4_000, 18 * 4_000);
    let slack = alpha2_time::presentation_slack(1, 15_360, 0).ticks();
    assert_eq!(ticks(&edited.times), [0, 398 - slack, 4_398 - slack]);
    assert_eq!(edited.values, whole.values);
}

struct Acknowledging<F> {
    acks: Arc<OnceLock<Arc<crate::extract_request::AckRoutes>>>,
    seen: F,
    frame: Vec<u8>,
}

impl<F: FnMut(&Value, &[u8])> std::io::Write for Acknowledging<F> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.frame.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let frame = std::mem::take(&mut self.frame);
        for (message, attachments) in crate::serve_io::messages_of(&frame) {
            if message["type"] == "extract.step" {
                let delivered = attachments.first().map_or(&[][..], |first| &first.bytes);
                (self.seen)(&message, delivered);
                let id = message["requestId"].as_str().expect("id");
                let ack = json!({ "seq": message["seq"], "emits": [] }).to_string();
                self.acks.get().expect("connected").route(id, ack);
            }
        }
        Ok(())
    }
}

pub(super) fn extract_through_ack_routes(
    host: &mut Host,
    request: &Value,
    seen: impl FnMut(&Value, &[u8]) + Send + 'static,
) -> Result<Value, HostError> {
    let Request::Extract(parsed) = parse_request(&request.to_string())? else {
        unreachable!("an extract line parses as an extract");
    };
    let id = request["requestId"].as_str().expect("id");
    let _request = crate::termination::terminations().begin_request(id);
    let acks = Arc::<OnceLock<_>>::default();
    let out = crate::serve_io::Responder::new(Box::new(Acknowledging {
        acks: Arc::clone(&acks),
        seen,
        frame: Vec::new(),
    }));
    acks.get_or_init(|| Arc::clone(out.acks()));
    crate::extract_request::handle(
        host,
        *parsed,
        &out,
        crate::extract_request::ExtractOptions::DEFAULT,
    )
}

fn graded_project(runtime_effect: bool) -> Value {
    let mut project = super::stills::titled_project();
    project["effect_resources"] =
        json!([{ "id": "grade", "kind": "lut3d", "locator": "asset://grade" }]);
    let mut nodes = vec![
        json!({ "id": "clip", "op": { "type": "clip" } }),
        json!({ "id": "graded", "op": { "type": "effect", "input": "clip", "effect": {
            "id": "alpha2.effect.lut-3d", "version": 1, "resources": { "lut": "grade" } } } }),
    ];
    if runtime_effect {
        nodes.push(
            json!({ "id": "tinted", "op": { "type": "effect", "input": "graded",
            "effect": { "id": "test.tint", "version": 1 } } }),
        );
    }
    let output = nodes.last().expect("nodes")["id"].clone();
    project["compositions"]
        .as_array_mut()
        .expect("compositions")
        .push(json!({ "id": "grade", "nodes": nodes, "output": output }));
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        if track["id"] == "titles" {
            track["clips"][0]["composition"] = json!({ "id": "grade" });
        }
    }
    project
}

#[test]
fn timeline_frames_of_a_run_are_the_stills_at_their_times() {
    let _gpu = gpu_test_lock();
    in_own_process(|| {
        let size = json!({ "width": 64, "height": 43 });
        for renderer in [
            crate::config::RendererPolicy::Gpu,
            crate::config::RendererPolicy::Cpu,
        ] {
            let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
            let gpu = renderer == crate::config::RendererPolicy::Gpu;
            let inputs = json!({
                "protocolVersion": 2, "project": graded_project(gpu),
                "assets": super::stills::assets(), "fonts": [super::stills::font()],
                "effectAssets": { "grade": corpus("parity-grade.cube") },
                "effects": if gpu { json!([{ "id": "test.tint", "version": 1, "kind": "effect",
                    "wgslBody": "fn effect(uv: vec2f, src: vec4f) -> vec4f { return vec4f(src.r, 0.0, src.b, src.a); }" }]) }
                    else { json!([]) },
            });
            let with = |fields: Value| {
                let mut request = inputs.clone();
                for (key, value) in fields.as_object().expect("fields") {
                    request[key] = value.clone();
                }
                request
            };
            let delivered = std::sync::Arc::new(Mutex::new(Vec::new()));
            let kept = std::sync::Arc::clone(&delivered);
            let mut described = descriptor();
            described["input"]["format"] = json!("rgba8");
            extract_through_ack_routes(
            &mut host,
            &with(json!({
                "requestId": "run", "operation": "extract",
                "descriptor": described,
                "request": {
                    "extractor": "alpha2.test.digest", "version": 1,
                    "input": { "from": "timeline", "size": 64, "range": { "start": 0, "end": 180_000 },
                        "passes": [{ "start": 0, "direction": "forward" },
                            { "start": 179_999, "direction": "backward" }] },
                    "outputs": { "digest": "frames" }
                }
            })),
            move |step, picture| {
                if step["step"] == "video" {
                    let time = step["time"].as_i64().expect("time");
                    kept.lock().expect("kept").push((time, picture.to_vec()));
                }
            },
        )
        .expect("a run");
            let delivered = std::mem::take(&mut *delivered.lock().expect("delivered"));
            assert_eq!(delivered.len(), 72, "36 frames each way");
            let mut again = delivered[..36].to_vec();
            again.reverse();
            assert!(
                again == delivered[36..],
                "{renderer:?}: the way back differs"
            );
            let directory = scratch_directory(&format!("timeline-frames-{renderer:?}"));
            for (time, picture) in delivered[..36].iter().step_by(5) {
                let path = directory.join(format!("{time}.png"));
                let still = with(json!({
                    "requestId": "still", "operation": "still", "size": size,
                    "stills": [{ "time": time, "output": path }],
                }));
                host.handle(
                    parse_request(&still.to_string()).expect("a still request"),
                    &mut |_| Ok(()),
                )
                .expect("a still");
                let (drawn, pixels) = super::stills::read_png(&path);
                assert_eq!(drawn, (64, 43));
                assert!(
                    pixels == *picture,
                    "{renderer:?}: the frame at {time} differs"
                );
            }
        }
    });
}

fn with_timeline_frames(
    video: &str,
    project: &Value,
    read: impl FnOnce(&mut crate::extract_request::TimelineFrames<'_>),
) {
    let mut host = create_host_with(
        VideoDecodePolicy::Software,
        crate::config::RendererPolicy::Cpu,
    )
    .expect("host");
    let project = crate::tests::request_project(project);
    let (paths, _) = host
        .extract_media(
            &project,
            &HashMap::from([("v".to_owned(), corpus(video).into())]),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &[],
            crate::protocol::ExportMedia::default(),
            None,
            alpha2_host_protocol::requests::RemoteContentHash::default(),
        )
        .expect("media");
    let range = project.document().default_export_range().expect("range");
    let mut frames = crate::extract_request::TimelineFrames {
        host: &mut host,
        assets: &paths,
        effect_assets: &HashMap::new(),
        effects: Vec::new(),
        range,
        rate: project.document().settings.frame_rate,
        project,
        session: None,
    };
    read(&mut frames);
    if let Some(session) = frames.session.take() {
        session.finish().expect("closes");
    }
    host.end_extract();
}

#[test]
fn a_timeline_run_keeps_one_decoder_open() {
    let _gpu = gpu_test_lock();
    with_timeline_frames(VIDEO, &project(), |frames| {
        for frame in 0..15 {
            frames
                .frame(MediaTime::from_ticks(frame * 4_000), 64, None)
                .expect("a frame");
        }
        let metrics = &frames.session.as_ref().expect("one session").metrics;
        assert_eq!(metrics.software_decoded_frames, 15);
        assert_eq!(metrics.decoder_session_reopens, 0);
    });
}

#[test]
fn a_backward_timeline_pass_decodes_from_windows() {
    let _gpu = gpu_test_lock();
    let end = 60 * 4_000;
    let mut project = project();
    project["timeline"]["tracks"][0]["clips"][0]["timeline_range"]["end"] = json!(end);
    project["timeline"]["tracks"][0]["clips"][0]["source_range"]["end"] = json!(end);
    with_timeline_frames("h264-4k-long-gop.mp4", &project, |frames| {
        let mut pass = |order: &mut dyn Iterator<Item = i64>| {
            order
                .map(|frame| {
                    let time = MediaTime::from_ticks(frame * 4_000);
                    frames.frame(time, 64, None).expect("a frame").rgba
                })
                .collect::<Vec<_>>()
        };
        let forward = pass(&mut (0..60));
        let mut backward = pass(&mut (0..60).rev());
        backward.reverse();
        assert!(forward == backward, "the way back differs");
        let metrics = &frames.session.as_ref().expect("one session").metrics;
        let (hits, windows) = (metrics.reverse_cache_hits, metrics.reverse_windows_built);
        assert!(
            hits >= 58,
            "{hits} of 60 frames came from {windows} windows"
        );
        assert!(windows <= 8, "{windows} windows for 60 frames");
    });
}

fn cancelled_while_decoding(id: &'static str, input: Value) -> HostError {
    let mut request: Value = serde_json::from_str(&extract(id, 0)).expect("request");
    request["project"]["timeline"]["tracks"][0]["clips"][0] = json!({
        "id": "c", "source_id": "v",
        "timeline_range": { "start": 0, "end": 40_000 },
        "source_range": { "start": 560_000, "end": 600_000 }
    });
    request["assets"]["v"] = json!(corpus("h264-4k-long-gop.mp4"));
    request["request"]["input"] = input;
    let mut host = Host::new_cpu(
        alpha2_render::CpuRenderer::new(1),
        std::collections::HashSet::new(),
        "test".to_owned(),
    );
    extract_through_ack_routes(&mut host, &request, move |step, _| {
        if step["step"] == "pass" {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                crate::termination::terminations().cancel_request(id);
            });
        }
    })
    .expect_err("a cancelled extraction")
}

#[test]
fn a_cancel_while_a_source_decodes_is_answered_as_a_cancel() {
    in_own_process(|| {
        let error = cancelled_while_decoding(
            "cancelled-source",
            json!({ "from": "source", "source_id": "v", "size": 64,
                "range": { "start": 560_000, "end": 600_000 } }),
        );
        assert_eq!(error.code, "CANCELLED", "{}", error.message);
    });
}

#[test]
fn a_cancel_while_a_timeline_decodes_is_answered_as_a_cancel() {
    in_own_process(|| {
        let error = cancelled_while_decoding(
            "cancelled-timeline",
            json!({ "from": "timeline", "size": 64, "range": { "start": 0, "end": 40_000 } }),
        );
        assert_eq!(error.code, "CANCELLED", "{}", error.message);
    });
}

#[test]
fn a_client_extractor_gives_the_data_the_rust_one_does() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    let params = json!({ "level": 0.5 });
    let mut request: Value = serde_json::from_str(&extract("x", 40_000)).expect("request");
    request["request"]["params"] = params.clone();
    serving.write(&request.to_string());
    let mut told = Value::Null;
    let (answer, steps) = run_client(&mut serving, "x", |_, message| {
        if message["step"] == "begin" {
            told = message["context"]["params"].clone();
        }
        None
    });
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(told, params);
    let sets: Vec<alpha2_model::DataSet> =
        serde_json::from_value(answer["result"]["dataSets"].clone()).expect("data sets");
    let mut expected = in_process(40_000);
    let made_by = expected[0].made_by.as_mut().expect("made by");
    made_by.params = params.as_object().expect("object").clone();
    // The host records the conformed original; the in-process run was given none.
    expected[0].made_from.clone_from(&sets[0].made_from);
    assert_eq!(sets, expected);
    assert!(sets[0].made_from.is_some());
    // begin, pass, ten frames, end.
    assert_eq!(steps, 13);
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_clients_values_come_back_with_the_digits_it_sent() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 4_000));
    let (answer, _) = run_client(&mut serving, "x", |seq, message| {
        (message["step"] == "video").then(|| {
            Some(json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": "x", "seq": seq,
                         "emits": [{ "output": "digest", "time": message["time"], "values": [0.1, 0.3333] }] }).to_string())
        })
    });
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(
        answer["result"]["dataSets"][0]["values"],
        json!([0.1, 0.3333]),
        "{answer}"
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_run_reports_its_begin_each_pass_each_delivery_and_its_end() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 40_000));
    let (answer, seen) = run_recording(&mut serving, "x");
    assert_eq!(answer["ok"], true, "{answer}");
    let report = |stage: &str, completed: u64, covered: u64| {
        json!({ "stage": stage, "pass": 0, "completed": completed, "total": null,
                "covered": covered, "span": 40_000 })
    };
    let mut expected = vec![
        report("begin", 0, 0),
        json!("begin"),
        report("pass", 0, 0),
        json!("pass"),
    ];
    for frame in 0..10 {
        expected.push(json!("video"));
        expected.push(report("pass", frame + 1, frame * 4_000));
    }
    expected.extend([report("end", 10, 40_000), json!("end")]);
    assert_eq!(seen, expected);
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_invalid_emit_ends_the_request() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 40_000));
    let (answer, _) = run_client(&mut serving, "x", |seq, message| {
        (message["step"] == "video").then(|| {
            Some(json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": "x", "seq": seq,
                         "emits": [{ "output": "digest", "time": message["time"], "values": [2e10, 0] }] }).to_string())
        })
    });
    assert_eq!(answer["error"]["code"], "INVALID_EMIT", "{answer}");
    assert_eq!(answer["error"]["details"]["index"], 0, "{answer}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_acknowledgement_is_exact() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    let ack = |fields: &Value| {
        let mut ack = json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": "x" });
        ack.as_object_mut()
            .expect("an object")
            .extend(fields.as_object().expect("an object").clone());
        Some(ack.to_string())
    };
    let mut answered = |fields: &dyn Fn(u64) -> Value| {
        serving.write(&extract("x", 10_000));
        run_client(&mut serving, "x", |seq, message| {
            (message["step"] == "end").then(|| ack(&fields(seq)))
        })
        .0
    };
    let wrong = [
        answered(&|seq| json!({ "seq": seq, "emit": [] })),
        answered(&|seq| json!({ "seq": seq, "eror": { "message": "broken" } })),
        answered(&|seq| json!({ "seq": seq, "emits": [], "x": 1 })),
        answered(&|seq| json!({ "seq": seq, "error": { "message": "broken", "code": "X" } })),
        answered(&|seq| json!({ "seq": seq })),
        answered(&|seq| json!({ "seq": seq, "emits": [], "error": { "message": "broken" } })),
    ];
    let named = [
        "`emit`",
        "`eror`",
        "`x`",
        "`code`",
        "exactly one",
        "exactly one",
    ];
    let told: Vec<(&Value, bool)> = wrong
        .iter()
        .zip(named)
        .map(|(answer, name)| {
            let message = answer["error"]["message"].as_str().unwrap_or_default();
            let refused = answer["error"]["code"] == "INVALID_REQUEST" && message.contains(name);
            (answer, refused)
        })
        .collect();
    assert!(told.iter().all(|(_, refused)| *refused), "{told:#?}");
    let emits = answered(&|seq| json!({ "seq": seq, "emits": [] }));
    assert_eq!(emits["ok"], true, "{emits}");
    let failed = answered(&|seq| json!({ "seq": seq, "error": { "message": "broken" } }));
    assert_eq!(failed["error"]["code"], "EXTRACTOR_FAILED", "{failed}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_acknowledgement_of_another_step_is_ignored_whatever_it_holds() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 10_000));
    let begin = loop {
        let message = serving.message(Duration::from_secs(120));
        if message["type"] == "extract.step" {
            break message;
        }
    };
    serving.write(
        r#"{"protocolVersion":2,"operation":"extract.ack","requestId":"x","seq":99,"emit":[]}"#,
    );
    answer_step(&mut serving, "x", &begin, &[]);
    let (answer, _) = run_client(&mut serving, "x", |_, _| None);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_silent_client_times_out_and_frees_its_slot() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[(
            "ALPHA2_TEST_SERVE_ARGS",
            "--extract-step-timeout 300 --max-running 1",
        )],
    );
    serving.write(&extract("x", 40_000));
    let (answer, _) = run_client(&mut serving, "x", |_, message| {
        (message["step"] == "video").then_some(None)
    });
    assert_eq!(answer["error"]["code"], "EXTRACTOR_TIMEOUT", "{answer}");
    serving.write(r#"{"protocolVersion":2,"requestId":"next","operation":"capabilities"}"#);
    let next = loop {
        let message = serving.message(Duration::from_secs(60));
        if message["requestId"] == "next" {
            break message;
        }
    };
    assert_eq!(next["ok"], true, "{next}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_cancel_mid_pass_answers_cancelled() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 40_000));
    let mut cancelled = false;
    let (answer, _) = run_client(&mut serving, "x", |seq, message| {
        (message["step"] == "video" && seq == 4 && !cancelled).then(|| {
            cancelled = true;
            Some(
                r#"{"protocolVersion":2,"requestId":"x:cancel","operation":"cancel","target":"x"}"#
                    .to_owned(),
            )
        })
    });
    assert_eq!(answer["error"]["code"], "CANCELLED", "{answer}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_extract_runs_beside_an_export_and_a_still() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("extract-beside");
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[("ALPHA2_TEST_SERVE_ARGS", "--max-running 3")],
    );
    serving.write(&extract("x", 40_000));
    // Wait for the extraction to begin, then start the others while it waits on its client.
    let begin = loop {
        let message = serving.message(Duration::from_secs(60));
        if message["type"] == "extract.step" {
            break message;
        }
    };
    let export = json!({ "protocolVersion": 2, "requestId": "e", "operation": "export", "project": project(),
                         "assets": { "v": corpus(VIDEO) }, "output": dir.join("out.mp4"), "includeAudio": false,
                         "startTicks": 0, "endTicks": 40_000, "frameRate": { "num": 30, "den": 1 },
                         "videoCodec": "mpeg4-part2", "overwrite": true });
    let still = json!({ "protocolVersion": 2, "requestId": "s", "operation": "still", "project": project(),
                        "assets": { "v": corpus(VIDEO) }, "stills": [{ "time": 1_000 }] });
    serving.write(&export.to_string());
    serving.write(&still.to_string());
    serving.write(&json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": "x", "seq": begin["seq"], "emits": [] }).to_string());
    let mut answers = std::collections::HashMap::new();
    let mut pending = begin;
    while answers.len() < 3 {
        let (message, attachments) = if pending.is_null() {
            serving.message_with_attachments(Duration::from_secs(120))
        } else {
            (std::mem::take(&mut pending), Vec::new())
        };
        if message["type"] == "extract.step" {
            if message["seq"] == 1 {
                continue;
            }
            let emits = if message["step"] == "video" {
                let [hi, lo] = digest_values(fnv1a(attachments.iter().copied()));
                json!([{ "output": "digest", "time": message["time"], "values": [hi, lo] }])
            } else {
                json!([])
            };
            serving.write(&json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": "x", "seq": message["seq"], "emits": emits }).to_string());
        } else if message.get("ok").is_some() {
            answers.insert(
                message["requestId"].as_str().unwrap_or_default().to_owned(),
                message,
            );
        }
    }
    for id in ["x", "e", "s"] {
        assert_eq!(answers[id]["ok"], true, "{id}: {}", answers[id]);
    }
    assert_eq!(serving.finish(), Some(0));
}

/// No acknowledgement can arrive once the input ends: the step is answered `CANCELLED`.
#[test]
fn an_extraction_whose_input_ends_before_an_acknowledgement_is_cancelled() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 40_000));
    loop {
        let message = serving.message(Duration::from_secs(60));
        if message["type"] == "extract.step" {
            break;
        }
    }
    drop(serving.stdin.take());
    let answer = loop {
        let message = serving.message(Duration::from_secs(60));
        if message.get("ok").is_some() {
            break message;
        }
    };
    assert_eq!(answer["error"]["code"], "CANCELLED", "{answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("the input ended before step")),
        "{answer}"
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_client_that_takes_two_request_stall_limits_over_begin_is_not_stalled() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_REQUEST_STALL_MS", "500")]);
    serving.write(&extract("x", 40_000));
    let (answer, _) = run_client(&mut serving, "x", |seq, _| {
        if seq == 1 {
            std::thread::sleep(Duration::from_millis(1000));
        }
        None
    });
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["hostState"], "ready", "{answer}");
    assert_eq!(serving.finish(), Some(0));
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn table_extract_line_project_and_assets(
    id: &str,
    name: &str,
    root: &Path,
) -> (String, Value, Value) {
    let table: Value = serde_json::from_slice(
        &std::fs::read(repository().join("tests/cases/surface-conformance.json")).expect("table"),
    )
    .expect("json");
    let case = table["extract"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == name)
        .expect("case")
        .clone();
    let project = table["projects"][case["project"].as_str().expect("project")].clone();
    let assets: serde_json::Map<String, Value> = case["assets"]
        .as_object()
        .expect("assets")
        .iter()
        .map(|(id, path)| (id.clone(), json!(root.join(path.as_str().expect("path")))))
        .collect();
    let line = json!({
        "protocolVersion": 2, "requestId": id, "operation": "extract",
        "project": project, "assets": assets,
        "descriptor": case["extractor"]["client"], "request": case["request"]
    });
    (line.to_string(), project, Value::Object(assets))
}

#[derive(Default)]
struct StereoMix {
    left: Vec<f32>,
    right: Vec<f32>,
}

impl alpha2_media::AudioBlockSink for StereoMix {
    fn write_audio(
        &mut self,
        block: &alpha2_media::AudioBlock,
        _cancel: &CancelToken,
    ) -> Result<(), alpha2_media::EncodeError> {
        self.left.extend_from_slice(&block.channels[0]);
        self.right.extend_from_slice(&block.channels[1]);
        Ok(())
    }
    fn finish_audio(&mut self, _cancel: &CancelToken) -> Result<(), alpha2_media::EncodeError> {
        Ok(())
    }
    fn abort_audio(&mut self) -> Result<(), alpha2_media::EncodeError> {
        Ok(())
    }
}

fn export_mix_from_zero(project: &Value, assets: &Value, frames: usize) -> StereoMix {
    let project = alpha2_model::Project::from_json(&project.to_string()).expect("project");
    let paths = assets
        .as_object()
        .expect("assets")
        .iter()
        .map(|(id, path)| {
            (
                id.clone(),
                PathBuf::from(path.as_str().expect("path")).into(),
            )
        })
        .collect();
    let mut sources = crate::audio::windowed_audio_sources(
        &project,
        &paths,
        project.settings.sample_rate,
        crate::memory::ByteBudget::exact(64 << 20),
        std::sync::Arc::default(),
    )
    .expect("sources");
    let snapshot = alpha2_engine::EngineProject::new(project).expect("snapshot");
    let mut mix = StereoMix::default();
    alpha2_host_pipeline::render_project_audio(
        &snapshot,
        &alpha2_host_pipeline::ProjectAudioRequest {
            channels: 2,
            start_sample: 0,
            total_frames: frames,
            block_sizes: &[4_096],
            taps: &[],
        },
        &mut sources,
        &mut mix,
        &CancelToken::default(),
    )
    .expect("export mix");
    mix
}

#[test]
fn an_audio_extractor_over_the_timeline_runs() {
    const RANGE_SAMPLES: usize = 192_000;
    const BLOCK: usize = 1_024;
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    let (line, project, assets) =
        table_extract_line_project_and_assets("x", "digest-timeline-audio", &repository());
    serving.write(&line);
    let (answer, steps) = run_client(&mut serving, "x", |_, _| None);
    assert_eq!(answer["ok"], true, "{answer}");
    let sets: Vec<alpha2_model::DataSet> =
        serde_json::from_value(answer["result"]["dataSets"].clone()).expect("data sets");
    let alpha2_model::DataValues::Scalars(found) = &sets[0].values else {
        panic!("scalars: {answer}")
    };
    assert_eq!(sets[0].anchor, alpha2_model::DataAnchor::Timeline);

    let mix = export_mix_from_zero(&project, &assets, RANGE_SAMPLES);
    assert!(mix.left.iter().any(|sample| *sample != 0.0));
    let mut times = Vec::new();
    let mut values = Vec::new();
    for (index, (left, right)) in mix
        .left
        .chunks(BLOCK)
        .zip(mix.right.chunks(BLOCK))
        .enumerate()
    {
        let start = i64::try_from(index * BLOCK).expect("start");
        times.push(MediaTime(alpha2_media::sample_ticks_floor(start, 48_000)));
        let bytes = left
            .iter()
            .chain(right)
            .flat_map(|sample| sample.to_le_bytes());
        values.extend(digest_values(fnv1a(bytes)).map(Some));
    }
    assert_eq!(found.times, times);
    assert_eq!(found.values, values);
    let blocks = u64::try_from(RANGE_SAMPLES.div_ceil(BLOCK)).expect("blocks");
    assert_eq!(steps, blocks + 3, "begin, pass, each block, end");
    assert_eq!(serving.finish(), Some(0));
}

fn write_float_wav(path: &Path, samples: Vec<f32>) {
    use alpha2_media::{AudioBlock, AudioBlockSink, CancelToken, SpeakerLayout};

    let cancel = CancelToken::default();
    let mut sink =
        alpha2_native::NativeWavEncodeSink::create_with_speakers(path, 48_000, SpeakerLayout::MONO)
            .expect("wav");
    sink.write_audio(
        &AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: SpeakerLayout::MONO,
            channels: vec![samples],
        },
        &cancel,
    )
    .expect("write");
    sink.finish_audio(&cancel).expect("finish");
}

#[test]
fn a_sound_with_an_invalid_sample_is_read_as_one_with_silence_there() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("extract-invalid-sample");
    let mut samples = (0..9_600_u16)
        .map(|at| f32::from(at % 100) / 200.0)
        .collect::<Vec<_>>();
    samples[4_000] = 0.0;
    let silent = dir.join("silent.wav");
    write_float_wav(&silent, samples.clone());
    samples[4_000] = f32::NAN;
    let broken = dir.join("broken.wav");
    write_float_wav(&broken, samples);

    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    for (from, channels) in [
        ("source", "mono"),
        ("source", "source"),
        ("timeline", "mono"),
    ] {
        let mut values = Vec::new();
        for path in [&silent, &broken] {
            let id = format!(
                "{from}-{channels}-{}",
                path.file_stem().expect("a name").display()
            );
            let mut input = json!({ "from": from, "range": { "start": 0, "end": 24_000 },
                                    "channels": channels });
            if from == "source" {
                input["source_id"] = json!("a");
            }
            let line = json!({
                "protocolVersion": 2, "requestId": id, "operation": "extract",
                "project": {
                    "schema_version": 1, "id": "p", "name": "P",
                    "settings": { "width": 64, "height": 36,
                        "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
                    "sources": [{ "id": "a", "kind": "audio", "locator": "a.wav" }],
                    "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "audio", "clips": [{
                        "id": "c", "source_id": "a",
                        "timeline_range": { "start": 0, "end": 24_000 },
                        "source_range": { "start": 0, "end": 24_000 } }] }] }
                },
                "assets": { "a": path },
                "descriptor": {
                    "id": "alpha2.test.digest", "version": 1,
                    "input": { "media": "audio", "from": ["source", "timeline"],
                               "format": "f32", "sample_rate": 48_000 },
                    "params_schema": { "type": "object" },
                    "outputs": [{ "name": "digest", "kind": "scalars", "channels": ["hi", "lo"],
                                  "interpolation": "hold" }]
                },
                "request": { "extractor": "alpha2.test.digest", "version": 1, "input": input,
                             "outputs": { "digest": "d" } }
            });
            serving.write(&line.to_string());
            let (answer, _) = run_client(&mut serving, &id, |_, _| None);
            assert_eq!(answer["ok"], true, "{id}: {answer}");
            let sets: Vec<alpha2_model::DataSet> =
                serde_json::from_value(answer["result"]["dataSets"].clone()).expect("data sets");
            values.push(digests(&sets));
        }
        assert_eq!(values[0], values[1], "{from} {channels}");
    }
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_unknown_node_is_refused_before_anything_is_decoded() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    let nowhere = scratch_directory("extract-unknown-node");
    let (line, _, _) =
        table_extract_line_project_and_assets("x", "timeline-audio-unknown-node", &nowhere);
    serving.write(&line);
    let (answer, steps) = run_client(&mut serving, "x", |_, _| None);
    assert_eq!(answer["error"]["code"], "INVALID_REQUEST", "{answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("unknown bus drums")),
        "{answer}"
    );
    assert_eq!(steps, 0);
    assert_eq!(serving.finish(), Some(0));
}

fn digests(sets: &[alpha2_model::DataSet]) -> Vec<(i64, Vec<Option<f32>>)> {
    let alpha2_model::DataValues::Scalars(samples) = &sets[0].values else {
        panic!("scalars")
    };
    let width = samples.channels.len();
    samples
        .times
        .iter()
        .zip(samples.values.chunks(width))
        .map(|(time, values)| (time.ticks(), values.to_vec()))
        .collect()
}

#[test]
fn a_source_read_at_a_frame_rate_gets_the_frame_shown_at_each_grid_time() {
    for (video, end, rate) in [
        (VIDEO, 60_000, (5, 1)),
        ("vfr.mp4", 120_000, (10, 1)),
        ("frame-index-90fps.mov", 40_000, (24_000, 1_001)),
    ] {
        let input = |frame_rate: Option<(u32, u32)>| {
            let mut input = json!({ "from": "source", "source_id": "v",
                                    "range": { "start": 0, "end": end }, "size": 64 });
            if let Some((num, den)) = frame_rate {
                input["frame_rate"] = json!({ "num": num, "den": den });
            }
            input
        };
        let every = digests(&in_process_of(video, &input(None)));
        let gridded = digests(&in_process_of(video, &input(Some(rate))));
        let rate = alpha2_time::FrameRate::new(rate.0, rate.1).expect("rate");
        let mut expected: Vec<(i64, Vec<Option<f32>>)> = Vec::new();
        let mut frame = 0;
        while let Some(time) = rate.frame_start(frame).filter(|time| time.ticks() < end) {
            let shown = every
                .iter()
                .rev()
                .find(|(pts, _)| *pts <= time.ticks())
                .unwrap_or(&every[0]);
            if expected.last().map(|(pts, _)| *pts) != Some(shown.0) {
                expected.push(shown.clone());
            }
            frame += 1;
        }
        assert!(
            expected.len() > 1 && expected.len() < every.len(),
            "{video}"
        );
        assert_eq!(gridded, expected, "{video}");
    }
}

#[test]
fn pipelined_requests_past_the_queue_limit_do_not_deadlock_an_extract_or_cancel() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[("ALPHA2_TEST_SERVE_ARGS", "--max-running 1")],
    );
    serving.write(&extract("x", 40_000));
    let begin = loop {
        let message = serving.message(Duration::from_secs(60));
        if message["type"] == "extract.step" && message["step"] == "begin" {
            break message;
        }
    };

    let pad = "p".repeat(96 * 1024 * 1024);
    for id in ["pad-1", "pad-2", "pad-3"] {
        serving.write(&format!(
            r#"{{"protocolVersion":2,"requestId":"{id}","operation":"compose","action":"templates","pad":"{pad}"}}"#
        ));
    }
    serving.write(&format!(
        r#"{{"protocolVersion":2,"requestId":"overflow-export","operation":"export","pad":"{pad}"}}"#
    ));
    serving.write(&format!(
        r#"{{"protocolVersion":2,"requestId":"overflow-compose","operation":"compose","action":"templates","pad":"{pad}"}}"#
    ));
    drop(pad);

    serving.write(
        &json!({
            "protocolVersion": 2,
            "operation": "extract.ack",
            "requestId": "x",
            "seq": begin["seq"],
            "emits": []
        })
        .to_string(),
    );
    serving.write(
        r#"{"protocolVersion":2,"requestId":"cancel-pad","operation":"cancel","target":"pad-2"}"#,
    );

    let mut answers = std::collections::HashMap::new();
    while !answers.contains_key("x")
        || !answers.contains_key("overflow-export")
        || !answers.contains_key("overflow-compose")
        || !answers.contains_key("cancel-pad")
    {
        let (message, attachments) = serving.message_with_attachments(Duration::from_secs(120));
        if message["type"] == "extract.step" {
            answer_step(&mut serving, "x", &message, &attachments);
        } else if message.get("ok").is_some() {
            let id = message["requestId"].as_str().unwrap_or_default().to_owned();
            answers.insert(id, message);
        }
    }

    assert_eq!(answers["x"]["ok"], true, "{}", answers["x"]);
    assert_eq!(
        answers["overflow-export"]["error"]["code"], "RESOURCE_LIMIT",
        "{}",
        answers["overflow-export"]
    );
    assert_eq!(
        answers["overflow-export"]["error"]["message"], "queued request bytes exceed limit",
        "{}",
        answers["overflow-export"]
    );
    assert_eq!(
        answers["overflow-export"]["error"]["failure"]["hostCode"], "RESOURCE_LIMIT",
        "{}",
        answers["overflow-export"]
    );
    assert_eq!(
        answers["overflow-compose"]["error"]["code"], "RESOURCE_LIMIT",
        "{}",
        answers["overflow-compose"]
    );
    assert!(
        answers["overflow-compose"]["error"]
            .get("failure")
            .is_none()
    );
    assert_eq!(
        answers["cancel-pad"]["ok"], true,
        "{}",
        answers["cancel-pad"]
    );
    assert_eq!(answers["cancel-pad"]["result"]["target"], "pad-2");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn spamming_extract_acks_on_serve_does_not_block_or_break_cancellation() {
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[("ALPHA2_TEST_SERVE_ARGS", "--max-running 1")],
    );
    serving.write(&extract("x", 40_000));
    loop {
        let message = serving.message(Duration::from_secs(60));
        if message["type"] == "extract.step" && message["step"] == "begin" {
            break;
        }
    }

    for seq in 10_000..10_100 {
        serving.write(
            &json!({
                "protocolVersion": 2,
                "operation": "extract.ack",
                "requestId": "x",
                "seq": seq,
                "emits": []
            })
            .to_string(),
        );
    }
    serving
        .write(r#"{"protocolVersion":2,"requestId":"cancel-x","operation":"cancel","target":"x"}"#);

    let mut answers = std::collections::HashMap::new();
    while !answers.contains_key("x") || !answers.contains_key("cancel-x") {
        let message = serving.message(Duration::from_secs(60));
        if message.get("ok").is_some() {
            let id = message["requestId"].as_str().unwrap_or_default().to_owned();
            answers.insert(id, message);
        }
    }
    assert_eq!(answers["cancel-x"]["ok"], true, "{}", answers["cancel-x"]);
    assert_eq!(
        answers["x"]["error"]["code"], "CANCELLED",
        "{}",
        answers["x"]
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_extract_ack_with_attachments_fails_its_extraction_once() {
    use std::io::Write as _;
    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&extract("x", 40_000));
    let begin = loop {
        let message = serving.message(Duration::from_secs(60));
        if message["type"] == "extract.step" && message["step"] == "begin" {
            break message;
        }
    };
    let ack = json!({
        "protocolVersion": 2, "operation": "extract.ack", "requestId": "x", "seq": begin["seq"],
        "emits": [], "attachments": [{ "type": "a/b", "bytes": 1 }]
    })
    .to_string();
    let frame =
        alpha2_host_protocol::host_frames::frame_bytes(ack.as_bytes(), &[b"x"]).expect("frame");
    let stdin = serving.stdin.as_mut().expect("stdin open");
    stdin.write_all(&frame).expect("write");
    stdin.flush().expect("flush");
    let answer = loop {
        let message = serving.message(Duration::from_secs(60));
        if message["requestId"] == "x" && message.get("ok").is_some() {
            break message;
        }
    };
    assert_eq!(answer["error"]["code"], "INVALID_REQUEST", "{answer}");
    serving.write(
        r#"{"protocolVersion":2,"requestId":"after","operation":"compose","action":"templates"}"#,
    );
    let next = loop {
        let message = serving.message(Duration::from_secs(60));
        if message.get("ok").is_some() {
            break message;
        }
    };
    assert_eq!(next["requestId"], "after", "a second answer: {next}");
    assert_eq!(serving.finish(), Some(0));
}

fn full_range_declared() -> alpha2_media::ColorMetadata {
    alpha2_media::ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt709,
        transfer: alpha2_media::TransferFunction::Bt709,
        matrix: alpha2_media::ColorMatrix::Bt709,
        range: alpha2_media::ColorRange::Full,
        dynamic_range: alpha2_media::DynamicRange::Sdr,
    }
}

#[test]
fn a_source_extraction_reads_frames_with_the_declared_color() {
    let declared = full_range_declared();
    let mut project = project();
    project["sources"][0]["color_metadata"] = serde_json::to_value(declared).expect("color");
    let range = 40_000;
    let mut request: Value = serde_json::from_str(&extract("x", range)).expect("request");
    request["project"] = project.clone();

    let parsed = alpha2_model::Project::from_json(&project.to_string()).expect("project");
    let extract_request: alpha2_engine::extract::ExtractRequest = serde_json::from_value(json!({
        "extractor": "alpha2.test.digest", "version": 1,
        "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": range }, "size": 64 },
        "outputs": { "digest": "frames" }
    }))
    .expect("request");
    let mut extractor = alpha2_engine::extract::fixtures::Digest::new(
        alpha2_engine::extract::fixtures::video_input(
            alpha2_engine::extract::VideoFormat::Luma8,
            960,
        ),
    );
    let renderer = alpha2_render::CpuRenderer::new(1);
    let mut decoder = alpha2_native::NativeDecoder::open(corpus(VIDEO)).expect("decoder");
    decoder.declare_color(Some(declared));
    let slack = decoder.presentation_slack();
    let reader = alpha2_host_pipeline::extract::VideoReader::new(
        decoder,
        SourceId::new("v").expect("id"),
        slack,
        (&extract_request.input).into(),
        alpha2_media::CancelToken::default(),
    );
    let mut supplier = alpha2_host_pipeline::extract::ReaderSupplier::<
        _,
        alpha2_native::NativeAudioDecoder,
    >::new(&renderer, Some(reader), None);
    let mut expected = alpha2_host_pipeline::extract::run(
        &parsed,
        extract_request,
        &mut extractor,
        &mut supplier,
        None,
        &mut |_| Ok(()),
    )
    .expect("run");
    assert_ne!(
        digests(&expected),
        digests(&in_process(range)),
        "the declaration changes the frames"
    );

    let _gpu = gpu_test_lock();
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    serving.write(&request.to_string());
    let (answer, _) = run_client(&mut serving, "x", |_, _| None);
    assert_eq!(answer["ok"], true, "{answer}");
    let sets: Vec<alpha2_model::DataSet> =
        serde_json::from_value(answer["result"]["dataSets"].clone()).expect("data sets");
    expected[0].made_from.clone_from(&sets[0].made_from);
    let undeclared = digests(&in_process(range));
    assert_ne!(
        digests(&sets),
        undeclared,
        "the host extraction reads the frames as their tags say"
    );
    assert_eq!(sets, expected);
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn the_source_video_reader_draws_frames_with_the_declared_color_else_the_file_tags() {
    let input: alpha2_engine::extract::RequestInput = serde_json::from_value(
        json!({ "from": "source", "source_id": "v", "range": { "start": 0, "end": 120_000 } }),
    )
    .expect("input");
    let first_picture = |declared: Option<alpha2_media::ColorMetadata>| {
        let mut project = project();
        if let Some(declared) = declared {
            project["sources"][0]["color_metadata"] =
                serde_json::to_value(declared).expect("color");
        }
        let parsed = alpha2_model::Project::from_json(&project.to_string()).expect("project");
        let mut reader = crate::extract_request::source_video_reader(
            &parsed,
            &SourceId::new("v").expect("id"),
            corpus(VIDEO),
            &input,
            &alpha2_media::CancelToken::default(),
        )
        .expect("reader");
        reader
            .frame(
                alpha2_engine::extract::FrameFrom::Start(alpha2_time::MediaTime(0)),
                alpha2_engine::extract::Direction::Forward,
                64,
                &alpha2_render::CpuRenderer::new(1),
                None,
            )
            .expect("decode")
            .expect("a frame")
    };
    let full = full_range_declared();
    let limited = alpha2_media::ColorMetadata {
        range: alpha2_media::ColorRange::Limited,
        ..full
    };
    let tagged = first_picture(None);
    assert_eq!(first_picture(Some(limited)), tagged);
    assert_ne!(first_picture(Some(full)), tagged);
}
