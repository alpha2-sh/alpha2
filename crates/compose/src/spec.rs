//! The compose spec: a video described by intent, which [`crate::compile`] turns into a
//! project document.
//!
//! Times are seconds, rounded to the nearest tick (1/120 000 s). Lengths are canvas pixels.
//! Colors are CSS hex strings or the project's `{red, green, blue, alpha}` object. Nodes are
//! tagged by `type`, and a node with an `id` can be named by another (a music bed ducks under
//! it).

use std::collections::BTreeMap;

use alpha2_model::{
    Animated, Composition, Easing, EffectValue, Extrapolation, LayoutNode, MediaSource, RangeOrder,
    Rgba, TextShadow, TextStroke, Track,
};
use serde::{Deserialize, Serialize};

/// The newest compose spec version this build reads.
pub const COMPOSE_VERSION: u32 = 1;

/// A whole video: a body, what is drawn over it, and what plays under it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct VideoSpec {
    /// The schema the spec follows (`https://alpha2.sh/schema/compose.v1.json`), for editors and
    /// validators. The compiler does not read it.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Spec version. This build reads only [`COMPOSE_VERSION`].
    #[serde(default = "compose_version")]
    #[cfg_attr(feature = "schema", schemars(extend("const" = COMPOSE_VERSION)))]
    pub compose_version: u32,
    /// The project's name. Default `video`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Size, rate and background. Default `1080p`.
    #[serde(default)]
    pub canvas: Canvas,
    /// Fonts, colors, sizes and default timings. Default `clean-dark`.
    #[serde(default)]
    pub theme: ThemeChoice,
    /// The main picture, from time zero. Its length is the video's unless `duration` says
    /// otherwise.
    pub body: Node,
    /// Nodes drawn over the body in order, placed by their own `at` (default 0) and lasting to
    /// the end unless they say otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<Node>,
    /// Sound beside the body's: `audio` and `music_bed` nodes, placed as overlays are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<Node>,
    /// The video's length in seconds. Default: to the end of the body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// The loudness an export normalizes the mix to. Returned as an export option, not stored
    /// in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness: Option<Loudness>,
    /// The part of each frame over which nodes marked `motion_blur` are averaged: the project's
    /// `settings.shutter`. Default: 180 degrees centered on the frame time, 16 samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutter: Option<alpha2_model::Shutter>,
}

const fn compose_version() -> u32 {
    COMPOSE_VERSION
}

/// The canvas: a preset name, or its parts.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Canvas {
    /// A preset at 30 fps: `1080p` (1920x1080), `4k` (3840x2160), `720p` (1280x720), `vertical`
    /// (1080x1920), `square` (1080x1080) or `portrait` (1080x1350).
    Preset(String),
    /// A preset with some parts replaced, or every part given.
    Custom(CustomCanvas),
}

impl Default for Canvas {
    fn default() -> Self {
        Self::Preset("1080p".to_owned())
    }
}

/// A canvas by its parts.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CustomCanvas {
    /// The preset the other parts replace parts of. Default `1080p`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Frames per second: an integer, 23.976, 29.97 or 59.94, or the project's exact
    /// `{num, den}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<FrameRateChoice>,
    /// The opaque color under everything. Default: the theme's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Rgba>,
}

/// A frame rate, as a number or exactly.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum FrameRateChoice {
    /// Frames per second: an integer, or 23.976, 29.97 or 59.94 for the NTSC rates.
    Number(f64),
    /// The project's exact rate.
    Exact(alpha2_time::FrameRate),
}

/// A theme by name, or one built on a named theme.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum ThemeChoice {
    /// A built-in theme: `clean-dark` or `clean-light`.
    Named(String),
    /// A theme of its own.
    Custom(Box<Theme>),
}

impl Default for ThemeChoice {
    fn default() -> Self {
        Self::Named("clean-dark".to_owned())
    }
}

/// How text, panels and timings look. Parts left out come from the base theme. Sizes are
/// fractions of the canvas's shorter side, so a theme looks the same on wide and tall canvases.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Theme {
    /// The built-in theme this one changes. Default `clean-dark`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Font family, as the font names it. Unset, text draws in the first font an export
    /// registers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Text color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Rgba>,
    /// The canvas background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Rgba>,
    /// What title and end cards are drawn on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<Rgba>,
    /// The boxes behind labels, lower thirds and boxed captions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<Rgba>,
    /// A highlight: a lower third's bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<Rgba>,
    /// Title size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_size: Option<f32>,
    /// Subtitle size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_size: Option<f32>,
    /// Body text size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_size: Option<f32>,
    /// Caption size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_size: Option<f32>,
    /// Label size: a grid cell's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_size: Option<f32>,
    /// The space kept clear at the canvas's edges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<f32>,
    /// The transition a slideshow, or a sequence asking for `theme`, puts between children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    /// How long a still shows when nothing says, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub still_seconds: Option<f64>,
    /// How long a card or text shows when nothing says, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_seconds: Option<f64>,
    /// How long text and cards fade in and out, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_seconds: Option<f64>,
}

/// The loudness an export normalizes to: a target, or a target and a ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Loudness {
    /// Integrated loudness in LUFS, under a -1 dBTP ceiling.
    Lufs(f64),
    /// Integrated loudness and a true-peak ceiling.
    Target(crate::LoudnessTarget),
}

/// The transition between two neighbors of a sequence.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Transition {
    /// `crossfade`, a built-in transition's short name (`wipe-left`, `circle-open`, ...), or a
    /// full effect id (`alpha2.transition.fade`).
    #[serde(rename = "type")]
    pub kind: String,
    /// How long the neighbors overlap, in seconds.
    pub duration: f64,
    /// The timing curve. Default linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub easing: Option<Easing>,
    /// The effect's parameters by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Animated<EffectValue>>,
    /// The effect definition's version. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

