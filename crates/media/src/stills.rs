//! Still picture decoding (PNG, JPEG, WebP) to straight RGBA, with the Exif orientation.
//!
//! Embedded ICC profiles are ignored: samples are read as sRGB code values, as the desktop host
//! reads them.

use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom};

use alpha2_time::MediaTime;

use crate::exif::EXIF_PREFIX;
use crate::{
    ChromaLocation, DecodeError, DecodedVideoFrame, MAX_FRAME_DIMENSION, MAX_FRAME_PIXELS,
    Orientation, PixelFormat, Plane, Rect, SampleAspectRatio, SourceAlpha, StreamAlpha,
    exif_orientation, frame_size_supported, panic_text,
};

/// A still picture container, told apart by its signature.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum StillFormat {
    /// PNG; an animated PNG reads as its default image.
    Png,
    /// JPEG (JFIF or Exif), baseline or progressive.
    Jpeg,
    /// WebP, lossy or lossless, with or without alpha; an animated WebP is refused.
    WebP,
}

impl StillFormat {
    /// A stable name for messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
        }
    }
}

/// The format whose signature starts `head`, which needs its first 12 bytes for WebP.
#[must_use]
pub fn still_format(head: &[u8]) -> Option<StillFormat> {
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(StillFormat::Jpeg)
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(StillFormat::Png)
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some(StillFormat::WebP)
    } else {
        None
    }
}

const MAX_EXIF_BYTES: u64 = 64 * 1024;

const MAX_METADATA_STEPS: usize = 1 << 16;

/// The decode error of a reader's own failure; `None` for any other I/O error.
type ReadFailure = fn(&std::io::Error) -> Option<DecodeError>;

fn read_failed(failure: ReadFailure, error: &std::io::Error) -> DecodeError {
    failure(error).unwrap_or_else(|| DecodeError::Adapter(format!("cannot read the file: {error}")))
}

/// What a still's headers say, read without decoding its samples.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct StillInfo {
    /// The container.
    pub format: StillFormat,
    /// Stored width in pixels, before orientation.
    pub width: u32,
    /// Stored height in pixels, before orientation.
    pub height: u32,
    /// How the picture is shown upright, from its Exif `Orientation`.
    pub orientation: Orientation,
    /// Bits per stored sample: 16 for a 16-bit PNG, else 8.
    pub bit_depth: u8,
    /// Whether the picture is opaque. A lossless WebP that states no alpha stays
    /// [`StreamAlpha::Unknown`], since its `alpha_is_used` bit is a hint (WebP lossless, 3).
    pub alpha: StreamAlpha,
}

/// A decoded still picture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedStill {
    /// What the headers say.
    pub info: StillInfo,
    /// Straight (not premultiplied) 8-bit RGBA rows, `width * 4` bytes each, as stored.
    pub rgba: Vec<u8>,
}

impl DecodedStill {
    /// The picture as one straight RGBA frame at time zero. It carries no color tags; the
    /// renderer reads RGBA samples as sRGB code values.
    #[must_use]
    pub fn into_video_frame(self) -> DecodedVideoFrame {
        let StillInfo {
            width,
            height,
            orientation,
            ..
        } = self.info;
        DecodedVideoFrame {
            pts: MediaTime::ZERO,
            dts: None,
            duration: None,
            visible_rect: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            sample_aspect_ratio: SampleAspectRatio::default(),
            orientation,
            pixel_format: PixelFormat::Rgba8,
            chroma_location: ChromaLocation::Unspecified,
            color: None,
            planes: vec![Plane {
                bytes: self.rgba.into(),
                stride: width * 4,
                width,
                height,
            }],
        }
    }
}

