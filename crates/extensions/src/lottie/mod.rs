//! Lottie JSON and dotLottie, evaluated by velato and rasterized with tiny-skia at the shown size.
//!
//! An animation is evaluated at whole frames. velato only reads the document [`normalize`]
//! produces, which reports unsupported features and refuses input that would panic or recurse or
//! expand without bound.

mod device;
mod normalize;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;
use std::sync::Arc;

use alpha2_media::Orientation;
use alpha2_media::stills::{decode_still, probe_still};
use alpha2_time::{FrameRate, MediaTime};
use base64::Engine as _;
use kurbo::{Affine, PathEl, Shape};
use peniko::{BlendMode as PenikoBlend, Brush, Compose, Extend, GradientKind, Mix};
use resvg::tiny_skia::{
    self, BlendMode, Color, FillRule, GradientStop, IntRect, IntSize, LineCap, LineJoin,
    LinearGradient, Mask, Paint, PathBuilder, PathStroker, Pixmap, PixmapMut, PixmapPaint, Point,
    RadialGradient, Shader, SpreadMode, Stroke, StrokeDash, SweepGradient, Transform,
};
use serde_json::Value;
use velato::model::ImageAsset;
use velato::{Composition, RenderSink, Renderer};

use alpha2_model::{MAX_LOTTIE_DOCUMENT_BYTES, ProviderSource};

use crate::api::{
    Diagnostic, ExtensionError, Format, FramePixels, FrameShape, ProbeReport, ResourceResolver,
    Timing, VisualFrame, VisualProvider, VisualSource,
};
use crate::budget::{MAX_HELD_PIXELS, check_canvas, check_document_size, check_image_pixels};
use crate::raster::refusal;

/// Most frames an animation may span.
const MAX_LOTTIE_FRAMES: f64 = 100_000.0;
/// Most bytes a dotLottie package unpacks to, all files together. Each JSON file is also held to
/// [`MAX_LOTTIE_DOCUMENT_BYTES`].
const MAX_LOTTIE_BYTES: u64 = 256 * 1024 * 1024;
/// Most files a dotLottie package holds.
const MAX_DOTLOTTIE_FILES: usize = 1_024;
/// Most bytes of a dotLottie central directory: a kibibyte per allowed file.
const MAX_DOTLOTTIE_DIRECTORY_BYTES: u64 = 1_024 * 1_024;

/// Reads Lottie JSON and dotLottie packages.
pub struct LottieProvider;

impl VisualProvider for LottieProvider {
    fn name(&self) -> &'static str {
        "lottie"
    }

    fn probe(&self, bytes: &[u8]) -> Option<Result<ProbeReport, ExtensionError>> {
        let size = check_document_size(
            &ProviderSource::Lottie { animation: None },
            bytes,
            bytes.len() as u64,
        );
        if is_zip(bytes) {
            return Some(
                size.and_then(|()| Package::read(bytes))
                    .and_then(|package| package.probe()),
            );
        }
        if is_json_object(bytes)
            && let Err(error) = size
        {
            return Some(Err(error));
        }
        let json = parse_lottie(bytes)?;
        Some(inspect(json, Format::Lottie).map(|(report, _, _)| report))
    }

    fn open(
        &self,
        bytes: Arc<[u8]>,
        source: &ProviderSource,
        resolver: &dyn ResourceResolver,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        Ok(Box::new(LottieSource::open(&bytes, source, resolver)?))
    }
}

impl LottieSource {
    fn open(
        bytes: &[u8],
        source: &ProviderSource,
        resolver: &dyn ResourceResolver,
    ) -> Result<Self, ExtensionError> {
        let item = match source {
            ProviderSource::Lottie { animation } => animation.as_deref(),
            _ => return Err(ExtensionError::Mismatch("not a Lottie source".into())),
        };
        check_document_size(source, bytes, bytes.len() as u64)?;
        let (json, package, format) = if is_zip(bytes) {
            let package = Package::read(bytes)?;
            (package.animation(item)?, Some(package), Format::DotLottie)
        } else {
            if item.is_some() {
                return Err(ExtensionError::Mismatch(
                    "a Lottie JSON file holds one animation".into(),
                ));
            }
            let json = parse_lottie(bytes)
                .ok_or_else(|| ExtensionError::Mismatch("not a Lottie animation".into()))?;
            (json, None, Format::Lottie)
        };
        let (mut report, held, sanitized) = inspect(json, format)?;
        if let Some(package) = &package {
            report.items.clone_from(&package.ids);
            report.item = Some(item.unwrap_or(&package.ids[0]).to_owned());
        }
        // The parsed document is many times the file size, so drop it before velato parses.
        let text = serde_json::to_vec(&sanitized)
            .map_err(|error| ExtensionError::Malformed(error.to_string()))?;
        drop(sanitized);
        let mut composition = Composition::from_slice(&text)
            .map_err(|error| ExtensionError::Malformed(format!("{error:?}")))?;
        drop(text);
        let fades = take_fades(&mut composition, held.faded);
        // Each asset is sized from its header and counted before it is decoded; assets naming one
        // file share one decode and count once.
        let mut images = HashMap::new();
        let mut decoded = HashMap::<String, Result<Arc<Pixmap>, Undrawn>>::new();
        let mut pixels = 0_u64;
        for (id, asset) in composition.images.iter().collect::<BTreeMap<_, _>>() {
            let key = asset_key(asset);
            let pixmap = if let Some(known) = decoded.get(&key) {
                known.clone()
            } else {
                let pixmap = match image_bytes(asset, package.as_ref(), resolver)? {
                    Some(bytes) => match image_size(&bytes) {
                        Ok((width, height)) => {
                            pixels = pixels.saturating_add(u64::from(width) * u64::from(height));
                            check_image_pixels(pixels)?;
                            decode_image(&bytes)
                                .map(Arc::new)
                                .map_err(Undrawn::Unreadable)
                        }
                        Err(undrawn) => Err(undrawn),
                    },
                    None => Err(Undrawn::Missing),
                };
                decoded.insert(key, pixmap.clone());
                pixmap
            };
            let href = || {
                format!(
                    "{}{}",
                    asset.directory.clone().unwrap_or_default(),
                    short(&asset.file_name)
                )
            };
            report.diagnostics.push(match pixmap {
                Ok(pixmap) => {
                    images.insert(id.clone(), pixmap);
                    continue;
                }
                Err(Undrawn::Missing) => Diagnostic::MissingImage { href: href() },
                Err(Undrawn::Unreadable(reason)) => Diagnostic::UnreadableImage {
                    href: href(),
                    reason,
                },
            });
        }
        Ok(Self {
            composition,
            composition_bytes: held.composition,
            fades,
            depth: held.depth,
            renderer: Renderer::new(),
            images,
            report,
            last: None,
        })
    }
}

fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

