//! OpenEXR flat RGB(A) or Y(A), half or 32-bit float, read as premultiplied linear half floats in
//! BT.709 primaries.
//!
//! The canvas is the display window; outside the data window is transparent. Alpha is already
//! premultiplied per the OpenEXR spec. Color is the file's chromaticities (BT.709 if absent or
//! degenerate) or the project's primaries, adapted to D65 with Bradford. Out-of-range values are
//! kept; non-finite samples become `0` and over-range floats clamp to the half range, both
//! reported. Deep data and integer color channels are refused; other parts and channels are
//! reported and skipped.

use std::io::Cursor;
use std::sync::Arc;

use alpha2_model::{LinearPrimaries, ProviderSource};
use alpha2_time::MediaTime;
use exr::block::reader::ChunksReader as _;
use exr::meta::BlockDescription;
use exr::meta::attribute::{ChannelDescription, ChannelList, SampleType};
use half::f16;
use half::slice::{HalfBitsSliceExt as _, HalfFloatSliceExt as _};

use crate::api::{
    ColorOrigin, Diagnostic, ExtensionError, Format, FramePixels, LinearColor, ProbeReport,
    ResourceResolver, Timing, VisualFrame, VisualProvider, VisualSource,
};
use crate::budget::{MAX_CANVAS_PIXELS, check_canvas, check_document_size};

const MAGIC: [u8; 4] = [0x76, 0x2f, 0x31, 0x01];

/// Most bytes one block of a part may decompress to. The decoder holds a block of every channel,
/// shown or not, and peaks at two to three times its size.
pub(crate) const MAX_EXR_BLOCK_BYTES: u64 = 256 << 20;

/// Most bytes all blocks of one part may decompress to. The exr crate decompresses every block of
/// the part it reads, shown channels or not.
pub(crate) const MAX_EXR_PART_BYTES: u64 = 1 << 30;

pub(crate) fn is_exr(bytes: &[u8]) -> bool {
    bytes.starts_with(&MAGIC)
}

/// Reads still OpenEXR images.
pub struct ExrProvider;

impl VisualProvider for ExrProvider {
    fn name(&self) -> &'static str {
        "exr"
    }

    fn probe(&self, bytes: &[u8]) -> Option<Result<ProbeReport, ExtensionError>> {
        is_exr(bytes).then(|| decode_exr(bytes, None).map(|image| still_report(&image)))
    }

    fn open(
        &self,
        bytes: Arc<[u8]>,
        source: &ProviderSource,
        _resolver: &dyn ResourceResolver,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        let ProviderSource::Exr { primaries } = source else {
            return Err(ExtensionError::Mismatch("not an OpenEXR source".into()));
        };
        if !is_exr(&bytes) {
            return Err(ExtensionError::Mismatch("not an OpenEXR file".into()));
        }
        check_document_size(source, &bytes, bytes.len() as u64)?;
        let image = decode_exr(&bytes, primaries.map(project_color))?;
        let report = still_report(&image);
        Ok(Box::new(ExrSource {
            report,
            frame: VisualFrame {
                width: image.width,
                height: image.height,
                pixels: FramePixels::LinearF16(image.pixels),
                index: 0,
                start: MediaTime::from_ticks(i64::MIN),
                end: None,
                diagnostics: Vec::new(),
            },
        }))
    }
}

fn still_report(image: &ExrImage) -> ProbeReport {
    ProbeReport {
        format: Format::Exr,
        width: image.width,
        height: image.height,
        timing: Timing::Static,
        loop_count: None,
        items: Vec::new(),
        item: None,
        color: Some(image.color.clone()),
        diagnostics: image.diagnostics.clone(),
    }
}

struct ExrSource {
    report: ProbeReport,
    frame: VisualFrame,
}

impl VisualSource for ExrSource {
    fn report(&self) -> &ProbeReport {
        &self.report
    }

    fn render(
        &mut self,
        _time: MediaTime,
        _fit: (u32, u32),
    ) -> Result<VisualFrame, ExtensionError> {
        Ok(self.frame.clone())
    }

