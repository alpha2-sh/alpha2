/// A probe passes `FFmpeg` the loader's index of the chosen adapter, not its wgpu enumeration
/// position, which can differ.
#[test]
fn the_shared_device_index_is_a_loader_index_of_an_adapter_that_shares() {
    let candidates = match super::vulkan_candidates() {
        Ok(candidates) => candidates,
        Err(error) => {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::Vulkan,
                "no Vulkan instance ({error})"
            );
            return;
        }
    };
    match super::shared_device_index() {
        Ok(index) => assert!(
            candidates
                .iter()
                .any(|candidate| candidate.loader_index == Some(index) && candidate.shares.is_ok()),
            "{index} in {candidates:?}"
        ),
        Err(error) => assert!(
            candidates.iter().all(|candidate| candidate.shares.is_err()),
            "{error}: {candidates:?}"
        ),
    }
}

#[test]
fn choosing_the_shared_device_makes_one_instance() {
    let _device = in_process_device();
    let made = |work: &mut dyn FnMut()| {
        let before = super::HAL_INSTANCES.with(std::cell::Cell::get);
        work();
        super::HAL_INSTANCES.with(std::cell::Cell::get) - before
    };
    let Ok(candidates) = super::vulkan_candidates() else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::Vulkan,
            "no Vulkan instance"
        );
        return;
    };
    let Some(sharing) = candidates
        .iter()
        .find(|candidate| candidate.shares.is_ok())
        .map(|candidate| candidate.index)
    else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::Vulkan,
            "no adapter carries the shared device"
        );
        return;
    };
    let chosen = made(&mut || {
        let choice =
            super::choose_shared_vulkan(&alpha2_gpu::AdapterPolicy::Index(sharing), true, true)
                .expect("a Vulkan instance");
        assert!(choice.context.is_some(), "{:?}", choice.unavailable);
    });
    assert_eq!(chosen, 1);
    let named = made(&mut || {
        super::SharedVulkanContext::create_on(sharing).expect("the shared device");
    });
    assert_eq!(named, 1);
    let second_try = made(&mut || {
        let mut adapters = super::VulkanAdapters::unlisted();
        super::SharedVulkanContext::create_adopting(&mut adapters, sharing, |_, _, _, _| {
            Err(wgpu_hal::DeviceError::OutOfMemory)
        })
        .expect_err("the first device fails");
        super::SharedVulkanContext::create_from(&mut adapters, sharing).expect("the next opens");
    });
    assert_eq!(second_try, 1);
}

fn family(flags: ash::vk::QueueFlags) -> super::QueueFamily {
    super::QueueFamily { flags, count: 1 }
}

#[test]
fn candidates_without_a_separate_decode_queue_do_not_share() {
    use ash::vk::QueueFlags;
    let graphics = QueueFlags::GRAPHICS | QueueFlags::COMPUTE | QueueFlags::TRANSFER;
    let every = |_: &std::ffi::CStr| true;
    // Decode on the graphics family itself: wgpu's queue cannot be FFmpeg's decode queue.
    let refused = super::video_plan(
        &[family(graphics | QueueFlags::VIDEO_DECODE_KHR)],
        every,
        true,
    )
    .expect_err("one family");
    assert!(refused.contains("decode queue separate"), "{refused}");
    let refused = super::video_plan(&[family(graphics)], every, true).expect_err("no decode");
    assert!(refused.contains("no video-decode queue"), "{refused}");
    let refused = super::video_plan(
        &[
            family(QueueFlags::TRANSFER),
            family(graphics),
            family(QueueFlags::VIDEO_DECODE_KHR),
        ],
        every,
        true,
    )
    .expect_err("graphics not first");
    assert!(refused.contains("graphics queue family 0"), "{refused}");
    let refused = super::video_plan(
        &[family(graphics), family(QueueFlags::VIDEO_DECODE_KHR)],
        every,
        false,
    )
    .expect_err("no NV12");
    assert!(refused.contains("NV12"), "{refused}");
    let no_h264 = |name: &std::ffi::CStr| name != ash::khr::video_decode_h264::NAME;
    let refused = super::video_plan(
        &[family(graphics), family(QueueFlags::VIDEO_DECODE_KHR)],
        no_h264,
        true,
    )
    .expect_err("no H.264 decode");
    assert!(refused.contains("H.264 video decode"), "{refused}");
    let plan = super::video_plan(
        &[
            family(graphics),
            family(QueueFlags::VIDEO_DECODE_KHR),
            family(QueueFlags::VIDEO_ENCODE_KHR),
        ],
        every,
        true,
    )
    .expect("shares");
    assert_eq!((plan.decode_family, plan.encode_family), (1, Some(2)));
    assert_eq!(plan.encode_codecs, ["h264", "hevc"]);
    let no_h264 = |name: &std::ffi::CStr| name != ash::khr::video_encode_h264::NAME;
    let plan = super::video_plan(
        &[
            family(graphics),
            family(QueueFlags::VIDEO_DECODE_KHR),
            family(QueueFlags::VIDEO_ENCODE_KHR),
        ],
        no_h264,
        true,
    )
    .expect("shares");
    assert_eq!(plan.encode_codecs, ["hevc"]);
    let no_encode = |name: &std::ffi::CStr| name != ash::khr::video_maintenance1::NAME;
    let plan = super::video_plan(
        &[
            family(graphics),
            family(QueueFlags::VIDEO_DECODE_KHR),
            family(QueueFlags::VIDEO_ENCODE_KHR),
        ],
        no_encode,
        true,
    )
    .expect("decodes");
    assert_eq!(plan.encode_family, None);
    assert_eq!(plan.encode_codecs, [] as [&str; 0]);
}

