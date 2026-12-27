//! Bytes the settings a plan clones hold on the heap.

use std::collections::BTreeMap;

use alpha2_media::SourceId;
use alpha2_model::{
    Animated, AnimatedPoint, BlockEllipsis, ClipEffect, ClipId, CorrectionRef, Dash, DataBinding,
    DataSetId, DataVia, Easing, EffectResourceId, EllipseGeometry, Generator, Interpolation,
    Keyframe, LayoutBorder, LayoutClipPath, LayoutImage, LayoutInset, LayoutNode, LayoutShape,
    LineClamp, MotionPath, NodeId, NodeTimeMap, Paint, Path, PathBinding, PathGeometry,
    PointKeyframe, PolystarGeometry, RectangleGeometry, ShapeGeometry, ShapeItem, ShapeMask,
    ShapeTransform, StrokeItem, Styled, Subpath, TextAnimator, TextAnimatorProperties,
    TextBackground, TextBoxBorder, TextContent, TextDash, TextHighlight, TextReveal, TextRun,
    TextRunStyle, TextSelector, TextShadow, TextStroke, TextStyle, TimeKeyframe, TrackComponent,
    TrackList, TrimItem, VisualProperties,
};

pub(crate) trait HeldBytes {
    fn held(&self) -> usize;
}

macro_rules! copied {
    ($($type:ty),+ $(,)?) => {
        const _: () = {
            const fn holds_nothing<T: Copy>() {}
            $(holds_nothing::<$type>();)+
        };
        $(impl HeldBytes for $type {
            fn held(&self) -> usize {
                0
            }
        })+
    };
}

macro_rules! ids {
    ($($type:ty),+ $(,)?) => {
        $(impl HeldBytes for $type {
            fn held(&self) -> usize {
                self.as_str().len()
            }
        })+
    };
}

macro_rules! fields {
    ($($type:ident { $($field:ident),+ $(,)? })+) => {
        $(impl HeldBytes for $type {
            fn held(&self) -> usize {
                let Self { $($field),+ } = self;
                0 $(+ $field.held())+
            }
        })+
    };
}

copied!(
    bool,
    f32,
    i16,
    u16,
    u32,
    usize,
    [f32; 2],
    alpha2_time::MediaTime,
    alpha2_model::AlignContent,
    alpha2_model::AlignItems,
    alpha2_model::AnimatorGrouping,
    alpha2_model::ClipBlendMode,
    alpha2_model::CubicBezier,
    alpha2_model::DataMeasure,
    alpha2_model::DataRemap,
    alpha2_model::DataSpace,
    alpha2_model::Display,
    alpha2_model::EasingPoint,
    alpha2_model::EffectValue,
    alpha2_model::Extrapolation,
    alpha2_model::FillRule,
    alpha2_model::FlexDirection,
    alpha2_model::FlexWrap,
    alpha2_model::FontSizeFit,
    alpha2_model::FontStyle,
    alpha2_model::FontSynthesis,
    alpha2_model::GradientStop,
    alpha2_model::GridAutoFlow,
    alpha2_model::GridPlacement,
    alpha2_model::HighlightGap,
    alpha2_model::Insets,
    alpha2_model::JustifyContent,
    alpha2_model::LayoutFontSizeFit,
    alpha2_model::LayoutLength,
    alpha2_model::LayoutOffset,
    alpha2_model::LayoutSize,
    alpha2_model::LineCap,
    alpha2_model::LineJoin,
    alpha2_model::MaskMode,
    alpha2_model::ObjectFit,
    alpha2_model::Orient,
    alpha2_model::Overflow,
    alpha2_model::PathVertex,
    alpha2_model::PolystarKind,
    alpha2_model::Position,
    alpha2_model::RangeOrder,
    alpha2_model::RangeShape,
    alpha2_model::RangeUnits,
    alpha2_model::RepeatCount,
    alpha2_model::Rgba,
    alpha2_model::RunState,
    alpha2_model::RunTime,
    alpha2_model::Spread,
    alpha2_model::Steps,
    alpha2_model::TextAlign,
    alpha2_model::TextBoxBleed,
    alpha2_model::TextBoxExtent,
    alpha2_model::TextBoxFollow,
    alpha2_model::TextInsets,
    alpha2_model::TextUnit,
    alpha2_model::TextWaveform,
    alpha2_model::TrackSize,
    alpha2_model::TrimMode,
    alpha2_model::ValueBezier,
    alpha2_model::Vec2,
);

ids!(ClipId, DataSetId, EffectResourceId, NodeId, SourceId);

impl HeldBytes for String {
    fn held(&self) -> usize {
        self.len()
    }
}

impl<T: HeldBytes> HeldBytes for Option<T> {
    fn held(&self) -> usize {
        self.as_ref().map_or(0, HeldBytes::held)
    }
}

impl<T: HeldBytes> HeldBytes for Box<T> {
    fn held(&self) -> usize {
        size_of::<T>() + self.as_ref().held()
    }
}

