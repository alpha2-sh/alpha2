//! Video decoding through `VideoToolbox` into CPU planes or retained pixel buffers.
//!
//! Sessions decode synchronously. In CPU mode the output callback copies each picture out of its
//! pixel buffer; in surface mode it keeps the buffer as an [`AppleSurface`] when the renderer can
//! sample it in place, and copies it otherwise. For H.264 and HEVC a copy is the SPS's whole coded
//! picture, with the SPS's window as its visible part.

// Every call into the media frameworks is FFI.
#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};

use alpha2_container::parameter_sets::{ParameterSetCodec, sequence_facts, vp9_format};
use alpha2_container::{Packet, TrackInfo, VideoCodec, VideoTrack};
use alpha2_host_media::video_stream::{
    BackendError, BackendFrame, BackendImage, BackendKind, Poll, Submit, SurfaceLease,
    VideoBackends, VideoDecodeBackend,
};
use alpha2_media::{ColorMetadata, ColorRange, Plane, Rect, YuvFormat};
use bytes::Bytes;
use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime, CMTimeFlags,
    CMVideoFormatDescriptionCreate, CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets, kCMBlockBufferAssureMemoryNowFlag,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRow, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetExtendedPixels, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
    CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTSessionCopyProperty,
    kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};

use crate::config::{avc_parameter_sets, es_descriptor, hevc_parameter_sets};
use crate::sys::{self, code, dictionary, fourcc};

/// The sample format a stream decodes to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Picture {
    /// Bits per sample.
    depth: u8,
    /// `chroma_format_idc`: 1 for 4:2:0, 2 for 4:2:2, 3 for 4:4:4.
    chroma: u8,
    full_range: bool,
}

impl Picture {
    /// The bi-planar pixel format that holds these samples as decoded, and its layout.
    fn output(self) -> Result<(u32, YuvFormat), BackendError> {
        let (shift_x, shift_y, names) = match self.chroma {
            0 | 1 => (1, 1, [b"420v", b"420f", b"x420", b"xf20"]),
            2 => (1, 0, [b"422v", b"422f", b"x422", b"xf22"]),
            3 => (0, 0, [b"444v", b"444f", b"x444", b"xf44"]),
            other => {
                return Err(BackendError::Unsupported(format!("chroma format {other}")));
            }
        };
        let (deep, depth) = match self.depth {
            0..=8 => (0, 8),
            9 | 10 => (2, 10),
            depth => {
                return Err(BackendError::Unsupported(format!(
                    "{depth}-bit video: VideoToolbox outputs up to 10 bits here"
                )));
            }
        };
        let format = YuvFormat {
            chroma_shift_x: shift_x,
            chroma_shift_y: shift_y,
            bit_depth: depth,
            interleaved_chroma: true,
            msb_aligned: depth > 8,
            alpha: false,
        };
        Ok((code(*names[deep + usize::from(self.full_range)]), format))
    }
}

/// A codec's name for messages.
fn codec_name(codec: VideoCodec) -> String {
    match codec {
        VideoCodec::H264 => "H.264".into(),
        VideoCodec::Hevc => "HEVC".into(),
        VideoCodec::Vp8 => "VP8".into(),
        VideoCodec::Vp9 => "VP9".into(),
        VideoCodec::Av1 => "AV1".into(),
        VideoCodec::Mpeg4Part2 => "MPEG-4 Part 2".into(),
        VideoCodec::ProRes(fourcc) => format!("ProRes ({fourcc})"),
        VideoCodec::Other(fourcc) => format!("'{fourcc}'"),
    }
}

/// The range the bitstream's own VUI signals, which is what the decoder reports its samples in.
fn vui_full_range(codec: ParameterSetCodec, record: &[u8]) -> bool {
    sequence_facts(codec, record)
        .and_then(|facts| facts.vui.color)
        .is_some_and(|color| color.range == ColorRange::Full)
}

fn picture(video: &VideoTrack) -> Result<Picture, BackendError> {
    let record = &video.codec_private[..];
    let is_full = |color: ColorMetadata| color.range == ColorRange::Full;
    let container_full = video.color.is_some_and(is_full);
    let unreadable = || {
        BackendError::Unsupported(format!(
            "an unreadable {} configuration",
            codec_name(video.codec)
        ))
    };
    Ok(match video.codec {
        VideoCodec::H264 => {
            let facts = sequence_facts(ParameterSetCodec::H264, record).ok_or_else(unreadable)?;
            // A crafted SPS saturates the depth, which no `u8` holds.
            Picture {
                depth: u8::try_from(facts.bit_depth_luma).map_err(|_| unreadable())?,
                chroma: u8::try_from(facts.chroma_format).map_err(|_| unreadable())?,
                full_range: facts
                    .vui
                    .color
                    .is_some_and(|color| color.range == ColorRange::Full),
            }
        }
        VideoCodec::Hevc => Picture {
            depth: (record.get(17).ok_or_else(unreadable)? & 7) + 8,
            chroma: record.get(16).ok_or_else(unreadable)? & 3,
            full_range: vui_full_range(ParameterSetCodec::Hevc, record),
        },
        VideoCodec::Av1 => {
            let flags = *record.get(2).ok_or_else(unreadable)?;
            let chroma = match (flags >> 3 & 1, flags >> 2 & 1) {
                (1, 1) => 1,
                (1, 0) => 2,
                _ => 3,
            };
            Picture {
                depth: match (flags >> 6 & 1, flags >> 5 & 1) {
                    (0, _) => 8,
                    (_, 0) => 10,
                    _ => 12,
                },
                chroma: if flags >> 4 & 1 == 1 { 1 } else { chroma },
                full_range: video.coded_color.map_or(container_full, is_full),
            }
        }
        VideoCodec::Vp9 => {
            let byte = *record.get(6).ok_or_else(unreadable)?;
            Picture {
                depth: byte >> 4,
                chroma: match byte >> 1 & 7 {
                    0 | 1 => 1,
                    2 => 2,
                    _ => 3,
                },
                full_range: byte & 1 == 1,
            }
        }
        VideoCodec::ProRes(fourcc) => Picture {
            depth: 10,
            chroma: if fourcc.0.starts_with(b"ap4") { 3 } else { 2 },
            full_range: false,
        },
        VideoCodec::Mpeg4Part2 => Picture {
            depth: 8,
            chroma: 1,
            full_range: container_full,
        },
        VideoCodec::Vp8 | VideoCodec::Other(_) => {
            return Err(BackendError::Unsupported(format!(
                "VideoToolbox has no {} decoder",
                codec_name(video.codec)
            )));
        }
    })
}