/// Reads a still's format, stored size and orientation from its headers.
///
/// # Errors
/// [`DecodeError::Unsupported`] for bytes that are no PNG, JPEG or WebP and for pictures past
/// the engine's frame limits; [`DecodeError::Adapter`] for malformed headers.
pub fn probe_still(bytes: &[u8]) -> Result<StillInfo, DecodeError> {
    let format = still_format(bytes).ok_or_else(not_a_still)?;
    let (width, height, bit_depth) = contained(format, || match format {
        StillFormat::Png => png_header(Cursor::new(bytes), |_| None),
        StillFormat::Jpeg => {
            let mut decoder = jpeg_decoder(bytes);
            decoder.decode_headers().map_err(jpeg_error)?;
            let (width, height) = jpeg_size(&decoder)?;
            Ok((width, height, 8))
        }
        StillFormat::WebP => {
            let (width, height) = webp_decoder(Cursor::new(bytes), |_| None)?.dimensions();
            Ok((width, height, 8))
        }
    })?;
    check_size(format, width, height)?;
    let mut walk = Walk::new(Cursor::new(bytes), bytes.len() as u64, |_| None)?;
    let exif = match format {
        StillFormat::Png => png_exif(&mut walk),
        StillFormat::Jpeg => jpeg_exif(&mut walk),
        StillFormat::WebP => webp_exif(&mut walk),
    }?;
    Ok(StillInfo {
        format,
        width,
        height,
        orientation: exif_orientation_of(exif.as_deref()),
        bit_depth,
        alpha: still_alpha(format, &mut walk)?,
    })
}

/// The largest still file the platform hosts read, in bytes: a picture at the frame pixel limit
/// in 16-bit RGBA, plus one eighth.
pub const MAX_STILL_FILE_BYTES: u64 = MAX_FRAME_PIXELS * 9;

/// Reads a still's format, stored size and orientation as [`probe_still`] does, from its headers
/// and at most 64 KiB of Exif metadata, without reading its samples.
///
/// # Errors
/// As [`probe_still`], [`DecodeError::Unsupported`] for a file larger than
/// [`MAX_STILL_FILE_BYTES`], and what `failure` says of an I/O error the reader made itself.
pub fn probe_still_from<R: Read + Seek>(
    file: &mut R,
    failure: fn(&std::io::Error) -> Option<DecodeError>,
) -> Result<StillInfo, DecodeError> {
    let length = file
        .seek(SeekFrom::End(0))
        .map_err(|error| read_failed(failure, &error))?;
    if length > MAX_STILL_FILE_BYTES {
        return Err(DecodeError::Unsupported(format!(
            "a {length}-byte still is larger than the {MAX_STILL_FILE_BYTES} bytes a still may be"
        )));
    }
    let mut walk = Walk::new(&mut *file, length, failure)?;
    let mut head = [0; 12];
    let read = usize::try_from(length.min(12)).unwrap_or(12);
    walk.read(0, &mut head[..read])?;
    let format = still_format(&head[..read]).ok_or_else(not_a_still)?;
    let mut bit_depth = 8;
    let (width, height, exif) = match format {
        StillFormat::Png => {
            let header = contained(format, || png_header(walk.restart()?, failure))?;
            bit_depth = header.2;
            (header.0, header.1, png_exif(&mut walk)?)
        }
        StillFormat::Jpeg => jpeg_headers(&mut walk)?,
        StillFormat::WebP => {
            let size = contained(format, || {
                Ok(webp_decoder(walk.restart()?, failure)?.dimensions())
            })?;
            (size.0, size.1, webp_exif(&mut walk)?)
        }
    };
    check_size(format, width, height)?;
    let alpha = still_alpha(format, &mut walk)?;
    Ok(StillInfo {
        format,
        width,
        height,
        orientation: exif_orientation_of(exif.as_deref()),
        bit_depth,
        alpha,
    })
}

struct Walk<R> {
    failure: ReadFailure,
    reader: BufReader<R>,
    at: u64,
    length: u64,
}

impl<R: Read + Seek> Walk<R> {
    fn new(mut reader: R, length: u64, failure: ReadFailure) -> Result<Self, DecodeError> {
        reader
            .seek(SeekFrom::Start(0))
            .map_err(|error| read_failed(failure, &error))?;
        Ok(Self {
            failure,
            reader: BufReader::new(reader),
            at: 0,
            length,
        })
    }

