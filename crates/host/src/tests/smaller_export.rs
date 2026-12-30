use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::smaller_export::{LargestEncoded, NVIDIA};

const AMD: u32 = 0x1002;

static DEVICES_MADE: AtomicUsize = AtomicUsize::new(0);
static PLUGIN_GPU_PROBES: AtomicUsize = AtomicUsize::new(0);

fn counted_devices() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let turn = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    DEVICES_MADE.store(0, Ordering::Release);
    PLUGIN_GPU_PROBES.store(0, Ordering::Release);
    turn
}

#[expect(clippy::unnecessary_wraps, reason = "the type of `Serving::create`")]
fn encoded_1080p<const VENDOR: u32>(_: VideoDecodePolicy) -> Result<Host, HostError> {
    DEVICES_MADE.fetch_add(1, Ordering::AcqRel);
    let host = Host::new_cpu_with_gpu_probe(
        alpha2_render::CpuRenderer::new(1),
        HashSet::new(),
        "a device of this test".to_owned(),
        alpha2_host_plugins::GpuProbe::lazy(|| {
            PLUGIN_GPU_PROBES.fetch_add(1, Ordering::AcqRel);
            alpha2_host_plugins::GpuEnvironment::unavailable()
        }),
    );
    host.note_vulkan_encoded(LargestEncoded {
        vendor: VENDOR,
        width: 1920,
        height: 1080,
    });
    Ok(host)
}

fn export_of(size: (u32, u32), extra: &Value) -> Value {
    let mut project = still_project([0.2, 0.3, 0.4], "bypass");
    project["settings"]["width"] = json!(size.0);
    project["settings"]["height"] = json!(size.1);
    let mut export = json!({
        "protocolVersion": 2, "operation": "export", "requestId": format!("{}x{}", size.0, size.1),
        "project": project,
        "assets": {"image": "/nonexistent/image.png"},
        "startTicks": 0, "endTicks": alpha2_time::TICKS_PER_SECOND,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "h264",
        "output": "/nonexistent/out.mp4",
    });
    for (name, value) in extra.as_object().expect("an object") {
        export[name] = value.clone();
    }
    export
}

fn export_request(size: (u32, u32)) -> crate::protocol::ExportRequest {
    match parse_request(&export_of(size, &json!({})).to_string()).expect("request") {
        crate::protocol::Request::Export(export) => *export,
        _ => panic!("not an export"),
    }
}

fn device_of(serving: &mut Serving) -> Arc<HostDevice> {
    match serving.device() {
        Ok(device) => device,
        Err(crate::DeviceError::Failed(error) | crate::DeviceError::NotStarted(error)) => {
            panic!("no device: {}", error.message)
        }
    }
}

fn devices_made_for(
    create: fn(VideoDecodePolicy) -> Result<Host, HostError>,
    exports: &[Value],
) -> usize {
    let _turn = counted_devices();
    let input = exports.iter().map(Value::to_string).collect::<Vec<_>>();
    let input = input.join("\n");
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = create;
    let (served, output) = serve_input(&mut serving, input.as_bytes(), &|_| None);
    served.expect("served");
    assert_eq!(answers_of(&output).len(), exports.len());
    assert!(serving.replaced.is_none(), "a replaced device was kept");
    DEVICES_MADE.load(Ordering::Acquire)
}

#[test]
fn a_smaller_export_gets_a_new_device() {
    let plain = json!({});
    for smaller in [(1280, 720), (1918, 1080), (3840, 1078)] {
        let exports = [export_of((1920, 1080), &plain), export_of(smaller, &plain)];
        assert_eq!(
            devices_made_for(encoded_1080p::<NVIDIA>, &exports),
            2,
            "{smaller:?}"
        );
    }
    let pinned = json!({"videoEncoder": "h264_vulkan"});
    let exports = [
        export_of((1920, 1080), &plain),
        export_of((1280, 720), &pinned),
    ];
    assert_eq!(devices_made_for(encoded_1080p::<NVIDIA>, &exports), 2);
}

#[test]
fn the_same_or_a_larger_size_keeps_the_device() {
    let plain = json!({});
    let exports = [(1920, 1080), (1920, 1080), (3840, 2160)].map(|size| export_of(size, &plain));
    assert_eq!(devices_made_for(encoded_1080p::<NVIDIA>, &exports), 1);
}

#[test]
fn another_vendor_keeps_the_device() {
    let plain = json!({});
    let exports = [(1920, 1080), (1280, 720)].map(|size| export_of(size, &plain));
    assert_eq!(devices_made_for(encoded_1080p::<AMD>, &exports), 1);
}

#[test]
fn an_export_that_does_not_encode_on_the_device_keeps_it() {
    for extra in [
        json!({"inputPolicy": "cpu-readback"}),
        json!({"videoEncoder": "libopenh264"}),
        json!({"includeVideo": false, "includeAudio": true, "output": "/nonexistent/out.m4a"}),
    ] {
        let exports = [
            export_of((1920, 1080), &json!({})),
            export_of((1280, 720), &extra),
        ];
        assert_eq!(
            devices_made_for(encoded_1080p::<NVIDIA>, &exports),
            1,
            "{extra}"
        );
    }
}