/// The format description `VideoToolbox` opens a decoder from.
///
/// H.264 and HEVC descriptions are built from the record's parameter sets: a description made
/// from an `hev1` sample entry does not open a session, while one from the same `hvcC`'s
/// parameter sets does.
fn description(video: &VideoTrack) -> Result<CFRetained<CMFormatDescription>, BackendError> {
    let record = &video.codec_private[..];
    let unreadable = || {
        BackendError::Unsupported(format!(
            "an unreadable {} configuration",
            codec_name(video.codec)
        ))
    };
    let mut out: *const CMFormatDescription = ptr::null();
    let status = match video.codec {
        VideoCodec::H264 | VideoCodec::Hevc => {
            let (sets, length_size) = if video.codec == VideoCodec::H264 {
                avc_parameter_sets(record)
            } else {
                hevc_parameter_sets(record)
            }
            .filter(|(sets, _)| !sets.is_empty())
            .ok_or_else(unreadable)?;
            let mut pointers = sets
                .iter()
                .map(|set| NonNull::from(*set).cast::<u8>())
                .collect::<Vec<_>>();
            let mut sizes = sets.iter().map(|set| set.len()).collect::<Vec<_>>();
            let length = i32::try_from(length_size).unwrap_or(4);
            let pointers = NonNull::new(pointers.as_mut_ptr()).ok_or_else(unreadable)?;
            let sizes = NonNull::new(sizes.as_mut_ptr()).ok_or_else(unreadable)?;
            if video.codec == VideoCodec::H264 {
                // SAFETY: `pointers` and `sizes` describe `sets.len()` slices that outlive the call.
                unsafe {
                    CMVideoFormatDescriptionCreateFromH264ParameterSets(
                        None,
                        sets.len(),
                        pointers,
                        sizes,
                        length,
                        NonNull::from(&mut out),
                    )
                }
            } else {
                // SAFETY: as above.
                unsafe {
                    CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        None,
                        sets.len(),
                        pointers,
                        sizes,
                        length,
                        None,
                        NonNull::from(&mut out),
                    )
                }
            }
        }
        codec => {
            let (codec_type, atom) = match codec {
                VideoCodec::Vp9 => (code(*b"vp09"), Some(("vpcC", record.to_vec()))),
                VideoCodec::Av1 => (code(*b"av01"), Some(("av1C", record.to_vec()))),
                VideoCodec::Mpeg4Part2 => {
                    // An `esds` box body: version and flags, then the descriptor.
                    let mut esds = vec![0; 4];
                    esds.extend_from_slice(&es_descriptor(0x20, 4, record));
                    (code(*b"mp4v"), Some(("esds", esds)))
                }
                VideoCodec::ProRes(fourcc) => (u32::from_be_bytes(fourcc.0), None),
                _ => return Err(unreadable()),
            };
            let extensions = atom.map(|(name, body)| {
                let atoms = dictionary(&[(&CFString::from_str(name), &CFData::from_bytes(&body))]);
                // SAFETY: the key is a framework constant.
                let key = unsafe { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms };
                dictionary(&[(key, &atoms)])
            });
            let (width, height) = (
                i32::try_from(video.width).unwrap_or(i32::MAX),
                i32::try_from(video.height).unwrap_or(i32::MAX),
            );
            // SAFETY: `extensions` is a property-list dictionary and `out` a valid out pointer.
            unsafe {
                CMVideoFormatDescriptionCreate(
                    None,
                    codec_type,
                    width,
                    height,
                    extensions.as_deref().map(CFDictionary::as_opaque),
                    NonNull::from(&mut out),
                )
            }
        }
    };
    if status != 0 {
        return Err(BackendError::Unsupported(format!(
            "CoreMedia refused the {} configuration ({})",
            codec_name(video.codec),
            sys::status(status)
        )));
    }
    let out = NonNull::new(out.cast_mut()).ok_or_else(unreadable)?;
    // SAFETY: a successful create returns a +1 reference.
    Ok(unsafe { CFRetained::from_raw(out) })
}

/// Registers the system's supplemental VP9 and AV1 decoders, which sessions otherwise do not
/// find. The function exists from iOS 26.2 and macOS 11, so it is looked up at run time.
fn register_supplemental_decoders() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        let Some(function) = sys::symbol(c"VTRegisterSupplementalVideoDecoderIfAvailable") else {
            return;
        };
        // SAFETY: the symbol is `void VTRegisterSupplementalVideoDecoderIfAvailable(CMVideoCodecType)`.
        let register: unsafe extern "C" fn(u32) = unsafe { std::mem::transmute(function) };
        for codec in [*b"vp09", *b"av01"] {
            // SAFETY: any codec type is accepted; unknown ones are ignored.
            unsafe { register(code(codec)) };
        }
    });
}

/// Whether an MPEG-4 Part 2 configuration's visual object sequence header declares Advanced
/// Simple Profile (`profile_and_level_indication` 0xF0 to 0xF7), which `VideoToolbox` may not read.
fn mpeg4_advanced_simple(video: &VideoTrack) -> bool {
    video.codec == VideoCodec::Mpeg4Part2
        && video
            .codec_private
            .windows(5)
            .find(|window| window[..4] == [0, 0, 1, 0xb0])
            .is_some_and(|window| matches!(window[4], 0xf0..=0xf7))
}

#[derive(Clone, Copy, Debug)]
struct Layout {
    pixel_format: u32,
    format: YuvFormat,
    /// The SPS's coded size and window, for H.264 and HEVC.
    window: Option<Window>,
}

struct Surfaces {
    live: Arc<AtomicUsize>,
    cap: usize,
}

/// What the output callback hands the session.
struct Outputs {
    layout: Layout,
    surfaces: Option<Surfaces>,
    timescale: i32,
    frames: VecDeque<BackendFrame>,
    /// The first failure the callback saw since it was last taken.
    error: Option<i32>,
    copy_error: Option<String>,
}

/// `units` of 1/`from` in 1/`to`, rounded down.
fn rescale(units: i64, from: i32, to: i32) -> i64 {
    if from == to || from == 0 {
        return units;
    }
    let scaled = i128::from(units) * i128::from(to);
    i64::try_from(scaled.div_euclid(i128::from(from))).unwrap_or(units)
}

/// The SPS's coded size and window, for H.264 and HEVC.
fn sps_window(video: &VideoTrack) -> Option<Window> {
    let codec = match video.codec {
        VideoCodec::H264 => ParameterSetCodec::H264,
        VideoCodec::Hevc => ParameterSetCodec::Hevc,
        _ => return None,
    };
    let crop = sequence_facts(codec, &video.codec_private)?.crop;
    Some(Window {
        coded: (crop.coded_width as usize, crop.coded_height as usize),
        visible: crop.visible()?,
    })
}

/// A decoded picture and its visible part.
struct Copied {
    planes: Vec<Plane>,
    coded: (u32, u32),
    visible: Rect,
}