    fn resident_bytes(&self) -> usize {
        self.frame.pixels.byte_len()
    }
}

pub(crate) struct ExrImage {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Premultiplied linear BT.709 RGBA half floats.
    pub(crate) pixels: Arc<[u16]>,
    pub(crate) color: LinearColor,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

pub(crate) fn project_color(primaries: LinearPrimaries) -> LinearColor {
    LinearColor {
        primaries: Some(primaries),
        chromaticities: named_chromaticities(primaries),
        origin: ColorOrigin::Project,
    }
}

/// Decodes an OpenEXR file, overriding its color with `color` when given. Only the shown part is
/// decompressed, with all its channels, and its shown channels are placed block by block.
pub(crate) fn decode_exr(
    bytes: &[u8],
    color: Option<LinearColor>,
) -> Result<ExrImage, ExtensionError> {
    check_channel_lists(bytes)?;
    let reader = exr::block::read(Cursor::new(bytes), false).map_err(exr_error)?;
    let headers = reader.headers();
    if headers.iter().all(|header| header.deep) {
        return Err(ExtensionError::Unsupported(
            "deep OpenEXR data is not supported".into(),
        ));
    }
    check_block_bytes(headers)?;
    let Some(part) = headers.iter().position(|header| {
        !header.deep
            && channels_shown(header.channels.list.iter().map(|c| c.name.to_string())).is_some()
    }) else {
        let names = headers
            .iter()
            .flat_map(|header| {
                header
                    .channels
                    .list
                    .iter()
                    .map(|channel| channel.name.to_string())
            })
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ExtensionError::Unsupported(format!(
            "no part has R, G, and B channels or a Y channel (it has {names})"
        )));
    };
    let header = headers[part].clone();
    let display = header.shared_attributes.display_window;
    let (width, height) = (
        u32::try_from(display.size.x()).unwrap_or(u32::MAX),
        u32::try_from(display.size.y()).unwrap_or(u32::MAX),
    );
    let mut diagnostics = check_part(&header, width, height, part, headers.len())?;
    let color = color.unwrap_or_else(|| {
        let declared = file_color(header.shared_attributes.chromaticities);
        if defines_color_space(declared.chromaticities) {
            return declared;
        }
        // Degenerate primaries or a point at y = 0 would turn every pixel into NaN, so ignore them.
        diagnostics.push(Diagnostic::UnsupportedFeature {
            feature: "chromaticities that define no color space".into(),
            path: "/chromaticities".into(),
            count: 1,
        });
        file_color(None)
    });

    let channels = &header.channels.list;
    let shown = channels_shown(channels.iter().map(|channel| channel.name.to_string()))
        .ok_or_else(|| ExtensionError::Malformed("the part's channels could not be read".into()))?;
    let others = (0..channels.len())
        .filter(|index| !shown.contains(&Some(*index)))
        .collect::<Vec<_>>();
    if let Some(first) = others.first() {
        diagnostics.push(Diagnostic::UnsupportedFeature {
            feature: "channels besides R, G, B, A, and Y".into(),
            path: format!("/channels/{}", channels[*first].name),
            count: others.len(),
        });
    }
    for channel in shown.iter().flatten().map(|index| &channels[*index]) {
        check_channel(channel)?;
    }
    if shown
        .iter()
        .flatten()
        .any(|index| channels[*index].sample_type == SampleType::F32)
    {
        diagnostics.push(Diagnostic::ReducedPrecision);
    }

    let matrix = to_bt709(color.chromaticities);
    let (pixels, counts) = read_part(reader, part, &header, shown, matrix)?;
    if counts.non_finite > 0 {
        diagnostics.push(Diagnostic::NonFiniteSamples {
            count: counts.non_finite,
        });
    }
    if counts.out_of_range > 0 {
        diagnostics.push(Diagnostic::OutOfHalfRange {
            count: counts.out_of_range,
        });
    }
    Ok(ExrImage {
        width,
        height,
        pixels,
        color,
        diagnostics,
    })
}

