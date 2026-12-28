//! Exports after a readback that `ALPHA2_EXPORT_FAIL_READBACK_AT_FRAME` fails.

use super::*;

const FRAMES: u64 = 12;
const READBACK_CODEC: &str = "mpeg4-part2";

#[test]
#[ignore = "run by the readback failure test with ALPHA2_EXPORT_FAIL_READBACK_AT_FRAME set"]
fn exports_whose_first_readback_fails() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readback-failure");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.2, 0.3, 0.4], "auto");
    let mut export = |name: &str, cached: bool| {
        let output = directory.join(name);
        let mut request = json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": name,
            "project": project,
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "startTicks": 0,
            "endTicks": i64::try_from(FRAMES).expect("frames") * 4_000,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": READBACK_CODEC,
            "output": output,
        });
        if cached {
            request["renderCache"] =
                json!({"directory": cache, "quotaBytes": 1 << 30, "backlog": "wait"});
        }
        let request = parse_request(&request.to_string()).expect("request");
        let answer = match host.handle(request, &mut |_| Ok(())) {
            Ok(result) => {
                json!({"ok": true, "renderCache": result["renderCache"], "frames": result["frames"]})
            }
            Err(error) => json!({"ok": false, "error": error}),
        };
        (answer, std::fs::read(&output).ok())
    };
    let (failed, left_over) = export("interrupted.mp4", true);
    let (resumed, resumed_bytes) = export("resumed.mp4", true);
    let (clean, clean_bytes) = export("clean.mp4", false);
    let answer = json!({
        "failed": failed, "leftOver": left_over.is_some(), "resumed": resumed, "clean": clean,
        "sameFile": clean_bytes.is_some() && resumed_bytes == clean_bytes,
    });
    println!("{answer}");
}

#[test]
fn a_failed_readback_is_classified_and_a_retry_takes_the_frames_already_rendered() {
    for fail_at in [1, FRAMES - 1] {
        let directory = scratch_directory("readback-failure-marker");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "tests::readback_failure::exports_whose_first_readback_fails",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("ALPHA2_EXPORT_FAIL_READBACK_AT_FRAME", fail_at.to_string())
            .env("ALPHA2_EXPORT_FAIL_ONCE_MARKER", directory.join("failed"))
            .env_remove("ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("1 passed"), "{stdout}");
        let answer: Value = stdout
            .lines()
            .find_map(|line| line.find("{\"").map(|at| &line[at..]))
            .map_or_else(
                || panic!("no answer in {stdout}"),
                |line| serde_json::from_str(line).expect("JSON"),
            );
        let failure = &answer["failed"]["error"]["failure"];
        assert_eq!(answer["failed"]["ok"], false, "{answer}");
        assert_eq!(failure["code"], "READBACK_FAILED", "{answer}");
        assert_eq!(failure["phase"], "readback", "{answer}");
        assert_eq!(failure["stage"], "map-failed", "{answer}");
        assert_eq!(failure["frameIndex"], fail_at, "{answer}");
        assert_eq!(
            failure["diagnostics"]["gpu"]["deviceLost"], false,
            "{answer}"
        );
        assert_eq!(answer["leftOver"], false, "{answer}");
        assert_eq!(
            answer["resumed"]["renderCache"]["hits"], fail_at,
            "{answer}"
        );
        assert_eq!(
            answer["resumed"]["renderCache"]["writes"],
            FRAMES - fail_at,
            "{answer}"
        );
        assert_eq!(
            answer["resumed"]["frames"], answer["clean"]["frames"],
            "{answer}"
        );
        assert_eq!(answer["sameFile"], true, "{answer}");
    }
}