/// The pixels a buffer holds outside its width and height, in luma columns and rows.
#[derive(Clone, Copy, Debug, Default)]
struct Extended {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

/// An SPS's coded size and the window of it that is visible.
#[derive(Clone, Copy, Debug)]
struct Window {
    coded: (usize, usize),
    visible: Rect,
}

/// The part of a buffer to copy, in luma pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Region {
    /// Columns and rows of it left of and above the buffer's base address.
    before: (usize, usize),
    size: (usize, usize),
    visible: Rect,
}

pub(crate) struct PixelBufferLock<'a>(&'a CVPixelBuffer, CVPixelBufferLockFlags);

impl<'a> PixelBufferLock<'a> {
    pub(crate) fn new(
        buffer: &'a CVPixelBuffer,
        flags: CVPixelBufferLockFlags,
    ) -> Result<Self, i32> {
        // SAFETY: `buffer` is a live pixel buffer; `Drop` unlocks it with the same flags.
        let status = unsafe { CVPixelBufferLockBaseAddress(buffer, flags) };
        if status == 0 {
            Ok(Self(buffer, flags))
        } else {
            Err(status)
        }
    }
}

impl Drop for PixelBufferLock<'_> {
    fn drop(&mut self) {
        // SAFETY: `new` locked `self.0` with `self.1` and this drops once.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, self.1) };
    }
}

#[derive(Clone, Copy, Debug)]
struct PlaneBounds {
    width: usize,
    height: usize,
    stride: usize,
    extended: Extended,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PlaneCopy {
    columns: usize,
    rows: usize,
    offset: usize,
    length: usize,
    total: usize,
}

fn plane_copy(
    index: usize,
    region: Region,
    plane: PlaneBounds,
    shift: (u8, u8),
    components: usize,
    sample: usize,
) -> Result<PlaneCopy, String> {
    let unreadable = || format!("plane {index} of the picture is unreadable");
    let scale_x = 1_usize
        .checked_shl(u32::from(shift.0))
        .ok_or_else(unreadable)?;
    let scale_y = 1_usize
        .checked_shl(u32::from(shift.1))
        .ok_or_else(unreadable)?;
    let columns = region.size.0.div_ceil(scale_x);
    let rows = region.size.1.div_ceil(scale_y);
    let before_x = region.before.0 >> shift.0;
    let before_y = region.before.1 >> shift.1;
    let ext_left = plane.extended.left >> shift.0;
    let ext_right = plane.extended.right >> shift.0;
    let ext_top = plane.extended.top >> shift.1;
    let ext_bottom = plane.extended.bottom >> shift.1;
    if columns == 0 || rows == 0 || before_x > ext_left || before_y > ext_top {
        return Err(unreadable());
    }
    let avail_w = before_x
        .checked_add(plane.width)
        .and_then(|width| width.checked_add(ext_right))
        .ok_or_else(unreadable)?;
    let avail_h = before_y
        .checked_add(plane.height)
        .and_then(|height| height.checked_add(ext_bottom))
        .ok_or_else(unreadable)?;
    if columns > avail_w || rows > avail_h {
        return Err(unreadable());
    }
    let pixel_bytes = components.checked_mul(sample).ok_or_else(unreadable)?;
    let row = columns.checked_mul(pixel_bytes).ok_or_else(unreadable)?;
    if row > plane.stride {
        return Err(unreadable());
    }
    let before_x_bytes = before_x.checked_mul(pixel_bytes).ok_or_else(unreadable)?;
    if before_x_bytes > plane.stride {
        return Err(unreadable());
    }
    let offset = before_y
        .checked_mul(plane.stride)
        .and_then(|y_bytes| y_bytes.checked_add(before_x_bytes))
        .ok_or_else(unreadable)?;
    let length = plane
        .stride
        .checked_mul(rows - 1)
        .and_then(|full_rows| full_rows.checked_add(row))
        .ok_or_else(unreadable)?;
    let total = plane.stride.checked_mul(rows).ok_or_else(unreadable)?;
    let max_bytes = isize::MAX.cast_unsigned();
    if offset > max_bytes || length > max_bytes || total > max_bytes {
        return Err(unreadable());
    }
    Ok(PlaneCopy {
        columns,
        rows,
        offset,
        length,
        total,
    })
}

/// What to copy from a buffer of `size` with `extended` pixels: the SPS's coded picture when the
/// extended pixels hold it, else the buffer's own pixels.
///
/// The coded picture starts at the base address when the pixels right of and below the buffer
/// hold the rest of it: macOS and iOS lay a cropped picture out that way even for a left or top
/// crop, and their software decoders add margins on every side. Otherwise, when the buffer is the
/// window and the pixels left of and above it hold the crop, the coded picture starts that far
/// before the base address.
fn region(size: (usize, usize), extended: Extended, window: Option<Window>) -> Region {
    let own = Region {
        before: (0, 0),
        size,
        visible: Rect {
            x: 0,
            y: 0,
            width: u32::try_from(size.0).unwrap_or(u32::MAX),
            height: u32::try_from(size.1).unwrap_or(u32::MAX),
        },
    };
    let Some(Window { coded, visible }) = window else {
        return own;
    };
    let reaches = |before: (usize, usize)| {
        let width = before
            .0
            .checked_add(size.0)
            .and_then(|sum| sum.checked_add(extended.right));
        let height = before
            .1
            .checked_add(size.1)
            .and_then(|sum| sum.checked_add(extended.bottom));
        width.is_some_and(|w| w >= coded.0) && height.is_some_and(|h| h >= coded.1)
    };
    let (x, y) = (visible.x as usize, visible.y as usize);
    let before = if size.0 <= coded.0 && size.1 <= coded.1 && reaches((0, 0)) {
        (0, 0)
    } else if size == (visible.width as usize, visible.height as usize)
        && extended.left >= x
        && extended.top >= y
        && reaches((x, y))
    {
        (x, y)
    } else {
        return own;
    };
    Region {
        before,
        size: coded,
        visible,
    }
}

fn picture_region(
    buffer: &CVPixelBuffer,
    window: Option<Window>,
) -> ((usize, usize), Extended, Region) {
    let (mut left, mut right, mut top, mut bottom) = (0, 0, 0, 0);
    // SAFETY: `buffer` is a live pixel buffer and the out pointers are valid.
    unsafe {
        CVPixelBufferGetExtendedPixels(
            buffer,
            &raw mut left,
            &raw mut right,
            &raw mut top,
            &raw mut bottom,
        );
    }
    let size = (
        CVPixelBufferGetWidth(buffer),
        CVPixelBufferGetHeight(buffer),
    );
    let extended = Extended {
        left,
        right,
        top,
        bottom,
    };
    (size, extended, region(size, extended, window))
}

/// Copies a picture out of `buffer`, rows of each plane `stride` bytes apart. The last row's
/// padding is not read, since the buffer may end before it, and is zero in the copy.
fn copy_picture(buffer: &CVPixelBuffer, layout: &Layout) -> Result<Copied, String> {
    let actual = CVPixelBufferGetPixelFormatType(buffer);
    if actual != layout.pixel_format {
        return Err(format!(
            "the decoder gave {} pixels, not the {} asked for",
            fourcc(actual),
            fourcc(layout.pixel_format)
        ));
    }
    let (_, extended, region) = picture_region(buffer, layout.window);
    let (width, height) = region.size;
    let format = layout.format;
    let (shift_x, shift_y) = (format.chroma_shift_x, format.chroma_shift_y);
    let _lock = PixelBufferLock::new(buffer, CVPixelBufferLockFlags::ReadOnly)
        .map_err(|locked| format!("the picture could not be read ({locked})"))?;
    let sample = usize::from(format.bit_depth.div_ceil(8));
    let plane_count = CVPixelBufferGetPlaneCount(buffer);
    let planar = plane_count > 0;
    let count = if planar { plane_count } else { 1 };
    let planes = (0..count)
        .map(|index| {
            let (base, stride, plane_w, plane_h) = if planar {
                (
                    CVPixelBufferGetBaseAddressOfPlane(buffer, index),
                    CVPixelBufferGetBytesPerRowOfPlane(buffer, index),
                    CVPixelBufferGetWidthOfPlane(buffer, index),
                    CVPixelBufferGetHeightOfPlane(buffer, index),
                )
            } else {
                (
                    CVPixelBufferGetBaseAddress(buffer),
                    CVPixelBufferGetBytesPerRow(buffer),
                    CVPixelBufferGetWidth(buffer),
                    CVPixelBufferGetHeight(buffer),
                )
            };
            if base.is_null() {
                return Err(format!("plane {index} of the picture is unreadable"));
            }
            let (shift, components) = if index == 0 {
                ((0, 0), 1)
            } else {
                ((shift_x, shift_y), 2)
            };
            let copy_spec = plane_copy(
                index,
                region,
                PlaneBounds {
                    width: plane_w,
                    height: plane_h,
                    stride,
                    extended,
                },
                shift,
                components,
                sample,
            )?;
            // SAFETY: `plane_copy` verified bounds, offset, and length for the locked plane.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    base.cast::<u8>().sub(copy_spec.offset).cast_const(),
                    copy_spec.length,
                )
            };
            let mut copy = Vec::with_capacity(copy_spec.total);
            copy.extend_from_slice(bytes);
            copy.resize(copy_spec.total, 0);
            Ok(Plane {
                bytes: Bytes::from(copy),
                stride: u32::try_from(stride).unwrap_or(u32::MAX),
                width: u32::try_from(copy_spec.columns).unwrap_or(u32::MAX),
                height: u32::try_from(copy_spec.rows).unwrap_or(u32::MAX),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let dimension = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    Ok(Copied {
        planes,
        coded: (dimension(width), dimension(height)),
        visible: region.visible,
    })
}

/// The output callback: copies the picture, or records why there is none.
unsafe extern "C-unwind" fn decoded(
    refcon: *mut c_void,
    _source: *mut c_void,
    status: i32,
    _flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    pts: CMTime,
    _duration: CMTime,
) {
    // SAFETY: the refcon is the session's `Outputs`, which outlives the session.
    let Some(outputs) = (unsafe { refcon.cast::<Mutex<Outputs>>().as_ref() }) else {
        return;
    };
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut outputs = outputs.lock().unwrap_or_else(PoisonError::into_inner);
        if status != 0 {
            outputs.error.get_or_insert(status);
            return;
        }
        // SAFETY: a non-null image is a live pixel buffer for the duration of the callback.
        let Some(buffer) = (unsafe { image.as_ref() }) else {
            return;
        };
        let pts = rescale(pts.value, pts.timescale, outputs.timescale);
        let picture = if let Some((surface, coded, visible)) = surface(buffer, &outputs) {
            Ok((BackendImage::Surface(Arc::new(surface)), coded, visible))
        } else {
            copy_picture(buffer, &outputs.layout).map(|copied| {
                let image = BackendImage::Cpu {
                    format: outputs.layout.format,
                    planes: copied.planes,
                };
                (image, copied.coded, copied.visible)
            })
        };
        match picture {
            Ok((image, coded, visible)) => outputs.frames.push_back(BackendFrame {
                pts,
                image,
                coded,
                visible: Some(visible),
                sample_aspect_ratio: None,
                color: None,
                chroma_location: None,
            }),
            Err(reason) => {
                outputs.copy_error.get_or_insert(reason);
            }
        }
    }));
    if caught.is_err() {
        let mut outputs = outputs.lock().unwrap_or_else(PoisonError::into_inner);
        outputs
            .copy_error
            .get_or_insert_with(|| "internal decode callback panic".into());
    }
}

