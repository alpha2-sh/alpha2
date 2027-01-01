//! Static SVG, rasterized by resvg at the size it is shown.
//!
//! Only host-registered resources are read: fonts from the resolver (never system fonts) and
//! images from `data:` URLs or registered locators. Missing fonts and images are reported.
//!
//! usvg and resvg do not bound their own work, so costs are counted first and an over-budget
//! document is refused: nesting depth ([`markup`], [`MAX_NESTING`]), conversion steps
//! ([`document`], [`MAX_READING`]), the elements, points, stops and lists held
//! ([`MAX_CONVERTED_BYTES`]), total SVG text including nested images
//! ([`MAX_SVG_DOCUMENT_BYTES`]), and drawing cost at each render size ([`render_cost`]).

mod css;
mod document;
mod markup;
mod modern;
mod names;
mod numbers;
mod path_data;
mod rasters;
mod render_cost;
mod strokes;
mod styles;
mod unread;

#[cfg(test)]
pub(crate) use document::REFERENCE_LEVELS;

use std::collections::HashMap;
use std::io::Read as _;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use alpha2_time::MediaTime;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, FontResolver, ImageHrefResolver, ImageKind, Options, Tree, roxmltree};

#[cfg(feature = "pdf")]
use alpha2_model::Rgba;
use alpha2_model::{MAX_SVG_DOCUMENT_BYTES, ProviderSource};

use crate::api::{
    Diagnostic, ExtensionError, Format, FramePixels, ProbeReport, ResourceResolver, Timing,
    VisualFrame, VisualProvider, VisualSource,
};
use crate::budget::{
    MAX_CANVAS_SIDE, MAX_IMAGE_PIXELS, MAX_SOURCE_IMAGE_BYTES, MAX_SOURCE_IMAGE_PIXELS,
    check_canvas, check_document_size, check_image_pixels,
};

#[cfg(feature = "pdf")]
pub(crate) use rasters::jpeg_size;
use rasters::{Raster, Rasters};

/// Reads static SVG documents.
pub struct SvgProvider;

impl VisualProvider for SvgProvider {
    fn name(&self) -> &'static str {
        "svg"
    }

    fn probe(&self, bytes: &[u8]) -> Option<Result<ProbeReport, ExtensionError>> {
        if !looks_like_svg(bytes) {
            return None;
        }
        Some(
            check_document_size(&ProviderSource::Svg, bytes, bytes.len() as u64)
                .and_then(|()| {
                    parse(
                        bytes,
                        &crate::api::NoResources,
                        MAX_SVG_DOCUMENT_BYTES,
                        MAX_SOURCE_IMAGE_BYTES,
                    )
                })
                .map(|(_, _, report, _)| report),
        )
    }

    fn open(
        &self,
        bytes: Arc<[u8]>,
        _source: &ProviderSource,
        resolver: &dyn ResourceResolver,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        if !looks_like_svg(&bytes) {
            return Err(ExtensionError::Mismatch("not an SVG document".into()));
        }
        check_document_size(&ProviderSource::Svg, &bytes, bytes.len() as u64)?;
        Ok(Box::new(open_document(&bytes, resolver)?))
    }
}

/// Opens SVG text another provider generated, with every SVG budget except the document size
/// check, which is the caller's.
///
/// # Errors
/// [`ExtensionError::Malformed`] or [`ExtensionError::Budget`].
pub(crate) fn open_document(
    bytes: &[u8],
    resolver: &dyn ResourceResolver,
) -> Result<SvgSource, ExtensionError> {
    open_document_within(
        bytes,
        resolver,
        MAX_SVG_DOCUMENT_BYTES,
        MAX_SOURCE_IMAGE_BYTES,
    )
}

