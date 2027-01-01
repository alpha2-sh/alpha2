use std::{ffi::CStr, ptr, slice};

use rsmpeg::{avcodec::AVCodecParameters, avutil::AVDictionary, error::RsmpegError, ffi};

use crate::{BridgeError, DisplayRotation};

unsafe extern "C" {
    fn alpha2_ffmpeg_shim_avutil_version() -> std::ffi::c_uint;
}

/// Why hardware interop is off in this process, or `None` when the loaded libavutil has the
/// major and minor version the shims were compiled against.
///
/// The shims read `FFmpeg` structures at offsets of one minor release, so every hardware device
/// constructor of this crate refuses with [`BridgeError::RuntimeMismatch`] while this is `Some`.
#[must_use]
pub fn hardware_interop_refusal() -> Option<&'static str> {
    static REFUSAL: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    REFUSAL
        .get_or_init(|| {
            // SAFETY: returns a constant compiled into the shim.
            let compiled = unsafe { alpha2_ffmpeg_shim_avutil_version() };
            // SAFETY: a pure query of the loaded library.
            let loaded = unsafe { ffi::avutil_version() };
            interop_version_refusal(compiled, loaded)
        })
        .as_deref()
}

/// Refuses interop across a major or minor `AV_VERSION_INT` difference; micro versions may differ.
pub(crate) fn interop_version_refusal(compiled: u32, loaded: u32) -> Option<String> {
    let version = |value: u32| format!("{}.{}.{}", value >> 16, (value >> 8) & 0xff, value & 0xff);
    (compiled >> 8 != loaded >> 8).then(|| {
        format!(
            "hardware interop is off: the FFmpeg shims were compiled for libavutil {} and the \
             loaded libavutil is {}",
            version(compiled),
            version(loaded)
        )
    })
}

/// The refusal of [`hardware_interop_refusal`] as an error.
///
/// # Errors
/// Returns [`BridgeError::RuntimeMismatch`] when the loaded libavutil is another minor release.
pub fn check_hardware_interop() -> Result<(), BridgeError> {
    hardware_interop_refusal().map_or(Ok(()), |reason| Err(BridgeError::RuntimeMismatch(reason)))
}

/// Returns the linked `FFmpeg` runtime version string.
#[must_use]
pub fn runtime_version() -> String {
    // SAFETY: FFmpeg returns a process-lifetime, NUL-terminated string.
    unsafe { CStr::from_ptr(ffi::av_version_info()) }
        .to_string_lossy()
        .into_owned()
}

/// Returns the linked libavcodec configure string.
#[must_use]
pub fn runtime_configuration() -> String {
    // SAFETY: FFmpeg returns a process-lifetime, NUL-terminated string.
    unsafe { CStr::from_ptr(ffi::avcodec_configuration()) }
        .to_string_lossy()
        .into_owned()
}

/// Whether muxer `format` can store `codec` at normal compliance; `None` when it is not linked.
#[must_use]
pub fn muxer_accepts_codec(format: &CStr, codec: ffi::AVCodecID) -> Option<bool> {
    // SAFETY: `format` is NUL-terminated; FFmpeg returns a registered, process-lifetime muxer
    // or null.
    let muxer = unsafe { ffi::av_guess_format(format.as_ptr(), ptr::null(), ptr::null()) };
    if muxer.is_null() {
        return None;
    }
    // SAFETY: `muxer` is the live registered muxer found above.
    let accepted = unsafe {
        ffi::avformat_query_codec(
            muxer,
            codec,
            i32::try_from(ffi::FF_COMPLIANCE_NORMAL).unwrap_or(0),
        )
    };
    Some(accepted == 1)
}

/// Chroma layout, component depth, and alpha of one pixel format.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SampleProfile {
    /// Whether the format is planar/semi-planar YCbCr with 4:2:0 subsampling.
    pub is_yuv_420: bool,
    /// Largest component depth in bits.
    pub bit_depth: u8,
    /// Whether the format carries an alpha component.
    pub has_alpha: bool,
    /// Whether the components are RGB (palettes included) rather than luma and chroma or gray.
    pub is_rgb: bool,
}

