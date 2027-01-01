use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use alpha2_media::{EmojiPolicy, HostTexturePixels, TextAlign, TextTexture};

use crate::animated::{ClusterGrouping, MAX_CLUSTER_SCALE};
use crate::distance::DISTANCE_BYTES;
use crate::gradient::TextGradient;
use crate::layout::{LineBoxes, break_lines, line_size, line_width, mixed_line_limit};
use crate::runs;
use crate::shaping::Cluster;

pub(crate) const MAX_TEXT_BYTES: usize = 64 * 1024;
pub(crate) const MAX_LINE_HEIGHT: f32 = 10.0;
pub(crate) const MAX_STROKES: usize = 8;
/// Most spans one request holds.
pub const MAX_TEXT_SPANS: usize = 1_024;
/// The largest caster plane a span may name ([`TextSpan::caster`]).
pub const MAX_TEXT_CASTER: u8 = 4;
/// The widest wrapping width and the largest raster side in pixels.
pub const MAX_TEXT_BOX: u32 = 16_384;
#[allow(clippy::cast_precision_loss)]
const MAX_TEXT_BOX_PIXELS: f32 = MAX_TEXT_BOX as f32;
/// In font sizes.
pub(crate) const LETTER_SPACING_RANGE: std::ops::RangeInclusive<f32> = -0.5..=1.0;
/// Largest [`TextRasterRequest::embolden`], in font sizes.
pub const MAX_EMBOLDEN: f32 = 0.1;
/// Bytes the planes of one raster may take together.
pub(crate) const MAX_RASTER_BYTES: u64 = 1 << 30;

/// The pixel count of a `width` x `height` raster whose planes hold `bytes_per_pixel` bytes per
/// pixel together, or [`TextRasterError::TooLarge`] past the largest frame
/// ([`alpha2_media::MAX_FRAME_PIXELS`]) or [`MAX_RASTER_BYTES`]. Checked before any plane exists.
pub(crate) fn raster_pixels(
    width: u32,
    height: u32,
    bytes_per_pixel: u64,
) -> Result<usize, TextRasterError> {
    let pixels = u64::from(width) * u64::from(height);
    if width > MAX_TEXT_BOX
        || height > MAX_TEXT_BOX
        || pixels > alpha2_media::MAX_FRAME_PIXELS
        || pixels.saturating_mul(bytes_per_pixel) > MAX_RASTER_BYTES
    {
        return Err(TextRasterError::TooLarge);
    }
    usize::try_from(pixels).map_err(|_| TextRasterError::TooLarge)
}

/// Bytes per pixel of a raster's planes: coverage (1), RGBA8 result (4), split background (4),
/// caster planes (4 each), color glyph RGBA (4) with its stroke ink plane (1), and one band per
/// stroke (1 each).
pub(crate) fn raster_bytes_per_pixel(
    request: &TextRasterRequest,
    strokes: usize,
    colors: bool,
) -> u64 {
    let split = request.split_background
        && (request.background.is_some()
            || request
                .spans
                .iter()
                .any(|span| span.background_color.is_some() || span.background.is_some()));
    let strokes = strokes as u64;
    1 + 4
        + if split { 4 } else { 0 }
        + 4 * caster_planes(request) as u64
        + if colors {
            4 + u64::from(strokes > 0)
        } else {
            0
        }
        + strokes
}

pub(crate) fn banding_bytes_per_pixel(strokes: usize, colors: bool) -> u64 {
    if strokes == 0 {
        return 0;
    }
    let (coverage, color_and_ink, bands) = (1, if colors { 4 + 1 } else { 0 }, strokes as u64);
    coverage + color_and_ink + bands + DISTANCE_BYTES
}

pub(crate) fn caster_planes(request: &TextRasterRequest) -> usize {
    match request.spans.iter().map(|span| span.caster).max() {
        None | Some(0) => 0,
        Some(last) => usize::from(last) + 1,
    }
}

/// One caller-owned font registered in fallback order.
#[derive(Clone, Debug)]
pub struct TextFont {
    /// Stable family name used in cache keys and diagnostics.
    pub family: String,
    /// OpenType font bytes.
    pub bytes: Arc<[u8]>,
    /// Face index for font collections.
    pub face_index: u32,
}