#[test]
fn a_running_request_keeps_its_device_through_a_replacement() {
    let _turn = counted_devices();
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = encoded_1080p::<NVIDIA>;
    let slots = crate::Slots::new(2);
    let running = device_of(&mut serving);
    assert!(slots.acquire_unless(&|| false) && slots.acquire_unless(&|| false));

    assert!(serving.leave_device_for(&export_request((1280, 720)), &slots));
    let next = device_of(&mut serving);
    assert!(!Arc::ptr_eq(&running, &next));
    assert!(serving.release_replaced());
    let kept = serving.replaced.as_ref().expect("a request still runs");
    assert!(Arc::ptr_eq(kept, &running));

    let old = Arc::downgrade(&running);
    drop(running);
    slots.release();
    assert!(serving.release_replaced());
    assert!(serving.replaced.is_none());
    assert_eq!(old.strong_count(), 0);
}

#[test]
fn a_new_device_does_not_probe_the_plugin_gpu_again() {
    let _turn = counted_devices();
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = encoded_1080p::<NVIDIA>;
    let slots = crate::Slots::new(1);
    assert!(slots.acquire_unless(&|| false));
    let first = device_of(&mut serving);
    let _ = first.plugin_gpu();
    drop(first);
    assert!(serving.leave_device_for(&export_request((1280, 720)), &slots));
    let second = device_of(&mut serving);
    let _ = second.plugin_gpu();
    assert_eq!(DEVICES_MADE.load(Ordering::Acquire), 2);
    assert_eq!(PLUGIN_GPU_PROBES.load(Ordering::Acquire), 1);
}

#[test]
fn a_second_replacement_waits_until_the_first_device_is_free() {
    let _turn = counted_devices();
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = encoded_1080p::<NVIDIA>;
    let slots = crate::Slots::new(2);
    let running = device_of(&mut serving);
    assert!(slots.acquire_unless(&|| false) && slots.acquire_unless(&|| false));
    assert!(serving.leave_device_for(&export_request((1280, 720)), &slots));
    assert!(serving.device().is_ok());
    let old = Arc::downgrade(&running);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            drop(running);
            slots.release();
        });
        assert!(serving.leave_device_for(&export_request((640, 360)), &slots));
    });
    assert_eq!(old.strong_count(), 0);
    assert!(serving.replaced.is_none() && serving.device.is_none());
}

#[test]
#[ignore = "run by a_device_that_does_not_release_retires_the_host"]
fn a_device_that_does_not_release_child() {
    crate::teardown::injected::stall_host_drops();
    let input = [(1920, 1080), (1280, 720), (1920, 1080)]
        .map(|size| format!("{}\n", export_of(size, &json!({}))))
        .concat();
    let out = crate::serve_io::Responder::new(Box::new(std::io::stdout()));
    out.start().expect("magic");
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = encoded_1080p::<NVIDIA>;
    let frames = crate::serve_io::frames_of_lines(input.as_bytes());
    let requests = crate::serve_io::requests_of(&frames, &out, &serving.lifecycle);
    let served = serve_requests(&mut serving, &requests, &out, &crate::unusable_reason);
    panic!("the host goes on after a device was not released: {served:?}");
}

#[test]
fn a_device_that_does_not_release_retires_the_host() {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::smaller_export::a_device_that_does_not_release_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("ALPHA2_GPU_TIMEOUT_MS", "1000")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("child");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("releasing the replaced GPU device took longer than 1000 ms"),
        "{stderr}"
    );
    let messages = child_messages(&output.stdout);
    let state = messages
        .iter()
        .find(|message| message["type"] == "state" && message["state"] == "draining")
        .unwrap_or_else(|| panic!("no state message: {messages:?}"));
    assert_eq!(state["reason"], "threads-abandoned");
    let answers = messages
        .iter()
        .filter(|message| message.get("ok").is_some())
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 3, "{messages:?}");
    assert_ne!(answers[0]["error"]["code"], "HOST_RETIRING");
    for refused in &answers[1..] {
        assert_eq!(refused["error"]["code"], "HOST_RETIRING", "{refused}");
    }
}

#[test]
fn an_export_on_the_gpu_encoder_records_its_size() {
    let _gpu = gpu_test_lock();
    let host = create_gpu_test_host(VideoDecodePolicy::Software).expect("GPU host");
    let output = h264_gpu_output(&host);
    if alpha2_test_support::available!(alpha2_test_support::Capability::VulkanVideoEncode, output)
        .is_none()
    {
        return;
    }
    let directory = scratch_directory("smaller-export");
    let mut host = host;
    assert_eq!(host.vulkan_encoded(), None);
    for (size, recorded) in [((640, 360), (640, 360)), ((320, 640), (640, 640))] {
        let request = export_of(
            size,
            &json!({
                "assets": {"image": corpus("cross_topology_parity.png")},
                "inputPolicy": "gpu-required",
                "output": directory.join(format!("{}x{}.mp4", size.0, size.1)),
            }),
        );
        host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export");
        let encoded = host.vulkan_encoded().expect("a recorded size");
        assert_eq!((encoded.width, encoded.height), recorded);
        assert_ne!(encoded.vendor, 0);
    }
}