/// A sequence's transitions: none, the theme's, or one given.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum TransitionChoice {
    /// `none` for cuts, `theme` for the theme's transition, or a transition name at the theme's
    /// duration and easing, with its own parameters.
    Named(String),
    /// A transition.
    Given(Transition),
}

/// Space kept clear inside an area.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Inset {
    /// The same on every side.
    Uniform(f32),
    /// `[top, right, bottom, left]`.
    Sides([f32; 4]),
}

/// How a picture fills its area.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// All of it, as large as fits; the rest of the area stays empty.
    #[default]
    Contain,
    /// All of the area, cropped to it.
    Cover,
    /// Stretched to the area.
    Fill,
    /// At its own size in pixels, cropped to the area.
    None,
}

/// A point of an area: its center, an edge's middle or a corner.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    /// The center.
    #[default]
    Center,
    /// The top edge's middle.
    Top,
    /// The bottom edge's middle.
    Bottom,
    /// The left edge's middle.
    Left,
    /// The right edge's middle.
    Right,
    /// The top-left corner.
    TopLeft,
    /// The top-right corner.
    TopRight,
    /// The bottom-left corner.
    BottomLeft,
    /// The bottom-right corner.
    BottomRight,
}

/// What a media file holds, when its extension does not say.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// Moving pictures, perhaps with sound.
    Video,
    /// A still picture.
    Image,
    /// Sound alone.
    Audio,
}

/// What a video shorter than its node does once it ends.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WhenShort {
    /// Holds its last frame.
    Freeze,
    /// Plays again from its start.
    Loop,
    /// Slows to fill the node.
    Stretch,
    /// Shows nothing.
    Blank,
    /// The spec does not compile.
    Error,
}

/// What a video longer than its node does.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WhenLong {
    /// Ends with the node.
    Trim,
    /// Speeds up to fit the node.
    Stretch,
    /// The spec does not compile.
    Error,
}

/// One part of a video.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Node {
    /// Children one after another, with transitions between them.
    Sequence(Sequence),
    /// Children over each other, each over the ones before.
    Stack(Stack),
    /// Children in the cells of a grid, row by row.
    Grid(Grid),
    /// A video or still file.
    Media(Media),
    /// Text.
    Text(Text),
    /// An area painted one color.
    Color(ColorFill),
    /// An area drawn by a generator: noise, a pattern, or a generator the host registers.
    Generator(GeneratorNode),
    /// Timed text from cues, a SubRip or WebVTT file, or word timestamps.
    Captions(Captions),
    /// A layout generator: boxes, text and shapes laid out by CSS flexbox and grid.
    Layout(Layout),
    /// A sound file.
    Audio(Audio),
    /// Part of a project (sources, tracks, compositions) at its own times. Overlays only.
    Raw(Raw),
    /// Stills or clips in turn, with transitions and slow zooms.
    Slideshow(Slideshow),
    /// A video under its captions.
    CaptionedVideo(CaptionedVideo),
    /// Music under the video, faded in and out and ducked under speech.
    MusicBed(MusicBed),
    /// A number counting from one value to another, as text.
    Counter(Counter),
    /// Children drawn together into one picture, which then takes an opacity, a blend mode,
    /// effects and a transform as one layer.
    Group(Group),
    /// No picture of its own: its effects apply to everything under it.
    Adjustment(Adjustment),
    /// Shapes drawn with one fill and one stroke: bars, frames, dividers, badges, icons.
    Shape(Shape),
    /// A node shown only where another node's picture is.
    Matte(Matte),
    /// A node shown only inside outlines.
    Mask(Mask),
    /// Boxes laid out by CSS flexbox or grid around text, shapes and any other node.
    Box(BoxNode),
}

/// Children drawn together as one layer. Unlike a stack, whose children each meet what is under
/// them, a group composites its children first: its opacity, blend mode, effects and transform
/// apply to that one picture.
///
/// A group's children share its time as one picture does: a video or animated picture in it
/// starts with the group and plays at its own speed, and it holds no sequences, captions or
/// sound nodes. A child's sound still plays, outside the picture.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The children, each over the ones before, placed in the group's area.
    pub children: Vec<Node>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the longest child's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: the group's area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// Opacity of the whole, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<Anim<f32>>,
    /// How the whole meets what is under it. Default `normal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<alpha2_model::ClipBlendMode>,
    /// Effects on the whole, in order, before its transform.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectUse>,
    /// Moves, scales or turns the whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<GroupTransform>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

/// An adjustment layer: its effects apply to the picture of everything under it, mixed back in by
/// its opacity and met with it by its blend mode. In a sequence or an overlay that is everything
/// composited before it; in a group, the group's children before it, and the children after it
/// are drawn over the result. Wrapped in a `mask`, it applies inside the outlines only; it takes
/// no `matte`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Adjustment {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Effects on the picture under it, in order. None changes nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectUse>,
    /// How much of the result replaces the picture under it, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<Anim<f32>>,
    /// How the result meets the picture under it. Default `normal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<alpha2_model::ClipBlendMode>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

/// One effect: a built-in by its short name (`gaussian-blur`) or any effect by its full id, with
/// its parameters by name. A parameter is a constant, a ramp or keys; a named image input is a
/// node.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EffectUse {
    /// The effect: a built-in's short name or a full id with its dots.
    pub effect: String,
    /// The version a full id names. Default: the built-in's, else 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// Parameters and named inputs, as `schema/effects.v1.json` lists them.
    #[serde(flatten)]
    pub params: BTreeMap<String, serde_json::Value>,
}

