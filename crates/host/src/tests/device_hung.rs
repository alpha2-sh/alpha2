//! No test may stop a GPU, so the loss is injected at a frame's readback
//! (`ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME`) and the watchdog is shortened (`ALPHA2_GPU_WATCHDOG_MS`).
//! Both are read from the environment, so each export runs in a child process.

use super::*;

/// Child half of the tests below. `DEVICE_HUNG_EXPORT_SIZE` (`<width>x<height>`) sets its size,
/// 1920x1080 when unset.
#[test]
#[ignore = "run by the device-hung tests with ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME set"]
fn export_that_loses_its_device() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("device-hung");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let mut project = still_project([0.2, 0.3, 0.4], "bypass");
    let (width, height) = std::env::var("DEVICE_HUNG_EXPORT_SIZE")
        .ok()
        .and_then(|size| {
            let (width, height) = size.split_once('x')?;
            Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
        })
        .unwrap_or((1920, 1080));
    project["settings"]["width"] = json!(width);
    project["settings"]["height"] = json!(height);
    let param = |name: &str, value: f64| json!({name: {"mode": "constant", "value": {"type": "float", "value": value}}});
    project["compositions"] = json!([{"id": "heavy", "output": "grain", "nodes": [
        {"id": "clip", "op": {"type": "clip"}},
        {"id": "blur", "op": {"type": "effect", "input": "clip", "effect": {
            "id": "alpha2.effect.gaussian-blur", "version": 1,
            "params": param("radius", 0.08)}}},
        {"id": "grain", "op": {"type": "effect", "input": "blur", "effect": {
            "id": "alpha2.effect.film-grain", "version": 1,
            "params": param("amount", 0.2)}}}]}]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "heavy"});
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "hung",
            "project": project,
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "startTicks": 0,
            "endTicks": alpha2_time::TICKS_PER_SECOND / 6,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            // The loss is injected at readback, so the codec must use the readback path.
            "videoCodec": "mpeg4-part2",
            "output": directory.join("hung.mp4"),
        })
        .to_string(),
    )
    .expect("request");
    let answer = match host.handle(request, &mut |_| Ok(())) {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    println!("{answer}");
}

fn child_answer(test: &str, environment: &[(&str, &str)]) -> Value {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            test,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_remove("ALPHA2_EXPORT_FAIL_ONCE_MARKER")
        .env_remove("ALPHA2_GPU_WATCHDOG_MS")
        .envs(environment.iter().copied())
        .stdin(std::process::Stdio::null())
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("1 passed"), "{stdout}");
    stdout
        .lines()
        .find_map(|line| line.find("{\"").map(|at| &line[at..]))
        .map_or_else(
            || panic!("no answer in {stdout}"),
            |line| serde_json::from_str(line).expect("JSON"),
        )
}

fn lost_export(watchdog_ms: Option<&str>, size: &str) -> Value {
    let mut environment = vec![
        ("ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME", "1"),
        ("DEVICE_HUNG_EXPORT_SIZE", size),
    ];
    environment.extend(watchdog_ms.map(|ms| ("ALPHA2_GPU_WATCHDOG_MS", ms)));
    child_answer(
        "tests::device_hung::export_that_loses_its_device",
        &environment,
    )
}

