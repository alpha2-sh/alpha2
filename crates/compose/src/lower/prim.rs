use std::collections::BTreeMap;

use alpha2_model::{
    CaptionCue, Easing, EffectValue, LayoutNode, Rgba, TextShadow, TextStroke, TextStyle, TextUnit,
};

use crate::spec::{Align, Fit, GridLength, Raw, Transition};

use super::ticks_scaled;

/// A node, ready to place.
#[derive(Clone, Debug)]
pub(crate) enum Prim {
    Sequence(SequencePrim),
    Stack(StackPrim),
    Group(Box<GroupPrim>),
    Adjustment(Box<AdjustmentPrim>),
    Coverage(Box<CoveragePrim>),
    Box(Box<BoxPrim>),
    Visual(Box<Visual>),
    Captions(Box<CaptionsPrim>),
    Audio(Box<AudioPrim>),
    Raw(Head, Box<Raw>),
}

/// What every primitive has: where errors point, its name, its timing, and its motion.
#[derive(Clone, Debug, Default)]
pub(crate) struct Head {
    pub path: String,
    pub id: Option<String>,
    pub at: Option<i64>,
    pub duration: Option<i64>,
    pub motion: Option<Box<NodeMotion>>,
    /// Ticks between the children's entrances; 0 moves the node as a whole.
    pub stagger: i64,
}

/// A node's entrance and exit.
#[derive(Clone, Debug)]
pub(crate) struct NodeMotion {
    pub enter: Option<Preset>,
    pub exit: Option<Preset>,
}

/// One entrance or exit.
#[derive(Clone, Debug)]
pub(crate) struct Preset {
    pub duration: i64,
    pub easing: Easing,
    pub fade: bool,
    /// The travel in canvas pixels: an entrance starts this far back, an exit ends this far on.
    pub travel: [f32; 2],
    /// The size an entrance starts at or an exit ends at, as a multiple.
    pub scale: Option<f32>,
}

#[derive(Clone, Debug)]
pub(crate) struct SequencePrim {
    pub head: Head,
    pub children: Vec<Prim>,
    pub transition: Option<Transition>,
}

#[derive(Clone, Debug)]
pub(crate) struct StackPrim {
    pub head: Head,
    pub children: Vec<Prim>,
    pub inset: [f32; 4],
    /// Children in grid cells rather than over each other.
    pub grid: Option<GridLayout>,
}

/// Children composited into one picture before it meets what is under it.
#[derive(Clone, Debug)]
pub(crate) struct GroupPrim {
    /// The children, the group's name, time and area.
    pub stack: StackPrim,
    pub opacity: Option<AnimPrim<f32>>,
    pub blend: alpha2_model::ClipBlendMode,
    pub effects: Vec<EffectPrim>,
    pub transform: TransformPrim,
}

#[derive(Clone, Debug)]
pub(crate) struct AdjustmentPrim {
    pub head: Head,
    pub opacity: AnimPrim<f32>,
    pub blend: alpha2_model::ClipBlendMode,
    pub effects: Vec<EffectPrim>,
}

/// A box layout in the node's area.
#[derive(Clone, Debug)]
pub(crate) struct BoxPrim {
    pub head: Head,
    pub inset: [f32; 4],
    pub tree: BoxTree,
}

/// One layout box with its container fields as written, its paints and its children.
#[derive(Clone, Debug)]
pub(crate) struct BoxTree {
    pub path: String,
    pub id: Option<String>,
    pub css: BTreeMap<String, serde_json::Value>,
    pub background: Option<PaintPrim>,
    pub border: Option<(serde_json::Value, PaintPrim)>,
    pub children: Vec<BoxKid>,
}

#[derive(Clone, Debug)]
pub(crate) struct BoxKid {
    pub path: String,
    /// Item fields as written.
    pub item: BTreeMap<String, serde_json::Value>,
    pub content: BoxContent,
}

#[derive(Clone, Debug)]
pub(crate) enum BoxContent {
    /// A nested box.
    Tree(BoxTree),
    /// Text, a shape or a color, drawn by the layout.
    Native(Box<Visual>),
    Foreign(Prim, u32),
}

/// A node shown only where a matte's picture or mask outlines say.
#[derive(Clone, Debug)]
pub(crate) struct CoveragePrim {
    pub number: u32,
    pub head: Head,
    pub inset: [f32; 4],
    pub content: Prim,
    pub by: Coverage,
}

#[derive(Clone, Debug)]
pub(crate) enum Coverage {
    Matte {
        by: Prim,
        mode: alpha2_model::MatteMode,
    },
    Mask(Vec<MaskShapePrim>),
}

