use std::{fmt, ptr};

use alpha2_media::ChromaLocation;
use rsmpeg::{UnsafeDerefMut, avutil::AVFrame, ffi, swscale::SwsContext};

use crate::BridgeError;

/// Applies explicit matrix and range coefficients to a scaling context.
///
/// Coefficient arguments are `SWS_CS_*` constants. RGB endpoints still need
/// an explicit full-range flag.
fn configure_colorspace(
    context: &mut SwsContext,
    source_coefficients: i32,
    source_full_range: bool,
    destination_coefficients: i32,
    destination_full_range: bool,
) -> Result<(), BridgeError> {
    // SAFETY: the context is live and exclusively borrowed; both coefficient pointers refer to
    // static arrays owned by `libswscale`.
    let result = unsafe {
        ffi::sws_setColorspaceDetails(
            context.as_mut_ptr(),
            ffi::sws_getCoefficients(source_coefficients),
            i32::from(source_full_range),
            ffi::sws_getCoefficients(destination_coefficients),
            i32::from(destination_full_range),
            0,
            1 << 16,
            1 << 16,
        )
    };
    if result < 0 {
        Err(BridgeError::FfmpegCode(result))
    } else {
        Ok(())
    }
}

/// Row alignment in bytes of every `sws_scale` destination, the widest SIMD store (16 RGBA pixels).
const SCALER_DESTINATION_ALIGN: i32 = 64;

/// Converts frames of one size and pixel format into another pixel format at the same size.
///
/// `sws_scale` writes only into this type's own frame, with rows padded to 64 bytes and zero
/// filled, because some converters write whole blocks past a row's last pixel or skip the last
/// columns.
pub struct PackedScaler {
    context: SwsContext,
    width: i32,
    height: i32,
    source: ffi::AVPixelFormat,
    target: ffi::AVPixelFormat,
    pub(crate) destination: AVFrame,
}

impl PackedScaler {
    /// A scaler from `source` to `target` at `width`x`height`, with bilinear filtering. The
    /// locations say where subsampled chroma sits; [`ChromaLocation::Unspecified`] is centered.
    ///
    /// # Errors
    /// Returns an error when `libswscale` has no conversion between the formats or a frame of that
    /// size cannot be allocated.
    pub fn new(
        width: i32,
        height: i32,
        (source, source_chroma): (ffi::AVPixelFormat, ChromaLocation),
        (target, target_chroma): (ffi::AVPixelFormat, ChromaLocation),
    ) -> Result<Self, BridgeError> {
        if width <= 0 || height <= 0 {
            return Err(BridgeError::InvalidInput("scaler size is not positive"));
        }
        let context = scaling_context(
            (width, height),
            (source, source_chroma),
            (target, target_chroma),
        )?;
        let destination = padded_zeroed_frame(width, height, target)?;
        Ok(Self {
            context,
            width,
            height,
            source,
            target,
            destination,
        })
    }

    /// Applies explicit matrix and range coefficients (`SWS_CS_*` constants) to the conversion.
    /// RGB endpoints still need an explicit full-range flag.
    ///
    /// # Errors
    /// Returns an error when `libswscale` rejects the configuration.
    pub fn configure_colorspace(
        &mut self,
        source_coefficients: i32,
        source_full_range: bool,
        destination_coefficients: i32,
        destination_full_range: bool,
    ) -> Result<(), BridgeError> {
        configure_colorspace(
            &mut self.context,
            source_coefficients,
            source_full_range,
            destination_coefficients,
            destination_full_range,
        )
    }

    /// Converts `frame` and returns the target's planes packed without row padding, in plane
    /// order (the `av_image_copy_to_buffer` layout at alignment 1).
    ///
    /// # Errors
    /// Returns `InvalidInput` for a frame of another size or format than the scaler's, and an
    /// error when `libswscale` fails.
    pub fn convert(&mut self, frame: &AVFrame) -> Result<Vec<u8>, BridgeError> {
        self.check_source(frame)?;
        scale_into(&mut self.context, frame, &mut self.destination, self.height)?;
        // SAFETY: a pure size computation over plain values.
        let size =
            unsafe { ffi::av_image_get_buffer_size(self.target, self.width, self.height, 1) };
        let len = usize::try_from(size).map_err(|_| BridgeError::FfmpegCode(size))?;
        let mut packed = vec![0_u8; len];
        // SAFETY: `packed` holds exactly `size` bytes, and the destination frame's planes hold
        // `height` rows of the target format at their linesizes.
        let copied = unsafe {
            ffi::av_image_copy_to_buffer(
                packed.as_mut_ptr(),
                size,
                self.destination.data.as_ptr().cast(),
                self.destination.linesize.as_ptr(),
                self.target,
                self.width,
                self.height,
                1,
            )
        };
        if copied < 0 {
            return Err(BridgeError::FfmpegCode(copied));
        }
        Ok(packed)
    }

