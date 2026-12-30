use super::requests::{
    MORE_STATUSES_THAN_A_PIPE_HOLDS, SERVE_CHILD, ServeChild, answer_and_states, exit_code_within,
    host_with_unread_output, slow_export, statuses_no_pipe_holds, write_requests,
};
use super::*;

#[cfg(target_os = "linux")]
fn messages_and_exit_of_a_still_behind_a_slow_conform(
    args: &str,
    cancel: bool,
) -> (Vec<Value>, Option<i32>) {
    let directory = scratch_directory("slot-order");
    let tone = write_tone(&directory);
    let mut project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let still = json!({
        "protocolVersion": 2, "requestId": "still", "operation": "still", "project": project,
        "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/cross_topology_parity.png"), "tone": tone},
        "stills": [{"time": 0}],
    });
    project["sources"][1]["fingerprint"] = json!({"content_sha256": "0".repeat(64)});
    let conform = json!({
        "protocolVersion": 2, "requestId": "conform", "operation": "conform",
        "project": project, "assets": {"tone": tone},
    });
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_HASH_CHUNK_DELAY_MS", "1000"),
            ("ALPHA2_TEST_SERVE_ARGS", args),
            ("ALPHA2_RENDERER", "gpu"),
            ("VK_ICD_FILENAMES", "/nonexistent.json"),
            ("VK_DRIVER_FILES", "/nonexistent.json"),
            ("WGPU_BACKEND", "vulkan"),
        ],
    );
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    serving.write(&conform.to_string());
    serving.write(&still.to_string());
    if cancel {
        std::thread::sleep(Duration::from_millis(400));
        serving.write(
            &json!({"protocolVersion": 2, "requestId": "stop", "operation": "cancel", "target": "still"})
                .to_string(),
        );
    }
    let mut messages = Vec::new();
    loop {
        let message = serving.message(Duration::from_secs(60));
        let last = message["requestId"] == "still" || message["type"] == "fatal";
        messages.push(message);
        if last {
            return (messages, serving.finish());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_request_cancelled_while_it_waits_for_a_slot_makes_no_device() {
    let (messages, exit) = messages_and_exit_of_a_still_behind_a_slow_conform("", true);
    let last = messages.last().expect("messages");
    assert_eq!(last["error"]["code"], "CANCELLED", "{messages:?}");
    assert_eq!(exit, Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn a_request_waiting_when_the_host_drains_makes_no_device() {
    let (messages, exit) =
        messages_and_exit_of_a_still_behind_a_slow_conform("--max-requests 1", false);
    let last = messages.last().expect("messages");
    assert_eq!(last["error"]["code"], "HOST_RETIRING", "{messages:?}");
    assert_eq!(exit, Some(0));
}

/// An image over a 6 s tone, with its audio, optionally normalized.
fn tone_export(id: &str, directory: &Path, loudness: bool) -> String {
    let end = 6 * alpha2_time::TICKS_PER_SECOND;
    let mut request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": id,
        "project": image_and_tone_project(end, 48_000),
        "assets": {
            "image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png"),
            "tone": write_tone(directory),
        },
        "startTicks": 0, "endTicks": end,
        "frameRate": {"num": 30, "den": 1},
        "videoCodec": "mpeg4-part2",
        "output": directory.join("out.mp4"),
    });
    if loudness {
        request["loudness"] = json!({"targetLufs": -16.0, "truePeakCeilingDbtp": -1.0});
    }
    request.to_string()
}

fn write_tone(directory: &Path) -> PathBuf {
    let path = directory.join("tone.wav");
    let samples = std::iter::successors(Some(0.0_f32), |phase| Some(phase + 0.05))
        .take(48_000 * 6)
        .map(|phase| phase.sin() * 0.1)
        .collect::<Vec<_>>();
    write_float_wav(&path, 48_000, &samples);
    path
}

#[test]
fn a_request_stuck_in_a_step_is_answered_by_its_side_and_retires_the_host() {
    for (step, loudness, code) in [
        ("audio windows", false, "DECODE_STALLED"),
        ("loudness pass", true, "DECODE_STALLED"),
        ("encoder open", false, "ENCODE_STALLED"),
    ] {
        let _gpu = gpu_test_lock();
        let directory = scratch_directory("request-stuck");
        let mut serving = ServeChild::start(
            SERVE_CHILD,
            &[
                ("ALPHA2_TEST_REQUEST_STALL_MS", "1000"),
                ("ALPHA2_TEST_REQUEST_STALL_AT", step),
                ("ALPHA2_TEST_TERMINATION_GRACE_MS", "1000"),
            ],
        );
        assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
        let started = Instant::now();
        serving.write(&tone_export("stuck", &directory, loudness));
        let state = serving.message(Duration::from_secs(60));
        assert_eq!(state["type"], "state", "{step}: {state}");
        assert_eq!(state["reason"], "threads-abandoned", "{step}: {state}");
        let answer = serving.message(Duration::from_secs(10));
        assert_eq!(answer["requestId"], "stuck", "{step}: {answer}");
        assert_eq!(answer["error"]["code"], code, "{step}: {answer}");
        assert_eq!(
            answer["error"]["failure"]["hostCode"], code,
            "{step}: {answer}"
        );
        assert_eq!(answer["hostState"], "draining", "{step}: {answer}");
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(&format!("its {step} step")), "{message}");
        assert!(message.contains("past the 1000 ms limit"), "{message}");
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{step}: answered after {:?}",
            started.elapsed()
        );
        assert_eq!(serving.finish(), Some(1), "{step}");
    }
}