#[test]
fn an_injected_loss_after_a_heavy_frame_is_hung_only_on_its_submissions_evidence() {
    let watchdog_ms = 2;
    let threshold_ms = f64::from(watchdog_ms / 2);
    let answer = lost_export(Some(&watchdog_ms.to_string()), "1920x1080");
    let error = &answer["error"];
    assert_eq!(answer["ok"], false, "{answer}");
    let submission = &error["failure"]["diagnostics"]["gpuSubmission"];
    assert_eq!(submission["watchdogMs"], watchdog_ms, "{answer}");
    let gpu_ms = submission["gpuMs"].as_f64().expect("a GPU time");
    let alone = submission["submissions"] == 1;
    let predicted_ms = submission["predictedMs"].as_f64().unwrap_or(0.0);
    let evidence = gpu_ms >= threshold_ms && (alone || gpu_ms > alpha2_gpu::MARGIN * predicted_ms);
    let hung = error["code"] == "GPU_DEVICE_HUNG";
    assert!(evidence || !hung, "{answer}");
    assert!(
        hung || !evidence || submission["measured"] == false,
        "a measured time is proof: {answer}"
    );
    if hung {
        assert_eq!(error["failure"]["code"], "DEVICE_HUNG", "{answer}");
        assert_eq!(error["failure"]["resource"], "gpu", "{answer}");
        let message = error["message"].as_str().expect("a message");
        assert!(
            message.contains(&format!("{watchdog_ms} ms watchdog")),
            "{answer}"
        );
        let named_ms = message
            .split(" ms")
            .next()
            .and_then(|before| before.rsplit(' ').next())
            .and_then(|ms| ms.parse::<f64>().ok())
            .expect("the message names a GPU time");
        assert!((named_ms - gpu_ms).abs() <= 0.6, "{answer}");
        assert!(
            message.contains(&if alone {
                "in one submission".to_owned()
            } else {
                format!("{} submissions ", submission["submissions"])
            }),
            "{answer}"
        );
    } else {
        assert_eq!(error["code"], "GPU_DEVICE_LOST", "{answer}");
        assert_eq!(error["failure"]["code"], "DEVICE_LOST", "{answer}");
    }
}

const WATCHDOG_NO_FRAME_REACHES_MS: u32 = 1_000_000;

#[test]
fn an_injected_loss_after_light_frames_stays_device_lost() {
    let answer = lost_export(Some(&WATCHDOG_NO_FRAME_REACHES_MS.to_string()), "128x72");
    let error = &answer["error"];
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(error["code"], "GPU_DEVICE_LOST", "{answer}");
    assert_eq!(error["failure"]["code"], "DEVICE_LOST", "{answer}");
    let submission = &error["failure"]["diagnostics"]["gpuSubmission"];
    assert_eq!(
        submission["watchdogMs"], WATCHDOG_NO_FRAME_REACHES_MS,
        "{answer}"
    );
}

#[test]
fn a_loss_is_judged_by_the_default_watchdog_when_none_is_set() {
    let answer = lost_export(None, "128x72");
    assert_eq!(
        answer["error"]["failure"]["diagnostics"]["gpuSubmission"]["watchdogMs"],
        alpha2_gpu::WATCHDOG_MS,
        "{answer}"
    );
}

/// A zero `watchdog_ms` means the default.
fn heavy_export_submissions(watchdog_ms: u32) -> Value {
    let directory = scratch_directory("split-frames");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let fixture = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/cases/gpu-watchdog/heavy-effects.json"),
    )
    .expect("the heavy fixture");
    let heavy: Value = serde_json::from_str(&fixture).expect("JSON");
    let mut project = still_project([0.0, 0.0, 0.0], "bypass");
    project["settings"]["width"] = json!(640);
    project["settings"]["height"] = json!(360);
    project["compositions"] = json!([{"id": "look", "output": "effect", "nodes": [
        {"id": "clip", "op": {"type": "clip"}},
        {"id": "effect", "op": {"type": "effect", "input": "clip",
            "effect": {"id": heavy[0]["id"], "version": 1}}}]}]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "look"});
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "split",
            "project": project,
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "effects": heavy,
            "startTicks": 0,
            "endTicks": 3 * 4_000,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "output": directory.join("split.mp4"),
        })
        .to_string(),
    )
    .expect("request");
    alpha2_gpu::set_watchdog_ms(watchdog_ms);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        host.handle(request, &mut |_| Ok(()))
    }));
    alpha2_gpu::set_watchdog_ms(0);
    let result = result
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .expect("the export finishes");
    result["performance"]["gpuSubmissions"].clone()
}

#[test]
fn export_performance_reports_split_frames() {
    let _gpu = gpu_test_lock();
    let split = heavy_export_submissions(1);
    assert!(
        split["frames"].as_u64().is_some_and(|frames| frames >= 1),
        "{split}"
    );
    assert_eq!(split["splitFrames"], split["frames"], "{split}");
    assert!(
        split["maxPerFrame"].as_u64().is_some_and(|most| most > 1),
        "{split}"
    );
    assert!(split["maxPredictedMs"].as_f64().is_some(), "{split}");
}