fn read_part(
    reader: exr::block::reader::Reader<Cursor<&[u8]>>,
    part: usize,
    header: &exr::meta::header::Header,
    shown: [Option<usize>; 4],
    matrix: Option<[[f32; 3]; 3]>,
) -> Result<(Arc<[u16]>, Counts), ExtensionError> {
    let display = header.shared_attributes.display_window;
    let mut pixels: Arc<[u16]> = std::iter::repeat_n(0, display.size.area() * 4).collect();
    let mut canvas = Canvas::new(header, shown, matrix, Arc::make_mut(&mut pixels));
    reader
        .filter_chunks(false, |_, tile, block| {
            block.layer == part && tile.is_largest_resolution_level()
        })
        .map_err(exr_error)?
        .decompress_sequential(false, |_, block| {
            canvas.place_block(&block, &header.channels);
            Ok(())
        })
        .map_err(exr_error)?;
    let Canvas { counts, .. } = canvas;
    Ok((pixels, counts))
}

/// Refuses a channel list stored under a name other than `channels`. The exr reader checks such
/// attributes in hash order, so probe and open could otherwise fail for different reasons.
///
/// Walks the header as the reader does: a null where a name starts ends the header, and a name
/// or type is at least one byte and then up to a null.
fn check_channel_lists(bytes: &[u8]) -> Result<(), ExtensionError> {
    // A name or type: the first byte, then up to a null, at most 256 bytes.
    fn text(bytes: &[u8], at: &mut usize) -> Option<Vec<u8>> {
        let rest = bytes.get(*at..)?;
        let end = 1 + rest
            .get(1..)?
            .iter()
            .take(256)
            .position(|byte| *byte == 0)?;
        *at += end + 1;
        Some(rest[..end].to_vec())
    }
    let Some(flags) = bytes.get(4..8) else {
        return Ok(());
    };
    let multipart = flags[1] & 0x10 != 0;
    let mut at = 8;
    loop {
        let mut attributes = 0;
        loop {
            match bytes.get(at) {
                None => return Ok(()),
                Some(0) => {
                    at += 1;
                    break;
                }
                Some(_) => {}
            }
            let Some(name) = text(bytes, &mut at) else {
                return Ok(());
            };
            attributes += 1;
            let Some(kind) = text(bytes, &mut at) else {
                return Ok(());
            };
            let Some(size) = bytes
                .get(at..at + 4)
                .and_then(|size| usize::try_from(i32::from_le_bytes(size.try_into().ok()?)).ok())
            else {
                return Ok(());
            };
            if kind == b"chlist" && name != b"channels" {
                return Err(ExtensionError::Malformed(format!(
                    "a header holds a channel list besides `channels`: `{}`",
                    String::from_utf8_lossy(&name)
                )));
            }
            at = at.saturating_add(4).saturating_add(size);
        }
        // A multi-part file's headers end with an empty one.
        if !multipart || attributes == 0 {
            return Ok(());
        }
    }
}

/// Refuses a channel shown that is not one sample of color per pixel.
fn check_channel(channel: &ChannelDescription) -> Result<(), ExtensionError> {
    if channel.sampling.x() != 1 || channel.sampling.y() != 1 {
        return Err(ExtensionError::Unsupported(format!(
            "channel {} is subsampled",
            channel.name
        )));
    }
    if channel.sample_type == SampleType::U32 {
        return Err(ExtensionError::Unsupported(format!(
            "channel {} holds integers, not colors",
            channel.name
        )));
    }
    Ok(())
}