fn is_json_object(bytes: &[u8]) -> bool {
    bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{')
}

/// A Lottie document: a JSON root with canvas, rate, frame span, and layers.
fn parse_lottie(bytes: &[u8]) -> Option<Value> {
    if !is_json_object(bytes) {
        return None;
    }
    let json: Value = serde_json::from_slice(bytes).ok()?;
    let root = json.as_object()?;
    ["w", "h", "fr", "ip", "op"]
        .iter()
        .all(|key| root.get(*key).is_some_and(Value::is_number))
        .then_some(())
        .filter(|()| root.get("layers").is_some_and(Value::is_array))
        .map(|()| json)
}

/// Refuses, from the end records, a central directory with too many files or bytes before the
/// ZIP reader indexes it (an archive of empty files indexes to several times its size).
///
/// zip 9.0.5 tries every end record in the last 65,572 bytes, and for one that may be ZIP64,
/// every ZIP64 record between the offset its locator names and the locator, until one describes
/// a directory. Each of those it could take is checked, so a decoy it skips hides nothing. The
/// file count is checked again after reading.
fn check_directory(bytes: &[u8]) -> Result<(), ExtensionError> {
    const END: &[u8] = b"PK\x05\x06";
    const END64_LOCATOR: &[u8] = b"PK\x06\x07";
    const END64: &[u8] = b"PK\x06\x06";
    const END_SEARCH: usize = 65_572;
    let field = |at: usize, size: usize| {
        bytes.get(at..at.checked_add(size)?).map(|field| {
            field
                .iter()
                .rev()
                .fold(0_u64, |value, byte| value << 8 | u64::from(*byte))
        })
    };
    let check = |files: u64, size: u64| {
        if files > MAX_DOTLOTTIE_FILES as u64 {
            return Err(ExtensionError::Budget(format!(
                "the dotLottie package holds more than {MAX_DOTLOTTIE_FILES} files"
            )));
        }
        if size > MAX_DOTLOTTIE_DIRECTORY_BYTES {
            return Err(ExtensionError::Budget(format!(
                "the dotLottie package's central directory takes more than \
                 {MAX_DOTLOTTIE_DIRECTORY_BYTES} bytes"
            )));
        }
        Ok(())
    };
    let from = bytes.len().saturating_sub(END_SEARCH);
    let mut found = false;
    let mut zip64_searches = Vec::new();
    for at in (from..bytes.len().saturating_sub(21)).rev() {
        if !bytes[at..].starts_with(END)
            || field(at + 20, 2).is_none_or(|comment| at as u64 + 22 + comment > bytes.len() as u64)
        {
            continue;
        }
        found = true;
        let (Some(files), Some(size), Some(offset)) =
            (field(at + 10, 2), field(at + 12, 4), field(at + 16, 4))
        else {
            continue;
        };
        let zip64 = files == u64::from(u16::MAX)
            || size == u64::from(u32::MAX)
            || offset == u64::from(u32::MAX);
        let locator = at
            .checked_sub(20)
            .filter(|&locator| zip64 && bytes[locator..].starts_with(END64_LOCATOR));
        match locator {
            Some(locator) => {
                if let Some(start) = field(locator + 8, 8)
                    .and_then(|start| usize::try_from(start).ok())
                    .filter(|&start| start < locator)
                {
                    zip64_searches.push((start, locator));
                }
            }
            None => check(files, size)?,
        }
    }
    if !found {
        return Err(ExtensionError::Malformed(
            "dotLottie: no end of central directory record".into(),
        ));
    }
    let Some(&(lowest, _)) = zip64_searches.iter().min() else {
        return Ok(());
    };
    let highest = zip64_searches
        .iter()
        .map(|&(_, end)| end)
        .max()
        .unwrap_or(lowest);
    zip64_searches.sort_unstable();
    let furthest_end: Vec<usize> = zip64_searches
        .iter()
        .scan(0, |furthest, &(_, end)| {
            *furthest = end.max(*furthest);
            Some(*furthest)
        })
        .collect();
    let mut at = lowest;
    while let Some(found) = bytes[at..highest]
        .windows(END64.len())
        .position(|window| window == END64)
    {
        let record = at + found;
        let starts = zip64_searches.partition_point(|&(start, _)| start <= record);
        if starts > 0
            && furthest_end[starts - 1] > record
            && let (Some(files), Some(size)) = (field(record + 32, 8), field(record + 40, 8))
        {
            check(files, size)?;
        }
        at = record + 1;
    }
    Ok(())
}

/// Extra bytes, beyond twice the package, the ZIP reader may read while finding the directory.
const MAX_DIRECTORY_SEARCH: u64 = 4 * 1_024 * 1_024;

/// A package's bytes with a read budget, so the ZIP reader's record search stays linear
/// whatever its strategy. A valid package needs one pass; running out ends the search.
struct Metered<'a> {
    bytes: Cursor<&'a [u8]>,
    left: Rc<Cell<u64>>,
}

impl Read for Metered<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.left.get();
        if left == 0 {
            return Err(std::io::Error::other("the search for a directory is over"));
        }
        let take = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
        let read = self.bytes.read(&mut buf[..take])?;
        // Charge empty reads too, so the search cannot loop for free.
        self.left.set(left.saturating_sub((read as u64).max(1)));
        Ok(read)
    }
}

impl Seek for Metered<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.bytes.seek(to)
    }
}

/// A dotLottie package. Files are unpacked only when read (manifest, the shown animation, and
/// its images).
struct Package<'a> {
    ids: Vec<String>,
    archive: RefCell<zip::ZipArchive<Metered<'a>>>,
    /// Archive index by file name without a leading `/`.
    names: HashMap<String, usize>,
    /// Bytes unpacked so far, all files together.
    unpacked: Cell<u64>,
}

