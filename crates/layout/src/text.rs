//! Text in a text style: its text host request, its identity, and where it lies on a picture.

use std::borrow::Cow;

use alpha2_media::EmojiPolicy;
use alpha2_model::{
    FontStyle, Paint, Rgba, Spread, TextAlign, TextContent, TextShadow, TextStroke, TextStyle,
};
use alpha2_text::{
    ShapedText, TextFill, TextGradient, TextGradientKind, TextGradientStop, TextRasterError,
    TextRasterRequest, TextRasterizer, TextSpread,
};
use alpha2_time::MediaTime;

use crate::{Baselines, CanvasRect, PictureSize};

/// Where a text lies, as fractions of the canvas from `(0, 0)` top-left to `(1, 1)`
/// bottom-right. For a text generator this is on its picture, before the clip's transform
/// and effects; for a caption it is on the canvas.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TextBounds {
    /// The box the style's anchor and position place: the wrapping width wide, every line's
    /// em box tall, plus whole pixels of outline and background padding.
    pub layout: CanvasRect,
    /// The span of the lines' advances, as tall as the layout and with the same decorations.
    /// It moves only with the advances, not with glyph ink.
    pub content: CanvasRect,
    /// What the text draws (glyphs, outline, background boxes), as
    /// [`alpha2_text::TextMeasure::ink`] bounds it, within the texture's sampling spread.
    /// `None` when the text draws nothing.
    pub ink: Option<CanvasRect>,
    /// Number of laid-out lines.
    pub line_count: u32,
    /// The first and last lines' alphabetic baselines.
    pub baselines: Baselines,
    /// The font size drawn after any `font_size_fit`, a fraction of the canvas's shorter side.
    pub font_size: f32,
    /// Whether the style's `line_clamp` discarded lines.
    pub truncated: bool,
    /// Whether the drawn text still splits a word or is taller than `max_height`.
    pub overflow: bool,
    /// The most the text's animators can widen its advances; its lines break at `max_width`
    /// over this ([`alpha2_eval::advance_headroom`]).
    pub advance_headroom: f32,
}

/// A text at a time since its holder started (a caption cue's start, a text generator's picture
/// time), which samples its runs' keyframed `font_scale`.
#[derive(Clone, Debug, PartialEq)]
pub struct TextAt<'a> {
    /// The text, a string or runs.
    pub content: Cow<'a, TextContent>,
    /// When.
    pub time: MediaTime,
}

impl<'a> TextAt<'a> {
    /// `content` at `time`.
    #[must_use]
    pub const fn new(content: &'a TextContent, time: MediaTime) -> Self {
        Self {
            content: Cow::Borrowed(content),
            time,
        }
    }

    /// Each run's `font_scale` at the time, 1 for a run without one.
    #[must_use]
    pub fn scales(&self) -> Vec<f32> {
        self.content
            .runs()
            .iter()
            .map(|run| {
                run.style
                    .as_ref()
                    .and_then(|style| style.font_scale.as_ref())
                    .map_or(1.0, |scale| {
                        alpha2_eval::sample_scalar(
                            scale,
                            self.time,
                            &alpha2_eval::SampleContext::NONE,
                        )
                        .clamp(
                            *alpha2_model::FONT_SCALE_RANGE.start(),
                            *alpha2_model::FONT_SCALE_RANGE.end(),
                        )
                    })
            })
            .collect()
    }
}

impl From<&str> for TextAt<'static> {
    fn from(text: &str) -> Self {
        Self {
            content: Cow::Owned(TextContent::from(text)),
            time: MediaTime::ZERO,
        }
    }
}

/// The text host spans of `text` in `style` at `font_size` pixels: one per run, each run's style
/// applied over `style` and its size `font_size` times its sampled `font_scale`; none when no run
/// has a style and `style` is upright and undecorated, so such a request is a plain one.
#[must_use]
pub fn text_spans(
    text: &TextAt<'_>,
    style: &TextStyle,
    font_size: f32,
) -> Vec<alpha2_text::TextSpan> {
    let content = &*text.content;
    let base_plain = style.font_style.is_normal() && !style.underline && !style.line_through;
    if base_plain && !content.has_run_styles() {
        return Vec::new();
    }
    let style = &*alpha2_eval::sample_text_style(style, text.time);
    let (casters, _) = run_casters(text, style, font_size);
    let span = |bytes: std::ops::Range<usize>,
                run: Option<&alpha2_model::TextRunStyle>,
                scale: f32| {
        let merged = run.map_or_else(
            || Cow::Borrowed(style),
            |run| {
                Cow::Owned(
                    alpha2_eval::sample_text_style(&run.apply(style), text.time).into_owned(),
                )
            },
        );
        let size = (font_size * scale).max(f32::MIN_POSITIVE);
        alpha2_text::TextSpan {
            bytes,
            font_family: merged.font_family.clone(),
            font_weight: merged.font_weight,
            synthesize_bold: !merged.font_synthesis_weight.is_none(),
            font_style: match merged.font_style {
                FontStyle::Normal => alpha2_text::FontStyle::Normal,
                FontStyle::Italic => alpha2_text::FontStyle::Italic,
                FontStyle::Oblique => alpha2_text::FontStyle::Oblique,
            },
            font_size: size,
            letter_spacing: merged.letter_spacing * size,
            fill: text_fill(merged.fill.get()),
            strokes: stroke_pixels(&merged.strokes, size),
            background_color: run.and_then(|run| run.background_color).map(rgba8),
            background: run
                .and_then(|run| run.background.as_ref())
                .map(|background| {
                    text_background(&alpha2_eval::sample_background(background, text.time), size)
                }),
            caster: 0,
            underline: merged.underline,
            line_through: merged.line_through,
        }
    };
    if content.runs().is_empty() {
        return vec![span(0..content.len(), None, 1.0)];
    }
    let mut start = 0;
    content
        .runs()
        .iter()
        .zip(text.scales())
        .zip(casters)
        .map(|((run, scale), caster)| {
            let bytes = start..start + run.text.len();
            start = bytes.end;
            alpha2_text::TextSpan {
                caster,
                ..span(bytes, run.style.as_ref(), scale)
            }
        })
        .collect()
}

