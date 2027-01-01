use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use alpha2_media::stills::{decode_still, probe_still};
use resvg::usvg::{self, ImageKind, Node};
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::raster::{refusal, upright, webp_picture_size};

struct Weight {
    pixel: f64,
    byte: f64,
}

const PNG: Weight = Weight {
    pixel: 2.0,
    byte: 1.0,
};
const JPEG: Weight = Weight {
    pixel: 2.5,
    byte: 7.0,
};
const GIF: Weight = Weight {
    pixel: 3.5,
    byte: 4.0,
};
const WEBP_LOSSY: Weight = Weight {
    pixel: 3.0,
    byte: 28.0,
};
const WEBP_LOSSLESS: Weight = Weight {
    pixel: 1.0,
    byte: 2.0,
};

/// What resvg 0.47.0 decodes each time it draws a raster image.
#[derive(Clone, Copy, Default)]
pub(super) struct Raster {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) decode_fills: f64,
}

impl Raster {
    /// `None` for a nested SVG and for a picture whose header the decoder refuses.
    pub(super) fn of(kind: &ImageKind) -> Option<Self> {
        let (data, (width, height), weight, most_bytes) = match kind {
            ImageKind::PNG(data) => {
                let size = png_size(data)?;
                // Four 16-bit samples and a filter byte per row.
                (data, size, PNG, 9 * area(size))
            }
            ImageKind::JPEG(data) => (data, jpeg_size(data)?, JPEG, u64::MAX),
            ImageKind::GIF(data) => {
                let size = gif_size(data)?;
                // GIF89a appendix F: a code is at most 12 bits and stands for a pixel or more.
                (data, size, GIF, 2 * area(size))
            }
            ImageKind::WEBP(data) => {
                let webp = webp(data)?;
                let weight = if webp.lossless {
                    WEBP_LOSSLESS
                } else {
                    WEBP_LOSSY
                };
                (data, webp.size, weight, webp.bytes)
            }
            ImageKind::SVG(_) => return None,
        };
        let bytes = (data.len() as u64).min(most_bytes);
        #[expect(clippy::cast_precision_loss, reason = "a cost estimate")]
        let decode_fills = weight.pixel * area((width, height)) as f64 + weight.byte * bytes as f64;
        Some(Self {
            width,
            height,
            decode_fills,
        })
    }

    pub(super) fn pixels(self) -> u64 {
        area((self.width, self.height))
    }
}

#[derive(Default)]
pub(super) struct Rasters {
    known: HashMap<usize, Raster>,
    pub(super) bytes: usize,
}

impl Rasters {
    pub(super) fn of(group: &usvg::Group) -> Self {
        let mut rasters = Self::default();
        rasters.collect(group);
        rasters
    }

    fn collect(&mut self, group: &usvg::Group) {
        for node in group.children() {
            match node {
                Node::Group(inner) => self.collect(inner),
                Node::Image(image) => {
                    if let Some(data) = encoded(image.kind())
                        && let std::collections::hash_map::Entry::Vacant(entry) =
                            self.known.entry(address(data))
                    {
                        entry.insert(Raster::of(image.kind()).unwrap_or_default());
                        self.bytes = self.bytes.saturating_add(data.capacity());
                    }
                }
                Node::Path(_) | Node::Text(_) => {}
            }
            node.subroots(|root| self.collect(root));
        }
    }

    pub(super) fn get(&self, kind: &ImageKind) -> Raster {
        encoded(kind)
            .and_then(|data| self.known.get(&address(data)))
            .copied()
            .unwrap_or_default()
    }

    /// Decoded raster pixels `group` draws, counted per draw since resvg decodes on every draw.
    pub(super) fn drawn_pixels(&self, group: &usvg::Group) -> u64 {
        let mut pixels = 0_u64;
        for node in group.children() {
            match node {
                Node::Group(inner) => pixels = pixels.saturating_add(self.drawn_pixels(inner)),
                Node::Image(image) => {
                    pixels = pixels.saturating_add(self.get(image.kind()).pixels());
                }
                Node::Path(_) | Node::Text(_) => {}
            }
            node.subroots(|root| pixels = pixels.saturating_add(self.drawn_pixels(root)));
        }
        pixels
    }
}

