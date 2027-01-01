//! Raster image reading shared by the providers.

#[cfg(any(
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie"
))]
use crate::api::ExtensionError;

/// The size a PNG header declares, or `None` if the bytes are not a PNG.
#[cfg(feature = "lottie")]
pub(crate) fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let field =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Some((field(16), field(20)))
}

/// The size a WebP picture chunk's own header says, which image-webp decodes it at.
#[cfg(any(feature = "animated-image", feature = "svg"))]
pub(crate) fn webp_picture_size(kind: &[u8], data: &[u8]) -> Option<(u32, u32)> {
    match kind {
        // RFC 6386 9.1: a frame tag, the start code, then 14 bits a side.
        b"VP8 " => {
            let side = |at: usize| {
                let bytes = data.get(at..at + 2)?;
                Some(u32::from(u16::from_le_bytes([bytes[0], bytes[1]]) & 0x3fff))
            };
            Some((side(6)?, side(8)?))
        }
        // RFC 9649 3.4: a signature byte, then 14 bits a side, each one less than the size.
        b"VP8L" => {
            let header = data.get(1..5)?;
            let header = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            Some(((header & 0x3fff) + 1, (header >> 14 & 0x3fff) + 1))
        }
        _ => None,
    }
}

#[cfg(any(feature = "lottie", feature = "svg"))]
pub(crate) fn refusal(error: alpha2_media::DecodeError) -> String {
    use alpha2_media::DecodeError::{Adapter, Damaged, Unsupported};
    match error {
        Unsupported(message) | Damaged(message) | Adapter(message) => message,
        other => other.to_string(),
    }
}

#[cfg(any(feature = "lottie", feature = "svg"))]
pub(crate) fn upright(
    (width, height): (u32, u32),
    stored: Vec<u8>,
    orientation: alpha2_media::Orientation,
) -> ((u32, u32), Vec<u8>) {
    use alpha2_media::Rotation;
    if orientation.is_upright() {
        return ((width, height), stored);
    }
    let size = orientation.displayed_size(width, height);
    let (across, down) = (width as usize, height as usize);
    let mut turned = vec![0; stored.len()];
    for (y, row) in stored.chunks_exact(across * 4).enumerate() {
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            let x = if orientation.mirror {
                across - 1 - x
            } else {
                x
            };
            let (x, y) = match orientation.rotation {
                Rotation::Deg0 => (x, y),
                Rotation::Deg90 => (down - 1 - y, x),
                Rotation::Deg180 => (across - 1 - x, down - 1 - y),
                Rotation::Deg270 => (y, across - 1 - x),
            };
            let at = (y * size.0 as usize + x) * 4;
            turned[at..at + 4].copy_from_slice(pixel);
        }
    }
    (size, turned)
}

/// Decodes a still PNG to straight RGBA8, checking the declared size before allocating.
///
/// # Errors
/// If [`check_canvas`](crate::budget::check_canvas) refuses the size or the PNG is malformed.
#[cfg(any(feature = "image-sequence", feature = "lottie"))]
pub(crate) fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), ExtensionError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|error| ExtensionError::Malformed(error.to_string()))?;
    let info = reader.info();
    crate::budget::check_canvas(info.width, info.height)?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| ExtensionError::Budget("the PNG is too large".into()))?;
    let mut buffer = vec![0; size];
    let output = reader
        .next_frame(&mut buffer)
        .map_err(|error| ExtensionError::Malformed(error.to_string()))?;
    let packed_rgba = output.color_type == png::ColorType::Rgba
        && output.bit_depth == png::BitDepth::Eight
        && output.line_size == output.width as usize * 4;
    let pixels = if packed_rgba {
        buffer.truncate(output.buffer_size());
        buffer
    } else {
        to_rgba8(
            &buffer[..output.buffer_size()],
            output.color_type,
            output.width,
            output.height,
            output.line_size,
        )?
    };
    Ok((output.width, output.height, pixels))
}

/// Converts a decoded 8-bit PNG frame (after expansion) to packed straight RGBA8.
#[cfg(any(
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie"
))]
pub(crate) fn to_rgba8(
    buffer: &[u8],
    color: png::ColorType,
    width: u32,
    height: u32,
    line_size: usize,
) -> Result<Vec<u8>, ExtensionError> {
    let channels = match color {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => {
            return Err(ExtensionError::Malformed(
                "an indexed PNG was not expanded".into(),
            ));
        }
    };
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for row in buffer.chunks(line_size).take(height as usize) {
        for pixel in row.chunks_exact(channels).take(width as usize) {
            pixels.extend_from_slice(&match pixel {
                [gray] => [*gray, *gray, *gray, 255],
                [gray, alpha] => [*gray, *gray, *gray, *alpha],
                [red, green, blue] => [*red, *green, *blue, 255],
                [red, green, blue, alpha] => [*red, *green, *blue, *alpha],
                _ => [0, 0, 0, 0],
            });
        }
    }
    Ok(pixels)
}

#[cfg(all(test, any(feature = "image-sequence", feature = "lottie")))]
mod tests {
    fn encoded(color: png::ColorType, samples: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(samples).expect("pixels");
        writer.finish().expect("png");
        bytes
    }

    #[test]
    fn every_eight_bit_png_decodes_to_packed_straight_rgba() {
        let rgba = [10, 20, 30, 40, 50, 60, 70, 255];
        for (color, samples, expected) in [
            (png::ColorType::Rgba, &rgba[..], rgba),
            (
                png::ColorType::Rgb,
                &[10, 20, 30, 50, 60, 70][..],
                [10, 20, 30, 255, 50, 60, 70, 255],
            ),
            (
                png::ColorType::GrayscaleAlpha,
                &[10, 40, 60, 255][..],
                [10, 10, 10, 40, 60, 60, 60, 255],
            ),
        ] {
            let decoded = super::decode_png(&encoded(color, samples)).expect("decoded");
            assert_eq!(decoded, (2, 1, expected.to_vec()), "{color:?}");
        }
    }
}