fn run_casters(
    text: &TextAt<'_>,
    style: &TextStyle,
    font_size: f32,
) -> (Vec<u8>, Vec<Vec<ShadowPixels>>) {
    let own = shadow_pixels(&style.shadows, font_size);
    let mut lists = Vec::<Vec<ShadowPixels>>::new();
    let casters = text
        .content
        .runs()
        .iter()
        .zip(text.scales())
        .map(|(run, scale)| {
            let Some(shadows) = run.style.as_ref().and_then(|style| style.shadows.as_ref()) else {
                return 0;
            };
            let size = (font_size * scale).max(f32::MIN_POSITIVE);
            let list = shadow_pixels(&alpha2_eval::sample_shadows(shadows, text.time), size);
            if list == own {
                return 0;
            }
            let at = lists
                .iter()
                .position(|held| *held == list)
                .unwrap_or_else(|| {
                    lists.push(list);
                    lists.len() - 1
                });
            u8::try_from(at + 1)
                .unwrap_or(u8::MAX)
                .min(alpha2_text::MAX_TEXT_CASTER)
        })
        .collect();
    lists.truncate(usize::from(alpha2_text::MAX_TEXT_CASTER));
    (casters, lists)
}

/// The shadows of each caster plane past the first ([`text_spans`] assigns runs to planes),
/// in plane order, in pixels; empty when every run casts the text's own shadows.
#[must_use]
pub fn run_shadows(text: &TextAt<'_>, style: &TextStyle, font_size: f32) -> Vec<Vec<ShadowPixels>> {
    if !text.content.has_run_styles() {
        return Vec::new();
    }
    run_casters(
        text,
        &alpha2_eval::sample_text_style(style, text.time),
        font_size,
    )
    .1
}

pub(crate) fn with_run_shadows(key: u64, lists: &[Vec<ShadowPixels>]) -> u64 {
    if lists.is_empty() {
        return key;
    }
    let mut hash = key;
    feed_run_shadows(
        &mut |bytes: &[u8]| {
            for byte in bytes {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        },
        lists,
    );
    hash.max(1)
}

/// A layout text's raster request, shadows and animators hashed as a text store key
/// (FNV-1a over a domain byte and every field). Never zero.
#[must_use]
pub fn layout_text_key(
    request: &TextRasterRequest,
    shadows: &[ShadowPixels],
    animators: &[alpha2_eval::SampledAnimator],
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    // Layout texts take keys apart from captions' and text generators'.
    feed(&[0x4c]);
    feed_request(&mut feed, request);
    if !shadows.is_empty() {
        feed(&[0xfd]);
        feed_count(&mut feed, shadows.len());
        for shadow in shadows {
            for value in [shadow.offset[0], shadow.offset[1], shadow.sigma] {
                feed(&value.to_bits().to_le_bytes());
            }
            for value in shadow.color {
                feed(&value.to_bits().to_le_bytes());
            }
        }
    }
    if !animators.is_empty() {
        let mut stable = alpha2_geometry::StableHash::new();
        alpha2_eval::hash_sampled_animators(&mut stable, animators);
        feed(&[0xfa]);
        feed(&stable.finish().to_le_bytes());
    }
    hash.max(1)
}

/// What a request is shaped from, as a shaped-text cache key. Equal keys shape alike with
/// the same fonts.
#[must_use]
pub fn shaped_key(request: &TextRasterRequest) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    let TextRasterRequest {
        text,
        font_size,
        max_width: _,
        line_height,
        align: _,
        fill: _,
        emoji_policy,
        content_version: _,
        strokes: _,
        stroke_reach: _,
        background: _,
        split_background: _,
        font_family,
        letter_spacing,
        font_weight,
        synthesize_bold,
        embolden: _,
        clamp: _,
        spans,
        advance_headroom: _,
        animator_grouping: _,
        animator_pivot: _,
        highlight: _,
        separate_characters,
        picture_pixels: _,
    } = request;
    feed(text.as_bytes());
    feed(&[0xff]);
    feed(font_family.as_deref().unwrap_or_default().as_bytes());
    feed(&[0xff, u8::from(font_family.is_some())]);
    feed(&font_size.to_bits().to_le_bytes());
    feed(&line_height.to_bits().to_le_bytes());
    feed(&letter_spacing.to_bits().to_le_bytes());
    feed(&font_weight.to_le_bytes());
    match emoji_policy {
        alpha2_media::EmojiPolicy::Color => {}
        alpha2_media::EmojiPolicy::Monochrome => feed(&[0xf9, 1]),
        alpha2_media::EmojiPolicy::Replace => feed(&[0xf9, 2]),
    }
    if *synthesize_bold {
        feed(&[0xe5]);
    }
    feed_shaped_spans(&mut feed, spans);
    feed_separate(&mut feed, *separate_characters);
    hash
}

fn feed_separate(feed: &mut impl FnMut(&[u8]), separate_characters: bool) {
    if separate_characters {
        feed(&[0xe6]);
    }
}

