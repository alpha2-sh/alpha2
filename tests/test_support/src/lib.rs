//! The test capability contract shared by every Rust test suite.
//!
//! A test that cannot run here reports the missing capability through [`skip!`] or
//! [`available!`]. If `ALPHA2_REQUIRE` (comma list of names from `tests/capabilities.json`) names
//! it, the skip fails instead. Other skips are printed and, if `ALPHA2_SKIP_LOG` is an absolute
//! path, appended there as JSON lines. Tests that never apply to an OS stay `#[cfg]`-gated.

#![forbid(unsafe_code)]

pub mod extract;
mod files;
pub mod media;
pub mod mp4;
mod own_process;
pub mod plugins;

pub use files::{FailsOnce, ScratchDir, corpus, scratch_dir, tests_dir};
pub use own_process::in_own_process;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// A machine capability a test can need, as listed in `tests/capabilities.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// A Vulkan driver the loader finds.
    Vulkan,
    /// Vulkan Video decode on the shared device.
    VulkanVideo,
    /// Vulkan Video H.264 encode on the shared device.
    VulkanVideoEncode,
    /// Vulkan Video VP9 decode on the shared device.
    VulkanVideoVp9,
    /// Vulkan Video HEVC encode on the shared device.
    VulkanVideoEncodeHevc,
    /// The Khronos validation layer, 1.4 or newer.
    VulkanValidation,
    /// A Khronos validation layer older than 1.4.
    OldVulkanValidationLayer,
    /// `FFmpeg` moves Vulkan frames with a queue transfer, which advances their timeline semaphores.
    VulkanQueueTransfer,
    /// D3D12VA decode on the renderer's D3D12 device.
    D3d12Video,
    /// D3D12VA H.264 encode on an accepted adapter.
    D3d12Encode,
    /// The D3D12 debug layer (the Graphics Tools optional feature).
    D3d12DebugLayer,
    /// A Metal device shared with `VideoToolbox`.
    Metal,
    /// `VideoToolbox` hardware H.264 decode.
    Videotoolbox,
    /// `VideoToolbox` hardware H.264 encode.
    VideotoolboxEncode,
    /// A GPU-resident H.264 output path.
    GpuResident,
    /// Decoded hardware surfaces imported by a GPU-resident host.
    HardwareDecodeImport,
    /// NVIDIA NVENC encode.
    Nvenc,
    /// Media Foundation encode.
    MediaFoundation,
    /// DXC as the test device's DX12 shader compiler.
    Dxc,
    /// A hardware H.264 encoder ranked first.
    HardwareH264Encode,
    /// The `OpenH264` runtime.
    Openh264,
    /// The pinned `ffmpeg` and `ffprobe` executables (`ALPHA2_FFMPEG`, `ALPHA2_FFPROBE`).
    FfmpegTools,
    /// A GPU that is not a software rasterizer.
    HardwareGpu,
    /// A GPU that presents to the platform's native windows (an app's surface or layer).
    WindowPresent,
    /// An audio output device this process may open, which a preview's sound plays on.
    AudioOutput,
    /// A VP9 or AV1 video encoder, which `WebM` output needs.
    WebmEncode,
    /// A hardware decoder for the codec of the stream under test.
    HardwareVideoDecode,
    /// A C compiler that builds shared libraries.
    CCompiler,
    /// Two or more GPU adapters.
    MultiAdapter,
    /// A software GPU adapter the host can pin (lavapipe, WARP).
    SoftwareAdapter,
    /// 16-bit normalized textures on the test device.
    Unorm16,
    /// Blending into 16-bit float targets on the test device.
    HalfFloatBlend,
    /// GPU timestamp queries on the test device.
    TimestampQuery,
    /// A GPU stall the render stall calibration can measure.
    MeasurableGpuStall,
    /// A completion the device reports while a wait on it blocks.
    ExactGpuCompletion,
    /// The packaged wasm builds.
    Wasm,
    /// The browser a harness was asked for.
    Browser,
    /// A Python that imports alpha2.
    Python,
    /// The test hooks of a debug build of the Python native module.
    NativeTestHooks,
    /// A built alpha2-host.
    Host,
    /// A host that renders on the GPU.
    GpuRenderer,
    /// A host built with the `test-hooks` feature, whose fault-injection variables take effect.
    HostTestHooks,
    /// H.264 output from the host.
    H264,
    /// `WebGPU` in the browser.
    Webgpu,
    /// A hardware WebGPU adapter in the browser.
    HardwareWebgpu,
    /// The engine's `WebGL2` backend.
    Webgl2,
    /// Presenting a `WebGPU` canvas.
    WebgpuPresent,
    /// Importing a `VideoFrame` into `WebGPU`.
    WebgpuVideoImport,
    /// Capturing what a page presents.
    PresentationCapture,
    /// A browser GPU process that lasts the whole page.
    BrowserGpuProcess,
    /// Freezing a page and letting it run again.
    PageFreeze,
    /// `WebCodecs` audio.
    WebcodecsAudio,
    /// `WebCodecs` video encode.
    WebcodecsVideo,
    /// AAC encode in the browser.
    AacEncode,
    /// AC-3 and E-AC-3 decode in the browser.
    Ac3Decode,
    /// An `AudioContext` render quantum of the asked size.
    AudioRenderQuantum,
    /// An `AudioContext` output timestamp on the common origin.
    AudioOutputTimestamp,
    /// An `AudioContext` that starts without a user gesture.
    AudioAutostart,
    /// Decoded `VideoFrame`s in 8-bit 4:2:0.
    YuvVideoFrames,
    /// A `WebCodecs` decoder that hands out the stream's own planes.
    StreamPlanes,
    /// `WebCodecs` video encode at 10 bits.
    WebcodecsTenBitEncode,
    /// `WebCodecs` video encode wider than 8K.
    WebcodecsLargeEncode,
    /// `WebCodecs` HEVC decode.
    HevcDecode,
    /// `VideoFrame`s that keep the color space they are made with.
    VideoFrameColor,
    /// Writable OPFS file streams on a page.
    OpfsWritable,
    /// Android hardware decoder buffers imported into the renderer's Vulkan device.
    AhbImport,
    /// A `MediaCodec` HEVC encoder that takes 8-bit 3840x2160 and 10-bit input.
    MediacodecEncodeHevc,
    /// A `MediaCodec` VP9 encoder.
    MediacodecEncodeVp9,
    /// A `MediaCodec` AV1 encoder.
    MediacodecEncodeAv1,
    /// A media file outside the corpus that an environment variable names.
    SampleMedia,
    /// The first-party wasm plugins packed in the directory `ALPHA2_PLUGINS_DIR` names.
    PackedPlugins,
}