/// Refuses a part too large to open, and reports what is not shown.
fn check_part(
    header: &exr::meta::header::Header,
    width: u32,
    height: u32,
    part: usize,
    parts: usize,
) -> Result<Vec<Diagnostic>, ExtensionError> {
    check_canvas(width, height)?;
    let data_pixels = u64::try_from(header.layer_size.x())
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::try_from(header.layer_size.y()).unwrap_or(u64::MAX));
    if data_pixels > MAX_CANVAS_PIXELS {
        return Err(ExtensionError::Budget(format!(
            "a {}x{} data window is larger than {MAX_CANVAS_PIXELS} pixels",
            header.layer_size.x(),
            header.layer_size.y()
        )));
    }
    let mut diagnostics = Vec::new();
    if parts > 1 {
        diagnostics.push(Diagnostic::UnsupportedFeature {
            feature: "more than one part".into(),
            path: format!("/parts/{}", usize::from(part == 0)),
            count: parts - 1,
        });
    }
    let aspect = header.shared_attributes.pixel_aspect;
    if (aspect - 1.0).abs() > 1e-6 {
        diagnostics.push(Diagnostic::UnsupportedFeature {
            feature: format!("pixel aspect ratio {aspect}"),
            path: "/pixelAspectRatio".into(),
            count: 1,
        });
    }
    Ok(diagnostics)
}

/// Refuses a file with a flat part whose largest block decompresses past
/// [`MAX_EXR_BLOCK_BYTES`], or whose data window decompresses past [`MAX_EXR_PART_BYTES`], shown
/// or not. Saturating, since a hostile tile size overflows the exr crate's own block size.
fn check_block_bytes(headers: &[exr::meta::header::Header]) -> Result<(), ExtensionError> {
    let wide = |value: usize| u64::try_from(value).unwrap_or(u64::MAX);
    for header in headers.iter().filter(|header| !header.deep) {
        let (columns, rows) = match header.blocks {
            BlockDescription::Tiles(tiles) => (tiles.tile_size.x(), tiles.tile_size.y()),
            BlockDescription::ScanLines => (
                header.layer_size.x(),
                header.compression.scan_lines_per_block(),
            ),
        };
        let bytes = wide(header.channels.bytes_per_pixel)
            .saturating_mul(wide(columns))
            .saturating_mul(wide(rows));
        if bytes > MAX_EXR_BLOCK_BYTES {
            return Err(ExtensionError::Budget(format!(
                "a part decodes blocks of {bytes} bytes for its {} channels, more than {MAX_EXR_BLOCK_BYTES}",
                header.channels.list.len()
            )));
        }
        let part = wide(header.channels.bytes_per_pixel)
            .saturating_mul(wide(header.layer_size.x()))
            .saturating_mul(wide(header.layer_size.y()));
        if part > MAX_EXR_PART_BYTES {
            return Err(ExtensionError::Budget(format!(
                "a part decodes to {part} bytes for its {} channels, more than {MAX_EXR_PART_BYTES}",
                header.channels.list.len()
            )));
        }
    }
    Ok(())
}

/// Where data-window position `at` lands in the display window, if inside.
fn place(offset: i64, at: usize, size: usize) -> Option<usize> {
    usize::try_from(offset + i64::try_from(at).ok()?)
        .ok()
        .filter(|position| *position < size)
}

struct Displayed {
    samples_before: usize,
    positions: std::ops::Range<usize>,
}

fn displayed(offset: i64, start: usize, count: usize, size: usize) -> Option<Displayed> {
    let first = offset.checked_add(i64::try_from(start).ok()?)?;
    let end = first.checked_add(i64::try_from(count).ok()?)?;
    let samples_before = usize::try_from(first.checked_neg()?.max(0)).ok()?;
    let positions = usize::try_from(first.max(0)).ok()?..usize::try_from(end).ok()?.min(size);
    (positions.start < positions.end).then_some(Displayed {
        samples_before,
        positions,
    })
}

/// The display-window canvas, filled row by row as blocks decompress.
struct Canvas<'a> {
    width: usize,
    height: usize,
    /// Data window offset in the display window; both are within `i32`.
    offset: (i64, i64),
    /// Channel indices for red, green, blue, and alpha.
    shown: [Option<usize>; 4],
    rows: Rows,
    pixels: &'a mut [u16],
    counts: Counts,
}

enum Rows {
    HalfBits,
    Floats(FloatRows),
}