/// [`open_document`] reading at most `text` bytes of SVG text and holding at most `images` bytes
/// of raster images, for a provider that bounds its documents' markup and embedded images itself.
///
/// # Errors
/// [`ExtensionError::Malformed`] or [`ExtensionError::Budget`].
pub(crate) fn open_document_within(
    bytes: &[u8],
    resolver: &dyn ResourceResolver,
    text: usize,
    images: u64,
) -> Result<SvgSource, ExtensionError> {
    let (tree, rasters, report, held) = parse(bytes, resolver, text, images)?;
    let size = tree.size();
    Ok(SvgSource {
        view: (0.0, 0.0, size.width(), size.height()),
        scale: 1.0,
        tree,
        report,
        background: None,
        opacity: u8::MAX,
        rasters,
        held,
        last: None,
    })
}

/// Whether the bytes are XML with an `svg` root, skipping any BOM, prolog, comments, and doctype
/// (internal subset included, as Adobe Illustrator writes).
fn looks_like_svg(bytes: &[u8]) -> bool {
    let mut rest = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    loop {
        rest = rest.trim_ascii_start();
        let skipped = if let Some(after) = rest.strip_prefix(b"<?") {
            after_closing(after, b"?>")
        } else if let Some(after) = rest.strip_prefix(b"<!--") {
            after_closing(after, b"-->")
        } else if let Some(after) = rest.strip_prefix(b"<!DOCTYPE") {
            after_doctype(after)
        } else {
            return rest.strip_prefix(b"<svg").is_some_and(|after| {
                after
                    .first()
                    .is_some_and(|next| next.is_ascii_whitespace() || matches!(next, b'>' | b'/'))
            });
        };
        let Some(after) = skipped else {
            return false;
        };
        rest = after;
    }
}

fn after_closing<'a>(bytes: &'a [u8], closing: &[u8]) -> Option<&'a [u8]> {
    let at = bytes
        .windows(closing.len())
        .position(|window| window == closing)?;
    Some(&bytes[at + closing.len()..])
}

/// What follows a doctype whose `<!DOCTYPE` precedes `bytes`. Quoted literals, comments, and the
/// internal subset may contain a `>` that does not end it.
fn after_doctype(mut bytes: &[u8]) -> Option<&[u8]> {
    let mut subset = false;
    loop {
        if let Some(after) = bytes.strip_prefix(b"<!--") {
            bytes = after_closing(after, b"-->")?;
        } else if let Some(after) = bytes.strip_prefix(b"<?") {
            bytes = after_closing(after, b"?>")?;
        } else {
            let (&first, after) = bytes.split_first()?;
            bytes = match first {
                b'"' | b'\'' => after_closing(after, &[first])?,
                b'[' if !subset => {
                    subset = true;
                    after
                }
                b']' if subset => {
                    subset = false;
                    after
                }
                b'>' if !subset => return Some(after),
                _ => after,
            };
        }
    }
}

/// Deepest element nesting, including nested SVG images and `<use>` copies. At this depth the
/// recursive parser, usvg, and resvg use well under a quarter of a 1 MiB stack; a native release
/// build overflows 1 MiB between 600 and 1,000 levels. Real documents nest a few tens deep.
pub(crate) const MAX_NESTING: usize = 256;

/// Most conversion steps for one SVG and its nested images (style matching, `<use>` checks,
/// ancestry walks at about 18 ns each). About a second natively.
pub(crate) const MAX_READING: u64 = 1 << 27;

/// Most bytes of elements, points, stops and lists usvg's trees for one SVG and its nested images
/// may hold, every copy counted.
pub(crate) const MAX_CONVERTED_BYTES: u64 = 256 << 20;

/// Most XML nodes one SVG parses to, entities expanded. Text runs, comments, and processing
/// instructions are nodes too, so this is four per element of [`document::MAX_ELEMENTS`].
#[allow(clippy::cast_possible_truncation)]
const MAX_NODES: u32 = 4 * document::MAX_ELEMENTS as u32;

/// Remaining budget for one document and its nested SVG images, shared with the image resolver.
struct Reading {
    /// Unpacked SVG text bytes allowed in all.
    limit: usize,
    /// Unpacked SVG text bytes left.
    text: AtomicUsize,
    steps: AtomicU64,
    held_bytes: AtomicU64,
    /// Levels used by the enclosing documents being converted.
    nesting: AtomicUsize,
    /// Raster image bytes allowed in all.
    image_limit: u64,
    /// Raster image bytes left.
    image_bytes: AtomicU64,
    /// Declared raster image pixels left, counted per image element.
    image_pixels: AtomicU64,
    unread: Mutex<unread::Unread>,
    /// A nested document's budget error, which refuses the outer document.
    refused: Mutex<Option<ExtensionError>>,
}