impl<'a> Package<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, ExtensionError> {
        check_directory(bytes)?;
        let left = Rc::new(Cell::new(
            MAX_DIRECTORY_SEARCH.saturating_add((bytes.len() as u64).saturating_mul(2)),
        ));
        let metered = Metered {
            bytes: Cursor::new(bytes),
            left: Rc::clone(&left),
        };
        let archive = zip::ZipArchive::new(metered).map_err(|error| {
            if left.get() == 0 {
                ExtensionError::Malformed(
                    "dotLottie: no end of central directory record describes a directory".into(),
                )
            } else {
                ExtensionError::Malformed(format!("dotLottie: {error}"))
            }
        })?;
        // File reads are budgeted separately in `Self::file`.
        left.set(u64::MAX);
        if archive.len() > MAX_DOTLOTTIE_FILES {
            return Err(ExtensionError::Budget(format!(
                "the dotLottie package holds more than {MAX_DOTLOTTIE_FILES} files"
            )));
        }
        let mut names = HashMap::new();
        for (index, name) in archive.file_names().enumerate() {
            let name =
                name.map_err(|error| ExtensionError::Malformed(format!("dotLottie: {error}")))?;
            if !name.ends_with('/') {
                names.insert(name.trim_start_matches('/').to_owned(), index);
            }
        }
        let package = Self {
            ids: Vec::new(),
            archive: RefCell::new(archive),
            names,
            unpacked: Cell::new(0),
        };
        let manifest: Value = serde_json::from_slice(
            &package
                .file("manifest.json", Some(MAX_LOTTIE_DOCUMENT_BYTES))?
                .ok_or_else(|| ExtensionError::Malformed("dotLottie: no manifest.json".into()))?,
        )
        .map_err(|error| ExtensionError::Malformed(format!("dotLottie: {error}")))?;
        let ids = manifest
            .get("animations")
            .and_then(Value::as_array)
            .map(|animations| {
                animations
                    .iter()
                    .filter_map(|animation| animation.get("id")?.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(ExtensionError::Malformed(
                "dotLottie: the manifest lists no animation".into(),
            ));
        }
        if ids.len() > MAX_DOTLOTTIE_FILES {
            return Err(ExtensionError::Budget(format!(
                "the dotLottie manifest lists more than {MAX_DOTLOTTIE_FILES} animations"
            )));
        }
        Ok(Self { ids, ..package })
    }

    /// A file's unpacked bytes, or `None` if absent. All reads share one budget, and a JSON
    /// document is also held to `document` bytes.
    ///
    /// Declared sizes are only trusted to refuse early; budgets count actual unpacked bytes. A
    /// file that unpacks past its declared size is malformed.
    fn file(&self, name: &str, document: Option<usize>) -> Result<Option<Vec<u8>>, ExtensionError> {
        let Some(&index) = self.names.get(name) else {
            return Ok(None);
        };
        let malformed = |error: &dyn std::fmt::Display| {
            ExtensionError::Malformed(format!("dotLottie: {error}"))
        };
        let total = self.unpacked.get();
        let left = MAX_LOTTIE_BYTES - total;
        let (within, too_large) = match document {
            Some(most) if (most as u64) < left => (
                most as u64,
                format!(
                    "the dotLottie package's {name} unpacks to more than the {most} bytes a \
                     provider reads"
                ),
            ),
            _ => (left, "the dotLottie package unpacks past 256 MB".to_owned()),
        };
        let too_large = || ExtensionError::Budget(too_large.clone());
        let mut archive = self.archive.borrow_mut();
        let mut file = archive.by_index(index).map_err(|error| malformed(&error))?;
        if file.size() > within {
            return Err(too_large());
        }
        let mut contents = Vec::new();
        let read = file
            .by_ref()
            .take(within + 1)
            .read_to_end(&mut contents)
            .map_err(|error| malformed(&error))? as u64;
        if read > within {
            return Err(too_large());
        }
        self.unpacked.set(total + read);
        Ok(Some(contents))
    }

    fn animation(&self, id: Option<&str>) -> Result<Value, ExtensionError> {
        match id {
            Some(id) if !self.ids.iter().any(|known| known == id) => Err(ExtensionError::Mismatch(
                format!("the dotLottie package has no animation {id}"),
            )),
            id => self.listed_animation(id.unwrap_or(&self.ids[0])),
        }
    }

    /// An animation's JSON, under `a/` (version 2) or `animations/` (version 1).
    fn listed_animation(&self, id: &str) -> Result<Value, ExtensionError> {
        let bytes = self
            .first_file(
                &[format!("a/{id}.json"), format!("animations/{id}.json")],
                Some(MAX_LOTTIE_DOCUMENT_BYTES),
            )?
            .ok_or_else(|| {
                ExtensionError::Malformed(format!("dotLottie: animation {id} has no file"))
            })?;
        parse_lottie(&bytes).ok_or_else(|| {
            ExtensionError::Malformed(format!("dotLottie: animation {id} is not Lottie"))
        })
    }

    /// Describes the package by its first animation that opens, reporting earlier ones that do
    /// not. Fails with the first error when none opens.
    fn probe(&self) -> Result<ProbeReport, ExtensionError> {
        let mut unreadable = Vec::new();
        let mut first = None;
        for id in &self.ids {
            match self
                .listed_animation(id)
                .and_then(|json| inspect(json, Format::DotLottie))
            {
                Ok((report, _, _)) => {
                    unreadable.extend(report.diagnostics);
                    return Ok(ProbeReport {
                        items: self.ids.clone(),
                        item: Some(id.clone()),
                        diagnostics: unreadable,
                        ..report
                    });
                }
                Err(error) => {
                    unreadable.push(Diagnostic::UnreadableItem {
                        item: id.clone(),
                        reason: error.to_string(),
                    });
                    first.get_or_insert(error);
                }
            }
        }
        Err(first.unwrap_or_else(|| {
            ExtensionError::Malformed("dotLottie: the manifest lists no animation".into())
        }))
    }

    /// An image by its path, or under `i/` (version 2) or `images/` (version 1).
    fn image(&self, name: &str) -> Result<Option<Vec<u8>>, ExtensionError> {
        let name = name.trim_start_matches('/');
        self.first_file(
            &[
                name.to_owned(),
                format!("i/{name}"),
                format!("images/{name}"),
            ],
            None,
        )
    }

    /// The first of `paths` the package holds, unpacked by [`Self::file`].
    fn first_file(
        &self,
        paths: &[String],
        document: Option<usize>,
    ) -> Result<Option<Vec<u8>>, ExtensionError> {
        for path in paths {
            if let Some(bytes) = self.file(path, document)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }
}

struct Held {
    /// Most offscreen layers a frame holds, each the size drawn.
    depth: u64,
    composition: usize,
    faded: normalize::LayersBySet,
}

fn inspect(json: Value, format: Format) -> Result<(ProbeReport, Held, Value), ExtensionError> {
    let root = json
        .as_object()
        .ok_or_else(|| ExtensionError::Malformed("the animation is not an object".into()))?;
    let number = |key: &str| root.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let (width, height) = (number("w"), number("h"));
    let (rate, first, last) = (number("fr"), number("ip"), number("op"));
    if !(width >= 1.0 && height >= 1.0 && rate > 0.0 && last > first)
        || last - first > MAX_LOTTIE_FRAMES
    {
        return Err(ExtensionError::Malformed(
            "the animation has no canvas, rate, or frames".into(),
        ));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (width, height, frames) = (
        width.round() as u32,
        height.round() as u32,
        (last - first).ceil() as usize,
    );
    check_canvas(width, height)?;
    let (normalized, sanitized) = normalize::normalize(json)?;
    let normalize::Normalized {
        diagnostics,
        depth,
        faded,
        held,
    } = normalized;
    check_held(depth, width, height)?;
    Ok((
        ProbeReport {
            format,
            width,
            height,
            timing: Timing::Rate {
                rate: rational_rate(rate).ok_or_else(|| {
                    ExtensionError::Malformed(format!("the frame rate {rate} is not usable"))
                })?,
                frames,
            },
            loop_count: None,
            items: Vec::new(),
            item: None,
            color: None,
            diagnostics,
        },
        Held {
            depth,
            composition: held,
            faded,
        },
        sanitized,
    ))
}

/// Refuses drawing at `width` x `height` when the offscreen layers a frame holds, each that size,
/// and the frame itself pass [`MAX_HELD_PIXELS`].
fn check_held(depth: u64, width: u32, height: u32) -> Result<(), ExtensionError> {
    #[allow(clippy::cast_precision_loss)]
    let held = (depth.saturating_add(1)) as f64 * f64::from(width) * f64::from(height);
    if held > MAX_HELD_PIXELS {
        return Err(ExtensionError::Budget(format!(
            "drawing the Lottie animation at {width}x{height} holds more than {MAX_HELD_PIXELS} \
             pixels in its {depth} nested offscreen layers"
        )));
    }
    Ok(())
}

/// A Lottie rate as a rational: NTSC and whole rates exactly, others to a thousandth.
fn rational_rate(rate: f64) -> Option<FrameRate> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (num, den) = [24_u32, 30, 48, 60, 120]
        .into_iter()
        .find(|base| (rate - f64::from(*base) * 1_000.0 / 1_001.0).abs() < 0.005)
        .map(|base| (base * 1_000, 1_001))
        .or_else(|| ((rate - rate.round()).abs() < 0.005).then(|| (rate.round() as u32, 1)))
        .unwrap_or_else(|| ((rate * 1_000.0).round() as u32, 1_000));
    FrameRate::new(num, den).ok()
}

/// What tells an asset's image apart: its data URL, or its directory and file name.
fn asset_key(asset: &ImageAsset) -> String {
    format!(
        "{}\0{}",
        asset.directory.clone().unwrap_or_default(),
        asset.file_name
    )
}

/// An image asset's bytes from a data URL, package file, or resource. A package file that fails
/// to unpack fails the package. A resource is shared with the resolver, not copied.
fn image_bytes(
    asset: &ImageAsset,
    package: Option<&Package>,
    resolver: &dyn ResourceResolver,
) -> Result<Option<Arc<[u8]>>, ExtensionError> {
    if let Some(data) = asset.file_name.strip_prefix("data:") {
        return Ok(data.split_once(";base64,").and_then(|(_, encoded)| {
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .ok()
                .map(Arc::from)
        }));
    }
    let name = format!(
        "{}{}",
        asset.directory.clone().unwrap_or_default(),
        asset.file_name
    );
    if let Some(package) = package {
        for candidate in [&name, &asset.file_name] {
            if let Some(bytes) = package.image(candidate)? {
                return Ok(Some(Arc::from(bytes)));
            }
        }
    }
    Ok(resolver.bytes(&name).ok())
}

/// A PNG image asset as a premultiplied pixmap; other formats are reported missing.
#[derive(Clone)]
enum Undrawn {
    Missing,
    Unreadable(String),
}

fn image_size(bytes: &[u8]) -> Result<(u32, u32), Undrawn> {
    let (width, height) = if let Some(size) = crate::raster::png_size(bytes) {
        size
    } else {
        let info = probe_still(bytes).map_err(|error| Undrawn::Unreadable(refusal(error)))?;
        (info.width, info.height)
    };
    check_canvas(width, height).map_err(|_| Undrawn::Missing)?;
    Ok((width, height))
}

fn decode_image(bytes: &[u8]) -> Result<Pixmap, String> {
    let (size, stored, orientation) = if crate::raster::png_size(bytes).is_some() {
        let (width, height, pixels) =
            crate::raster::decode_png(bytes).map_err(|error| error.to_string())?;
        let orientation = probe_still(bytes).map_or(Orientation::UPRIGHT, |info| info.orientation);
        ((width, height), pixels, orientation)
    } else {
        let still = decode_still(bytes).map_err(refusal)?;
        let info = still.info;
        ((info.width, info.height), still.rgba, info.orientation)
    };
    let ((width, height), mut pixels) = crate::raster::upright(size, stored, orientation);
    crate::api::premultiply(&mut pixels);
    IntSize::from_wh(width, height)
        .and_then(|size| Pixmap::from_vec(pixels, size))
        .ok_or_else(|| "it has no pixels".into())
}

fn short(name: &str) -> String {
    if name.starts_with("data:") {
        "an embedded image".into()
    } else {
        name.to_owned()
    }
}

/// An open Lottie animation; image assets are decoded once at open.
struct LottieSource {
    composition: Composition,
    composition_bytes: usize,
    fades: Vec<LayerFade>,
    /// Most offscreen layers a frame holds, each the size drawn.
    depth: u64,
    renderer: Renderer,
    /// Decoded assets by id; assets naming one file share one.
    images: HashMap<String, Arc<Pixmap>>,
    report: ProbeReport,
    last: Option<VisualFrame>,
}

impl LottieSource {
    fn frame_shape(&self, time: MediaTime, fit: (u32, u32)) -> Result<FrameShape, ExtensionError> {
        let (index, start, end) = self.report.timing.frame_at(time);
        let (width, height) = fitted(self.report.width, self.report.height, fit);
        check_held(self.depth, width, height)?;
        Ok(FrameShape {
            width,
            height,
            index,
            start,
            end,
        })
    }
}

impl VisualSource for LottieSource {
    fn report(&self) -> &ProbeReport {
        &self.report
    }

    fn render(&mut self, time: MediaTime, fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        let shape = self.frame_shape(time, fit)?;
        if let Some(last) = self.last.as_ref().filter(|last| {
            last.index == shape.index && (last.width, last.height) == (shape.width, shape.height)
        }) {
            return Ok(last.clone());
        }
        let mut pixels = vec![0; shape.byte_len()];
        self.draw(&shape, &mut pixels)?;
        let frame = shape.with_pixels(FramePixels::Rgba8(pixels.into()), Vec::new());
        self.last = Some(frame.clone());
        Ok(frame)
    }

    fn shape(
        &self,
        time: MediaTime,
        fit: (u32, u32),
    ) -> Option<Result<FrameShape, ExtensionError>> {
        Some(self.frame_shape(time, fit))
    }

    fn draw(&mut self, shape: &FrameShape, memory: &mut [u8]) -> Result<(), ExtensionError> {
        let (width, height) = (shape.width, shape.height);
        #[allow(clippy::cast_precision_loss)]
        let frame = self.composition.frames.start + shape.index as f64;
        let mut sink = SkiaSink::new(memory, width, height, &self.images, &self.fades, frame)?;
        let transform = Affine::scale_non_uniform(
            f64::from(width) / f64::from(self.report.width),
            f64::from(height) / f64::from(self.report.height),
        );
        self.renderer
            .append(&self.composition, frame, transform, 1.0, &mut sink);
        sink.finish();
        Ok(())
    }

    fn resident_bytes(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        self.images
            .values()
            .filter(|image| seen.insert(Arc::as_ptr(image)))
            .map(|image| image.data().len())
            .sum::<usize>()
            + self.composition_bytes
            + self.last.as_ref().map_or(0, |last| last.pixels.byte_len())
    }
}

/// The largest whole-pixel canvas size that fits in `fit` keeping aspect; the canvas if empty.
fn fitted(width: u32, height: u32, fit: (u32, u32)) -> (u32, u32) {
    if fit.0 == 0 || fit.1 == 0 {
        return (width, height);
    }
    let scale = (f64::from(fit.0) / f64::from(width)).min(f64::from(fit.1) / f64::from(height));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (
        (f64::from(width) * scale)
            .round()
            .clamp(1.0, f64::from(fit.0)) as u32,
        (f64::from(height) * scale)
            .round()
            .clamp(1.0, f64::from(fit.1)) as u32,
    )
}

struct LayerFade {
    set: usize,
    start: f64,
    stretch: f64,
    opacity: Option<velato::model::Value<f64>>,
}

// velato 0.12 gives a layer's name, and no other trace of the layer, to `begin_layer_group`.
fn take_fades(composition: &mut Composition, faded: normalize::LayersBySet) -> Vec<LayerFade> {
    let faded = faded.into_iter().collect::<HashMap<_, _>>();
    let mut named = Vec::new();
    let root = (None, &mut composition.layers);
    let assets = composition.assets.iter_mut();
    let sets = assets.map(|(id, layers)| (Some(id.clone()), layers));
    for (set, (id, layers)) in std::iter::once(root).chain(sets).enumerate() {
        let first = named.len();
        for layer in layers.iter_mut() {
            layer.name = named.len().to_string();
            named.push(LayerFade {
                set,
                start: layer.start_frame,
                stretch: layer.stretch,
                opacity: None,
            });
        }
        for &at in faded.get(&id).into_iter().flatten() {
            let opaque = velato::model::Value::Fixed(100.0);
            named[first + at].opacity = Some(std::mem::replace(&mut layers[at].opacity, opaque));
        }
    }
    named
}

/// Draws velato's scene with tiny-skia; layers are pixmaps composited on pop.
///
/// A layer is composited only within its clip and, for normal blending, only where it was drawn
/// on, so masks and mattes cost what they cover. An unclipped, opaque, normal layer pushed onto
/// an empty layer (velato's per-frame canvas clip) is drawn straight onto it.
struct SkiaSink<'a> {
    width: u32,
    height: u32,
    canvas: &'a mut [u8],
    canvas_dirty: Option<IntRect>,
    layers: Vec<Layer>,
    images: &'a HashMap<String, Arc<Pixmap>>,
    fades: &'a [LayerFade],
    frame: f64,
    groups: Vec<Group>,
    groups_unseen: usize,
    /// An all-255 mask for a clip covering the canvas, built once a frame.
    covering: Option<Rc<Mask>>,
    /// Cleared pixmaps of popped layers, for reuse.
    pool: Vec<Pixmap>,
    #[cfg(test)]
    whole: bool,
    #[cfg(test)]
    composited: u64,
    #[cfg(test)]
    allocated: usize,
}