/// A group's movement, about `anchor`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GroupTransform {
    /// Offset in pixels, `[x, y]`. Default `[0, 0]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Anim<[f32; 2]>>,
    /// Size multiple. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Anim<f32>>,
    /// Clockwise turn in degrees. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<Anim<f32>>,
    /// The point it scales and turns about, `[0, 0]` the area's top left to `[1, 1]` its bottom
    /// right. Default `[0.5, 0.5]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<[f32; 2]>,
    /// Draws the movement with motion blur, averaged over the video's `shutter`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub motion_blur: bool,
}

/// Children one after another.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Sequence {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The children, in play order.
    pub children: Vec<Node>,
    /// What joins neighbors: a transition overlaps them by its duration, and their sound
    /// crosses over it. Default `none`. Only single pictures (media, text, color, layout) can
    /// transition into each other; anything else, or a part shorter than the transition,
    /// joins by crossfade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionChoice>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

/// Children over each other.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Stack {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The children, each drawn over the ones before and starting at its own `at`.
    pub children: Vec<Node>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
    /// Seconds between the children's entrances. With it, the node's `enter` and `exit` move
    /// each child rather than the whole, and child `i`'s entrance (its own `enter` too) starts
    /// `i * stagger` after the child does. Only where one of them has a motion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stagger: Option<f64>,
}

/// Children in grid cells.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Grid {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The cells' contents, row by row.
    pub children: Vec<Node>,
    /// Columns. Default: as square a grid as the children make.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    /// Pixels between cells.
    #[serde(default)]
    pub gap: f32,
    /// How long the grid lasts when its cells differ, and what a cell that ends early shows.
    /// Default `shortest`.
    #[serde(default)]
    pub length: GridLength,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
    /// Seconds between the children's entrances. With it, the node's `enter` and `exit` move
    /// each child rather than the whole, and child `i`'s entrance (its own `enter` too) starts
    /// `i * stagger` after the child does. Only where one of them has a motion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stagger: Option<f64>,
}

/// How long a grid of clips of different lengths lasts.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GridLength {
    /// As long as its shortest cell.
    #[default]
    Shortest,
    /// As long as its longest; shorter clips hold their last frame.
    LongestFreeze,
    /// As long as its longest; shorter clips play again from their start.
    LongestLoop,
}

/// The speed of a video at one time of its node.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SpeedPoint {
    /// Seconds from the node's start. No point lies before the one it follows; two at one time
    /// are a jump in speed.
    pub at: f64,
    /// Playback speed there: 2 plays twice as fast, 0 holds the frame. 0 or more.
    pub speed: f64,
}

/// A video or still file.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a field of the spec's JSON"
)]
pub struct Media {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The file. It becomes the source's locator and the export's asset.
    pub path: String,
    /// What the file holds. Default: by its extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FileKind>,
    /// Where in the file a video starts, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_start: Option<f64>,
    /// Where in the file a video ends, in seconds; past the end of the file it ends there.
    /// Default: its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_end: Option<f64>,
    /// Playback speed of a video: 2 plays it twice as fast. Default 1. A video that loops takes
    /// only speed 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// Speeds of a video over the node's time, for a speed that changes: linear between
    /// points, the first point's before it and the last point's after it. A speed of 0 holds
    /// the frame. The video's own length is the time its speeds take to play the trimmed range,
    /// or the last point's time when they end at 0 before that. Not with a `speed` other than
    /// 1, `reverse`, a loop, or `stretch` in `when_short` or `when_long`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speed_points: Vec<SpeedPoint>,
    /// Keeps a video's sound at its pitch when `speed` is not 1 (time-stretched instead of
    /// resampled). Default true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserve_pitch: Option<bool>,
    /// Shifts the pitch of a video's sound by this many cents (100 to a semitone), within
    /// 2,400 either way, without changing its length. It suits speech and intervals of a few
    /// semitones; music and wide intervals sound rougher. Default 0. A video that loops takes
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_cents: Option<f32>,
    /// Plays a video again from its start while the node lasts. Its `speed` must be 1.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub r#loop: bool,
    /// Plays a video's trimmed range backward, from `trim_end` to `trim_start`, at its `speed`
    /// or stretched to fit; a node that outlasts it then holds the frame at `trim_start`. Not
    /// with `speed_points` or a loop.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reverse: bool,
    /// What a video shows at a time between two of its frames: `hold` keeps the earlier frame,
    /// `mix` blends the two by how far the time is between them, which smooths slow motion and a
    /// frame rate that differs from the output's. Default `hold`. A still takes neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_interpolation: Option<alpha2_model::FrameInterpolation>,
    /// What a video does when the node outlasts it. Default: what its parent asks (a grid's
    /// length rule), else `freeze`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_short: Option<WhenShort>,
    /// What a video does when it outlasts the node. Default `trim`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_long: Option<WhenLong>,
    /// Linear gain of a video's sound. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    /// Silences a video's sound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// Opacity, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// Seconds of fade in from transparent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    /// Seconds of fade out to transparent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    /// How large it shows, as a multiple of its fitted size: a constant, a ramp
    /// (`{"from": 1, "to": 1.2}` is a slow zoom over the node), or keys. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<Anim<f32>>,
    /// A Gaussian blur's radius, as a fraction of the picture's shorter side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blur: Option<f32>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// How a picture fills its area. Default `contain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    /// Where in its area the picture or text lies. Default `center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
    /// Draws its movement (entrance, exit, zoom) with motion blur, averaged over the video's
    /// `shutter`. What moves inside a video's own picture is not blurred.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub motion_blur: bool,
}

impl Media {
    /// A node of the file at `path`, everything else by default.
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            id: None,
            path: path.into(),
            kind: None,
            trim_start: None,
            trim_end: None,
            speed: None,
            speed_points: Vec::new(),
            preserve_pitch: None,
            pitch_cents: None,
            r#loop: false,
            reverse: false,
            frame_interpolation: None,
            volume: None,
            muted: false,
            opacity: None,
            fade_in: None,
            fade_out: None,
            zoom: None,
            when_short: None,
            when_long: None,
            blur: None,
            at: None,
            duration: None,
            inset: None,
            fit: None,
            align: None,
            enter: None,
            exit: None,
            motion_blur: false,
        }
    }
}