impl<T: HeldBytes> HeldBytes for Vec<T> {
    fn held(&self) -> usize {
        self.iter().map(|item| size_of::<T>() + item.held()).sum()
    }
}

impl<K: HeldBytes, V: HeldBytes> HeldBytes for BTreeMap<K, V> {
    fn held(&self) -> usize {
        self.iter()
            .map(|(key, value)| size_of::<(K, V)>() + key.held() + value.held())
            .sum()
    }
}

impl<A: HeldBytes, B: HeldBytes> HeldBytes for (A, B) {
    fn held(&self) -> usize {
        self.0.held() + self.1.held()
    }
}

impl<T: HeldBytes> HeldBytes for Animated<T> {
    fn held(&self) -> usize {
        match self {
            Self::Constant { value } => value.held(),
            Self::Keyframes {
                keyframes,
                before,
                after,
            } => keyframes.held() + before.held() + after.held(),
            Self::Split { channels } => channels.held(),
            Self::Data(binding) => binding.held(),
        }
    }
}

impl<T: HeldBytes> HeldBytes for Keyframe<T> {
    fn held(&self) -> usize {
        let Self {
            time,
            value,
            interpolation,
        } = self;
        time.held() + value.held() + interpolation.held()
    }
}

impl<T: HeldBytes> HeldBytes for Styled<T> {
    fn held(&self) -> usize {
        self.animation().held()
    }
}

impl HeldBytes for Interpolation {
    fn held(&self) -> usize {
        match self {
            Self::Hold | Self::Linear => 0,
            Self::CubicBezier(curve) => curve.held(),
            Self::ValueBezier(curve) => curve.held(),
            Self::Steps(steps) => steps.held(),
            Self::Points { points } => points.held(),
        }
    }
}

impl HeldBytes for Easing {
    fn held(&self) -> usize {
        match self {
            Self::Linear => 0,
            Self::CubicBezier(curve) => curve.held(),
            Self::Steps(steps) => steps.held(),
            Self::Points { points } => points.held(),
        }
    }
}

impl HeldBytes for AnimatedPoint {
    fn held(&self) -> usize {
        match self {
            Self::Constant { value } => value.held(),
            Self::Keyframes {
                keyframes,
                before,
                after,
            } => keyframes.held() + before.held() + after.held(),
            Self::Split { channels } => channels.held(),
            Self::Path(motion) => motion.held(),
            Self::Data(binding) => binding.held(),
        }
    }
}

impl HeldBytes for DataVia {
    fn held(&self) -> usize {
        match self {
            Self::Clip(clip) => clip.held(),
            Self::Node(node) => node.held(),
        }
    }
}

impl HeldBytes for Paint {
    fn held(&self) -> usize {
        match self {
            Self::Solid { color } => color.held(),
            Self::LinearGradient {
                start,
                end,
                stops,
                spread,
            } => start.held() + end.held() + stops.held() + spread.held(),
            Self::RadialGradient {
                center,
                radius,
                stops,
                spread,
            } => center.held() + radius.held() + stops.held() + spread.held(),
            Self::ConicGradient {
                center,
                angle_degrees,
                stops,
            } => center.held() + angle_degrees.held() + stops.held(),
        }
    }
}

impl HeldBytes for ShapeGeometry {
    fn held(&self) -> usize {
        match self {
            Self::Rectangle(rectangle) => rectangle.held(),
            Self::Ellipse(ellipse) => ellipse.held(),
            Self::Polystar(star) => star.held(),
            Self::Path(path) => path.held(),
        }
    }
}

impl HeldBytes for ShapeItem {
    fn held(&self) -> usize {
        match self {
            Self::Group { items, transform } => items.held() + transform.held(),
            Self::Rectangle(rectangle) => rectangle.held(),
            Self::Ellipse(ellipse) => ellipse.held(),
            Self::Polystar(star) => star.held(),
            Self::Path(path) => path.held(),
            Self::Fill {
                paint,
                opacity,
                rule,
            } => paint.held() + opacity.held() + rule.held(),
            Self::Stroke(stroke) => stroke.held(),
            Self::Trim(trim) => trim.held(),
        }
    }
}

impl HeldBytes for TextContent {
    fn held(&self) -> usize {
        match self {
            Self::Plain(text) => text.held(),
            Self::Runs(runs) => runs.held(),
        }
    }
}

impl HeldBytes for BlockEllipsis {
    fn held(&self) -> usize {
        match self {
            Self::NoEllipsis | Self::Ellipsis => 0,
            Self::String(text) => text.held(),
        }
    }
}

