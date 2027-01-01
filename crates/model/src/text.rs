//! Styled text: what caption tracks and text generators draw.

use crate::{Paint, Rgba, Styled, TextAnimator, Vec2};
use alpha2_time::MediaTime;
use serde::{Deserialize, Serialize};

/// Most bytes of text in one caption cue or text generator.
pub const MAX_TEXT_CONTENT_BYTES: usize = 4_096;

/// Most bytes in a text style's font family name.
pub const MAX_FONT_FAMILY_BYTES: usize = 256;

/// Largest font size of a text generator, as a fraction of the canvas's shorter side.
pub const MAX_TEXT_GENERATOR_FONT_SIZE: f32 = 1.0;

/// The line heights text takes, as multiples of the font size.
pub const LINE_HEIGHT_RANGE: std::ops::RangeInclusive<f32> = 0.5..=3.0;

/// The letter spacings text takes, as fractions of the font size.
pub const LETTER_SPACING_RANGE: std::ops::RangeInclusive<f32> = -0.5..=1.0;
/// The range of a text style's `embolden`.
pub const EMBOLDEN_RANGE: std::ops::RangeInclusive<f32> = 0.0..=0.1;

/// The font weights text takes, as CSS `font-weight` numbers.
pub const FONT_WEIGHT_RANGE: std::ops::RangeInclusive<u16> = 1..=1000;

/// Most strokes around one text.
pub const MAX_TEXT_STROKES: usize = 8;

/// Widest a text's strokes reach together (the sum of their widths), as a fraction of the
/// font size.
pub const MAX_TEXT_STROKE_EXTENT: f32 = 0.5;

/// Most distinct `(family, weight, style)` selections one text draws in, counted after each
/// run's style is applied.
pub const MAX_TEXT_FONT_SELECTIONS: usize = 16;

/// Most distinct run shadow lists one text casts, each with its run's `font_scale`.
pub const MAX_TEXT_RUN_SHADOW_LISTS: usize = 4;

/// The range a run's `font_scale` takes, as multiples of the text's font size.
pub const FONT_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.1..=10.0;

/// Most shadows under one text.
pub const MAX_TEXT_SHADOWS: usize = 4;

/// Farthest a text shadow lies from its text on each axis, as a fraction of the font size.
pub const MAX_TEXT_SHADOW_OFFSET: f32 = 1.0;

/// Widest text shadow blur, as a fraction of the font size.
pub const MAX_TEXT_SHADOW_BLUR: f32 = 1.0;

/// Largest text background padding and radius, as a fraction of the font size.
pub const MAX_TEXT_PADDING: f32 = 2.0;

/// Farthest a text box is moved from its text on each axis, as a fraction of the font size.
pub const MAX_TEXT_BOX_OFFSET: f32 = 2.0;

/// Largest smallest size of a text box on each axis, as a fraction of the font size.
pub const MAX_TEXT_BOX_MIN_SIZE: f32 = 32.0;

/// Widest text box border, as a fraction of the font size.
pub const MAX_TEXT_BORDER_WIDTH: f32 = 0.5;

/// Largest dash or gap of a text box border, as a fraction of the font size.
pub const MAX_TEXT_DASH_ENTRY: f32 = 4.0;

/// Largest magnitude of a text box border's dash offset, as a fraction of the font size.
pub const MAX_TEXT_DASH_OFFSET: f32 = 16.0;
/// Largest magnitude of a text's `position` or `anchor` coordinate, in canvas or text extents.
pub const MAX_TEXT_POSITION: f32 = 1_024.0;

/// Most bytes in a [`BlockEllipsis::String`].
pub const MAX_BLOCK_ELLIPSIS_BYTES: usize = 64;

/// Steps per unit of font size (a fraction of the shorter side) that a fitted font size takes
/// between its bounds. Steps of `1 / 8192` are exact in `f32` and under a pixel at 8K.
pub const FONT_SIZE_FIT_STEPS: f32 = 8_192.0;