impl Reading {
    fn new(text: usize, images: u64) -> Self {
        Self {
            limit: text,
            text: AtomicUsize::new(text),
            steps: AtomicU64::new(MAX_READING),
            held_bytes: AtomicU64::new(MAX_CONVERTED_BYTES),
            nesting: AtomicUsize::new(0),
            image_limit: images,
            image_bytes: AtomicU64::new(images),
            image_pixels: AtomicU64::new(MAX_SOURCE_IMAGE_PIXELS),
            unread: Mutex::default(),
            refused: Mutex::new(None),
        }
    }

    /// Charges a raster image the tree will hold: `bytes` it adds and the pixels it declares.
    /// Past either budget the whole document is refused.
    fn take_image(&self, bytes: usize, pixels: u64) -> bool {
        let take = |left: &AtomicU64, amount: u64| {
            let now = left.load(Ordering::Relaxed);
            let after = now.checked_sub(amount);
            left.store(after.unwrap_or(0), Ordering::Relaxed);
            after.is_some()
        };
        if !take(&self.image_bytes, u64::try_from(bytes).unwrap_or(u64::MAX)) {
            self.refuse(ExtensionError::Budget(format!(
                "its raster images are more than {} bytes, each copy counted",
                self.image_limit
            )));
            return false;
        }
        if !take(&self.image_pixels, pixels) {
            self.refuse(ExtensionError::Budget(format!(
                "its images decode to more than the {MAX_SOURCE_IMAGE_PIXELS} pixels one source \
                 may, each copy counted"
            )));
            return false;
        }
        true
    }

    fn refuse(&self, error: ExtensionError) {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(error);
    }

    fn is_refused(&self) -> bool {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn refusal(&self) -> Option<ExtensionError> {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn take_text(&self, length: usize) -> Result<(), ExtensionError> {
        let left = self.text.load(Ordering::Relaxed);
        let left = left
            .checked_sub(length)
            .ok_or_else(|| too_much_text(self.limit))?;
        self.text.store(left, Ordering::Relaxed);
        Ok(())
    }

    fn take_steps(&self, steps: u64) {
        self.steps.fetch_sub(steps, Ordering::Relaxed);
    }

    fn conversion<'a>(
        &self,
        xml: &'a roxmltree::Document<'_>,
        depth: usize,
    ) -> Result<(document::Conversion, document::Styles<'a>), ExtensionError> {
        let allowance = document::Allowance {
            steps: self.steps.load(Ordering::Relaxed),
            depth,
            held_bytes: self.held_bytes.load(Ordering::Relaxed),
        };
        document::conversion(xml, allowance)
    }

    fn parsed_again<'a>(
        &self,
        xml: roxmltree::Document<'a>,
        rewritten: Option<&'a str>,
    ) -> Result<roxmltree::Document<'a>, ExtensionError> {
        let Some(rewritten) = rewritten else {
            return Ok(xml);
        };
        self.take_text(rewritten.len().saturating_sub(xml.input_text().len()))?;
        drop(xml);
        parse_xml(rewritten)
    }
}

fn malformed(error: &usvg::Error) -> ExtensionError {
    ExtensionError::Malformed(error.to_string())
}

fn parse_xml(text: &str) -> Result<roxmltree::Document<'_>, ExtensionError> {
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: MAX_NODES,
            ..roxmltree::ParsingOptions::default()
        },
    )
    .map_err(|error| match error {
        roxmltree::Error::NodesLimitReached => {
            ExtensionError::Budget(format!("the SVG parses to more than {MAX_NODES} nodes"))
        }
        error => malformed(&usvg::Error::ParsingFailed(error)),
    })
}

fn too_much_text(limit: usize) -> ExtensionError {
    ExtensionError::Budget(format!(
        "the SVG and the SVG images it draws are more than {limit} bytes of text together, \
         entities expanded"
    ))
}