struct Group {
    layer: usize,
    frame: f64,
    faded: bool,
}

struct Layer {
    /// `None` for a layer drawn straight onto the one below.
    pixmap: Option<Pixmap>,
    blend: BlendMode,
    alpha: f32,
    clip: Option<Rc<Mask>>,
    /// The canvas area the clip lets through; `None` for none.
    bounds: Option<IntRect>,
    /// The area drawn on so far; `None` while nothing has been.
    dirty: Option<IntRect>,
}

impl<'a> SkiaSink<'a> {
    fn new(
        canvas: &'a mut [u8],
        width: u32,
        height: u32,
        images: &'a HashMap<String, Arc<Pixmap>>,
        fades: &'a [LayerFade],
        frame: f64,
    ) -> Result<Self, ExtensionError> {
        if PixmapMut::from_bytes(canvas, width, height).is_none() {
            return Err(ExtensionError::Budget(format!(
                "cannot rasterize at {width}x{height}"
            )));
        }
        Ok(Self {
            width,
            height,
            canvas,
            canvas_dirty: None,
            layers: Vec::new(),
            images,
            fades,
            frame,
            groups: Vec::new(),
            groups_unseen: 0,
            covering: None,
            pool: Vec::new(),
            #[cfg(test)]
            whole: false,
            #[cfg(test)]
            composited: 0,
            #[cfg(test)]
            allocated: 0,
        })
    }