impl<'a> Canvas<'a> {
    fn new(
        header: &exr::meta::header::Header,
        shown: [Option<usize>; 4],
        matrix: Option<[[f32; 3]; 3]>,
        pixels: &'a mut [u16],
    ) -> Self {
        let display = header.shared_attributes.display_window;
        let position = header.own_attributes.layer_position;
        let sample_types =
            shown.map(|slot| slot.map(|index| header.channels.list[index].sample_type));
        let shown_as_stored = matrix.is_none()
            && sample_types
                .iter()
                .flatten()
                .all(|sample_type| *sample_type == SampleType::F16);
        let mut canvas = Self {
            width: display.size.x(),
            height: display.size.y(),
            offset: (
                i64::from(position.x()) - i64::from(display.position.x()),
                i64::from(position.y()) - i64::from(display.position.y()),
            ),
            shown,
            rows: if shown_as_stored {
                Rows::HalfBits
            } else {
                Rows::Floats(FloatRows {
                    stored_as_half: sample_types
                        .map(|sample_type| sample_type == Some(SampleType::F16)),
                    matrix,
                    samples: Default::default(),
                    halves: Vec::new(),
                    row: Vec::new(),
                })
            },
            pixels,
            counts: Counts::default(),
        };
        canvas.fill_with_zero_samples(header.layer_size);
        canvas
    }

    fn fill_with_zero_samples(&mut self, size: exr::math::Vec2<usize>) {
        let alpha = if self.shown[3].is_some() { 0.0 } else { 1.0 };
        let rgb = match &self.rows {
            Rows::Floats(FloatRows {
                matrix: Some(matrix),
                ..
            }) => multiply(matrix, [0.0; 3]),
            _ => [0.0; 3],
        };
        let zero_samples =
            [rgb[0], rgb[1], rgb[2], alpha].map(|value| f16::from_f32(value).to_bits());
        if zero_samples == [0; 4] {
            return;
        }
        let (Some(rows), Some(columns)) = (
            displayed(self.offset.1, 0, size.y(), self.height),
            displayed(self.offset.0, 0, size.x(), self.width),
        ) else {
            return;
        };
        let columns = columns.positions;
        for y in rows.positions {
            let row = &mut self.pixels[(y * self.width + columns.start) * 4..][..columns.len() * 4];
            for pixel in row.as_chunks_mut::<4>().0 {
                *pixel = zero_samples;
            }
        }
    }

    /// Places a decompressed block; each row is placed once its last channel is read.
    fn place_block(&mut self, block: &exr::block::UncompressedBlock, channels: &ChannelList) {
        let last = channels.list.len() - 1;
        let mut lines = [None::<&[u8]>; 4];
        for line in block.lines(channels) {
            let location = line.location;
            for (slot, shown) in self.shown.iter().enumerate() {
                if *shown == Some(location.channel) {
                    lines[slot] = Some(line.value);
                }
            }
            if location.channel != last {
                continue;
            }
            let row = std::mem::take(&mut lines);
            let Some(y) = place(self.offset.1, location.position.y(), self.height) else {
                continue;
            };
            let Some(Displayed {
                samples_before,
                positions,
            }) = displayed(
                self.offset.0,
                location.position.x(),
                location.sample_count,
                self.width,
            )
            else {
                continue;
            };
            let target =
                &mut self.pixels[(y * self.width + positions.start) * 4..][..positions.len() * 4];
            match &mut self.rows {
                Rows::HalfBits => {
                    place_half_bits(&row, samples_before, target, &mut self.counts);
                }
                Rows::Floats(floats) => {
                    floats.place(&row, samples_before, target, &mut self.counts);
                }
            }
        }
    }
}

const HALF_NON_FINITE: u16 = f16::INFINITY.to_bits();
const HALF_ONE: u16 = f16::ONE.to_bits();
const HALF_NEGATIVE_ZERO: u16 = f16::NEG_ZERO.to_bits();

