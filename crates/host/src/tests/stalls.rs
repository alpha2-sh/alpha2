use super::*;

fn stalling_decode_worker(
    stall: crate::decode::InjectedStall,
    depth: usize,
    stall_timeout: Duration,
) -> crate::decode::DecodeWorker {
    faulty_decode_worker(stall, depth, stall_timeout, 1)
}

fn faulty_decode_worker(
    stall: crate::decode::InjectedStall,
    depth: usize,
    stall_timeout: Duration,
    concurrency: usize,
) -> crate::decode::DecodeWorker {
    configured_faulty_decode_worker(stall, depth, stall_timeout, concurrency, |_| {})
}

fn configured_faulty_decode_worker(
    stall: crate::decode::InjectedStall,
    depth: usize,
    stall_timeout: Duration,
    concurrency: usize,
    configure: impl FnOnce(&mut crate::decode::DecodeWorkerConfig),
) -> crate::decode::DecodeWorker {
    decode_worker_over(corpus("long-gop.mp4"), concurrency, |config| {
        config.depth = depth;
        config.stall_timeout = stall_timeout;
        config.stall = Some(stall);
        configure(config);
    })
}

/// Blocks before any file is opened, so the short limit cannot misfire on real work.
const STALL_IN_FIRST_JOB: crate::decode::InjectedStall =
    crate::decode::InjectedStall::AfterOperations(2);

fn stalling_job(index: u64) -> DecodeJob {
    let time = MediaTime::from_ticks(i64::try_from(index).expect("index fits") * 4_000);
    DecodeJob {
        generation: 0,
        index,
        time,
        needs: vec![FrameNeed {
            reader: None,
            clip_id: ClipId::new("clip-a").expect("clip ID"),
            source_id: SourceId::new("video-source").expect("source ID"),
            media_time: time,
            following: false,
            reduction: 1,
        }],
        reverse_runs: HashMap::new(),
    }
}

fn wait_for_stuck_frame(
    worker: &crate::decode::DecodeWorker,
    started: Instant,
) -> crate::error::HostPipelineError {
    loop {
        match worker.result_timeout(Duration::from_millis(10)) {
            Ok(Some(_)) => panic!("a stuck shard delivered a frame"),
            Ok(None) => assert!(
                started.elapsed() < Duration::from_secs(10),
                "the stall was never reported"
            ),
            Err(error) => break error,
        }
    }
}

#[test]
fn a_decoder_stuck_in_an_operation_fails_the_wait_for_its_frame() {
    // Vulkan decode waits on its fences with no timeout, so the export must not wait with it.
    let started = Instant::now();
    let worker = stalling_decode_worker(STALL_IN_FIRST_JOB, 2, Duration::from_millis(200));
    worker
        .send(stalling_job(0))
        .expect("the pool takes the job");
    let error = wait_for_stuck_frame(&worker, started);
    assert_eq!(error.code(), "DECODE_STALLED", "{error}");
    let (code, class) = stall_report(error.clone());
    assert_eq!(code, "DECODE_STALLED", "{error}");
    assert_eq!((class.code, class.resource), ("GPU_TIMEOUT", "unknown"));
    drop(worker);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_shard_that_panics_fails_the_export_at_once_as_a_defect() {
    // A panicking shard's sibling holds the channel open, so the pool must notice the panic or the
    // export fails 40 s later as a stall.
    let started = Instant::now();
    let worker = faulty_decode_worker(
        crate::decode::InjectedStall::PanicAfterOperations(2),
        2,
        Duration::from_secs(20),
        2,
    );
    worker
        .send(stalling_job(0))
        .expect("the pool takes the job");
    let error = wait_for_stuck_frame(&worker, started);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the panic was reported after {:?}",
        started.elapsed()
    );
    assert!(
        error
            .message
            .contains("panicked decoding a frame: injected decoder panic"),
        "{error}"
    );
    assert_eq!(
        error.phase().map(|(phase, _)| phase),
        Some(crate::failure::ExportPhase::Decode)
    );
    let (code, class) = stall_report(error.clone());
    assert_eq!(code, "INTERNAL", "{error}");
    assert_eq!((class.code, class.resource), ("DEFECT", "unknown"));
    assert!(
        worker
            .heartbeats
            .iter()
            .all(|beat| beat.stalled_for().is_none())
    );
    let dropping = Instant::now();
    drop(worker);
    assert!(dropping.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_stall_in_a_shard_with_a_hardware_session_is_reported_on_the_gpu() {
    // A client retries a stall in software only where the failure's resource is the GPU.
    let started = Instant::now();
    let worker = stalling_decode_worker(STALL_IN_FIRST_JOB, 2, Duration::from_millis(200));
    worker.heartbeats[0].opened_hardware();
    worker
        .send(stalling_job(0))
        .expect("the pool takes the job");
    let error = wait_for_stuck_frame(&worker, started);
    let (code, class) = stall_report(error.clone());
    assert_eq!(code, "DECODE_STALLED", "{error}");
    assert_eq!((class.code, class.resource), ("GPU_TIMEOUT", "gpu"));
}

/// A shard whose only hardware open failed is pinned to software, so its stall is not the GPU's.
#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
#[test]
fn a_stall_after_a_failed_hardware_open_is_not_reported_on_the_gpu() {
    let _gpu = gpu_test_lock();
    #[cfg(target_os = "linux")]
    let Some(context) = vulkan_video_context() else {
        return;
    };
    // D3D12VA has no MPEG-4 Part 2 decoder either.
    #[cfg(target_os = "windows")]
    let Some(context) = create_gpu_test_host(VideoDecodePolicy::Auto)
        .expect("host")
        .decode_d3d12()
    else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::D3d12Video,
            "this host has no D3D12VA decode"
        );
        return;
    };
    let started = Instant::now();
    // The third operation is the software open after the hardware one refused MPEG-4 Part 2.
    let worker = configured_faulty_decode_worker(
        STALL_IN_FIRST_JOB,
        2,
        Duration::from_millis(200),
        1,
        |config| {
            #[cfg(target_os = "linux")]
            {
                config.shared_vulkan = Some(context);
            }
            #[cfg(target_os = "windows")]
            {
                config.shared_d3d12 = Some(context);
            }
        },
    );
    worker
        .send(stalling_job(0))
        .expect("the pool takes the job");
    let error = wait_for_stuck_frame(&worker, started);
    assert!(!worker.heartbeats[0].holds_hardware(), "{error}");
    let (code, class) = stall_report(error.clone());
    assert_eq!(code, "DECODE_STALLED", "{error}");
    assert_eq!((class.code, class.resource), ("GPU_TIMEOUT", "unknown"));
}