    fn finish(mut self) {
        while !self.layers.is_empty() {
            self.pop_layer();
        }
    }

    /// Composites every layer whole in tests, as the reference for bounded compositing.
    #[allow(clippy::unused_self)]
    fn whole(&self) -> bool {
        #[cfg(test)]
        return self.whole;
        #[cfg(not(test))]
        false
    }

    fn target(&mut self) -> (PixmapMut<'_>, &mut Option<IntRect>) {
        let own = self
            .layers
            .iter_mut()
            .rev()
            .find_map(|layer| Some((layer.pixmap.as_mut()?.as_mut(), &mut layer.dirty)));
        own.unwrap_or_else(|| {
            let canvas = PixmapMut::from_bytes(self.canvas, self.width, self.height);
            (
                canvas.expect("the size was checked"),
                &mut self.canvas_dirty,
            )
        })
    }

    fn draw_on(&mut self, bounds: Option<IntRect>) -> PixmapMut<'_> {
        let canvas = IntRect::from_xywh(0, 0, self.width, self.height);
        let (pixels, drawn) = self.target();
        *drawn = match (*drawn, bounds.or(canvas)) {
            (Some(dirty), Some(bounds)) => union(dirty, bounds),
            (dirty, bounds) => dirty.or(bounds),
        };
        pixels
    }

    /// Device pixels a path in `bounds` can touch through `transform`, plus a two-pixel margin
    /// for antialiasing.
    fn reach(&self, bounds: tiny_skia::Rect, transform: Transform) -> Option<IntRect> {
        let device = PathBuilder::from_rect(bounds)
            .transform(transform)?
            .bounds();
        // Sides are at most 16384: exact in f32.
        #[allow(clippy::cast_precision_loss)]
        let (width, height) = (self.width as f32, self.height as f32);
        #[allow(clippy::cast_possible_truncation)]
        IntRect::from_ltrb(
            device.left().floor().max(-2.0) as i32 - 2,
            device.top().floor().max(-2.0) as i32 - 2,
            device.right().ceil().min(width) as i32 + 2,
            device.bottom().ceil().min(height) as i32 + 2,
        )?
        .intersect(&IntRect::from_xywh(0, 0, self.width, self.height)?)
    }

    fn push(&mut self, blend: BlendMode, alpha: f32, affine: Affine, shape: &impl Shape) {
        let transform = skia_transform(affine);
        let path = path_of(shape);
        let canvas = IntRect::from_xywh(0, 0, self.width, self.height);
        // Where the clip is, as the mask rasterizes it.
        let device = path
            .clone()
            .map(|path| path.transform(transform).map(|path| path.bounds()));
        // Sides are at most 16384: exact in f32.
        #[allow(clippy::cast_precision_loss)]
        let (width, height) = (self.width as f32, self.height as f32);
        let clips_nothing = shape.as_rect().is_some()
            && transform.kx == 0.0
            && transform.ky == 0.0
            && matches!(device, Some(Some(bounds)) if bounds.left() <= 0.0
                && bounds.top() <= 0.0
                && bounds.right() >= width
                && bounds.bottom() >= height);
        #[allow(clippy::float_cmp)]
        let opaque = alpha == 1.0;
        if clips_nothing
            && blend == BlendMode::SourceOver
            && opaque
            && !self.whole()
            && self.target().1.is_none()
        {
            self.layers.push(Layer {
                pixmap: None,
                blend,
                alpha,
                clip: None,
                bounds: None,
                dirty: None,
            });
            return;
        }
        let bounds = match &path {
            // No clip: the whole layer.
            None => canvas,
            _ if self.whole() => canvas,
            // Every pixel the mask can cover.
            Some(path) => self.reach(path.bounds(), transform),
        };
        let clip = if clips_nothing && blend == BlendMode::SourceOver && !self.whole() {
            None
        } else if clips_nothing && !self.whole() {
            if self.covering.is_none() {
                self.covering = IntSize::from_wh(self.width, self.height)
                    .and_then(|size| {
                        let coverage = vec![255; size.width() as usize * size.height() as usize];
                        Mask::from_vec(coverage, size)
                    })
                    .map(Rc::new);
            }
            self.covering.clone()
        } else {
            path.and_then(|path| {
                let mut mask = Mask::new(self.width, self.height)?;
                if device::within(shape, affine, 0.0, (self.width, self.height)) {
                    mask.fill_path(&path, FillRule::Winding, true, transform);
                } else if let Some(far) =
                    device::fill_path(shape, affine, (self.width, self.height))
                {
                    mask.fill_path(&far, FillRule::Winding, true, Transform::identity());
                }
                Some(Rc::new(mask))
            })
        };
        let Some(pixmap) = self.surface() else {
            return;
        };
        self.layers.push(Layer {
            pixmap: Some(pixmap),
            blend,
            alpha,
            clip,
            bounds,
            dirty: None,
        });
    }
}