pub(super) fn encoded(kind: &ImageKind) -> Option<&Arc<Vec<u8>>> {
    match kind {
        ImageKind::JPEG(data)
        | ImageKind::PNG(data)
        | ImageKind::GIF(data)
        | ImageKind::WEBP(data) => Some(data),
        ImageKind::SVG(_) => None,
    }
}

fn address(data: &Arc<Vec<u8>>) -> usize {
    Arc::as_ptr(data) as usize
}

fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    let header = decoder.read_header_info().ok()?;
    Some((header.width, header.height))
}

// resvg 0.47.0 reads no Exif orientation and draws a JPEG of four components in wrong colors.
pub(super) fn redrawn(kind: &ImageKind) -> Option<Result<ImageKind, String>> {
    let data = encoded(kind)?;
    let turned = probe_still(data).is_ok_and(|info| !info.orientation.is_upright());
    let four_components = matches!(kind, ImageKind::JPEG(_)) && jpeg_components(data) == Some(4);
    (turned || four_components).then(|| as_png(data).map(|png| ImageKind::PNG(Arc::new(png))))
}

fn as_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let still = decode_still(bytes).map_err(refusal)?;
    let info = still.info;
    let ((width, height), rgba) = upright((info.width, info.height), still.rgba, info.orientation);
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .and_then(|mut writer| {
            writer.write_image_data(&rgba)?;
            writer.finish()
        })
        .map_err(|error| error.to_string())?;
    Ok(png)
}

fn jpeg_components(bytes: &[u8]) -> Option<u8> {
    Some(jpeg_header(bytes)?.info()?.components)
}

/// The size zune-jpeg 0.5.15 decodes a JPEG at, up to the 65,535 a side its header can say.
pub(crate) fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = jpeg_header(bytes)?.dimensions()?;
    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
}

fn jpeg_header(bytes: &[u8]) -> Option<zune_jpeg::JpegDecoder<ZCursor<&[u8]>>> {
    let options = DecoderOptions::default()
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX));
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    Some(decoder)
}

/// resvg draws a GIF's first frame at the size of its own descriptor.
fn gif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut decoder = gif::DecodeOptions::new().read_info(bytes).ok()?;
    let frame = decoder.next_frame_info().ok()??;
    Some((u32::from(frame.width), u32::from(frame.height)))
}

struct Webp {
    size: (u32, u32),
    bytes: u64,
    lossless: bool,
}

/// image-webp allocates a canvas of the size the file declares, and decodes a picture at the size
/// of the picture's own header before it compares the two.
fn webp(bytes: &[u8]) -> Option<Webp> {
    let decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    let mut webp = Webp {
        size: decoder.dimensions(),
        bytes: 0,
        lossless: true,
    };
    let mut chunks = webp_chunks(bytes, 12);
    while let Some((kind, data)) = chunks.next() {
        if kind == b"ANMF" {
            // RFC 9649 2.7.1.1: 16 bytes of frame header.
            for (kind, data) in webp_chunks(data, 16) {
                webp.picture(kind, data);
            }
            chunks = webp_chunks(&[], 0);
        } else {
            webp.picture(kind, data);
        }
    }
    Some(webp)
}

impl Webp {
    fn picture(&mut self, kind: &[u8], data: &[u8]) {
        let Some((width, height)) = webp_picture_size(kind, data) else {
            return;
        };
        self.size = (self.size.0.max(width), self.size.1.max(height));
        self.bytes = self.bytes.saturating_add(data.len() as u64);
        self.lossless &= kind == b"VP8L";
    }
}

fn webp_chunks(bytes: &[u8], at: usize) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = bytes.get(at..).unwrap_or_default();
    std::iter::from_fn(move || {
        let (kind, after) = rest.split_at_checked(4)?;
        let (length, after) = after.split_first_chunk::<4>()?;
        let length = u32::from_le_bytes(*length) as usize;
        let end = length.min(after.len());
        rest = after.get(end + (end & 1)..).unwrap_or_default();
        Some((kind, &after[..end]))
    })
}
