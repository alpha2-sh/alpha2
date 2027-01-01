//! The smallest pictures each vendor's D3D12 video decoder takes.

use alpha2_ffmpeg_bridge::{D3D12DecodeMinimum, D3D12DecodeMinimums};

const NVIDIA_PCI_VENDOR: u32 = 0x10DE;

/// The decode minimums of the adapters of PCI vendor `vendor`; none for a vendor not listed.
///
/// D3D12 does not report them. NVIDIA's are the largest of each codec in the decoder capability
/// table of its "NVDEC Video Decoder API Programming Guide".
pub(crate) const fn decode_minimums(vendor: u32) -> D3D12DecodeMinimums {
    const fn from(width: u32, height: u32) -> D3D12DecodeMinimum {
        D3D12DecodeMinimum { width, height }
    }
    match vendor {
        NVIDIA_PCI_VENDOR => D3D12DecodeMinimums {
            h264: from(48, 64),
            hevc: from(144, 144),
            vp9: from(128, 128),
            av1: from(128, 128),
        },
        _ => D3D12DecodeMinimums {
            h264: from(0, 0),
            hevc: from(0, 0),
            vp9: from(0, 0),
            av1: from(0, 0),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nvidia_adapters_have_decode_minimums() {
        let size = |of: D3D12DecodeMinimum| (of.width, of.height);
        let nvidia = decode_minimums(0x10DE);
        assert_eq!(size(nvidia.h264), (48, 64));
        assert_eq!(size(nvidia.hevc), (144, 144));
        assert_eq!(size(nvidia.vp9), (128, 128));
        assert_eq!(size(nvidia.av1), (128, 128));
        for vendor in [0x8086, 0x1002, 0x1414, 0x5143, 0] {
            assert_eq!(
                decode_minimums(vendor),
                D3D12DecodeMinimums::default(),
                "{vendor:#x}"
            );
        }
    }
}