/// One text layout request.
#[derive(Clone, Debug, PartialEq)]
pub struct TextRasterRequest {
    /// UTF-8 text shaped by the selected font fallback stack.
    pub text: String,
    /// Logical font size in pixels, finite and positive.
    pub font_size: f32,
    /// Maximum layout width. Non-positive values disable wrapping.
    pub max_width: f32,
    /// Baseline-to-baseline distance in font sizes. The em box (0.8 above the baseline, 0.2
    /// below) is centered in lines taller than an em.
    pub line_height: f32,
    /// Per-line horizontal alignment.
    pub align: TextAlign,
    /// Glyph paint. Color glyphs keep their own colors except for text-color parts, which use
    /// [`TextFill::foreground`], whose alpha is also their opacity.
    pub fill: TextFill,
    /// Whether color glyphs are drawn in color, and which fonts emoji take.
    pub emoji_policy: EmojiPolicy,
    /// Caller-managed version. Change it whenever content/style/font inputs change.
    pub content_version: u64,
    /// Outlines, innermost first, each drawn behind the previous. At most 8.
    pub strokes: Vec<TextStroke>,
    /// Pixels of margin kept for strokes at least, drawn or not: how far the strokes of a text
    /// whose widths change reach at their widest, so its margins are the same at every time. 0
    /// keeps what `strokes` need.
    pub stroke_reach: f32,
    /// A box behind each line, drawn behind the strokes.
    pub background: Option<TextBackground>,
    /// Draws the background into [`TextRasterResult::background`] instead of under the glyphs,
    /// so a caller can draw something (a shadow) between them.
    pub split_background: bool,
    /// Preferred family, matched against any [`crate::font_family_names`] entry after NFC and
    /// lowercasing; the fallback stack fills missing glyphs. An unknown family keeps the fallback
    /// order and is listed by [`crate::TextRasterizer::unmatched_families`].
    pub font_family: Option<String>,
    /// Space after each grapheme cluster, like CSS `letter-spacing`, in `[-0.5, 1]` font sizes.
    /// Not applied after a line's last cluster or within cursive scripts. Non-zero values disable
    /// optional ligatures.
    pub letter_spacing: f32,
    /// Weight in `[1, 1000]`, matched per CSS Fonts 4 and applied to a variable face's `wght`
    /// axis. Faces are synthetically emboldened only under [`Self::synthesize_bold`].
    pub font_weight: u16,
    /// CSS `font-synthesis-weight: auto`: at a weight of 600 or more, the outlines of a face whose
    /// weights (its `wght` axis, or its own weight) stay under 600 are emboldened by
    /// [`crate::SYNTHETIC_BOLD_OFFSET`] on each side. Advances do not change, so neither do lines
    /// nor the layout. Color and bitmap glyphs are drawn as they are.
    pub synthesize_bold: bool,
    /// How far every glyph's outline is grown on each side, in `[0, MAX_EMBOLDEN]` font sizes of
    /// the glyph, on top of a synthetic bold's offset. Advances do not change, so neither do lines
    /// nor the layout. Color and bitmap glyphs are drawn as they are.
    pub embolden: f32,
    /// Where lines are cut, as CSS `line-clamp` cuts them; `None` keeps every line.
    pub clamp: Option<TextClamp>,
    /// Byte ranges of `text` drawn with their own values, as CSS inline boxes: in order, without
    /// overlap, on character boundaries, at most [`MAX_TEXT_SPANS`]. Text outside every span
    /// takes the request's values; an empty list draws as the request alone.
    pub spans: Vec<TextSpan>,
    /// The most an animation can widen a cluster's advance
    /// ([`crate::ClusterState::advance_scale`]), in `[1, MAX_CLUSTER_SCALE]`: lines wrap at
    /// `max_width` over it and align in `max_width`, so a line pushed apart that far still fits.
    /// 1 wraps at `max_width`.
    pub advance_headroom: f32,
    /// The units whose clusters an animated raster scales and turns about one pivot.
    pub animator_grouping: ClusterGrouping,
    /// A box over the run being said, drawn with the background boxes (and into
    /// [`TextRasterResult::background`] when split).
    pub highlight: Option<TextHighlightRequest>,
    /// Where in each group's box (its clusters' advances by their em boxes) the pivot lies,
    /// fractions from its left and top in `[0, 1]`; `[0.5, 0.5]` is its centre.
    pub animator_pivot: [f32; 2],
    /// Turns the optional ligatures (`liga`, `clig`, `dlig`, `hlig`) off, so an animation counts
    /// every letter. Cursive joins and the other required forms stay.
    pub separate_characters: bool,
    /// Pixels of the picture the text is drawn on. Past 1920x1080 a text may take more work in
    /// proportion, up to four times as much from 3840x2160 on, and twice the memory for the
    /// letters of an animated one. 0 allows what 1920x1080 does.
    pub picture_pixels: u64,
}

