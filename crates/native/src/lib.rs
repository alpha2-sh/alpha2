//! Native `FFmpeg` 8 media adapter.
//!
//! rsmpeg and `FFmpeg` types stay private; callers see only `alpha2-media` contracts. Timeline
//! audio mixing needs the `timeline` feature, the only part that links the engine.

// Diagnostics go through `alpha2_os::diagnostic!` so a closed stderr cannot panic the process.
#![cfg_attr(not(test), warn(clippy::print_stderr))]

mod alpha;
mod audio_backend;
mod audio_decoder;
pub use audio_decoder::NativeAudioDecoder;
mod audio_encode;
mod audio_input;
pub use audio_input::AudioStreamConfig;
mod bitstream;
mod capabilities;
mod continuity;
mod convert;
mod decode;
mod recovery;
pub use alpha2_host_media::recovery::{
    ConcealedAudioGap, CorruptPacket, DECODE_WORK_LIMIT, DecodeDiagnostic, DecodeDiagnosticCounts,
    DecodeDiagnostics, DecodePolicy, DecodeProgressWatch, DroppedAudioOverlap, VideoRecoveryGap,
    watch_decode_progress,
};
mod encode;
mod expected_pictures;
mod facts;
pub use facts::{FileFacts, file_facts};
mod matte_encode;
mod mux;
mod open_recipe;
mod partial;
pub use alpha2_host_media::partial::{
    ExistingOutput, OutputTarget, PARTIAL_OUTPUT_IN_USE, PartialOutput, PublishReport, SeekNeed,
    picture_output_path, remove_stale_partial_output, write_png, write_whole,
};
pub use alpha2_os::PublishMethod;
mod passthrough;
mod picture_edits;
mod picture_times;
pub use passthrough::{
    AudioBlockFeed, CopyAudio, CopyError, PacketCopy, PacketCopyAudio, PacketCopyPlan,
    PacketCopyPlanner, PacketCopyReport, PacketCopyRequest, PlanError, check_yuv_transcode,
    copy_packets, plan_packet_copy, same_chroma_siting,
};
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
mod hwdecode;
#[cfg(feature = "hwencode")]
mod hwencode;
mod openh264;
pub use openh264::{
    OPENH264_ENCODER_NAME, OPENH264_INSTALL_COMMAND, OPENH264_NOTICE, OPENH264_VERSION,
    OpenH264Library, OpenH264Provider, OpenH264Status, openh264_status,
};
mod proxy;
pub use proxy::{ProxyAudioStream, ProxyMux, ProxyMuxReport, ProxyOriginal, ProxySound, mux_proxy};
mod rate_control;
pub use alpha2_host_media::rate_control::{AppliedRateControl, RateControlMechanism};
mod sound_parts;
mod sound_scan;
#[cfg(test)]
mod tests;
pub use alpha2_host_media::{
    FrameScore, THUMBNAIL_LUMA_RANGE, choose_thumbnail, downscale_frame, resize_rgba, score_frame,
};
mod video_backend;
mod video_encode;
mod video_frame;
mod vt_sei;
#[cfg(all(target_os = "windows", feature = "hwdevice"))]
pub use alpha2_ffmpeg_bridge::D3D12FrameLease;
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
pub use alpha2_ffmpeg_bridge::VideoToolboxFrameLease;
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub use alpha2_ffmpeg_bridge::VulkanFrameLease;
pub use alpha2_ffmpeg_bridge::Yuv420pFrameBuffer;
pub use alpha2_host_media::encode_watch::{EncodeCallWatch, watch_encode_calls};
#[cfg(feature = "cpal-host")]
pub use alpha2_host_media::{CpalHostError, CpalOutputHost, RealtimeAudioSource};
pub use alpha2_host_media::{
    DecodedAudioSources, HostAudioConfig, HostSampleFormat, negotiate_output_config,
};
#[cfg(feature = "timeline")]
pub use alpha2_host_pipeline::{ProjectAudioRequest, render_project_audio};
pub use alpha2_media::{EncoderRefusal, OpenFailureKind};
pub use audio_encode::{
    AudioFileCodec, AudioFileConfig, NativeAudioEncodeSink, NativeAudioFileSink,
};
pub use capabilities::{
    AvEncodeConfig, EncoderInventory, EncoderProof, NativeAudioCodec, NativeAudioEncoderCapability,
    NativeCodecCapabilities, NativeEncoderClass, NativeEncoderHardwareConfig, NativeEncoderLibrary,
    NativeEncoderRejection, NativeHardwareDecodeCapabilities, NativeHardwareDecodeCapability,
    NativeRateControlProbe, NativeVideoCodec, NativeVideoEncoderCapability,
    NativeVideoEncoderFallback, NativeVideoEncoderProbe, NativeVideoEncoderSelection,
    audio_encoder_capabilities, codec_capabilities, encoder_maximum_pixels,
    encoder_minimum_dimensions, encodes_pixels, first_video_encoder, h264_encoder_remedy,
    hardware_decode_backend, hardware_decode_capabilities, hybrid_encoders_use_hardware,
    no_video_encoder_message, probe_video_encoders, video_encoder_inventory,
    video_encoders_without_probing,
};
pub use convert::{
    CodecThreadAllocation, CodecThreadRequest, HARDWARE_DECODER_THREADS, codec_thread_allocation,
    codec_thread_budget, codec_thread_override, configured_codec_thread_override,
    decode_concurrency_ceiling, decode_concurrency_ceiling_for,
};
pub use convert::{native_gpu_fault_of, packed_frame};
pub use decode::{
    ALPHA_DECODERS, DecodeStageTimings, DroppedLayer, NativeDecoder, ProbeResult, SOURCE_DECODERS,
    SOURCE_SAMPLE_RATES, allow_every_decoder, alpha_decode_codecs, alpha_dropped_reason,
    every_decoder_allowed, probe, software_decode_unsupported, source_decoders,
};
pub use encode::{EncodeStageTimings, NativeAvEncodeSink, NativeWavEncodeSink};
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
pub use hwdecode::{VulkanDecodeProbe, probe_vulkan_decode};
#[cfg(all(target_os = "windows", feature = "hwencode"))]
pub use hwencode::{
    D3D12EncodeProbe, D3D12RateControlOpen, D3D12RateControlRunner, D3D12TestEncodeRunner,
    D3D12VA_TEST_ENCODE_SIZE, d3d12va_busy, d3d12va_encoder, open_d3d12va_rate_control,
    probe_d3d12va_encode, set_d3d12va_rate_control_runner, set_d3d12va_test_encode_runner,
};
#[cfg(feature = "hwencode")]
pub use hwencode::{
    EncoderInputHandoff, EncoderInputLayout, EncoderPoolStats, EncoderSurface,
    EncoderSurfaceDescriptor, HardwareEncodeBackend, HardwareEncodeCapability,
    HardwareEncodeDevice, HardwareEncodeInput, HardwareEncodeOpenError, HardwareEncodeRequest,
    HardwareEncodeSession, InputFrame,
};
#[cfg(all(target_os = "macos", feature = "hwencode"))]
pub use hwencode::{VideoToolboxEncodeProbe, probe_videotoolbox_encode};
#[cfg(all(target_os = "linux", feature = "hwencode"))]
pub use hwencode::{VulkanEncodeProbe, probe_vulkan_encode};
pub use matte_encode::{
    EncodedFileReport, MATTE_COLOR, MatteEncodeConfig, NativeMatteEncodeSink, SealedFileReport,
};
pub use video_encode::{KeyFrames, NativeVideoEncodeSink, VideoDisplay, VideoEncodeConfig};
pub use video_frame::{
    HardwareDecodeFallback, HardwareFrameLease, HardwareOpenError, NativeExportDecoder,
    NativePlaneLayout, NativeVideoFrame, NativeVideoFrameMetadata,
};