/// The decoder's own message names neither the source nor the frame, so the host adds them; the
/// code still comes from the decoder.
#[test]
fn a_failed_decode_names_what_it_read_and_the_frame_it_was_for() {
    let scratch = scratch_directory("undecodable-video");
    let asset = scratch.join("not-a-video.mp4");
    std::fs::write(&asset, b"this file has no video stream at all").expect("asset");
    let worker = decode_worker_over(asset, 1, |_| {});
    let mut job = stalling_job(7);
    job.needs[0].media_time = MediaTime::from_ticks(60_000);
    job.needs[0].clip_id = ClipId::new("missing-effect").expect("clip ID");
    worker.send(job).expect("the pool takes the job");
    let started = Instant::now();
    let error = loop {
        match worker.result_timeout(Duration::from_millis(10)) {
            Ok(Some(_)) => panic!("an unreadable source decoded"),
            Ok(None) => assert!(started.elapsed() < Duration::from_secs(20)),
            Err(error) => break error,
        }
    };
    assert_eq!(
        error.phase(),
        Some((crate::failure::ExportPhase::Decode, Some(7))),
        "{error}"
    );
    let reported = HostError::from(error.clone());
    let attribution = "decoding source video-source (clip missing-effect) at 0.500 s: ";
    let (_, own) = reported
        .message
        .split_once(attribution)
        .unwrap_or_else(|| panic!("{error}"));
    assert!(!own.is_empty(), "{error}");
    assert_eq!(reported.code, "ALPHA2_ERROR", "{error}");
}

#[cfg(feature = "extensions")]
fn write_noise_apng(path: &Path, side: u32, frames: u32) {
    let file = std::fs::File::create(path).expect("animation file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), side, side);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_animated(frames, 0).expect("animated");
    let mut writer = encoder.write_header().expect("header");
    let mut state = 0x2545_f491_u32;
    let mut pixels = vec![0_u8; (side * side * 4) as usize];
    for _ in 0..frames {
        for byte in &mut pixels {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = state.to_le_bytes()[0];
        }
        writer.write_image_data(&pixels).expect("frame");
    }
    writer.finish().expect("animation");
}

/// A long provider open, or a shard waiting on another shard's provider call, is work, not a
/// `DECODE_STALLED` that would end the host. Each frame is held for a fixed step so opens outlast
/// the limit however fast the build decodes.
#[cfg(feature = "extensions")]
#[test]
fn a_long_provider_open_that_keeps_decoding_is_not_a_stall() {
    const LIMIT: Duration = Duration::from_secs(1);
    const FRAMES: u32 = 60;
    const STEP: Duration = Duration::from_millis(50);
    let scratch = scratch_directory("long-animation");
    let mut originals = HashMap::new();
    for name in ["one", "two"] {
        let path = scratch.join(format!("{name}.png"));
        write_noise_apng(&path, 256, FRAMES);
        originals.insert(name.to_owned(), path.into());
    }
    let clip = |id: &str, source: &str| {
        json!({"id": id, "source_id": source,
               "timeline_range": {"start": 0, "end": 120_000},
               "source_range": {"start": 0, "end": 120_000}})
    };
    let project: Project = serde_json::from_value(json!({
        "schema_version": 1, "id": "long-animations", "name": "Long animations",
        "settings": {"width": 256, "height": 256, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "one", "locator": "asset://one", "kind": "video", "provider": {"format": "animated_image"}},
            {"id": "two", "locator": "asset://two", "kind": "video", "provider": {"format": "animated_image"}}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [clip("a", "one")]},
            {"id": "v2", "name": "V2", "kind": "video", "clips": [clip("b", "two")]}
        ]}
    }))
    .expect("project");
    let providers = Arc::new(alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals,
            ..alpha2_host_pipeline::providers::ProviderFiles::default()
        },
        (256, 256),
        u64::MAX,
    ));
    let config = crate::decode::DecodeWorkerConfig {
        stall_timeout: LIMIT,
        decoder_shards: 1,
        stall: Some(crate::decode::InjectedStall::SlowProgress(STEP)),
        ..decode_worker_config(providers, 2)
    };
    let worker = crate::decode::DecodeWorker::spawn(
        &project,
        &HashMap::new(),
        &config,
        CancelToken::default(),
        PipelineFailure::default(),
    )
    .expect("decode worker");
    let need = |clip: &str, source: &str| FrameNeed {
        reader: None,
        clip_id: ClipId::new(clip).expect("clip ID"),
        source_id: SourceId::new(source).expect("source ID"),
        media_time: MediaTime::ZERO,
        following: false,
        reduction: 1,
    };
    let started = Instant::now();
    worker
        .send(DecodeJob {
            generation: 0,
            index: 0,
            time: MediaTime::ZERO,
            needs: vec![need("a", "one"), need("b", "two")],
            reverse_runs: HashMap::new(),
        })
        .expect("the pool takes the job");
    let decoded = loop {
        match worker.result_timeout(Duration::from_millis(10)) {
            Ok(Some(decoded)) => break decoded,
            Ok(None) => assert!(started.elapsed() < Duration::from_secs(120)),
            Err(error) => panic!("after {:?}: {error}", started.elapsed()),
        }
    };
    assert_eq!(decoded.frames.len(), 2);
    // Otherwise nothing ran past the limit, and this tested nothing.
    assert!(
        started.elapsed() > LIMIT * 2,
        "the opens took only {:?}",
        started.elapsed()
    );
}