impl TextRasterRequest {
    /// The width lines break at: `max_width` over [`Self::advance_headroom`], non-positive for
    /// none.
    #[must_use]
    pub fn wrap_width(&self) -> f32 {
        wrap_width(self.max_width, self.advance_headroom)
    }
}

/// The width lines of a text `max_width` wide (non-positive for any width) break at when
/// animation can widen its advances by `advance_headroom`
/// ([`TextRasterRequest::advance_headroom`]).
#[must_use]
pub fn wrap_width(max_width: f32, advance_headroom: f32) -> f32 {
    if max_width > 0.0 && advance_headroom > 1.0 {
        max_width / advance_headroom
    } else {
        max_width
    }
}

/// Which faces of a family a span prefers, as CSS `font-style`.
#[derive(Copy, Clone, Debug, Default, Eq, Hash, PartialEq)]
pub enum FontStyle {
    /// Upright faces, then oblique, then italic.
    #[default]
    Normal,
    /// Italic faces, then oblique, then upright ones sheared.
    Italic,
    /// Oblique faces, then italic, then upright ones sheared.
    Oblique,
}

/// A byte range of a request's text with its own face, size, spacing, paint and decorations.
///
/// A change of family, weight, style, size or letter spacing shapes the span apart, with its
/// neighbours' text as shaping context; a change of paint or decoration only does not. A
/// grapheme cluster spanning two spans takes the values of the one holding its first byte.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    /// Byte range in [`TextRasterRequest::text`], on character boundaries.
    pub bytes: Range<usize>,
    /// Preferred family, as [`TextRasterRequest::font_family`].
    pub font_family: Option<String>,
    /// Weight in `[1, 1000]`, as [`TextRasterRequest::font_weight`].
    pub font_weight: u16,
    /// As [`TextRasterRequest::synthesize_bold`].
    pub synthesize_bold: bool,
    /// Face style; a face that is neither italic nor oblique is sheared when one is asked.
    pub font_style: FontStyle,
    /// Size in pixels. Each line is as tall as the largest size on it, at least the request's.
    pub font_size: f32,
    /// Space after each cluster in pixels, in `[-0.5, 1]` of `font_size`.
    pub letter_spacing: f32,
    /// Glyph paint; gradient positions are in the whole text's layout box.
    pub fill: TextFill,
    /// Bands around the span's glyphs, as [`TextRasterRequest::strokes`].
    pub strokes: Vec<TextStroke>,
    /// Straight sRGB RGBA of a box behind the span on each line, its advances wide and its em
    /// box tall.
    pub background_color: Option<[u8; 4]>,
    /// A box behind the span on each line over its advances and its em box, padded, moved,
    /// rounded, bordered and painted as [`TextRasterRequest::background`] paints a line's box
    /// (its `extent` is not read), over the box of `background_color`. It moves nothing.
    pub background: Option<TextBackground>,
    /// The caster plane ([`TextRasterResult::casters`]) that also takes the span's glyphs,
    /// strokes and decorations, at most [`MAX_TEXT_CASTER`]. Text outside every span takes the
    /// first, 0.
    pub caster: u8,
    /// A line under the span, placed and sized by its first face.
    pub underline: bool,
    /// A line through the span, placed and sized by its first face.
    pub line_through: bool,
}

/// Most bytes in a [`TextClamp::ellipsis`].
pub const MAX_ELLIPSIS_BYTES: usize = 256;

/// Lines past [`line_limit`] are discarded, as CSS `line-clamp` discards them. A cut text's last
/// line ends with the ellipsis cluster ([`crate::ClusterInfo::ellipsis`]).
#[derive(Clone, Debug, PartialEq)]
pub struct TextClamp {
    /// Most lines, at least 1, as CSS `max-lines`; `None` sets no count.
    pub max_lines: Option<u32>,
    /// Height in pixels the kept lines' box fits in, as the automatic clamp point of CSS
    /// `max-lines: auto`; non-positive sets no height.
    pub max_height: f32,
    /// What ends a cut line, as CSS `block-ellipsis`, at most [`MAX_ELLIPSIS_BYTES`] bytes with
    /// no `\n`; `None` cuts without a mark.
    pub ellipsis: Option<String>,
}