/// Describes a pixel format, or `None` when the value has no descriptor.
///
/// A stream's format may be unset until the first frame decodes, so `None` means "not yet known".
#[must_use]
pub fn sample_profile(format: ffi::AVPixelFormat) -> Option<SampleProfile> {
    if format == ffi::AV_PIX_FMT_NONE {
        return None;
    }
    // SAFETY: `av_pix_fmt_desc_get` accepts any value and returns null or a static descriptor.
    let descriptor = unsafe { ffi::av_pix_fmt_desc_get(format).as_ref() }?;
    let components = usize::from(descriptor.nb_components.min(4));
    Some(SampleProfile {
        is_yuv_420: descriptor.log2_chroma_w == 1
            && descriptor.log2_chroma_h == 1
            && descriptor.nb_components >= 3
            && descriptor.flags & u64::from(ffi::AV_PIX_FMT_FLAG_RGB) == 0,
        bit_depth: descriptor.comp[..components]
            .iter()
            .map(|component| u8::try_from(component.depth).unwrap_or(u8::MAX))
            .max()
            .unwrap_or(8),
        has_alpha: descriptor.flags & u64::from(ffi::AV_PIX_FMT_FLAG_ALPHA) != 0,
        is_rgb: descriptor.flags & u64::from(ffi::AV_PIX_FMT_FLAG_RGB | ffi::AV_PIX_FMT_FLAG_PAL)
            != 0,
    })
}

/// Returns `FFmpeg`'s stable name for a pixel-format value.
#[must_use]
pub fn pixel_format_name(format: ffi::AVPixelFormat) -> Option<String> {
    // SAFETY: `av_get_pix_fmt_name` accepts any value and returns null or a static C string.
    let name = unsafe { ffi::av_get_pix_fmt_name(format) };
    if name.is_null() {
        None
    } else {
        // SAFETY: non-null return values obey the FFmpeg string contract above.
        Some(
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Opens `context` with `options`, returning what `FFmpeg` did not consume.
///
/// `avcodec_open2` frees the dictionary and writes the remainder back on failure as well as
/// success. rsmpeg's `AVCodecContext::open` double-frees it on failure, which would abort an
/// encoder fallback.
///
/// # Errors
/// Returns the `FFmpeg` status when the encoder or decoder cannot be opened.
pub fn open_codec_context(
    context: &mut rsmpeg::avcodec::AVCodecContext,
    options: AVDictionary,
) -> Result<Option<AVDictionary>, RsmpegError> {
    let _media_foundation = media_foundation_lock(context);
    let mut dictionary = options.into_raw().as_ptr();
    // SAFETY: `context` is live and FFmpeg owns `dictionary`, replacing it with a null or owned
    // remainder.
    let status = unsafe {
        ffi::avcodec_open2(
            context.as_mut_ptr(),
            ptr::null_mut(),
            std::ptr::addr_of_mut!(dictionary),
        )
    };
    // SAFETY: a non-null remainder is a dictionary FFmpeg handed back; this is its only owner.
    let unused = ptr::NonNull::new(dictionary)
        .map(|dictionary| unsafe { AVDictionary::from_raw(dictionary) });
    if status < 0 {
        return Err(RsmpegError::from(status));
    }
    Ok(unused)
}

/// Serializes opening and closing `MediaFoundation` (`_mf`) encoders; `None` for other codecs.
///
/// `MFTEnumEx` (on open) and `MFShutdown` (on close) take mfplat's critical section and the
/// work-queue lock in opposite orders and deadlock across threads, whatever the `MFStartup` count.
fn media_foundation_lock(
    context: &rsmpeg::avcodec::AVCodecContext,
) -> Option<std::sync::MutexGuard<'static, ()>> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if !cfg!(target_os = "windows") || context.codec.is_null() {
        return None;
    }
    // SAFETY: a non-null `codec` is a static codec descriptor with a static C-string `name`.
    let name = unsafe { CStr::from_ptr((*context.codec).name) };
    name.to_bytes().ends_with(b"_mf").then(|| {
        LOCK.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    })
}

/// An [`AVCodecContext`] closed under the `MediaFoundation` lock when it is an `_mf` encoder.
///
/// [`AVCodecContext`]: rsmpeg::avcodec::AVCodecContext
pub struct EncoderContext(Option<rsmpeg::avcodec::AVCodecContext>);

impl From<rsmpeg::avcodec::AVCodecContext> for EncoderContext {
    fn from(context: rsmpeg::avcodec::AVCodecContext) -> Self {
        Self(Some(context))
    }
}

impl std::ops::Deref for EncoderContext {
    type Target = rsmpeg::avcodec::AVCodecContext;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("taken only when dropped")
    }
}