/// How long a pool with `stall_timeout` takes to end when it is cancelled early in the open of an
/// animation, whose 60 frames each hold the open for 50 ms.
#[cfg(feature = "extensions")]
fn end_during_a_provider_open(stall_timeout: Duration) -> Duration {
    let scratch = scratch_directory("cancelled-open");
    let path = scratch.join("one.png");
    write_noise_apng(&path, 256, 60);
    let project: Project = serde_json::from_value(json!({
        "schema_version": 1, "id": "long-animation", "name": "Long animation",
        "settings": {"width": 256, "height": 256, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "one", "locator": "asset://one", "kind": "video", "provider": {"format": "animated_image"}}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [{"id": "a", "source_id": "one",
                "timeline_range": {"start": 0, "end": 120_000},
                "source_range": {"start": 0, "end": 120_000}}]}
        ]}
    }))
    .expect("project");
    let providers = Arc::new(alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals: HashMap::from([("one".to_owned(), path.into())]),
            ..alpha2_host_pipeline::providers::ProviderFiles::default()
        },
        (256, 256),
        u64::MAX,
    ));
    let config = crate::decode::DecodeWorkerConfig {
        stall_timeout,
        decoder_shards: 1,
        stall: Some(crate::decode::InjectedStall::SlowProgress(
            Duration::from_millis(50),
        )),
        ..decode_worker_config(providers, 1)
    };
    let cancel = CancelToken::default();
    let worker = crate::decode::DecodeWorker::spawn(
        &project,
        &HashMap::new(),
        &config,
        cancel.clone(),
        PipelineFailure::default(),
    )
    .expect("decode worker");
    worker
        .send(DecodeJob {
            generation: 0,
            index: 0,
            time: MediaTime::ZERO,
            needs: vec![FrameNeed {
                reader: None,
                clip_id: ClipId::new("a").expect("clip ID"),
                source_id: SourceId::new("one").expect("source ID"),
                media_time: MediaTime::ZERO,
                following: false,
                reduction: 1,
            }],
            reverse_runs: HashMap::new(),
        })
        .expect("the pool takes the job");
    std::thread::sleep(Duration::from_millis(200));
    cancel.cancel();
    let cancelled = Instant::now();
    drop(worker);
    cancelled.elapsed()
}

/// A pool that waited for the open, or left its thread behind at the stall limit, takes 2 s.
#[cfg(feature = "extensions")]
#[test]
fn a_cancelled_export_does_not_wait_for_the_rest_of_a_provider_open() {
    for stall_timeout in [Duration::from_secs(20), Duration::from_secs(2)] {
        let took = end_during_a_provider_open(stall_timeout);
        assert!(took < Duration::from_millis(1500), "{took:?}");
    }
}