/// The most lines a clamp keeps of text `font_size` pixels tall with lines `line_height` font
/// sizes apart: at most `max_lines`, and as many as fit in `max_height` pixels (non-positive
/// for no height), but at least one. `None` when neither limits.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
pub fn line_limit(
    font_size: f32,
    line_height: f32,
    max_lines: Option<u32>,
    max_height: f32,
) -> Option<u32> {
    let advance = font_size * line_height;
    let by_height = (max_height > 0.0).then(|| {
        // An estimate, then the exact comparison the box height makes.
        let first = advance.max(font_size);
        let estimate = ((max_height - first) / advance).floor() + 1.0;
        let mut lines = if estimate.is_finite() {
            estimate.clamp(1.0, 1.0e9) as u32
        } else {
            1
        };
        while lines > 1 && box_height(lines, advance, font_size) > max_height {
            lines -= 1;
        }
        while lines < 1_000_000_000 && box_height(lines + 1, advance, font_size) <= max_height {
            lines += 1;
        }
        lines
    });
    match (max_lines.map(|lines| lines.max(1)), by_height) {
        (Some(count), Some(height)) => Some(count.min(height)),
        (count, height) => count.or(height),
    }
}

/// What paints a text's glyphs.
#[derive(Clone, Debug, PartialEq)]
pub enum TextFill {
    /// Straight (not premultiplied) sRGB RGBA.
    Solid([u8; 4]),
    /// A gradient over the layout box.
    Gradient(TextGradient),
}

impl TextFill {
    /// Color used for a color glyph's text-color parts: the solid color or the first stop.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn foreground(&self) -> [u8; 4] {
        match self {
            Self::Solid(color) => *color,
            Self::Gradient(gradient) => gradient.stops.first().map_or([0; 4], |stop| {
                stop.color
                    .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
            }),
        }
    }

    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::Solid(_) => true,
            Self::Gradient(gradient) => gradient.is_valid(),
        }
    }
}

/// An outline band drawn behind the glyphs and earlier strokes.
///
/// Stroke `k` ends as far from the ink's edge as the widths up to `k` reach together, with round
/// corners and an antialiased edge.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TextStroke {
    /// Straight sRGB RGBA.
    pub color: [u8; 4],
    /// Positive width in pixels.
    pub width: f32,
}

/// A box behind each non-empty line: its advance by its em box, grown by `padding`, with a
/// radius and a border. Overlapping boxes show their union with one outline.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBackground {
    /// Straight sRGB RGBA.
    pub color: [u8; 4],
    /// Space between the text and the box edge in pixels, top first, clockwise, each
    /// finite and non-negative.
    pub padding: [f32; 4],
    /// Every corner's radius in pixels, capped at half the box's shorter side.
    pub radius: f32,
    /// A border inside the box's edge.
    pub border: Option<TextBoxBorder>,
    /// Which part of each line the box spans.
    pub extent: BoxExtent,
    /// Paints each box in place of `color`, its positions in that box's unit square; where boxes
    /// overlap, the one covering most of a pixel paints it.
    pub gradient: Option<TextGradient>,
    /// How far every box is moved from its text in pixels, finite; the glyphs stay.
    pub offset: [f32; 2],
    /// The smallest box in pixels, width then height, finite and non-negative, as CSS `min-width`
    /// and `min-height`: a smaller padded box grows evenly about its centre.
    pub min_size: [f32; 2],
    /// Edges that run on to the edge of the caller's frame, top first, clockwise. When any
    /// does, the boxes are left out of the raster and returned in
    /// [`TextRasterResult::bleed`] for the caller to draw; not with [`BoxExtent::Revealed`].
    pub bleed: [bool; 4],
    /// What the boxes move with in an animated raster.
    pub follow: BoxFollow,
}

/// What a text's background boxes move with in an animated raster.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum BoxFollow {
    /// The layout: the boxes stay where the clusters are laid out and pushed.
    #[default]
    Layout,
    /// The clusters: each line's box is cut where the drawn motion (map, opacity and reveal) of
    /// its clusters changes, and each piece is drawn with that motion. A cut edge has no padding,
    /// radius or border. With [`BoxExtent::Line`], or [`BoxExtent::Block`] under
    /// [`ClusterGrouping::All`] (moved as the first drawn cluster); not with a bleed.
    Units,
}