fn feed_request(feed: &mut impl FnMut(&[u8]), request: &TextRasterRequest) {
    // No `..`: a new field must decide whether it is part of the key.
    let TextRasterRequest {
        text,
        font_size,
        max_width,
        line_height,
        align,
        fill,
        emoji_policy,
        content_version: _,
        strokes,
        stroke_reach,
        background,
        split_background,
        font_family,
        letter_spacing,
        font_weight,
        synthesize_bold,
        embolden,
        clamp,
        spans,
        advance_headroom,
        animator_grouping,
        animator_pivot,
        highlight,
        separate_characters,
        picture_pixels,
    } = request;
    feed(text.as_bytes());
    feed(&[0xff]);
    feed(font_family.as_deref().unwrap_or_default().as_bytes());
    feed(&[0xff, u8::from(font_family.is_some())]);
    for value in [*font_size, *max_width, *line_height, *letter_spacing] {
        feed(&value.to_bits().to_le_bytes());
    }
    feed(&font_weight.to_le_bytes());
    match fill {
        TextFill::Solid(color) => feed(color),
        TextFill::Gradient(gradient) => feed_text_gradient(feed, gradient),
    }
    feed(&[match align {
        alpha2_media::TextAlign::Start => 0,
        alpha2_media::TextAlign::Center => 1,
        alpha2_media::TextAlign::End => 2,
    }]);
    feed_count(feed, strokes.len());
    for stroke in strokes {
        feed(&stroke.color);
        feed(&stroke.width.to_bits().to_le_bytes());
    }
    feed_stroke_reach(
        feed,
        *stroke_reach,
        strokes.iter().map(|stroke| stroke.width),
    );
    if *split_background {
        feed(&[0xfd]);
    }
    if let Some(background) = background {
        feed(&[0xfb]);
        feed(&background.color);
        feed_box_shape(feed, background);
    }
    // The default policy feeds nothing, so keys of requests that never set it stay as they were.
    match emoji_policy {
        alpha2_media::EmojiPolicy::Color => {}
        alpha2_media::EmojiPolicy::Monochrome => feed(&[0xf9, 1]),
        alpha2_media::EmojiPolicy::Replace => feed(&[0xf9, 2]),
    }
    if *synthesize_bold {
        feed(&[0xe5]);
    }
    feed_embolden(feed, *embolden);
    if let Some(clamp) = clamp {
        feed(&[0xfc]);
        feed(&clamp.max_lines.unwrap_or(0).to_le_bytes());
        feed(&clamp.max_height.to_bits().to_le_bytes());
        feed(clamp.ellipsis.as_deref().unwrap_or_default().as_bytes());
        feed(&[0xff, u8::from(clamp.ellipsis.is_some())]);
    }
    feed_spans(feed, spans);
    if *advance_headroom > 1.0 {
        feed(&[0xf8]);
        feed(&advance_headroom.to_bits().to_le_bytes());
    }
    feed_motion(feed, *animator_grouping, *animator_pivot);
    feed_separate(feed, *separate_characters);
    feed(&[0xe7]);
    feed(&picture_pixels.to_le_bytes());
    if let Some(highlight) = highlight {
        feed(&[0xee]);
        feed(&highlight.look.color);
        feed_box_shape(feed, &highlight.look);
        feed_count(feed, highlight.steps.len());
        for (bytes, progress) in &highlight.steps {
            feed(&bytes.start.to_le_bytes());
            feed(&bytes.end.to_le_bytes());
            feed(&progress.to_bits().to_le_bytes());
        }
    }
}

fn feed_stroke_reach(feed: &mut impl FnMut(&[u8]), reach: f32, widths: impl Iterator<Item = f32>) {
    if reach > widths.sum() {
        feed(&[0xe7]);
        feed(&reach.to_bits().to_le_bytes());
    }
}

fn feed_embolden(feed: &mut impl FnMut(&[u8]), embolden: f32) {
    if embolden != 0.0 {
        feed(&[0xe6]);
        feed(&embolden.to_bits().to_le_bytes());
    }
}

/// Feeds a grouping and pivot other than the default's.
fn feed_motion(
    feed: &mut impl FnMut(&[u8]),
    grouping: alpha2_text::ClusterGrouping,
    pivot: [f32; 2],
) {
    if grouping != alpha2_text::ClusterGrouping::Character
        || pivot.map(f32::to_bits) != [0.5_f32.to_bits(); 2]
    {
        feed(&[0xf7]);
        feed(&[grouping as u8]);
        for value in pivot {
            feed(&value.to_bits().to_le_bytes());
        }
    }
}

/// The grouping of `grouping` in the text host's terms.
#[must_use]
pub const fn cluster_grouping(
    grouping: alpha2_model::AnimatorGrouping,
) -> alpha2_text::ClusterGrouping {
    match grouping {
        alpha2_model::AnimatorGrouping::Character => alpha2_text::ClusterGrouping::Character,
        alpha2_model::AnimatorGrouping::Word => alpha2_text::ClusterGrouping::Word,
        alpha2_model::AnimatorGrouping::Line => alpha2_text::ClusterGrouping::Line,
        alpha2_model::AnimatorGrouping::All => alpha2_text::ClusterGrouping::All,
    }
}

fn feed_shaped_spans(feed: &mut impl FnMut(&[u8]), spans: &[alpha2_text::TextSpan]) {
    if spans.is_empty() {
        return;
    }
    feed(&[0xf8]);
    feed(&spans.len().to_le_bytes());
    for span in spans {
        let alpha2_text::TextSpan {
            bytes,
            font_family,
            font_weight,
            synthesize_bold,
            font_style,
            font_size,
            letter_spacing,
            fill: _,
            strokes: _,
            background_color: _,
            background: _,
            caster: _,
            underline: _,
            line_through: _,
        } = span;
        feed(&bytes.start.to_le_bytes());
        feed(&bytes.end.to_le_bytes());
        feed(font_family.as_deref().unwrap_or_default().as_bytes());
        feed(&[0xff, u8::from(font_family.is_some())]);
        feed(&font_weight.to_le_bytes());
        feed(&[u8::from(*synthesize_bold), *font_style as u8]);
        feed(&font_size.to_bits().to_le_bytes());
        feed(&letter_spacing.to_bits().to_le_bytes());
    }
}

fn feed_spans(feed: &mut impl FnMut(&[u8]), spans: &[alpha2_text::TextSpan]) {
    if spans.is_empty() {
        return;
    }
    feed(&[0xf8]);
    feed(&spans.len().to_le_bytes());
    for span in spans {
        let alpha2_text::TextSpan {
            bytes,
            font_family,
            font_weight,
            synthesize_bold,
            font_style,
            font_size,
            letter_spacing,
            fill,
            strokes,
            background_color,
            background,
            caster,
            underline,
            line_through,
        } = span;
        feed(&bytes.start.to_le_bytes());
        feed(&bytes.end.to_le_bytes());
        feed(font_family.as_deref().unwrap_or_default().as_bytes());
        feed(&[0xff, u8::from(font_family.is_some())]);
        feed(&font_weight.to_le_bytes());
        feed(&[*font_style as u8]);
        feed(&font_size.to_bits().to_le_bytes());
        feed(&letter_spacing.to_bits().to_le_bytes());
        match fill {
            TextFill::Solid(color) => feed(color),
            TextFill::Gradient(gradient) => feed_text_gradient(feed, gradient),
        }
        feed_count(feed, strokes.len());
        for stroke in strokes {
            feed(&stroke.color);
            feed(&stroke.width.to_bits().to_le_bytes());
        }
        match background_color {
            Some(color) => {
                feed(&[1]);
                feed(color);
            }
            None => feed(&[0]),
        }
        feed(&[u8::from(*underline), u8::from(*line_through)]);
        if *synthesize_bold {
            feed(&[0xe5]);
        }
        if let Some(background) = background {
            feed(&[0xec]);
            feed(&background.color);
            feed_box_shape(feed, background);
        }
        if *caster != 0 {
            feed(&[0xeb, *caster]);
        }
    }
}