/// Parses SVG `text` within the remaining `reading` budget, reserving this document's nesting
/// for the SVG images it draws.
fn read_document(
    text: &[u8],
    options: &Options,
    reading: &Reading,
) -> Result<Tree, ExtensionError> {
    reading.take_text(text.len())?;
    let text = std::str::from_utf8(text).map_err(|_| malformed(&usvg::Error::NotAnUtf8Str))?;
    let base = reading.nesting.load(Ordering::Relaxed);
    let limit = MAX_NESTING.saturating_sub(base);
    // The parser copies or reads every byte an entity reference expands to.
    reading.take_text(markup::entity_expansion(text, limit)?)?;
    let xml = parse_xml(text)?;
    let spelled_out = modern::spelled_out(&xml, reading.text.load(Ordering::Relaxed))
        .map_err(|modern::TooLong| too_much_text(reading.limit))?;
    let xml = reading.parsed_again(xml, spelled_out.as_deref())?;
    let sized = if modern::sizes_shapes(&xml) {
        let (conversion, styles) = reading.conversion(&xml, limit)?;
        reading.take_steps(conversion.steps);
        modern::sized(&xml, &styles)
    } else {
        None
    };
    let xml = reading.parsed_again(xml, sized.as_deref())?;
    let (conversion, styles) = reading.conversion(&xml, limit)?;
    numbers::check(&xml)?;
    reading
        .unread
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .scan(&xml, &styles);
    reading.take_steps(conversion.steps);
    reading
        .held_bytes
        .fetch_sub(conversion.held_bytes, Ordering::Relaxed);
    reading
        .nesting
        .store(base + conversion.depth, Ordering::Relaxed);
    let tree = Tree::from_xmltree(&xml, options);
    reading.nesting.store(base, Ordering::Relaxed);
    tree.map_err(|error| malformed(&error))
}

/// Parses a document with only `resolver`'s resources, at most `text` bytes of SVG text and
/// `images` bytes of raster images, checks its budgets at its own size, and reports what it
/// could not draw.
fn parse(
    bytes: &[u8],
    resolver: &dyn ResourceResolver,
    text: usize,
    images: u64,
) -> Result<(Tree, Rasters, ProbeReport, usize), ExtensionError> {
    let missing_fonts = Mutex::new(Vec::<String>::new());
    let image_reports = Mutex::new(Vec::<Diagnostic>::new());
    let reading = Reading::new(text, images);
    let options = Options {
        // Filled on the first font request, so documents without text load no fonts.
        fontdb: Arc::new(usvg::fontdb::Database::new()),
        font_resolver: font_resolver(resolver, &missing_fonts),
        image_href_resolver: image_resolver(resolver, &image_reports, &reading),
        ..Options::default()
    };
    let tree = read_document(bytes, &options, &reading);
    drop(options);
    if let Some(refusal) = reading.refusal() {
        return Err(refusal);
    }
    let tree = tree?;
    let size = tree.size().to_int_size();
    check_canvas(size.width(), size.height())?;
    let rasters = Rasters::of(tree.root());
    check_image_pixels(rasters.drawn_pixels(tree.root()))?;
    render_cost::check(
        &tree,
        &rasters,
        Transform::default(),
        size.width(),
        size.height(),
    )?;
    let mut diagnostics = Vec::new();
    let missing_fonts = missing_fonts
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    if !missing_fonts.is_empty() {
        diagnostics.push(Diagnostic::MissingFont {
            families: missing_fonts.join(", "),
        });
    }
    for diagnostic in image_reports
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
    {
        if !diagnostics.contains(&diagnostic) {
            diagnostics.push(diagnostic);
        }
    }
    let held = MAX_CONVERTED_BYTES - reading.held_bytes.load(Ordering::Relaxed);
    diagnostics.extend(
        reading
            .unread
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .into_diagnostics(),
    );
    let report = ProbeReport {
        format: Format::Svg,
        width: size.width(),
        height: size.height(),
        timing: Timing::Static,
        loop_count: None,
        items: Vec::new(),
        item: None,
        color: None,
        diagnostics,
    };
    Ok((
        tree,
        rasters,
        report,
        usize::try_from(held).unwrap_or(usize::MAX),
    ))
}