/// Which part of each line a text's background box spans.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum BoxExtent {
    /// From the line's first cluster to its last that is not a hanging space, where tracking
    /// and pushing place them.
    #[default]
    Line,
    /// From the first to the last revealed cluster that is not white space: one shown, not
    /// scaled to nothing, and not hidden by a reveal edge. A line with none has no box; a line
    /// whose clusters all show has its line box.
    Revealed,
    /// One box over the whole layout box: the wrap width by the lines' height.
    Block,
}

/// A box over the run being said that slides from run to run, drawn over the background boxes
/// and run backgrounds and under the glyphs.
#[derive(Clone, Debug, PartialEq)]
pub struct TextHighlightRequest {
    /// Its color, padding, radius and border; its extent is not read.
    pub look: TextBackground,
    /// Byte ranges of the text with their progress in `[0, 1]`, in the order their runs started,
    /// the first at 1, at most [`MAX_HIGHLIGHT_STEPS`]. The box starts as the first range's first
    /// line fragment (its clusters' advances, white space at its ends excluded, by its largest
    /// em box) and moves toward each next one's by that one's progress; the last range's other
    /// fragments are drawn whole. Without steps no box is drawn, and the margins keep room for it.
    pub steps: Vec<(Range<usize>, f32)>,
}

/// Most steps a [`TextHighlightRequest`] takes.
pub const MAX_HIGHLIGHT_STEPS: usize = 512;

/// A text box's border.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBoxBorder {
    /// Width in pixels, positive.
    pub width: f32,
    /// Straight sRGB RGBA.
    pub color: [u8; 4],
    /// Dashes along the border's centre line; `None` draws it solid.
    pub dash: Option<TextBoxDash>,
}

/// SVG `stroke-dasharray` and `stroke-dashoffset` in pixels, from the end of the top-left
/// corner clockwise.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBoxDash {
    /// Alternating dash and gap lengths, 1 to 16 non-negative entries, not all zero; an odd
    /// count repeats once more.
    pub pattern: Vec<f32>,
    /// How far into the pattern the border starts.
    pub offset: f32,
}

impl TextBackground {
    /// A box with the same padding on every side, no radius and no border.
    #[must_use]
    pub const fn padded(color: [u8; 4], padding: f32) -> Self {
        Self {
            color,
            padding: [padding; 4],
            radius: 0.0,
            border: None,
            extent: BoxExtent::Line,
            gradient: None,
            offset: [0.0; 2],
            min_size: [0.0; 2],
            bleed: [false; 4],
            follow: BoxFollow::Layout,
        }
    }

    /// Whether an edge bleeds ([`Self::bleed`]).
    #[must_use]
    pub fn bleeds(&self) -> bool {
        self.bleed.contains(&true)
    }

    pub(crate) fn is_valid(&self) -> bool {
        let length = |value: f32| value.is_finite() && value >= 0.0;
        self.padding.iter().all(|side| length(*side))
            && length(self.radius)
            && self.border.as_ref().is_none_or(|border| {
                border.width.is_finite()
                    && border.width > 0.0
                    && border.dash.as_ref().is_none_or(|dash| {
                        (1..=16).contains(&dash.pattern.len())
                            && dash.pattern.iter().all(|entry| length(*entry))
                            && dash.pattern.iter().any(|entry| *entry > 0.0)
                            && dash.offset.is_finite()
                    })
            })
            && self.gradient.as_ref().is_none_or(TextGradient::is_valid)
            && self.offset.iter().all(|axis| axis.is_finite())
            && self.min_size.iter().all(|side| length(*side))
            && !(self.bleeds() && self.extent == BoxExtent::Revealed)
            && (self.follow == BoxFollow::Layout
                || (!self.bleeds() && self.extent != BoxExtent::Revealed))
    }

    /// Whether the boxes are plain rectangles of one color.
    pub(crate) fn is_plain(&self) -> bool {
        self.radius == 0.0 && self.border.is_none() && self.gradient.is_none()
    }

    pub(crate) fn reach(&self) -> [f32; 2] {
        let [top, right, bottom, left] = self.padding;
        [
            right.max(left) + self.offset[0].abs() + self.min_size[0] * 0.5,
            top.max(bottom) + self.offset[1].abs() + self.min_size[1] * 0.5,
        ]
    }
}