fn feed_run_shadows(feed: &mut impl FnMut(&[u8]), lists: &[Vec<ShadowPixels>]) {
    if lists.is_empty() {
        return;
    }
    feed(&[0xea]);
    feed_count(feed, lists.len());
    for list in lists {
        feed_count(feed, list.len());
        for shadow in list {
            for value in [shadow.offset[0], shadow.offset[1], shadow.sigma] {
                feed(&value.to_bits().to_le_bytes());
            }
            for value in shadow.color {
                feed(&value.to_bits().to_le_bytes());
            }
        }
    }
}

/// Feeds a box's padding (one side alone when all four are the same, as the single padding
/// keyed before), radius and border, the last two only when set.
fn feed_box_shape(feed: &mut impl FnMut(&[u8]), background: &alpha2_text::TextBackground) {
    let padding = background.padding;
    let [top, right, bottom, left] = padding.map(f32::to_bits);
    if top == right && top == bottom && top == left {
        feed(&padding[0].to_bits().to_le_bytes());
    } else {
        feed(&[0xf7]);
        for side in padding {
            feed(&side.to_bits().to_le_bytes());
        }
    }
    if background.radius != 0.0 {
        feed(&[0xf6]);
        feed(&background.radius.to_bits().to_le_bytes());
    }
    if let Some(border) = &background.border {
        feed(&[0xf5]);
        feed(&border.width.to_bits().to_le_bytes());
        feed(&border.color);
        if let Some(dash) = &border.dash {
            feed_count(feed, dash.pattern.len());
            for entry in &dash.pattern {
                feed(&entry.to_bits().to_le_bytes());
            }
            feed(&dash.offset.to_bits().to_le_bytes());
        }
    }
    if let Some(gradient) = &background.gradient {
        feed(&[0xe4]);
        feed_text_gradient(feed, gradient);
    }
    if background.offset.iter().any(|axis| *axis != 0.0) {
        feed(&[0xe3]);
        for axis in background.offset {
            feed(&axis.to_bits().to_le_bytes());
        }
    }
    if background.bleeds() {
        let mask = background
            .bleed
            .iter()
            .enumerate()
            .fold(0_u8, |mask, (edge, bleeds)| {
                mask | (u8::from(*bleeds) << edge)
            });
        feed(&[0xe1, mask]);
    }
    if background.follow == alpha2_text::BoxFollow::Units {
        feed(&[0xe0]);
    }
    if background.min_size.iter().any(|side| *side != 0.0) {
        feed(&[0xe2]);
        for side in background.min_size {
            feed(&side.to_bits().to_le_bytes());
        }
    }
}

/// A list's length as one byte. A list of one feeds the same byte the single optional value
/// it replaced fed, which keeps existing keys stable.
#[allow(clippy::cast_possible_truncation)]
fn feed_count(feed: &mut impl FnMut(&[u8]), count: usize) {
    feed(&[count.min(255) as u8]);
}

fn feed_text_gradient(feed: &mut impl FnMut(&[u8]), gradient: &TextGradient) {
    // A tag no color's first byte can be mistaken for: a solid fill feeds four bytes only.
    feed(&[0xfe]);
    let points: &[f32] = match &gradient.kind {
        TextGradientKind::Linear { start, end } => &[0.0, start[0], start[1], end[0], end[1]],
        TextGradientKind::Radial { center, radius } => &[1.0, center[0], center[1], *radius],
        TextGradientKind::Conic { center, angle } => &[2.0, center[0], center[1], *angle],
    };
    for value in points {
        feed(&value.to_bits().to_le_bytes());
    }
    feed(&[gradient.spread as u8]);
    feed_count(feed, gradient.stops.len());
    for stop in &gradient.stops {
        feed(&stop.offset.to_bits().to_le_bytes());
        for value in stop.color {
            feed(&value.to_bits().to_le_bytes());
        }
    }
}

/// A paint's identity for a text key: a solid color as its bytes, a gradient by every field.
fn feed_paint(feed: &mut impl FnMut(&[u8]), paint: &Paint) {
    match paint {
        Paint::Solid { color } => feed(&rgba8(*color)),
        gradient => feed_text_gradient(feed, &text_gradient(gradient)),
    }
}

/// A text style's strokes and shadows for a text key. One stroke feeds what an outline fed,
/// and no shadows feed nothing.
fn feed_look(
    feed: &mut impl FnMut(&[u8]),
    strokes: &[TextStroke],
    stroke_reach: f32,
    shadows: &[TextShadow],
) {
    feed_count(feed, strokes.len());
    for stroke in strokes {
        feed(&rgba8(*stroke.color.get()));
        feed(&stroke.width.get().to_bits().to_le_bytes());
    }
    let widths = strokes.iter().map(|stroke| *stroke.width.get());
    feed_stroke_reach(feed, stroke_reach, widths);
    if !shadows.is_empty() {
        feed(&[0xfd]);
        feed_count(feed, shadows.len());
        for shadow in shadows {
            feed(&rgba8(*shadow.color.get()));
            let offset = shadow.offset.get();
            for value in [offset.x, offset.y, *shadow.blur.get()] {
                feed(&value.to_bits().to_le_bytes());
            }
        }
    }
}

fn feed_runs(feed: &mut impl FnMut(&[u8]), text: &TextAt<'_>, style: &TextStyle) {
    if text.content.has_run_styles() {
        feed_spans(feed, &text_spans(text, style, 1.0));
        feed_run_shadows(feed, &run_casters(text, style, 1.0).1);
    }
    let generated = generated_bytes(&text.content);
    if generated > 0 {
        feed(&[0xe4]);
        feed(&generated.to_le_bytes());
    }
}

fn generated_bytes(content: &alpha2_model::TextContent) -> usize {
    content
        .runs()
        .iter()
        .filter(|run| run.generated)
        .map(|run| run.text.len())
        .sum()
}