#[derive(Clone, Debug)]
pub(crate) struct MaskShapePrim {
    pub geometry: GeometryPrim,
    pub mode: alpha2_model::MaskMode,
    pub feather: AnimPrim<f32>,
    pub invert: bool,
}

/// One effect on a group, checked against its definition when it is a built-in.
#[derive(Clone, Debug)]
pub(crate) struct EffectPrim {
    pub path: String,
    pub id: String,
    pub version: u32,
    pub params: BTreeMap<String, AnimPrim<EffectValue>>,
    /// Named image inputs, as nodes drawn in the group's area and time.
    pub inputs: BTreeMap<String, Prim>,
}

/// A group's movement, with positions in pixels and the anchor in its area's unit square.
#[derive(Clone, Debug)]
pub(crate) struct TransformPrim {
    pub position: Option<AnimPrim<[f32; 2]>>,
    pub scale: Option<AnimPrim<f32>>,
    pub rotation: Option<AnimPrim<f32>>,
    pub anchor: [f32; 2],
    pub motion_blur: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GridLayout {
    pub columns: u32,
    pub gap: f32,
    pub length: GridLength,
}

/// A lowered [`Anim`], one value or keys whose times are ticks from the node's start.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AnimPrim<T> {
    Value(T),
    Keys(Vec<KeyPrim<T>>, Sides),
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sides {
    pub before: alpha2_model::Extrapolation,
    pub after: alpha2_model::Extrapolation,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeyPrim<T> {
    pub at: KeyTime,
    pub value: T,
    /// The curve to the next key.
    pub easing: Easing,
}

/// When a key falls, in ticks from the node's start or from its end once its length is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum KeyTime {
    Ticks(i64),
    End,
}

#[derive(Clone, Debug)]
pub(crate) struct Visual {
    pub head: Head,
    pub inset: [f32; 4],
    pub fit: Fit,
    pub align: Align,
    pub opacity: f32,
    pub fade_in: i64,
    pub fade_out: i64,
    pub zoom: Option<AnimPrim<f32>>,
    pub motion_blur: bool,
    pub content: Content,
}

#[derive(Clone, Debug)]
pub(crate) enum Content {
    Video(VideoContent),
    Image {
        file: String,
        size: (u32, u32),
        blur: Option<f32>,
    },
    Text(TextContent),
    Color(Rgba),
    Generator(Box<GeneratorContent>),
    Shape(Box<ShapeContent>),
    Layout(Box<LayoutNode>, Vec<LayoutInput>),
    Counter(Box<CounterContent>),
}

#[derive(Clone, Debug)]
pub(crate) struct LayoutInput {
    pub name: String,
    pub prim: Prim,
    pub still_image_and_size: Option<(String, (u32, u32))>,
}

#[derive(Clone, Debug)]
pub(crate) struct GeneratorContent {
    pub id: String,
    pub version: u32,
    pub params: BTreeMap<String, AnimPrim<EffectValue>>,
}

/// Outlines in their area's unit square, with what fills, strokes and trims them.
#[derive(Clone, Debug)]
pub(crate) struct ShapeContent {
    pub geometry: Vec<GeometryPrim>,
    pub fill: Option<PaintPrim>,
    pub stroke: Option<StrokePrim>,
    pub trim: Option<TrimPrim>,
}

/// One outline, with points in the area's unit square and lengths in its shorter side.
#[derive(Clone, Debug)]
pub(crate) enum GeometryPrim {
    Rect {
        center: AnimPrim<[f32; 2]>,
        size: AnimPrim<[f32; 2]>,
        corner: AnimPrim<f32>,
        rotation: AnimPrim<f32>,
    },
    Ellipse {
        center: AnimPrim<[f32; 2]>,
        size: AnimPrim<[f32; 2]>,
        rotation: AnimPrim<f32>,
    },
    Circle {
        center: AnimPrim<[f32; 2]>,
        half_diagonals: AnimPrim<f32>,
    },
    Polystar {
        kind: alpha2_model::PolystarKind,
        center: AnimPrim<[f32; 2]>,
        points: u32,
        outer: AnimPrim<f32>,
        inner: AnimPrim<f32>,
        roundness: AnimPrim<f32>,
        rotation: AnimPrim<f32>,
    },
    Path(alpha2_model::Path),
}

impl GeometryPrim {
    /// Its animations' last keys from the start of a span `length` long.
    fn last_keys(&self, length: i64) -> Vec<Option<i64>> {
        use crate::compile::last_key;
        match self {
            Self::Rect {
                center,
                size,
                corner,
                rotation,
            } => vec![
                last_key(center, length),
                last_key(size, length),
                last_key(corner, length),
                last_key(rotation, length),
            ],
            Self::Ellipse {
                center,
                size,
                rotation,
            } => vec![
                last_key(center, length),
                last_key(size, length),
                last_key(rotation, length),
            ],
            Self::Circle {
                center,
                half_diagonals,
            } => {
                vec![last_key(center, length), last_key(half_diagonals, length)]
            }
            Self::Polystar {
                center,
                outer,
                inner,
                roundness,
                rotation,
                ..
            } => vec![
                last_key(center, length),
                last_key(outer, length),
                last_key(inner, length),
                last_key(roundness, length),
                last_key(rotation, length),
            ],
            Self::Path(_) => Vec::new(),
        }
    }
}

impl ShapeContent {
    pub(crate) fn has_circle(&self) -> bool {
        let mut geometry = self.geometry.iter();
        geometry.any(|outline| matches!(outline, GeometryPrim::Circle { .. }))
    }