impl Capability {
    /// Every capability, in the order of `tests/capabilities.json`.
    pub const ALL: &'static [Capability] = &[
        Self::Vulkan,
        Self::VulkanVideo,
        Self::VulkanVideoEncode,
        Self::VulkanVideoVp9,
        Self::VulkanVideoEncodeHevc,
        Self::VulkanValidation,
        Self::OldVulkanValidationLayer,
        Self::VulkanQueueTransfer,
        Self::D3d12Video,
        Self::D3d12Encode,
        Self::D3d12DebugLayer,
        Self::Metal,
        Self::Videotoolbox,
        Self::VideotoolboxEncode,
        Self::GpuResident,
        Self::HardwareDecodeImport,
        Self::Nvenc,
        Self::MediaFoundation,
        Self::Dxc,
        Self::HardwareH264Encode,
        Self::Openh264,
        Self::FfmpegTools,
        Self::HardwareGpu,
        Self::WindowPresent,
        Self::AudioOutput,
        Self::WebmEncode,
        Self::HardwareVideoDecode,
        Self::CCompiler,
        Self::MultiAdapter,
        Self::SoftwareAdapter,
        Self::Unorm16,
        Self::HalfFloatBlend,
        Self::TimestampQuery,
        Self::MeasurableGpuStall,
        Self::ExactGpuCompletion,
        Self::Wasm,
        Self::Browser,
        Self::Python,
        Self::NativeTestHooks,
        Self::Host,
        Self::GpuRenderer,
        Self::HostTestHooks,
        Self::H264,
        Self::Webgpu,
        Self::HardwareWebgpu,
        Self::Webgl2,
        Self::WebgpuPresent,
        Self::WebgpuVideoImport,
        Self::PresentationCapture,
        Self::BrowserGpuProcess,
        Self::PageFreeze,
        Self::WebcodecsAudio,
        Self::WebcodecsVideo,
        Self::AacEncode,
        Self::Ac3Decode,
        Self::AudioRenderQuantum,
        Self::AudioOutputTimestamp,
        Self::AudioAutostart,
        Self::YuvVideoFrames,
        Self::StreamPlanes,
        Self::WebcodecsTenBitEncode,
        Self::WebcodecsLargeEncode,
        Self::HevcDecode,
        Self::VideoFrameColor,
        Self::OpfsWritable,
        Self::AhbImport,
        Self::MediacodecEncodeHevc,
        Self::MediacodecEncodeVp9,
        Self::MediacodecEncodeAv1,
        Self::SampleMedia,
        Self::PackedPlugins,
    ];

    /// The capability's name in `ALPHA2_REQUIRE` and the skip log.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vulkan => "vulkan",
            Self::VulkanVideo => "vulkan-video",
            Self::VulkanVideoEncode => "vulkan-video-encode",
            Self::VulkanVideoVp9 => "vulkan-video-vp9",
            Self::VulkanVideoEncodeHevc => "vulkan-video-encode-hevc",
            Self::VulkanValidation => "vulkan-validation",
            Self::OldVulkanValidationLayer => "old-vulkan-validation-layer",
            Self::VulkanQueueTransfer => "vulkan-queue-transfer",
            Self::D3d12Video => "d3d12-video",
            Self::D3d12Encode => "d3d12-encode",
            Self::D3d12DebugLayer => "d3d12-debug-layer",
            Self::Metal => "metal",
            Self::Videotoolbox => "videotoolbox",
            Self::VideotoolboxEncode => "videotoolbox-encode",
            Self::GpuResident => "gpu-resident",
            Self::HardwareDecodeImport => "hardware-decode-import",
            Self::Nvenc => "nvenc",
            Self::MediaFoundation => "media-foundation",
            Self::Dxc => "dxc",
            Self::HardwareH264Encode => "hardware-h264-encode",
            Self::Openh264 => "openh264",
            Self::FfmpegTools => "ffmpeg-tools",
            Self::HardwareGpu => "hardware-gpu",
            Self::WindowPresent => "window-present",
            Self::AudioOutput => "audio-output",
            Self::WebmEncode => "webm-encode",
            Self::HardwareVideoDecode => "hardware-video-decode",
            Self::CCompiler => "c-compiler",
            Self::MultiAdapter => "multi-adapter",
            Self::SoftwareAdapter => "software-adapter",
            Self::Unorm16 => "unorm16",
            Self::HalfFloatBlend => "half-float-blend",
            Self::TimestampQuery => "timestamp-query",
            Self::MeasurableGpuStall => "measurable-gpu-stall",
            Self::ExactGpuCompletion => "exact-gpu-completion",
            Self::Wasm => "wasm",
            Self::Browser => "browser",
            Self::Python => "python",
            Self::NativeTestHooks => "native-test-hooks",
            Self::Host => "host",
            Self::GpuRenderer => "gpu-renderer",
            Self::HostTestHooks => "host-test-hooks",
            Self::H264 => "h264",
            Self::Webgpu => "webgpu",
            Self::HardwareWebgpu => "hardware-webgpu",
            Self::Webgl2 => "webgl2",
            Self::WebgpuPresent => "webgpu-present",
            Self::WebgpuVideoImport => "webgpu-video-import",
            Self::PresentationCapture => "presentation-capture",
            Self::BrowserGpuProcess => "browser-gpu-process",
            Self::PageFreeze => "page-freeze",
            Self::WebcodecsAudio => "webcodecs-audio",
            Self::WebcodecsVideo => "webcodecs-video",
            Self::AacEncode => "aac-encode",
            Self::Ac3Decode => "ac3-decode",
            Self::AudioRenderQuantum => "audio-render-quantum",
            Self::AudioOutputTimestamp => "audio-output-timestamp",
            Self::AudioAutostart => "audio-autostart",
            Self::YuvVideoFrames => "yuv-video-frames",
            Self::StreamPlanes => "stream-planes",
            Self::WebcodecsTenBitEncode => "webcodecs-ten-bit-encode",
            Self::WebcodecsLargeEncode => "webcodecs-large-encode",
            Self::HevcDecode => "hevc-decode",
            Self::VideoFrameColor => "video-frame-color",
            Self::OpfsWritable => "opfs-writable",
            Self::AhbImport => "ahb-import",
            Self::MediacodecEncodeHevc => "mediacodec-encode-hevc",
            Self::MediacodecEncodeVp9 => "mediacodec-encode-vp9",
            Self::MediacodecEncodeAv1 => "mediacodec-encode-av1",
            Self::SampleMedia => "sample-media",
            Self::PackedPlugins => "packed-plugins",
        }
    }

    /// The capability named `name`, if it is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|capability| capability.name() == name)
    }
}

