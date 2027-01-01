//! Text shaping and rasterization for alpha2 hosts.
//!
//! Produces the engine's [`TextTexture`] in pure Rust from caller-supplied fonts. Paragraphs are
//! split by direction (UAX #9), script and font, shaped with rustybuzz, broken per UAX #14 and
//! rasterized by exact area coverage (color glyphs in `color`). The same request and fonts
//! give the same pixels natively and in wasm, so browser preview and native export match.

use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(test)]
use std::ops::Range;
use std::sync::Arc;

#[cfg(test)]
use alpha2_media::{EmojiPolicy, TextAlign};
use alpha2_media::{
    HostTexture, HostTexturePixels, Premultiplication, RasterColorSpace, TextTexture,
};
#[cfg(test)]
use rustybuzz::UnicodeBuffer;
#[cfg(test)]
use rustybuzz::ttf_parser::{self, OutlineBuilder};
#[cfg(test)]
use unicode_bidi::ParagraphBidiInfo;

mod animated;
mod boxes;
mod charstring;
mod color;
mod coverage;
mod distance;
mod font_check;
mod fonts;
mod gradient;
mod highlight;
mod layout;
mod outline;
mod paint;
mod raster;
mod row_spans;
mod runs;
mod shaping;
mod types;
mod unicode_tables;
mod whole_read;
mod work;

pub use animated::{
    ClusterGrouping, ClusterInfo, ClusterState, ColorMix, LineInfo, MAX_CLUSTER_SCALE,
    MAX_REVEAL_EDGES, RevealEdge, StrokeWidthMix, TextLayout,
};
pub use fonts::{
    CheckedFont, check_font, check_font_file, face_count, fold_family, font_family,
    font_family_names,
};
pub use gradient::{TextGradient, TextGradientKind, TextGradientStop, TextSpread};
pub use outline::SYNTHETIC_BOLD_OFFSET;
pub use shaping::{break_opportunities, hangs, paragraphs};
pub use types::{
    BoxExtent, BoxFollow, ClampedLines, FontStyle, LineMetrics, MAX_ELLIPSIS_BYTES, MAX_EMBOLDEN,
    MAX_HIGHLIGHT_STEPS, MAX_TEXT_BOX, MAX_TEXT_CASTER, MAX_TEXT_SPANS, ShapedText, TextBackground,
    TextBoxBorder, TextBoxDash, TextClamp, TextFill, TextFont, TextHighlightRequest, TextMeasure,
    TextRasterError, TextRasterRequest, TextRasterResult, TextSpan, TextStroke, half_leading,
    line_limit, wrap_width,
};
pub use whole_read::read_whole_font;

pub(crate) use fonts::{Faces, LoadedFont, weight_order};
pub(crate) use layout::{
    LaidLine, Layout, LineBoxes, ShapedParagraph, break_lines, grown, grown_by, include, line_size,
    mixed_line_limit,
};
pub(crate) use outline::{
    Drawing, DrawingKey, MAX_GLYPH_SEGMENTS, Outline, PixelBox, Segment, drawing_key,
};
#[cfg(test)]
pub(crate) use outline::{OUTLINES_READ, OutlineSink};
pub(crate) use raster::{
    GlyphLayer, PixelLook, RequestLook, band_radii, bleed_boxes, compose, decoration_extents,
    disc_extent, drawn_boxes, over, place_color_glyph, place_glyph, premultiplied, run_layers,
    stroke_bands, stroke_radius,
};
#[cfg(test)]
pub(crate) use shaping::{Cluster, ShapeSegment, itemize, shape_paragraph};
pub(crate) use shaping::{normalize, normalize_mapped};
#[cfg(test)]
pub(crate) use types::box_height;
pub(crate) use types::{
    LETTER_SPACING_RANGE, MAX_RASTER_BYTES, MAX_TEXT_BYTES, banding_bytes_per_pixel,
    checked_dimension, raster_bytes_per_pixel, raster_pixels, valid_strokes, validate_request,
};

