//! The smallest pictures each vendor's video decoder takes.

use alpha2_ffmpeg_bridge::{DecodeMinimum, DecodeMinimums};

const AMD_PCI_VENDOR: u32 = 0x1002;
const INTEL_PCI_VENDOR: u32 = 0x8086;
const NVIDIA_PCI_VENDOR: u32 = 0x10DE;

/// The decode minimums of the adapters of PCI vendor `vendor`; none for a vendor not listed.
///
/// D3D12 does not report them, and drivers take smaller pictures than they decode. NVIDIA's are
/// the largest of each codec in the decoder capability table of its "NVDEC Video Decoder API
/// Programming Guide". Intel's Windows driver removes the device over a smaller HEVC picture.
pub(crate) const fn decode_minimums(vendor: u32) -> DecodeMinimums {
    const fn from(width: u32, height: u32) -> DecodeMinimum {
        DecodeMinimum { width, height }
    }
    match vendor {
        AMD_PCI_VENDOR => DecodeMinimums {
            h264: from(64, 64),
            hevc: from(32, 32),
            vp9: from(0, 0),
            av1: from(0, 0),
        },
        INTEL_PCI_VENDOR => DecodeMinimums {
            h264: from(0, 0),
            hevc: from(64, 64),
            vp9: from(0, 0),
            av1: from(0, 0),
        },
        NVIDIA_PCI_VENDOR => DecodeMinimums {
            h264: from(48, 64),
            hevc: from(144, 144),
            vp9: from(128, 128),
            av1: from(128, 128),
        },
        _ => DecodeMinimums {
            h264: from(0, 0),
            hevc: from(0, 0),
            vp9: from(0, 0),
            av1: from(0, 0),
        },
    }
}

#[cfg(all(
    feature = "test-hooks",
    any(target_os = "linux", target_os = "windows")
))]
pub(crate) const fn same_for_every_codec(width: u32, height: u32) -> DecodeMinimums {
    let minimum = DecodeMinimum { width, height };
    DecodeMinimums {
        h264: minimum,
        hevc: minimum,
        vp9: minimum,
        av1: minimum,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_vendors_have_decode_minimums() {
        let sizes = |of: DecodeMinimums| {
            [of.h264, of.hevc, of.vp9, of.av1].map(|size| (size.width, size.height))
        };
        assert_eq!(
            sizes(decode_minimums(0x10DE)),
            [(48, 64), (144, 144), (128, 128), (128, 128)]
        );
        assert_eq!(
            sizes(decode_minimums(0x1002)),
            [(64, 64), (32, 32), (0, 0), (0, 0)]
        );
        assert_eq!(
            sizes(decode_minimums(0x8086)),
            [(0, 0), (64, 64), (0, 0), (0, 0)]
        );
        for vendor in [0x1414, 0x5143, 0] {
            assert_eq!(
                decode_minimums(vendor),
                DecodeMinimums::default(),
                "{vendor:#x}"
            );
        }
    }
}