impl std::fmt::Display for Capability {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

/// Parses an `ALPHA2_REQUIRE` comma list, ignoring empty entries.
///
/// # Errors
/// An unknown name, with the list of known ones.
pub fn parse_required(value: &str) -> Result<BTreeSet<Capability>, String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            Capability::from_name(name).ok_or_else(|| {
                format!(
                    "ALPHA2_REQUIRE names an unknown capability {name:?}; known: {}",
                    Capability::ALL
                        .iter()
                        .map(|capability| capability.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
        })
        .collect()
}

fn required_set() -> &'static BTreeSet<Capability> {
    static REQUIRED: OnceLock<BTreeSet<Capability>> = OnceLock::new();
    REQUIRED.get_or_init(|| {
        let value = std::env::var("ALPHA2_REQUIRE").unwrap_or_default();
        parse_required(&value).unwrap_or_else(|error| panic!("{error}"))
    })
}

/// A reason to distrust hardware video when running in a VM, whose paravirtual video engines
/// advertise codecs they intermittently fail to decode. Only detected on macOS.
#[must_use]
pub fn virtual_machine() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        static GUEST: OnceLock<bool> = OnceLock::new();
        let guest = *GUEST.get_or_init(|| {
            std::process::Command::new("sysctl")
                .args(["-n", "kern.hv_vmm_present"])
                .output()
                .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "1")
        });
        if guest {
            return Some(
                "this Mac is a virtual machine (kern.hv_vmm_present), whose paravirtual \
                 VideoToolbox fails decodes it lists",
            );
        }
    }
    None
}