fn candidate(
    index: usize,
    name: &str,
    kind: wgpu::DeviceType,
    encodes: bool,
) -> super::VulkanCandidate {
    super::VulkanCandidate {
        index,
        loader_index: Some(index),
        name: name.to_owned(),
        device_type: kind,
        shares: Ok(()),
        decode_codecs: vec!["h264"],
        encode_codecs: if encodes { vec!["h264"] } else { Vec::new() },
    }
}

#[test]
fn create_on_failure_moves_to_the_next_candidate() {
    use alpha2_gpu::{AdapterPolicy, ChoiceReason};
    let machine = || {
        vec![
            candidate(
                0,
                "NVIDIA GeForce RTX 4090",
                wgpu::DeviceType::DiscreteGpu,
                true,
            ),
            candidate(
                1,
                "AMD Radeon Graphics (RADV)",
                wgpu::DeviceType::IntegratedGpu,
                true,
            ),
            candidate(2, "llvmpipe", wgpu::DeviceType::Cpu, false),
        ]
    };
    let mut tried = Vec::new();
    let choice = super::choose_over(machine(), &AdapterPolicy::Auto, true, true, |index| {
        tried.push(index);
        if index == 0 {
            Err("out of device memory".to_owned())
        } else {
            Ok(index)
        }
    });
    assert_eq!(tried, [0, 1]);
    assert_eq!(choice.context, Some(1));
    assert_eq!(
        choice.report.chosen_record().map(|record| record.index),
        Some(1)
    );
    assert_eq!(choice.report.reason, ChoiceReason::MostGpuEncoders);
    assert!(
        choice.report.records[0]
            .decodes
            .as_ref()
            .is_err_and(|reason| reason.contains("out of device memory")),
        "{:?}",
        choice.report.records[0]
    );
    // A pin keeps its adapter, which then renders without a shared device.
    let choice = super::choose_over(
        machine(),
        &AdapterPolicy::Index(0),
        true,
        true,
        |_| -> Result<(), _> { Err("out of device memory".to_owned()) },
    );
    assert!(choice.context.is_none());
    assert_eq!(choice.report.reason, ChoiceReason::Pinned);
    assert!(
        choice
            .unavailable
            .as_deref()
            .is_some_and(|reason| reason.contains("out of device memory")),
        "{:?}",
        choice.unavailable
    );
    let mut none = machine();
    for candidate in &mut none {
        candidate.shares = Err("no video-decode queue".to_owned());
    }
    let choice = super::choose_over(none, &AdapterPolicy::Auto, true, true, |_| Ok(()));
    assert!(choice.context.is_none());
    assert_eq!(choice.report.reason, ChoiceReason::NoSharedDevice);
    assert_eq!(
        choice.report.chosen_record().map(|record| record.index),
        Some(0)
    );
    let choice = super::choose_over(
        machine(),
        &AdapterPolicy::Auto,
        false,
        false,
        |_| -> Result<(), String> { panic!("nothing wanted a shared device") },
    );
    assert!(choice.context.is_none() && choice.unavailable.is_none());
}

/// The shared device lists VP9 exactly when its adapter has `VK_KHR_video_decode_vp9` and its
/// feature.
#[test]
fn vp9_decode_is_listed_when_the_device_has_it() {
    let _device = in_process_device();
    let Some(context) = failure_tests::shared_context() else {
        return;
    };
    let candidates = super::vulkan_candidates().expect("candidates");
    let adapter = context.gpu().capabilities().adapter_name.clone();
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.name == adapter)
        .expect("the shared device's adapter is a candidate");
    let listed = context.decode_codecs().contains(&"vp9");
    assert!(
        !listed || candidate.decode_codecs.contains(&"vp9"),
        "{adapter}: vp9 listed without its extension"
    );
    if !listed {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::VulkanVideoVp9,
            "{adapter} does not decode VP9 through Vulkan Video (extension listed: {})",
            candidate.decode_codecs.contains(&"vp9")
        );
    }
}

