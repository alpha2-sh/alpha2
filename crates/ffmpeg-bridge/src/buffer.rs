use std::{fmt, ptr, slice};

use rsmpeg::{avcodec::AVCodecParameters, avutil::AVFrame, ffi};

use crate::BridgeError;

/// The rotation a display matrix asks for, in `FFmpeg`'s convention.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DisplayRotation {
    /// Counter-clockwise angle in degrees, in `[-180, 180]`.
    pub counter_clockwise_degrees: f64,
    /// Whether the matrix also mirrors: this rotation followed by a horizontal flip.
    pub flipped: bool,
}

fn coded_side_data(parameters: &AVCodecParameters) -> &[ffi::AVPacketSideData] {
    let count = usize::try_from(parameters.nb_coded_side_data).unwrap_or(0);
    if count == 0 || count > 64 || parameters.coded_side_data.is_null() {
        return &[];
    }
    // SAFETY: the borrowed parameters own exactly `nb_coded_side_data` entries.
    unsafe { slice::from_raw_parts(parameters.coded_side_data, count) }
}

/// The columns and rows a container hides at each side of a stream's pictures.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamCrop {
    /// Hidden rows at the top.
    pub top: u32,
    /// Hidden rows at the bottom.
    pub bottom: u32,
    /// Hidden columns at the left.
    pub left: u32,
    /// Hidden columns at the right.
    pub right: u32,
}

/// Reads the crop a container declares beside the codec's own (MP4's `clap`, Matroska's
/// `PixelCrop` elements), all zero without one.
#[must_use]
pub fn stream_crop(parameters: &AVCodecParameters) -> StreamCrop {
    let Some(entry) = coded_side_data(parameters).iter().find(|entry| {
        entry.type_ == ffi::AV_PKT_DATA_FRAME_CROPPING
            && entry.size >= 4 * size_of::<u32>()
            && !entry.data.is_null()
    }) else {
        return StreamCrop::default();
    };
    // SAFETY: the matching side-data entry was validated to hold four 32-bit counts.
    let bytes = unsafe { slice::from_raw_parts(entry.data, 4 * size_of::<u32>()) };
    let side = |index: usize| {
        let at = index * size_of::<u32>();
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    };
    StreamCrop {
        top: side(0),
        bottom: side(1),
        left: side(2),
        right: side(3),
    }
}

/// Reads a stream display matrix.
#[must_use]
pub fn display_rotation(parameters: &AVCodecParameters) -> Option<DisplayRotation> {
    let matrix = coded_side_data(parameters).iter().find(|entry| {
        entry.type_ == ffi::AV_PKT_DATA_DISPLAYMATRIX
            && entry.size >= 9 * size_of::<i32>()
            && !entry.data.is_null()
    })?;
    // SAFETY: the matching side-data entry was validated to hold a complete 3x3 display matrix.
    unsafe { matrix_rotation(matrix.data) }
}

/// Reads a frame's display matrix, such as the JPEG decoder attaches for Exif `Orientation`.
#[must_use]
pub fn frame_display_rotation(frame: &AVFrame) -> Option<DisplayRotation> {
    // SAFETY: `frame` is a live frame; the returned entry, if any, is owned by it for this borrow.
    let entry =
        unsafe { ffi::av_frame_get_side_data(frame.as_ptr(), ffi::AV_FRAME_DATA_DISPLAYMATRIX) };
    if entry.is_null() {
        return None;
    }
    // SAFETY: a non-null entry returned by `av_frame_get_side_data` is a valid side-data record.
    let entry = unsafe { &*entry };
    if entry.size < 9 * size_of::<i32>() || entry.data.is_null() {
        return None;
    }
    // SAFETY: the entry was validated to hold a complete 3x3 display matrix.
    unsafe { matrix_rotation(entry.data) }
}