    pub(crate) fn is_keyed(&self) -> bool {
        let keyed = |anim: &AnimPrim<f32>| matches!(anim, AnimPrim::Keys(..));
        let trim = self
            .trim
            .iter()
            .flat_map(|trim| [&trim.start, &trim.end, &trim.offset]);
        let width = self.stroke.iter().map(|stroke| &stroke.width);
        trim.chain(width).any(keyed)
            || self
                .geometry
                .iter()
                .any(|geometry| geometry.last_keys(0).iter().any(Option::is_some))
    }
}

impl MaskShapePrim {
    /// Its animations' last keys from the start of a span `length` long.
    pub(crate) fn last_keys(&self, length: i64) -> Vec<Option<i64>> {
        let mut last = self.geometry.last_keys(length);
        last.push(crate::compile::last_key(&self.feather, length));
        last
    }
}

/// A paint with its theme colors resolved and positions in the area's unit square.
#[derive(Clone, Debug)]
pub(crate) enum PaintPrim {
    Solid(Rgba),
    Linear {
        stops: Vec<(f32, Rgba)>,
        angle: f32,
    },
    Radial {
        stops: Vec<(f32, Rgba)>,
        center: [f32; 2],
        radius: f32,
    },
    Conic {
        stops: Vec<(f32, Rgba)>,
        center: [f32; 2],
        angle: f32,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct StrokePrim {
    pub paint: PaintPrim,
    pub width: AnimPrim<f32>,
    pub dash: Vec<f32>,
    pub cap: alpha2_model::LineCap,
    pub join: alpha2_model::LineJoin,
}

#[derive(Clone, Debug)]
pub(crate) struct TrimPrim {
    pub start: AnimPrim<f32>,
    pub end: AnimPrim<f32>,
    pub offset: AnimPrim<f32>,
}

#[derive(Clone, Debug)]
pub(crate) struct CounterContent {
    pub start: f64,
    pub end: f64,
    /// Ticks the count takes; `None` is the node's length.
    pub count: Option<i64>,
    pub easing: Easing,
    pub decimals: u32,
    pub thousands: String,
    pub point: String,
    pub prefix: String,
    pub suffix: String,
    pub font_px: f32,
    pub family: Option<String>,
    pub color: Rgba,
    pub strokes: Vec<TextStroke>,
    pub shadows: Vec<TextShadow>,
}

#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct VideoContent {
    pub file: String,
    pub size: (u32, u32),
    pub trim_start: i64,
    pub trim_end: i64,
    /// Source ticks per timeline tick.
    pub speed: f64,
    pub speed_points: Vec<(i64, f64)>,
    pub reverse: bool,
    pub preserve_pitch: bool,
    pub pitch_cents: f32,
    pub looped: bool,
    pub frame_interpolation: alpha2_model::FrameInterpolation,
    pub volume: f32,
    pub muted: bool,
    pub has_audio: bool,
    pub blur: Option<f32>,
    /// One frame of the file, for a hold on its last.
    pub frame_ticks: i64,
    /// What it does past its end; `None` follows the parent.
    pub when_short: Option<crate::spec::WhenShort>,
    pub when_long: crate::spec::WhenLong,
}

impl VideoContent {
    /// Its timeline length played once.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "ticks of a media time as a length"
    )]
    pub(crate) fn natural(&self) -> i64 {
        let Some(&(_, first)) = self.speed_points.first() else {
            return ticks_scaled(self.trim_end - self.trim_start, 1.0 / self.speed);
        };
        let mut left = (self.trim_end - self.trim_start) as f64;
        let (mut time, mut speed) = (0_i64, first);
        for &(at, next) in &self.speed_points {
            let length = (at - time) as f64;
            let area = (speed + next) * length / 2.0;
            if length > 0.0 && area >= left {
                let bend = (next - speed) / (2.0 * length);
                let root = libm::sqrt((speed * speed + 4.0 * bend * left).max(0.0));
                return time
                    .saturating_add((2.0 * left / (speed + root)) as i64)
                    .max(1);
            }
            left -= area;
            (time, speed) = (at, next);
        }
        if speed > 0.0 {
            time.saturating_add((left / speed) as i64).max(1)
        } else {
            time
        }
    }