#[test]
#[ignore = "run by the slow-source tests with ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME set"]
fn slow_source_export_that_loses_its_device() {
    use super::https_server::{HttpsServer, TestRequest, ranges};
    let _gpu = gpu_test_lock();
    let wait = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|ms| ms.parse().ok())
            .map(Duration::from_millis)
    };
    let slow_read = wait("SLOW_READ_MS");
    let slow_decode = wait("SLOW_DECODE_MS");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("slow-source");
    let serve = ranges(
        std::sync::Arc::new(super::remote_media::wav(60)),
        std::sync::Arc::new(std::sync::Mutex::new("\"v1\"".to_owned())),
    );
    let late = std::sync::atomic::AtomicBool::new(false);
    let server = HttpsServer::start(move |request: &TestRequest| {
        let first = request
            .header("range")
            .and_then(|range| range.strip_prefix("bytes="))
            .and_then(|range| range.split_once('-'))
            .and_then(|(first, _)| first.parse::<u64>().ok())
            .unwrap_or(0);
        if let Some(slow_read) = slow_read
            && first > 3_000_000
            && !late.swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            std::thread::sleep(slow_read);
        }
        serve(request)
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy =
        super::remote_media::listing(&[&server], crate::media_policy::PrivateAddresses::Allow);
    let (end, assets) = if slow_decode.is_some() {
        (120_000, json!({"image": corpus("h264-bt709-copy.mp4")}))
    } else {
        let tone = server.url("/tone.wav");
        (
            40 * alpha2_time::TICKS_PER_SECOND,
            json!({"image": corpus("cross_topology_parity.png"), "tone": tone}),
        )
    };
    let mut project = image_and_tone_project(end, 48_000);
    project["compositions"] = json!([{"id": "grain", "output": "grain", "nodes": [
        {"id": "clip", "op": {"type": "clip"}},
        {"id": "grain", "op": {"type": "effect", "input": "clip", "effect": {
            "id": "alpha2.effect.film-grain", "version": 1,
            "params": {"amount": {"mode": "constant", "value": {"type": "float", "value": 0.2}}}}}}]}]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "grain"});
    if slow_decode.is_some() {
        project["sources"] =
            json!([{"id": "image", "locator": "fixture://image", "kind": "video"}]);
        project["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks")
            .truncate(1);
    }
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "slow-source",
            "project": project,
            "assets": assets,
            "startTicks": 0,
            "endTicks": end,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": slow_decode.is_none(),
            "videoCodec": "mpeg4-part2",
            "output": directory.join("slow.mp4"),
        })
        .to_string(),
    )
    .expect("request");
    crate::decode::SLOW_DECODE_JOBS.set(slow_decode);
    let answer = match host.handle(request, &mut |_| Ok(())) {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    println!("{answer}");
}

const SLOW_SOURCE_WATCHDOG_MS: u32 = 10_000;
const LATE_MS: u32 = SLOW_SOURCE_WATCHDOG_MS / 2 + 1_000;

fn slow_source_export(lose_at: &str, slow: &str, late_ms: u32) -> Value {
    child_answer(
        "tests::device_hung::slow_source_export_that_loses_its_device",
        &[
            ("ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME", lose_at),
            (
                "ALPHA2_GPU_WATCHDOG_MS",
                &SLOW_SOURCE_WATCHDOG_MS.to_string(),
            ),
            (slow, &late_ms.to_string()),
        ],
    )
}

#[test]
fn a_loss_after_a_late_audio_read_stays_device_lost() {
    for late_ms in [0, LATE_MS] {
        let answer = slow_source_export("700", "SLOW_READ_MS", late_ms);
        assert_eq!(
            answer["error"]["code"], "GPU_DEVICE_LOST",
            "{late_ms}: {answer}"
        );
    }
}

#[test]
fn a_loss_while_every_decode_job_is_late_stays_device_lost() {
    let answer = slow_source_export("2", "SLOW_DECODE_MS", LATE_MS);
    assert_eq!(answer["error"]["code"], "GPU_DEVICE_LOST", "{answer}");
}