impl SkiaSink<'_> {
    fn surface(&mut self) -> Option<Pixmap> {
        let pooled = if self.whole() { None } else { self.pool.pop() };
        #[cfg(test)]
        if pooled.is_none() {
            self.allocated += 1;
        }
        pooled.or_else(|| Pixmap::new(self.width, self.height))
    }

    fn fade_and_clear(&mut self, pixmap: &mut Pixmap, layer: &Layer, bounds: IntRect) {
        #[cfg(test)]
        {
            self.composited += u64::from(bounds.width()) * u64::from(bounds.height());
        }
        let at = |value: i32| usize::try_from(value).unwrap_or(0);
        let stride = pixmap.width() as usize * 4;
        let across = at(bounds.left()) * 4..at(bounds.right()) * 4;
        let rows = pixmap.data_mut().chunks_exact_mut(stride);
        for (above, below) in rows
            .zip(
                self.draw_on(Some(bounds))
                    .data_mut()
                    .chunks_exact_mut(stride),
            )
            .skip(at(bounds.top()))
            .take(bounds.height() as usize)
        {
            let above = above[across.clone()].chunks_mut(SCANNED_BYTES);
            for (above, below) in above.zip(below[across.clone()].chunks_mut(SCANNED_BYTES)) {
                if above.iter().fold(0, |any, byte| any | byte) == 0 {
                    continue;
                }
                let pixels = above.as_chunks::<4>().0.iter();
                for (above, below) in pixels.zip(below.as_chunks_mut::<4>().0) {
                    over(*above, layer.alpha, below);
                }
                above.fill(0);
            }
        }
    }

    /// Fills a `shape` that reaches too far for tiny-skia by clipping it to the canvas first
    /// ([`device`]) and moving the shader to match.
    fn fill_far(&mut self, shape: &impl Shape, transform: Affine, mut paint: Paint<'_>) {
        let Some(path) = device::fill_path(shape, transform, (self.width, self.height)) else {
            return;
        };
        paint.shader.transform(skia_transform(transform));
        let bounds = self.reach(path.bounds(), Transform::identity());
        self.draw_on(bounds).fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    /// Composites a popped layer onto the one below within `bounds`, matching `draw_pixmap`.
    fn composite(&mut self, pixmap: &Pixmap, layer: &Layer, bounds: IntRect) {
        #[cfg(test)]
        {
            self.composited += u64::from(bounds.width()) * u64::from(bounds.height());
        }
        let paint = Paint {
            shader: tiny_skia::Pattern::new(
                pixmap.as_ref(),
                SpreadMode::Pad,
                tiny_skia::FilterQuality::Nearest,
                layer.alpha,
                Transform::identity(),
            ),
            blend_mode: layer.blend,
            anti_alias: false,
            ..Paint::default()
        };
        self.draw_on(Some(bounds)).fill_rect(
            bounds.to_rect(),
            &paint,
            Transform::identity(),
            layer.clip.as_deref(),
        );
    }
}

const SCANNED_BYTES: usize = 64;

/// Draws a premultiplied pixel faded by `alpha` over another, rounded as tiny-skia 0.12 rounds.
#[inline]
fn over(above: [u8; 4], alpha: f32, below: &mut [u8; 4]) {
    const BYTE: f32 = 1.0 / 255.0;
    const LOW_BITS_ARE_WHOLE: f32 = 8_388_608.0;
    let above = above.map(|value| f32::from(value) * BYTE * alpha);
    let through = 1.0 - above[3];
    for (below, above) in below.iter_mut().zip(above) {
        let value = (f32::from(*below) * BYTE * through + above) * 255.0;
        *below = (value + LOW_BITS_ARE_WHOLE).to_bits().to_le_bytes()[0];
    }
}

fn union(a: IntRect, b: IntRect) -> Option<IntRect> {
    IntRect::from_ltrb(
        a.left().min(b.left()),
        a.top().min(b.top()),
        a.right().max(b.right()),
        a.bottom().max(b.bottom()),
    )
}