/// A provider calls no `FFmpeg`, so a shard past the limit inside one is reported as inside the
/// provider, not as a decoder stuck reading a file.
#[cfg(feature = "extensions")]
#[test]
fn a_shard_stuck_inside_an_extension_provider_is_reported_there() {
    let scratch = scratch_directory("provider-stall");
    let path = scratch.join("animation.png");
    write_noise_apng(&path, 16, 2);
    let project: Project = serde_json::from_value(json!({
        "schema_version": 1, "id": "provider-stall", "name": "Provider stall",
        "settings": {"width": 16, "height": 16, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "animation", "locator": "asset://animation", "kind": "video", "provider": {"format": "animated_image"}}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [
                {"id": "a", "source_id": "animation",
                 "timeline_range": {"start": 0, "end": 120_000},
                 "source_range": {"start": 0, "end": 120_000}}
            ]},
            {"id": "v2", "name": "V2", "kind": "video", "clips": [
                {"id": "b", "source_id": "animation",
                 "timeline_range": {"start": 0, "end": 120_000},
                 "source_range": {"start": 0, "end": 120_000}}
            ]}
        ]}
    }))
    .expect("project");
    let providers = Arc::new(alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals: HashMap::from([("animation".to_owned(), path.into())]),
            ..alpha2_host_pipeline::providers::ProviderFiles::default()
        },
        (16, 16),
        u64::MAX,
    ));
    let config = crate::decode::DecodeWorkerConfig {
        depth: 1,
        byte_budget: crate::memory::ByteBudget::exact(64 << 20),
        stall_timeout: Duration::from_millis(200),
        stall: Some(crate::decode::InjectedStall::AfterOperations(1)),
        decoder_shards: 1,
        ..decode_worker_config(providers, 2)
    };
    let need = |clip: &str| FrameNeed {
        reader: None,
        clip_id: ClipId::new(clip).expect("clip ID"),
        source_id: SourceId::new("animation").expect("source ID"),
        media_time: MediaTime::ZERO,
        following: false,
        reduction: 1,
    };
    let worker = crate::decode::DecodeWorker::spawn(
        &project,
        &HashMap::new(),
        &config,
        CancelToken::default(),
        PipelineFailure::default(),
    )
    .expect("decode worker");
    worker
        .send(DecodeJob {
            generation: 0,
            index: 0,
            time: MediaTime::ZERO,
            needs: vec![need("a"), need("b")],
            reverse_runs: HashMap::new(),
        })
        .expect("the pool takes the job");
    let started = Instant::now();
    let error = loop {
        match worker.result_timeout(Duration::from_millis(10)) {
            Ok(Some(_)) => panic!("the stalled provider returned a frame"),
            Ok(None) => assert!(
                started.elapsed() < Duration::from_secs(60),
                "no stall reported"
            ),
            Err(error) => break error,
        }
    };
    assert_eq!(error.code(), "DECODE_STALLED", "{error}");
    assert!(
        error
            .message
            .contains("inside an extension provider, which is still drawing or opening"),
        "{error}"
    );
    assert!(!error.message.contains("FFmpeg"), "{error}");
    drop(worker);
}

#[test]
fn a_hardware_open_holds_hardware_only_while_it_runs_or_once_it_succeeded() {
    let beat = crate::heartbeat::WorkerHeartbeat::default();
    let failing = beat.begin_hardware_open();
    assert!(beat.holds_hardware());
    drop(failing);
    assert!(!beat.holds_hardware());
    beat.begin_hardware_open().opened();
    assert!(beat.holds_hardware());
}