    fn restart(&mut self) -> Result<&mut BufReader<R>, DecodeError> {
        self.reader
            .seek(SeekFrom::Start(0))
            .map_err(|error| read_failed(self.failure, &error))?;
        self.at = u64::MAX;
        Ok(&mut self.reader)
    }

    fn read(&mut self, at: u64, buffer: &mut [u8]) -> Result<bool, DecodeError> {
        let wanted = buffer.len() as u64;
        if at.checked_add(wanted).is_none_or(|end| end > self.length) {
            return Ok(false);
        }
        let moved = if self.at == u64::MAX {
            self.reader.seek(SeekFrom::Start(at)).map(|_| ())
        } else {
            i64::try_from(i128::from(at) - i128::from(self.at))
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
                .and_then(|offset| self.reader.seek_relative(offset))
        };
        moved
            .and_then(|()| self.reader.read_exact(buffer))
            .map_err(|error| read_failed(self.failure, &error))?;
        self.at = at + wanted;
        Ok(true)
    }

    fn array<const N: usize>(&mut self, at: u64) -> Result<Option<[u8; N]>, DecodeError> {
        let mut bytes = [0; N];
        Ok(self.read(at, &mut bytes)?.then_some(bytes))
    }

    fn exif(&mut self, at: u64, length: u64) -> Result<Option<Vec<u8>>, DecodeError> {
        if at.checked_add(length).is_none_or(|end| end > self.length) {
            return Ok(None);
        }
        let mut bytes = vec![0; usize::try_from(length.min(MAX_EXIF_BYTES)).unwrap_or(0)];
        self.read(at, &mut bytes)?;
        Ok(Some(bytes))
    }
}

fn still_alpha<R: Read + Seek>(
    format: StillFormat,
    walk: &mut Walk<R>,
) -> Result<StreamAlpha, DecodeError> {
    match format {
        StillFormat::Png => png_alpha(walk),
        StillFormat::Jpeg => Ok(StreamAlpha::Opaque),
        StillFormat::WebP => webp_alpha(walk),
    }
}

fn png_alpha<R: Read + Seek>(walk: &mut Walk<R>) -> Result<StreamAlpha, DecodeError> {
    const PLANAR: StreamAlpha = StreamAlpha::Carried(SourceAlpha::Planar);
    const COLOR_TYPE_AT: u64 = 25;
    match walk.array::<1>(COLOR_TYPE_AT)? {
        Some([0 | 2 | 3]) => {}
        Some([4 | 6]) => return Ok(PLANAR),
        _ => return Ok(StreamAlpha::Unknown),
    }
    let mut at = 8_u64;
    for _ in 0..MAX_METADATA_STEPS {
        let Some([a, b, c, d, kind @ ..]) = walk.array::<8>(at)? else {
            break;
        };
        match &kind {
            b"tRNS" => return Ok(PLANAR),
            b"IDAT" => return Ok(StreamAlpha::Opaque),
            _ => at += 12 + u64::from(u32::from_be_bytes([a, b, c, d])),
        }
    }
    Ok(StreamAlpha::Unknown)
}

/// `FFmpeg` and `libwebp` apply an `ALPH` chunk without the `VP8X` alpha flag too.
fn webp_alpha<R: Read + Seek>(walk: &mut Walk<R>) -> Result<StreamAlpha, DecodeError> {
    const PLANAR: StreamAlpha = StreamAlpha::Carried(SourceAlpha::Planar);
    let mut at = 12_u64;
    for _ in 0..MAX_METADATA_STEPS {
        let Some([kind @ .., a, b, c, d]) = walk.array::<8>(at)? else {
            break;
        };
        let length = u64::from(u32::from_le_bytes([a, b, c, d]));
        match &kind {
            b"VP8X"
                if walk
                    .array::<1>(at + 8)?
                    .is_some_and(|[flags]| flags & 0x10 != 0) =>
            {
                return Ok(PLANAR);
            }
            b"ALPH" => return Ok(PLANAR),
            b"VP8 " => return Ok(StreamAlpha::Opaque),
            b"VP8L" => {
                let stated = walk
                    .array::<5>(at + 8)?
                    .is_some_and(|[.., last]| last & 0x10 != 0);
                return Ok(if stated { PLANAR } else { StreamAlpha::Unknown });
            }
            b"ANIM" | b"ANMF" => break,
            _ => at += 8 + length + (length & 1),
        }
    }
    Ok(StreamAlpha::Unknown)
}