/// `FFmpeg` runtime and pinned SDK identity used by native diagnostics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FfmpegRuntimeIdentity {
    /// Version reported by the loaded `FFmpeg` shared library.
    pub version: String,
    /// Configure flags reported by the loaded libavcodec.
    pub configuration: String,
    /// SDK release used by alpha2 release builds.
    pub pinned_sdk_release: &'static str,
    /// Why hardware decode and encode interop is off, set when the loaded libavutil is another
    /// minor release than the one the `FFmpeg` shims were compiled for.
    pub interop_refusal: Option<&'static str>,
}

impl FfmpegRuntimeIdentity {
    /// Why the loaded runtime is not the pinned SDK, or `None` when it is.
    ///
    /// Cargo links whichever `FFmpeg` `pkg-config` finds, and a system build offers different
    /// encoders than the release. Besides the version, the configuration must match the SDK's
    /// `manifest.toml`: no GPL, nonfree or version 3 code, exactly the required external
    /// `--enable-lib*` codecs, and `--disable-autodetect`.
    #[must_use]
    pub fn pinned_sdk_mismatch(&self) -> Option<String> {
        let mut reasons = Vec::new();
        if self.version != PINNED_SDK_SOURCE_TAG {
            reasons.push(format!(
                "version {} is not {PINNED_SDK_SOURCE_TAG}",
                self.version
            ));
        }
        let flags = || self.configuration.split_whitespace();
        for flag in flags().filter(|flag| {
            ["--enable-gpl", "--enable-nonfree", "--enable-version3"].contains(flag)
                || (flag.starts_with("--enable-lib")
                    && !PINNED_SDK_EXTERNAL_LIBRARIES.contains(flag))
        }) {
            reasons.push(format!("configured with {flag}"));
        }
        for library in PINNED_SDK_EXTERNAL_LIBRARIES {
            if !flags().any(|flag| flag == *library) {
                reasons.push(format!("not configured with {library}"));
            }
        }
        if !flags().any(|flag| flag == "--disable-autodetect") {
            reasons.push("not configured with --disable-autodetect".to_owned());
        }
        (!reasons.is_empty()).then(|| reasons.join(", "))
    }
}