#[test]
fn a_decoder_stuck_in_an_operation_fails_a_send_to_its_full_queue() {
    // A full queue would block the scheduler's send before it ever waits for a frame.
    let started = Instant::now();
    let worker = stalling_decode_worker(STALL_IN_FIRST_JOB, 1, Duration::from_millis(200));
    let mut index = 0;
    let error = loop {
        match worker.send(stalling_job(index)) {
            Ok(_) => index += 1,
            Err(error) => break error,
        }
        assert!(index < 16, "the queue never filled");
    };
    assert_eq!(error.code(), "DECODE_STALLED", "{error}");
    drop(worker);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_decoder_stuck_closing_its_sessions_fails_the_finish() {
    // The pool joins shards (which close their decoders) before it answers, so a stuck close
    // would hold an export that had every frame.
    let started = Instant::now();
    // A debug build opening the file cold under an antivirus scan can take seconds.
    let mut worker = stalling_decode_worker(
        crate::decode::InjectedStall::OnClose,
        2,
        Duration::from_secs(5),
    );
    worker
        .send(stalling_job(0))
        .expect("the pool takes the job");
    loop {
        match worker
            .result_timeout(Duration::from_millis(10))
            .expect("the job decodes")
        {
            Some(_) => break,
            None => assert!(
                started.elapsed() < Duration::from_secs(30),
                "the job never decoded"
            ),
        }
    }
    let error = worker
        .finish()
        .expect_err("a shard stuck closing its decoders fails the finish");
    assert_eq!(error.code(), "DECODE_STALLED", "{error}");
    let dropping = Instant::now();
    drop(worker);
    assert!(dropping.elapsed() < Duration::from_secs(1));
    assert!(started.elapsed() < Duration::from_secs(60));
}

#[test]
fn dropping_a_worker_with_a_stuck_shard_returns_when_no_stall_was_reported() {
    let worker = stalling_decode_worker(STALL_IN_FIRST_JOB, 2, Duration::from_millis(200));
    worker
        .send(stalling_job(0))
        .expect("the pool takes the job");
    let waiting = Instant::now();
    while !worker.heartbeats[0].is_stalled() {
        assert!(
            waiting.elapsed() < Duration::from_secs(30),
            "the shard never reached its stall"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let heartbeats = worker.heartbeats.clone();
    assert!(!heartbeats.iter().any(|beat| beat.abandoned()));
    let started = Instant::now();
    drop(worker);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "dropping took {:?}",
        started.elapsed()
    );
    // The process-wide flag is also set by every earlier stall test, so check this drop's beats.
    assert!(
        heartbeats.iter().any(|beat| beat.abandoned()),
        "the dropped worker's shards"
    );
    assert!(crate::heartbeat::worker_threads_abandoned());
}

fn encode_stall_request_json(output: &Path) -> String {
    json!({
        "protocolVersion": 2, "requestId": "encode-stall", "operation": "export",
        "project": conform_project(&json!({})),
        "assets": {"video": corpus("parity-rgb.mov")},
        "startTicks": 0, "endTicks": 120_000,
        "frameRate": {"num": 12, "den": 1},
        "videoCodec": "mpeg4-part2",
        "output": output
    })
    .to_string()
}

fn encode_stall_request(output: &Path) -> Request {
    parse_request(&encode_stall_request_json(output)).expect("export request")
}

fn export_with_a_stuck_encoder(
    host: &mut Host,
    request: Request,
    stall: crate::heartbeat::InjectedStall,
) -> HostError {
    let started = Instant::now();
    crate::encode::INJECT_ENCODE_STALL.set(Some((stall, Duration::from_millis(300))));
    let error = within(
        Duration::from_secs(120),
        "an export with a stuck encoder",
        || {
            host.handle(request, &mut |_| Ok(()))
                .expect_err("an export whose encoder is stuck fails")
        },
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the stall was reported after {:?}",
        started.elapsed()
    );
    assert!(crate::heartbeat::worker_threads_abandoned());
    error
}

/// Answering a post-publish GPU wait failure as the export's failure would make a retry to the
/// same path refuse the file already there.
#[test]
fn a_cleanup_failure_after_the_output_is_written_does_not_fail_the_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cleanup-failure");
    let export = |host: &mut Host, request: Request, output: &Path| {
        crate::host::INJECT_CLEANUP_FAILURE.set(true);
        let result = host.handle(request, &mut |_| Ok(()));
        let injected = crate::host::INJECT_CLEANUP_FAILURE.replace(false);
        let result = result.expect("an export whose output is written succeeds");
        assert!(!injected, "the cleanup ran");
        assert!(output.is_file(), "{result}");
        assert_eq!(
            result["performance"]["retiredLeasesAtExit"],
            json!(0),
            "{result}"
        );
        result
    };
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let output = directory.join("readback.mp4");
    let result = export(&mut host, encode_stall_request(&output), &output);
    assert_eq!(result["videoPipeline"], json!("readback"), "{result}");

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwencode"
    ))]
    if let Some((mut host, _)) = gpu_output_host(VideoDecodePolicy::Software) {
        let output = directory.join("gpu.mp4");
        let mut request = json!({
            "protocolVersion": 2, "requestId": "cleanup-gpu", "operation": "export",
            "project": conform_project(&json!({})),
            "assets": {"video": corpus("parity-rgb.mov")},
            "startTicks": 0, "endTicks": 120_000,
            "frameRate": {"num": 12, "den": 1},
            "videoCodec": "h264",
            "inputPolicy": "gpu-required",
            "output": output
        });
        request["project"]["settings"]["width"] = json!(640);
        request["project"]["settings"]["height"] = json!(360);
        let result = export(
            &mut host,
            parse_request(&request.to_string()).expect("request"),
            &output,
        );
        assert_eq!(result["videoPipeline"], json!("gpu-resident"), "{result}");
    }
    std::fs::remove_dir_all(&directory).ok();
}

/// Child of [`the_synchronous_comparison_switch_is_not_ignored_on_the_gpu`], run with
/// `ALPHA2_EXPORT_PIPELINE` off.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
#[test]
#[ignore = "run by the_synchronous_comparison_switch_is_not_ignored_on_the_gpu with ALPHA2_EXPORT_PIPELINE=off"]
fn a_gpu_required_export_with_the_pipeline_off() {
    let _gpu = gpu_test_lock();
    assert!(!crate::config::configured_pipeline_enabled());
    let Some((mut host, _)) = gpu_output_host(VideoDecodePolicy::Software) else {
        return;
    };
    let directory = scratch_directory("pipeline-off-gpu");
    let mut request = json!({
        "protocolVersion": 2, "requestId": "pipeline-off", "operation": "export",
        "project": conform_project(&json!({})),
        "assets": {"video": corpus("parity-rgb.mov")},
        "startTicks": 0, "endTicks": 120_000,
        "frameRate": {"num": 12, "den": 1},
        "videoCodec": "h264",
        "inputPolicy": "gpu-required",
        "output": directory.join("out.mp4")
    });
    request["project"]["settings"]["width"] = json!(640);
    request["project"]["settings"]["height"] = json!(360);
    let error = host
        .handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect_err("the GPU-resident path is not the synchronous comparison path");
    assert_eq!(error.code, "GPU_OUTPUT_UNAVAILABLE", "{}", error.message);
    assert!(
        error.message.contains("ALPHA2_EXPORT_PIPELINE is off"),
        "{}",
        error.message
    );
    std::fs::remove_dir_all(&directory).ok();
    println!("checked: the GPU-resident path refused");
}