    #[expect(clippy::cast_precision_loss, reason = "ticks of a media time")]
    pub(crate) fn arriving_speed(&self, time: i64) -> f64 {
        let after = self.speed_points.partition_point(|(at, _)| *at < time);
        match (after.checked_sub(1), self.speed_points.get(after)) {
            (_, None) => self.speed_points.last().map_or(self.speed, |point| point.1),
            (None, Some(&(_, speed))) => speed,
            (Some(before), Some(&(at, speed))) => {
                let (from, leaving) = self.speed_points[before];
                leaving + (speed - leaving) * ((time - from) as f64 / (at - from) as f64)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TextContent {
    pub text: String,
    /// Font size in pixels.
    pub font_px: f32,
    pub family: Option<String>,
    pub color: Rgba,
    pub background: Option<Rgba>,
    pub strokes: Vec<TextStroke>,
    pub shadows: Vec<TextShadow>,
    pub max_lines: Option<u32>,
    /// Font sizes in pixels the text is fitted between.
    pub fit: Option<(f32, f32)>,
    /// What ends a cut line, when lines are cut.
    pub ellipsis: Option<alpha2_model::BlockEllipsis>,
    pub reveal: Option<RevealPrim>,
}

/// The font sizes in pixels a text is fitted between, and what ends a line it cuts.
pub(super) type TextFitting = (Option<(f32, f32)>, Option<alpha2_model::BlockEllipsis>);

/// A text revealed a unit at a time: unit `i` changes over
/// `i * stagger..i * stagger + duration` of the clip's picture time.
#[derive(Clone, Debug)]
pub(crate) struct RevealPrim {
    pub unit: TextUnit,
    pub stagger: i64,
    pub duration: i64,
    /// Pixels a unit rises; 0 fades alone.
    pub rise: f32,
    pub easing: Easing,
    pub order: alpha2_model::RangeOrder,
    pub seed: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct CaptionsPrim {
    pub head: Head,
    /// Cues from the node's start, in start order; they may overlap.
    pub cues: Vec<CaptionCue>,
    pub style: TextStyle,
    /// Speakers' looks, by name.
    pub styles: std::collections::BTreeMap<String, alpha2_model::TextStylePatch>,
    pub bar: Option<CaptionBar>,
}

#[derive(Clone, Debug)]
pub(crate) struct CaptionBar {
    pub center: f32,
    pub least_height: f32,
    pub padding: f32,
    pub color: Rgba,
}

#[derive(Clone, Debug)]
pub(crate) struct AudioPrim {
    pub head: Head,
    pub file: String,
    pub trim_start: i64,
    pub trim_end: i64,
    pub looped: bool,
    pub volume: f32,
    pub fade_in: i64,
    pub fade_out: i64,
    pub duck_under: Option<String>,
    pub duck_depth_db: f32,
}

impl Prim {
    pub(crate) fn head(&self) -> &Head {
        match self {
            Self::Sequence(sequence) => &sequence.head,
            Self::Stack(stack) => &stack.head,
            Self::Group(group) => &group.stack.head,
            Self::Adjustment(adjustment) => &adjustment.head,
            Self::Coverage(coverage) => &coverage.head,
            Self::Box(node) => &node.head,
            Self::Visual(visual) => &visual.head,
            Self::Captions(captions) => &captions.head,
            Self::Audio(audio) => &audio.head,
            Self::Raw(head, _) => head,
        }
    }

    pub(crate) fn head_mut(&mut self) -> &mut Head {
        match self {
            Self::Sequence(sequence) => &mut sequence.head,
            Self::Stack(stack) => &mut stack.head,
            Self::Group(group) => &mut group.stack.head,
            Self::Adjustment(adjustment) => &mut adjustment.head,
            Self::Coverage(coverage) => &mut coverage.head,
            Self::Box(node) => &mut node.head,
            Self::Visual(visual) => &mut visual.head,
            Self::Captions(captions) => &mut captions.head,
            Self::Audio(audio) => &mut audio.head,
            Self::Raw(head, _) => head,
        }
    }
}