fn png_exif<R: Read + Seek>(walk: &mut Walk<R>) -> Result<Option<Vec<u8>>, DecodeError> {
    let mut at = 8_u64;
    for _ in 0..MAX_METADATA_STEPS {
        let Some(header) = walk.array::<8>(at)? else {
            return Ok(None);
        };
        let length = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        match &header[4..] {
            b"eXIf" => return walk.exif(at + 8, length),
            b"IEND" => return Ok(None),
            _ => {}
        }
        if (at + 8).saturating_add(length) > walk.length {
            return Ok(None);
        }
        at += 12 + length;
    }
    Ok(None)
}

fn webp_exif<R: Read + Seek>(walk: &mut Walk<R>) -> Result<Option<Vec<u8>>, DecodeError> {
    let mut at = 12_u64;
    for _ in 0..MAX_METADATA_STEPS {
        let Some(header) = walk.array::<8>(at)? else {
            return Ok(None);
        };
        let length = u64::from(u32::from_le_bytes([
            header[4], header[5], header[6], header[7],
        ]));
        if &header[..4] == b"EXIF" {
            return walk.exif(at + 8, length);
        }
        if (at + 8).saturating_add(length) > walk.length {
            return Ok(None);
        }
        at += 8 + length + (length & 1);
    }
    Ok(None)
}

/// Gives `visit` the marker, place and length of each segment before the first scan.
fn jpeg_segments<R: Read + Seek>(
    walk: &mut Walk<R>,
    mut visit: impl FnMut(&mut Walk<R>, u8, u64, u64) -> Result<(), DecodeError>,
) -> Result<(), DecodeError> {
    let mut at = 2_u64;
    let mut steps = 0;
    while steps < MAX_METADATA_STEPS {
        let Some([first, second]) = walk.array::<2>(at)? else {
            break;
        };
        if first == 0xff && second == 0xff {
            at += 1;
            continue;
        }
        if first != 0xff {
            break;
        }
        steps += 1;
        at += 2;
        match second {
            0xda | 0xd9 => break,
            0x01 | 0xd0..=0xd7 => continue,
            _ => {}
        }
        let Some(length) = walk.array::<2>(at)?.map(u16::from_be_bytes).map(u64::from) else {
            break;
        };
        if length < 2 || at + length > walk.length {
            break;
        }
        visit(walk, second, at + 2, length - 2)?;
        at += length;
    }
    Ok(())
}

fn jpeg_exif<R: Read + Seek>(walk: &mut Walk<R>) -> Result<Option<Vec<u8>>, DecodeError> {
    let mut exif = None;
    jpeg_segments(walk, |walk, marker, at, length| {
        if exif.is_none() {
            exif = jpeg_segment_exif(walk, marker, at, length)?;
        }
        Ok(())
    })?;
    Ok(exif)
}

fn jpeg_segment_exif<R: Read + Seek>(
    walk: &mut Walk<R>,
    marker: u8,
    at: u64,
    length: u64,
) -> Result<Option<Vec<u8>>, DecodeError> {
    if marker != 0xe1 {
        return Ok(None);
    }
    Ok(walk
        .exif(at, length)?
        .filter(|segment| segment.starts_with(EXIF_PREFIX)))
}

fn exif_orientation_of(exif: Option<&[u8]>) -> Orientation {
    exif.and_then(exif_orientation)
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::UPRIGHT)
}

