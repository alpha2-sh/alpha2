//! Fonts and LUTs a request names.

use super::requests::{SERVE_CHILD, ServeChild, answer_and_states, slow_export};
use super::*;

const MIB: u64 = 1 << 20;

fn with_font(id: &str, font: &Path, output: &Path) -> String {
    let mut export: Value =
        serde_json::from_str(&slow_export(id, output, 1)).expect("an export request");
    export["fonts"] = json!([font]);
    export.to_string()
}

fn with_lut(id: &str, lut: &Path, output: &Path) -> String {
    let mut export: Value =
        serde_json::from_str(&slow_export(id, output, 1)).expect("an export request");
    export["project"]["effect_resources"] =
        json!([{"id": "grade", "kind": "lut3d", "locator": "asset://grade"}]);
    export["effectAssets"] = json!({"grade": lut});
    export.to_string()
}

fn compose_with(id: &str, font: &Path) -> String {
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "compose", "action": "compile",
        "spec": {"duration": 1, "body": {"type": "text", "text": "Hi"}},
        "fonts": [font],
    })
    .to_string()
}

fn sparse(path: &Path, length: u64) {
    std::fs::File::create(path)
        .and_then(|file| file.set_len(length))
        .expect("sparse file");
}

#[cfg(unix)]
fn devices(directory: &Path) -> Vec<PathBuf> {
    let pipe = directory.join("pipe.ttf");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    vec![pipe, PathBuf::from("/dev/zero")]
}

#[cfg(windows)]
fn devices(_directory: &Path) -> Vec<PathBuf> {
    vec![PathBuf::from(r"\\.\NUL")]
}

#[test]
fn a_font_or_lut_that_is_no_file_to_read_whole_fails_its_request_at_once() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("request-files");
    let output = directory.join("out.mp4");
    let large = directory.join("large.ttf");
    sparse(&large, 300 * MIB);
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_RENDERER", "cpu")]);
    assert_eq!(serving.message(Duration::from_secs(60))["state"], "ready");
    let mut wrong = Vec::new();
    let devices = devices(&directory)
        .into_iter()
        .map(|device| (device, "MISSING_INPUT", "not a regular file"));
    for (file, code, reason) in devices.chain([(large, "RESOURCE_LIMIT", "314572800 bytes")]) {
        for (operation, request) in [
            ("an export with a font", with_font("own", &file, &output)),
            ("a composition with a font", compose_with("own", &file)),
            ("an export with a LUT", with_lut("own", &file, &output)),
        ] {
            let started = Instant::now();
            serving.write(&request);
            let (answer, _) = answer_and_states(&serving, "own");
            let error = &answer["error"];
            let message = error["message"].as_str().unwrap_or_default();
            if error["code"] != code || !message.contains(reason) {
                wrong.push(format!("{operation}, {}: {answer}", file.display()));
            }
            let taken = started.elapsed();
            assert!(taken < Duration::from_secs(10), "{operation}: {taken:?}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for request in [
        with_font("whole", &corpus("../fonts/Alpha2Fixture.ttf"), &output),
        compose_with("whole", &corpus("../fonts/Alpha2Fixture.ttf")),
        with_lut(
            "whole",
            &corpus("parity-grade.cube"),
            &directory.join("graded.mp4"),
        ),
    ] {
        serving.write(&request);
        let (answer, _) = answer_and_states(&serving, "whole");
        assert_eq!(answer["ok"], true, "{answer}");
    }
    assert_eq!(serving.finish(), Some(0));
}