impl std::ops::DerefMut for EncoderContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("taken only when dropped")
    }
}

impl Drop for EncoderContext {
    fn drop(&mut self) {
        if let Some(context) = self.0.take() {
            let _media_foundation = media_foundation_lock(&context);
            drop(context);
        }
    }
}

/// The payload of `packet`.
#[must_use]
pub fn packet_bytes(packet: &rsmpeg::avcodec::AVPacket) -> &[u8] {
    let size = usize::try_from(packet.size).unwrap_or(0);
    if packet.data.is_null() || size == 0 {
        return &[];
    }
    // SAFETY: the borrowed packet owns `size` readable bytes at `data`.
    unsafe { slice::from_raw_parts(packet.data.cast_const(), size) }
}

/// A copy of a stream's codec extradata (parameter sets for H.264 and HEVC).
///
/// Takes rsmpeg's wrapper because a bare `AVCodecParameters` can carry a forged pointer:
///
/// ```compile_fail,E0308
/// let mut forged: rsmpeg::ffi::AVCodecParameters = *rsmpeg::avcodec::AVCodecParameters::new();
/// forged.extradata = 0x10 as *mut u8;
/// forged.extradata_size = 64;
/// alpha2_ffmpeg_bridge::codec_parameters_extradata(&forged);
/// ```
#[must_use]
pub fn codec_parameters_extradata(parameters: &rsmpeg::avcodec::AVCodecParameters) -> Vec<u8> {
    let size = usize::try_from(parameters.extradata_size).unwrap_or(0);
    if parameters.extradata.is_null() || size == 0 {
        return Vec::new();
    }
    // SAFETY: the borrowed parameters own `extradata_size` readable bytes at `extradata`.
    unsafe { slice::from_raw_parts(parameters.extradata.cast_const(), size) }.to_vec()
}

/// Whether `packet` carries side data of `kind`.
#[must_use]
pub fn packet_has_side_data(
    packet: &rsmpeg::avcodec::AVPacket,
    kind: ffi::AVPacketSideDataType,
) -> bool {
    let mut size = 0_usize;
    // SAFETY: `packet` is live; the result is only compared with null.
    !unsafe { ffi::av_packet_get_side_data(packet.as_ptr(), kind, &raw mut size) }.is_null()
}

/// `packet`'s side data of `kind`.
#[must_use]
pub fn packet_side_data(
    packet: &rsmpeg::avcodec::AVPacket,
    kind: ffi::AVPacketSideDataType,
) -> Option<&[u8]> {
    let mut size = 0_usize;
    // SAFETY: `packet` is live; a non-null result points at `size` bytes the borrowed packet owns.
    let data = unsafe { ffi::av_packet_get_side_data(packet.as_ptr(), kind, &raw mut size) };
    // SAFETY: as above.
    (!data.is_null()).then(|| unsafe { slice::from_raw_parts(data.cast_const(), size) })
}