use coverage::Window;
use work::{Budget, Work};

/// Default result cache budget in bytes: a few full-frame 4K titles.
pub const DEFAULT_TEXT_CACHE_BYTES: usize = 64 << 20;

/// Per-entry cost so that empty results still bound the entry count.
const CACHE_ENTRY_OVERHEAD: usize = 256;

/// Deterministic text host with version-key result caching.
///
/// Results are LRU-cached by content version within a byte budget
/// ([`DEFAULT_TEXT_CACHE_BYTES`] by default) and shared as the same [`Arc`].
#[derive(Debug)]
pub struct TextRasterizer {
    fonts: Vec<LoadedFont>,
    cache: ResultCache,
    tiles: animated::TileCache,
    unmatched: std::sync::Mutex<BTreeSet<String>>,
}

#[derive(Debug)]
struct ResultCache {
    entries: HashMap<u64, CacheEntry>,
    /// Content versions by last use, oldest first.
    by_use: BTreeMap<u64, u64>,
    next_use: u64,
    bytes: usize,
    budget: usize,
}

#[derive(Debug)]
struct CacheEntry {
    result: Arc<TextRasterResult>,
    last_use: u64,
    bytes: usize,
}

impl ResultCache {
    fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            by_use: BTreeMap::new(),
            next_use: 0,
            bytes: 0,
            budget,
        }
    }

    fn get(&mut self, version: u64) -> Option<Arc<TextRasterResult>> {
        let entry = self.entries.get_mut(&version)?;
        self.by_use.remove(&entry.last_use);
        entry.last_use = self.next_use;
        self.by_use.insert(self.next_use, version);
        self.next_use += 1;
        Some(Arc::clone(&entry.result))
    }

    fn insert(&mut self, version: u64, result: &Arc<TextRasterResult>) {
        self.remove(version);
        let bytes = result
            .pixels
            .rgba8
            .len()
            .saturating_add(CACHE_ENTRY_OVERHEAD);
        if bytes > self.budget {
            return;
        }
        self.bytes += bytes;
        self.entries.insert(
            version,
            CacheEntry {
                result: Arc::clone(result),
                last_use: self.next_use,
                bytes,
            },
        );
        self.by_use.insert(self.next_use, version);
        self.next_use += 1;
        self.evict();
    }

    fn remove(&mut self, version: u64) {
        if let Some(entry) = self.entries.remove(&version) {
            self.by_use.remove(&entry.last_use);
            self.bytes -= entry.bytes;
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.by_use.clear();
        self.bytes = 0;
    }

    fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.evict();
    }

    fn evict(&mut self) {
        while self.bytes > self.budget {
            let Some((_, version)) = self.by_use.pop_first() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&version) {
                self.bytes -= entry.bytes;
            }
        }
    }
}

fn static_highlight(
    layout: &Layout,
    shaping: &runs::Shaping,
    request: &TextRasterRequest,
) -> Vec<[f32; 4]> {
    request
        .highlight
        .as_ref()
        .map_or_else(Vec::new, |highlight| {
            let clusters = animated::text_layout(layout, shaping, request).clusters;
            highlight::boxes(
                layout,
                &clusters,
                &layout.static_extents(request.align),
                highlight,
            )
        })
}

impl TextRasterizer {
    /// A rasterizer with no fonts yet; add them with [`Self::add_font`].
    #[must_use]
    pub fn empty() -> Self {
        Self {
            fonts: Vec::new(),
            cache: ResultCache::new(DEFAULT_TEXT_CACHE_BYTES),
            tiles: animated::TileCache::default(),
            unmatched: std::sync::Mutex::default(),
        }
    }

