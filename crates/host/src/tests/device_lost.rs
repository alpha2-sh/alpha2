use super::*;

use alpha2_gpu::lossy::LossSwitch;
use alpha2_native_gpu::SharedVulkanContext;

const DIRECTORY: &str = "ALPHA2_TEST_DEVICE_LOST_DIRECTORY";
const VIDEO_TICKS: i64 = 3 * alpha2_time::TICKS_PER_SECOND;

fn host_on(gpu: &alpha2_gpu::GpuContext, shared: Option<SharedVulkanContext>) -> Host {
    let gpu_log = Arc::new(alpha2_gpu::GpuDiagnosticLog::default());
    let logged = Arc::clone(&gpu_log);
    gpu.set_diagnostic_handler(move |diagnostic| logged.push(diagnostic));
    let mut renderer = Renderer::new(gpu.clone());
    let builtins = renderer
        .register_builtins()
        .expect("the built-in effects")
        .into_iter()
        .map(|id| (id.as_str().to_owned(), id.version()))
        .collect::<HashSet<_>>();
    let mut host = Host::new_with_vulkan(renderer, builtins, shared, VideoDecodePolicy::Software);
    host.device_mut().gpu_log = gpu_log;
    host
}

fn lossy_resident_host() -> Option<(Host, LossSwitch)> {
    let shared = alpha2_native_gpu::shared_device_index()
        .and_then(SharedVulkanContext::create_lossy_on)
        .map_err(|error| error.to_string())
        .and_then(|(shared, switch)| {
            let host = host_on(&shared.gpu(), Some(shared.clone()));
            h264_gpu_output(&host).map(|_| (host, switch))
        });
    alpha2_test_support::available!(alpha2_test_support::Capability::VulkanVideoEncode, shared)
}

fn lossy_readback_host() -> Option<(Host, LossSwitch)> {
    let adapters = pollster::block_on(alpha2_gpu::GpuContext::adapters_by_preference_on(
        wgpu::Backends::VULKAN,
    ));
    let opened = adapters
        .into_iter()
        .find_map(|(_, adapter)| alpha2_gpu::lossy::lossy_vulkan(adapter));
    let (gpu, switch) = alpha2_test_support::available!(
        alpha2_test_support::Capability::Vulkan,
        opened.ok_or("no Vulkan 1.2 device")
    )?;
    Some((host_on(&gpu, None), switch))
}

fn still_export(id: &str, output: &Path, codec: &str, input_policy: &str) -> String {
    let mut project = still_project([0.2, 0.3, 0.4], "bypass");
    project["settings"]["width"] = json!(640);
    project["settings"]["height"] = json!(360);
    let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
    clip["timeline_range"] = json!({"start": 0, "end": VIDEO_TICKS});
    clip["source_range"] = json!({"start": 0, "end": VIDEO_TICKS});
    json!({
        "protocolVersion": 2, "operation": "export", "requestId": id,
        "project": project,
        "assets": {"image": corpus("cross_topology_parity.png")},
        "startTicks": 0, "endTicks": VIDEO_TICKS,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": codec,
        "inputPolicy": input_policy,
        "output": output,
    })
    .to_string()
}

fn assert_device_lost(error: &Value) {
    let codes = (
        error["code"].as_str().unwrap_or_default(),
        error["failure"]["code"].as_str().unwrap_or_default(),
    );
    assert!(
        matches!(
            codes,
            ("GPU_DEVICE_LOST", "DEVICE_LOST") | ("GPU_DEVICE_HUNG", "DEVICE_HUNG")
        ),
        "{error}"
    );
}