/// Selects fonts from `resolver`, asking it on the first request, and records unmatched
/// families in `missing`. usvg asks only for text it actually draws.
fn font_resolver<'a>(
    resolver: &'a dyn ResourceResolver,
    missing: &'a Mutex<Vec<String>>,
) -> FontResolver<'a> {
    let select_font = FontResolver::default_font_selector();
    let registered = OnceLock::new();
    FontResolver {
        select_font: Box::new(move |font, fontdb| {
            if fontdb.is_empty() {
                let fontdb = Arc::make_mut(fontdb);
                for font in registered.get_or_init(|| resolver.fonts()) {
                    // Shared, not copied; the source keeps its fonts as long as its tree.
                    fontdb
                        .load_font_source(usvg::fontdb::Source::Binary(Arc::new(Arc::clone(font))));
                }
            }
            let found = select_font(font, fontdb);
            if found.is_none() {
                let mut missing = missing.lock().unwrap_or_else(PoisonError::into_inner);
                for family in font.families() {
                    let family = match family {
                        usvg::FontFamily::Named(name) => name.clone(),
                        generic => generic.to_string(),
                    };
                    if !missing.contains(&family) {
                        missing.push(family);
                    }
                }
            }
            found
        }),
        select_fallback: FontResolver::default_fallback_selector(),
    }
}

/// Resolves `data:` images and registered hrefs, recording what is not drawn in `reports`.
/// Nested SVG images share the outer document's `reading` budget.
fn image_resolver<'a>(
    resolver: &'a dyn ResourceResolver,
    reports: &'a Mutex<Vec<Diagnostic>>,
    reading: &'a Reading,
) -> ImageHrefResolver<'a> {
    let default_data = ImageHrefResolver::default_data_resolver();
    let by_locator = Mutex::new(HashMap::<String, Option<Arc<Vec<u8>>>>::new());
    let drawn = Mutex::new(HashMap::<String, Option<(ImageKind, Raster)>>::new());
    let report = move |diagnostic| {
        reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(diagnostic);
    };
    ImageHrefResolver {
        // Nested SVG documents resolve their `data:` images through this too.
        resolve_data: Box::new(move |mime, data, options| {
            if reading.is_refused() {
                return None;
            }
            // Matches usvg's own resolver: SVG type, or plain text that is not a raster image.
            let svg = mime == "image/svg+xml"
                || (mime == "text/plain" && imagesize::image_type(&data).is_err());
            if svg {
                return nested_svg(&data, options, reading);
            }
            let kind = default_data(mime, data, options)?;
            let Some(data) = rasters::encoded(&kind) else {
                return Some(kind);
            };
            let href = || format!("data:{mime}");
            let raster = within_image(&kind, href, reports)?;
            // usvg decodes a `data:` URL again for every element that draws it, into a buffer
            // that can be up to twice its length.
            if !reading.take_image(data.capacity(), raster.pixels()) {
                return None;
            }
            as_a_still(kind, href, reports, reading)
        }),
        resolve_string: Box::new(move |href, options| {
            if reading.is_refused() {
                return None;
            }
            let unreadable = |reason: &str| {
                report(Diagnostic::UnreadableImage {
                    href: href.to_owned(),
                    reason: reason.to_owned(),
                });
                None
            };
            // Elements naming one locator share its bytes, which count once.
            let mut shared = by_locator.lock().unwrap_or_else(PoisonError::into_inner);
            let (bytes, fresh) = if let Some(known) = shared.get(href) {
                (known.clone(), false)
            } else {
                let read = resolver
                    .bytes(href)
                    .ok()
                    .map(|bytes| Arc::new(bytes.to_vec()));
                shared.insert(href.to_owned(), read.clone());
                (read, true)
            };
            drop(shared);
            let Some(bytes) = bytes else {
                report(Diagnostic::MissingImage {
                    href: href.to_owned(),
                });
                return None;
            };
            let data = || Arc::clone(&bytes);
            let raster = match registered_image(&bytes) {
                Some(Registered::Png) => ImageKind::PNG(data()),
                Some(Registered::Jpeg) => ImageKind::JPEG(data()),
                Some(Registered::Gif) => ImageKind::GIF(data()),
                Some(Registered::Webp) => ImageKind::WEBP(data()),
                // Like a `data:` SVG, its external images are not loaded (SVG-as-image rules).
                Some(Registered::Svg) => {
                    return nested_svg(&bytes, options, reading)
                        .or_else(|| unreadable("the SVG document does not parse"));
                }
                None => return unreadable("not a PNG, JPEG, GIF, WebP, or SVG image"),
            };
            let mut drawn = drawn.lock().unwrap_or_else(PoisonError::into_inner);
            if !fresh && let Some(known) = drawn.get(href) {
                let (kind, raster) = known.clone()?;
                return reading.take_image(0, raster.pixels()).then_some(kind);
            }
            let named = || href.to_owned();
            let kind = within_image(&raster, named, reports).and_then(|size| {
                if !reading.take_image(bytes.capacity(), size.pixels()) {
                    return None;
                }
                Some((as_a_still(raster, named, reports, reading)?, size))
            });
            drawn.insert(href.to_owned(), kind.clone());
            Some(kind?.0)
        }),
    }
}