/// A file given by its path alone, or a media node.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum MediaItem {
    /// The file, everything else by default.
    Path(String),
    /// A `media` node.
    Node(Box<Node>),
}

/// Text in one of the theme's styles.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Text {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The text; `\n` starts a line.
    pub text: String,
    /// The theme style it starts from. Default `body`.
    #[serde(default)]
    pub style: TextRole,
    /// Font size in pixels, or a theme length. Default: the style's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<Size>,
    /// Family. Default: the theme's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Color. Default: the theme's text color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<SolidColor>,
    /// A box of this color behind each line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<SolidColor>,
    /// Bands around the glyphs, innermost first, widths as fractions of the font size (as a
    /// text style's `strokes`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strokes: Vec<TextStroke>,
    /// Shadows of the glyphs, the first on top, lengths as fractions of the font size (as a
    /// text style's `shadows`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadows: Vec<TextShadow>,
    /// The most lines it may take. It first shrinks within `fit`; text still longer is cut after
    /// its last line, ended by `ellipsis`. Default: no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<u32>,
    /// The font sizes in pixels it is fitted between, the largest at which it fits its area and
    /// `max_lines`. Default with `max_lines`: 0.3 times its font size up to its font size;
    /// otherwise its font size alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<TextFit>,
    /// What ends a line `max_lines` cuts: `true` an ellipsis, `false` nothing, or this text.
    /// Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ellipsis: Option<Ellipsis>,
    /// Opacity, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// Seconds of fade in and out. Default none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<f64>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// Where in its area the picture or text lies. Default `center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
    /// Reveals the text a word or a line at a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal: Option<Reveal>,
    /// Draws its movement (entrance, exit) with motion blur, averaged over the video's
    /// `shutter`. A reveal is not blurred.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub motion_blur: bool,
}

/// The font sizes a text is fitted between, in pixels.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextFit {
    /// Smallest font size; when nothing larger fits, the text draws at this size.
    pub min: f32,
    /// Largest font size. Default: the text's font size, so it only shrinks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
}

/// What ends a cut line: an ellipsis or nothing (`true`, `false`), or a text.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Ellipsis {
    /// An ellipsis, or nothing.
    Shown(bool),
    /// This text, 1 to 64 bytes without line breaks or control characters.
    Text(String),
}

/// A theme text style.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TextRole {
    /// The largest.
    Title,
    /// Under a title.
    Subtitle,
    /// Running text.
    #[default]
    Body,
    /// A cell's label.
    Label,
}

/// Shapes in the node's area, filled and stroked as one compound path. Coordinates are fractions
/// of the area, `[0, 0]` its top left to `[1, 1]` its bottom right; lengths are fractions of its
/// shorter side.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Shape {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The outlines, at least one.
    pub shapes: Vec<Geometry>,
    /// What covers their inside. Default: nothing, unless there is no stroke, then the theme's
    /// accent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<PaintChoice>,
    /// A line along the outlines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    /// Keeps part of the outlines' length. A line that draws itself has
    /// `{"end": {"from": 0, "to": 1}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Trim>,
    /// Opacity, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: the shapes' area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

/// `content` shown where `by`'s picture is: by its alpha (text as a window onto video) or its
/// luminance. `by` is never drawn itself. Both are placed in the node's area.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Matte {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What is shown.
    pub content: Box<Node>,
    /// Where it is shown. One picture: not a sequence.
    pub by: Box<Node>,
    /// What of `by` counts: `alpha` (default) or `luma`.
    #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
    pub uses: Option<MatteUse>,
    /// Shows `content` where `by` is not instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invert: bool,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: to the end of the content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
}

/// What of a matte's picture is coverage.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MatteUse {
    /// Its opacity.
    #[default]
    Alpha,
    /// Its brightness.
    Luma,
}

/// `content` shown only inside outlines, combined in order. Outlines are in the node's area as a
/// shape's are, and stay put while the content moves.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Mask {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What is shown.
    pub content: Box<Node>,
    /// The outlines, at least one.
    pub shapes: Vec<MaskShape>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: to the end of the content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
}

/// One mask outline and how it combines with those before it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MaskShape {
    /// The outline.
    #[serde(flatten)]
    pub geometry: Geometry,
    /// `add` (default; the first adds to nothing), `subtract` or `intersect`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<alpha2_model::MaskMode>,
    /// Edge softness, as a fraction of the area's shorter side. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feather: Option<Anim<f32>>,
    /// Keeps the outside of the outline instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invert: bool,
}

/// A box laid out by CSS flexbox (the default) or grid, filling the node's area. Its fields are
/// the engine layout's container fields as CSS writes them (`flex_direction`, `gap`,
/// `"8px 16px"` paddings, `"repeat(3, 1fr)"` tracks); `background` and `border` take theme
/// colors.
///
/// Text, shapes, colors and boxes among its children are drawn by the layout itself; text, shapes
/// and colors take their place from their item fields and have no `inset` or `motion_blur`. Any
/// other child (a video, a group, a sequence) gets a place in the layout and is drawn there,
/// clipped to its rounded corners and to the boxes around it that hide their overflow; such a
/// place keeps still, and a box around one takes no `opacity`, transform, `blend_mode` or
/// `clip_path`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BoxNode {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The children, in paint order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<BoxChild>,
    /// What covers the box, rounded by `border_radius`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<PaintChoice>,
    /// A border inside the box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<BoxBorder>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the longest picture child's, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area. A nested box places itself by its item fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// The other container fields of an engine layout box, by name. A length may be a theme
    /// length, `{"$theme": "margin", "scale": 2}`: `margin`, `title_size`, `subtitle_size`,
    /// `body_size`, `caption_size` or `label_size`, times `scale` (default 1).
    #[serde(flatten)]
    pub css: BTreeMap<String, serde_json::Value>,
}