/// Removes and returns `packet`'s side data of `kind`.
///
/// Encoder parameter sets must be taken off, not copied, or the MP4 muxer reads them as a sample
/// description change.
#[must_use]
pub fn take_packet_side_data(
    packet: &mut rsmpeg::avcodec::AVPacket,
    kind: ffi::AVPacketSideDataType,
) -> Option<Vec<u8>> {
    let mut size = 0_usize;
    // SAFETY: `packet` is live; a non-null result points at `size` bytes the packet owns.
    let data = unsafe { ffi::av_packet_get_side_data(packet.as_ptr(), kind, &raw mut size) };
    if data.is_null() {
        return None;
    }
    // SAFETY: as above; the bytes are copied before the entry is freed below.
    let bytes = unsafe { slice::from_raw_parts(data, size) }.to_vec();
    let packet = packet.as_mut_ptr();
    // SAFETY: `side_data` and `side_data_elems` are the packet's own array and count, which
    // `av_packet_side_data_remove` keeps consistent while freeing the `av_malloc`ed entry.
    unsafe {
        ffi::av_packet_side_data_remove(
            (*packet).side_data,
            &raw mut (*packet).side_data_elems,
            kind,
        );
    }
    Some(bytes)
}

/// The payload of `packet`'s Matroska block addition `id` (`FFmpeg` stores each as side data: an
/// 8-byte big-endian `BlockAddID`, then the payload).
#[must_use]
pub fn packet_block_addition(packet: &rsmpeg::avcodec::AVPacket, id: u64) -> Option<&[u8]> {
    let count = usize::try_from(packet.side_data_elems).ok()?;
    if count == 0 || packet.side_data.is_null() {
        return None;
    }
    // SAFETY: the borrowed packet owns `side_data_elems` entries at `side_data`.
    let entries = unsafe { slice::from_raw_parts(packet.side_data, count) };
    entries
        .iter()
        .filter(|entry| {
            entry.type_ == ffi::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL
                && !entry.data.is_null()
                && entry.size >= 8
        })
        // SAFETY: a non-null entry holds `size` bytes the borrowed packet owns.
        .map(|entry| unsafe { slice::from_raw_parts(entry.data, entry.size) })
        .find(|data| data[..8] == id.to_be_bytes())
        .map(|data| &data[8..])
}

/// Whether `data`, a VP8 frame, is a key frame (RFC 6386, 9.1).
#[must_use]
pub fn vp8_frame_is_keyframe(data: &[u8]) -> bool {
    data.first().is_some_and(|header| header & 1 == 0)
}

/// Whether `data`, a VP9 frame or superframe, starts with a key frame, from which a decoder can
/// start (VP9 6.2: `frame_marker`, the profile bits, `show_existing_frame`, `frame_type`).
#[must_use]
pub fn vp9_frame_is_keyframe(data: &[u8]) -> bool {
    let Some(&header) = data.first() else {
        return false;
    };
    let bit = |index: u32| (header >> (7 - index)) & 1 == 1;
    if header >> 6 != 0b10 {
        return false;
    }
    let profile = u8::from(bit(2)) | (u8::from(bit(3)) << 1);
    let next = if profile == 3 { 5 } else { 4 };
    !bit(next) && !bit(next + 1)
}

/// Tags `frame` with `FFmpeg`'s colour properties, which some encoders (`ProRes`) write into each
/// frame header.
pub fn set_frame_color(
    frame: &mut rsmpeg::avutil::AVFrame,
    (primaries, transfer, space, range): (
        ffi::AVColorPrimaries,
        ffi::AVColorTransferCharacteristic,
        ffi::AVColorSpace,
        ffi::AVColorRange,
    ),
) {
    let raw = frame.as_mut_ptr();
    // SAFETY: `frame` is mutably borrowed; the fields are plain values.
    unsafe {
        (*raw).color_primaries = primaries;
        (*raw).color_trc = transfer;
        (*raw).colorspace = space;
        (*raw).color_range = range;
    }
}

