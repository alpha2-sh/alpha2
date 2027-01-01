//! The `FFmpeg` calls rsmpeg's safe surface lacks, for the native binding: frame and packet
//! copies, codec and side-data helpers, container I/O and hardware-frame shims.

pub use alpha2_media::GpuFault;

mod audio;
mod buffer;
mod codec;
mod container;
mod error;
mod frame;
mod hw;
mod log;
mod scale;
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
mod vulkan;

pub use audio::{
    audio_f32_interleaved, audio_frame, channel_layout_channels, channel_layout_of,
    codec_supports_channel_layout, set_frame_layout,
};
pub use buffer::{
    DisplayRotation, Yuv420pFrameBuffer, Yuv420pFramePlanes, display_rotation,
    frame_display_rotation, stream_crop,
};
pub use codec::{
    EncoderContext, SampleProfile, VideoStreamDescription, bitstream_filter_list,
    check_hardware_interop, codec_parameters_extradata, hardware_device_type_name,
    hardware_interop_refusal, muxer_accepts_codec, open_codec_context, packet_block_addition,
    packet_bytes, packet_from_bytes, packet_has_side_data, packet_side_data, pixel_format_name,
    runtime_configuration, runtime_version, sample_profile, set_codec_parameters_extradata,
    set_frame_color, set_output_stream_extradata, set_packet_side_data, set_stream_codec_tag,
    set_stream_display_matrix, set_stream_initial_padding, set_stream_tags, shrink_packet_to,
    take_packet_side_data, video_codec_parameters, vp8_frame_is_keyframe, vp9_frame_is_keyframe,
};
pub use container::{
    CreateOutputError, CustomInput, DemuxInput, FragmentTimes, IndexEntry, InputBytes,
    InputLocation, InputReader, OpenInputError, OutputFile, PacketRole, PacketTime, PathError,
    file_url, open_input,
};
pub use error::{BridgeError, NativeGpuBackend, NativeGpuFailure};
pub use frame::{
    DecodedFrame, FramePlane, YuvPlaneLayout, YuvPlanes, planar_frame, rgba_frame, yuv_layout,
    yuv_pixel_format, yuv_planes, yuv420p_frame,
};
#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdevice"))]
pub use hw::refused_size;
#[cfg(all(target_os = "windows", feature = "hwdevice"))]
pub use hw::{
    D3D12EncodeFrameAccess, D3D12FrameLease, DXGI_FORMAT_NV12, create_d3d12_device_context,
    d3d12_frame_fence_value, d3d12_frame_info, d3d12_frames_configure, d3d12_get_format_callback,
};
pub use hw::{D3D12FrameInfo, DecodeMinimum, DecodeMinimums, RefusedSize, VideoToolboxFrameInfo};
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
pub use hw::{VideoToolboxFrameLease, videotoolbox_frame_info, videotoolbox_get_format_callback};
pub use log::{LogLine, LogMark, install_log_capture, log_detail, log_mark, log_since};
pub use scale::PackedScaler;
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub use vulkan::{
    MAX_VULKAN_PLANES, VULKAN_ENCODE_INPUT_USAGE, VulkanDeviceInfo, VulkanEncodeFrameAccess,
    VulkanFrameAccess, VulkanFrameAccessGuard, VulkanFrameDescriptor, VulkanFrameGateGuard,
    VulkanFrameInfo, VulkanFrameLease, VulkanQueueGuard, VulkanQueueLock,
    create_vulkan_device_context, vulkan_decode_session, vulkan_frame_info,
    vulkan_frames_configure, vulkan_frames_usage, vulkan_get_format_callback,
};