/// A text's identity at a render size: the text, its runs' styles and sampled scales, its style
/// and the size, hashed with FNV-1a. A text without run styles keys as its plain string. Never
/// zero.
#[must_use]
pub fn text_key(text: &TextAt<'_>, style: &TextStyle, size: PictureSize) -> u64 {
    let reach = stroke_reach(style, 1.0);
    let style = &*alpha2_eval::sample_text_style(style, text.time);
    // No `..`: a new field must decide whether it is part of the key.
    let TextStyle {
        font_family,
        font_size,
        fill,
        line_height,
        letter_spacing,
        font_weight,
        font_synthesis_weight,
        embolden,
        font_style,
        underline,
        line_through,
        align,
        max_width,
        max_height,
        font_size_fit,
        line_clamp,
        position,
        anchor,
        strokes,
        shadows,
        background,
        highlight,
        // `animated_text_key` adds the sampled animators.
        animators: _,
        animator_grouping,
        animator_pivot,
    } = style;
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(text.content.text().as_bytes());
    feed(&[0xff]);
    // Family names cannot hold 0xff (they are UTF-8), so the text and family stay apart.
    feed(font_family.as_deref().unwrap_or_default().as_bytes());
    feed(&[0xff, u8::from(font_family.is_some())]);
    for value in [
        *font_size,
        *line_height,
        *letter_spacing,
        *max_width,
        position.x,
        position.y,
        anchor.x,
        anchor.y,
    ] {
        feed(&value.to_bits().to_le_bytes());
    }
    feed(&font_weight.to_le_bytes());
    feed_paint(&mut feed, fill.get());
    feed(&[match align {
        TextAlign::Start => 0,
        TextAlign::Center => 1,
        TextAlign::End => 2,
    }]);
    feed_look(&mut feed, strokes, reach, shadows);
    match background {
        Some(background) => {
            let unit = text_background(background, 1.0);
            feed(&[1]);
            feed(&unit.color);
            feed_box_shape(&mut feed, &unit);
        }
        None => feed(&[0]),
    }
    // Only fields that are set are fed.
    feed_fit(&mut feed, *max_height, *font_size_fit, line_clamp.as_ref());
    if !font_style.is_normal() {
        feed(&[0xf3, *font_style as u8]);
    }
    if !font_synthesis_weight.is_none() {
        feed(&[0xe5]);
    }
    feed_embolden(&mut feed, *embolden);
    if *underline || *line_through {
        feed(&[0xf4, u8::from(*underline), u8::from(*line_through)]);
    }
    feed_runs(&mut feed, text, style);
    if let Some(highlight) = highlight {
        feed_highlight(&mut feed, highlight, text.content.runs());
    }
    let headroom = advance_headroom(text, style);
    if headroom > 1.0 {
        feed(&[0xf8]);
        feed(&headroom.to_bits().to_le_bytes());
    }
    feed_motion(
        &mut feed,
        cluster_grouping(*animator_grouping),
        [animator_pivot.x, animator_pivot.y],
    );
    feed_separate(&mut feed, alpha2_eval::counts_characters(&style.animators));
    feed(&size.width().to_le_bytes());
    feed(&size.height().to_le_bytes());
    hash.max(1)
}

/// The height in pixels of the box of `text` in `style` on a picture of `size`, with the room its
/// background, highlight and strokes take: the box whose anchor lies at the style's position.
///
/// # Errors
/// As [`measure_text`].
#[expect(clippy::cast_precision_loss, reason = "pixels of a picture")]
pub fn text_height(
    rasterizer: &TextRasterizer,
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
) -> Result<f32, TextRasterError> {
    let measure = place(rasterizer, text, style, size)?.measure;
    Ok((measure.box_height + 2 * measure.decoration_margin[1]) as f32)
}

/// Where `text` in `style` lies on a canvas of `size`, laid out with `rasterizer`'s fonts and
/// placed exactly as a frame places it, without drawing it.
///
/// Measured at the frame's render size it agrees with that frame to the pixel; at another
/// size lines can break elsewhere.
///
/// # Errors
/// Returns the text host's refusal: no fonts, or a style out of range.
pub fn measure_text(
    rasterizer: &TextRasterizer,
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
) -> Result<TextBounds, TextRasterError> {
    let placed = place(rasterizer, text, style, size)?;
    let shaped = rasterizer.shape(&placed.request)?;
    let boxed = style_lines(&shaped, style, size, &placed.request);
    let measure = &placed.measure;
    let height = placed.canvas[1];
    Ok(TextBounds {
        layout: placed.layout,
        content: placed.rect(measure.content),
        ink: measure.ink.map(|ink| placed.rect(ink)),
        line_count: measure.line_count,
        baselines: Baselines {
            first: (placed.origin[1] + measure.first_baseline) / height,
            last: (placed.origin[1] + measure.last_baseline) / height,
        },
        font_size: placed.font_size,
        truncated: measure.truncated,
        overflow: boxed.overflow,
        advance_headroom: placed.request.advance_headroom,
    })
}

/// A text's request at its fitted size, its measure, and where its layout box lies.
pub(crate) struct Placed {
    pub(crate) request: TextRasterRequest,
    pub(crate) measure: alpha2_text::TextMeasure,
    /// The layout box's top-left corner on the canvas, in pixels.
    pub(crate) origin: [f32; 2],
    pub(crate) canvas: [f32; 2],
    pub(crate) layout: CanvasRect,
    pub(crate) font_size: f32,
}

impl Placed {
    /// A rectangle of the layout box, in pixels, on the canvas in fractions.
    pub(crate) fn rect(&self, [left, top, right, bottom]: [f32; 4]) -> CanvasRect {
        CanvasRect {
            left: (self.origin[0] + left) / self.canvas[0],
            top: (self.origin[1] + top) / self.canvas[1],
            right: (self.origin[0] + right) / self.canvas[0],
            bottom: (self.origin[1] + bottom) / self.canvas[1],
        }
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "picture sides are far below 2^24"
)]
pub(crate) fn place(
    rasterizer: &TextRasterizer,
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
) -> Result<Placed, TextRasterError> {
    let fitted = fit_text(text, style, size, |request| {
        rasterizer.shape(request).map(std::sync::Arc::new)
    })?;
    let request = text_request_at(
        text,
        style,
        size,
        text_key(text, style, size),
        fitted.font_pixels,
    );
    let measure = rasterizer.measure(&request)?;
    let (width, height) = (size.width() as f32, size.height() as f32);
    let [margin_x, margin_y] = measure.decoration_margin.map(|margin| margin as f32);
    let (box_width, box_height) = (measure.box_width as f32, measure.box_height as f32);
    // The layout box's top-left corner on the canvas. The anchor of the decorated box lies at the
    // position, as `text_placement` places the texture.
    let origin = [
        style.position.x * width - style.anchor.x * (box_width + 2.0 * margin_x) + margin_x,
        style.position.y * height - style.anchor.y * (box_height + 2.0 * margin_y) + margin_y,
    ];
    let mut placed = Placed {
        request,
        measure,
        origin,
        canvas: [width, height],
        layout: CanvasRect {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        },
        font_size: fitted.font_size,
    };
    placed.layout = placed.rect([
        -margin_x,
        -margin_y,
        box_width + margin_x,
        box_height + margin_y,
    ]);
    Ok(placed)
}