/// `ALPHA2_EXPORT_PIPELINE=off` selects the synchronous readback path, so the GPU-resident path
/// must decline the export and say why.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
#[test]
fn the_synchronous_comparison_switch_is_not_ignored_on_the_gpu() {
    let _gpu = gpu_test_lock();
    let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .env("ALPHA2_EXPORT_PIPELINE", "off")
        .args([
            "--exact",
            "tests::stalls::a_gpu_required_export_with_the_pipeline_off",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{}\n{stdout}\n{stderr}",
        child.status
    );
    if !stdout.contains("checked: the GPU-resident path refused") {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::GpuResident,
            "{}",
            stderr.lines().last().unwrap_or_default()
        );
    }
}

#[test]
fn an_encoder_stuck_in_a_call_fails_the_export_instead_of_hanging() {
    // A blocked encode worker fills its channel, so a blocking send would wait forever.
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("encode-stall-send");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let error = export_with_a_stuck_encoder(
        &mut host,
        encode_stall_request(&directory.join("out.mp4")),
        crate::heartbeat::InjectedStall::AfterOperations(0),
    );
    assert_eq!(error.code, "ENCODE_STALLED", "{}", error.message);
    assert!(
        error.message.contains("in a software encoder"),
        "{}",
        error.message
    );
    let failure = error.failure.expect("an export failure report");
    assert_eq!(failure["hostCode"], "ENCODE_STALLED");
    assert_eq!(failure["code"], "GPU_TIMEOUT");
    assert_eq!(failure["resource"], "unknown");
    assert_eq!(failure["phase"], "encode");
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn an_encoder_stuck_finishing_its_output_fails_the_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("encode-stall-finish");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let error = export_with_a_stuck_encoder(
        &mut host,
        encode_stall_request(&directory.join("out.mp4")),
        crate::heartbeat::InjectedStall::OnClose,
    );
    assert_eq!(error.code, "ENCODE_STALLED", "{}", error.message);
    let failure = error.failure.expect("an export failure report");
    assert_eq!(failure["code"], "GPU_TIMEOUT");
    assert_eq!(failure["phase"], "mux");
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
fn a_gpu_resident_encoder_stuck_on_the_gpu_fails_the_export_on_the_gpu() {
    // `h264_vulkan` waits on its fences with UINT64_MAX; the stall is injected in the worker, so it
    // is the same on any backend.
    let _gpu = gpu_test_lock();
    let Some((mut host, _)) = gpu_output_host(VideoDecodePolicy::Software) else {
        return;
    };
    let directory = scratch_directory("encode-stall-gpu");
    let mut request = json!({
        "protocolVersion": 2, "requestId": "encode-stall-gpu", "operation": "export",
        "project": conform_project(&json!({})),
        "assets": {"video": corpus("parity-rgb.mov")},
        "startTicks": 0, "endTicks": 120_000,
        "frameRate": {"num": 12, "den": 1},
        "videoCodec": "h264",
        "inputPolicy": "gpu-required",
        "output": directory.join("out.mp4")
    });
    request["project"]["settings"]["width"] = json!(640);
    request["project"]["settings"]["height"] = json!(360);
    let error = export_with_a_stuck_encoder(
        &mut host,
        parse_request(&request.to_string()).expect("request"),
        crate::heartbeat::InjectedStall::AfterOperations(0),
    );
    assert_eq!(error.code, "ENCODE_STALLED", "{}", error.message);
    assert!(
        error
            .message
            .contains(crate::protocol::HARDWARE_ENCODE_STALL_MARKER),
        "{}",
        error.message
    );
    let failure = error.failure.expect("an export failure report");
    assert_eq!(failure["code"], "GPU_TIMEOUT");
    assert_eq!(failure["resource"], "gpu");
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn dropping_an_encode_worker_stuck_in_a_call_returns_when_no_stall_was_reported() {
    let directory = scratch_directory("encode-stall-drop");
    let sink = alpha2_native::NativeVideoEncodeSink::create(
        directory.join("out.mp4"),
        alpha2_native::VideoEncodeConfig {
            width: 16,
            height: 16,
            frame_rate: alpha2_time::FrameRate::new(12, 1).expect("rate"),
            color: alpha2_media::ColorMetadata::default(),
            rate_control: alpha2_media::VideoRateControl::bitrate(
                200_000,
                alpha2_media::BitrateMode::Variable,
            )
            .expect("rate control"),
            codec: NativeVideoCodec::Mpeg4Part2,
            display: alpha2_native::VideoDisplay::default(),
            container: alpha2_media::Container::Mp4,
            pixels: alpha2_media::PixelLayout::YUV420P,
        },
    )
    .expect("sink");
    crate::encode::INJECT_ENCODE_STALL.set(Some((
        crate::heartbeat::InjectedStall::AfterOperations(0),
        Duration::from_millis(300),
    )));
    let worker = EncodeWorker::spawn(
        crate::encode::NativeExportSink::Video(sink),
        CancelToken::default(),
        PipelineFailure::default(),
        1,
        Instant::now(),
        Duration::from_secs(60),
    )
    .expect("encode worker");
    worker
        .send(EncodeCommand::Finish)
        .expect("the worker takes the command");
    let waiting = Instant::now();
    while !worker.heartbeat.is_stalled() {
        assert!(
            waiting.elapsed() < Duration::from_secs(30),
            "the worker never reached its stall"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let heartbeat = Arc::clone(&worker.heartbeat);
    assert!(!heartbeat.abandoned());
    let started = Instant::now();
    within(
        Duration::from_secs(60),
        "dropping a stuck encode worker",
        || {
            drop(worker);
        },
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "dropping took {:?}",
        started.elapsed()
    );
    assert!(heartbeat.abandoned(), "the dropped encode worker");
    assert!(crate::heartbeat::worker_threads_abandoned());
    std::fs::remove_dir_all(&directory).ok();
}

fn stalled_copy_request(output: &Path, strategy: &str) -> Request {
    let second = alpha2_time::TICKS_PER_SECOND;
    parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "copy-stall", "operation": "export",
            "project": {
                "schema_version": 1, "id": "copy", "name": "Copy",
                "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "video",
                    "timeline_range": {"start": 0, "end": 2 * second},
                    "source_range": {"start": 0, "end": 2 * second}
                }]}]}
            },
            "assets": {"video": corpus("h264-bt709-copy.mp4")},
            "startTicks": 0, "endTicks": 2 * second,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "h264",
            "strategy": strategy,
            "output": output
        })
        .to_string(),
    )
    .expect("request")
}