#[cfg(test)]
use buffer::{in_frame_buffer, size_of};
#[cfg(test)]
use codec::interop_version_refusal;
#[cfg(test)]
use frame::{copy_plane_rows, decoder_frames_are_initialized, frame_yuv_planes};
#[cfg(test)]
use hw::zero_row_padding;
#[cfg(all(test, target_os = "windows", feature = "hwdevice"))]
use hw::{
    D3D12FrameDescriptor, alpha2_d3d12_frame_info, alpha2_d3d12_frame_set_fence_value,
    alpha2_d3d12_get_format,
};
#[cfg(all(
    test,
    any(target_os = "linux", target_os = "windows"),
    feature = "hwdevice"
))]
use hw::{alloc_hwdevice, hwdevice_available};
#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos"),
    feature = "hwdevice"
))]
use hw::{alpha2_videotoolbox_get_format, read_videotoolbox_frame_info};
#[cfg(all(
    test,
    any(target_os = "linux", target_os = "windows"),
    feature = "hwdevice"
))]
use rsmpeg::avutil::AVHWDeviceContext;
#[cfg(test)]
use rsmpeg::{
    avcodec::{AVCodecContext, AVCodecParameters},
    avutil::AVFrame,
    ffi,
};
#[cfg(test)]
use std::{ffi::CStr, ptr, slice};
#[cfg(all(test, target_os = "linux", feature = "hwdevice"))]
use vulkan::{VulkanDeviceDescriptor, alpha2_vulkan_device_init};

/// The C shims' ABI, generated from `include/` by the build script.
#[allow(
    dead_code,
    non_camel_case_types,
    unreachable_pub,
    clippy::all,
    clippy::pedantic,
    clippy::undocumented_unsafe_blocks
)]
mod interop {
    include!(concat!(env!("OUT_DIR"), "/interop.rs"));
}

// Pins the layouts of the D3D12 and VideoToolbox interop structs so a header edit fails on every
// target, not only where those shims compile.
const _: () = {
    use interop::{
        Alpha2D3D12FrameInfo as D3D12, Alpha2DecodeMinimums as Minimums,
        Alpha2RefusedSize as RefusedSize, Alpha2VideoToolboxFrameInfo as VideoToolbox,
    };
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<D3D12>() == 64 && align_of::<D3D12>() == 8);
    assert!(offset_of!(D3D12, resource) == 0);
    assert!(offset_of!(D3D12, fence) == 8);
    assert!(offset_of!(D3D12, fence_value) == 16);
    assert!(offset_of!(D3D12, device) == 24);
    assert!(offset_of!(D3D12, dxgi_format) == 32);
    assert!(offset_of!(D3D12, width) == 36);
    assert!(offset_of!(D3D12, height) == 40);
    assert!(offset_of!(D3D12, hardware_format) == 44);
    assert!(offset_of!(D3D12, software_format) == 48);
    assert!(offset_of!(D3D12, surface_width) == 52);
    assert!(offset_of!(D3D12, surface_height) == 56);
    assert!(size_of::<Minimums>() == 32 && align_of::<Minimums>() == 4);
    assert!(offset_of!(Minimums, h264) == 0);
    assert!(offset_of!(Minimums, hevc) == 8);
    assert!(offset_of!(Minimums, vp9) == 16);
    assert!(offset_of!(Minimums, av1) == 24);
    assert!(size_of::<RefusedSize>() == 16 && align_of::<RefusedSize>() == 4);
    assert!(offset_of!(RefusedSize, width) == 0);
    assert!(offset_of!(RefusedSize, height) == 4);
    assert!(offset_of!(RefusedSize, minimum) == 8);
    assert!(size_of::<VideoToolbox>() == 24 && align_of::<VideoToolbox>() == 8);
    assert!(offset_of!(VideoToolbox, pixel_buffer) == 0);
    assert!(offset_of!(VideoToolbox, width) == 8);
    assert!(offset_of!(VideoToolbox, height) == 12);
    assert!(offset_of!(VideoToolbox, hardware_format) == 16);
    assert!(offset_of!(VideoToolbox, software_format) == 20);
};

#[cfg(all(test, target_os = "linux", feature = "hwdevice"))]
mod vulkan_shim_tests;

#[cfg(all(test, target_os = "linux", feature = "hwdevice"))]
mod vulkan_access_tests;

#[cfg(test)]
mod tests;