/// Rasterized pixels and their text-specific layout descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct TextRasterResult {
    /// Layout facts sharing the generic compositor texture contract.
    pub descriptor: TextTexture,
    /// Tightly packed premultiplied RGBA8 pixels.
    pub pixels: HostTexturePixels,
    /// Background alone, same size as `pixels`, when
    /// [`TextRasterRequest::split_background`] is set.
    pub background: Option<Vec<u8>>,
    /// When a span names a caster past the first, one plane per caster up to the largest named,
    /// each the size of `pixels` and holding the glyph layers of its text alone (no boxes), so a
    /// caller can cast each plane's own shadows. Empty otherwise.
    pub casters: Vec<Vec<u8>>,
    /// When the background bleeds ([`TextBackground::bleed`]), its boxes in raster pixels,
    /// `[left, top, right, bottom]`, padded and moved; boxes that overlap once their bleeding
    /// edges run on are merged into the one box over both. The caller runs each bleeding edge on
    /// to its frame and draws them under the raster, which leaves them out. Empty otherwise.
    pub bleed: Vec<[f32; 4]>,
    /// Pixels between the layout box and each raster edge, `[left, top, right, bottom]`; the
    /// left and top are [`TextTexture::layout_x`] and [`TextTexture::layout_y`].
    pub margins: [u32; 4],
    pub(crate) clusters: usize,
}

/// Text geometry from [`crate::TextRasterizer::measure`]. Rectangles are
/// `[left, top, right, bottom]` in pixels from the layout box's top-left, which sits at
/// ([`TextTexture::layout_x`], [`TextTexture::layout_y`]) in the rasterized texture.
#[derive(Clone, Debug, PartialEq)]
pub struct TextMeasure {
    /// The wrap width, else the widest line, rounded up.
    pub box_width: u32,
    /// All lines' em boxes, rounded up.
    pub box_height: u32,
    /// [`TextRasterRequest::decoration_margin`], horizontally and vertically.
    pub decoration_margin: [u32; 2],
    /// Horizontal extent of the line advances by the box height, grown by the decoration
    /// margin. Unlike `ink`, it does not depend on glyph shapes.
    pub content: [f32; 4],
    /// Bounds of everything drawn (glyphs, strokes, background), at most a pixel loose (more for
    /// COLR clip boxes). `None` when nothing is drawn.
    pub ink: Option<[f32; 4]>,
    /// Number of laid-out lines.
    pub line_count: u32,
    /// First alphabetic baseline, in pixels from the layout box's top.
    pub first_baseline: f32,
    /// Last alphabetic baseline, in pixels from the layout box's top.
    pub last_baseline: f32,
    /// Whether [`TextRasterRequest::clamp`] discarded text.
    pub truncated: bool,
}

/// Text shaped once ([`crate::TextRasterizer::shape`]) to break lines at any width without
/// reshaping it again.
#[derive(Clone, Debug)]
pub struct ShapedText {
    pub(crate) paragraphs: Vec<Vec<Cluster>>,
    pub(crate) font_size: f32,
    pub(crate) line_height: f32,
}

/// Lines of a shaped text at one wrapping width ([`ShapedText::lines_at`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LineMetrics {
    /// Number of lines.
    pub line_count: u32,
    /// Widest line advance, excluding trailing spaces.
    pub widest: f32,
    /// Unrounded box height.
    pub height: f32,
    /// First alphabetic baseline, in pixels from the box's top.
    pub first_baseline: f32,
    /// Last alphabetic baseline, in pixels from the box's top.
    pub last_baseline: f32,
}

impl ShapedText {
    /// CSS min-content width: the widest unbreakable run.
    #[must_use]
    pub fn min_content_width(&self) -> f32 {
        let mut widest = 0.0_f32;
        for clusters in &self.paragraphs {
            let mut start = 0;
            for index in 1..=clusters.len() {
                if index == clusters.len() || clusters[index].break_before {
                    widest = widest.max(line_width(clusters, &(start..index)));
                    start = index;
                }
            }
        }
        widest
    }

    /// CSS max-content width: the widest unwrapped paragraph.
    #[must_use]
    pub fn max_content_width(&self) -> f32 {
        self.paragraphs
            .iter()
            .map(|clusters| advance(clusters))
            .fold(0.0, f32::max)
    }

    /// Lines at `max_width`; a non-positive width does not wrap.
    #[must_use]
    pub fn lines_at(&self, max_width: f32) -> LineMetrics {
        self.lines_within(max_width, None).lines
    }