/// How text looks and where it lies, for caption cues or a text [`crate::Generator`].
///
/// The font size is a fraction of the canvas's shorter side, the wrapping width a fraction
/// of the canvas width, and strokes, shadows and padding fractions of the font size. The
/// engine draws with its host's registered fonts, `font_family` first, then the rest in
/// fallback order.
///
/// Painting is bottom to top as in CSS: background boxes, shadows (last listed lowest),
/// strokes (outermost lowest), fill, then color glyphs.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextStyle {
    /// The family, as the font's name table gives it (typographic family, else family), matched
    /// ASCII case-insensitively. Among the faces of the family, those that carry this name
    /// themselves come first (`Foo Condensed` in the family `Foo`), then those nearest to the
    /// normal width, then the style and the weight decide. Missing glyphs and unknown families fall
    /// back to the other fonts in order; `None` uses the fallback order alone. Non-empty, at most
    /// [`MAX_FONT_FAMILY_BYTES`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Font size as a fraction of the canvas's shorter side: positive, at most
    /// [`crate::MAX_CAPTION_FONT_SIZE`] on a caption track and [`MAX_TEXT_GENERATOR_FONT_SIZE`]
    /// in a text generator.
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    /// What paints the glyphs; a color reads as a solid paint. Gradient positions are in the
    /// text's layout box, `(0, 0)` top-left to `(1, 1)` bottom-right, and a radial radius is a
    /// fraction of the box's shorter side. Default solid white. Keyframes interpolate as an
    /// animated paint does.
    #[serde(default = "white_fill")]
    pub fill: Styled<Paint>,
    /// Baseline-to-baseline distance in font sizes, in `[0.5, 3]`. Each line's em box (0.8 font
    /// sizes above the baseline, 0.2 below) is centered in a taller line.
    #[serde(default = "default_line_height")]
    pub line_height: f32,
    /// Space after each character, as a fraction of the font size, in `[-0.5, 1]`, added as CSS
    /// `letter-spacing` does: none after a line's last character or within cursive scripts such
    /// as Arabic. A non-zero value turns optional ligatures off.
    #[serde(default)]
    pub letter_spacing: f32,
    /// The weight in `[1, 1000]` used to match a family's faces, as CSS Fonts 4 matches
    /// `font-weight`. Variable faces draw at it, clamped to their `wght` axis; a face is
    /// synthetically emboldened only under `font_synthesis_weight`.
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    /// Whether a bold the faces lack is drawn, as CSS `font-synthesis-weight`. Default `none`
    /// (CSS defaults to `auto`).
    #[serde(default, skip_serializing_if = "FontSynthesis::is_none")]
    pub font_synthesis_weight: FontSynthesis,
    /// How far each glyph's outline is grown on every side, as a fraction of its font size, in
    /// `[0, 0.1]`, on top of a synthesized bold. Advances and line breaks do not change; color
    /// and bitmap glyphs are drawn as they are. Not animated. Default 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub embolden: f32,
    /// The face style matched before weight, as CSS Fonts 4 matches `font-style`. A face that is
    /// neither italic nor oblique is sheared by 14 degrees when one is asked; bitmap glyphs stay
    /// upright. Default `normal`.
    #[serde(default, skip_serializing_if = "FontStyle::is_normal")]
    pub font_style: FontStyle,
    /// A line under the glyphs, as CSS `text-decoration-line: underline`, placed by the font.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    /// A line through the glyphs, as CSS `text-decoration-line: line-through`, placed by the
    /// font.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub line_through: bool,
    /// How lines align within the text.
    #[serde(default)]
    pub align: TextAlign,
    /// Width text wraps at, as a fraction of the canvas width, in `(0, 1]`.
    #[serde(default = "default_max_width")]
    pub max_width: f32,
    /// Height the lines' box fits in, as a fraction of the canvas height, in `(0, 1]`, for
    /// `font_size_fit` and `line_clamp`. Text taller than it still draws past it, as CSS
    /// `max-height` lets a box with visible overflow. `None` sets no height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<f32>,
    /// The range the font size is fitted in so the text fits its box. `None` draws at the
    /// font size as set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size_fit: Option<FontSizeFit>,
    /// Where lines are cut and what ends a cut line, as CSS `line-clamp`. `None` cuts nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_clamp: Option<LineClamp>,
    /// Where on the canvas the text's anchor lies, `(0, 0)` top-left to `(1, 1)` bottom-right;
    /// each coordinate within [`MAX_TEXT_POSITION`].
    #[serde(default = "default_position")]
    pub position: Vec2,
    /// The point of the text placed at `position`, with its background, its highlight box and its
    /// strokes at their widest, whether they are drawn at the time or not; `(0.5, 1)` is its
    /// bottom center. Each coordinate within [`MAX_TEXT_POSITION`].
    #[serde(default = "default_anchor")]
    pub anchor: Vec2,
    /// Bands around the glyphs, innermost first, each outside the one before. At most
    /// [`MAX_TEXT_STROKES`], widths summing to at most [`MAX_TEXT_STROKE_EXTENT`]. A band takes 5
    /// steps per pixel of the text's raster (of each character's, in an animated text), whatever
    /// its width; a frame with a text of more than 2^29 steps, those of its letters included,
    /// fails. Past 1920x1080 the limit grows with the picture, up to 2^31 from 3840x2160 on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_TEXT_STROKES }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_TEXT_STROKES)))]
    pub strokes: Vec<TextStroke>,
    /// Shadows of the glyphs and strokes, the first on top, as CSS `text-shadow` lists them. At
    /// most [`MAX_TEXT_SHADOWS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_TEXT_SHADOWS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_TEXT_SHADOWS)))]
    pub shadows: Vec<TextShadow>,
    /// A box behind each line.
    #[serde(default)]
    pub background: Option<TextBackground>,
    /// A box over the timed run being said. Needs timed runs; without them it draws nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<TextHighlight>,
    /// Per-character motion and color, applied in order, at most [`crate::MAX_TEXT_ANIMATORS`].
    /// Keyframes are in the holder's time (since a caption cue's start, or a text generator's
    /// picture time). They never re-break lines while they play; an animator whose advance
    /// follows its scale makes the text wrap with room for its largest scale.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_TEXT_ANIMATORS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_TEXT_ANIMATORS)))]
    pub animators: Vec<TextAnimator>,
    /// The units whose characters the animators scale and turn about one pivot.
    #[serde(default, skip_serializing_if = "is_default")]
    pub animator_grouping: crate::AnimatorGrouping,
    /// Where in each group's box (the union of its characters' advances by their em boxes) the
    /// pivot lies, fractions from its left and top in `[0, 1]`, as CSS `transform-origin`
    /// percentages: `(0.5, 0.5)`, the default, is its center, `(0.5, 0.8)` its baseline's center
    /// on one line. Not animated.
    #[serde(
        default = "default_animator_pivot",
        skip_serializing_if = "is_default_animator_pivot"
    )]
    pub animator_pivot: Vec2,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The center of a group's box.