/// Gives `packet` side data of `kind` holding `data`, replacing any it had.
///
/// # Errors
/// When the side data cannot be allocated or `data` is too large.
pub fn set_packet_side_data(
    packet: &mut rsmpeg::avcodec::AVPacket,
    kind: ffi::AVPacketSideDataType,
    data: &[u8],
) -> Result<(), BridgeError> {
    let _ = take_packet_side_data(packet, kind);
    // SAFETY: `packet` is mutably borrowed; `av_packet_new_side_data` returns null or a padded
    // entry of `data.len()` bytes.
    let entry = unsafe { ffi::av_packet_new_side_data(packet.as_mut_ptr(), kind, data.len()) };
    if entry.is_null() {
        return Err(BridgeError::FfmpegCode(ffi::AVERROR(ffi::ENOMEM)));
    }
    // SAFETY: the entry just made holds `data.len()` writable bytes.
    unsafe { ptr::copy_nonoverlapping(data.as_ptr(), entry, data.len()) };
    Ok(())
}

/// Replaces the extradata of `output`'s stream `index` before the header is written.
///
/// rsmpeg exposes an output's streams read-only. `FFmpeg` needs padded `av_malloc` memory here, not
/// a Rust buffer.
///
/// # Errors
/// When there is no stream `index`, or `data` is too large or cannot be allocated.
pub fn set_output_stream_extradata(
    output: &mut rsmpeg::avformat::AVFormatContextOutput,
    index: usize,
    data: &[u8],
) -> Result<(), BridgeError> {
    let parameters = output
        .streams()
        .get(index)
        .ok_or(BridgeError::InvalidInput("the output has no such stream"))?
        .codecpar;
    // SAFETY: the stream owns its codec parameters and the output is mutably borrowed.
    unsafe { replace_extradata(parameters, data) }
}

/// Sets the extradata of `parameters` to a copy of `data`.
///
/// # Errors
/// When `data` is too large or cannot be allocated.
pub fn set_codec_parameters_extradata(
    parameters: &mut rsmpeg::avcodec::AVCodecParameters,
    data: &[u8],
) -> Result<(), BridgeError> {
    // SAFETY: the parameters are live and mutably borrowed.
    unsafe { replace_extradata(parameters.as_mut_ptr(), data) }
}

/// # Safety
/// `parameters` is live, nothing else reads it during the call, and its extradata is null or
/// `av_malloc`ed.
unsafe fn replace_extradata(
    parameters: *mut ffi::AVCodecParameters,
    data: &[u8],
) -> Result<(), BridgeError> {
    let size = i32::try_from(data.len())
        .map_err(|_| BridgeError::InvalidInput("extradata is larger than FFmpeg holds"))?;
    let padding = usize::try_from(ffi::AV_INPUT_BUFFER_PADDING_SIZE).unwrap_or(64);
    // SAFETY: `av_mallocz` returns null or a zeroed buffer of the size asked for.
    let buffer = unsafe { ffi::av_mallocz(data.len() + padding) }.cast::<u8>();
    if buffer.is_null() {
        return Err(BridgeError::FfmpegCode(ffi::AVERROR(ffi::ENOMEM)));
    }
    // SAFETY: `buffer` holds `data.len()` writable bytes and does not overlap `data`.
    unsafe { ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len()) };
    // SAFETY: the caller's contract; the old extradata is freed and the parameters now own `buffer`.
    unsafe {
        ffi::av_freep((&raw mut (*parameters).extradata).cast());
        (*parameters).extradata = buffer;
        (*parameters).extradata_size = size;
    }
    Ok(())
}