#[test]
fn encode_copier_timeout_retains_its_entire_ownership_graph() {
    let output = failure_tests::child_output(
        std::process::Command::new(std::env::current_exe().expect("test executable")).args([
            "--exact",
            "vulkan::tests::encode_copier_timeout_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]),
        "encode_copier_timeout_child",
    );
    eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "run by encode_copier_timeout_retains_its_entire_ownership_graph"]
fn encode_copier_timeout_child() {
    use super::*;
    let Some(context) = failure_tests::shared_context() else {
        return;
    };
    let gpu = context.gpu();
    let (luma, chroma) = failure_tests::rendered_planes(&gpu, 64, 64);
    let mut frames = failure_tests::encode_frames(&context, 1);
    // A child process isolates the short timeout from concurrent tests.
    set_wait_timeout(std::time::Duration::from_millis(1));
    for timeout in [false, true] {
        let mut copier = VulkanEncodeCopier::new(&context).expect("copier");
        let probe = Arc::new(());
        let weak = Arc::downgrade(&probe);
        copier
            .retained
            .as_deref_mut()
            .expect("retained work")
            .lifetime_probe = Some(probe);
        // The encoder frame's fence cannot signal within 1 ms.
        let mut blocked = None;
        if timeout {
            let mut access = alpha2_ffmpeg_bridge::VulkanEncodeFrameAccess::begin(&mut frames[0])
                .expect("frame access");
            // SAFETY: deliberately breaks the contract: the copy waits on a value nothing
            // signals, and the frames are abandoned without another wait.
            let descriptor = unsafe { access.access_mut() }.frame_mut();
            let value = descriptor.semaphore_values[0] + 1000;
            descriptor.semaphore_values[0] = value;
            blocked = Some((descriptor.semaphores[0], value));
            copier
                .submit(&mut access, &luma, &chroma, (64, 64))
                .expect("the copy submits");
        }
        let work_ptr = std::ptr::from_mut(copier.retained.as_deref_mut().expect("retained"));
        let handle = copier.copier;
        let started = std::time::Instant::now();
        let result = copier.finish();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let Some((semaphore, value)) = blocked else {
            result.expect("finished");
            assert!(weak.upgrade().is_none(), "completed work must be released");
            continue;
        };
        assert_eq!(
            result.as_ref().err().and_then(BridgeError::gpu_fault),
            Some(alpha2_ffmpeg_bridge::GpuFault::Timeout),
            "{result:?}"
        );
        assert!(
            weak.upgrade().is_some(),
            "timeout must retain images and device"
        );
        // Let the copy run so the device ends idle, then release what the timeout path leaked.
        // SAFETY: the ownership probe confirmed the graph is live; `context` also holds this
        // device, and the semaphore is the frame's live timeline.
        unsafe {
            let device = gpu
                .device()
                .as_hal::<wgpu_hal::api::Vulkan>()
                .expect("Vulkan");
            device
                .raw_device()
                .signal_semaphore(
                    &vk::SemaphoreSignalInfo::default()
                        .semaphore(vk::Semaphore::from_raw(semaphore))
                        .value(value),
                )
                .expect("signal");
            device.raw_device().device_wait_idle().expect("idle");
            assert_eq!(
                alpha2_native_gpu_vulkan_encode_copier_destroy(handle, std::ptr::null_mut()),
                0
            );
            drop(Box::from_raw(work_ptr));
        }
        assert!(weak.upgrade().is_none(), "drained work can now be released");
    }
}

#[test]
fn a_decode_probe_that_times_out_says_so_and_frees_nothing_the_gpu_may_use() {
    // A timed-out probe must keep its pending fence and command pool alive and report a
    // timeout, not an FFmpeg code.
    let output = failure_tests::child_output(
        std::process::Command::new(std::env::current_exe().expect("test executable")).args([
            "--exact",
            "vulkan::tests::decode_probe_timeout_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]),
        "decode_probe_timeout_child",
    );
    eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "run by a_decode_probe_that_times_out_says_so_and_frees_nothing_the_gpu_may_use"]
fn decode_probe_timeout_child() {
    use super::*;
    let Some(context) = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideo,
        SharedVulkanContext::create().map_err(|error| format!("no Vulkan Video device ({error})"))
    ) else {
        return;
    };
    let mut frames = context.ffmpeg_device().hwframe_ctx_alloc();
    {
        let data = frames.data();
        data.format = rsmpeg::ffi::AV_PIX_FMT_VULKAN;
        data.sw_format = rsmpeg::ffi::AV_PIX_FMT_NV12;
        data.width = 64;
        data.height = 64;
        data.initial_pool_size = 0;
    }
    alpha2_ffmpeg_bridge::vulkan_frames_configure(
        &mut frames,
        alpha2_ffmpeg_bridge::VULKAN_ENCODE_INPUT_USAGE,
    )
    .expect("usage");
    frames.init().expect("frames context");
    let mut frame = rsmpeg::avutil::AVFrame::new();
    frames.get_buffer(&mut frame).expect("frame");
    let lease = VulkanFrameLease::new(frame);
    // The probe waits on a timeline value nothing has signalled, so its batch stays pending past
    // a short wait. A child process isolates the timeout from concurrent tests.
    let (semaphore, blocked) = {
        let mut guard = lease.lock_access().expect("frame access");
        // SAFETY: deliberately breaks the contract: the probe waits on a value the test signals
        // from the host before the frame is used again.
        let descriptor = unsafe { guard.access_mut() }.frame_mut();
        let semaphore = descriptor.semaphores[0];
        let blocked = descriptor.semaphore_values[0] + 1000;
        for index in 0..descriptor.images.len() {
            if descriptor.images[index] != 0 {
                descriptor.semaphore_values[index] = blocked;
            }
        }
        guard.commit();
        (semaphore, blocked)
    };
    set_wait_timeout(std::time::Duration::from_millis(1));
    // SAFETY: a counter read.
    let retained_before = unsafe { alpha2_native_gpu_vulkan_retained_helpers() };
    let started = std::time::Instant::now();
    let error = probe_vulkan_submission(&lease)
        .expect_err("the probe cannot finish before its wait is satisfied");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(
        error.gpu_fault(),
        Some(alpha2_ffmpeg_bridge::GpuFault::Timeout),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("GPU work did not complete within the wait timeout"),
        "{error}"
    );
    // SAFETY: a counter read.
    let retained_after = unsafe { alpha2_native_gpu_vulkan_retained_helpers() };
    assert_eq!(
        retained_after,
        retained_before + 1,
        "the probe must leave its pending fence and command pool alive"
    );
    // The pending batch still signals when it runs, so the frame must record that value, or the
    // next submission's signal would move the timeline backwards
    // (VUID-VkSubmitInfo-pSignalSemaphores-03242).
    let recorded = lease
        .lock_access()
        .expect("frame access")
        .access()
        .frame()
        .semaphore_values[0];
    // Let the pending batch run so the device ends idle.
    // SAFETY: the semaphore is the frame's live timeline, and `blocked` is above its value.
    let counter = unsafe {
        let device = context
            .gpu()
            .device()
            .as_hal::<wgpu_hal::api::Vulkan>()
            .expect("Vulkan");
        let device = device.raw_device();
        device
            .signal_semaphore(
                &vk::SemaphoreSignalInfo::default()
                    .semaphore(vk::Semaphore::from_raw(semaphore))
                    .value(blocked),
            )
            .expect("signal");
        device.device_wait_idle().expect("idle");
        device
            .get_semaphore_counter_value(vk::Semaphore::from_raw(semaphore))
            .expect("counter")
    };
    assert_eq!(
        (counter, recorded),
        (blocked + 1, blocked + 1),
        "the frame must record what the probe's submission signals: (timeline, recorded)"
    );
}

use std::path::{Path, PathBuf};

use super::*;

/// Held by each test that makes a shared device in this process while the device lives:
/// concurrent destruction and creation can deadlock the NVIDIA driver. The failure tests use
/// child processes instead.
fn in_process_device() -> std::sync::MutexGuard<'static, ()> {
    static DEVICE: Mutex<()> = Mutex::new(());
    DEVICE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn creates_one_device_for_wgpu_and_ffmpeg() {
    let _device = in_process_device();
    let Some(context) = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideo,
        SharedVulkanContext::create().map_err(|error| format!("no Vulkan Video device ({error})"))
    ) else {
        return;
    };
    assert!(context.decode_codecs().contains(&"h264"));
    assert_ne!(context.identity().device, 0);
}

#[test]
fn vulkan_frames_configure_refuses_a_frames_context_of_another_device_type() {
    use alpha2_ffmpeg_bridge::{vulkan_frames_configure, vulkan_frames_usage};
    use rsmpeg::ffi;
    let device = rsmpeg::avutil::AVHWDeviceContext::alloc(ffi::AV_HWDEVICE_TYPE_VULKAN);
    let mut frames = device.hwframe_ctx_alloc();
    vulkan_frames_configure(&mut frames, 0x1).expect("a Vulkan frames context");
    assert_eq!(vulkan_frames_usage(&frames) & 0x1, 0x1);
    // The pinned SDK has only Vulkan, so relabel the device type (all the check reads) and
    // restore it before the context is freed.
    let device_context = frames.data().device_ctx;
    // SAFETY: the frames context holds a reference to its live device.
    unsafe { (*device_context).type_ = ffi::AV_HWDEVICE_TYPE_CUDA };
    let refused = vulkan_frames_configure(&mut frames, 0x2);
    let usage = vulkan_frames_usage(&frames);
    // SAFETY: as above.
    unsafe { (*device_context).type_ = ffi::AV_HWDEVICE_TYPE_VULKAN };
    assert!(refused.is_err(), "a CUDA frames context must be refused");
    assert_eq!(usage, 0, "a CUDA frames context has no Vulkan usage");
}

/// The child-process body of
/// [`the_validation_layer_counts_as_loaded_exactly_when_the_loader_loads_it`].
#[test]
#[ignore = "run by the_validation_layer_counts_as_loaded_exactly_when_the_loader_loads_it"]
fn validation_layer_child() {
    let _turn = alpha2_gpu::serialize_acquisition();
    let instance = hal_instance().expect("Vulkan instance");
    // SAFETY: adapter enumeration does not require a surface.
    let adapters = unsafe { instance.enumerate_adapters(None) };
    let Some(exposed) = adapters.first() else {
        eprintln!("ALPHA2-LAYER none-adapter");
        return;
    };
    let shared = exposed.adapter.shared_instance();
    let layer =
        activated_validation_layer(shared.raw_instance(), exposed.adapter.raw_physical_device());
    // SAFETY: a global command with no handles.
    let loader = unsafe { shared.entry().try_enumerate_instance_version() }
        .ok()
        .flatten()
        .unwrap_or(vk::API_VERSION_1_0);
    eprintln!(
        "ALPHA2-LAYER loader={} layer={}",
        VulkanLayerVersion::from_packed(loader),
        layer.map_or_else(|| "none".to_owned(), |layer| layer.to_string())
    );
}

/// The validation layer counts as loaded exactly when the loader loads it, by any route.
/// `VK_INSTANCE_LAYERS` and wgpu's request work on every loader; the filter variables only from
/// 1.3.234, where they match case-insensitively, take four glob forms, enable nothing for
/// `~explicit~`, and can disable a layer something else enables.
#[test]
#[allow(clippy::too_many_lines)]
fn the_validation_layer_counts_as_loaded_exactly_when_the_loader_loads_it() {
    let run = |env: &[(&str, &str)]| {
        let mut command =
            std::process::Command::new(std::env::current_exe().expect("test executable"));
        command
            .args([
                "--exact",
                "vulkan::tests::validation_layer_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("WGPU_VALIDATION", "0");
        for name in [
            "VK_INSTANCE_LAYERS",
            "VK_LOADER_LAYERS_ENABLE",
            "VK_LOADER_LAYERS_DISABLE",
        ] {
            command.env_remove(name);
        }
        command.envs(env.iter().copied());
        let output = failure_tests::child_output(&mut command, "validation_layer_child");
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{env:?}:\n{stderr}");
        stderr
            .lines()
            .find_map(|line| line.strip_prefix("ALPHA2-LAYER "))
            .unwrap_or_else(|| panic!("{env:?}: no report:\n{stderr}"))
            .to_owned()
    };
    let report = |env: &[(&str, &str)]| -> Option<(VulkanLayerVersion, bool)> {
        let line = run(env);
        if line == "none-adapter" {
            return None;
        }
        let mut fields = line.split(' ').filter_map(|field| field.split_once('='));
        let (_, loader) = fields.next().expect("loader");
        let (_, layer) = fields.next().expect("layer");
        let mut parts = loader
            .split('.')
            .map(|part| part.parse::<u32>().expect("version"));
        let loader = VulkanLayerVersion {
            major: parts.next().expect("major"),
            minor: parts.next().expect("minor"),
            patch: parts.next().expect("patch"),
        };
        Some((loader, layer != "none"))
    };
    let requested = [("VK_INSTANCE_LAYERS", KHRONOS_VALIDATION)];
    let Some((loader, installed)) = report(&requested) else {
        alpha2_test_support::skip!(alpha2_test_support::Capability::Vulkan, "no Vulkan adapter");
        return;
    };
    if !installed {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::VulkanValidation,
            "no Khronos validation layer is installed"
        );
        return;
    }
    let filters = loader
        >= VulkanLayerVersion {
            major: 1,
            minor: 3,
            patch: 234,
        };
    let cases: [(&[(&str, &str)], bool); 9] = [
        (&[], false),
        (&[("WGPU_VALIDATION", "1")], true),
        (
            &[(
                "VK_INSTANCE_LAYERS",
                "VK_LAYER_MESA_overlay:VK_LAYER_KHRONOS_validation",
            )],
            true,
        ),
        (&[("VK_LOADER_LAYERS_ENABLE", "*Validation")], filters),
        (
            &[("VK_LOADER_LAYERS_ENABLE", "vk_layer_khronos_validation")],
            filters,
        ),
        (&[("VK_LOADER_LAYERS_ENABLE", "x,*khronos*")], filters),
        (&[("VK_LOADER_LAYERS_ENABLE", "~explicit~")], false),
        (
            &[("VK_LOADER_LAYERS_ENABLE", "VK_LAYER_*_validation")],
            false,
        ),
        (
            &[
                ("VK_INSTANCE_LAYERS", KHRONOS_VALIDATION),
                ("VK_LOADER_LAYERS_DISABLE", "*validation"),
            ],
            !filters,
        ),
    ];
    let wrong = cases
        .iter()
        .filter_map(|(env, loaded)| {
            let found = report(env).expect("an adapter").1;
            (found != *loaded).then(|| format!("{env:?}: loaded {found}, expected {loaded}"))
        })
        .collect::<Vec<_>>();
    assert!(wrong.is_empty(), "loader {loader}: {wrong:#?}");
}

#[test]
fn the_encode_extent_is_the_profile_and_granularity_h264_vulkan_opens_with() {
    use vk::native::{
        StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_BASELINE as BASELINE,
        StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH as HIGH,
        StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN as MAIN,
    };
    // FFmpeg keeps the last profile the device answers for, in its own order.
    assert_eq!(last_supported_profile(Some), Some(("high", HIGH)));
    assert_eq!(
        last_supported_profile(|idc| (idc != HIGH).then_some(idc)),
        Some(("main", MAIN))
    );
    assert_eq!(
        last_supported_profile(|idc| (idc == BASELINE).then_some(idc)),
        Some(("constrained_baseline", BASELINE))
    );
    assert_eq!(last_supported_profile(|_| None::<()>), None);
    // Mesa ANV's H.264 encoder: 16x16 picture access, 32x32 encode input (what FFmpeg aligns
    // to), so 1280x720 codes as 1280x736.
    let coded = (
        vk::Extent2D {
            width: 16,
            height: 16,
        },
        vk::Extent2D {
            width: 4096,
            height: 4096,
        },
    );
    let encode = vk::VideoEncodeCapabilitiesKHR {
        encode_input_picture_granularity: vk::Extent2D {
            width: 32,
            height: 32,
        },
        ..Default::default()
    };
    let extent = encode_extent(coded, &encode, (0, 0, 0));
    assert_eq!(extent.granularity, (32, 32));
    assert_eq!(extent.coded(1280, 720), (1280, 736));
}

#[test]
fn this_device_reports_the_h264_profile_ffmpeg_opens() {
    let _device = in_process_device();
    let Some(context) = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideo,
        SharedVulkanContext::create().map_err(|error| format!("no Vulkan Video device ({error})"))
    ) else {
        return;
    };
    let Some(extent) = context.encode_extent("h264") else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::VulkanVideoEncode,
            "no H.264 encode on this device"
        );
        return;
    };
    // Every Vulkan H.264 encode driver tested (NVIDIA, RADV) has High, which FFmpeg picks.
    assert_eq!(extent.profile, "high", "{extent:?}");
}

