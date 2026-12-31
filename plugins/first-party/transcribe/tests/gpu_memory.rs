//! A GPU without the memory for a model.

#![cfg(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "windows")
))]

use std::path::PathBuf;
use std::process::Command;

use alpha2_plugin_abi::{direction, status};
use alpha2_plugin_sdk::testing::{Instance, Offered};
use serde_json::json;

const SECOND: u32 = 16_000;
const LIMIT: &str = "GGML_VK_FORCE_MAX_BUFFER_SIZE";
const TEST: &str = "weights_that_do_not_fit_leave_the_run_to_the_cpu";

#[test]
fn weights_that_do_not_fit_leave_the_run_to_the_cpu() {
    let Some(model) = std::env::var_os("ALPHA2_TEST_WHISPER_MODEL").map(PathBuf::from) else {
        assert!(std::env::var_os("ALPHA2_TEST_WHISPER_REQUIRED").is_none());
        eprintln!("ALPHA2_TEST_WHISPER_MODEL is not set; skipped");
        return;
    };
    if std::env::var_os(LIMIT).is_none() {
        let limited = Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", TEST, "--nocapture"])
            .env(LIMIT, (60 << 20).to_string())
            .status()
            .expect("the test binary runs");
        assert!(limited.success(), "{limited}");
        return;
    }
    // SAFETY: the plugin's own entry returns its static table.
    let mut plugin = unsafe {
        Instance::offering(
            alpha2_plugin_transcribe::alpha2_plugin_v1(),
            Offered {
                paths: [("model".to_owned(), model)].into(),
                ..Offered::default()
            },
        )
    };
    let context = json!({
        "range": { "start": 0, "end": 120_000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source", "video": null,
        "audio": { "rate": SECOND, "channels": "mono", "block_frames": SECOND },
        "frame_rate": null, "params": {}, "isolated": true,
        "supplied": { "model": { "shape": "file", "files": [{ "name": "model", "bytes": 1 }] } }
    });
    let begun = plugin.begin(&context.to_string());
    let received = plugin.take();
    eprintln!("{:?}", received.logs);
    assert_eq!(begun, status::OK, "{:?}", received.failure);
    assert!(
        received
            .logs
            .iter()
            .any(|(_, line)| line.starts_with("running on the CPU: ")),
        "{:?}",
        received.logs
    );
    assert_eq!(plugin.pass(0, direction::FORWARD), status::OK);
    let sound: Vec<f32> = (0..SECOND)
        .map(|at| if at / 40 % 2 == 0 { 0.1 } else { -0.1 })
        .collect();
    assert_eq!(plugin.audio(0, 0, SECOND, SECOND, 1, &sound), status::OK);
    assert_eq!(plugin.end(), status::OK, "{:?}", plugin.take().failure);
}