fn surface(buffer: &CVPixelBuffer, outputs: &Outputs) -> Option<(AppleSurface, (u32, u32), Rect)> {
    let surfaces = outputs.surfaces.as_ref()?;
    let format = CVPixelBufferGetPixelFormatType(buffer);
    if format != outputs.layout.pixel_format
        || !SURFACE_FORMATS.contains(&format)
        || CVPixelBufferGetIOSurface(Some(buffer)).is_none()
    {
        return None;
    }
    let ((width, height), _, region) = picture_region(buffer, outputs.layout.window);
    if !in_place((width, height), &region) {
        return None;
    }
    let visible = region.visible;
    let live = Arc::clone(&surfaces.live);
    live.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
        (count < surfaces.cap).then_some(count + 1)
    })
    .ok()?;
    let retained_bytes = (0..CVPixelBufferGetPlaneCount(buffer)).fold(0_u64, |total, plane| {
        let stride =
            u64::try_from(CVPixelBufferGetBytesPerRowOfPlane(buffer, plane)).unwrap_or(u64::MAX);
        let height =
            u64::try_from(CVPixelBufferGetHeightOfPlane(buffer, plane)).unwrap_or(u64::MAX);
        total.saturating_add(stride.saturating_mul(height))
    });
    let dimension = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    let surface = AppleSurface {
        // SAFETY: a live pixel buffer for the duration of the callback.
        buffer: PixelBuffer(unsafe { CFRetained::retain(NonNull::from(buffer)) }),
        layout: outputs.layout,
        retained_bytes,
        _live: LiveSurface(live),
    };
    Some((surface, (dimension(width), dimension(height)), visible))
}

fn in_place(size: (usize, usize), region: &Region) -> bool {
    let visible = region.visible;
    let right = (visible.x as usize).checked_add(visible.width as usize);
    let bottom = (visible.y as usize).checked_add(visible.height as usize);
    region.before == (0, 0)
        && right.is_some_and(|right| right <= size.0)
        && bottom.is_some_and(|bottom| bottom <= size.1)
}