/// A box border.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BoxBorder {
    /// Width, as a layout size: a fraction of the picture's shorter side or `"<n>px"`.
    pub width: LayoutSize,
    /// What covers it.
    pub paint: PaintChoice,
}

/// A layout size: a number is a fraction of the picture's shorter side, `"<n>px"` canvas pixels.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum LayoutSize {
    /// A fraction of the picture's shorter side.
    Fraction(f32),
    /// Pixels, `"<n>px"`.
    Pixels(String),
}

/// A box's child: a node, or `{"box": item fields, "node": node}` when it has item fields (size,
/// flex or grid placement, `aspect_ratio`, `border_radius`, `margin`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum BoxChild {
    /// A node with its item fields.
    Placed(PlacedChild),
    /// A node.
    Plain(Node),
}

/// A box child with item fields.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PlacedChild {
    /// Item fields of an engine layout box, as it writes them; lengths may be theme lengths.
    /// `children`, `text`, `shape`, `image`, `type`, `position` and `inset` are refused.
    ///
    /// A child the layout does not draw itself (a video, a group, a sequence) takes `width`,
    /// `height`, `min_width`, `min_height`, `max_width`, `max_height`, `aspect_ratio`, `margin`,
    /// `flex_grow`, `flex_shrink`, `flex_basis`, `align_self`, `justify_self`, `grid_column`,
    /// `grid_row` and `border_radius`; any other field is refused.
    #[serde(rename = "box")]
    pub item: BTreeMap<String, serde_json::Value>,
    /// The node.
    pub node: Node,
}

impl BoxChild {
    /// The node.
    #[must_use]
    pub const fn node(&self) -> &Node {
        match self {
            Self::Placed(placed) => &placed.node,
            Self::Plain(node) => node,
        }
    }

    /// Its item fields; none for a plain node.
    #[must_use]
    pub fn item(&self) -> BTreeMap<String, serde_json::Value> {
        match self {
            Self::Placed(placed) => placed.item.clone(),
            Self::Plain(_) => BTreeMap::new(),
        }
    }
}

impl<'de> Deserialize<'de> for BoxChild {
    // An object with `node` is a placed child; anything else is a node, so a node's own errors
    // are reported as they are.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        if value
            .as_object()
            .is_some_and(|object| object.contains_key("node"))
        {
            serde_json::from_value(value)
                .map(Self::Placed)
                .map_err(D::Error::custom)
        } else {
            Node::deserialize(value)
                .map(Self::Plain)
                .map_err(D::Error::custom)
        }
    }
}

/// One outline, in its area's unit square. Masks take the same outlines.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum Geometry {
    /// A rectangle, optionally with rounded corners.
    Rect {
        /// Center. Default `[0.5, 0.5]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<Anim<[f32; 2]>>,
        /// Width and height. Default `[1, 1]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Anim<[f32; 2]>>,
        /// Corner radius. Default 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        corner_radius: Option<Anim<f32>>,
        /// Clockwise turn in degrees. Default 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<Anim<f32>>,
    },
    /// An ellipse.
    Ellipse {
        /// Center. Default `[0.5, 0.5]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<Anim<[f32; 2]>>,
        /// Width and height. Default `[1, 1]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Anim<[f32; 2]>>,
        /// Clockwise turn in degrees. Default 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<Anim<f32>>,
    },
    /// A regular polygon.
    Polygon {
        /// Center. Default `[0.5, 0.5]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<Anim<[f32; 2]>>,
        /// Corners, 3 or more.
        points: u32,
        /// Distance of the corners from the center. Default 0.5.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius: Option<Anim<f32>>,
        /// How round the corners are, 0..=1. Default 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roundness: Option<Anim<f32>>,
        /// Clockwise turn in degrees. Default 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<Anim<f32>>,
    },
    /// A star.
    Star {
        /// Center. Default `[0.5, 0.5]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<Anim<[f32; 2]>>,
        /// Tips, 3 or more.
        points: u32,
        /// Distance of the tips from the center. Default 0.5.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outer_radius: Option<Anim<f32>>,
        /// Distance of the inner corners from the center. Default 0.25.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inner_radius: Option<Anim<f32>>,
        /// Clockwise turn in degrees. Default 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<Anim<f32>>,
    },
    /// An outline as SVG path data (`d`), in the area's unit square.
    Path {
        /// The path data: `M`, `L`, `H`, `V`, `C`, `S`, `Q`, `T`, `A` and `Z`, absolute or
        /// relative.
        d: String,
    },
}

/// A color, a theme color, or a gradient.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum PaintChoice {
    /// A theme color by name.
    Theme(ThemeColor),
    /// Colors along a line across the area.
    Linear(LinearPaint),
    /// Colors out from a point.
    Radial(RadialPaint),
    /// Colors around a point.
    Conic(ConicPaint),
    /// One color: CSS hex or the project's color object.
    Color(Rgba),
}

/// `{"linear": gradient}`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LinearPaint {
    /// The gradient.
    pub linear: Gradient,
}

/// `{"radial": gradient}`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RadialPaint {
    /// The gradient.
    pub radial: Gradient,
}

/// `{"conic": gradient}`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ConicPaint {
    /// The gradient.
    pub conic: Gradient,
}

/// Where the compose schema is published.
pub const COMPOSE_SCHEMA_ID: &str = "https://alpha2.sh/schema/compose.v1.json";