/// # Safety
/// `data` must point at nine readable `i32`s, aligned or not.
unsafe fn matrix_rotation(data: *const u8) -> Option<DisplayRotation> {
    let mut aligned = [0_i32; 9];
    // SAFETY: the caller guarantees a complete 3x3 matrix; a byte copy needs no alignment.
    unsafe {
        ptr::copy_nonoverlapping(
            data,
            aligned.as_mut_ptr().cast::<u8>(),
            size_of::<[i32; 9]>(),
        );
    }
    // `av_display_rotation_get` is meaningless for a mirroring matrix (negative 2x2 determinant),
    // so remove the horizontal flip first.
    let determinant = i64::from(aligned[0]) * i64::from(aligned[4])
        - i64::from(aligned[1]) * i64::from(aligned[3]);
    let flipped = determinant < 0;
    if flipped {
        // SAFETY: `aligned` is a complete, correctly aligned 3x3 matrix.
        unsafe { ffi::av_display_matrix_flip(aligned.as_mut_ptr(), 1, 0) };
    }
    // SAFETY: `aligned` is a complete, correctly aligned 3x3 display matrix.
    let angle = unsafe { ffi::av_display_rotation_get(aligned.as_ptr()) };
    angle.is_finite().then_some(DisplayRotation {
        counter_clockwise_degrees: angle,
        flipped,
    })
}

pub(crate) const fn size_of<T>() -> usize {
    std::mem::size_of::<T>()
}

/// A reusable `FFmpeg` YUV420P frame the caller writes into directly.
///
/// Avoids [`crate::yuv420p_frame`]'s per-frame allocation and copy.
/// [`Yuv420pFrameBuffer::begin_write`] returns plane memory once `FFmpeg` stops sharing the
/// buffer; a shared buffer stays with its holder and is replaced by zeroed memory.
pub struct Yuv420pFrameBuffer {
    frame: AVFrame,
    width: usize,
    height: usize,
    /// Each plane's visible bytes per row and rows, from the pixel format descriptor.
    planes: Vec<(usize, usize)>,
}

/// Writable plane memory for one reusable frame.
pub struct Yuv420pFramePlanes<'a> {
    /// Luma rows, `y_stride` bytes apart.
    pub y: &'a mut [u8],
    /// Distance between luma rows.
    pub y_stride: usize,
    /// Blue-difference chroma rows, `chroma_stride` bytes apart.
    pub u: &'a mut [u8],
    /// Red-difference chroma rows, `chroma_stride` bytes apart.
    pub v: &'a mut [u8],
    /// Distance between chroma rows.
    pub chroma_stride: usize,
}

impl Yuv420pFrameBuffer {
    /// Allocates one reusable frame for this exact coded size.
    ///
    /// # Errors
    /// Returns an error for a non-positive size or a failed allocation.
    pub fn new(width: i32, height: i32) -> Result<Self, BridgeError> {
        Self::with_format(width, height, ffi::AV_PIX_FMT_YUV420P)
    }

    /// Allocates one reusable frame of `format`; each plane's row bytes and rows come from the
    /// format's descriptor.
    ///
    /// # Errors
    /// Returns an error for a non-positive size, a format without planes, or a failed allocation.
    pub fn with_format(
        width: i32,
        height: i32,
        format: ffi::AVPixelFormat,
    ) -> Result<Self, BridgeError> {
        let coded_width = usize::try_from(width)
            .map_err(|_| BridgeError::InvalidInput("negative frame width"))?;
        let coded_height = usize::try_from(height)
            .map_err(|_| BridgeError::InvalidInput("negative frame height"))?;
        if coded_width == 0 || coded_height == 0 {
            return Err(BridgeError::InvalidInput("empty frame"));
        }
        let planes = plane_geometry(format, width, height)?;
        let frame = zeroed_frame(width, height, format)?;
        for (index, &(row_bytes, _)) in planes.iter().enumerate() {
            if frame.data[index].is_null()
                || plane_stride(frame.linesize[index], row_bytes).is_err()
            {
                return Err(BridgeError::InvalidInput(
                    "the frame's planes do not match its pixel format",
                ));
            }
        }
        Ok(Self {
            frame,
            width: coded_width,
            height: coded_height,
            planes,
        })
    }

    /// Each plane's visible bytes per row and rows, in `FFmpeg`'s plane order.
    #[must_use]
    pub fn planes(&self) -> &[(usize, usize)] {
        &self.planes
    }