/// The height in pixels of `style`'s box on a picture of `size`, zero for none.
#[allow(clippy::cast_precision_loss)]
fn box_height(style: &TextStyle, size: PictureSize) -> f32 {
    style
        .max_height
        .map_or(0.0, |height| height * size.height() as f32)
}

/// How `shaped`, shaped for `request`, lies in `style`'s box.
fn style_lines(
    shaped: &ShapedText,
    style: &TextStyle,
    size: PictureSize,
    request: &TextRasterRequest,
) -> crate::fit::BoxedLines {
    crate::fit::boxed_lines(
        shaped,
        request.wrap_width(),
        box_height(style, size),
        style.line_clamp.as_ref().and_then(|clamp| clamp.max_lines),
        style.line_clamp.is_some(),
    )
}

/// The font size `text` in `style` draws at on a picture of `size`: the largest its
/// `font_size_fit` allows at which the text fits its box, with lines from `shape`.
///
/// The box is the wrapping width by `max_height`, and `line_clamp.max_lines` also bounds it.
/// Without a fit it is the style's own size and `shape` is not called.
///
/// # Errors
/// Returns the first refusal of `shape`.
pub fn fit_text<S: std::ops::Deref<Target = ShapedText>>(
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
    mut shape: impl FnMut(&TextRasterRequest) -> Result<S, TextRasterError>,
) -> Result<crate::FittedSize, TextRasterError> {
    crate::fit::fit_font_size(
        style.font_size,
        style.font_size_fit,
        size.unit(),
        |pixels| {
            let request = text_request_at(text, style, size, 1, pixels);
            let shaped = shape(&request)?;
            Ok(style_lines(&shaped, style, size, &request).fits)
        },
    )
}

/// A straight, sRGB-encoded color as bytes.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn rgba8(color: Rgba) -> [u8; 4] {
    [color.red, color.green, color.blue, color.alpha]
        .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// The text host request for `text` in `style` on a picture of `size`, with content version
/// `key`. Sizes are scaled from canvas fractions to pixels.
#[must_use]
pub fn text_request(
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
    key: u64,
) -> TextRasterRequest {
    text_request_at(text, style, size, key, font_pixels(style, size))
}

/// [`text_request`] at a font size of `font_size` pixels, such as [`fit_text`] finds.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn text_request_at(
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
    key: u64,
    font_size: f32,
) -> TextRasterRequest {
    let stroke_reach = stroke_reach(style, font_size);
    let style = &*alpha2_eval::sample_text_style(style, text.time);
    let spans = text_spans(text, style, font_size);
    TextRasterRequest {
        text: text.content.text().into_owned(),
        font_size,
        max_width: (style.max_width * size.width() as f32).max(1.0),
        line_height: style.line_height,
        align: match style.align {
            TextAlign::Start => alpha2_media::TextAlign::Start,
            TextAlign::Center => alpha2_media::TextAlign::Center,
            TextAlign::End => alpha2_media::TextAlign::End,
        },
        fill: text_fill(style.fill.get()),
        emoji_policy: EmojiPolicy::Color,
        content_version: key,
        strokes: stroke_pixels(&style.strokes, font_size),
        stroke_reach,
        split_background: (!style.shadows.is_empty() || spans.iter().any(|span| span.caster != 0))
            && (style.background.is_some()
                || style.highlight.is_some()
                || spans
                    .iter()
                    .any(|span| span.background_color.is_some() || span.background.is_some())),
        background: style
            .background
            .as_ref()
            .map(|background| text_background(background, font_size)),
        font_family: style.font_family.clone(),
        letter_spacing: style.letter_spacing * font_size,
        font_weight: style.font_weight,
        synthesize_bold: !style.font_synthesis_weight.is_none(),
        embolden: style.embolden,
        clamp: style
            .line_clamp
            .as_ref()
            .map(|clamp| crate::fit::text_clamp(clamp, box_height(style, size))),
        spans,
        advance_headroom: advance_headroom(text, style),
        animator_grouping: cluster_grouping(style.animator_grouping),
        animator_pivot: [style.animator_pivot.x, style.animator_pivot.y],
        separate_characters: alpha2_eval::counts_characters(&style.animators),
        picture_pixels: size.pixels(),
        highlight: style
            .highlight
            .as_ref()
            .filter(|_| has_timed_run(text.content.runs()))
            .map(|highlight| alpha2_text::TextHighlightRequest {
                look: highlight_look(highlight, font_size),
                steps: crate::text_animation::highlight_steps(
                    text.content.runs(),
                    text.time,
                    highlight,
                ),
            }),
    }
}

fn stroke_reach(style: &TextStyle, font_size: f32) -> f32 {
    alpha2_eval::widest_strokes(&style.strokes)
        .iter()
        .map(|width| width * font_size)
        .sum()
}

/// Feeds a style's box height, fit and clamp, each only when set.
fn feed_fit(
    feed: &mut impl FnMut(&[u8]),
    max_height: Option<f32>,
    font_size_fit: Option<alpha2_model::FontSizeFit>,
    line_clamp: Option<&alpha2_model::LineClamp>,
) {
    if let Some(height) = max_height {
        feed(&[0xf0]);
        feed(&height.to_bits().to_le_bytes());
    }
    if let Some(fit) = font_size_fit {
        feed(&[0xf1]);
        feed(&fit.min.to_bits().to_le_bytes());
        feed(&fit.max.unwrap_or(-1.0).to_bits().to_le_bytes());
    }
    if let Some(clamp) = line_clamp {
        feed(&[0xf2]);
        feed(&clamp.max_lines.unwrap_or(0).to_le_bytes());
        feed(clamp.block_ellipsis.text().unwrap_or_default().as_bytes());
        feed(&[0xff, u8::from(clamp.block_ellipsis.text().is_some())]);
    }
}