fn jpeg_headers<R: Read + Seek>(
    walk: &mut Walk<R>,
) -> Result<(u32, u32, Option<Vec<u8>>), DecodeError> {
    let mut size = None;
    let mut exif = None;
    jpeg_segments(walk, |walk, marker, at, length| {
        match marker {
            // Baseline, extended sequential and progressive Huffman frames.
            0xc0..=0xc2 if size.is_none() => {
                let header = walk
                    .array::<5>(at)?
                    .filter(|_| length >= 5)
                    .ok_or_else(|| DecodeError::Adapter("JPEG: a short frame header".into()))?;
                size = Some((
                    u32::from(u16::from_be_bytes([header[3], header[4]])),
                    u32::from(u16::from_be_bytes([header[1], header[2]])),
                ));
            }
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf if size.is_none() => {
                return Err(DecodeError::Unsupported(format!(
                    "JPEG: frame type {marker:#04x}"
                )));
            }
            _ if exif.is_none() => exif = jpeg_segment_exif(walk, marker, at, length)?,
            _ => {}
        }
        Ok(())
    })?;
    let (width, height) =
        size.ok_or_else(|| DecodeError::Adapter("JPEG: no frame header".into()))?;
    Ok((width, height, exif))
}

/// Decodes a PNG, JPEG or WebP still to straight RGBA.
///
/// Palette, grayscale, 16-bit and interlaced PNGs, progressive, grayscale and CMYK JPEGs, and
/// lossy or lossless WebP with alpha all expand to RGBA. An animated PNG decodes its default
/// image. Sizes are checked against the engine's frame limits before allocating.
///
/// # Errors
/// As [`probe_still`], [`DecodeError::Unsupported`] for an animated WebP, and
/// [`DecodeError::Adapter`] for undecodable samples, including those a decoder panics on.
pub fn decode_still(bytes: &[u8]) -> Result<DecodedStill, DecodeError> {
    let info = probe_still(bytes)?;
    let (width, height, rgba) = contained(info.format, || match info.format {
        StillFormat::Png => decode_png(bytes),
        StillFormat::Jpeg => decode_jpeg(bytes),
        StillFormat::WebP => decode_webp(bytes),
    })?;
    Ok(DecodedStill {
        info: StillInfo {
            width,
            height,
            ..info
        },
        rgba,
    })
}

/// Runs a decoder, turning its panic into [`DecodeError::Adapter`]. The decoder crates panic on
/// some malformed input where arithmetic overflow checks are on, as in alpha2's release builds.
fn contained<T>(
    format: StillFormat,
    decode: impl FnOnce() -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode)).unwrap_or_else(|payload| {
        Err(DecodeError::Adapter(format!(
            "{}: the decoder panicked: {}",
            format.as_str(),
            panic_text(&*payload)
        )))
    })
}

fn not_a_still() -> DecodeError {
    DecodeError::Unsupported("not a PNG, JPEG or WebP picture".into())
}

fn check_size(format: StillFormat, width: u32, height: u32) -> Result<(), DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::Adapter(format!(
            "{}: a {width}x{height} picture is empty",
            format.as_str()
        )));
    }
    if frame_size_supported(width, height) {
        Ok(())
    } else {
        Err(DecodeError::Unsupported(format!(
            "{}: a {width}x{height} picture is larger than {} pixels or {} on a side",
            format.as_str(),
            MAX_FRAME_PIXELS,
            MAX_FRAME_DIMENSION
        )))
    }
}

/// A zeroed RGBA buffer for a size [`check_size`] accepted.
fn rgba_buffer(width: u32, height: u32) -> Vec<u8> {
    // Within the frame limits, so at most 2^28 bytes.
    vec![0; width as usize * height as usize * 4]
}

/// Rewrites `pixels` packed pixels of `source_size` bytes at the front of `buffer` as RGBA.
///
/// Walks forward when pixels shrink and backward when they grow, so no pixel is overwritten
/// before it is read.
fn expand_in_place(
    buffer: &mut [u8],
    pixels: usize,
    source_size: usize,
    to_rgba: impl Fn(&[u8]) -> [u8; 4],
) {
    let mut convert = |index: usize| {
        let mut source = [0; 8];
        let start = index * source_size;
        source[..source_size].copy_from_slice(&buffer[start..start + source_size]);
        buffer[index * 4..index * 4 + 4].copy_from_slice(&to_rgba(&source[..source_size]));
    };
    if source_size >= 4 {
        (0..pixels).for_each(&mut convert);
    } else {
        (0..pixels).rev().for_each(&mut convert);
    }
}

