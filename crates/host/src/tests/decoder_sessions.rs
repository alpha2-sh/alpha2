use super::*;
use crate::config::DecoderSessionLimit;
use crate::error::HostPipelineError;

fn grid_export(output: &Path, budget: Option<u64>) -> Request {
    let project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-decoder-session-grid.json"
    ))
    .expect("grid project");
    let assets = (0..9)
        .map(|index| (format!("v{index}"), corpus("h264-bt709-copy.mp4")))
        .collect::<HashMap<_, _>>();
    let mut request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "grid",
        "project": project,
        "assets": assets,
        "startTicks": 0, "endTicks": alpha2_time::TICKS_PER_SECOND,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "videoQuality": "very-high",
        "output": output
    });
    if let Some(bytes) = budget {
        request["memory"] = json!({ "decoderSessionBytes": bytes });
    }
    parse_request(&request.to_string()).expect("request")
}

#[test]
fn an_export_opens_a_session_for_each_video_it_reads_at_once_and_short_of_them_writes_the_same_file()
 {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("decoder-sessions");
    let roomy = directory.join("roomy.mp4");
    let result = host
        .handle(grid_export(&roomy, None), &mut |_| Ok(()))
        .expect("export");
    let performance = &result["performance"];
    assert_eq!(performance["decoderSessionPeak"], 9, "{performance}");
    assert_eq!(performance["decoderSessions"], 9, "{performance}");
    assert_eq!(performance["decoderSessionLimit"], "workload");
    assert_eq!(performance["decoderSessionReopens"], 0);
    assert_eq!(result["decodeDiagnostics"], json!([]), "{result}");
    assert_unrequested(&result["memoryPolicy"]["decoderSessionBytes"]);

    // A budget no session fits gives one session that every cursor takes in turn.
    let short = directory.join("short.mp4");
    let result = host
        .handle(grid_export(&short, Some(1)), &mut |_| Ok(()))
        .expect("export");
    let performance = &result["performance"];
    assert_eq!(performance["decoderSessions"], 1, "{performance}");
    assert_eq!(performance["decoderSessionLimit"], "memory");
    assert_eq!(performance["decodeConcurrency"], 1);
    let reopens = performance["decoderSessionReopens"]
        .as_u64()
        .expect("reopens");
    assert!(reopens > 0, "{performance}");
    let diagnostics = result["decodeDiagnostics"].as_array().expect("diagnostics");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["type"], "decoderSessionsShort");
    assert_eq!(diagnostics[0]["reopens"], reopens);
    assert_eq!(
        diagnostics[0]["message"],
        format!(
            "9 videos are read at once but 1 decoder sessions fit (memory); {reopens} decoders were reopened"
        )
    );
    assert_eq!(
        std::fs::read(&roomy).expect("roomy"),
        std::fs::read(&short).expect("short"),
        "the frames do not depend on the sessions"
    );
}

#[test]
fn a_session_too_large_for_the_budget_runs_with_fewer_threads() {
    use crate::config::decoder_session_bytes;

    let frame = 1920 * 1080 * 3 / 2;
    let mut threads = alpha2_native::CodecThreadAllocation {
        total_threads: 22,
        decode_concurrency: 2,
        decoder_threads: 8,
        hardware_decoder_threads: 2,
        encoder_threads: 6,
        allocated_threads: 22,
    };
    let budget = crate::memory::ByteBudget::exact(decoder_session_bytes(frame, 3));
    crate::export_decode::fit_session_threads(&mut threads, false, frame, budget, 1);
    assert_eq!(threads.decoder_threads, 3);
    assert_eq!(threads.encoder_threads, 6);
    assert_eq!(threads.allocated_threads, 22 - 2 * 5);
    // A scale below one thread's session is undone up to the unscaled budget.
    crate::export_decode::fit_session_threads(
        &mut threads,
        true,
        frame,
        crate::memory::ByteBudget::exact(1),
        1,
    );
    assert_eq!(
        (threads.decoder_threads, threads.hardware_decoder_threads),
        (1, 1)
    );

    threads.decoder_threads = 8;
    let budget = crate::memory::ByteBudget::exact(7 * decoder_session_bytes(frame, 5));
    crate::export_decode::fit_session_threads(&mut threads, false, frame, budget, 7);
    assert_eq!(
        threads.decoder_threads, 5,
        "a session for each of seven videos"
    );

    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("decoder-session-threads");
    let probed = alpha2_native::probe(corpus("h264-bt709-copy.mp4")).expect("probe");
    let bytes = crate::assets::VideoFrameSize::of(probed.selected_video_stream().expect("video"))
        .expect("size")
        .bytes;
    let result = host
        .handle(
            grid_export(
                &directory.join("fitted.mp4"),
                Some(decoder_session_bytes(bytes, 2)),
            ),
            &mut |_| Ok(()),
        )
        .expect("export");
    let performance = &result["performance"];
    assert!(
        performance["decoderThreads"]
            .as_i64()
            .is_some_and(|threads| (1..=2).contains(&threads)),
        "{performance}"
    );
    assert_eq!(performance["decoderSessions"], 1, "{performance}");
}

