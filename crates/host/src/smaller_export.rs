//! The NVIDIA driver on Linux (580.105.08) can hang the GPU when a Vulkan device that encoded video
//! goes on to encode a smaller picture while another process uses the same GPU.

use crate::config::VideoInputPolicy;
use crate::host::HostDevice;
use crate::protocol::ExportRequest;

pub(crate) const NVIDIA: u32 = 0x10de;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LargestEncoded {
    pub(crate) vendor: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[derive(serde::Deserialize)]
struct Project {
    settings: PictureSize,
}

#[derive(serde::Deserialize)]
struct PictureSize {
    width: u32,
    height: u32,
}

impl LargestEncoded {
    pub(crate) fn and(self, earlier: Option<Self>) -> Self {
        earlier.map_or(self, |earlier| Self {
            vendor: self.vendor,
            width: self.width.max(earlier.width),
            height: self.height.max(earlier.height),
        })
    }
}

pub(crate) fn size_needing_a_new_device(
    device: &HostDevice,
    request: &ExportRequest,
) -> Option<(u32, u32)> {
    let may_encode_on_the_device = request.include_video
        && request.input_policy != VideoInputPolicy::CpuReadback
        && request.video_encoder.as_deref().is_none_or(|name| {
            alpha2_native::HardwareEncodeBackend::of_gpu_frames_only_encoder(name).is_some()
        });
    if !may_encode_on_the_device {
        return None;
    }
    let Project { settings } = serde_json::from_str(request.project.text()).ok()?;
    let size = (settings.width, settings.height);
    encodes_smaller(device, size).then_some(size)
}

pub(crate) fn encodes_smaller(device: &HostDevice, (width, height): (u32, u32)) -> bool {
    device.vulkan_encoded().is_some_and(|encoded| {
        encoded.vendor == NVIDIA && (width < encoded.width || height < encoded.height)
    })
}