pub(crate) const fn default_animator_pivot() -> Vec2 {
    Vec2::new(0.5, 0.5)
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference; the lint fires only where a pointer is as wide as a Vec2"
)]
pub(crate) fn is_default_animator_pivot(pivot: &Vec2) -> bool {
    *pivot == default_animator_pivot()
}

/// Whether `pivot` lies in a group's box.
pub(crate) fn valid_animator_pivot(pivot: Vec2) -> bool {
    (0.0..=1.0).contains(&pivot.x) && (0.0..=1.0).contains(&pivot.y)
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font_family: None,
            font_size: default_font_size(),
            fill: white_fill(),
            line_height: default_line_height(),
            letter_spacing: 0.0,
            font_weight: default_font_weight(),
            font_synthesis_weight: FontSynthesis::None,
            embolden: 0.0,
            font_style: FontStyle::Normal,
            underline: false,
            line_through: false,
            align: TextAlign::default(),
            max_width: default_max_width(),
            max_height: None,
            font_size_fit: None,
            line_clamp: None,
            position: default_position(),
            anchor: default_anchor(),
            strokes: Vec::new(),
            shadows: Vec::new(),
            background: None,
            highlight: None,
            animators: Vec::new(),
            animator_grouping: crate::AnimatorGrouping::Character,
            animator_pivot: default_animator_pivot(),
        }
    }
}

const fn default_font_size() -> f32 {
    0.05
}

const fn white_fill() -> Styled<Paint> {
    Styled::new(Paint::Solid {
        color: Rgba::new(1.0, 1.0, 1.0, 1.0),
    })
}

const fn default_line_height() -> f32 {
    1.2
}

const fn default_font_weight() -> u16 {
    400
}

const fn default_max_width() -> f32 {
    0.9
}

const fn default_position() -> Vec2 {
    Vec2::new(0.5, 0.92)
}

const fn default_anchor() -> Vec2 {
    Vec2::new(0.5, 1.0)
}

/// The font sizes a text is fitted between, as fractions of the canvas's shorter side.
///
/// The text draws at the largest size in `[min, max]` at which no line breaks inside a word,
/// the lines fit the box's height, and there are no more lines than `line_clamp.max_lines`.
/// When no size fits, it draws at `min`. A `min` above `max` wins, as CSS `min-width` does.
/// Sizes are tried by bisection over `max`, `min` and the multiples of `1 / 8192` between.
#[derive(Copy, Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FontSizeFit {
    /// Smallest font size, positive. At most the holder's largest font size.
    pub min: f32,
    /// Largest font size, at least `min` and at most the holder's largest font size. `None`
    /// is `font_size`, so the text only shrinks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
}

impl FontSizeFit {
    /// Whether both bounds are positive, in order, and at most `max_font_size`.
    pub(crate) fn is_valid(&self, max_font_size: f32) -> bool {
        let size = |value: f32| value.is_finite() && value > 0.0 && value <= max_font_size;
        size(self.min) && self.max.is_none_or(|max| size(max) && self.min <= max)
    }
}

/// Lines past a clamp point are discarded, as CSS Overflow 4 `line-clamp` discards them.
///
/// The clamp point is after the last line within `max_lines` that fits the box's height, and
/// never before the first line. Unlike CSS, the height counts without `max-lines: auto`, so
/// clamped text stays inside a box that has one. A cut line is shortened to its last word end,
/// else its last character, at which the ellipsis fits after it. Text animators count no unit
/// for the ellipsis, which moves with the character before it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LineClamp {
    /// Most lines, at least 1, as CSS `max-lines`. `None` cuts at the box's height alone.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "max_lines"
    )]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub max_lines: Option<u32>,
    /// What ends the last kept line of cut text. Default `ellipsis`, as CSS `line-clamp` sets it.
    #[serde(default)]
    pub block_ellipsis: BlockEllipsis,
}

fn max_lines<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    match Option::<u32>::deserialize(deserializer)? {
        Some(0) => Err(serde::de::Error::custom(
            "a line clamp keeps at least 1 line, not 0",
        )),
        lines => Ok(lines),
    }
}

impl LineClamp {
    pub(crate) fn is_valid(&self) -> bool {
        self.max_lines != Some(0) && self.block_ellipsis.is_valid()
    }
}

/// What ends a line that a clamp cuts, as CSS `block-ellipsis`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BlockEllipsis {
    /// No mark. The cut line keeps its own end.
    NoEllipsis,
    /// U+2026 HORIZONTAL ELLIPSIS.
    #[default]
    Ellipsis,
    /// This text, 1 to [`MAX_BLOCK_ELLIPSIS_BYTES`] bytes with no control characters or line
    /// and paragraph separators.
    String(
        /// The text drawn at the end of a cut line.
        String,
    ),
}