#[test]
fn an_export_larger_than_available_memory_is_refused_before_output() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("machine-memory");
    let output = directory.join("refused.mp4");
    let tight = alpha2_os::MemoryCapacity {
        physical_bytes: Some(64 << 30),
        available_bytes: Some(64 << 10),
        limit_bytes: Some(64 << 30),
        limit_source: "physical",
        used_in_limit_bytes: None,
        charged_in_limit_bytes: None,
    };
    crate::memory::injected::CAPACITY.with(|capacity| capacity.set(Some(tight)));
    let refused = host.handle(grid_export(&output, None), &mut |_| Ok(()));
    crate::memory::injected::CAPACITY.with(|capacity| capacity.set(None));
    let error = refused.expect_err("refused");
    assert_eq!(error.code, "RESOURCE_LIMIT", "{error:?}");
    assert!(
        error
            .message
            .contains("this machine can give the host 65536 bytes now"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("decoder sessions"),
        "{}",
        error.message
    );
    let failure = error.failure.as_ref().expect("a failure");
    assert_eq!(failure["code"], "RESOURCE_LIMIT", "{failure}");
    assert_eq!(failure["stage"], "machine-memory", "{failure}");
    assert!(!output.exists());
    assert!(!directory.join("refused.a2partial.mp4").exists());
    host.handle(grid_export(&directory.join("roomy.mp4"), None), &mut |_| {
        Ok(())
    })
    .expect("an export with room");
}

#[test]
fn an_export_does_not_read_what_a_cover_hides() {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::decoder_sessions::covered_exports_with_one_encoder_thread",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("ALPHA2_FFMPEG_THREADS", "1")
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "run by an_export_does_not_read_what_a_cover_hides: `mpeg4` writes a slice per thread"]
fn covered_exports_with_one_encoder_thread() {
    let _gpu = gpu_test_lock();
    for renderer in [
        crate::config::RendererPolicy::Gpu,
        crate::config::RendererPolicy::Cpu,
    ] {
        covered_exports(renderer);
    }
}

fn covered_exports(renderer: crate::config::RendererPolicy) {
    let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
    let directory = scratch_directory("covered-tracks");
    let mut export = |name: &str, clips: &[&str], (width, height): (u32, u32)| {
        let end = alpha2_time::TICKS_PER_SECOND;
        let track = |id: &&str| {
            json!({ "id": id, "name": id, "kind": "video", "clips": [{
                "id": id, "source_id": id,
                "timeline_range": { "start": 0, "end": end },
                "source_range": { "start": 0, "end": end } }] })
        };
        let source = |id: &&str| json!({ "id": id, "kind": "video", "locator": id });
        let output = directory.join(name);
        let request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": name,
            "project": {
                "schema_version": 1, "id": "p", "name": "P",
                "settings": { "width": width, "height": height, "frame_rate": { "num": 30, "den": 1 },
                              "sample_rate": 48_000 },
                "sources": clips.iter().map(source).collect::<Vec<_>>(),
                "timeline": { "tracks": clips.iter().map(track).collect::<Vec<_>>() }
            },
            "assets": clips.iter()
                .map(|id| ((*id).to_owned(), corpus("h264-bt709-copy.mp4")))
                .collect::<HashMap<_, _>>(),
            "startTicks": 0, "endTicks": end,
            "frameRate": { "num": 30, "den": 1 },
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "output": output
        });
        let request = parse_request(&request.to_string()).expect("request");
        let result = host.handle(request, &mut |_| Ok(())).expect("export");
        (
            std::fs::read(&output).expect("the file"),
            result["performance"]["softwareDecodedFrames"]
                .as_u64()
                .expect("a count"),
        )
    };
    let (alone, once) = export("alone.mp4", &["cover"], (128, 96));
    let (stacked, decoded) = export("stacked.mp4", &["low", "middle", "cover"], (128, 96));
    assert_eq!(decoded, once, "{renderer:?}");
    assert!(
        alone == stacked,
        "{renderer:?}: the covered tracks changed the file"
    );
    let (_, bordered) = export("bordered.mp4", &["low", "middle", "cover"], (128, 80));
    assert_eq!(
        bordered,
        3 * once,
        "{renderer:?}: control: the top picture leaves borders"
    );
}