    /// [`line_limit`] for this text's font size and line height, with its lines broken at
    /// `max_width` (non-positive does not wrap) when their sizes differ.
    #[must_use]
    pub fn line_limit(
        &self,
        max_width: f32,
        max_lines: Option<u32>,
        max_height: f32,
    ) -> Option<u32> {
        if self.is_uniform() {
            return line_limit(self.font_size, self.line_height, max_lines, max_height);
        }
        let sizes = self
            .paragraphs
            .iter()
            .flat_map(|clusters| {
                break_lines(clusters, max_width)
                    .into_iter()
                    .map(|range| line_size(&clusters[range], self.font_size))
            })
            .collect::<Vec<_>>();
        mixed_line_limit(&sizes, self.line_height, max_lines, max_height)
    }

    pub(crate) fn is_uniform(&self) -> bool {
        self.paragraphs
            .iter()
            .flatten()
            .all(|cluster| cluster.size <= self.font_size)
    }

    /// Lines at `max_width` (non-positive does not wrap), cut after `limit` lines as a
    /// [`TextClamp`] cuts them. The ellipsis takes no part in the widths.
    #[must_use]
    pub fn lines_within(&self, max_width: f32, limit: Option<u32>) -> ClampedLines {
        let limit = limit.map_or(u32::MAX, |limit| limit.max(1));
        let (mut count, mut kept, mut widest) = (0_u32, 1_u32, 0.0_f32);
        let mut sizes = Vec::new();
        let (mut truncated, mut emergency) = (false, false);
        'paragraphs: for (index, clusters) in self.paragraphs.iter().enumerate() {
            let ranges = break_lines(clusters, max_width);
            for (at, range) in ranges.iter().enumerate() {
                count = count.saturating_add(1);
                sizes.push(line_size(&clusters[range.clone()], self.font_size));
                if !range.is_empty() {
                    kept = count;
                }
                widest = widest.max(line_width(clusters, range));
                emergency |= !range.is_empty()
                    && range.end < clusters.len()
                    && !clusters[range.end].break_before;
                if count == limit {
                    truncated = ranges[at + 1..].iter().any(|range| !range.is_empty())
                        || self.paragraphs[index + 1..]
                            .iter()
                            .any(|clusters| !clusters.is_empty());
                    if truncated {
                        kept = count;
                    }
                    break 'paragraphs;
                }
            }
        }
        sizes.truncate(kept as usize);
        let boxes = LineBoxes::of(&sizes, self.font_size, self.line_height);
        let last = sizes.len().saturating_sub(1);
        ClampedLines {
            lines: LineMetrics {
                line_count: kept,
                widest,
                height: boxes.height,
                first_baseline: boxes.tops[0] + boxes.ascents[0],
                last_baseline: boxes.tops[last] + boxes.ascents[last],
            },
            truncated,
            splits_word: if truncated {
                emergency
            } else {
                max_width > 0.0 && self.min_content_width() > max_width
            },
        }
    }
}

/// The lines a clamp keeps ([`ShapedText::lines_within`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ClampedLines {
    /// The kept lines.
    pub lines: LineMetrics,
    /// Whether lines with content were cut off.
    pub truncated: bool,
    /// Whether a kept line breaks inside a word. Uncut text breaks one when its min-content
    /// width exceeds the wrapping width.
    pub splits_word: bool,
}

/// Line advance as [`break_lines`] sums it, excluding hanging clusters and the last cluster's
/// letter spacing.
pub(crate) fn advance(clusters: &[Cluster]) -> f32 {
    let Some(last) = clusters.iter().rposition(|cluster| !cluster.hangs) else {
        return 0.0;
    };
    clusters[..=last]
        .iter()
        .fold(0.0, |width, cluster| width + cluster.width)
        - clusters[last].spacing
}

/// CSS half-leading above the em box, or zero when lines are closer than an em.
#[must_use]
pub fn half_leading(font_size: f32, line_height: f32) -> f32 {
    (font_size * line_height - font_size).max(0.0) * 0.5
}

/// Box height covering every line's em box, including the last when lines overlap.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn box_height(line_count: u32, line_advance: f32, font_size: f32) -> f32 {
    line_count.saturating_sub(1) as f32 * line_advance + line_advance.max(font_size)
}

/// Typed text-host failure.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TextRasterError {
    /// No usable fonts were registered.
    NoFonts,
    /// OpenType parsing failed.
    InvalidFont(String),
    /// Request values are non-finite or outside the supported range.
    InvalidRequest,
    /// Computed dimensions cannot be represented safely.
    TooLarge,
    /// The text takes more drawing steps than a picture of its size allows
    /// ([`TextRasterRequest::picture_pixels`]).
    TooManySteps {
        /// The steps the text takes, or as many as were counted before the count ended.
        needed: u64,
        /// The most steps a text on this picture may take.
        allowed: u64,
    },
    /// The letters of an animated text take more memory than a picture of its size allows
    /// ([`TextRasterRequest::picture_pixels`]).
    LettersTooLarge {
        /// Bytes the letters take.
        needed: u64,
        /// The most bytes the letters of a text on this picture may take.
        allowed: u64,
    },
}