fn png_decoder<R: BufRead + Seek>(reader: R) -> png::Decoder<R> {
    let mut decoder = png::Decoder::new(reader);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder
}

fn png_header<R: BufRead + Seek>(
    reader: R,
    failure: ReadFailure,
) -> Result<(u32, u32, u8), DecodeError> {
    let mut decoder = png_decoder(reader);
    let info = decoder
        .read_header_info()
        .map_err(|error| png_error(failure, &error))?;
    let bit_depth = if info.bit_depth == png::BitDepth::Sixteen {
        16
    } else {
        8
    };
    Ok((info.width, info.height, bit_depth))
}

fn png_error(failure: ReadFailure, error: &png::DecodingError) -> DecodeError {
    match error {
        png::DecodingError::IoError(error) => failure(error),
        _ => None,
    }
    .unwrap_or_else(|| DecodeError::Adapter(format!("PNG: {error}")))
}

fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), DecodeError> {
    let mut decoder = png_decoder(Cursor::new(bytes));
    let (width, height) = decoder
        .read_header_info()
        .map_err(|error| png_error(|_| None, &error))?
        .size();
    check_size(StillFormat::Png, width, height)?;
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|error| png_error(|_| None, &error))?;
    let (color, depth) = reader.output_color_type();
    let channels = color.samples();
    let sample_size = if depth == png::BitDepth::Sixteen {
        2
    } else {
        1
    };
    let pixels = width as usize * height as usize;
    let source_size = channels * sample_size;
    let mut buffer = vec![0; pixels * source_size.max(4)];
    let written = reader
        .output_buffer_size()
        .and_then(|written| buffer.get_mut(..written))
        .ok_or_else(|| DecodeError::Adapter("PNG: the decoded size disagrees".into()))?;
    let frame = reader
        .next_frame(written)
        .map_err(|error| png_error(|_| None, &error))?;
    // The first frame is the `IDAT` image; an `fcTL` before it must give the canvas size.
    if (frame.width, frame.height) != (width, height) {
        return Err(DecodeError::Adapter(format!(
            "PNG: a {}x{} picture in a {width}x{height} canvas",
            frame.width, frame.height
        )));
    }
    let wide = |sample: &[u8]| round_16_to_8(u16::from_be_bytes([sample[0], sample[1]]));
    match (channels, sample_size) {
        (4, 1) => {}
        (3, 1) => expand_in_place(&mut buffer, pixels, 3, |p| [p[0], p[1], p[2], 255]),
        (2, 1) => expand_in_place(&mut buffer, pixels, 2, |p| [p[0], p[0], p[0], p[1]]),
        (1, 1) => expand_in_place(&mut buffer, pixels, 1, |p| [p[0], p[0], p[0], 255]),
        (4, 2) => expand_in_place(&mut buffer, pixels, 8, |p| {
            [wide(&p[0..]), wide(&p[2..]), wide(&p[4..]), wide(&p[6..])]
        }),
        (3, 2) => expand_in_place(&mut buffer, pixels, 6, |p| {
            [wide(&p[0..]), wide(&p[2..]), wide(&p[4..]), 255]
        }),
        (2, 2) => expand_in_place(&mut buffer, pixels, 4, |p| {
            let gray = wide(p);
            [gray, gray, gray, wide(&p[2..])]
        }),
        (1, 2) => expand_in_place(&mut buffer, pixels, 2, |p| {
            let gray = wide(p);
            [gray, gray, gray, 255]
        }),
        _ => {
            return Err(DecodeError::Unsupported(format!(
                "PNG: {color:?} at {} bits after expansion",
                depth as u8
            )));
        }
    }
    buffer.truncate(pixels * 4);
    if source_size > 4 {
        buffer.shrink_to_fit();
    }
    Ok((width, height, buffer))
}