/// A packet holding a copy of `data`, every other field at its default.
///
/// # Errors
/// When `data` is too large or the packet cannot be allocated.
pub fn packet_from_bytes(data: &[u8]) -> Result<rsmpeg::avcodec::AVPacket, BridgeError> {
    let size = i32::try_from(data.len())
        .map_err(|_| BridgeError::InvalidInput("a packet is larger than FFmpeg holds"))?;
    let mut packet = rsmpeg::avcodec::AVPacket::new();
    // SAFETY: `packet` is fresh and empty; `av_new_packet` gives it a padded buffer or fails.
    let status = unsafe { ffi::av_new_packet(packet.as_mut_ptr(), size) };
    if status < 0 {
        return Err(BridgeError::FfmpegCode(status));
    }
    if !data.is_empty() {
        // SAFETY: the packet's buffer holds `size` writable bytes and does not overlap `data`.
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), packet.data, data.len()) };
    }
    Ok(packet)
}

/// Replaces `packet`'s payload with `data`, no longer than it, keeping timestamps and side data.
///
/// # Errors
/// When `data` is longer than the payload or the buffer cannot be made writable.
pub fn shrink_packet_to(
    packet: &mut rsmpeg::avcodec::AVPacket,
    data: &[u8],
) -> Result<(), BridgeError> {
    let size = i32::try_from(data.len())
        .ok()
        .filter(|size| *size <= packet.size)
        .ok_or(BridgeError::InvalidInput("a packet cannot grow in place"))?;
    // SAFETY: `packet` is live; `av_packet_make_writable` gives it an unshared buffer of its size.
    let status = unsafe { ffi::av_packet_make_writable(packet.as_mut_ptr()) };
    if status < 0 {
        return Err(BridgeError::FfmpegCode(status));
    }
    if !data.is_empty() {
        // SAFETY: the writable buffer holds at least `data.len()` bytes and cannot overlap `data`.
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), packet.data, data.len()) };
    }
    // SAFETY: `size` is not above the packet's size; FFmpeg zeroes the padding after it.
    unsafe { ffi::av_shrink_packet(packet.as_mut_ptr(), size) };
    Ok(())
}

/// Codec parameters for a video stream not produced by an `FFmpeg` encoder.
#[derive(Clone, Copy, Debug)]
pub struct VideoStreamDescription<'a> {
    /// The codec.
    pub codec_id: ffi::AVCodecID,
    /// Coded width.
    pub width: i32,
    /// Coded height.
    pub height: i32,
    /// The pixel format the stream decodes to.
    pub pixel_format: ffi::AVPixelFormat,
    /// `AV_PROFILE_*` for the codec.
    pub profile: i32,
    /// The codec's level number.
    pub level: i32,
    /// Colour primaries tag.
    pub color_primaries: ffi::AVColorPrimaries,
    /// Transfer characteristics tag.
    pub color_trc: ffi::AVColorTransferCharacteristic,
    /// Matrix coefficients tag.
    pub color_space: ffi::AVColorSpace,
    /// Sample range.
    pub color_range: ffi::AVColorRange,
    /// Pixel aspect ratio; `0/1` when undeclared.
    pub sample_aspect_ratio: ffi::AVRational,
    /// Frames per second.
    pub frame_rate: ffi::AVRational,
    /// Average bitrate, `0` when unknown.
    pub bit_rate: i64,
    /// The sample description (`avcC` for H.264).
    pub extradata: &'a [u8],
}