fn place_half_bits(
    lines: &[Option<&[u8]>; 4],
    samples_before: usize,
    target: &mut [u16],
    counts: &mut Counts,
) {
    for (slot, line) in lines.iter().enumerate() {
        let pixels = target.as_chunks_mut::<4>().0;
        let Some(line) = line else {
            let missing = if slot == 3 { HALF_ONE } else { 0 };
            for pixel in pixels {
                pixel[slot] = missing;
            }
            continue;
        };
        let samples = line
            .as_chunks::<2>()
            .0
            .iter()
            .skip(samples_before)
            .map(|sample| u16::from_ne_bytes(*sample));
        for (pixel, bits) in pixels.iter_mut().zip(samples) {
            pixel[slot] = if bits & HALF_NON_FINITE == HALF_NON_FINITE {
                counts.non_finite += 1;
                0
            } else if slot == 3 && bits > HALF_NEGATIVE_ZERO {
                0
            } else if slot == 3 && bits > HALF_ONE && bits < HALF_NEGATIVE_ZERO {
                HALF_ONE
            } else {
                bits
            };
        }
    }
}

struct FloatRows {
    stored_as_half: [bool; 4],
    matrix: Option<[[f32; 3]; 3]>,
    samples: [Vec<f32>; 4],
    halves: Vec<u16>,
    row: Vec<f32>,
}

impl FloatRows {
    fn place(
        &mut self,
        lines: &[Option<&[u8]>; 4],
        samples_before: usize,
        target: &mut [u16],
        counts: &mut Counts,
    ) {
        let count = target.len() / 4;
        for (slot, samples) in self.samples.iter_mut().enumerate() {
            samples.clear();
            if let Some(line) = lines[slot] {
                if self.stored_as_half[slot] {
                    self.halves.clear();
                    self.halves.extend(
                        line.as_chunks::<2>()
                            .0
                            .iter()
                            .skip(samples_before)
                            .take(count)
                            .map(|sample| u16::from_ne_bytes(*sample)),
                    );
                    samples.resize(self.halves.len(), 0.0);
                    self.halves
                        .reinterpret_cast::<f16>()
                        .convert_to_f32_slice(samples);
                } else {
                    samples.extend(
                        line.as_chunks::<4>()
                            .0
                            .iter()
                            .skip(samples_before)
                            .take(count)
                            .map(|sample| f32::from_ne_bytes(*sample)),
                    );
                }
                for sample in samples.iter_mut() {
                    if !sample.is_finite() {
                        counts.non_finite += 1;
                        *sample = 0.0;
                    }
                }
            }
            samples.resize(count, if slot == 3 { 1.0 } else { 0.0 });
        }
        let [red, green, blue, alpha] = &self.samples;
        self.row.clear();
        self.row.resize(count * 4, 0.0);
        let channels = red.iter().zip(green).zip(blue).zip(alpha);
        for (pixel, (((red, green), blue), alpha)) in
            self.row.as_chunks_mut::<4>().0.iter_mut().zip(channels)
        {
            let mut rgb = [*red, *green, *blue];
            if let Some(matrix) = &self.matrix {
                rgb = multiply(matrix, rgb);
            }
            *pixel = [rgb[0], rgb[1], rgb[2], alpha.clamp(0.0, 1.0)];
        }
        target
            .reinterpret_cast_mut::<f16>()
            .convert_from_f32_slice(&self.row);
        for (bits, value) in target.iter_mut().zip(&self.row) {
            if *bits & HALF_NON_FINITE != HALF_NON_FINITE {
                continue;
            }
            *bits = if value.is_nan() {
                counts.non_finite += 1;
                0
            } else {
                counts.out_of_range += 1;
                if *value > 0.0 { f16::MAX } else { f16::MIN }.to_bits()
            };
        }
    }
}

/// Replaced samples, for diagnostics.
#[derive(Default)]
struct Counts {
    non_finite: usize,
    out_of_range: usize,
}