    /// Takes a fallback-ordered OpenType stack.
    ///
    /// # Errors
    /// Returns [`TextRasterError::NoFonts`] or the first malformed font.
    pub fn new(fonts: Vec<TextFont>) -> Result<Self, TextRasterError> {
        if fonts.is_empty() {
            return Err(TextRasterError::NoFonts);
        }
        let loaded = fonts
            .into_iter()
            .map(|font| LoadedFont::parse(CheckedFont::new(font)?))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            fonts: loaded,
            cache: ResultCache::new(DEFAULT_TEXT_CACHE_BYTES),
            tiles: animated::TileCache::default(),
            unmatched: std::sync::Mutex::default(),
        })
    }

    /// Appends a font to the end of the fallback stack.
    ///
    /// Clears the result cache.
    ///
    /// # Errors
    /// Returns [`TextRasterError::InvalidFont`] for malformed font bytes.
    pub fn add_font(&mut self, source: TextFont) -> Result<(), TextRasterError> {
        self.add_checked_font(CheckedFont::new(source)?)
    }

    /// As [`Self::add_font`], for a face that has been checked.
    ///
    /// # Errors
    /// Returns [`TextRasterError::InvalidFont`] when the face cannot be opened.
    pub fn add_checked_font(&mut self, font: CheckedFont) -> Result<(), TextRasterError> {
        self.fonts.push(LoadedFont::parse(font)?);
        self.cache.clear();
        self.tiles.clear();
        Ok(())
    }

    /// Number of fonts in the fallback stack.
    #[must_use]
    pub fn font_count(&self) -> usize {
        self.fonts.len()
    }

    /// Lists `family` among [`Self::unmatched_families`] when no registered font has it; nothing
    /// without fonts. Drawing a text does not: a text taken from a cache names its families too.
    pub fn note_family(&self, family: &str) {
        if self.fonts.is_empty() {
            return;
        }
        let mut unmatched = self
            .unmatched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if unmatched.contains(family) {
            return;
        }
        let wanted = fold_family(family);
        if !self.fonts.iter().any(|font| font.aliases.contains(&wanted)) {
            unmatched.insert(family.to_owned());
        }
    }

    /// The families [`Self::note_family`] was given and no registered font had, sorted, as
    /// spelled. Adding fonts later does not clear the list.
    #[must_use]
    pub fn unmatched_families(&self) -> Vec<String> {
        self.unmatched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Whether a registered font has the family `name`, matched as a request's family is.
    #[must_use]
    pub fn has_family(&self, name: &str) -> bool {
        let wanted = fold_family(name);
        self.fonts.iter().any(|font| font.aliases.contains(&wanted))
    }

    /// Shapes, lays out and rasterizes one request, or returns the cached result for its version.
    ///
    /// # Errors
    /// Returns a typed validation, font, or size error.
    pub fn rasterize(
        &mut self,
        request: &TextRasterRequest,
    ) -> Result<Arc<TextRasterResult>, TextRasterError> {
        validate_request(request)?;
        if self.fonts.is_empty() {
            return Err(TextRasterError::NoFonts);
        }
        if let Some(cached) = self.cache.get(request.content_version) {
            return Ok(cached);
        }
        let result = if runs::paints_per_cluster(request) {
            let states = vec![ClusterState::IDENTITY; self.layout(request)?.clusters.len()];
            let mut tiles = std::mem::take(&mut self.tiles);
            let result = self.rasterize_states(request, &states, &mut tiles);
            self.tiles = tiles;
            result?
        } else {
            self.rasterize_uncached(request)?
        };
        let result = Arc::new(result);
        self.cache.insert(request.content_version, &result);
        Ok(result)
    }

    /// Drops a single host version after content or font invalidation.
    pub fn invalidate(&mut self, content_version: u64) {
        self.cache.remove(content_version);
    }

    /// Sets the result cache budget in bytes, evicting down to it. Results larger than the
    /// budget are returned but not kept.
    pub fn set_cache_budget(&mut self, bytes: usize) {
        self.cache.set_budget(bytes);
    }

    /// Bytes the cached results count against the budget.
    #[must_use]
    pub fn cache_bytes(&self) -> usize {
        self.cache.bytes
    }

    /// Drops every rasterized result while retaining parsed fonts.
    pub fn clear(&mut self) {
        self.cache.clear();
        self.tiles.clear();
    }

    /// Number of versioned raster results currently retained.
    #[must_use]
    pub fn cache_len(&self) -> usize {
        self.cache.entries.len()
    }

    /// Measures `request` as [`Self::rasterize`] would lay it out, without drawing or caching.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::rasterize`].
    #[allow(clippy::cast_precision_loss)]
    pub fn measure(&self, request: &TextRasterRequest) -> Result<TextMeasure, TextRasterError> {
        validate_request(request)?;
        if self.fonts.is_empty() {
            return Err(TextRasterError::NoFonts);
        }
        let (faces, shaping) = self.prepare(request)?;
        let layout = Self::lay_out(&faces, &shaping, request)?;
        let mut inks = vec![None; shaping.looks.len()];
        layout.each_glyph(
            &faces,
            &shaping,
            request,
            &mut HashMap::new(),
            |drawing, origin, scale, glyph| {
                if let Some([x_min, y_min, x_max, y_max]) = drawing.ink_bounds() {
                    include(
                        &mut inks[usize::from(glyph.look)],
                        [
                            origin[0] + x_min * scale,
                            origin[1] - y_max * scale,
                            origin[0] + x_max * scale,
                            origin[1] - y_min * scale,
                        ],
                    );
                }
            },
        );
        let paint = layout.paint(&faces, &shaping, request.align);
        for decoration in &paint.decorations {
            let look = layout.clusters[decoration.owner].look;
            include(&mut inks[usize::from(look)], decoration.rect);
        }
        let mut ink = None;
        for (look, bounds) in shaping.looks.iter().zip(inks) {
            // The outermost band reaches the disc radius plus one rim pixel past the ink.
            let band = stroke_radius(&look.strokes).map_or(0.0, |radius| radius + 1.0);
            if let Some(bounds) = bounds {
                include(&mut ink, grown(bounds, band));
            }
        }
        for run in &paint.boxes {
            include(&mut ink, [run.left, run.top, run.right, run.bottom]);
        }
        let line_boxes = layout.background_boxes(request.align, request.background.as_ref());
        let highlight = static_highlight(&layout, &shaping, request);
        for shape in drawn_boxes(
            request,
            &shaping.looks,
            &paint.fragments,
            &line_boxes,
            &highlight,
        ) {
            include(&mut ink, shape);
        }
        let mut content = None;
        for line in &layout.lines {
            let left = layout.line_offset(line, request.align);
            include(&mut content, [left, 0.0, left + line.width, layout.height]);
        }
        let content = content.unwrap_or([0.0, 0.0, 0.0, layout.height]);
        let last = layout.lines.len().saturating_sub(1);
        Ok(TextMeasure {
            first_baseline: layout.baseline(0),
            last_baseline: layout.baseline(last),
            box_width: layout.box_width,
            box_height: layout.box_height,
            decoration_margin: request.decoration_margin(),
            content: grown_by(content, request.decoration_margin().map(|side| side as f32)),
            ink,
            line_count: layout.line_count,
            truncated: layout.truncated,
        })
    }

    /// Shapes `request` as [`Self::rasterize`] would, so lines can be broken at any width later.
    /// `max_width`, fill, strokes, background, highlight and content version are ignored.
    ///
    /// # Errors
    /// Returns [`TextRasterError::NoFonts`] without fonts, and
    /// [`TextRasterError::InvalidRequest`] for values [`Self::rasterize`] rejects.
    pub fn shape(&self, request: &TextRasterRequest) -> Result<ShapedText, TextRasterError> {
        validate_request(&TextRasterRequest {
            text: String::new(),
            max_width: 0.0,
            content_version: 1,
            fill: TextFill::Solid([0; 4]),
            strokes: Vec::new(),
            background: None,
            spans: Vec::new(),
            highlight: request
                .highlight
                .as_ref()
                .map(|highlight| TextHighlightRequest {
                    look: highlight.look.clone(),
                    steps: Vec::new(),
                }),
            ..request.clone()
        })?;
        if request.text.len() > MAX_TEXT_BYTES
            || !runs::valid_spans(request)
            || request.highlight.as_ref().is_some_and(|highlight| {
                !types::valid_highlight_steps(&highlight.steps, &request.text)
            })
        {
            return Err(TextRasterError::InvalidRequest);
        }
        if self.fonts.is_empty() {
            return Err(TextRasterError::NoFonts);
        }
        let (faces, shaping) = self.prepare(request)?;
        let mut start = 0;
        let paragraphs = normalize(&request.text, request.emoji_policy)
            .split('\n')
            .map(|paragraph| {
                let shaped = ShapedParagraph::new(
                    &faces,
                    paragraph,
                    None,
                    &shaping,
                    Some(start),
                    request.emoji_policy,
                );
                start += paragraph.len() + 1;
                shaped.clusters
            })
            .collect();
        Ok(ShapedText {
            paragraphs,
            font_size: request.font_size,
            line_height: request.line_height,
        })
    }

    fn prepare(
        &self,
        request: &TextRasterRequest,
    ) -> Result<(Faces<'_>, runs::Shaping), TextRasterError> {
        let mut faces = Faces::new(&self.fonts, request.font_weight)?;
        let mut map = Vec::new();
        if !request.spans.is_empty() {
            normalize_mapped(&request.text, request.emoji_policy, Some(&mut map));
        }
        let (looks, at) = runs::Shaping::looks(request, &map);
        let mut orders = Vec::<Vec<usize>>::with_capacity(looks.len());
        for (index, look) in looks.iter().enumerate() {
            if let Some(same) = looks[..index].iter().position(|held| {
                held.family == look.family && held.weight == look.weight && held.style == look.style
            }) {
                orders.push(orders[same].clone());
                continue;
            }
            let fonts = self.font_order(look.family.as_deref(), look.style, look.weight);
            let italic = look.style != FontStyle::Normal;
            orders.push(
                fonts
                    .into_iter()
                    .map(|font| faces.instance(font, look.weight, italic))
                    .collect::<Result<_, _>>()?,
            );
        }
        let mut shaping = runs::Shaping::new(looks, orders, at);
        shaping.separate_characters = request.separate_characters;
        Ok((faces, shaping))
    }

    #[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
    fn lay_out(
        faces: &Faces<'_>,
        shaping: &runs::Shaping,
        request: &TextRasterRequest,
    ) -> Result<Layout, TextRasterError> {
        let strut = request.font_size;
        let clamp = request.clamp.as_ref();
        let normalized = normalize(&request.text, request.emoji_policy);
        let paragraphs = normalized.split('\n').collect::<Vec<_>>();
        let starts = paragraphs
            .iter()
            .scan(0, |start, paragraph| {
                let at = *start;
                *start += paragraph.len() + 1;
                Some(at)
            })
            .collect::<Vec<_>>();
        let shape = |index: usize| {
            ShapedParagraph::new(
                faces,
                paragraphs[index],
                None,
                shaping,
                Some(starts[index]),
                request.emoji_policy,
            )
        };
        let mut shaped_ahead = Vec::new();
        let limit = clamp.and_then(|clamp| {
            if shaping.uniform() {
                return line_limit(
                    strut,
                    request.line_height,
                    clamp.max_lines,
                    clamp.max_height,
                );
            }
            shaped_ahead = (0..paragraphs.len())
                .map(|index| Some(shape(index)))
                .collect();
            let sizes = shaped_ahead
                .iter()
                .flatten()
                .flat_map(|shaped: &ShapedParagraph<'_>| {
                    break_lines(&shaped.clusters, request.wrap_width())
                        .into_iter()
                        .map(|range| line_size(&shaped.clusters[range], strut))
                })
                .collect::<Vec<_>>();
            mixed_line_limit(
                &sizes,
                request.line_height,
                clamp.max_lines,
                clamp.max_height,
            )
        });
        let limit = limit.map_or(usize::MAX, |limit| limit as usize);
        let mut lines = Vec::new();
        // Trailing blank lines take no room.
        let mut kept = 1;
        let mut clusters = Vec::new();
        let mut truncated = false;
        for index in 0..paragraphs.len() {
            let first = clusters.len();
            let shaped = shaped_ahead
                .get_mut(index)
                .and_then(Option::take)
                .unwrap_or_else(|| shape(index));
            let ranges = break_lines(&shaped.clusters, request.wrap_width());
            let mut clamped = false;
            for (at, range) in ranges.iter().enumerate() {
                let at_line = (first, lines.len());
                clamped = lines.len() + 1 >= limit;
                let cut = clamped
                    && (ranges[at + 1..].iter().any(|range| !range.is_empty())
                        || paragraphs[index + 1..]
                            .iter()
                            .any(|paragraph| !paragraph.is_empty()));
                truncated |= cut;
                let ellipsis = clamp
                    .and_then(|clamp| clamp.ellipsis.as_deref())
                    .filter(|_| cut);
                let size = line_size(&shaped.clusters[range.clone()], strut);
                let mut line = match ellipsis {
                    Some(ellipsis) => {
                        let level = shaped.bidi.paragraph_level;
                        let mark = ShapedParagraph::new(
                            faces,
                            ellipsis,
                            Some(level),
                            shaping,
                            None,
                            request.emoji_policy,
                        );
                        shaped.place_cut(
                            range.clone(),
                            &mark,
                            request.wrap_width(),
                            at_line,
                            &mut clusters,
                        )
                    }
                    None => shaped.place(range.clone(), at_line, &mut clusters),
                };
                line.size = size;
                if line.has_glyphs || cut {
                    kept = lines.len() + 1;
                }
                lines.push(line);
                if clamped {
                    break;
                }
            }
            for span in &mut clusters[first..] {
                span.bytes = span.bytes.start + starts[index]..span.bytes.end + starts[index];
            }
            if clamped {
                break;
            }
        }
        lines.truncate(kept);
        let line_count = u32::try_from(lines.len()).map_err(|_| TextRasterError::TooLarge)?;
        let width = if request.max_width > 0.0 {
            request.max_width
        } else {
            lines.iter().map(|line| line.width).fold(0.0, f32::max)
        }
        .max(1.0);
        let sizes = lines.iter().map(|line| line.size).collect::<Vec<_>>();
        let metrics = LineBoxes::of(&sizes, strut, request.line_height);
        let height = metrics.height.max(1.0);
        Ok(Layout {
            box_width: checked_dimension(width)?,
            box_height: checked_dimension(height)?,
            lines,
            clusters,
            line_count,
            boxes: metrics,
            ascent: strut * 0.8,
            descent: strut * 0.2,
            width,
            height,
            truncated,
        })
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::too_many_lines
    )]
    fn rasterize_uncached(
        &self,
        request: &TextRasterRequest,
    ) -> Result<TextRasterResult, TextRasterError> {
        let (faces, shaping) = self.prepare(request)?;
        let layout = Self::lay_out(&faces, &shaping, request)?;
        let (box_width, box_height) = (layout.box_width, layout.box_height);
        let mut drawings = HashMap::<DrawingKey, Drawing>::new();
        let mut placed = Vec::new();
        let (mut overflow_x, mut overflow_y) = (0_i64, 0_i64);
        let (mut ink_ascent, mut ink_descent) = (layout.ascent, layout.descent);
        layout.each_glyph(
            &faces,
            &shaping,
            request,
            &mut drawings,
            |drawing, origin, scale, glyph| {
                let Some(bounds) = drawing.bounds() else {
                    return;
                };
                let pixels = PixelBox::of(bounds, origin, scale);
                overflow_x = overflow_x
                    .max(pixels.left.saturating_neg())
                    .max(pixels.right.saturating_sub(i64::from(box_width)));
                overflow_y = overflow_y
                    .max(pixels.top.saturating_neg())
                    .max(pixels.bottom.saturating_sub(i64::from(box_height)));
                ink_ascent = ink_ascent.max(bounds[3] * scale + glyph.y_offset);
                ink_descent = ink_descent.max(-(bounds[1] * scale + glyph.y_offset));
                placed.push((drawing_key(&shaping, glyph), origin, scale, pixels));
            },
        );
        // A symmetric margin keeps the box centered and leaves room for decorations and overflow.
        let (outline, padding) = decoration_extents(request);
        let margin = |overflow: i64, padding: u32| -> Result<u32, TextRasterError> {
            u32::try_from(overflow)
                .map_err(|_| TextRasterError::TooLarge)?
                .checked_add(outline)
                .map(|margin| margin.max(outline.max(padding)))
                .ok_or(TextRasterError::TooLarge)
        };
        let (margin_x, margin_y) = (
            margin(overflow_x, padding[0])?,
            margin(overflow_y, padding[1])?,
        );
        let width = margin_x
            .checked_mul(2)
            .and_then(|margins| box_width.checked_add(margins))
            .ok_or(TextRasterError::TooLarge)?;
        let height = margin_y
            .checked_mul(2)
            .and_then(|margins| box_height.checked_add(margins))
            .ok_or(TextRasterError::TooLarge)?;
        let colors = placed
            .iter()
            .any(|(key, ..)| !matches!(drawings[key], Drawing::Outline(_)));
        let strokes = request.strokes.len();
        let canvas_bytes = raster_bytes_per_pixel(request, strokes, colors)
            .max(banding_bytes_per_pixel(strokes, colors));
        let pixel_count = raster_pixels(width, height, canvas_bytes)?;
        let glyph_bytes = placed
            .iter()
            .map(|(key, _, _, pixels)| {
                pixels
                    .area()
                    .saturating_mul(drawings[key].color_bytes_per_pixel())
            })
            .max()
            .unwrap_or(0);
        if (pixel_count as u64)
            .saturating_mul(canvas_bytes)
            .saturating_add(glyph_bytes)
            > MAX_RASTER_BYTES
        {
            return Err(TextRasterError::TooLarge);
        }
        let mut work = Work::within(&Budget::of_picture(request.picture_pixels));
        work.charge_bands(pixel_count as u64, request.strokes.len())?;
        for (key, origin, scale, pixels) in &placed {
            drawings[key].charge(&mut work, *origin, *scale, *pixels)?;
        }
        work.check()?;
        let mut coverage = vec![0_u8; pixel_count];
        // Allocated only once a color glyph is placed.
        let mut colors: Option<Vec<u8>> = None;
        let line_boxes = layout.background_boxes(request.align, request.background.as_ref());
        let highlight = static_highlight(&layout, &shaping, request);
        let canvas = Window::whole(width as usize, height as usize);
        let reach = stroke_radius(&request.strokes).map_or(0, disc_extent) as usize;
        let ink = placed
            .iter()
            .map(|(.., pixels)| {
                pixels
                    .moved_onto(canvas, [margin_x, margin_y])
                    .grown(reach, canvas)
            })
            .collect();
        for (key, origin, scale, pixels) in placed {
            let (origin_x, origin_y) = (
                pixels.left + i64::from(margin_x),
                pixels.top + i64::from(margin_y),
            );
            let glyph_width = usize::try_from(pixels.right - pixels.left).unwrap_or(0);
            match &drawings[&key] {
                Drawing::Outline(outline) => place_glyph(
                    &mut coverage,
                    width,
                    height,
                    origin_x,
                    origin_y,
                    glyph_width,
                    &outline.draw(origin, scale, pixels),
                ),
                drawing => place_color_glyph(
                    colors.get_or_insert_with(|| vec![0; pixel_count * 4]),
                    width,
                    height,
                    origin_x,
                    origin_y,
                    glyph_width,
                    &drawing.draw_color(origin, scale, pixels),
                ),
            }
        }
        let bands = stroke_bands(request, &coverage, colors.as_deref(), width);
        let (rgba8, background, casters) = compose(
            request,
            &coverage,
            colors.as_deref(),
            width,
            [margin_x, margin_y],
            &line_boxes,
            (&[], &[], None),
            &highlight,
            &bands,
            ink,
            &RequestLook::of(request, [layout.width, layout.height]),
        );
        let texture = HostTexture {
            content_version: request.content_version,
            width,
            height,
            premultiplication: Premultiplication::Premultiplied,
            color_space: RasterColorSpace::Srgb,
        };
        Ok(TextRasterResult {
            descriptor: TextTexture {
                texture: texture.clone(),
                layout_x: margin_x as f32,
                layout_y: margin_y as f32,
                layout_width: layout.width,
                layout_height: layout.height,
                first_baseline: layout.baseline(0),
                ascent: ink_ascent,
                descent: ink_descent,
                line_count: layout.line_count,
            },
            pixels: HostTexturePixels { texture, rgba8 },
            background,
            casters,
            bleed: bleed_boxes(request, [margin_x, margin_y], &line_boxes),
            margins: [margin_x, margin_y, margin_x, margin_y],
            clusters: layout.clusters.len(),
        })
    }

    fn font_order(&self, family: Option<&str>, style: FontStyle, weight: u16) -> Vec<usize> {
        // A face without a family is its own group.
        let mut groups: Vec<(Option<&str>, Vec<usize>)> = Vec::new();
        for (index, font) in self.fonts.iter().enumerate() {
            let name = font.family.as_deref();
            match groups
                .iter_mut()
                .find(|(held, _)| name.is_some() && *held == name)
            {
                Some((_, faces)) => faces.push(index),
                None => groups.push((name, vec![index])),
            }
        }
        let wanted = family.map(fold_family);
        let is_named_so = |index: usize| {
            wanted
                .as_ref()
                .is_some_and(|wanted| self.fonts[index].aliases.contains(wanted))
        };
        let asked = groups
            .iter()
            .position(|(_, faces)| faces.iter().any(|&index| is_named_so(index)));
        if let Some(at) = asked {
            let preferred = groups.remove(at);
            groups.insert(0, preferred);
        }
        groups
            .into_iter()
            .enumerate()
            .flat_map(|(place, (_, faces))| {
                let width = if asked.is_some() && place == 0 {
                    rustybuzz::ttf_parser::Width::Normal.to_number()
                } else {
                    self.fonts[faces[0]].width
                };
                let weights = faces
                    .iter()
                    .map(|&index| self.fonts[index].weights())
                    .collect::<Vec<_>>();
                let mut order = weight_order(&weights, weight);
                order.sort_by_key(|&at| {
                    let font = &self.fonts[faces[at]];
                    (
                        !is_named_so(faces[at]),
                        (font.width.abs_diff(width), font.width),
                        font.style_rank(style),
                    )
                });
                order.into_iter().map(move |at| faces[at])
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "clamp_tests.rs"]
mod clamp_tests;

#[cfg(test)]
#[path = "runs_tests.rs"]
mod runs_tests;

#[cfg(test)]
#[path = "soft_hyphen_tests.rs"]
mod soft_hyphen_tests;

#[cfg(test)]
#[path = "box_tests.rs"]
mod box_tests;