const SURFACE_FORMATS: [u32; 4] = [
    code(*b"420v"),
    code(*b"420f"),
    code(*b"x420"),
    code(*b"xf20"),
];

const STREAM_HOLDS: usize = 2;
const RENDERER_HOLDS: usize = 2;
const SURFACES_BEYOND_REORDER: usize = STREAM_HOLDS + RENDERER_HOLDS;

// H.264 A.3.1 and HEVC A.4.2 cap a decoded picture buffer at 16 pictures.
const UNKNOWN_REORDER_DEPTH: usize = 16;

#[derive(Debug)]
struct PixelBuffer(CFRetained<CVPixelBuffer>);

// SAFETY: CoreVideo pixel buffers are reference counted thread-safely, and a decoded picture is
// only read once the session handed it over.
unsafe impl Send for PixelBuffer {}
// SAFETY: as for `Send`; shared references only read the buffer.
unsafe impl Sync for PixelBuffer {}

#[derive(Debug)]
struct LiveSurface(Arc<AtomicUsize>);

impl Drop for LiveSurface {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A decoded picture kept in its `IOSurface`-backed pixel buffer, which the decoder's pool does
/// not reuse until this drops.
#[derive(Debug)]
pub struct AppleSurface {
    buffer: PixelBuffer,
    layout: Layout,
    retained_bytes: u64,
    _live: LiveSurface,
}

impl AppleSurface {
    /// The `CVPixelBufferRef`, valid while this lives.
    #[must_use]
    pub fn pixel_buffer(&self) -> *mut c_void {
        CFRetained::as_ptr(&self.buffer.0).as_ptr().cast()
    }

    /// The picture copied into memory as CPU mode decodes it: the planes of the whole coded
    /// picture, whose visible rectangle is the surface's.
    ///
    /// # Errors
    /// A buffer that cannot be read.
    pub fn copy(&self) -> Result<(YuvFormat, Vec<Plane>), String> {
        copy_picture(&self.buffer.0, &self.layout).map(|copied| (self.layout.format, copied.planes))
    }
}

impl SurfaceLease for AppleSurface {
    fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A decompression session, invalidated when dropped.
struct Session(CFRetained<VTDecompressionSession>);

// SAFETY: a `VideoToolbox` session may be called from any thread; the backend that owns it is
// used from one thread at a time.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session is live; nothing uses it after this.
        unsafe { self.0.invalidate() };
    }
}

/// A format description shared with the sample buffers made from it.
struct Description(CFRetained<CMFormatDescription>);

// SAFETY: format descriptions are immutable after creation.
unsafe impl Send for Description {}

/// An open decompression session and the state its callback writes.
struct Open {
    // Declared before `outputs`: the session must be invalidated before its callback state goes.
    session: Session,
    description: Description,
    outputs: Box<Mutex<Outputs>>,
}

/// A `VideoToolbox` video decoder session.
///
/// A VP9 track without a `vpcC` record (every Matroska and `WebM` one) opens its session at the
/// first packet, from the format the key frame declares.
pub struct VideoToolboxVideo {
    open: Option<Open>,
    /// The track, for a session opened at the first packet.
    video: VideoTrack,
    kind: BackendKind,
    output: VideoOutput,
    codec: VideoCodec,
    timescale: i32,
    ended: bool,
}

impl std::fmt::Debug for VideoToolboxVideo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VideoToolboxVideo")
            .field("codec", &self.codec)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

fn surfaces(
    video: &VideoTrack,
    output: VideoOutput,
    pixel_format: u32,
    format: YuvFormat,
) -> Option<Surfaces> {
    let VideoOutput::Surfaces { ten_bit } = output else {
        return None;
    };
    (SURFACE_FORMATS.contains(&pixel_format) && (ten_bit || format.bit_depth == 8)).then(|| {
        Surfaces {
            live: Arc::default(),
            cap: video.reorder_depth.unwrap_or(UNKNOWN_REORDER_DEPTH) + SURFACES_BEYOND_REORDER,
        }
    })
}

fn attributes(pixel_format: u32, surfaces: bool) -> CFRetained<CFDictionary<CFString, CFType>> {
    let pixel_format = sys::int(i64::from(pixel_format));
    let empty = CFDictionary::<CFString, CFType>::empty();
    // SAFETY: framework constants.
    let mut attributes: Vec<(&CFString, &CFType)> =
        vec![(unsafe { kCVPixelBufferPixelFormatTypeKey }, &pixel_format)];
    if surfaces {
        // SAFETY: framework constants.
        unsafe {
            attributes.push((kCVPixelBufferIOSurfacePropertiesKey, &empty));
            attributes.push((kCVPixelBufferMetalCompatibilityKey, sys::boolean(true)));
        }
    }
    dictionary(&attributes)
}

/// Opens a session of `kind` for `video`, and the kind `VideoToolbox` reports it chose.
fn start(
    video: &VideoTrack,
    timescale: i32,
    kind: BackendKind,
    output: VideoOutput,
) -> Result<(Open, BackendKind), BackendError> {
    let picture = picture(video)?;
    let (pixel_format, format) = picture.output()?;
    if matches!(video.codec, VideoCodec::Vp9 | VideoCodec::Av1) {
        register_supplemental_decoders();
    }
    let description = description(video)?;
    let surfaces = surfaces(video, output, pixel_format, format);
    let attributes = attributes(pixel_format, surfaces.is_some());
    let outputs = Box::new(Mutex::new(Outputs {
        layout: Layout {
            pixel_format,
            format,
            window: sps_window(video),
        },
        surfaces,
        timescale,
        frames: VecDeque::new(),
        error: None,
        copy_error: None,
    }));
    // SAFETY: framework constants.
    let specification = unsafe {
        match kind {
            BackendKind::Hardware => dictionary(&[(
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                sys::boolean(true),
            )]),
            BackendKind::Software => dictionary(&[(
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
                sys::boolean(false),
            )]),
        }
    };
    let callback = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(decoded),
        decompressionOutputRefCon: ptr::from_ref::<Mutex<Outputs>>(&outputs).cast_mut().cast(),
    };
    let mut session: *mut VTDecompressionSession = ptr::null_mut();
    // SAFETY: the dictionaries hold the documented value types, the callback's refcon stays
    // valid while the session lives, and `session` is a valid out pointer.
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            &description,
            Some(specification.as_opaque()),
            Some(attributes.as_opaque()),
            &raw const callback,
            NonNull::from(&mut session),
        )
    };
    let kind_name = match kind {
        BackendKind::Hardware => "hardware",
        BackendKind::Software => "software",
    };
    let session = NonNull::new(session)
        .filter(|_| status == 0)
        .ok_or_else(|| {
            let profile = if mpeg4_advanced_simple(video) {
                ", Advanced Simple Profile"
            } else {
                ""
            };
            BackendError::Unsupported(format!(
                "VideoToolbox here has no {kind_name} {} decoder for this stream ({}{profile})",
                codec_name(video.codec),
                sys::status(status)
            ))
        })?;
    // SAFETY: a successful create returns a +1 reference.
    let session = Session(unsafe { CFRetained::from_raw(session) });
    let kind = if on_hardware(&session.0) {
        BackendKind::Hardware
    } else {
        BackendKind::Software
    };
    // The software H.264 decoder opens sessions for streams beyond 8-bit 4:2:0 (High 10,
    // High 4:2:2, High 4:4:4 Predictive) and then fails every picture with -8969; hardware
    // decoders refuse what they cannot read here, when the session is created.
    if video.codec == VideoCodec::H264
        && kind == BackendKind::Software
        && (picture.depth > 8 || picture.chroma != 1)
    {
        return Err(BackendError::Unsupported(format!(
            "VideoToolbox's software H.264 decoder reads 8-bit 4:2:0, not {}-bit with chroma \
             format {}",
            picture.depth, picture.chroma
        )));
    }
    let open = Open {
        session,
        description: Description(description),
        outputs,
    };
    Ok((open, kind))
}