/// Channel indices shown as RGBA: R, G, B or Y for all three, plus A. `None` with neither.
fn channels_shown(names: impl Iterator<Item = String>) -> Option<[Option<usize>; 4]> {
    let names = names.collect::<Vec<_>>();
    let find = |name: &str| names.iter().position(|candidate| candidate == name);
    let alpha = find("A");
    match (find("R"), find("G"), find("B"), find("Y")) {
        (Some(red), Some(green), Some(blue), _) => {
            Some([Some(red), Some(green), Some(blue), alpha])
        }
        (_, _, _, Some(luma)) => Some([Some(luma), Some(luma), Some(luma), alpha]),
        _ => None,
    }
}

fn exr_error(error: exr::error::Error) -> ExtensionError {
    match error {
        exr::error::Error::NotSupported(message) => ExtensionError::Unsupported(message.into()),
        other => ExtensionError::Malformed(other.to_string()),
    }
}

/// The file's declared chromaticities, or the OpenEXR default.
fn file_color(declared: Option<exr::meta::attribute::Chromaticities>) -> LinearColor {
    let Some(declared) = declared else {
        return LinearColor {
            primaries: Some(LinearPrimaries::Bt709),
            chromaticities: named_chromaticities(LinearPrimaries::Bt709),
            origin: ColorOrigin::FormatDefault,
        };
    };
    let chromaticities = [declared.red, declared.green, declared.blue, declared.white]
        .map(|point| [point.x(), point.y()]);
    LinearColor {
        primaries: PRIMARIES.into_iter().find(|named| {
            named_chromaticities(*named)
                .iter()
                .flatten()
                .zip(chromaticities.iter().flatten())
                .all(|(a, b)| (a - b).abs() < 5e-4)
        }),
        chromaticities,
        origin: ColorOrigin::File,
    }
}

const PRIMARIES: [LinearPrimaries; 5] = [
    LinearPrimaries::Bt709,
    LinearPrimaries::Bt2020,
    LinearPrimaries::P3D65,
    LinearPrimaries::AcesAp0,
    LinearPrimaries::AcesAp1,
];

const D65: [f32; 2] = [0.3127, 0.3290];
const ACES_WHITE: [f32; 2] = [0.32168, 0.33767];

/// Red, green, blue, and white, CIE 1931 `[x, y]`.
pub(crate) const fn named_chromaticities(primaries: LinearPrimaries) -> [[f32; 2]; 4] {
    match primaries {
        LinearPrimaries::Bt709 => [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06], D65],
        LinearPrimaries::Bt2020 => [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046], D65],
        LinearPrimaries::P3D65 => [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060], D65],
        LinearPrimaries::AcesAp0 => [[0.7347, 0.2653], [0.0, 1.0], [0.0001, -0.0770], ACES_WHITE],
        LinearPrimaries::AcesAp1 => [[0.713, 0.293], [0.165, 0.830], [0.128, 0.044], ACES_WHITE],
    }
}

type Matrix = [[f64; 3]; 3];

/// The matrix from linear RGB in `chromaticities` to linear BT.709; `None` if already BT.709.
fn to_bt709(chromaticities: [[f32; 2]; 4]) -> Option<[[f32; 3]; 3]> {
    let bt709 = named_chromaticities(LinearPrimaries::Bt709);
    if chromaticities == bt709 {
        return None;
    }
    let to_xyz = rgb_to_xyz(chromaticities);
    let adapt = bradford(chromaticities[3], D65);
    let from_xyz = invert(&rgb_to_xyz(bt709));
    let matrix = product(&from_xyz, &product(&adapt, &to_xyz));
    // The largest coefficient is a few units; f32 keeps it to 1e-7.
    #[allow(clippy::cast_possible_truncation)]
    Some(matrix.map(|row| row.map(|value| value as f32)))
}

/// Whether the primaries span a triangle and no point lies on `y = 0`.
fn defines_color_space(chromaticities: [[f32; 2]; 4]) -> bool {
    to_bt709(chromaticities)
        .is_none_or(|matrix| matrix.iter().flatten().all(|value| value.is_finite()))
}