/// Reads a plain or gzipped SVG image within `reading`. Over budget refuses the outer document;
/// a parse failure just leaves the image out.
fn nested_svg(data: &[u8], options: &Options, reading: &Reading) -> Option<ImageKind> {
    if reading.is_refused() {
        return None;
    }
    let unpacked;
    let text = if data.starts_with(&[0x1f, 0x8b]) {
        // Unpacked only as far as there is text left to read.
        let left = reading.text.load(Ordering::Relaxed);
        let mut text = Vec::new();
        let read = flate2::read::GzDecoder::new(data)
            .take(u64::try_from(left).unwrap_or(u64::MAX).saturating_add(1))
            .read_to_end(&mut text);
        if read.is_err() {
            return None;
        }
        if text.len() > left {
            reading.refuse(too_much_text(reading.limit));
            return None;
        }
        unpacked = text;
        &unpacked[..]
    } else {
        data
    };
    let nested = Options {
        resources_dir: None,
        dpi: options.dpi,
        font_size: options.font_size,
        languages: options.languages.clone(),
        shape_rendering: options.shape_rendering,
        text_rendering: options.text_rendering,
        image_rendering: options.image_rendering,
        default_size: options.default_size,
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(|mime, data, nested| {
                (options.image_href_resolver.resolve_data)(mime, data, nested)
            }),
            resolve_string: Box::new(|_, _| None),
        },
        fontdb: options.fontdb.clone(),
        font_resolver: FontResolver {
            select_font: Box::new(|font, fontdb| (options.font_resolver.select_font)(font, fontdb)),
            select_fallback: Box::new(|c, used, fontdb| {
                (options.font_resolver.select_fallback)(c, used, fontdb)
            }),
        },
        ..Options::default()
    };
    match read_document(text, &nested, reading) {
        Ok(tree) => Some(ImageKind::SVG(tree)),
        Err(error @ ExtensionError::Budget(_)) => {
            reading.refuse(error);
            None
        }
        Err(_) => None,
    }
}

/// resvg decodes a raster image at its own size on every render.
fn as_a_still(
    kind: ImageKind,
    href: impl FnOnce() -> String,
    reports: &Mutex<Vec<Diagnostic>>,
    reading: &Reading,
) -> Option<ImageKind> {
    let png = match rasters::redrawn(&kind) {
        None => return Some(kind),
        Some(Ok(png)) => png,
        Some(Err(reason)) => {
            reports.lock().unwrap_or_else(PoisonError::into_inner).push(
                Diagnostic::UnreadableImage {
                    href: href(),
                    reason,
                },
            );
            return None;
        }
    };
    let held = rasters::encoded(&png).map_or(0, |data| data.capacity());
    reading.take_image(held, 0).then_some(png)
}