fn with_the_tone_on_a_second_track(export: &str) -> String {
    let mut request: Value = serde_json::from_str(export).expect("request");
    request["assets"]["second"] = request["assets"]["tone"].clone();
    let project = &mut request["project"];
    let mut source = project["sources"][1].clone();
    source["id"] = json!("second");
    project["sources"]
        .as_array_mut()
        .expect("sources")
        .push(source);
    let tracks = project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks");
    let mut track = tracks[1].clone();
    track["id"] = json!("second-audio");
    track["clips"][0]["id"] = json!("second-clip");
    track["clips"][0]["source_id"] = json!("second");
    tracks.push(track);
    request.to_string()
}

#[test]
fn a_sound_decoder_stuck_in_a_call_fails_the_export() {
    for tracks in [1, 2] {
        let _gpu = gpu_test_lock();
        let directory = scratch_directory("sound-decoder-stuck");
        let mut serving = ServeChild::start(
            SERVE_CHILD,
            &[
                ("ALPHA2_TEST_REQUEST_STALL_MS", "2000"),
                ("ALPHA2_TEST_REQUEST_STALL_AT", "sound decoder open"),
                ("ALPHA2_TEST_TERMINATION_GRACE_MS", "1000"),
            ],
        );
        assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
        let export = tone_export("stuck", &directory, false);
        serving.write(&if tracks == 1 {
            export
        } else {
            with_the_tone_on_a_second_track(&export)
        });
        let state = serving.message(Duration::from_secs(60));
        assert_eq!(state["reason"], "threads-abandoned", "{state}");
        let answer = serving.message(Duration::from_secs(10));
        assert_eq!(answer["requestId"], "stuck", "{answer}");
        assert_eq!(answer["error"]["code"], "DECODE_STALLED", "{answer}");
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("its audio windows step"), "{message}");
        assert_eq!(serving.finish(), Some(1), "{tracks} tracks");
    }
}