fn multiply(matrix: &[[f32; 3]; 3], rgb: [f32; 3]) -> [f32; 3] {
    matrix.map(|row| row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2])
}

fn xyz_of(point: [f32; 2]) -> [f64; 3] {
    let (x, y) = (f64::from(point[0]), f64::from(point[1]));
    [x / y, 1.0, (1.0 - x - y) / y]
}

/// RGB to CIE XYZ for primaries and white `[r, g, b, w]`, white at `Y = 1`.
fn rgb_to_xyz(chromaticities: [[f32; 2]; 4]) -> Matrix {
    let columns = [0, 1, 2].map(|index| xyz_of(chromaticities[index]));
    let primaries = [0, 1, 2].map(|row| columns.map(|column| column[row]));
    let white = xyz_of(chromaticities[3]);
    let scale = apply(&invert(&primaries), white);
    primaries.map(|row| [row[0] * scale[0], row[1] * scale[1], row[2] * scale[2]])
}

/// The Bradford chromatic adaptation from white `from` to white `to`.
fn bradford(from: [f32; 2], to: [f32; 2]) -> Matrix {
    const CONE: Matrix = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let source = apply(&CONE, xyz_of(from));
    let target = apply(&CONE, xyz_of(to));
    let scale = [0, 1, 2].map(|index| {
        let mut row = [0.0; 3];
        row[index] = target[index] / source[index];
        row
    });
    product(&invert(&CONE), &product(&scale, &CONE))
}

fn apply(matrix: &Matrix, vector: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row[0] * vector[0] + row[1] * vector[1] + row[2] * vector[2])
}

fn product(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [[0.0; 3]; 3];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (column, value) in out_row.iter_mut().enumerate() {
            *value = (0..3).map(|k| a[row][k] * b[k][column]).sum();
        }
    }
    out
}

fn invert(m: &Matrix) -> Matrix {
    let cofactor =
        |r0: usize, r1: usize, c0: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let adjugate = [
        [
            cofactor(1, 2, 1, 2),
            -cofactor(0, 2, 1, 2),
            cofactor(0, 1, 1, 2),
        ],
        [
            -cofactor(1, 2, 0, 2),
            cofactor(0, 2, 0, 2),
            -cofactor(0, 1, 0, 2),
        ],
        [
            cofactor(1, 2, 0, 1),
            -cofactor(0, 2, 0, 1),
            cofactor(0, 1, 0, 1),
        ],
    ];
    let determinant =
        m[0][0] * adjugate[0][0] + m[0][1] * adjugate[1][0] + m[0][2] * adjugate[2][0];
    adjugate.map(|row| row.map(|value| value / determinant))
}

#[cfg(test)]
pub(crate) fn matrix_to_bt709(primaries: LinearPrimaries) -> Option<[[f32; 3]; 3]> {
    to_bt709(named_chromaticities(primaries))
}

#[cfg(test)]
mod tests {
    use exr::meta::attribute::{ChannelDescription, SampleType, Text};
    use exr::meta::header::Header;
    use exr::prelude::SmallVec;

    use super::{MAX_EXR_PART_BYTES, check_block_bytes};
    use crate::api::ExtensionError;

    fn float_part(width: usize, height: usize, channels: usize) -> Header {
        let channels = (0..channels)
            .map(|at| ChannelDescription::named(format!("c{at}").as_str(), SampleType::F32))
            .collect::<SmallVec<_>>();
        Header::new(Text::new_or_panic("part"), (width, height), channels)
    }

    #[test]
    fn an_8k_part_of_four_float_channels_passes_the_header_checks() {
        assert!(check_block_bytes(&[float_part(7680, 4320, 4)]).is_ok());
        match check_block_bytes(&[float_part(7680, 4320, 9)]) {
            Err(ExtensionError::Budget(reason)) => {
                assert!(
                    reason.ends_with(&format!("more than {MAX_EXR_PART_BYTES}")),
                    "{reason}"
                );
            }
            other => panic!("{:?}", other.err()),
        }
    }
}