    /// Each plane's memory and stride after making the frame unshared, for any format.
    ///
    /// # Errors
    /// As [`Self::begin_write`].
    pub fn begin_write_planes(&mut self) -> Result<Vec<(&mut [u8], usize)>, BridgeError> {
        self.make_writable()?;
        let mut written = Vec::with_capacity(self.planes.len());
        for (index, &(row_bytes, rows)) in self.planes.iter().enumerate() {
            let stride = plane_stride(self.frame.linesize[index], row_bytes)?;
            // SAFETY: `writable_plane` checks the rows lie in one of the frame's buffers, and
            // `make_writable` left this frame their sole owner.
            let plane = unsafe { writable_plane(&self.frame, index, stride, row_bytes, rows)? };
            written.push((plane, stride));
        }
        Ok(written)
    }

    /// Whether another reference, such as an encoder's, still holds this frame's memory.
    ///
    /// # Errors
    /// Returns an error when `FFmpeg` cannot tell.
    pub fn is_shared(&self) -> Result<bool, BridgeError> {
        Ok(!self.frame.is_writable().map_err(BridgeError::Ffmpeg)?)
    }

    fn make_writable(&mut self) -> Result<(), BridgeError> {
        if self.is_shared()? {
            let mut replacement =
                zeroed_frame(self.frame.width, self.frame.height, self.frame.format)?;
            // SAFETY: both frames are live, `replacement` unshared and `self.frame` only read.
            let status =
                unsafe { ffi::av_frame_copy_props(replacement.as_mut_ptr(), self.frame.as_ptr()) };
            if status < 0 {
                return Err(BridgeError::FfmpegCode(status));
            }
            self.frame = replacement;
        }
        Ok(())
    }

    /// Luma width and height in pixels.
    #[must_use]
    pub const fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Returns the plane memory to overwrite, after making the frame unshared.
    ///
    /// # Errors
    /// Returns an error when the buffer cannot be made writable or its planes changed layout.
    pub fn begin_write(&mut self) -> Result<Yuv420pFramePlanes<'_>, BridgeError> {
        if self.frame.format != ffi::AV_PIX_FMT_YUV420P {
            return Err(BridgeError::InvalidInput("the frame is not YUV420P"));
        }
        let mut planes = self.begin_write_planes()?.into_iter();
        let (Some((y, y_stride)), Some((u, u_stride)), Some((v, v_stride))) =
            (planes.next(), planes.next(), planes.next())
        else {
            return Err(BridgeError::InvalidInput("the frame is not YUV420P"));
        };
        if u_stride != v_stride {
            return Err(BridgeError::InvalidInput("mismatched chroma strides"));
        }
        Ok(Yuv420pFramePlanes {
            y,
            y_stride,
            u,
            v,
            chroma_stride: u_stride,
        })
    }

    /// Stamps the presentation timestamp this frame will be encoded with.
    pub fn set_presentation(&mut self, pts: i64, time_base: ffi::AVRational) {
        self.frame.set_pts(pts);
        self.frame.set_time_base(time_base);
    }

    /// The frame to hand to an encoder.
    #[must_use]
    pub const fn frame(&self) -> &AVFrame {
        &self.frame
    }

    /// Bytes of the visible planes, without row padding.
    #[must_use]
    pub fn visible_bytes(&self) -> usize {
        if self.planes.is_empty() {
            let chroma = self.width.div_ceil(2) * self.height.div_ceil(2);
            return self.width * self.height + 2 * chroma;
        }
        self.planes
            .iter()
            .map(|&(row_bytes, rows)| row_bytes * rows)
            .sum()
    }

    /// Coded luma dimensions this buffer was allocated for.
    #[must_use]
    pub const fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }
}

/// A frame of `format` with tightly packed rows, every byte of it zero.
pub(crate) fn zeroed_frame(
    width: i32,
    height: i32,
    format: ffi::AVPixelFormat,
) -> Result<AVFrame, BridgeError> {
    let mut frame = AVFrame::new();
    frame.set_format(format);
    frame.set_width(width);
    frame.set_height(height);
    frame.get_buffer(1)?;
    for buffer in frame.buf {
        // SAFETY: a non-null `AVFrame::buf` entry is live, and this new frame is its only owner.
        if let Some(buffer) = unsafe { buffer.as_ref() } {
            // SAFETY: as above.
            unsafe { ptr::write_bytes(buffer.data, 0, buffer.size) };
        }
    }
    Ok(frame)
}

