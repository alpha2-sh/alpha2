//! Text style values sampled at a time.

use std::borrow::Cow;

use alpha2_model::{
    Animated, MAX_TEXT_BORDER_WIDTH, MAX_TEXT_BOX_OFFSET, MAX_TEXT_PADDING, MAX_TEXT_SHADOW_BLUR,
    MAX_TEXT_SHADOW_OFFSET, MAX_TEXT_STROKE_EXTENT, Paint, Rgba, Styled, TextBackground,
    TextBoxBorder, TextInsets, TextShadow, TextStroke, TextStyle, Vec2,
};
use alpha2_time::MediaTime;

use crate::SampleContext;
use crate::keyed::{self, Segment};
use crate::text_animation::segment_largest;

/// `style` with every keyframed style value sampled at `time` (the holder's time, as its
/// animators take it), borrowed when none is keyframed.
///
/// Values interpolate as animated values of their type do; one that leaves its range between or
/// past keyframes is clamped to it.
#[must_use]
pub fn sample_text_style(style: &TextStyle, time: MediaTime) -> Cow<'_, TextStyle> {
    if !style.has_keyed_values() {
        return Cow::Borrowed(style);
    }
    let mut sampled = style.clone();
    sampled.fill = Styled::new(sample_styled_paint(&style.fill, time));
    sampled.strokes = sample_strokes(&style.strokes, time);
    sampled.shadows = sample_shadows(&style.shadows, time);
    sampled.background = style
        .background
        .as_ref()
        .map(|background| sample_background(background, time));
    if let Some(highlight) = &mut sampled.highlight {
        highlight.border = highlight
            .border
            .as_ref()
            .map(|border| sample_border(border, time));
    }
    Cow::Owned(sampled)
}

/// A paint style value at `time`.
#[must_use]
pub fn sample_styled_paint(paint: &Styled<Paint>, time: MediaTime) -> Paint {
    match paint.constant() {
        Some(paint) => paint.clone(),
        None => crate::sample_paint(paint.animation(), time),
    }
}

/// `strokes` at `time`, each width at least the smallest positive one and at most
/// [`MAX_TEXT_STROKE_EXTENT`].
#[must_use]
pub fn sample_strokes(strokes: &[TextStroke], time: MediaTime) -> Vec<TextStroke> {
    strokes
        .iter()
        .map(|stroke| {
            if !stroke.varies() {
                return stroke.clone();
            }
            TextStroke::new(
                rgba(&stroke.color, time),
                scalar(&stroke.width, time).clamp(f32::MIN_POSITIVE, MAX_TEXT_STROKE_EXTENT),
            )
        })
        .collect()
}

/// The widest each of `strokes` gets from its first keyframe to its last, in font sizes: an
/// easing that passes a keyframe's value counts, an extrapolation past the ends does not.
#[must_use]
pub fn widest_strokes(strokes: &[TextStroke]) -> Vec<f32> {
    strokes
        .iter()
        .map(|stroke| {
            let Animated::Keyframes { keyframes, .. } = stroke.width.animation() else {
                return *stroke.width.get();
            };
            let widest = keyframes
                .iter()
                .zip(keyframes.iter().skip(1).map(Some).chain([None]))
                .map(|(left, right)| segment_largest(left, right, &|width| *width))
                .fold(f64::NEG_INFINITY, f64::max);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "at most the largest stroke extent"
            )]
            let widest = widest.min(f64::from(MAX_TEXT_STROKE_EXTENT)) as f32;
            widest.max(f32::MIN_POSITIVE)
        })
        .collect()
}

/// `shadows` at `time`, offsets and blurs clamped to their ranges.
#[must_use]
pub fn sample_shadows(shadows: &[TextShadow], time: MediaTime) -> Vec<TextShadow> {
    let offset = |value: f32| value.clamp(-MAX_TEXT_SHADOW_OFFSET, MAX_TEXT_SHADOW_OFFSET);
    shadows
        .iter()
        .map(|shadow| {
            if !shadow.varies() {
                return shadow.clone();
            }
            let at = match shadow.offset.constant() {
                Some(value) => *value,
                None => crate::sample_vec2(shadow.offset.animation(), time, &SampleContext::NONE),
            };
            TextShadow::new(
                rgba(&shadow.color, time),
                Vec2::new(offset(at.x), offset(at.y)),
                scalar(&shadow.blur, time).clamp(0.0, MAX_TEXT_SHADOW_BLUR),
            )
        })
        .collect()
}

/// A text box at `time`, its values clamped to their ranges.
#[must_use]
pub fn sample_background(background: &TextBackground, time: MediaTime) -> TextBackground {
    TextBackground {
        color: Styled::new(sample_styled_paint(&background.color, time)),
        padding: Styled::new(insets(&background.padding, time)),
        radius: Styled::new(scalar(&background.radius, time).clamp(0.0, MAX_TEXT_PADDING)),
        offset: Styled::new(box_offset(&background.offset, time)),
        border: background
            .border
            .as_ref()
            .map(|border| sample_border(border, time)),
        ..background.clone()
    }
}

fn box_offset(offset: &Styled<Vec2>, time: MediaTime) -> Vec2 {
    if let Some(offset) = offset.constant() {
        return *offset;
    }
    let at = crate::sample_vec2(offset.animation(), time, &SampleContext::NONE);
    let axis = |value: f32| value.clamp(-MAX_TEXT_BOX_OFFSET, MAX_TEXT_BOX_OFFSET);
    Vec2::new(axis(at.x), axis(at.y))
}

fn sample_border(border: &TextBoxBorder, time: MediaTime) -> TextBoxBorder {
    TextBoxBorder {
        width: Styled::new(
            scalar(&border.width, time).clamp(f32::MIN_POSITIVE, MAX_TEXT_BORDER_WIDTH),
        ),
        color: Styled::new(rgba(&border.color, time)),
        dash: border.dash.clone(),
    }
}

fn rgba(value: &Styled<Rgba>, time: MediaTime) -> Rgba {
    match value.constant() {
        Some(color) => *color,
        None => crate::sample_rgba(value.animation(), time),
    }
}

fn scalar(value: &Styled<f32>, time: MediaTime) -> f32 {
    match value.constant() {
        Some(value) => *value,
        None => crate::sample_scalar(value.animation(), time, &SampleContext::NONE),
    }
}

fn insets(value: &Styled<TextInsets>, time: MediaTime) -> TextInsets {
    let Animated::Keyframes {
        keyframes,
        before,
        after,
    } = value.animation()
    else {
        return *value.get();
    };
    let [top, right, bottom, left] = match keyed::read(keyframes, *before, *after, time).0.timed() {
        Segment::Between(left, right, amount) => {
            let (from, to) = (left.value.sides(), right.value.sides());
            std::array::from_fn(|side| {
                crate::animation::interpolate_f32(from[side], to[side], amount)
                    .clamp(0.0, MAX_TEXT_PADDING)
            })
        }
        Segment::At(keyframe) => keyframe.value.sides(),
        Segment::Empty => [0.0; 4],
    };
    TextInsets {
        top,
        right,
        bottom,
        left,
    }
}

#[cfg(test)]
#[path = "text_style_tests.rs"]
mod tests;