impl BlockEllipsis {
    /// The text drawn at the end of a cut line, `None` for no mark.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::NoEllipsis => None,
            Self::Ellipsis => Some("\u{2026}"),
            Self::String(text) => Some(text),
        }
    }

    fn is_valid(&self) -> bool {
        match self {
            Self::String(text) => {
                !text.is_empty()
                    && text.len() <= MAX_BLOCK_ELLIPSIS_BYTES
                    && !text.chars().any(|character| {
                        character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
                    })
            }
            Self::NoEllipsis | Self::Ellipsis => true,
        }
    }
}

/// Which faces of a family text prefers, as CSS `font-style`.
#[derive(
    Copy, Clone, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FontStyle {
    /// Upright faces, then oblique, then italic.
    #[default]
    Normal,
    /// Italic faces, then oblique, then upright ones sheared.
    Italic,
    /// Oblique faces, then italic, then upright ones sheared.
    Oblique,
}

impl FontStyle {
    /// Whether this is `normal`.
    #[must_use]
    pub const fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }
}

/// Whether text may draw a bold its faces lack, as CSS `font-synthesis-weight`.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FontSynthesis {
    /// Faces draw as they are.
    #[default]
    None,
    /// At a weight of 600 or more, a face whose weights (its `wght` axis, or its own weight)
    /// stay under 600 draws its outlines emboldened by 1/48 em on each side, as
    /// `FT_GlyphSlot_Embolden` emboldens. Advances, line breaks and the layout do not change;
    /// color and bitmap glyphs draw as they are.
    Auto,
}

impl FontSynthesis {
    /// Whether this is `none`.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

/// How lines of text align within it.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    /// Left.
    Start,
    /// Centered.
    #[default]
    Center,
    /// Right.
    End,
}

/// A band around the glyphs and the strokes listed before it, drawn behind them.
///
/// Each value is bare or keyframed ([`Styled`]).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextStroke {
    /// Band color.
    pub color: Styled<Rgba>,
    /// Band width as a fraction of the font size, positive; a text's strokes sum to at most
    /// [`MAX_TEXT_STROKE_EXTENT`], each keyed width counted at its largest.
    pub width: Styled<f32>,
}

/// A shadow of a text's glyphs and strokes, behind them.
///
/// Each value is bare or keyframed ([`Styled`]).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextShadow {
    /// Shadow color.
    pub color: Styled<Rgba>,
    /// Offset in font sizes, +x right, +y down; each component in `[-1, 1]`
    /// ([`MAX_TEXT_SHADOW_OFFSET`]).
    #[serde(default)]
    pub offset: Styled<Vec2>,
    /// Blur radius in font sizes, as CSS `text-shadow` takes it (the Gaussian's standard
    /// deviation is half of it). In `[0, 1]` ([`MAX_TEXT_SHADOW_BLUR`]).
    #[serde(default)]
    pub blur: Styled<f32>,
}

/// A box behind each line of text, as CSS draws an inline box's background with
/// `box-decoration-break: clone`: each line's box has its own padding, radius and border.
///
/// Its color, padding, radius and border values are bare or keyframed ([`Styled`]).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextBackground {
    /// Box paint: a color, or a gradient whose positions are in each box's unit square, as a
    /// layout box's background. A solid paint is written as its color.
    #[serde(serialize_with = "write_box_paint")]
    #[cfg_attr(feature = "schema", schemars(schema_with = "box_paint_schema"))]
    pub color: Styled<Paint>,
    /// Space between the text and the box edge, as fractions of the font size, each side in
    /// `[0, 2]`. Keyframes interpolate each side.
    #[serde(default)]
    pub padding: Styled<TextInsets>,
    /// Every corner's radius, as a fraction of the font size, in `[0, 2]`; each box's radius is
    /// capped at half its shorter side, as CSS `border-radius`. Default 0.
    #[serde(default, skip_serializing_if = "is_zero_styled")]
    pub radius: Styled<f32>,
    /// A line inside the box's edge, as a CSS border. `None` draws none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<TextBoxBorder>,
    /// Which part of each line the box spans.
    #[serde(default, skip_serializing_if = "is_default")]
    pub extent: TextBoxExtent,
    /// How far every box is moved from its text, as fractions of the font size, each axis in
    /// `[-2, 2]`; the glyphs stay. Default none.
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    pub offset: Styled<Vec2>,
    /// The smallest box, as fractions of the font size, width and height each in `[0, 32]`, as
    /// CSS `min-width` and `min-height`: a smaller padded box grows evenly about its center.
    /// Default none.
    #[serde(default, skip_serializing_if = "is_default")]
    pub min_size: Vec2,
    /// Edges of every box that run on to the edge of the text's frame: the canvas for a caption,
    /// the generator's picture for a text generator. With a gradient paint this is a shade behind
    /// the text. Only with `extent` `line` or `block`. Default none.
    #[serde(default, skip_serializing_if = "is_default")]
    pub bleed: TextBoxBleed,
    /// What the boxes move with. Default `layout`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub follow: TextBoxFollow,
}

/// What a text's boxes move with ([`TextBackground::follow`]).
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TextBoxFollow {
    /// The layout: animators move the glyphs and not the boxes.
    #[default]
    Layout,
    /// The animated units, as CSS moves an inline box's background with its box: a line's box is
    /// cut where the drawn motion of its characters changes, and each piece takes the move,
    /// opacity and reveal of its characters. A cut edge has no padding, radius or border, so
    /// pieces that move alike draw the box as `layout` does. With `extent` `line`, or `block`
    /// under `animator_grouping` `all` (the box then moves with the text's first character);
    /// not with `bleed`.
    Units,
}