/// The track `video` with the `vpcC` record its first packet's key frame declares.
fn with_vp9_record(video: &VideoTrack, packet: &Packet) -> Result<VideoTrack, BackendError> {
    let format = vp9_format(&packet.data).ok_or_else(|| {
        BackendError::Corrupt("the VP9 stream does not start with a readable key frame".into())
    })?;
    if format.subsampling == (false, true) {
        return Err(BackendError::Unsupported(
            "VP9 with 4:4:0 chroma: VideoToolbox outputs 4:2:0, 4:2:2 and 4:4:4".into(),
        ));
    }
    let mut video = video.clone();
    video.codec_private = Bytes::copy_from_slice(&format.vpcc_record(video.color));
    Ok(video)
}

impl Open {
    fn outputs(&self) -> std::sync::MutexGuard<'_, Outputs> {
        self.outputs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl VideoToolboxVideo {
    /// A session of `kind` for `track` that hands pictures over as `output` says; its kind is
    /// the one `VideoToolbox` reports it chose.
    ///
    /// # Errors
    /// [`BackendError::Unsupported`] when no decoder of that kind opens for the track.
    pub fn open(
        track: &TrackInfo,
        kind: BackendKind,
        output: VideoOutput,
    ) -> Result<Self, BackendError> {
        let video = track
            .video
            .clone()
            .ok_or_else(|| BackendError::Unsupported("not a video track".into()))?;
        let timescale = i32::try_from(track.timescale.max(1)).unwrap_or(i32::MAX);
        let (open, kind) = if video.codec == VideoCodec::Vp9 && video.codec_private.is_empty() {
            (None, kind)
        } else {
            let (open, kind) = start(&video, timescale, kind, output)?;
            (Some(open), kind)
        };
        Ok(Self {
            open,
            codec: video.codec,
            video,
            kind,
            output,
            timescale,
            ended: false,
        })
    }

    /// Opens the session from `packet` when the track's record was empty.
    fn open_at(&mut self, packet: &Packet) -> Result<(), BackendError> {
        if self.open.is_none() {
            let video = with_vp9_record(&self.video, packet)?;
            let (open, kind) = start(&video, self.timescale, self.kind, self.output)?;
            self.kind = kind;
            self.open = Some(open);
        }
        Ok(())
    }

    fn error(&self, status: i32, during: &str) -> BackendError {
        let reason = format!(
            "VideoToolbox {} {during} failed ({})",
            codec_name(self.codec),
            sys::status(status)
        );
        match status {
            sys::INVALID_SESSION | sys::DECODER_NOT_AVAILABLE_NOW => {
                BackendError::SessionLost(reason)
            }
            sys::BAD_DATA | sys::CODEC_BAD_DATA | sys::REFERENCE_MISSING => {
                BackendError::Corrupt(reason)
            }
            sys::NO_DECODER | sys::UNSUPPORTED_DATA_FORMAT => BackendError::Unsupported(reason),
            _ if self.kind == BackendKind::Hardware => BackendError::HardwarePicture(reason),
            _ => BackendError::Failed(reason),
        }
    }

    /// The failure the callback recorded since the last call, if any.
    fn take_callback_error(&self, during: &str) -> Result<(), BackendError> {
        let Some(open) = &self.open else {
            return Ok(());
        };
        let (status, copy) = {
            let mut outputs = open.outputs();
            (outputs.error.take(), outputs.copy_error.take())
        };
        if let Some(status) = status {
            return Err(self.error(status, during));
        }
        copy.map_or(Ok(()), |reason| Err(BackendError::Failed(reason)))
    }

    fn sample(
        &self,
        open: &Open,
        packet: &Packet,
    ) -> Result<CFRetained<CMSampleBuffer>, BackendError> {
        let failed = |what: &str, status: i32| {
            BackendError::Failed(format!("{what} failed ({})", sys::status(status)))
        };
        let length = packet.data.len();
        let mut block: *mut CMBlockBuffer = ptr::null_mut();
        // SAFETY: a null memory block makes CoreMedia allocate `length` bytes now.
        let status = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                ptr::null_mut(),
                length,
                None,
                ptr::null(),
                0,
                length,
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            )
        };
        let block = NonNull::new(block)
            .filter(|_| status == 0)
            .ok_or_else(|| failed("allocating a packet", status))?;
        // SAFETY: a successful create returns a +1 reference.
        let block = unsafe { CFRetained::from_raw(block) };
        let source = NonNull::from(&packet.data[..]).cast::<c_void>();
        // SAFETY: the block holds `length` bytes and `source` points at `length` bytes.
        let status = unsafe { CMBlockBuffer::replace_data_bytes(source, &block, 0, length) };
        if status != 0 {
            return Err(failed("copying a packet", status));
        }
        let time = |value: i64| CMTime {
            value,
            timescale: self.timescale,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        let timing = CMSampleTimingInfo {
            duration: if packet.duration > 0 {
                time(packet.duration)
            } else {
                CMTime {
                    value: 0,
                    timescale: 0,
                    flags: CMTimeFlags::empty(),
                    epoch: 0,
                }
            },
            presentationTimeStamp: time(packet.pts),
            decodeTimeStamp: time(packet.dts),
        };
        let mut sample: *mut CMSampleBuffer = ptr::null_mut();
        // SAFETY: one sample of `length` bytes with one timing entry; `sample` is a valid out
        // pointer.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&open.description.0),
                1,
                1,
                &raw const timing,
                1,
                &raw const length,
                NonNull::from(&mut sample),
            )
        };
        let sample = NonNull::new(sample)
            .filter(|_| status == 0)
            .ok_or_else(|| failed("wrapping a packet", status))?;
        // SAFETY: a successful create returns a +1 reference.
        Ok(unsafe { CFRetained::from_raw(sample) })
    }

    /// Emits the pictures the decoder holds back and waits for every callback.
    fn complete(&self, during: &str) -> Result<(), BackendError> {
        let Some(open) = &self.open else {
            return Ok(());
        };
        // SAFETY: the session is live.
        let status = unsafe { open.session.0.finish_delayed_frames() };
        if status != 0 {
            return Err(self.error(status, during));
        }
        // SAFETY: the session is live.
        let status = unsafe { open.session.0.wait_for_asynchronous_frames() };
        if status != 0 {
            return Err(self.error(status, during));
        }
        Ok(())
    }
}