/// A size in pixels, or one of the theme's lengths.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Size {
    /// Pixels of the canvas.
    Pixels(f32),
    /// A theme length.
    Theme(ThemeLength),
}

/// One of the theme's lengths times `scale`, as a fraction of the picture's shorter side.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ThemeLength {
    /// Which of the theme's lengths.
    #[serde(rename = "$theme")]
    pub token: LengthToken,
    /// What it is multiplied by. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
}

/// A theme's named lengths.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LengthToken {
    /// Space kept from the edges.
    Margin,
    /// The title style's font size.
    TitleSize,
    /// The subtitle style's font size.
    SubtitleSize,
    /// The body style's font size.
    BodySize,
    /// Captions' font size.
    CaptionSize,
    /// The label style's font size.
    LabelSize,
}

/// A theme color, so a design follows whatever theme it is drawn with.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ThemeColor {
    /// Which of the theme's colors.
    #[serde(rename = "$theme")]
    pub token: ThemeToken,
    /// Opacity multiplied into it, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha: Option<f32>,
}

/// A theme's named colors.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ThemeToken {
    /// Text.
    Text,
    /// The canvas behind everything.
    Background,
    /// Cards and title cards.
    Surface,
    /// Bars behind text.
    Panel,
    /// Highlights.
    Accent,
}

/// Colors spread over a gradient.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Gradient {
    /// Two or more colors, evenly spaced unless each says its `offset` in 0..=1.
    pub stops: Vec<Stop>,
    /// A linear gradient's direction in degrees, as CSS: 0 upward, 90 rightward. A conic one's
    /// start. Default 180 for linear (downward), 0 for conic. A radial one takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<f32>,
    /// A radial or conic gradient's center. Default `[0.5, 0.5]`. A linear one takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<[f32; 2]>,
    /// A radial gradient's radius. Default 0.5. Only a radial one takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
}

/// One gradient color.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Stop {
    /// A color at a set position.
    At(OffsetStop),
    /// A color, spaced evenly with the others.
    Even(SolidColor),
}

/// A gradient color at a set position.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OffsetStop {
    /// The color.
    pub color: SolidColor,
    /// Where along the gradient, 0..=1.
    pub offset: f32,
}

/// One color: a theme color, CSS hex, or the project's color object.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum SolidColor {
    /// A theme color by name.
    Theme(ThemeColor),
    /// CSS hex or the color object.
    Color(Rgba),
}

/// A line along outlines.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    /// What covers it. Default: the theme's text color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<PaintChoice>,
    /// Width, as a fraction of the area's shorter side.
    pub width: Anim<f32>,
    /// Dash and gap lengths, as fractions of the area's shorter side. Default: solid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dash: Vec<f32>,
    /// How open ends look. Default `butt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<alpha2_model::LineCap>,
    /// How segments meet. Default `miter`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<alpha2_model::LineJoin>,
}

/// The part of outlines' length that is kept, from `start` to `end`, shifted by `offset` turns.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Trim {
    /// Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Anim<f32>>,
    /// Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Anim<f32>>,
    /// Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<Anim<f32>>,
}

/// An area painted one color.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ColorFill {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The color. Default: the theme's surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<SolidColor>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

/// An area drawn by a generator. The generator draws the whole picture, which is scaled to the
/// node's area, and its ramps and keys run over the node's time.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GeneratorNode {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The generator: a built-in by its short name (`fractal-noise`) or any generator by its full
    /// id, under `effect`, with its parameters by name.
    #[cfg_attr(feature = "schema", schemars(schema_with = "generator_use_reference"))]
    pub generator: EffectUse,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

#[cfg(feature = "schema")]
fn generator_use_reference(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({ "$ref": "#/$defs/GeneratorUse" })
}

/// Timed text.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "CaptionsNode"))]
#[serde(deny_unknown_fields)]
pub struct Captions {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Cues as given, in seconds from the node's start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<Cue>,
    /// Words with their times, as speech recognition gives them, grouped into cues of up to
    /// `max_chars` characters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Cue>,
    /// A SubRip (`.srt`) or WebVTT (`.vtt`) file, read by the binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// SubRip text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub srt: Option<String>,
    /// WebVTT text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vtt: Option<String>,
    /// How the captions look. Default `outline`.
    #[serde(default)]
    pub style: CaptionStyle,
    /// The longest cue `words` are grouped into, in characters; only with `words`. Default 32 on
    /// a tall canvas, 42 on a wide one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u32>,
    /// Font size in pixels. Default: the theme's caption size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<Size>,
    /// Text color. Default: the theme's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<SolidColor>,
    /// The color `karaoke` and `pop` give the word being said; only with one of these styles.
    /// Default: the theme's accent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<SolidColor>,
    /// Each speaker's look, keyed by a WebVTT voice or a cue's `speaker`; it overrides the
    /// style.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub speakers: BTreeMap<String, SpeakerLook>,
    /// Where the text's middle lies, as a fraction of the canvas height. Default depends on the
    /// style and the canvas's shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<f32>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

/// Text over an interval.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Cue {
    /// Start in seconds.
    pub start: f64,
    /// End in seconds.
    pub end: f64,
    /// The text.
    pub text: String,
    /// Who says it: a key of the captions' `speakers` gives the cue its look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
}

/// How one speaker's captions look.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SpeakerLook {
    /// Their text color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<SolidColor>,
    /// Where their text's middle lies, as fractions of the canvas, `(0, 0)` top-left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<alpha2_model::Vec2>,
}