/// Codec parameters for a video stream `description` describes.
///
/// # Errors
/// When the extradata is larger than `FFmpeg` holds or cannot be allocated.
pub fn video_codec_parameters(
    description: &VideoStreamDescription<'_>,
) -> Result<rsmpeg::avcodec::AVCodecParameters, BridgeError> {
    let extradata_size = i32::try_from(description.extradata.len())
        .map_err(|_| BridgeError::InvalidInput("extradata is larger than FFmpeg holds"))?;
    let mut parameters = rsmpeg::avcodec::AVCodecParameters::new();
    let raw = parameters.as_mut_ptr();
    // SAFETY: `raw` is freshly allocated and uniquely owned; the fields are plain values.
    unsafe {
        (*raw).codec_type = ffi::AVMEDIA_TYPE_VIDEO;
        (*raw).codec_id = description.codec_id;
        (*raw).width = description.width;
        (*raw).height = description.height;
        (*raw).format = description.pixel_format;
        (*raw).profile = description.profile;
        (*raw).level = description.level;
        (*raw).color_primaries = description.color_primaries;
        (*raw).color_trc = description.color_trc;
        (*raw).color_space = description.color_space;
        (*raw).color_range = description.color_range;
        (*raw).sample_aspect_ratio = description.sample_aspect_ratio;
        (*raw).framerate = description.frame_rate;
        (*raw).bit_rate = description.bit_rate;
        (*raw).field_order = ffi::AV_FIELD_PROGRESSIVE;
    }
    if !description.extradata.is_empty() {
        let padding = usize::try_from(ffi::AV_INPUT_BUFFER_PADDING_SIZE).unwrap_or(64);
        // SAFETY: `av_mallocz` returns null or a zeroed buffer of the size asked for.
        let buffer = unsafe { ffi::av_mallocz(description.extradata.len() + padding) }.cast::<u8>();
        if buffer.is_null() {
            return Err(BridgeError::FfmpegCode(ffi::AVERROR(ffi::ENOMEM)));
        }
        // SAFETY: `buffer` holds the extradata's length and does not overlap it. The parameters
        // had no extradata and now own `buffer`.
        unsafe {
            ptr::copy_nonoverlapping(
                description.extradata.as_ptr(),
                buffer,
                description.extradata.len(),
            );
            (*raw).extradata = buffer;
            (*raw).extradata_size = extradata_size;
        }
    }
    Ok(parameters)
}

/// Opens a bitstream filter chain in `ffmpeg -bsf` list syntax for a stream described by
/// `parameters` with packets in `time_base`.
///
/// rsmpeg cannot parse a list or set a filter's private options.
///
/// # Errors
/// Returns the `FFmpeg` status when the list does not parse, names a filter or option the runtime
/// lacks, or a filter refuses the stream.
pub fn bitstream_filter_list(
    spec: &CStr,
    parameters: &AVCodecParameters,
    time_base: rsmpeg::avutil::AVRational,
) -> Result<rsmpeg::avcodec::AVBSFContext, BridgeError> {
    let mut raw = ptr::null_mut();
    // SAFETY: `spec` is NUL-terminated; on success `raw` holds a new context taken over below.
    let status = unsafe { ffi::av_bsf_list_parse_str(spec.as_ptr(), &raw mut raw) };
    if status < 0 {
        return Err(BridgeError::FfmpegCode(status));
    }
    let raw = ptr::NonNull::new(raw).ok_or(BridgeError::FfmpegCode(ffi::AVERROR(ffi::ENOMEM)))?;
    // SAFETY: `raw` was just allocated and is unshared; the wrapper frees it with `av_bsf_free`.
    let mut context = unsafe { rsmpeg::avcodec::AVBSFContextUninit::from_raw(raw) };
    // rsmpeg's `set_par_in` panics when the copy cannot allocate.
    // SAFETY: `par_in` is the context's own parameter set and `parameters` is live;
    // `avcodec_parameters_copy` deep-copies into it.
    let status = unsafe { ffi::avcodec_parameters_copy(context.par_in, parameters.as_ptr()) };
    if status < 0 {
        return Err(BridgeError::FfmpegCode(status));
    }
    context.set_time_base_in(time_base);
    context.init().map_err(BridgeError::Ffmpeg)
}

/// Sets a stream's codec tag (sample entry); zero lets the muxer pick its default.
pub fn set_stream_codec_tag(stream: &mut rsmpeg::avformat::AVStreamMut<'_>, tag: u32) {
    let mut parameters = stream.codecpar_mut();
    // SAFETY: the mutably borrowed stream owns its codec parameters; `codec_tag` is a plain field.
    unsafe { (*parameters.as_mut_ptr()).codec_tag = tag };
}