/// Which edges of a text box run on to the edge of the text's frame ([`TextBackground::bleed`]).
/// A bleeding edge takes no radius and no border: they lie past the frame.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
#[expect(clippy::struct_excessive_bools, reason = "one flag per box edge")]
pub struct TextBoxBleed {
    /// The left edge.
    pub left: bool,
    /// The right edge.
    pub right: bool,
    /// The top edge.
    pub top: bool,
    /// The bottom edge.
    pub bottom: bool,
}

impl TextBoxBleed {
    /// Whether any edge bleeds.
    #[must_use]
    pub const fn any(&self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// Which part of each line a text's background box spans, where tracking and pushing place its
/// characters.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TextBoxExtent {
    /// From the line's first character to its last that is not a hanging space.
    #[default]
    Line,
    /// From the first to the last revealed character that is not white space: shown, not scaled
    /// to nothing, and not hidden by a reveal. A line with none has no box; a text without
    /// animators draws as `line`.
    Revealed,
    /// One box over the whole layout box, `max_width` wide and as tall as the lines.
    Block,
}

/// A box over the timed run being said, sliding from run to run, drawn over the background
/// boxes and under the glyphs. The run is the timed run that started last; before the first
/// starts there is none.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextHighlight {
    /// Box paint, as a background's `color`. A solid paint is written as its color.
    #[serde(serialize_with = "write_paint_as_color")]
    #[cfg_attr(feature = "schema", schemars(schema_with = "highlight_paint_schema"))]
    pub color: Paint,
    /// Space between the run and the box edge, as a background's `padding`.
    #[serde(default)]
    pub padding: TextInsets,
    /// Every corner's radius, as a background's `radius`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub radius: f32,
    /// A line inside the box's edge, as a background's `border`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<TextBoxBorder>,
    /// How long the box takes to slide to the next run once it starts, at most
    /// [`MAX_HIGHLIGHT_TRANSITION`]; 0 jumps. A change during a slide starts where the box is.
    #[serde(default, skip_serializing_if = "is_default")]
    pub transition: MediaTime,
    /// The slide's timing curve.
    #[serde(default = "linear", skip_serializing_if = "is_linear")]
    pub easing: crate::Easing,
    /// What the box does between a run's end and the next run's start.
    #[serde(default, skip_serializing_if = "is_default")]
    pub gap: HighlightGap,
}

/// What a highlight does after its run ends, before the next starts.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum HighlightGap {
    /// Stays on the run until the next starts or its holder ends.
    #[default]
    Hold,
    /// Is drawn only while its run lasts; a run that starts after the last one ended takes the
    /// box without sliding.
    Hide,
}

/// Longest highlight transition.
pub const MAX_HIGHLIGHT_TRANSITION: MediaTime =
    MediaTime::from_ticks(10 * alpha2_time::TICKS_PER_SECOND);

const fn linear() -> crate::Easing {
    crate::Easing::Linear
}

fn is_linear(easing: &crate::Easing) -> bool {
    matches!(easing, crate::Easing::Linear)
}

impl TextHighlight {
    pub(crate) fn is_valid(&self) -> bool {
        self.color.is_valid()
            && self.padding.is_valid()
            && (0.0..=MAX_TEXT_PADDING).contains(&self.radius)
            && self.border.as_ref().is_none_or(TextBoxBorder::is_valid)
            && self.transition >= MediaTime::ZERO
            && self.transition <= MAX_HIGHLIGHT_TRANSITION
            && self.easing.is_valid()
    }
}

impl TextBackground {
    /// A box of `color` with `padding` on every side, no radius and no border.
    #[must_use]
    pub const fn padded(color: Rgba, padding: f32) -> Self {
        Self {
            color: Styled::new(Paint::Solid { color }),
            padding: Styled::new(TextInsets::all(padding)),
            radius: Styled::new(0.0),
            border: None,
            extent: TextBoxExtent::Line,
            offset: Styled::new(Vec2::new(0.0, 0.0)),
            min_size: Vec2::new(0.0, 0.0),
            bleed: TextBoxBleed {
                left: false,
                right: false,
                top: false,
                bottom: false,
            },
            follow: TextBoxFollow::Layout,
        }
    }

    pub(crate) fn is_valid(&self) -> bool {
        let offset = |axis: f32| axis.abs() <= MAX_TEXT_BOX_OFFSET;
        let min_size = |side: f32| (0.0..=MAX_TEXT_BOX_MIN_SIZE).contains(&side);
        self.color.valid_paint()
            && self
                .offset
                .valid(|value| offset(value.x) && offset(value.y))
            && min_size(self.min_size.x)
            && min_size(self.min_size.y)
            && self.padding.valid(|padding| padding.is_valid())
            && self
                .radius
                .valid(|radius| (0.0..=MAX_TEXT_PADDING).contains(radius))
            && self.border.as_ref().is_none_or(TextBoxBorder::is_valid)
            && !(self.bleed.any() && self.extent == TextBoxExtent::Revealed)
            && (self.follow == TextBoxFollow::Layout
                || (!self.bleed.any() && self.extent != TextBoxExtent::Revealed))
    }