/// Whether `ALPHA2_REQUIRE` names `capability`.
///
/// # Panics
/// When `ALPHA2_REQUIRE` names an unknown capability.
#[must_use]
pub fn required(capability: Capability) -> bool {
    required_set().contains(&capability)
}

/// One skip log line.
#[must_use]
pub fn skip_record(suite: &str, test: &str, capability: Capability, reason: &str) -> String {
    let mut line = serde_json::json!({
        "lang": "rust",
        "suite": suite,
        "test": test,
        "capability": capability.name(),
        "reason": reason,
        "pid": std::process::id(),
    })
    .to_string();
    line.push('\n');
    line
}

/// Appends one record with a single append-mode write, so records from several processes never
/// interleave.
///
/// # Panics
/// For a relative path (cargo runs each test binary in its own crate directory) or when the log
/// cannot be written.
pub fn append_record(path: &Path, line: &str) {
    // Threads of one test binary write one at a time.
    static WRITING: Mutex<()> = Mutex::new(());
    assert!(
        path.is_absolute(),
        "ALPHA2_SKIP_LOG must be absolute: cargo runs each test binary in its crate directory ({})",
        path.display()
    );
    let _writing = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("cannot create {}: {error}", parent.display()));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .unwrap_or_else(|error| panic!("cannot append to {}: {error}", path.display()));
}

/// The libtest thread name (the test path), or `module` off the test thread.
fn current_test(module: &str) -> String {
    match std::thread::current().name() {
        Some(name) if name.contains("::") => name.to_owned(),
        _ => module.to_owned(),
    }
}

/// Records that `capability` is missing; prefer [`skip!`], which fills in suite and module.
///
/// # Panics
/// When the capability is required, or the skip log cannot be written.
pub fn skip_at(suite: &str, module: &str, capability: Capability, reason: std::fmt::Arguments<'_>) {
    let reason = reason.to_string();
    assert!(
        !required(capability),
        "{capability} is required (ALPHA2_REQUIRE): {reason}"
    );
    eprintln!("skipped [{capability}]: {reason}");
    if let Some(path) = std::env::var_os("ALPHA2_SKIP_LOG") {
        let test = current_test(module);
        append_record(
            Path::new(&path),
            &skip_record(suite, &test, capability, &reason),
        );
    }
}

/// Records that `$capability` is missing, with a `format!` reason. The caller returns after it.
#[macro_export]
macro_rules! skip {
    ($capability:expr, $($reason:tt)+) => {
        $crate::skip_at(
            env!("CARGO_PKG_NAME"),
            module_path!(),
            $capability,
            format_args!($($reason)+),
        )
    };
}

/// `Some(value)` for `Ok(value)`; for `Err(error)`, [`skip!`] with the error and `None`.
#[macro_export]
macro_rules! available {
    ($capability:expr, $made:expr) => {
        match $made {
            Ok(value) => Some(value),
            Err(error) => {
                $crate::skip!($capability, "{error}");
                None
            }
        }
    };
}