#[test]
fn a_copy_whose_output_stops_answering_fails_as_an_encode_stall() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("copy-stall");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    crate::packet_copy::INJECT_COPY_STALL.with(|stall| {
        stall.set(Some((
            crate::packet_copy::CopyStage::Copy,
            crate::heartbeat::InjectedStall::AfterOperations(4),
            Duration::from_millis(300),
        )));
    });
    let mut reported = Vec::new();
    let error = within(Duration::from_secs(60), "the stalled copy", || {
        host.handle(
            stalled_copy_request(&directory.join("out.mp4"), "require-copy"),
            &mut |event| {
                reported.push(event.completed);
                Ok(())
            },
        )
        .expect_err("a stalled copy")
    });
    assert_eq!(error.code, "ENCODE_STALLED", "{}", error.message);
    assert!(
        error
            .message
            .contains("the packet copy has been inside one muxer call"),
        "{}",
        error.message
    );
    let failure = error.failure.expect("an export failure report");
    assert_eq!(failure["hostCode"], "ENCODE_STALLED");
    assert_eq!(failure["phase"], "encode", "{failure}");
    assert_eq!(
        failure["diagnostics"]["videoPipeline"],
        json!("packet-copy"),
        "{failure}"
    );
    assert!(reported.is_empty(), "{reported:?}");
    assert!(crate::heartbeat::worker_threads_abandoned());
    assert!(!directory.join("out.mp4").exists());
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_copy_plan_whose_source_stops_answering_fails_as_a_decode_stall() {
    // A render would read the same source, so a stalled plan fails even a preferred copy.
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("copy-plan-stall");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for strategy in ["require-copy", "prefer-copy"] {
        crate::packet_copy::INJECT_COPY_STALL.with(|stall| {
            stall.set(Some((
                crate::packet_copy::CopyStage::Plan,
                crate::heartbeat::InjectedStall::AfterOperations(0),
                Duration::from_millis(300),
            )));
        });
        let error = within(Duration::from_secs(60), "the stalled plan", || {
            host.handle(
                stalled_copy_request(&directory.join(format!("{strategy}.mp4")), strategy),
                &mut |_| Ok(()),
            )
            .expect_err("a stalled plan")
        });
        assert_eq!(
            error.code, "DECODE_STALLED",
            "{strategy}: {}",
            error.message
        );
        assert!(
            error
                .message
                .contains("the packet copy's plan has been inside one read"),
            "{}",
            error.message
        );
        let failure = error.failure.expect("an export failure report");
        assert_eq!(failure["phase"], "decode", "{failure}");
    }
    std::fs::remove_dir_all(&directory).ok();
}