impl HeldBytes for TextSelector {
    fn held(&self) -> usize {
        match self {
            Self::Range {
                based_on,
                units,
                start,
                end,
                offset,
                shape,
                amount,
                easing,
                order,
                seed,
            } => {
                based_on.held()
                    + units.held()
                    + start.held()
                    + end.held()
                    + offset.held()
                    + shape.held()
                    + amount.held()
                    + easing.held()
                    + order.held()
                    + seed.held()
            }
            Self::Timing { state, ramp, sweep } => state.held() + ramp.held() + sweep.held(),
            Self::Class { class } => class.held(),
            Self::Nth {
                based_on,
                step,
                offset,
                amount,
            } => based_on.held() + step.held() + offset.held() + amount.held(),
            Self::Wave {
                based_on,
                waveform,
                wavelength,
                phase,
                min,
                max,
            } => {
                based_on.held()
                    + waveform.held()
                    + wavelength.held()
                    + phase.held()
                    + min.held()
                    + max.held()
            }
            Self::Wiggly {
                based_on,
                min_amount,
                max_amount,
                wiggles_per_second,
                correlation,
                temporal_phase,
                spatial_phase,
                seed,
            } => {
                based_on.held()
                    + min_amount.held()
                    + max_amount.held()
                    + wiggles_per_second.held()
                    + correlation.held()
                    + temporal_phase.held()
                    + spatial_phase.held()
                    + seed.held()
            }
        }
    }
}

impl HeldBytes for TrackComponent {
    fn held(&self) -> usize {
        match self {
            Self::Single(size) => size.held(),
            Self::Repeat(count, sizes) => count.held() + sizes.held(),
        }
    }
}

impl HeldBytes for TrackList {
    fn held(&self) -> usize {
        let Self(components) = self;
        components.held()
    }
}

impl HeldBytes for Generator {
    fn held(&self) -> usize {
        match self {
            Self::Fill { paint } => paint.held(),
            Self::Shapes { items } => items.held(),
            Self::Text { text, style } => text.held() + style.held(),
            Self::Layout { root } => root.held(),
            Self::Effect { effect } => effect.held(),
        }
    }
}

fields! {
    ClipEffect { id, version, params, resources }
    CorrectionRef { data }
    Dash { pattern, offset }
    DataBinding { data, channel, via, space, offset, remap, measure }
    EllipseGeometry { center, size, rotation_degrees }
    LayoutBorder { width, paint }
    LayoutClipPath { shape, fill_rule }
    LayoutImage { input, fit, position }
    LayoutInset { left, top, right, bottom }
    LayoutNode {
        children, text, shape, image,
        display, flex_direction, flex_wrap, grid_template_columns, grid_template_rows,
        grid_auto_columns, grid_auto_rows, grid_auto_flow, gap, row_gap, column_gap,
        justify_content, align_items, align_content, justify_items,
        padding, background, border, border_radius, overflow,
        width, height, min_width, min_height, max_width, max_height, aspect_ratio, margin,
        flex_grow, flex_shrink, flex_basis, align_self, justify_self, grid_column, grid_row,
        position, inset,
        font_family, font_size, fill, line_height, letter_spacing, font_weight,
        font_synthesis_weight, embolden, text_align, strokes, shadows, font_size_fit, line_clamp,
        text_animators, text_animator_grouping, text_animator_pivot,
        opacity, translate, scale, rotation_degrees, blend_mode, clip_path,
    }
    LayoutShape { items }
    LineClamp { max_lines, block_ellipsis }
    MotionPath { path, distance }
    NodeTimeMap { keyframes, before, after }
    Path { subpaths }
    PathBinding { data, channels, closed, via, space }
    PathGeometry { path, data }
    PointKeyframe { time, value, interpolation, out_tangent, in_tangent }
    PolystarGeometry {
        kind, center, points, outer_radius, inner_radius, outer_roundness, inner_roundness,
        rotation_degrees,
    }
    RectangleGeometry { center, size, corner_radius, rotation_degrees }
    ShapeMask { shape, feather, invert, mode, fill_rule }
    ShapeTransform { anchor, position, scale, rotation_degrees, opacity }
    StrokeItem { paint, width, opacity, join, miter_limit, cap, dash }
    Subpath { closed, vertices }
    TextAnimator { selector, properties }
    TextAnimatorProperties {
        offset, scale, rotation_degrees, opacity, fill, stroke, stroke_width, tracking,
        advance_follows_scale, reveal,
    }
    TextBackground { color, padding, radius, border, extent, offset, min_size, bleed, follow }
    TextBoxBorder { width, color, dash }
    TextDash { pattern, offset }
    TextHighlight { color, padding, radius, border, transition, easing, gap }
    TextReveal { progress, angle_degrees, feather }
    TextRun { text, class, time, style, generated }
    TextRunStyle {
        font_family, font_weight, font_synthesis_weight, font_style, font_scale, letter_spacing,
        fill, strokes, background_color, background, shadows, underline, line_through,
    }
    TextShadow { color, offset, blur }
    TextStroke { color, width }
    TextStyle {
        font_family, font_size, fill, line_height, letter_spacing, font_weight,
        font_synthesis_weight, embolden, font_style, underline, line_through, align, max_width,
        max_height, font_size_fit, line_clamp, position, anchor, strokes, shadows, background,
        highlight, animators, animator_grouping, animator_pivot,
    }
    TimeKeyframe { time, source_time, interpolation }
    TrimItem { start, end, offset, mode }
    VisualProperties { position, anchor, scale, rotation_degrees, opacity, correction, orient }
}