/// Feeds `highlight`'s look at a one-pixel font and its timing.
fn feed_highlight(
    feed: &mut impl FnMut(&[u8]),
    highlight: &alpha2_model::TextHighlight,
    runs: &[alpha2_model::TextRun],
) {
    let unit = highlight_look(highlight, 1.0);
    feed(&[0xee]);
    feed(&unit.color);
    feed_box_shape(feed, &unit);
    feed(&highlight.transition.ticks().to_le_bytes());
    match highlight.easing {
        alpha2_model::Easing::Linear => feed(&[0]),
        alpha2_model::Easing::CubicBezier(curve) => {
            feed(&[1]);
            for value in [curve.x1, curve.y1, curve.x2, curve.y2] {
                feed(&value.to_bits().to_le_bytes());
            }
        }
        alpha2_model::Easing::Steps(steps) => {
            feed(&[2, steps.position as u8]);
            feed(&steps.count.to_le_bytes());
        }
        alpha2_model::Easing::Points { ref points } => {
            feed(&[3]);
            feed(&(points.len() as u64).to_le_bytes());
            for point in points {
                feed(&point.x.to_bits().to_le_bytes());
                feed(&point.y.to_bits().to_le_bytes());
            }
        }
    }
    feed(&[highlight.gap as u8, u8::from(has_timed_run(runs))]);
}

fn has_timed_run(runs: &[alpha2_model::TextRun]) -> bool {
    runs.iter().any(|run| run.time.is_some())
}

/// `highlight`'s box look in pixels of a `font_size`-pixel font, as [`text_background`] sizes a
/// background.
#[must_use]
pub fn highlight_look(
    highlight: &alpha2_model::TextHighlight,
    font_size: f32,
) -> alpha2_text::TextBackground {
    text_background(
        &alpha2_model::TextBackground {
            color: highlight.color.clone().into(),
            padding: highlight.padding.into(),
            radius: highlight.radius.into(),
            border: highlight.border.clone(),
            ..alpha2_model::TextBackground::padded(alpha2_model::Rgba::new(0.0, 0.0, 0.0, 0.0), 0.0)
        },
        font_size,
    )
}

/// The most `style`'s animators can widen an advance of `text` ([`alpha2_eval::advance_headroom`]).
#[must_use]
pub fn advance_headroom(text: &TextAt<'_>, style: &TextStyle) -> f32 {
    if style.animators.is_empty() {
        1.0
    } else {
        alpha2_eval::advance_headroom(&style.animators, text.content.runs())
    }
}

/// `background` in pixels of a `font_size`-pixel font.
#[must_use]
pub fn text_background(
    background: &alpha2_model::TextBackground,
    font_size: f32,
) -> alpha2_text::TextBackground {
    let (color, gradient) = match background.color.get() {
        Paint::Solid { color } => (rgba8(*color), None),
        gradient => ([0; 4], Some(text_gradient(gradient))),
    };
    let offset = background.offset.get();
    alpha2_text::TextBackground {
        color,
        gradient,
        offset: [offset.x, offset.y].map(|axis| axis * font_size),
        min_size: [background.min_size.x, background.min_size.y]
            .map(|side| (side * font_size).max(0.0)),
        padding: background
            .padding
            .get()
            .sides()
            .map(|side| (side * font_size).max(0.0)),
        radius: background.radius.get() * font_size,
        border: background
            .border
            .as_ref()
            .map(|border| alpha2_text::TextBoxBorder {
                width: border.width.get() * font_size,
                color: rgba8(*border.color.get()),
                dash: border.dash.as_ref().map(|dash| alpha2_text::TextBoxDash {
                    pattern: dash.pattern.iter().map(|entry| entry * font_size).collect(),
                    offset: dash.offset * font_size,
                }),
            }),
        extent: match background.extent {
            alpha2_model::TextBoxExtent::Line => alpha2_text::BoxExtent::Line,
            alpha2_model::TextBoxExtent::Revealed => alpha2_text::BoxExtent::Revealed,
            alpha2_model::TextBoxExtent::Block => alpha2_text::BoxExtent::Block,
        },
        bleed: {
            let bleed = background.bleed;
            [bleed.top, bleed.right, bleed.bottom, bleed.left]
        },
        follow: match background.follow {
            alpha2_model::TextBoxFollow::Layout => alpha2_text::BoxFollow::Layout,
            alpha2_model::TextBoxFollow::Units => alpha2_text::BoxFollow::Units,
        },
    }
}

/// A paint as the text host's fill: a color as bytes, or a gradient over the layout box with
/// the same stops and the conic angle in radians.
#[must_use]
pub fn text_fill(paint: &Paint) -> TextFill {
    match paint {
        Paint::Solid { color } => TextFill::Solid(rgba8(*color)),
        gradient => TextFill::Gradient(text_gradient(gradient)),
    }
}

fn text_gradient(paint: &Paint) -> TextGradient {
    let pair = |value: alpha2_model::Vec2| [value.x, value.y];
    let stops = |stops: &[alpha2_model::GradientStop]| {
        stops
            .iter()
            .map(|stop| TextGradientStop {
                offset: stop.offset,
                color: [
                    stop.color.red,
                    stop.color.green,
                    stop.color.blue,
                    stop.color.alpha,
                ],
            })
            .collect()
    };
    let spread = |spread: Spread| match spread {
        Spread::Pad => TextSpread::Pad,
        Spread::Repeat => TextSpread::Repeat,
        Spread::Reflect => TextSpread::Reflect,
    };
    match paint {
        // A solid paint is a gradient of one color, for a caller that needs the gradient form.
        Paint::Solid { color } => TextGradient {
            kind: TextGradientKind::Linear {
                start: [0.0, 0.0],
                end: [1.0, 0.0],
            },
            stops: stops(&[
                alpha2_model::GradientStop {
                    offset: 0.0,
                    color: *color,
                },
                alpha2_model::GradientStop {
                    offset: 1.0,
                    color: *color,
                },
            ]),
            spread: TextSpread::Pad,
        },
        Paint::LinearGradient {
            start,
            end,
            stops: list,
            spread: mode,
        } => TextGradient {
            kind: TextGradientKind::Linear {
                start: pair(*start),
                end: pair(*end),
            },
            stops: stops(list),
            spread: spread(*mode),
        },
        Paint::RadialGradient {
            center,
            radius,
            stops: list,
            spread: mode,
        } => TextGradient {
            kind: TextGradientKind::Radial {
                center: pair(*center),
                radius: *radius,
            },
            stops: stops(list),
            spread: spread(*mode),
        },
        Paint::ConicGradient {
            center,
            angle_degrees,
            stops: list,
        } => TextGradient {
            kind: TextGradientKind::Conic {
                center: pair(*center),
                angle: angle_degrees.to_radians(),
            },
            stops: stops(list),
            spread: TextSpread::Pad,
        },
    }
}