/// Panics unless the loaded `FFmpeg` is the pinned SDK, for tests to call before they use it.
///
/// A test linked against a system `FFmpeg` exercises different encoders than the release.
/// `ALPHA2_ALLOW_UNPINNED_FFMPEG=1` runs them anyway. The runtime is checked once per process.
///
/// # Panics
/// When the runtime is not the pinned SDK and the variable is not `1`.
pub fn require_pinned_ffmpeg_for_tests() {
    static MISMATCH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let mismatch = MISMATCH.get_or_init(|| {
        let identity = ffmpeg_runtime_identity();
        let reason = identity.pinned_sdk_mismatch()?;
        if std::env::var_os("ALPHA2_ALLOW_UNPINNED_FFMPEG").is_some_and(|value| value == "1") {
            alpha2_os::diagnostic!(
                "alpha2: testing against FFmpeg {} although it is not the pinned SDK ({reason}): \
                 ALPHA2_ALLOW_UNPINNED_FFMPEG=1",
                identity.version
            );
            return None;
        }
        Some(format!(
            "these tests loaded FFmpeg {}, not the pinned SDK {}: {reason}. The build \
             linked whatever FFmpeg pkg-config found. Rebuild with \
             FFMPEG_PKG_CONFIG_PATH=\"$(scripts/fetch-ffmpeg-sdk.sh)/lib/pkgconfig\" \
             (on Windows, FFMPEG_INCLUDE_DIR and FFMPEG_LIBS_DIR). \
             ALPHA2_ALLOW_UNPINNED_FFMPEG=1 runs them against this FFmpeg anyway.",
            identity.version, identity.pinned_sdk_release,
        ))
    });
    if let Some(message) = mismatch {
        panic!("{message}");
    }
}

/// `source_tag` of `release/ffmpeg-lgpl/manifest.toml`, as `av_version_info` reports it.
const PINNED_SDK_SOURCE_TAG: &str = "n8.1.4";

/// The `--enable-lib*` flags in `required_configure` of `release/ffmpeg-lgpl/manifest.toml`.
const PINNED_SDK_EXTERNAL_LIBRARIES: &[&str] = &[
    "--enable-libdav1d",
    "--enable-libopus",
    "--enable-libsvtav1",
    "--enable-libvpx",
];

/// Returns the loaded `FFmpeg` identity together with the release SDK pin.
#[must_use]
pub fn ffmpeg_runtime_identity() -> FfmpegRuntimeIdentity {
    FfmpegRuntimeIdentity {
        version: alpha2_ffmpeg_bridge::runtime_version(),
        configuration: alpha2_ffmpeg_bridge::runtime_configuration(),
        pinned_sdk_release: "ffmpeg-8.1.4-shared-build7",
        interop_refusal: alpha2_ffmpeg_bridge::hardware_interop_refusal(),
    }
}