impl RenderSink for SkiaSink<'_> {
    fn push_layer(
        &mut self,
        blend: impl Into<PenikoBlend>,
        alpha: f32,
        transform: Affine,
        shape: &impl Shape,
    ) {
        if self.groups_unseen == 0 {
            self.push(blend_mode(blend.into()), alpha, transform, shape);
        }
    }

    fn push_clip_layer(&mut self, transform: Affine, shape: &impl Shape) {
        if self.groups_unseen == 0 {
            self.push(BlendMode::SourceOver, 1.0, transform, shape);
        }
    }

    fn begin_layer_group(&mut self, name: &str, _index: usize) {
        if self.groups_unseen > 0 {
            self.groups_unseen += 1;
            return;
        }
        let layer = name.parse::<usize>().expect("a running index");
        let fades = self.fades;
        let frame = self.groups.last().map_or(self.frame, |group| {
            let around = &fades[group.layer];
            if around.set == fades[layer].set {
                // velato 0.12 draws a matte between the begin and the end of the layer it mattes.
                group.frame
            } else {
                group.frame / around.stretch + -around.start / around.stretch
            }
        });
        let opacity = fades[layer].opacity.as_ref();
        let alpha = opacity.map_or(1.0, |opacity| opacity.evaluate(frame) / 100.0);
        if alpha.is_nan() || alpha <= 0.0 {
            self.groups_unseen = 1;
            return;
        }
        let surface = if alpha < 1.0 { self.surface() } else { None };
        self.groups.push(Group {
            layer,
            frame,
            faded: surface.is_some(),
        });
        if let Some(pixmap) = surface {
            self.layers.push(Layer {
                pixmap: Some(pixmap),
                blend: BlendMode::SourceOver,
                #[allow(clippy::cast_possible_truncation)]
                alpha: alpha as f32,
                clip: None,
                bounds: IntRect::from_xywh(0, 0, self.width, self.height),
                dirty: None,
            });
        }
    }

    fn end_layer_group(&mut self) {
        if self.groups_unseen > 0 {
            self.groups_unseen -= 1;
        } else if self.groups.pop().is_some_and(|group| group.faded) {
            self.pop_layer();
        }
    }

    fn pop_layer(&mut self) {
        if self.groups_unseen > 0 {
            return;
        }
        let Some(mut layer) = self.layers.pop() else {
            return;
        };
        let Some(mut pixmap) = layer.pixmap.take() else {
            return;
        };
        // Outside the clip and (for normal blending) the drawn area, compositing changes nothing.
        let bounds = layer.bounds.and_then(|bounds| match layer.blend {
            BlendMode::SourceOver if !self.whole() => layer.dirty?.intersect(&bounds),
            _ => Some(bounds),
        });
        match bounds {
            Some(bounds)
                if layer.clip.is_none()
                    && layer.blend == BlendMode::SourceOver
                    && !self.whole() =>
            {
                self.fade_and_clear(&mut pixmap, &layer, bounds);
                layer.dirty = None;
            }
            Some(bounds) => self.composite(&pixmap, &layer, bounds),
            None => {}
        }
        // Clear only the drawn area so the pixmap can be reused.
        if let Some(dirty) = layer.dirty {
            let at = |value: i32| usize::try_from(value).unwrap_or(0);
            let stride = pixmap.width() as usize * 4;
            let (left, right) = (at(dirty.left()) * 4, at(dirty.right()) * 4);
            for row in pixmap
                .data_mut()
                .chunks_exact_mut(stride)
                .skip(at(dirty.top()))
                .take(dirty.height() as usize)
            {
                row[left..right].fill(0);
            }
        }
        self.pool.push(pixmap);
    }
    fn draw(
        &mut self,
        stroke: Option<&kurbo::Stroke>,
        transform: Affine,
        brush: &Brush,
        shape: &impl Shape,
    ) {
        if self.groups_unseen > 0 {
            return;
        }
        let Some(path) = path_of(shape) else {
            return;
        };
        let Some(shader) = shader_of(brush) else {
            return;
        };
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        let affine = transform;
        let transform = skia_transform(affine);
        match stroke {
            // tiny-skia draws a stroke of no width as a hairline; Lottie,
            // like SVG, draws nothing.
            Some(stroke) if stroke.width.is_nan() || stroke.width <= 0.0 => {}
            Some(stroke) => {
                let style = Stroke {
                    #[allow(clippy::cast_possible_truncation)]
                    width: stroke.width as f32,
                    #[allow(clippy::cast_possible_truncation)]
                    miter_limit: stroke.miter_limit as f32,
                    line_cap: match stroke.start_cap {
                        kurbo::Cap::Butt => LineCap::Butt,
                        kurbo::Cap::Round => LineCap::Round,
                        kurbo::Cap::Square => LineCap::Square,
                    },
                    line_join: match stroke.join {
                        kurbo::Join::Bevel => LineJoin::Bevel,
                        kurbo::Join::Miter => LineJoin::Miter,
                        kurbo::Join::Round => LineJoin::Round,
                    },
                    #[allow(clippy::cast_possible_truncation)]
                    dash: (!stroke.dash_pattern.is_empty())
                        .then(|| {
                            StrokeDash::new(
                                stroke
                                    .dash_pattern
                                    .iter()
                                    .map(|value| *value as f32)
                                    .collect(),
                                stroke.dash_offset as f32,
                            )
                        })
                        .flatten(),
                };
                // Half the width times the miter limit (at least sqrt(2) for square caps), plus a
                // full width for outline flattening.
                let reach = style.width / 2.0 * style.miter_limit.max(std::f32::consts::SQRT_2)
                    + style.width;
                if !device::within(shape, affine, f64::from(reach), (self.width, self.height)) {
                    // Stroke to an outline as tiny-skia would, then fill it within the canvas.
                    let scale = PathStroker::compute_resolution_scale(&transform);
                    let dashed = match &style.dash {
                        Some(dash) => path.dash(dash, scale),
                        None => Some(path),
                    };
                    if let Some(outline) = dashed.and_then(|path| path.stroke(&style, scale)) {
                        self.fill_far(&device::kurbo_path(&outline), affine, paint);
                    }
                    return;
                }
                let bounds = tiny_skia::Rect::from_ltrb(
                    path.bounds().left() - reach,
                    path.bounds().top() - reach,
                    path.bounds().right() + reach,
                    path.bounds().bottom() + reach,
                )
                .and_then(|bounds| self.reach(bounds, transform));
                self.draw_on(bounds)
                    .stroke_path(&path, &paint, &style, transform, None);
            }
            None if !device::within(shape, affine, 0.0, (self.width, self.height)) => {
                self.fill_far(shape, affine, paint);
            }
            None => {
                let bounds = self.reach(path.bounds(), transform);
                self.draw_on(bounds)
                    .fill_path(&path, &paint, FillRule::Winding, transform, None);
            }
        }
    }

    fn draw_image(&mut self, image: &ImageAsset, transform: Affine, alpha: f64) {
        if self.groups_unseen > 0 {
            return;
        }
        let Some(pixmap) = self.images.get(&image.id).map(Arc::as_ref) else {
            return;
        };
        // Fit and center the picture in the asset's authored size; velato clips to that size.
        let picture = (f64::from(pixmap.width()), f64::from(pixmap.height()));
        let transform = match image.width.zip(image.height) {
            Some((width, height)) if width > 0.0 && height > 0.0 && (width, height) != picture => {
                let scale = (width / picture.0).min(height / picture.1);
                transform
                    * Affine::translate((
                        (width - picture.0 * scale) / 2.0,
                        (height - picture.1 * scale) / 2.0,
                    ))
                    * Affine::scale(scale)
            }
            _ => transform,
        };
        let paint = PixmapPaint {
            #[allow(clippy::cast_possible_truncation)]
            opacity: alpha as f32,
            blend_mode: BlendMode::SourceOver,
            quality: tiny_skia::FilterQuality::Bilinear,
        };
        let picture = kurbo::Rect::new(0.0, 0.0, picture.0, picture.1);
        if !device::within(&picture, transform, 0.0, (self.width, self.height)) {
            // A rectangle filled with the picture, as tiny-skia draws one.
            let paint = Paint {
                shader: tiny_skia::Pattern::new(
                    pixmap.as_ref(),
                    SpreadMode::Pad,
                    paint.quality,
                    paint.opacity,
                    Transform::identity(),
                ),
                blend_mode: paint.blend_mode,
                anti_alias: false,
                ..Paint::default()
            };
            self.fill_far(&picture, transform, paint);
            return;
        }
        let transform = skia_transform(transform);
        let bounds = IntRect::from_xywh(0, 0, pixmap.width(), pixmap.height())
            .and_then(|picture| self.reach(picture.to_rect(), transform));
        self.draw_on(bounds)
            .draw_pixmap(0, 0, pixmap.as_ref(), &paint, transform, None);
    }
}