/// `strokes` in pixels of a `font_size`-pixel font (widths are fractions of the font size).
/// Each is at least the smallest positive width.
#[must_use]
pub fn stroke_pixels(strokes: &[TextStroke], font_size: f32) -> Vec<alpha2_text::TextStroke> {
    strokes
        .iter()
        .map(|stroke| alpha2_text::TextStroke {
            color: rgba8(*stroke.color.get()),
            width: (stroke.width.get() * font_size).max(f32::MIN_POSITIVE),
        })
        .collect()
}

/// What the engine draws for one text: the raster, and the shadows composited under its
/// glyphs.
#[derive(Clone, Debug, PartialEq)]
pub struct TextDraw {
    /// The raster request.
    pub request: TextRasterRequest,
    /// The shadows, first on top, cast by the request's first caster plane: all its glyphs when
    /// `run_shadows` is empty.
    pub shadows: Vec<ShadowPixels>,
    /// The shadows of each caster plane past the first
    /// ([`alpha2_text::TextRasterResult::casters`]), in plane order, each first on top.
    pub run_shadows: Vec<Vec<ShadowPixels>>,
    /// The text's animators at its time, for a text that has them.
    pub animation: Option<TextAnimation>,
}

/// A text's animators sampled at one time, with what they select from.
#[derive(Clone, Debug, PartialEq)]
pub struct TextAnimation {
    /// The animators, in order.
    pub animators: Vec<alpha2_eval::SampledAnimator>,
    /// The text's runs, none for a plain string.
    pub runs: Vec<alpha2_model::TextRun>,
    /// The time Timing selectors compare run times with.
    pub time: alpha2_time::MediaTime,
}

impl TextDraw {
    /// Each cluster's state and the states' hash
    /// ([`crate::text_animation::cluster_states`]), `None` without animators. `layout` is the
    /// request's ([`TextRasterizer::layout`]).
    #[must_use]
    pub fn states(
        &self,
        layout: &alpha2_text::TextLayout,
    ) -> Option<(Vec<alpha2_text::ClusterState>, u64)> {
        let animation = self.animation.as_ref()?;
        Some(crate::text_animation::cluster_states(
            layout,
            &animation.runs,
            &animation.animators,
            animation.time,
            self.request.font_size,
        ))
    }
}

/// [`text_key`] for `content` in `style` shown `time` after its holder started. Without
/// animators this is the static key; otherwise the runs and what the animators sample are mixed
/// in, so two moments share a key when nothing of the text moves between them. Never zero.
#[must_use]
pub fn animated_text_key(
    content: &alpha2_model::TextContent,
    style: &TextStyle,
    size: PictureSize,
    time: alpha2_time::MediaTime,
) -> u64 {
    let key = text_key(&TextAt::new(content, time), style, size);
    if style.animators.is_empty() && style.highlight.is_none() {
        return key;
    }
    let mut hash = key;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    if let Some(highlight) = &style.highlight {
        let steps = crate::text_animation::highlight_steps(content.runs(), time, highlight);
        feed(&[0xee]);
        feed_count(&mut feed, steps.len());
        for (bytes, progress) in &steps {
            feed(&bytes.start.to_le_bytes());
            feed(&bytes.end.to_le_bytes());
            feed(&progress.to_bits().to_le_bytes());
        }
    }
    if style.animators.is_empty() {
        return hash.max(1);
    }
    feed(&[0xfa]);
    let mut stable = alpha2_geometry::StableHash::new();
    alpha2_eval::hash_sampled_animators(
        &mut stable,
        &alpha2_eval::sample_text_animators(&style.animators, time),
    );
    feed(&stable.finish().to_le_bytes());
    for run in content.runs() {
        feed(&run.text.len().to_le_bytes());
        for class in &run.class {
            feed(class.as_bytes());
            feed(&[0xff]);
        }
        if let Some(span) = run.time {
            feed(&span.start.ticks().to_le_bytes());
            feed(&span.end.ticks().to_le_bytes());
        }
        feed(&[0xfe]);
    }
    if let Some(time) = crate::text_animation::timing_moment(content.runs(), &style.animators, time)
    {
        feed(&time.ticks().to_le_bytes());
    }
    hash.max(1)
}

/// The [`TextDraw`] of `text` in `style` on a picture of `size` at a font size of
/// `font_size` pixels ([`fit_text`]), with content version `key`.
#[must_use]
pub fn text_draw(
    text: &TextAt<'_>,
    style: &TextStyle,
    size: PictureSize,
    key: u64,
    font_size: f32,
) -> TextDraw {
    let request = text_request_at(text, style, size, key, font_size);
    let shadows = shadow_pixels(
        &alpha2_eval::sample_shadows(&style.shadows, text.time),
        request.font_size,
    );
    let run_shadows = run_shadows(text, style, request.font_size);
    TextDraw {
        request,
        shadows,
        run_shadows,
        animation: None,
    }
}

/// A text shadow in pixels of the picture its text is placed on.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ShadowPixels {
    /// Offset in pixels, +x right, +y down.
    pub offset: [f32; 2],
    /// The Gaussian's standard deviation in pixels: half the blur radius.
    pub sigma: f32,
    /// Straight, sRGB-encoded RGBA in `0..=1`.
    pub color: [f32; 4],
}

impl ShadowPixels {
    /// This shadow on a picture `scale` times as large.
    #[must_use]
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            offset: self.offset.map(|axis| axis * scale),
            sigma: self.sigma * scale,
            ..self
        }
    }
}

/// `shadows` in pixels of a `font_size`-pixel font (lengths are fractions of the font size),
/// first on top.
#[must_use]
pub fn shadow_pixels(shadows: &[TextShadow], font_size: f32) -> Vec<ShadowPixels> {
    shadows
        .iter()
        .map(|shadow| {
            let (offset, color) = (shadow.offset.get(), shadow.color.get());
            ShadowPixels {
                offset: [offset.x * font_size, offset.y * font_size],
                sigma: shadow.blur.get() * font_size * 0.5,
                color: [color.red, color.green, color.blue, color.alpha],
            }
        })
        .collect()
}

/// The pixel font size `style` sets on a picture of `size`, before any fit, as
/// [`text_request`] sets it.
#[must_use]
pub fn font_pixels(style: &TextStyle, size: PictureSize) -> f32 {
    crate::fit::pixels(style.font_size, size.unit())
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