fn wall_plan(
    host: &mut Host,
    available: u64,
) -> Result<crate::export_decode::ExportCodecSplit, HostPipelineError> {
    let mut project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-decoder-session-grid.json"
    ))
    .expect("grid project");
    for list in ["/sources", "/timeline/tracks"] {
        project
            .pointer_mut(list)
            .and_then(Value::as_array_mut)
            .expect("a list")
            .truncate(7);
    }
    let picture = crate::assets::VideoFrameSize {
        pixels: 3840 * 2160,
        bytes: 3840 * 2160 * 3,
        surfaces: true,
    };
    host.conformed_video_frames =
        Some((0..7).map(|index| (format!("v{index}"), picture)).collect());
    let project = Project::from_json(&project.to_string()).expect("a project");
    let snapshot = alpha2_engine::EngineProject::new(project).expect("a snapshot");
    let range = TimeRange::new(
        MediaTime::ZERO,
        MediaTime::from_ticks(alpha2_time::TICKS_PER_SECOND),
    )
    .expect("a range");
    let mut sources =
        host.decode_sources(&snapshot, &HashMap::new(), range, true, std::iter::empty())?;
    crate::memory::injected::CAPACITY.with(|capacity| {
        capacity.set(Some(alpha2_os::MemoryCapacity {
            physical_bytes: Some(64 << 30),
            available_bytes: Some(available),
            limit_bytes: Some(64 << 30),
            limit_source: "physical",
            used_in_limit_bytes: None,
            charged_in_limit_bytes: None,
        }));
    });
    let size = alpha2_render::RenderSize::new(1920, 1080).expect("a size");
    let admitted = host.admit_render(&mut sources, (size, alpha2_media::PixelLayout::YUV420P));
    crate::memory::injected::CAPACITY.with(|capacity| capacity.set(None));
    admitted?;
    Ok(host.export_codec_split(&sources, (true, None)))
}

#[test]
fn an_export_that_fits_with_smaller_decoders_is_admitted() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let roomy = wall_plan(&mut host, 60 << 30).expect("admitted");
    assert_eq!(roomy.decoder_sessions.limit, DecoderSessionLimit::Workload);
    let bytes = |split: &crate::export_decode::ExportCodecSplit, sessions: u64| {
        crate::config::decoder_session_bytes(3840 * 2160 * 3, split.codec_threads.decoder_threads)
            * sessions
    };
    let machine = 3 << 30;
    let fitted = wall_plan(&mut host, machine).expect("admitted at 3 GiB");
    assert!(fitted.decoder_sessions.sessions >= 7, "one for each video");
    assert!(fitted.codec_threads.decoder_threads <= roomy.codec_threads.decoder_threads);
    assert!(bytes(&fitted, 7) < machine);
    let small = 1 << 30;
    let rotating = wall_plan(&mut host, small).expect("admitted at 1 GiB");
    assert_eq!(rotating.codec_threads.decoder_threads, 1);
    assert_eq!(rotating.decoder_sessions.limit, DecoderSessionLimit::Memory);
    assert!((1..7).contains(&rotating.decoder_sessions.sessions));
    let refusal = wall_plan(&mut host, 300 << 20).expect_err("no room for one session");
    assert_eq!(refusal.code, Some("RESOURCE_LIMIT"));
}