/// Sets the metadata `texts` (a key and its value, left out where `None`) of a stream, and whether
/// it is a default one of its kind.
pub fn set_stream_tags(
    stream: &mut rsmpeg::avformat::AVStreamMut<'_>,
    texts: &[(&std::ffi::CStr, Option<&str>)],
    default: bool,
) {
    let metadata = texts.iter().fold(None, |metadata, (key, value)| {
        let Some(value) = value.and_then(|value| std::ffi::CString::new(value).ok()) else {
            return metadata;
        };
        Some(match metadata {
            None => AVDictionary::new(key, &value, 0),
            Some(metadata) => AVDictionary::set(metadata, key, &value, 0),
        })
    });
    stream.set_metadata(metadata);
    if default {
        // SAFETY: the stream is mutably borrowed, and `disposition` is a plain field.
        unsafe {
            (*stream.as_mut_ptr()).disposition |= ffi::AV_DISPOSITION_DEFAULT.cast_signed();
        }
    }
}

/// Sets how many samples at a stream's start a player drops, which Matroska stores as the codec
/// delay and by which its muxer moves the stream back.
pub fn set_stream_initial_padding(stream: &mut rsmpeg::avformat::AVStreamMut<'_>, samples: i32) {
    let mut parameters = stream.codecpar_mut();
    // SAFETY: the mutably borrowed stream owns its codec parameters; the field is a plain integer.
    unsafe { (*parameters.as_mut_ptr()).initial_padding = samples };
}

/// Replaces a stream's display matrix (MP4's `tkhd` matrix) with `display`'s rotation and flip, as
/// [`crate::display_rotation`] reads it back.
///
/// # Errors
/// When the side data cannot be allocated.
pub fn set_stream_display_matrix(
    stream: &mut rsmpeg::avformat::AVStreamMut<'_>,
    display: DisplayRotation,
) -> Result<(), BridgeError> {
    let mut parameters = stream.codecpar_mut();
    let parameters = parameters.as_mut_ptr();
    // SAFETY: the mutably borrowed stream owns its codec parameters; `av_packet_side_data_new`
    // keeps the array and count consistent and returns null only on allocation failure.
    let entry = unsafe {
        ffi::av_packet_side_data_new(
            &raw mut (*parameters).coded_side_data,
            &raw mut (*parameters).nb_coded_side_data,
            ffi::AV_PKT_DATA_DISPLAYMATRIX,
            size_of::<[i32; 9]>(),
            0,
        )
    };
    if entry.is_null() {
        return Err(BridgeError::FfmpegCode(ffi::AVERROR(ffi::ENOMEM)));
    }
    let mut matrix = [0_i32; 9];
    // `av_display_rotation_set` turns clockwise, opposite to `av_display_rotation_get`.
    // SAFETY: `matrix` is a complete, aligned 3x3 display matrix.
    unsafe {
        ffi::av_display_rotation_set(matrix.as_mut_ptr(), -display.counter_clockwise_degrees);
        if display.flipped {
            ffi::av_display_matrix_flip(matrix.as_mut_ptr(), 1, 0);
        }
    }
    // SAFETY: the new entry holds `size_of::<[i32; 9]>()` writable bytes; a byte copy needs no
    // alignment.
    unsafe {
        ptr::copy_nonoverlapping(
            matrix.as_ptr().cast::<u8>(),
            (*entry).data,
            size_of::<[i32; 9]>(),
        );
    }
    Ok(())
}

/// Returns `FFmpeg`'s stable name for a hardware device type.
#[must_use]
pub fn hardware_device_type_name(device_type: ffi::AVHWDeviceType) -> Option<String> {
    // SAFETY: `av_hwdevice_get_type_name` accepts any value and returns null or a static C string.
    let name = unsafe { ffi::av_hwdevice_get_type_name(device_type) };
    if name.is_null() {
        None
    } else {
        // SAFETY: non-null return values obey the FFmpeg string contract above.
        Some(
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}