/// Fails unless `output`, a test binary run on one test path, ran that one test and passed.
///
/// # Panics
/// With "`what` failed" on a failed status, and "`what` did not run" when the run succeeded
/// without reporting exactly one passed test (an `--exact` path that matches nothing).
pub fn assert_child_ran(output: &std::process::Output, what: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{what} failed ({}):\n{stdout}\n{stderr}",
        output.status
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "{what} did not run:\n{stdout}\n{stderr}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit_status(code: u8) -> std::process::ExitStatus {
        #[cfg(unix)]
        {
            // POSIX wait status: the exit code is its second byte.
            std::os::unix::process::ExitStatusExt::from_raw(i32::from(code) << 8)
        }
        #[cfg(windows)]
        {
            std::os::windows::process::ExitStatusExt::from_raw(u32::from(code))
        }
    }

    fn child_output(success: bool, stdout: &str) -> std::process::Output {
        std::process::Output {
            status: exit_status(u8::from(!success)),
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    #[test]
    #[should_panic(expected = "the child did not run")]
    fn a_child_that_ran_no_test_did_not_run() {
        assert_child_ran(
            &child_output(
                true,
                "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.00s\n",
            ),
            "the child",
        );
    }

    #[test]
    #[should_panic(expected = "the child did not run")]
    fn a_child_that_ran_many_tests_did_not_run_one() {
        assert_child_ran(
            &child_output(
                true,
                "test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
            ),
            "the child",
        );
    }

    #[test]
    #[should_panic(expected = "the child failed")]
    fn a_failed_child_failed() {
        assert_child_ran(
            &child_output(false, "test result: FAILED. 0 passed; 1 failed;\n"),
            "the child",
        );
    }

    #[test]
    fn a_child_that_passed_one_test_ran() {
        assert_child_ran(
            &child_output(
                true,
                "running 1 test\ntest a::b ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s\n",
            ),
            "the child",
        );
    }

    #[test]
    fn the_enum_names_every_capability_in_the_json() {
        let listed: serde_json::Value =
            serde_json::from_str(include_str!("../../capabilities.json")).expect("valid JSON");
        let names: BTreeSet<&str> = listed
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        let ours: BTreeSet<&str> = Capability::ALL
            .iter()
            .map(|capability| capability.name())
            .collect();
        assert_eq!(
            ours, names,
            "Capability and tests/capabilities.json disagree"
        );
        for (name, entry) in listed.as_object().expect("an object") {
            assert!(
                name.bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
                "{name} is not lowercase ASCII"
            );
            for field in ["description", "probe"] {
                assert!(
                    entry[field].as_str().is_some_and(|text| !text.is_empty()),
                    "{name}.{field}"
                );
            }
        }
    }

    #[test]
    fn an_unknown_required_name_is_refused() {
        assert_eq!(
            parse_required(" vulkan , ,gpu-resident,").expect("known names"),
            BTreeSet::from([Capability::Vulkan, Capability::GpuResident])
        );
        let error = parse_required("vulkan,vulkan-vidoe").expect_err("a typo");
        assert!(error.contains("\"vulkan-vidoe\""), "{error}");
        assert!(error.contains("vulkan-video"), "{error}");
        assert_eq!(parse_required("").expect("empty"), BTreeSet::new());
    }

    #[test]
    fn a_record_is_one_json_line_with_every_field() {
        let line = skip_record(
            "alpha2-host",
            "tests::a::b",
            Capability::GpuResident,
            "no \"path\"",
        );
        assert!(line.ends_with('\n') && !line.trim_end().contains('\n'));
        let record: serde_json::Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!(record["lang"], "rust");
        assert_eq!(record["suite"], "alpha2-host");
        assert_eq!(record["test"], "tests::a::b");
        assert_eq!(record["capability"], "gpu-resident");
        assert_eq!(record["reason"], "no \"path\"");
        assert_eq!(record["pid"], std::process::id());
    }

    #[test]
    fn records_from_many_threads_are_whole_lines() {
        let path =
            std::env::temp_dir().join(format!("alpha2-skip-log-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::thread::scope(|scope| {
            for thread in 0..16 {
                let path = &path;
                scope.spawn(move || {
                    for record in 0..200 {
                        let reason = format!("thread {thread} record {record} {}", "x".repeat(100));
                        append_record(
                            path,
                            &skip_record("suite", "test", Capability::Wasm, &reason),
                        );
                    }
                });
            }
        });
        let text = std::fs::read_to_string(&path).expect("log");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 16 * 200);
        for line in lines {
            let record: serde_json::Value = serde_json::from_str(line).expect("a whole line");
            assert_eq!(record["capability"], "wasm");
        }
        std::fs::remove_file(&path).expect("clean up");
    }

    #[test]
    #[should_panic(expected = "must be absolute")]
    fn a_relative_log_path_is_refused() {
        append_record(Path::new("skip-log.jsonl"), "{}\n");
    }
}