/// How captions look.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum CaptionStyle {
    /// Text with a dark band around the glyphs, near the bottom.
    #[default]
    Outline,
    /// Text on a panel behind each line, near the bottom.
    Boxed,
    /// Text centered on a translucent bar across the canvas near the bottom, shown as long as
    /// the captions.
    BarBottom,
    /// Larger outlined text a little below the middle, as short-form video draws it.
    BoldCenter,
    /// White text with a black stroke and a soft shadow, near the bottom.
    Bold,
    /// `bold`, each word turning the highlight color as it is said. Needs word times (`words`
    /// or WebVTT inline timestamps), else draws as `bold`.
    Karaoke,
    /// `bold`, the word being said growing a little in the highlight color. Needs word times.
    Pop,
}

/// A layout generator.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Layout {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The root box, as a project's layout generator writes it.
    pub root: Box<LayoutNode>,
    /// The pictures its `image` boxes show, by the name a box gives as `input`; at most 8, each
    /// shown by a box. Each is drawn over the layout's time as a group draws its children and
    /// shown at the canvas's size, except a `media` node of a still image that sets nothing but
    /// its `path` (and `id`, `kind`), which is shown as the image itself, at its own size.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, Node>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// Where in its area the picture or text lies. Default `center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

/// A sound file.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Audio {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The file.
    pub path: String,
    /// Where in the file it starts, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_start: Option<f64>,
    /// Where in the file it ends, in seconds; past the end of the file it ends there. Default:
    /// its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_end: Option<f64>,
    /// Plays the file again from its start while the node lasts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub r#loop: bool,
    /// Linear gain. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    /// Seconds of fade in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    /// Seconds of fade out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    /// The `id` of a node (or `body`) whose sound this ducks under, wherever the node stands, a
    /// group included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck_under: Option<String>,
    /// How far ducking lowers it, in dB (negative); only with `duck_under`. Default -12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck_depth_db: Option<f32>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

/// Part of a project at its own times.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Raw {
    /// Sources its tracks read. Ids must not collide with the compiler's (`s1`, `s2`, ...); a
    /// `src-` prefix keeps them apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<MediaSource>,
    /// Tracks drawn over what comes before, at timeline times.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    /// Compositions its clips show.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compositions: Vec<Composition>,
    /// Each file a media source of the fragment reads, by source id: the export's assets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, String>,
}

/// Stills or clips in turn.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Slideshow {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The slides.
    pub items: Vec<MediaItem>,
    /// How long each slide shows, transitions included, in seconds; not with `fit_to`. Default:
    /// `fit_to`'s length shared out, else the theme's still length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    /// A sound file whose length the slides share out. It is not played; add it as a music bed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit_to: Option<String>,
    /// What joins slides. Default `theme`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionChoice>,
    /// How far each slide zooms in over its time, as a multiple (1.15 ends 15% larger). Default
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ken_burns: Option<f32>,
    /// How slides fill the canvas. Default `cover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    /// When it starts in its parent; its length is the slides'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
}

/// A video under its captions.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CaptionedVideo {
    /// The node's name, for other nodes to refer to. Its sound is the video's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The video.
    pub video: MediaItem,
    /// The captions, timed from the video's start.
    pub captions: Box<Captions>,
    /// How the video fills the canvas. Default `cover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    /// When it starts in its parent; it ends with the video. A still or a looped video without a
    /// `duration` lasts as long as the captions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
}

/// Music under the video.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MusicBed {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The file.
    pub path: String,
    /// Linear gain. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    /// Seconds of fade in. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    /// Seconds of fade out at the end. Default 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    /// The `id` of a node (or `body`) whose sound it ducks under, wherever the node stands, a
    /// group included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck_under: Option<String>,
    /// How far ducking lowers it, in dB (negative); only with `duck_under`. Default -12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck_depth_db: Option<f32>,
    /// Plays the file again from its start while the video lasts. Default true.
    #[serde(default = "yes")]
    pub r#loop: bool,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

const fn yes() -> bool {
    true
}

/// A timing curve: a name, a CSS easing function, a spring or a project easing object.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum EasingChoice {
    /// A name or a CSS easing function. The names are `linear`, `ease`, `ease-in`, `ease-out`,
    /// `ease-in-out`, `step-start`, `step-end`, and `ease-in-`, `ease-out-` or `ease-in-out-`
    /// before `sine`, `quad`, `cubic`, `quart`, `quint`, `expo`, `circ`, `back`, `elastic` or
    /// `bounce`. The functions are `cubic-bezier(x1, y1, x2, y2)`, `steps(count)`,
    /// `steps(count, position)` with a CSS position word, and `linear(...)` whose points start
    /// at 0, end at 1 and rise in input.
    Named(String),
    /// A spring.
    Spring(SpringChoice),
    /// A project easing.
    Curve(Easing),
}

/// A mass on a damped spring, released toward its target. The easing is the spring's motion
/// over the time it takes to stay within a thousandth of the target; an entrance or exit
/// without a `duration` lasts that long.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SpringChoice {
    /// `spring`.
    #[serde(rename = "type")]
    pub kind: SpringKind,
    /// The mass, above 0. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mass: Option<f64>,
    /// The spring constant, above 0.
    pub stiffness: f64,
    /// The damping coefficient, above 0.
    pub damping: f64,
    /// The velocity at the start, in distances to the target per second. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<f64>,
}

/// The tag of a [`SpringChoice`].
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SpringKind {
    /// A spring.
    Spring,
}

/// A value over a node's time: a constant, a ramp from one value to another, or keys. Times are
/// seconds from the node's start.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Anim<T> {
    /// From `from` to `to`.
    Ramp(Ramp<T>),
    /// Through keyed values.
    Keys(Keys<T>),
    /// One value throughout.
    Value(T),
}

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Anim<T> {
    // An object with `keys` is keys and one with `from` a ramp; anything else is a value. Ramps
    // and keys are objects only, as the schema says, though serde reads a struct from an array.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let object = value.as_object();
        if object.is_some_and(|object| object.contains_key("keys")) {
            serde_json::from_value(value).map(Anim::Keys)
        } else if object.is_some_and(|object| object.contains_key("from")) {
            serde_json::from_value(value).map(Anim::Ramp)
        } else if value.is_array() && !accepts_array::<T>() {
            return Err(D::Error::custom(
                "expected a value, `{from, to}` or `{keys}`, not an array",
            ));
        } else {
            serde_json::from_value(value).map(Anim::Value)
        }
        .map_err(D::Error::custom)
    }
}