#[test]
fn hevc_encode_extents_are_read_from_the_device() {
    let _device = in_process_device();
    let Some(context) = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideo,
        SharedVulkanContext::create().map_err(|error| format!("no Vulkan Video device ({error})"))
    ) else {
        return;
    };
    let listed = context.encode_codecs().contains(&"hevc");
    let Some(extent) = context.encode_extent("hevc") else {
        assert!(!listed, "hevc is listed without its extents");
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::VulkanVideoEncodeHevc,
            "no HEVC encode on this device"
        );
        return;
    };
    assert!(listed, "HEVC extents on a device that does not list hevc");
    assert_eq!(extent.profile, "main", "{extent:?}");
    assert!(
        extent.minimum.0 <= extent.maximum.0 && extent.minimum.1 <= extent.maximum.1,
        "{extent:?}"
    );
    assert!(extent.accepts(1920, 1080), "{extent:?}");
    assert!(!extent.rate_control_modes.is_empty(), "{extent:?}");
}

#[test]
fn layer_versions_order_by_major_minor_patch() {
    let packaged = VulkanLayerVersion::from_packed(vk::make_api_version(0, 1, 3, 204));
    assert_eq!(packaged.to_string(), "1.3.204");
    assert!(packaged < VulkanLayerVersion::from_packed(vk::make_api_version(0, 1, 4, 0)));
}