/// Whether `VideoToolbox` chose a hardware decoder for `session`.
fn on_hardware(session: &VTDecompressionSession) -> bool {
    let mut value: *const CFBoolean = ptr::null();
    // SAFETY: the property is a `CFBoolean`, returned +1 into `value`.
    let status = unsafe {
        VTSessionCopyProperty(
            session,
            kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
            None,
            (&raw mut value).cast(),
        )
    };
    let Some(value) = NonNull::new(value.cast_mut()).filter(|_| status == 0) else {
        return false;
    };
    // SAFETY: a copied property is a +1 reference.
    let value = unsafe { CFRetained::from_raw(value) };
    value.as_bool()
}

impl VideoDecodeBackend for VideoToolboxVideo {
    fn kind(&self) -> BackendKind {
        self.kind
    }

    fn name(&self) -> Option<&str> {
        Some("videotoolbox")
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        if packet.data.is_empty() {
            return Ok(Submit::Accepted);
        }
        self.open_at(packet)?;
        let Some(open) = &self.open else {
            return Err(BackendError::Failed("no session".into()));
        };
        let sample = self.sample(open, packet)?;
        let mut info = VTDecodeInfoFlags::empty();
        // SAFETY: the sample buffer is live; synchronous decoding calls back before returning.
        let status = unsafe {
            open.session.0.decode_frame(
                &sample,
                VTDecodeFrameFlags::empty(),
                ptr::null_mut(),
                &raw mut info,
            )
        };
        if status != 0 {
            open.outputs().error = None;
            return Err(self.error(status, "decode"));
        }
        self.take_callback_error("decode")?;
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        self.take_callback_error("decode")?;
        let frame = self
            .open
            .as_ref()
            .and_then(|open| open.outputs().frames.pop_front());
        Ok(match frame {
            Some(frame) => Poll::Frame(frame),
            None if self.ended => Poll::Drained,
            None => Poll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.complete("drain")?;
        self.ended = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        let completed = self.complete("flush");
        if let Some(open) = &self.open {
            let mut outputs = open.outputs();
            outputs.frames.clear();
            outputs.error = None;
            outputs.copy_error = None;
        }
        self.ended = false;
        completed
    }
}

/// How sessions hand decoded pictures over.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VideoOutput {
    /// Planes copied into memory.
    #[default]
    Cpu,
    /// [`AppleSurface`] frames where the renderer samples the pixel buffer in place, copies
    /// otherwise; `ten_bit` says whether 10-bit tracks may use them too.
    ///
    /// A session keeps at most its track's reorder depth plus four surfaces alive (sixteen plus
    /// four when the depth is unknown) and copies the pictures beyond them, so it never waits on
    /// a frame the host holds.
    Surfaces {
        /// Whether 10-bit tracks hand over surfaces.
        ten_bit: bool,
    },
}

/// Opens `VideoToolbox` video sessions.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppleVideo {
    /// How sessions hand pictures over.
    pub output: VideoOutput,
}

impl VideoBackends for AppleVideo {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        Ok(Box::new(VideoToolboxVideo::open(track, kind, self.output)?))
    }
}