fn skia_transform(affine: Affine) -> Transform {
    #[allow(clippy::cast_possible_truncation)]
    let [sx, ky, kx, sy, tx, ty] = affine.as_coeffs().map(|value| value as f32);
    Transform::from_row(sx, ky, kx, sy, tx, ty)
}

/// A kurbo shape as a tiny-skia path, flattened to a tenth of a unit.
fn path_of(shape: &impl Shape) -> Option<tiny_skia::Path> {
    let mut builder = PathBuilder::new();
    #[allow(clippy::cast_possible_truncation)]
    let point = |p: kurbo::Point| (p.x as f32, p.y as f32);
    for element in shape.path_elements(0.1) {
        match element {
            PathEl::MoveTo(p) => {
                let (x, y) = point(p);
                builder.move_to(x, y);
            }
            PathEl::LineTo(p) => {
                let (x, y) = point(p);
                builder.line_to(x, y);
            }
            PathEl::QuadTo(p1, p2) => {
                let ((x1, y1), (x, y)) = (point(p1), point(p2));
                builder.quad_to(x1, y1, x, y);
            }
            PathEl::CurveTo(p1, p2, p3) => {
                let ((x1, y1), (x2, y2), (x, y)) = (point(p1), point(p2), point(p3));
                builder.cubic_to(x1, y1, x2, y2, x, y);
            }
            PathEl::ClosePath => builder.close(),
        }
    }
    builder.finish()
}

fn shader_of(brush: &Brush) -> Option<Shader<'static>> {
    let color = |components: [f32; 4]| {
        Color::from_rgba(
            components[0].clamp(0.0, 1.0),
            components[1].clamp(0.0, 1.0),
            components[2].clamp(0.0, 1.0),
            components[3].clamp(0.0, 1.0),
        )
    };
    match brush {
        Brush::Solid(solid) => color(solid.components).map(Shader::SolidColor),
        Brush::Gradient(gradient) => {
            let stops = gradient
                .stops
                .iter()
                .filter_map(|stop| {
                    let srgb = stop.color.to_alpha_color::<peniko::color::Srgb>();
                    color(srgb.components).map(|c| GradientStop::new(stop.offset, c))
                })
                .collect::<Vec<_>>();
            let mode = match gradient.extend {
                Extend::Pad => SpreadMode::Pad,
                Extend::Repeat => SpreadMode::Repeat,
                Extend::Reflect => SpreadMode::Reflect,
            };
            #[allow(clippy::cast_possible_truncation)]
            let point = |p: kurbo::Point| Point::from_xy(p.x as f32, p.y as f32);
            match &gradient.kind {
                GradientKind::Linear(linear) => LinearGradient::new(
                    point(linear.start),
                    point(linear.end),
                    stops,
                    mode,
                    Transform::identity(),
                ),
                GradientKind::Radial(radial) => RadialGradient::new(
                    point(radial.start_center),
                    radial.start_radius,
                    point(radial.end_center),
                    radial.end_radius,
                    stops,
                    mode,
                    Transform::identity(),
                ),
                GradientKind::Sweep(sweep) => SweepGradient::new(
                    point(sweep.center),
                    sweep.start_angle.to_degrees(),
                    sweep.end_angle.to_degrees(),
                    stops,
                    mode,
                    Transform::identity(),
                ),
            }
        }
        Brush::Image(_) => None,
    }
}

/// A peniko blend as tiny-skia draws it: a separable or non-separable mix
/// over the backdrop, otherwise the Porter-Duff composition.
fn blend_mode(blend: PenikoBlend) -> BlendMode {
    match blend.mix {
        Mix::Multiply => BlendMode::Multiply,
        Mix::Screen => BlendMode::Screen,
        Mix::Overlay => BlendMode::Overlay,
        Mix::Darken => BlendMode::Darken,
        Mix::Lighten => BlendMode::Lighten,
        Mix::ColorDodge => BlendMode::ColorDodge,
        Mix::ColorBurn => BlendMode::ColorBurn,
        Mix::HardLight => BlendMode::HardLight,
        Mix::SoftLight => BlendMode::SoftLight,
        Mix::Difference => BlendMode::Difference,
        Mix::Exclusion => BlendMode::Exclusion,
        Mix::Hue => BlendMode::Hue,
        Mix::Saturation => BlendMode::Saturation,
        Mix::Color => BlendMode::Color,
        Mix::Luminosity => BlendMode::Luminosity,
        Mix::Normal => match blend.compose {
            Compose::Clear => BlendMode::Clear,
            Compose::Copy => BlendMode::Source,
            Compose::Dest => BlendMode::Destination,
            Compose::DestOver => BlendMode::DestinationOver,
            Compose::SrcIn => BlendMode::SourceIn,
            Compose::DestIn => BlendMode::DestinationIn,
            Compose::SrcOut => BlendMode::SourceOut,
            Compose::DestOut => BlendMode::DestinationOut,
            Compose::SrcAtop => BlendMode::SourceAtop,
            Compose::DestAtop => BlendMode::DestinationAtop,
            Compose::Xor => BlendMode::Xor,
            Compose::Plus | Compose::PlusLighter => BlendMode::Plus,
            Compose::SrcOver => BlendMode::SourceOver,
        },
    }
}

#[cfg(test)]
mod tests;