    /// Whether a value of the box or its border has keyframes.
    #[must_use]
    pub fn varies(&self) -> bool {
        self.color.varies()
            || self.offset.varies()
            || self.padding.varies()
            || self.radius.varies()
            || self.border.as_ref().is_some_and(TextBoxBorder::varies)
    }
}

fn is_zero_styled(value: &Styled<f32>) -> bool {
    value.is(&0.0)
}

fn is_zero_offset(value: &Styled<Vec2>) -> bool {
    value.is(&Vec2::new(0.0, 0.0))
}

fn write_paint_as_color<S: serde::Serializer>(
    paint: &Paint,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match paint {
        Paint::Solid { color } => color.serialize(serializer),
        gradient => gradient.serialize(serializer),
    }
}

fn write_box_paint<S: serde::Serializer>(
    paint: &Styled<Paint>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match paint.constant() {
        Some(paint) => write_paint_as_color(paint, serializer),
        None => paint.serialize(serializer),
    }
}

#[cfg(feature = "schema")]
fn box_paint_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [generator.subschema_for::<Rgba>(), generator.subschema_for::<Styled<Paint>>()],
    })
}

#[cfg(feature = "schema")]
fn highlight_paint_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [generator.subschema_for::<Rgba>(), generator.subschema_for::<Paint>()],
    })
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

/// The border of a text box, drawn inside the box's edge.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextBoxBorder {
    /// Width as a fraction of the font size, in `(0, 0.5]`, bare or keyframed.
    pub width: Styled<f32>,
    /// Line color, bare or keyframed.
    pub color: Styled<Rgba>,
    /// Dashes along the border's center line; `None` draws it solid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<TextDash>,
}

impl TextBoxBorder {
    fn is_valid(&self) -> bool {
        self.width
            .valid(|width| width.is_finite() && *width > 0.0 && *width <= MAX_TEXT_BORDER_WIDTH)
            && self.color.valid(|color| color.is_valid())
            && self.dash.as_ref().is_none_or(TextDash::is_valid)
    }

    /// Whether the width or color has keyframes.
    #[must_use]
    pub const fn varies(&self) -> bool {
        self.width.varies() || self.color.varies()
    }
}

/// Dashes along a box border, as SVG `stroke-dasharray` and `stroke-dashoffset`: they start at
/// the end of the top-left corner and run clockwise.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextDash {
    /// Alternating dash and gap lengths, as fractions of the font size: one to
    /// [`crate::MAX_DASH_ENTRIES`] entries in `[0, 4]`, not all zero. An odd count repeats once
    /// more to pair up.
    #[serde(deserialize_with = "dash_pattern")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1, max = crate::MAX_DASH_ENTRIES)))]
    pub pattern: Vec<f32>,
    /// How far into the pattern the border starts, in font sizes, in `[-16, 16]`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f32,
}

fn dash_pattern<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<f32>, D::Error> {
    let pattern = crate::bounded::seq::<_, _, { crate::MAX_DASH_ENTRIES }>(deserializer)?;
    if pattern.is_empty() {
        return Err(serde::de::Error::invalid_length(
            0,
            &"one to sixteen entries",
        ));
    }
    Ok(pattern)
}

impl TextDash {
    fn is_valid(&self) -> bool {
        !self.pattern.is_empty()
            && self.pattern.len() <= crate::MAX_DASH_ENTRIES
            && self
                .pattern
                .iter()
                .all(|entry| (0.0..=MAX_TEXT_DASH_ENTRY).contains(entry))
            && self.pattern.iter().any(|entry| *entry > 0.0)
            && (-MAX_TEXT_DASH_OFFSET..=MAX_TEXT_DASH_OFFSET).contains(&self.offset)
    }
}

/// A length on each side of a text box, as fractions of the font size.
///
/// Written as one number for every side, the CSS shorthand of one to four numbers (`"0.1 0.3"`:
/// top first, clockwise), or the sides object, missing sides 0. Pixels are refused.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct TextInsets {
    /// Top side.
    pub top: f32,
    /// Right side.
    pub right: f32,
    /// Bottom side.
    pub bottom: f32,
    /// Left side.
    pub left: f32,
}