/// A disconnect read as an encoder failure would send a retry policy to the software encoder.
#[test]
fn an_encode_worker_that_panics_fails_the_export_as_internal_with_its_message() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("encode-panic");
    let output = directory.join("out.mp4");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    crate::encode::INJECT_ENCODE_STALL.set(Some((
        crate::heartbeat::InjectedStall::PanicAfterOperations(3),
        Duration::from_secs(30),
    )));
    let error = within(
        Duration::from_secs(120),
        "an export whose encoder panics",
        || {
            host.handle(encode_stall_request(&output), &mut |_| Ok(()))
                .expect_err("an export whose encoder panics fails")
        },
    );
    assert_eq!(error.code, "INTERNAL", "{}", error.message);
    assert!(
        error
            .message
            .contains("the encode worker panicked: injected decoder panic"),
        "{}",
        error.message
    );
    assert_eq!(
        error.failure.expect("a failure report")["hostCode"],
        "INTERNAL"
    );
    assert!(!output.exists());
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_watched_body_that_panics_is_reported_with_its_message() {
    let cancel = CancelToken::default();
    let watched = crate::heartbeat::Watched {
        what: "packet copy",
        heartbeat: Arc::new(crate::heartbeat::WorkerHeartbeat::default()),
        limit: Duration::from_secs(30),
        cancel: &cancel,
    };
    let error = crate::heartbeat::run_watched(
        &watched,
        |_| -> () { panic!("injected copy panic") },
        &mut |_| Ok(()),
        &|_| crate::error::HostPipelineError::new("stalled"),
    )
    .expect_err("the body panicked");
    assert!(
        error
            .message
            .contains("the packet copy panicked: injected copy panic"),
        "{error}"
    );
    assert_eq!(HostError::from(error).code, "INTERNAL");
}

/// Each sync takes time in proportion to what it flushes, as on a slow destination: the whole
/// output's sync would outlast the stall limit, the syncs made while writing do not.
#[test]
fn an_output_synced_while_written_publishes_although_one_whole_sync_would_stall() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("periodic-sync");
    let output = directory.join("out.mov");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let mut project = image_and_tone_project(2 * alpha2_time::TICKS_PER_SECOND, 48_000);
    project["settings"]["width"] = json!(1280);
    project["settings"]["height"] = json!(720);
    project["sources"] = json!([{"id": "image", "locator": "fixture://image", "kind": "image"}]);
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .truncate(1);
    let request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "periodic-sync",
        "project": project,
        "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/cross_topology_parity.png")},
        "startTicks": 0, "endTicks": 2 * alpha2_time::TICKS_PER_SECOND,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "prores",
        "inputPolicy": "cpu-readback",
        "output": output,
    });
    // 1 MiB between syncs, 100 ms per MiB flushed, under a 400 ms encoder stall limit.
    *alpha2_host_media::partial::hooks::SLOW_SYNC
        .lock()
        .expect("hook") = Some((output.clone(), 1 << 20, 100_000_000 / 1024));
    crate::encode::INJECT_ENCODE_STALL.set(Some((
        crate::heartbeat::InjectedStall::SlowProgress(Duration::ZERO),
        Duration::from_millis(400),
    )));
    let result = within(
        Duration::from_secs(120),
        "an export with slow syncs",
        || {
            host.handle(
                parse_request(&request.to_string()).expect("request"),
                &mut |_| Ok(()),
            )
        },
    );
    *alpha2_host_media::partial::hooks::SLOW_SYNC
        .lock()
        .expect("hook") = None;
    let result = result.unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    let bytes = std::fs::metadata(&output).expect("published").len();
    assert!(
        bytes > 8 << 20,
        "{bytes} bytes: too small for one whole sync to outlast the limit"
    );
    assert_eq!(result["frames"], 60);
    std::fs::remove_dir_all(&directory).ok();
}

/// Once the encoder is told to finish it publishes the file, so a progress message that fails
/// then (a client that stopped reading) must not answer a failure beside a published output.
#[test]
fn a_progress_message_that_fails_while_the_encoder_finishes_does_not_fail_the_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("progress-after-finish");
    let export = |host: &mut Host, request: Value, output: &Path| {
        let mut finalizing = 0;
        crate::encode::INJECT_SLOW_ENCODE.with(|slow| slow.set(Some(Duration::from_millis(15))));
        let result = host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |progress| {
                if progress.phase == crate::protocol::ProgressPhase::Finalizing {
                    finalizing += 1;
                    // The first is sent before the encoder is told to finish.
                    if finalizing > 1 {
                        return Err(HostError::io(std::io::Error::from(
                            std::io::ErrorKind::BrokenPipe,
                        )));
                    }
                }
                Ok(())
            },
        );
        let result = result.unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
        assert!(output.is_file(), "{result}");
        assert!(
            finalizing > 1,
            "no progress came while the encoder finished"
        );
        result
    };
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let output = directory.join("readback.mp4");
    let mut request =
        serde_json::from_str::<Value>(&encode_stall_request_json(&output)).expect("request");
    request["inputPolicy"] = json!("cpu-readback");
    let result = export(&mut host, request, &output);
    assert_eq!(result["videoPipeline"], json!("readback"), "{result}");

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwencode"
    ))]
    if let Some((mut host, _)) = gpu_output_host(VideoDecodePolicy::Software) {
        let output = directory.join("gpu.mp4");
        let mut request =
            serde_json::from_str::<Value>(&encode_stall_request_json(&output)).expect("request");
        request["videoCodec"] = json!("h264");
        request["inputPolicy"] = json!("gpu-required");
        // Above the smallest picture hardware H.264 encoders take.
        request["project"]["settings"]["width"] = json!(320);
        request["project"]["settings"]["height"] = json!(192);
        let result = export(&mut host, request, &output);
        assert_eq!(result["videoPipeline"], json!("gpu-resident"), "{result}");
    }
    std::fs::remove_dir_all(&directory).ok();
}