#[test]
fn a_slow_step_that_keeps_beating_is_not_stalled() {
    let directory = scratch_directory("request-beats");
    let path = directory.join("long.wav");
    // A sparse silent WAV of 128 MiB, each MiB hashed 50 ms slower: a step of over 6 s that beats
    // every 50 ms, against a limit no scheduling delay of a loaded machine reaches.
    let samples: u64 = 32 << 20;
    write_float_wav(&path, 48_000, &[]);
    let mut header = std::fs::read(&path).expect("header");
    let data = u32::try_from(samples * 4).expect("fits");
    header[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    header[40..44].copy_from_slice(&data.to_le_bytes());
    std::fs::write(&path, &header).expect("header");
    std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_len(44 + u64::from(data)))
        .expect("length");
    let stall = Duration::from_secs(2);
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_REQUEST_STALL_MS", "2000"),
            ("ALPHA2_TEST_HASH_CHUNK_DELAY_MS", "50"),
        ],
    );
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    let mut project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    project["sources"][1]["fingerprint"] = json!({"content_sha256": "0".repeat(64)});
    let started = Instant::now();
    serving.write(
        &json!({
            "protocolVersion": 2, "requestId": "conform", "operation": "conform",
            "project": project,
            "assets": {"tone": path},
        })
        .to_string(),
    );
    let answer = serving.message(Duration::from_secs(120));
    let took = started.elapsed();
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["hostState"], "ready", "{answer}");
    assert!(
        took > stall * 2,
        "hashing took {took:?}, too short to prove the step beats"
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_host_that_answered_its_only_stuck_request_ends_at_once() {
    for close_input in [false, true] {
        let _gpu = gpu_test_lock();
        let directory = scratch_directory("request-stuck-exit");
        let mut serving = ServeChild::start(
            SERVE_CHILD,
            &[
                ("ALPHA2_TEST_REQUEST_STALL_MS", "1000"),
                ("ALPHA2_TEST_REQUEST_STALL_AT", "audio windows"),
                ("ALPHA2_TEST_TERMINATION_GRACE_MS", "10000"),
            ],
        );
        assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
        serving.write(&tone_export("stuck", &directory, false));
        let state = serving.message(Duration::from_secs(60));
        assert_eq!(state["reason"], "threads-abandoned", "{state}");
        let answer = serving.message(Duration::from_secs(10));
        assert_eq!(answer["requestId"], "stuck", "{answer}");
        let answered = Instant::now();
        if close_input {
            drop(serving.stdin.take());
        }
        let status = serving
            .exited_within(Duration::from_secs(30))
            .expect("the host outlived its only request");
        let waited = answered.elapsed();
        assert!(
            waited < Duration::from_secs(3),
            "input closed {close_input}: ended after {waited:?}"
        );
        assert_eq!(status.code(), Some(1));
    }
}

#[test]
fn a_retiring_host_still_waits_for_its_running_request() {
    let _gpu = gpu_test_lock();
    let stuck = scratch_directory("retire-waits-stuck");
    let slow = scratch_directory("retire-waits-slow");
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_REQUEST_STALL_MS", "3000"),
            ("ALPHA2_TEST_REQUEST_STALL_AT", "audio windows"),
            ("ALPHA2_TEST_SLOW_ENCODE_MS", "1500"),
            ("ALPHA2_TEST_SERVE_ARGS", "--max-running 2"),
        ],
    );
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    serving.write(&slow_export("slow", &slow.join("out.mp4"), 5));
    let progress = serving.message(Duration::from_secs(60));
    assert_eq!(progress["requestId"], "slow", "{progress}");
    serving.write(&tone_export("stuck", &stuck, false));
    let (answer, states) = answer_and_states(&serving, "stuck");
    assert_eq!(answer["error"]["code"], "DECODE_STALLED", "{answer}");
    assert_eq!(states.len(), 1, "{states:?}");
    assert_eq!(states[0]["reason"], "threads-abandoned", "{states:?}");
    let (answer, _) = answer_and_states(&serving, "slow");
    assert_eq!(answer["error"]["code"], "HOST_STALLED", "{answer}");
    let answered = Instant::now();
    assert_eq!(serving.finish(), Some(1));
    assert!(answered.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_host_whose_client_stops_reading_ends_at_the_stall_limit() {
    let mut child = host_with_unread_output(&[("ALPHA2_TEST_REQUEST_STALL_MS", "1000")]);
    let mut stdin = child.stdin.take().expect("stdin");
    let client = std::thread::spawn(move || {
        write_requests(&mut stdin, &statuses_no_pipe_holds());
        stdin
    });
    let code = exit_code_within(&mut child, Duration::from_secs(20));
    drop(client.join().expect("client"));
    assert_eq!(code, Some(1));
}

#[test]
fn a_client_that_stops_reading_leaves_no_partial_file() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("unread-export");
    let files = || std::fs::read_dir(&directory).expect("directory").count();
    let mut child = host_with_unread_output(&[
        ("ALPHA2_TEST_REQUEST_STALL_MS", "2000"),
        ("ALPHA2_TEST_SLOW_ENCODE_MS", "100"),
    ]);
    let mut stdin = child.stdin.take().expect("stdin");
    write_requests(
        &mut stdin,
        &[slow_export("export", &directory.join("out.mp4"), 60)],
    );
    let started = Instant::now();
    while files() == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the export wrote nothing"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let client = std::thread::spawn(move || {
        write_requests(&mut stdin, &statuses_no_pipe_holds());
        stdin
    });
    let code = exit_code_within(&mut child, Duration::from_secs(30));
    drop(client.join().expect("client"));
    assert_eq!(code, Some(1));
    assert_eq!(files(), 0, "the stopped export left a file");
}

#[test]
fn a_slow_client_keeps_its_host() {
    use alpha2_host_protocol::host_frames::{FrameLimits, ReadFrame, read_frame, skip_to_magic};
    use std::io::Read as _;
    let mut child = host_with_unread_output(&[("ALPHA2_TEST_REQUEST_STALL_MS", "2000")]);
    let mut stdin = child.stdin.take().expect("stdin");
    let client = std::thread::spawn(move || write_requests(&mut stdin, &statuses_no_pipe_holds()));
    let mut stdout = child.stdout.take().expect("stdout");
    let started = Instant::now();
    let mut output = Vec::new();
    while (&mut stdout)
        .take(1 << 16)
        .read_to_end(&mut output)
        .expect("read")
        > 0
    {
        std::thread::sleep(Duration::from_millis(700));
    }
    assert!(started.elapsed() > Duration::from_secs(4));
    client.join().expect("client");
    assert_eq!(
        exit_code_within(&mut child, Duration::from_secs(30)),
        Some(0)
    );
    let mut output = output.as_slice();
    skip_to_magic(&mut output, 1 << 20)
        .expect("read")
        .expect("magic");
    let limits = FrameLimits {
        header_bytes: u32::MAX,
        attachment_bytes: u32::MAX,
    };
    let mut answers = 0;
    while let ReadFrame::Frame(frame) = read_frame(&mut output, limits).expect("read") {
        let message: Value = serde_json::from_slice(&frame.header).expect("JSON");
        answers += usize::from(message["requestId"] == "st" && message["ok"] == true);
    }
    assert_eq!(answers, MORE_STATUSES_THAN_A_PIPE_HOLDS);
}