#[cfg(test)]
#[path = "video_surface_tests.rs"]
mod surface_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alpha2_backend_conformance::corpus;
    use alpha2_container::{TrackKind, VideoTrack};
    use alpha2_host_media::video_stream::{BackendError, StreamOptions, VideoStream};
    use alpha2_media::DecodeError;
    use bytes::Bytes;

    use super::{
        AppleVideo, Extended, PlaneBounds, PlaneCopy, Rect, Region, Window, in_place, picture,
        plane_copy, region,
    };

    fn corpus_video(name: &str) -> VideoTrack {
        let reader = alpha2_container::open(&corpus(name)).expect(name);
        let index = alpha2_container::default_track(reader.tracks(), TrackKind::Video).expect(name);
        reader.tracks()[index].video.clone().expect(name)
    }

    #[test]
    fn h264_depth_and_chroma_come_from_the_sps() {
        for (name, depth, chroma) in [
            ("h264-bt709-copy.mp4", 8, 1),
            ("h264-high10.mp4", 10, 1),
            ("hdr-pq.mp4", 10, 1),
        ] {
            let picture = picture(&corpus_video(name)).expect(name);
            assert_eq!((picture.depth, picture.chroma), (depth, chroma), "{name}");
        }
    }

    #[test]
    fn an_sps_whose_depth_overflows_is_refused_as_unreadable() {
        // `bit_depth_luma_minus8` is the largest Exp-Golomb value 32 bits hold.
        let sps = [
            0x67, 0x64, 0x00, 0x0a, 0xa0, 0x00, 0x00, 0x00, 0x1f, 0xff, 0xff, 0xff, 0xe0,
        ];
        let mut record = vec![1, 0x64, 0x00, 0x0a, 0xff, 0xe1, 0, 13];
        record.extend_from_slice(&sps);
        record.extend_from_slice(&[1, 0, 4, 0x68, 0xce, 0x3c, 0x80]);
        let mut video = corpus_video("h264-bt709-copy.mp4");
        video.codec_private = Bytes::from(record);
        assert_eq!(
            picture(&video),
            Err(BackendError::Unsupported(
                "an unreadable H.264 configuration".into()
            ))
        );
        // The corpus stream with that SPS field, through a whole stream open.
        let opened = VideoStream::open_file(
            &corpus("hostile/container_mp4/avc-sps-depth-overflow"),
            Arc::new(AppleVideo::default()),
            StreamOptions::default(),
        );
        assert!(
            matches!(opened, Err(DecodeError::Unsupported(_))),
            "{opened:?}"
        );
    }

    const fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    const fn extended(left: usize, right: usize, top: usize, bottom: usize) -> Extended {
        Extended {
            left,
            right,
            top,
            bottom,
        }
    }

    /// An SPS coding 128x96 that crops 8 columns on the left and 6 rows at the top.
    const CROPPED: Window = Window {
        coded: (128, 96),
        visible: rect(8, 6, 120, 90),
    };

    #[test]
    fn a_cropped_buffer_at_the_coded_origin_reads_the_coded_picture() {
        assert_eq!(
            region((120, 90), extended(0, 8, 0, 6), Some(CROPPED)),
            Region {
                before: (0, 0),
                size: (128, 96),
                visible: CROPPED.visible,
            }
        );
    }

    #[test]
    fn a_window_in_place_reads_the_crop_before_the_base_address() {
        assert_eq!(
            region((120, 90), extended(8, 0, 6, 0), Some(CROPPED)),
            Region {
                before: (8, 6),
                size: (128, 96),
                visible: CROPPED.visible,
            }
        );
    }

    #[test]
    fn decoder_margins_around_the_coded_picture_are_not_read() {
        let window = Window {
            coded: (320, 184),
            visible: rect(0, 0, 320, 180),
        };
        assert_eq!(
            region((320, 180), extended(71, 71, 71, 75), Some(window)),
            Region {
                before: (0, 0),
                size: (320, 184),
                visible: window.visible,
            }
        );
    }

    #[test]
    fn a_whole_coded_buffer_shows_the_window() {
        assert_eq!(
            region((128, 96), Extended::default(), Some(CROPPED)).visible,
            CROPPED.visible
        );
    }

    #[test]
    fn only_a_window_inside_the_buffer_from_its_base_address_is_sampled_in_place() {
        let cases = [
            ("left crop", (120, 90), extended(0, 8, 0, 6), CROPPED, false),
            (
                "window in place",
                (120, 90),
                extended(8, 0, 6, 0),
                CROPPED,
                false,
            ),
            (
                "whole coded buffer",
                (128, 96),
                Extended::default(),
                CROPPED,
                true,
            ),
            (
                "top crop",
                (128, 88),
                extended(0, 0, 0, 8),
                Window {
                    coded: (128, 96),
                    visible: rect(0, 8, 128, 88),
                },
                false,
            ),
            (
                "bottom crop",
                (128, 90),
                extended(0, 0, 0, 6),
                Window {
                    coded: (128, 96),
                    visible: rect(0, 0, 128, 90),
                },
                true,
            ),
        ];
        for (name, size, extended, window, sampled) in cases {
            let region = region(size, extended, Some(window));
            assert_eq!(in_place(size, &region), sampled, "{name}: {region:?}");
        }
        assert!(in_place(
            (64, 48),
            &region((64, 48), extended(4, 4, 4, 4), None)
        ));
    }

    #[test]
    fn a_buffer_that_holds_no_coded_picture_reads_its_own_pixels() {
        let own = Region {
            before: (0, 0),
            size: (64, 48),
            visible: rect(0, 0, 64, 48),
        };
        assert_eq!(region((64, 48), Extended::default(), Some(CROPPED)), own);
        assert_eq!(region((64, 48), extended(4, 4, 4, 4), None), own);
    }

    #[test]
    fn region_overflow_falls_back_to_buffer_own_pixels() {
        let own = Region {
            before: (0, 0),
            size: (120, 90),
            visible: rect(0, 0, 120, 90),
        };
        assert_eq!(
            region((120, 90), extended(0, usize::MAX, 0, 6), Some(CROPPED)),
            own
        );
        assert_eq!(
            region((120, 90), extended(8, 0, 6, usize::MAX), Some(CROPPED)),
            own
        );
    }

    #[test]
    fn plane_copy_computes_valid_luma_and_chroma_layouts() {
        let cropped = region((120, 90), extended(8, 0, 6, 0), Some(CROPPED));
        let luma = plane_copy(
            0,
            cropped,
            PlaneBounds {
                width: 120,
                height: 90,
                stride: 128,
                extended: extended(8, 0, 6, 0),
            },
            (0, 0),
            1,
            1,
        );
        assert_eq!(
            luma,
            Ok(PlaneCopy {
                columns: 128,
                rows: 96,
                offset: 6 * 128 + 8,
                length: 128 * 95 + 128,
                total: 128 * 96,
            })
        );
        let chroma = plane_copy(
            1,
            cropped,
            PlaneBounds {
                width: 60,
                height: 45,
                stride: 256,
                extended: extended(8, 0, 6, 0),
            },
            (1, 1),
            2,
            2,
        );
        assert_eq!(
            chroma,
            Ok(PlaneCopy {
                columns: 64,
                rows: 48,
                offset: 3 * 256 + 4 * 4,
                length: 256 * 47 + 64 * 4,
                total: 256 * 48,
            })
        );
    }

    #[test]
    fn plane_copy_rejects_out_of_bounds_inputs() {
        let base_region = Region {
            before: (8, 6),
            size: (128, 96),
            visible: CROPPED.visible,
        };
        let valid_bounds = PlaneBounds {
            width: 120,
            height: 90,
            stride: 128,
            extended: extended(8, 0, 6, 0),
        };
        let invalid_bounds = [
            PlaneBounds {
                extended: extended(4, 0, 6, 0),
                ..valid_bounds
            },
            PlaneBounds {
                extended: extended(8, 0, 2, 0),
                ..valid_bounds
            },
            PlaneBounds {
                height: 80,
                ..valid_bounds
            },
            PlaneBounds {
                width: 100,
                ..valid_bounds
            },
            PlaneBounds {
                stride: 64,
                ..valid_bounds
            },
        ];
        for bounds in invalid_bounds {
            assert!(plane_copy(0, base_region, bounds, (0, 0), 1, 1).is_err());
        }
        assert!(
            plane_copy(
                0,
                Region {
                    before: (0, 0),
                    size: (128, 0),
                    visible: rect(0, 0, 128, 0),
                },
                valid_bounds,
                (0, 0),
                1,
                1,
            )
            .is_err()
        );
    }

    #[test]
    fn plane_copy_rejects_arithmetic_overflow_inputs() {
        let cases = [
            (
                Region {
                    before: (0, 0),
                    size: (usize::MAX, 2),
                    visible: rect(0, 0, 1, 1),
                },
                PlaneBounds {
                    width: usize::MAX,
                    height: 2,
                    stride: usize::MAX,
                    extended: Extended::default(),
                },
                2,
                2,
            ),
            (
                Region {
                    before: (0, 1),
                    size: (1, 2),
                    visible: rect(0, 0, 1, 1),
                },
                PlaneBounds {
                    width: 1,
                    height: 2,
                    stride: isize::MAX.cast_unsigned(),
                    extended: extended(0, 0, 1, 0),
                },
                1,
                1,
            ),
            (
                Region {
                    before: (0, 2),
                    size: (1, 2),
                    visible: rect(0, 0, 1, 1),
                },
                PlaneBounds {
                    width: 1,
                    height: 2,
                    stride: isize::MAX.cast_unsigned() / 2 + 1,
                    extended: extended(0, 0, 2, 0),
                },
                1,
                1,
            ),
        ];
        for (region, bounds, components, sample) in cases {
            assert!(plane_copy(0, region, bounds, (0, 0), components, sample).is_err());
        }
    }
}