impl TextInsets {
    /// The same length on every side.
    #[must_use]
    pub const fn all(value: f32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    /// The sides, top first, clockwise.
    #[must_use]
    pub const fn sides(self) -> [f32; 4] {
        [self.top, self.right, self.bottom, self.left]
    }

    fn is_valid(self) -> bool {
        self.sides()
            .iter()
            .all(|side| (0.0..=MAX_TEXT_PADDING).contains(side))
    }

    fn from_shorthand(values: &[f32]) -> Option<Self> {
        let [top, right, bottom, left] = match *values {
            [all] => [all; 4],
            [vertical, horizontal] => [vertical, horizontal, vertical, horizontal],
            [top, horizontal, bottom] => [top, horizontal, bottom, horizontal],
            [top, right, bottom, left] => [top, right, bottom, left],
            _ => return None,
        };
        Some(Self {
            top,
            right,
            bottom,
            left,
        })
    }
}

impl<'de> Deserialize<'de> for TextInsets {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            Number(f32),
            Shorthand(String),
            Sides(std::collections::BTreeMap<String, f32>),
        }
        match Written::deserialize(deserializer)? {
            Written::Number(value) => Ok(Self::all(value)),
            Written::Shorthand(text) => text
                .split(' ')
                .filter(|token| !token.is_empty())
                .map(crate::layout_values::parse_number)
                .collect::<Option<Vec<_>>>()
                .and_then(|values| Self::from_shorthand(&values))
                .ok_or_else(|| {
                    serde::de::Error::custom(format!(
                        "text insets: expected one to four numbers, got {text:?}"
                    ))
                }),
            Written::Sides(sides) => {
                let mut insets = Self::default();
                for (side, value) in sides {
                    *match side.as_str() {
                        "top" => &mut insets.top,
                        "right" => &mut insets.right,
                        "bottom" => &mut insets.bottom,
                        "left" => &mut insets.left,
                        _ => {
                            return Err(serde::de::Error::unknown_field(
                                &side,
                                &["top", "right", "bottom", "left"],
                            ));
                        }
                    } = value;
                }
                Ok(insets)
            }
        }
    }
}

/// One number when every side is the same, else the sides object.
impl Serialize for TextInsets {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let [top, right, bottom, left] = self.sides().map(f32::to_bits);
        if top == right && top == bottom && top == left {
            return serializer.serialize_f32(self.top);
        }
        let mut sides = serializer.serialize_struct("TextInsets", 4)?;
        sides.serialize_field("top", &self.top)?;
        sides.serialize_field("right", &self.right)?;
        sides.serialize_field("bottom", &self.bottom)?;
        sides.serialize_field("left", &self.left)?;
        sides.end()
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for TextInsets {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "TextInsets".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let number = r"-?(\d+\.?\d*|\.\d+)";
        let side = |name: &str| {
            schemars::json_schema!({
                "description": format!("The {name} side, as a fraction of the font size."),
                "type": "number",
                "format": "float",
            })
        };
        schemars::json_schema!({
            "description": "A length on each side of a text box, as fractions of the font size: one number for every side, the CSS shorthand of one to four numbers (\"0.1 0.3\": top first, clockwise), or the sides object, missing sides 0.",
            "anyOf": [
                { "type": "number", "format": "float" },
                { "type": "string", "pattern": format!("^ *{number}( +{number}){{0,3}} *$") },
                {
                    "type": "object",
                    "properties": {
                        "top": side("top"),
                        "right": side("right"),
                        "bottom": side("bottom"),
                        "left": side("left"),
                    },
                    "additionalProperties": false,
                },
            ],
        })
    }
}

impl TextStyle {
    /// Whether every field is in range, with the font size at most `max_font_size`.
    pub(crate) fn is_valid(&self, max_font_size: f32) -> bool {
        let finite =
            |value: Vec2| value.x.abs() <= MAX_TEXT_POSITION && value.y.abs() <= MAX_TEXT_POSITION;
        self.font_family
            .as_ref()
            .is_none_or(|family| !family.is_empty() && family.len() <= MAX_FONT_FAMILY_BYTES)
            && self.font_size > 0.0
            && self.font_size <= max_font_size
            && self.fill.valid_paint()
            && LINE_HEIGHT_RANGE.contains(&self.line_height)
            && LETTER_SPACING_RANGE.contains(&self.letter_spacing)
            && FONT_WEIGHT_RANGE.contains(&self.font_weight)
            && EMBOLDEN_RANGE.contains(&self.embolden)
            && self.max_width > 0.0
            && self.max_width <= 1.0
            && self
                .max_height
                .is_none_or(|height| height > 0.0 && height <= 1.0)
            && self
                .font_size_fit
                .is_none_or(|fit| fit.is_valid(max_font_size))
            && self.line_clamp.as_ref().is_none_or(LineClamp::is_valid)
            && finite(self.position)
            && finite(self.anchor)
            && valid_strokes(&self.strokes)
            && valid_shadows(&self.shadows)
            && crate::text_animation::valid_animators(&self.animators, false)
            && valid_animator_pivot(self.animator_pivot)
            && self.background.as_ref().is_none_or(|background| {
                background.is_valid()
                    && !(background.follow == TextBoxFollow::Units
                        && background.extent == TextBoxExtent::Block
                        && self.animator_grouping != crate::AnimatorGrouping::All)
            })
            && self.highlight.as_ref().is_none_or(TextHighlight::is_valid)
    }

    /// Whether a style value (fill, strokes, shadows, the background or highlight box) has
    /// keyframes. Animators are apart.
    #[must_use]
    pub fn has_keyed_values(&self) -> bool {
        self.fill.varies()
            || self.strokes.iter().any(TextStroke::varies)
            || self.shadows.iter().any(TextShadow::varies)
            || self.background.as_ref().is_some_and(TextBackground::varies)
            || self
                .highlight
                .as_ref()
                .and_then(|highlight| highlight.border.as_ref())
                .is_some_and(TextBoxBorder::varies)
    }
}

impl TextStroke {
    /// A band of `color`, `width` font sizes wide.
    #[must_use]
    pub const fn new(color: Rgba, width: f32) -> Self {
        Self {
            color: Styled::new(color),
            width: Styled::new(width),
        }
    }

    /// Whether the color or width has keyframes.
    #[must_use]
    pub const fn varies(&self) -> bool {
        self.color.varies() || self.width.varies()
    }