impl fmt::Display for TextRasterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFonts => formatter.write_str("text rasterizer requires at least one font"),
            Self::InvalidFont(error) => write!(formatter, "invalid text font: {error}"),
            Self::InvalidRequest => formatter.write_str("invalid text raster request"),
            Self::TooLarge => formatter.write_str("text raster result is too large"),
            Self::TooManySteps { needed, allowed } => write!(
                formatter,
                "the text needs at least {needed} drawing steps and a picture of this size \
                 allows {allowed}; use fewer strokes, a smaller scale or a smaller font"
            ),
            Self::LettersTooLarge { needed, allowed } => write!(
                formatter,
                "the letters of the text need {needed} bytes and a picture of this size allows \
                 {allowed}; use fewer strokes, a smaller scale or a smaller font"
            ),
        }
    }
}

impl std::error::Error for TextRasterError {}

pub(crate) fn validate_request(request: &TextRasterRequest) -> Result<(), TextRasterError> {
    if request.font_size.is_finite()
        && request.font_size > 0.0
        && request.text.len() <= MAX_TEXT_BYTES
        && request.max_width.is_finite()
        && request.max_width <= MAX_TEXT_BOX_PIXELS
        && request.line_height.is_finite()
        && request.line_height > 0.0
        && request.line_height <= MAX_LINE_HEIGHT
        && request.letter_spacing.is_finite()
        && request.letter_spacing >= LETTER_SPACING_RANGE.start() * request.font_size
        && request.letter_spacing <= LETTER_SPACING_RANGE.end() * request.font_size
        && (1..=1000).contains(&request.font_weight)
        && (0.0..=MAX_EMBOLDEN).contains(&request.embolden)
        && request.content_version > 0
        && request.fill.is_valid()
        && valid_strokes(&request.strokes)
        && request.stroke_reach.is_finite()
        && request.stroke_reach >= 0.0
        && request.background.as_ref().is_none_or(|background| {
            background.is_valid()
                && !(background.follow == BoxFollow::Units
                    && background.extent == BoxExtent::Block
                    && request.animator_grouping != ClusterGrouping::All)
        })
        && request.clamp.as_ref().is_none_or(|clamp| {
            clamp.max_lines != Some(0)
                && clamp.max_height.is_finite()
                && clamp.ellipsis.as_ref().is_none_or(|ellipsis| {
                    ellipsis.len() <= MAX_ELLIPSIS_BYTES && !ellipsis.contains('\n')
                })
        })
        && runs::valid_spans(request)
        && (1.0..=MAX_CLUSTER_SCALE).contains(&request.advance_headroom)
        && request.highlight.as_ref().is_none_or(|highlight| {
            highlight.look.is_valid()
                && !highlight.look.bleeds()
                && highlight.look.follow == BoxFollow::Layout
                && valid_highlight_steps(&highlight.steps, &request.text)
        })
        && request
            .animator_pivot
            .iter()
            .all(|fraction| (0.0..=1.0).contains(fraction))
    {
        Ok(())
    } else {
        Err(TextRasterError::InvalidRequest)
    }
}

pub(crate) fn valid_highlight_steps(steps: &[(Range<usize>, f32)], text: &str) -> bool {
    steps.len() <= MAX_HIGHLIGHT_STEPS
        && steps.iter().all(|(bytes, progress)| {
            bytes.start <= bytes.end && bytes.end <= text.len() && (0.0..=1.0).contains(progress)
        })
}

pub(crate) fn valid_strokes(strokes: &[TextStroke]) -> bool {
    strokes.len() <= MAX_STROKES
        && strokes
            .iter()
            .all(|stroke| stroke.width.is_finite() && stroke.width > 0.0)
}

pub(crate) fn checked_dimension(value: f32) -> Result<u32, TextRasterError> {
    if value.is_finite() && value > 0.0 && value.ceil() <= MAX_TEXT_BOX_PIXELS {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(value.ceil() as u32)
    } else {
        Err(TextRasterError::TooLarge)
    }
}