/// Whether `T` itself is written as an array, as a vector value is.
fn accepts_array<T: serde::de::DeserializeOwned>() -> bool {
    serde_json::from_value::<T>(serde_json::json!([0, 0])).is_ok()
        || serde_json::from_value::<T>(serde_json::json!([0, 0, 0, 0])).is_ok()
}

/// A change from one value to another; before it the value is `from`, after it `to`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Ramp<T> {
    /// The value at the start.
    pub from: T,
    /// The value at the end.
    pub to: T,
    /// The timing curve. Default linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<EasingChoice>,
    /// When it starts. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// How long it lasts. Default: to the node's end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

/// Values at times; the value holds before the first and after the last.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Keys<T> {
    /// The keys, in increasing time; at least one.
    pub keys: Vec<Key<T>>,
    /// What the value does before the first key: `hold` (the default), `linear`, `repeat`,
    /// `repeat_offset` or `ping_pong`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Extrapolation>,
    /// What the value does after the last key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Extrapolation>,
}

/// One keyed value.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Key<T> {
    /// Seconds from the node's start.
    pub t: f64,
    /// The value.
    pub v: T,
    /// The timing curve to the next key. Default linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<EasingChoice>,
}

/// An entrance or exit, timed from the node's own start or back from its own end.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Motion {
    /// What moves: `fade` (opacity alone), `rise` (a slide up), `slide` (toward `direction`) or
    /// `scale` (from `size` times its size). `rise`, `slide` and `scale` fade too unless `fade`
    /// is false.
    #[serde(rename = "type")]
    pub kind: MotionKind,
    /// Length in seconds; 0 is no motion. Default: the theme's fade length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// The timing curve. Default linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub easing: Option<EasingChoice>,
    /// Which way a `slide` travels, entering into place and leaving out of it. Default `up`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    /// How far a `rise` or `slide` travels, in pixels. Default: the theme's margin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    /// The size a `scale` enters from or exits to, as a multiple of its own. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    /// Whether a `rise`, `slide` or `scale` also fades. Default true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<bool>,
}

/// What an entrance or exit moves.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MotionKind {
    /// Opacity alone.
    Fade,
    /// A slide up.
    Rise,
    /// A slide toward `direction`.
    Slide,
    /// A change of size about the node's own anchor.
    Scale,
}

/// A direction of travel on the canvas.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Toward the top.
    #[default]
    Up,
    /// Toward the bottom.
    Down,
    /// Toward the left.
    Left,
    /// Toward the right.
    Right,
}

/// A text revealed a unit at a time. Each unit changes over `duration` along `easing`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Reveal {
    /// The unit: `character` (characters other than white space), `word` (words holding a letter
    /// or digit) or `line` (laid-out lines).
    pub by: RevealUnit,
    /// How each unit appears: `fade`, or `rise` (fading in while moving up). Default `fade`.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RevealKind>,
    /// Seconds between one unit's start and the next's. Default half the duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stagger: Option<f64>,
    /// Seconds each unit takes. 0 shows the text at once. Default: a spring's settling time, else
    /// the theme's fade length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// How far a `rise` moves, in pixels. Default half the font size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    /// The timing curve of each unit's change. A curve past its end carries a `rise` past its
    /// place; the fade stops at full and none. Default linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub easing: Option<EasingChoice>,
    /// The order the units come in: `forward`, `reverse`, `from_center`, `from_edges` or
    /// `random`. Default `forward`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<RangeOrder>,
    /// Seeds the `random` order. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

/// The unit a text is revealed by.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RevealUnit {
    /// Characters other than white space; white space shows throughout.
    Character,
    /// Words that hold a letter or digit; other characters show throughout.
    Word,
    /// Laid-out lines.
    Line,
}

/// How a revealed unit appears.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RevealKind {
    /// Opacity alone.
    Fade,
    /// Fading in while moving up.
    Rise,
}

/// A number counting from `start` to `end`, shown as text that changes on the frame grid.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Counter {
    /// The node's name, for other nodes to refer to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The value it counts from.
    pub start: f64,
    /// The value it counts to.
    pub end: f64,
    /// Seconds the count takes from the node's start, at most 100,000 frames; it then holds
    /// `end`. Default: the node's whole length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_duration: Option<f64>,
    /// The timing curve of the count. Default linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub easing: Option<EasingChoice>,
    /// How the number is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<NumberFormat>,
    /// The theme style it starts from. Default `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextRole>,
    /// Font size in pixels, or a theme length. Default: the style's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<Size>,
    /// Family. Default: the theme's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Color. Default: the theme's text color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<SolidColor>,
    /// Bands around the glyphs, as a text node's `strokes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strokes: Vec<TextStroke>,
    /// Shadows of the glyphs, as a text node's `shadows`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadows: Vec<TextShadow>,
    /// Opacity, 0..=1. Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    /// Length in seconds. Default: the node's own length, else what its parent gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inset: Option<Inset>,
    /// Where in its area the number lies. Default `center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// How it comes in at its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    /// How it goes out, ending at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Motion>,
}

/// How a counter writes its number.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NumberFormat {
    /// Digits after the decimal point, at most 6. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u32>,
    /// Put between each group of three integer digits, as `,`. Default none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thousands: Option<String>,
    /// The decimal point. Default `.`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<String>,
    /// Text before the number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Text after the number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
}