/// The child-process body of [`creation_never_crashes_on_any_installed_driver`].
#[test]
#[ignore = "run by creation_never_crashes_on_any_installed_driver"]
fn shared_context_creation_child() {
    match SharedVulkanContext::create() {
        Ok(context) => eprintln!("created: {context:?}"),
        Err(error) => eprintln!("refused: {error}"),
    }
}

/// The Vulkan loader's driver manifest directories on Linux, in order
/// (`LoaderDriverInterface.md`): XDG config dirs, `/etc`, then XDG data dirs, each with
/// `vulkan/icd.d`. `var` reads the environment.
fn driver_manifest_directories(var: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    let home = set("HOME");
    let config_home =
        set("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|home| format!("{home}/.config")));
    let data_home =
        set("XDG_DATA_HOME").or_else(|| home.as_ref().map(|home| format!("{home}/.local/share")));
    let config_dirs = set("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".to_owned());
    let data_dirs =
        set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let mut directories = Vec::new();
    for base in config_home
        .into_iter()
        .chain(config_dirs.split(':').map(str::to_owned))
        .chain(["/etc".to_owned()])
        .chain(data_home)
        .chain(data_dirs.split(':').map(str::to_owned))
        .filter(|base| !base.is_empty())
    {
        let directory = Path::new(&base).join("vulkan/icd.d");
        if !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    directories
}

/// The environment that makes the loader load only `manifest`: `VK_DRIVER_FILES` (loader
/// 1.3.207+) and `VK_ICD_FILENAMES` (older) name it, and the variables that add or filter
/// drivers are cleared so the parent shell's pin cannot leak in.
fn one_driver_environment(manifest: &Path) -> Vec<(&'static str, Option<&Path>)> {
    vec![
        ("VK_DRIVER_FILES", Some(manifest)),
        ("VK_ICD_FILENAMES", Some(manifest)),
        ("VK_ADD_DRIVER_FILES", None),
        ("VK_LOADER_DRIVERS_SELECT", None),
        ("VK_LOADER_DRIVERS_DISABLE", None),
        ("ALPHA2_GPU_ADAPTER", None),
    ]
}

#[test]
fn each_driver_is_tried_where_the_loader_finds_it_and_alone() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    };
    let paths = |directories: Vec<PathBuf>| {
        directories
            .iter()
            .map(|directory| directory.display().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        paths(driver_manifest_directories(env(&[("HOME", "/home/a")]))),
        [
            "/home/a/.config/vulkan/icd.d",
            "/etc/xdg/vulkan/icd.d",
            "/etc/vulkan/icd.d",
            "/home/a/.local/share/vulkan/icd.d",
            "/usr/local/share/vulkan/icd.d",
            "/usr/share/vulkan/icd.d",
        ]
    );
    assert_eq!(
        paths(driver_manifest_directories(env(&[
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_CONFIG_DIRS", "/x:/etc"),
            ("XDG_DATA_HOME", "/d"),
            ("XDG_DATA_DIRS", "/usr/share:/opt/share"),
        ]))),
        [
            "/c/vulkan/icd.d",
            "/x/vulkan/icd.d",
            "/etc/vulkan/icd.d",
            "/d/vulkan/icd.d",
            "/usr/share/vulkan/icd.d",
            "/opt/share/vulkan/icd.d",
        ]
    );
    let manifest = Path::new("/usr/share/vulkan/icd.d/lvp_icd.x86_64.json");
    let forced = one_driver_environment(manifest);
    for name in ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"] {
        assert!(forced.contains(&(name, Some(manifest))), "{name}");
    }
    for name in [
        "VK_ADD_DRIVER_FILES",
        "VK_LOADER_DRIVERS_SELECT",
        "VK_LOADER_DRIVERS_DISABLE",
    ] {
        assert!(forced.contains(&(name, None)), "{name} is cleared");
    }
}