    fn widest(&self) -> f32 {
        self.width
            .values()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max)
    }
}

impl TextShadow {
    /// A shadow of `color` at `offset` font sizes with a `blur` radius.
    #[must_use]
    pub const fn new(color: Rgba, offset: Vec2, blur: f32) -> Self {
        Self {
            color: Styled::new(color),
            offset: Styled::new(offset),
            blur: Styled::new(blur),
        }
    }

    /// Whether the color, offset or blur has keyframes.
    #[must_use]
    pub const fn varies(&self) -> bool {
        self.color.varies() || self.offset.varies() || self.blur.varies()
    }
}

pub(crate) fn for_each_keyed_style(
    style: &TextStyle,
    at: &str,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    use crate::animation::visit_keyed;
    visit_keyed(&format!("{at}.fill"), style.fill.animation(), visit);
    for_each_keyed_look(&style.strokes, &style.shadows, at, visit);
    if let Some(background) = &style.background {
        for_each_keyed_background(background, &format!("{at}.background"), visit);
    }
    if let Some(border) = style
        .highlight
        .as_ref()
        .and_then(|highlight| highlight.border.as_ref())
    {
        for_each_keyed_border(border, &format!("{at}.highlight.border"), visit);
    }
}

pub(crate) fn for_each_keyed_run_style(
    text: &crate::TextContent,
    at: &str,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    use crate::animation::visit_keyed;
    for (index, run) in text.runs().iter().enumerate() {
        let Some(style) = &run.style else {
            continue;
        };
        let at = format!("{at}[{index}].style");
        if let Some(scale) = &style.font_scale {
            visit_keyed(&format!("{at}.font_scale"), scale, visit);
        }
        if let Some(fill) = &style.fill {
            visit_keyed(&format!("{at}.fill"), fill.animation(), visit);
        }
        for_each_keyed_look(
            style.strokes.as_deref().unwrap_or_default(),
            style.shadows.as_deref().unwrap_or_default(),
            &at,
            visit,
        );
        if let Some(background) = &style.background {
            for_each_keyed_background(background, &format!("{at}.background"), visit);
        }
    }
}

fn for_each_keyed_background(
    background: &TextBackground,
    at: &str,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    use crate::animation::visit_keyed;
    visit_keyed(&format!("{at}.color"), background.color.animation(), visit);
    visit_keyed(
        &format!("{at}.padding"),
        background.padding.animation(),
        visit,
    );
    visit_keyed(
        &format!("{at}.radius"),
        background.radius.animation(),
        visit,
    );
    visit_keyed(
        &format!("{at}.offset"),
        background.offset.animation(),
        visit,
    );
    if let Some(border) = &background.border {
        for_each_keyed_border(border, &format!("{at}.border"), visit);
    }
}

pub(crate) fn for_each_keyed_look(
    strokes: &[TextStroke],
    shadows: &[TextShadow],
    at: &str,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    use crate::animation::visit_keyed;
    for (index, stroke) in strokes.iter().enumerate() {
        let at = format!("{at}.strokes[{index}]");
        visit_keyed(&format!("{at}.color"), stroke.color.animation(), visit);
        visit_keyed(&format!("{at}.width"), stroke.width.animation(), visit);
    }
    for (index, shadow) in shadows.iter().enumerate() {
        let at = format!("{at}.shadows[{index}]");
        visit_keyed(&format!("{at}.color"), shadow.color.animation(), visit);
        visit_keyed(&format!("{at}.offset"), shadow.offset.animation(), visit);
        visit_keyed(&format!("{at}.blur"), shadow.blur.animation(), visit);
    }
}

fn for_each_keyed_border(
    border: &TextBoxBorder,
    at: &str,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    use crate::animation::visit_keyed;
    visit_keyed(&format!("{at}.width"), border.width.animation(), visit);
    visit_keyed(&format!("{at}.color"), border.color.animation(), visit);
}

/// Whether `strokes` are at most [`MAX_TEXT_STROKES`] valid bands reaching at most
/// [`MAX_TEXT_STROKE_EXTENT`] together.
pub(crate) fn valid_strokes(strokes: &[TextStroke]) -> bool {
    strokes.len() <= MAX_TEXT_STROKES
        && strokes.iter().all(|stroke| {
            stroke.color.valid(|color| color.is_valid())
                && stroke
                    .width
                    .valid(|width| width.is_finite() && *width > 0.0)
        })
        && strokes.iter().map(TextStroke::widest).sum::<f32>() <= MAX_TEXT_STROKE_EXTENT
}

/// Whether `shadows` are at most [`MAX_TEXT_SHADOWS`] shadows in range.
pub(crate) fn valid_shadows(shadows: &[TextShadow]) -> bool {
    let offset = |value: f32| value.is_finite() && value.abs() <= MAX_TEXT_SHADOW_OFFSET;
    shadows.len() <= MAX_TEXT_SHADOWS
        && shadows.iter().all(|shadow| {
            shadow.color.valid(|color| color.is_valid())
                && shadow
                    .offset
                    .valid(|value| offset(value.x) && offset(value.y))
                && shadow
                    .blur
                    .valid(|blur| (0.0..=MAX_TEXT_SHADOW_BLUR).contains(blur))
        })
}