fn within_image(
    kind: &ImageKind,
    href: impl FnOnce() -> String,
    reports: &Mutex<Vec<Diagnostic>>,
) -> Option<Raster> {
    let Some(raster) = Raster::of(kind) else {
        reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Diagnostic::UnreadableImage {
                href: href(),
                reason: "its header cannot be read".into(),
            });
        return None;
    };
    if raster.width.max(raster.height) > MAX_CANVAS_SIDE || raster.pixels() > MAX_IMAGE_PIXELS {
        reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Diagnostic::MissingImage { href: href() });
        return None;
    }
    Some(raster)
}

enum Registered {
    Png,
    Jpeg,
    Gif,
    Webp,
    /// Plain or gzipped.
    Svg,
}

fn registered_image(bytes: &[u8]) -> Option<Registered> {
    if bytes.starts_with(b"\x89PNG") {
        Some(Registered::Png)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        Some(Registered::Jpeg)
    } else if bytes.starts_with(b"GIF8") {
        Some(Registered::Gif)
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(Registered::Webp)
    } else if looks_like_svg(bytes) || bytes.starts_with(&[0x1f, 0x8b]) {
        Some(Registered::Svg)
    } else {
        None
    }
}

/// An opened SVG document.
pub(crate) struct SvgSource {
    tree: Tree,
    report: ProbeReport,
    /// The area drawn, as left, top, width, and height in the document's own pixels.
    view: (f32, f32, f32, f32),
    /// Output pixels per document pixel at the source's own size.
    scale: f32,
    /// Premultiplied RGBA8 painted under the drawing.
    background: Option<[u8; 4]>,
    /// Coverage the finished picture is scaled by, out of 255.
    opacity: u8,
    rasters: Rasters,
    held: usize,
    /// The last rasterization, reused while the size holds.
    last: Option<VisualFrame>,
}

impl SvgSource {
    /// The report, for a provider that describes generated SVG as its own format.
    #[cfg(any(feature = "latex", feature = "pdf"))]
    pub(crate) fn report_mut(&mut self) -> &mut ProbeReport {
        &mut self.report
    }

    /// Paints `color` under the drawing, as a page or paper does.
    #[cfg(feature = "pdf")]
    pub(crate) fn with_background(mut self, color: Rgba) -> Self {
        let mut pixel = [color.red, color.green, color.blue, color.alpha].map(unit_byte);
        crate::api::premultiply(&mut pixel);
        self.background = Some(pixel);
        self
    }

    /// Widens the drawn area to whole pixels around everything the document paints, including
    /// what lies outside its own size, and reports that as its size.
    ///
    /// # Errors
    /// [`ExtensionError::Budget`] when the widened canvas or its drawing is over a limit.
    #[cfg(feature = "latex")]
    pub(crate) fn including_ink(mut self) -> Result<Self, ExtensionError> {
        let size = self.tree.size();
        let (mut left, mut top, mut right, mut bottom) = (0.0, 0.0, size.width(), size.height());
        if let Some(ink) = self
            .tree
            .root()
            .abs_stroke_bounding_box()
            .to_non_zero_rect()
        {
            left = ink.left().min(left).floor();
            top = ink.top().min(top).floor();
            right = ink.right().max(right).ceil();
            bottom = ink.bottom().max(bottom).ceil();
        }
        self.view = (left, top, right - left, bottom - top);
        self.resized()
    }

    /// Reports and draws the document `scale` times its own size, such as points at 96 dpi.
    ///
    /// # Errors
    /// [`ExtensionError::Budget`] when the scaled canvas or its drawing is over a limit.
    #[cfg(feature = "pdf")]
    pub(crate) fn scaled(mut self, scale: f32) -> Result<Self, ExtensionError> {
        self.scale = scale;
        self.resized()
    }

    /// Checks and reports the own size after the view or scale changed.
    #[cfg(any(feature = "latex", feature = "pdf"))]
    fn resized(mut self) -> Result<Self, ExtensionError> {
        let (width, height) = self.own_size();
        let (width, height) = fitted(width, height, (0, 0));
        check_canvas(width, height)?;
        render_cost::check(
            &self.tree,
            &self.rasters,
            self.transform(width, height),
            width,
            height,
        )?;
        self.report.width = width;
        self.report.height = height;
        Ok(self)
    }