impl fmt::Debug for Yuv420pFrameBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Yuv420pFrameBuffer")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

pub(crate) fn plane_stride(linesize: i32, width: usize) -> Result<usize, BridgeError> {
    let stride = usize::try_from(linesize)
        .map_err(|_| BridgeError::InvalidInput("negative frame linesize"))?;
    if stride < width {
        return Err(BridgeError::InvalidInput(
            "frame linesize is below its width",
        ));
    }
    Ok(stride)
}

/// Plane `index` of `frame` as `rows` rows of `stride` bytes, the last one `row_bytes` long.
///
/// # Safety
/// The caller must solely own the frame's buffers for the slice's lifetime.
pub(crate) unsafe fn writable_plane<'a>(
    frame: &AVFrame,
    index: usize,
    stride: usize,
    row_bytes: usize,
    rows: usize,
) -> Result<&'a mut [u8], BridgeError> {
    let data = frame.data[index];
    if data.is_null() {
        return Err(BridgeError::InvalidInput("frame plane is null"));
    }
    let len = stride
        .checked_mul(rows.saturating_sub(1))
        .and_then(|before| before.checked_add(row_bytes))
        .ok_or(BridgeError::InvalidInput("frame plane size overflow"))?;
    if !in_frame_buffer(frame, data as usize, len) {
        return Err(BridgeError::InvalidInput(
            "frame plane extends past its buffer",
        ));
    }
    // SAFETY: the range lies in one of the frame's buffers; exclusivity is the caller's.
    Ok(unsafe { slice::from_raw_parts_mut(data, len) })
}

/// Whether `len` bytes from address `start` lie inside one of `frame`'s buffers.
pub(crate) fn in_frame_buffer(frame: &AVFrame, start: usize, len: usize) -> bool {
    let Some(end) = start.checked_add(len) else {
        return false;
    };
    frame.buf.iter().any(|buffer| {
        // SAFETY: a non-null `AVFrame::buf` entry is a live `AVBufferRef` the frame holds.
        let Some(buffer) = (unsafe { buffer.as_ref() }) else {
            return false;
        };
        let buffer_start = buffer.data as usize;
        buffer_start
            .checked_add(buffer.size)
            .is_some_and(|buffer_end| buffer_start <= start && end <= buffer_end)
    })
}

/// Visible bytes per row and rows of each plane of a `width` by `height` frame of `format`.
pub(crate) fn plane_geometry(
    format: ffi::AVPixelFormat,
    width: i32,
    height: i32,
) -> Result<Vec<(usize, usize)>, BridgeError> {
    // SAFETY: `av_pix_fmt_desc_get` accepts any value and returns null or a static descriptor.
    let descriptor = unsafe { ffi::av_pix_fmt_desc_get(format).as_ref() }
        .ok_or(BridgeError::InvalidInput("pixel format has no descriptor"))?;
    // SAFETY: a pure computation over plain values.
    let count = unsafe { ffi::av_pix_fmt_count_planes(format) };
    let count = usize::try_from(count)
        .ok()
        .filter(|count| (1..=4).contains(count))
        .ok_or(BridgeError::InvalidInput("pixel format has no planes"))?;
    let rows = usize::try_from(height).map_err(|_| BridgeError::InvalidInput("negative height"))?;
    (0..count)
        .map(|index| {
            let plane = i32::try_from(index).unwrap_or(i32::MAX);
            // SAFETY: a pure computation over plain values.
            let row_bytes = unsafe { ffi::av_image_get_linesize(format, width, plane) };
            let row_bytes =
                usize::try_from(row_bytes).map_err(|_| BridgeError::FfmpegCode(row_bytes))?;
            let rows = if index == 1 || index == 2 {
                rows.div_ceil(1 << descriptor.log2_chroma_h)
            } else {
                rows
            };
            Ok((row_bytes, rows))
        })
        .collect()
}