fn export_on_a_lost_device(
    (mut host, switch): (Host, LossSwitch),
    codec: &str,
    input_policy: &str,
) {
    let directory = child_directory();
    let output = directory.join("lost.mp4");
    let warm = host.handle(
        parse_request(&still_export("warm", &output, codec, input_policy)).expect("request"),
        &mut |_| Ok(()),
    );
    warm.expect("the device works before its loss");
    std::fs::remove_file(&output).expect("the export's file");
    switch.lose_after_submissions(40);
    let error = host
        .handle(
            parse_request(&still_export("lost", &output, codec, input_policy)).expect("request"),
            &mut |_| Ok(()),
        )
        .expect_err("the device is lost during the export");
    assert_device_lost(&json!(error));
    let left = std::fs::read_dir(&directory)
        .expect("the scratch directory")
        .map(|entry| entry.expect("an entry").file_name())
        .collect::<Vec<_>>();
    assert!(left.is_empty(), "{left:?}");
    drop(host);
}

fn child(test: &str, directory: &Path) -> std::process::Output {
    std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            &format!("tests::device_lost::{test}"),
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_remove("ALPHA2_EXPORT_FAIL_ONCE_MARKER")
        .env(DIRECTORY, directory)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("child")
}

fn child_directory() -> PathBuf {
    std::env::var_os(DIRECTORY)
        .expect("the parent's directory")
        .into()
}

fn run_child(test: &str) {
    let directory = scratch_directory("device-lost");
    alpha2_test_support::assert_child_ran(&child(test, &directory), test);
}

#[test]
#[ignore = "run by a_gpu_resident_export_on_a_lost_device_answers_device_lost"]
fn resident_export_child() {
    let _gpu = gpu_test_lock();
    if let Some(host) = lossy_resident_host() {
        export_on_a_lost_device(host, "h264", "gpu-required");
    }
}

#[test]
fn a_gpu_resident_export_on_a_lost_device_answers_device_lost() {
    let _gpu = gpu_test_lock();
    run_child("resident_export_child");
}

#[test]
#[ignore = "run by a_readback_export_on_a_lost_device_answers_device_lost"]
fn readback_export_child() {
    let _gpu = gpu_test_lock();
    if let Some(host) = lossy_readback_host() {
        export_on_a_lost_device(host, "mpeg4-part2", "cpu-readback");
    }
}

#[test]
fn a_readback_export_on_a_lost_device_answers_device_lost() {
    let _gpu = gpu_test_lock();
    run_child("readback_export_child");
}

#[test]
#[ignore = "run by serve_retires_after_a_lost_device"]
fn serve_child() {
    let _gpu = gpu_test_lock();
    let (host, switch) = lossy_readback_host().expect("the parent opened one");
    let directory = child_directory();
    let export = |id: &str| {
        still_export(
            id,
            &directory.join(format!("{id}.mp4")),
            "mpeg4-part2",
            "cpu-readback",
        )
    };
    let input = [export("running"), export("queued")].join("\n");
    let out = crate::serve_io::Responder::new(Box::new(std::io::stdout()));
    out.start().expect("magic");
    let mut serving = Serving::started(host);
    let frames = crate::serve_io::frames_of_lines(input.as_bytes());
    let requests = crate::serve_io::requests_of(&frames, &out, &serving.lifecycle);
    switch.lose_after_submissions(40);
    let served = serve_requests(&mut serving, &requests, &out, &crate::unusable_reason);
    crate::exit_if_retired(&served);
    panic!("the host goes on after its device was lost: {served:?}");
}

#[test]
fn serve_retires_after_a_lost_device() {
    let _gpu = gpu_test_lock();
    if lossy_readback_host().is_none() {
        return;
    }
    let directory = scratch_directory("device-lost");
    let output = child("serve_child", &directory);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let messages = child_messages(&output.stdout);
    let answers = messages
        .iter()
        .filter(|message| message.get("ok").is_some())
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2, "{messages:?}");
    assert_eq!(answers[0]["requestId"], "running", "{messages:?}");
    assert_device_lost(&answers[0]["error"]);
    assert_eq!(answers[1]["requestId"], "queued", "{messages:?}");
    assert_eq!(answers[1]["error"]["code"], "HOST_RETIRING", "{messages:?}");
}