    fn own_size(&self) -> (f32, f32) {
        (self.view.2 * self.scale, self.view.3 * self.scale)
    }

    /// Maps the drawn area onto a `width` by `height` canvas.
    // Sizes are within MAX_CANVAS_SIDE, which f32 holds exactly.
    #[allow(clippy::cast_precision_loss)]
    fn transform(&self, width: u32, height: u32) -> Transform {
        let (left, top, view_width, view_height) = self.view;
        Transform::from_scale(width as f32 / view_width, height as f32 / view_height)
            .pre_translate(-left, -top)
    }

    /// Scales the finished picture's coverage by `alpha` in `0..=1`.
    #[cfg(feature = "latex")]
    pub(crate) fn with_opacity(mut self, alpha: f32) -> Self {
        self.opacity = unit_byte(alpha);
        self
    }
}

/// A `0..=1` component as the nearest 8-bit value.
// Clamped to 0..=255 before the cast.
#[cfg(any(feature = "latex", feature = "pdf"))]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn unit_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

impl VisualSource for SvgSource {
    fn report(&self) -> &ProbeReport {
        &self.report
    }

    fn render(&mut self, _time: MediaTime, fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        let (own_width, own_height) = self.own_size();
        let (width, height) = fitted(own_width, own_height, fit);
        if let Some(last) = self
            .last
            .as_ref()
            .filter(|last| (last.width, last.height) == (width, height))
        {
            return Ok(last.clone());
        }
        let transform = self.transform(width, height);
        render_cost::check(&self.tree, &self.rasters, transform, width, height)?;
        let mut pixmap = Pixmap::new(width, height).ok_or_else(|| {
            ExtensionError::Budget(format!("cannot rasterize at {width}x{height}"))
        })?;
        if let Some(background) = self.background {
            for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
                *pixel = background;
            }
        }
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        let mut pixels = pixmap.take();
        if self.opacity < u8::MAX {
            let opacity = u16::from(self.opacity);
            for channel in &mut pixels {
                *channel = u8::try_from((u16::from(*channel) * opacity + 127) / 255).unwrap_or(255);
            }
        }
        let frame = VisualFrame {
            width,
            height,
            pixels: FramePixels::Rgba8(pixels.into()),
            index: 0,
            start: MediaTime::from_ticks(i64::MIN),
            end: None,
            diagnostics: Vec::new(),
        };
        self.last = Some(frame.clone());
        Ok(frame)
    }

    fn resident_bytes(&self) -> usize {
        self.last
            .as_ref()
            .map_or(0, |last| last.pixels.byte_len())
            .saturating_add(self.rasters.bytes)
            .saturating_add(self.held)
    }
}

/// The largest whole-pixel size that fits in `fit` keeping aspect; the own size if `fit` is empty.
// Every size is positive and within MAX_CANVAS_SIDE, which f32 holds exactly.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn fitted(width: f32, height: f32, fit: (u32, u32)) -> (u32, u32) {
    if fit.0 == 0 || fit.1 == 0 {
        return (
            width.round().max(1.0) as u32,
            height.round().max(1.0) as u32,
        );
    }
    let scale = (fit.0 as f32 / width).min(fit.1 as f32 / height);
    (
        (width * scale).round().clamp(1.0, fit.0 as f32) as u32,
        (height * scale).round().clamp(1.0, fit.1 as f32) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_reading_parses_no_more_nested_images() {
        let image = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#;
        let reading = Reading::new(MAX_SVG_DOCUMENT_BYTES, MAX_SOURCE_IMAGE_BYTES);
        let options = Options::default();
        assert!(nested_svg(image, &options, &reading).is_some());
        reading.refuse(ExtensionError::Budget("refused".into()));
        let text = reading.text.load(Ordering::Relaxed);
        assert!(nested_svg(image, &options, &reading).is_none());
        assert_eq!(reading.text.load(Ordering::Relaxed), text);
    }
}