    /// Converts `frame` into a new frame of the target format with padded rows, for an encoder
    /// that keeps references to its input.
    ///
    /// # Errors
    /// As [`Self::convert`], and when the new frame cannot be allocated.
    pub fn convert_to_frame(&mut self, frame: &AVFrame) -> Result<AVFrame, BridgeError> {
        self.check_source(frame)?;
        let mut output = padded_zeroed_frame(self.width, self.height, self.target)?;
        scale_into(&mut self.context, frame, &mut output, self.height)?;
        Ok(output)
    }

    fn check_source(&self, frame: &AVFrame) -> Result<(), BridgeError> {
        if frame.width != self.width || frame.height != self.height || frame.format != self.source {
            return Err(BridgeError::InvalidInput(
                "frame size or format differs from the scaler's",
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for PackedScaler {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PackedScaler")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("source", &self.source)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

fn scaling_context(
    (width, height): (i32, i32),
    (source, source_chroma): (ffi::AVPixelFormat, ChromaLocation),
    (target, target_chroma): (ffi::AVPixelFormat, ChromaLocation),
) -> Result<SwsContext, BridgeError> {
    // SAFETY: `sws_alloc_context` takes no arguments; null is an allocation failure.
    let context = ptr::NonNull::new(unsafe { ffi::sws_alloc_context() })
        .ok_or(BridgeError::InvalidInput("cannot allocate a scaler"))?;
    // SAFETY: a live context from `sws_alloc_context` that nothing else owns.
    let mut context = unsafe { SwsContext::from_raw(context) };
    let resited = resites_chroma((source, source_chroma), (target, target_chroma));
    let mut flags = scaler_flags(width, height, source, target);
    if resited {
        flags |= ffi::SWS_FULL_CHR_H_INP;
    }
    let (source_x, source_y) = chroma_position(source_chroma);
    let (target_x, target_y) = chroma_position(target_chroma);
    // SAFETY: the context is live and exclusively owned, and its options may be set until
    // `sws_init_context`.
    let options = unsafe { context.deref_mut() };
    (options.src_w, options.src_h) = (width, height);
    (options.dst_w, options.dst_h) = (width, height);
    (options.src_format, options.dst_format) = (source, target);
    // `bindgen` types the enum `u32`, on MSVC `i32`.
    options.flags = u32::from_ne_bytes(flags.to_ne_bytes());
    (options.src_h_chr_pos, options.src_v_chr_pos) = (source_x, source_y);
    (options.dst_h_chr_pos, options.dst_v_chr_pos) = (target_x, target_y);
    let mut same = [0.0, 1.0, 0.0];
    let mut same = ffi::SwsVector {
        coeff: same.as_mut_ptr(),
        length: 3,
    };
    // `ff_get_unscaled_swscale` copies or averages chroma without looking at the positions, and
    // `sws_init_context` asks it only without a horizontal filter.
    let mut filter = ffi::SwsFilter {
        lumH: ptr::null_mut(),
        lumV: ptr::null_mut(),
        chrH: &raw mut same,
        chrV: ptr::null_mut(),
    };
    let filter = if resited {
        &raw mut filter
    } else {
        ptr::null_mut()
    };
    // SAFETY: the context is live and exclusively owned; the filter is null or points to vectors
    // that outlive the call, which reads them only to build its own coefficients.
    let result = unsafe { ffi::sws_init_context(context.as_mut_ptr(), filter, ptr::null_mut()) };
    if result < 0 {
        return Err(BridgeError::InvalidInput(
            "libswscale has no conversion between these pixel formats",
        ));
    }
    Ok(context)
}

/// Horizontal and vertical chroma position in 1/256 luma samples. -513 is `libswscale`'s unset
/// position, which it reads as centered.
const fn chroma_position(location: ChromaLocation) -> (i32, i32) {
    match location {
        ChromaLocation::Unspecified | ChromaLocation::Center => (-513, -513),
        ChromaLocation::Left => (0, -513),
        ChromaLocation::TopLeft => (0, 0),
    }
}

/// Whether the target's subsampled chroma needs another place than `libswscale`'s converters
/// without a filter give it: those keep the samples of a source with the same subsampling and
/// center the others.
fn resites_chroma(
    (source, source_chroma): (ffi::AVPixelFormat, ChromaLocation),
    (target, target_chroma): (ffi::AVPixelFormat, ChromaLocation),
) -> bool {
    let subsampling = |format| {
        // SAFETY: `av_pix_fmt_desc_get` accepts any value and returns null or a static descriptor.
        unsafe { ffi::av_pix_fmt_desc_get(format).as_ref() }.map_or((0, 0), |format| {
            (format.log2_chroma_w, format.log2_chroma_h)
        })
    };
    let (from, to) = (
        chroma_position(source_chroma),
        chroma_position(target_chroma),
    );
    let centered = chroma_position(ChromaLocation::Center);
    let (source, target) = (subsampling(source), subsampling(target));
    if target == (0, 0) {
        return false;
    }
    if source == target {
        from != to
    } else {
        to != centered || (source != (0, 0) && from != centered)
    }
}

/// Bilinear, plus accurate rounding where `libswscale` would otherwise pick its unscaled
/// 4:2:0/4:2:2-to-RGB converter for an odd width: its C version never writes the last column.
fn scaler_flags(
    width: i32,
    height: i32,
    source: ffi::AVPixelFormat,
    target: ffi::AVPixelFormat,
) -> ffi::SwsFlags {
    let unscaled_rgb_source = matches!(
        source,
        ffi::AV_PIX_FMT_YUV420P | ffi::AV_PIX_FMT_YUV422P | ffi::AV_PIX_FMT_YUVA420P
    );
    // SAFETY: `av_pix_fmt_desc_get` accepts any value and returns null or a static descriptor.
    let rgb_target = unsafe { ffi::av_pix_fmt_desc_get(target).as_ref() }
        .is_some_and(|descriptor| descriptor.flags & u64::from(ffi::AV_PIX_FMT_FLAG_RGB) != 0);
    if unscaled_rgb_source && rgb_target && height % 2 == 0 && width % 2 == 1 {
        ffi::SWS_BILINEAR | ffi::SWS_ACCURATE_RND
    } else {
        ffi::SWS_BILINEAR
    }
}

/// A frame of `format` with rows aligned to [`SCALER_DESTINATION_ALIGN`], every byte zero.
fn padded_zeroed_frame(
    width: i32,
    height: i32,
    format: ffi::AVPixelFormat,
) -> Result<AVFrame, BridgeError> {
    let mut frame = AVFrame::new();
    frame.set_format(format);
    frame.set_width(width);
    frame.set_height(height);
    frame.get_buffer(SCALER_DESTINATION_ALIGN)?;
    for buffer in frame.buf {
        // SAFETY: a non-null `AVFrame::buf` entry is live, and this new frame is its only owner.
        if let Some(buffer) = unsafe { buffer.as_ref() } {
            // SAFETY: as above.
            unsafe { ptr::write_bytes(buffer.data, 0, buffer.size) };
        }
    }
    Ok(frame)
}

/// The workspace's only `sws_scale` call. `destination` is a frame from [`padded_zeroed_frame`]
/// of the context's target format and size.
fn scale_into(
    context: &mut SwsContext,
    source: &AVFrame,
    destination: &mut AVFrame,
    height: i32,
) -> Result<(), BridgeError> {
    // SAFETY: the context is exclusively borrowed and was made for this size and both formats,
    // the source planes belong to the live `source`, and the destination planes belong to a frame
    // this crate allocated for the target format and size with padded rows.
    let rows = unsafe {
        ffi::sws_scale(
            context.as_mut_ptr(),
            source.data.as_ptr().cast(),
            source.linesize.as_ptr(),
            0,
            height,
            destination.data.as_ptr().cast(),
            destination.linesize.as_ptr(),
        )
    };
    if rows < 0 {
        return Err(BridgeError::FfmpegCode(rows));
    }
    if rows != height {
        return Err(BridgeError::InvalidInput(
            "libswscale wrote fewer rows than the frame has",
        ));
    }
    Ok(())
}