/// A 16-bit sample on the 8-bit scale: `value / 256` rounded half up, at most 255.
fn round_16_to_8(value: u16) -> u8 {
    u8::try_from((u32::from(value) + 128) >> 8).unwrap_or(u8::MAX)
}

fn jpeg_decoder(bytes: &[u8]) -> zune_jpeg::JpegDecoder<zune_core::bytestream::ZCursor<&[u8]>> {
    // Any 16-bit side parses, so `check_size` gives the refusal.
    let options = zune_core::options::DecoderOptions::default()
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        // RGB, not RGBA: zune-jpeg 0.5 misaligns four-channel output from CMYK and YCCK.
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGB);
    zune_jpeg::JpegDecoder::new_with_options(zune_core::bytestream::ZCursor::new(bytes), options)
}

fn jpeg_error(error: zune_jpeg::errors::DecodeErrors) -> DecodeError {
    match error {
        zune_jpeg::errors::DecodeErrors::Unsupported(scheme) => {
            DecodeError::Unsupported(format!("JPEG: {scheme:?}"))
        }
        error => DecodeError::Adapter(format!("JPEG: {error}")),
    }
}

fn jpeg_size<T: zune_core::bytestream::ZByteReaderTrait>(
    decoder: &zune_jpeg::JpegDecoder<T>,
) -> Result<(u32, u32), DecodeError> {
    let malformed = || DecodeError::Adapter("JPEG: no frame header".into());
    let (width, height) = decoder.dimensions().ok_or_else(malformed)?;
    let side = |value: usize| u32::try_from(value).map_err(|_| malformed());
    Ok((side(width)?, side(height)?))
}

fn decode_jpeg(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), DecodeError> {
    let mut decoder = jpeg_decoder(bytes);
    decoder.decode_headers().map_err(jpeg_error)?;
    let (width, height) = jpeg_size(&decoder)?;
    check_size(StillFormat::Jpeg, width, height)?;
    let mut rgba = rgba_buffer(width, height);
    let pixels = width as usize * height as usize;
    decoder
        .decode_into(&mut rgba[..pixels * 3])
        .map_err(jpeg_error)?;
    expand_in_place(&mut rgba, pixels, 3, |p| [p[0], p[1], p[2], 255]);
    Ok((width, height, rgba))
}

fn webp_error(failure: ReadFailure, error: &image_webp::DecodingError) -> DecodeError {
    match error {
        image_webp::DecodingError::UnsupportedFeature(feature) => {
            Some(DecodeError::Unsupported(format!("WebP: {feature}")))
        }
        image_webp::DecodingError::IoError(error) => failure(error),
        _ => None,
    }
    .unwrap_or_else(|| DecodeError::Adapter(format!("WebP: {error}")))
}

/// A WebP decoder past the headers of a picture that is not animated.
fn webp_decoder<R: BufRead + Seek>(
    reader: R,
    failure: ReadFailure,
) -> Result<image_webp::WebPDecoder<R>, DecodeError> {
    let decoder =
        image_webp::WebPDecoder::new(reader).map_err(|error| webp_error(failure, &error))?;
    if decoder.is_animated() {
        return Err(DecodeError::Unsupported(
            "WebP: an animated picture is not a still".into(),
        ));
    }
    Ok(decoder)
}

fn decode_webp(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), DecodeError> {
    let mut decoder = webp_decoder(Cursor::new(bytes), |_| None)?;
    let (width, height) = decoder.dimensions();
    check_size(StillFormat::WebP, width, height)?;
    let mut rgba = rgba_buffer(width, height);
    let pixels = width as usize * height as usize;
    if decoder.has_alpha() {
        decoder
            .read_image(&mut rgba)
            .map_err(|error| webp_error(|_| None, &error))?;
    } else {
        decoder
            .read_image(&mut rgba[..pixels * 3])
            .map_err(|error| webp_error(|_| None, &error))?;
        expand_in_place(&mut rgba, pixels, 3, |p| [p[0], p[1], p[2], 255]);
    }
    Ok((width, height, rgba))
}

#[cfg(test)]
#[path = "stills_tests.rs"]
mod tests;