/// Creation succeeds or refuses on every installed Vulkan driver, including ones without Vulkan
/// Video that `auto` must fall back from. Each driver runs in its own process so a crash fails
/// the test instead of the harness.
#[test]
fn creation_never_crashes_on_any_installed_driver() {
    let mut manifests = driver_manifest_directories(|name| std::env::var(name).ok())
        .into_iter()
        .filter_map(|directory| std::fs::read_dir(directory).ok())
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect::<Vec<_>>();
    manifests.sort();
    if manifests.is_empty() {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::Vulkan,
            "the Vulkan loader finds no driver manifest here"
        );
        return;
    }
    let executable = std::env::current_exe().expect("test executable");
    for manifest in manifests {
        let mut child = std::process::Command::new(&executable);
        child.args([
            "--exact",
            "vulkan::tests::shared_context_creation_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]);
        for (name, value) in one_driver_environment(&manifest) {
            match value {
                Some(value) => child.env(name, value),
                None => child.env_remove(name),
            };
        }
        let output = failure_tests::child_output(&mut child, "shared_context_creation_child");
        assert!(
            output.status.success(),
            "shared Vulkan context creation on {} ended with {}:\n{}",
            manifest.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn an_encode_copy_larger_than_its_planes_or_frame_is_refused() {
    let extent = |width, height| wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let frame = alpha2_ffmpeg_bridge::VulkanFrameDescriptor {
        coded_width: 64,
        coded_height: 64,
        ..Default::default()
    };
    let check = |size, luma, chroma| super::check_encode_copy_size(size, luma, chroma, &frame);
    let (luma, chroma) = (extent(64, 64), extent(32, 32));
    assert!(check((64, 64), luma, chroma).is_ok());
    assert!(check((32, 16), luma, chroma).is_ok());
    for size in [(64, 66), (66, 64), (63, 64), (64, 63), (0, 64)] {
        assert!(check(size, luma, chroma).is_err(), "{size:?}");
    }
    assert!(check((64, 64), luma, extent(32, 31)).is_err());
    assert!(check((96, 96), extent(96, 96), extent(48, 48)).is_err());
}

#[test]
fn an_encode_copy_one_row_too_tall_fails_before_it_is_recorded() {
    use super::*;
    let _device = in_process_device();
    let Some(context) = failure_tests::shared_context() else {
        return;
    };
    let gpu = context.gpu();
    let (luma, chroma) = failure_tests::rendered_planes(&gpu, 64, 64);
    let mut frames = failure_tests::encode_frames(&context, 1);
    let mut copier = VulkanEncodeCopier::new(&context).expect("copier");
    let mut access =
        alpha2_ffmpeg_bridge::VulkanEncodeFrameAccess::begin(&mut frames[0]).expect("access");
    let error = copier
        .submit(&mut access, &luma, &chroma, (64, 66))
        .expect_err("two rows past the textures");
    assert!(
        matches!(error, BridgeError::InvalidInput(_)),
        "refused before any Vulkan call: {error:?}"
    );
    copier
        .submit(&mut access, &luma, &chroma, (64, 64))
        .expect("the planes' own size");
    drop(access);
    copier.finish().expect("finished");
}

#[test]
fn a_video_family_above_the_queue_lock_table_is_not_shared() {
    use ash::vk::QueueFlags;
    let graphics = QueueFlags::GRAPHICS | QueueFlags::COMPUTE | QueueFlags::TRANSFER;
    let every = |_: &std::ffi::CStr| true;
    let table = usize::try_from(crate::interop::ALPHA2_MAX_QUEUE_FAMILIES).expect("count");
    // Graphics at 0, transfer-only fillers, then `flags` at `index`.
    let with_family_at = |index: usize, flags: QueueFlags| {
        let mut families = vec![family(graphics)];
        families.resize(index, family(QueueFlags::TRANSFER));
        families.push(family(flags));
        families
    };
    let plan = super::video_plan(
        &with_family_at(table - 1, QueueFlags::VIDEO_DECODE_KHR),
        every,
        true,
    )
    .expect("the last lockable family shares");
    assert_eq!(plan.decode_family as usize, table - 1);
    let refused = super::video_plan(
        &with_family_at(table, QueueFlags::VIDEO_DECODE_KHR),
        every,
        true,
    )
    .expect_err("a decode family without a lock");
    assert!(refused.contains("queue lock table"), "{refused}");

    let mut families = with_family_at(table, QueueFlags::VIDEO_ENCODE_KHR);
    families[1] = family(QueueFlags::VIDEO_DECODE_KHR);
    let plan = super::video_plan(&families, every, true).expect("decodes");
    assert_eq!((plan.decode_family, plan.encode_family), (1, None));
    assert_eq!(plan.encode_codecs, [] as [&str; 0]);
}

#[test]
fn a_device_without_video_maintenance1_or_the_vp9_feature_drops_encode_or_vp9() {
    use ash::vk::QueueFlags;
    let graphics = QueueFlags::GRAPHICS | QueueFlags::COMPUTE | QueueFlags::TRANSFER;
    let every = |_: &std::ffi::CStr| true;
    let full = super::video_plan(
        &[
            family(graphics),
            family(QueueFlags::VIDEO_DECODE_KHR),
            family(QueueFlags::VIDEO_ENCODE_KHR),
        ],
        every,
        true,
    )
    .expect("shares");
    assert!(full.encode_family.is_some() && full.decode_codecs.contains(&"vp9"));
    let all = super::FfmpegDeviceFeatures {
        synchronization2: true,
        sampler_ycbcr_conversion: true,
        video_maintenance1: true,
        video_decode_vp9: true,
    };
    let mut plan = full.clone();
    plan.restrict_to(all);
    assert_eq!(plan, full);

    let mut plan = full.clone();
    plan.restrict_to(super::FfmpegDeviceFeatures {
        video_maintenance1: false,
        ..all
    });
    assert_eq!(plan.encode_family, None);
    assert_eq!(plan.encode_codecs, [] as [&str; 0]);
    assert!(
        !plan.video_extensions.iter().any(|extension| extension
            .to_bytes()
            .starts_with(b"VK_KHR_video_encode")
            || *extension == ash::khr::video_maintenance1::NAME),
        "{:?}",
        plan.video_extensions
    );
    assert_eq!(plan.decode_codecs, full.decode_codecs);

    let mut plan = full.clone();
    plan.restrict_to(super::FfmpegDeviceFeatures {
        video_decode_vp9: false,
        ..all
    });
    assert!(!plan.decode_codecs.contains(&"vp9"));
    assert_eq!(plan.encode_family, full.encode_family);
}
