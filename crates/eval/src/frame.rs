use crate::{EffectParamValue, SampleContext, sample_effect_param};
use alpha2_media::SourceId;
use alpha2_model::{
    BlendSpace, ClipBlendMode, ClipEffect, ClipId, EffectResourceId, Generator, Matte, Rgb,
    ShapeMask, TextStyle, TrackId, Vec2,
};
use alpha2_time::{FrameRate, MediaTime};

/// A timestamp-specific composition description with no GPU handles.
///
/// Identities and authored effects are borrowed from the [`crate::ActiveIndex`] (`'a`), so
/// evaluating a frame copies none of them.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameDesc<'a> {
    /// Timestamp evaluated on the project timeline.
    pub time: MediaTime,
    /// Opaque color under every visual layer, or `None` for transparent black (alpha output).
    pub background: Option<Rgb>,
    /// The space in which blend modes are evaluated.
    pub blend_space: BlendSpace,
    /// The project canvas in pixels, which effects sized in project pixels refer to; `None`
    /// draws them at the render size.
    pub canvas: Option<(u32, u32)>,
    /// Active visual clips in composition order.
    pub visual: Vec<ActiveClip<'a>>,
    /// Active audio clips in mix order.
    pub audio: Vec<ActiveClip<'a>>,
    /// Active two-input transitions by start, then track order, then position in their track's
    /// `transitions`. The engine's fold makes the picture independent of this order.
    pub transitions: Vec<ActiveTransition<'a>>,
    /// The cue each caption track shows, in track order.
    pub captions: Vec<ActiveCaption<'a>>,
    /// The shutter that clips with [`ActiveClip::motion`] and transform steps marked for motion
    /// blur are averaged over; `None` draws them as unmarked ones.
    pub shutter: Option<FrameShutter>,
}

/// The shutter of one frame: the project's, the frame it is measured in, and how many samples a
/// runtime lets it average.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FrameShutter {
    /// The project's shutter.
    pub shutter: alpha2_model::Shutter,
    /// The project's frame rate; one of its frames is 360 degrees of the shutter.
    pub frame_rate: FrameRate,
    /// Most samples one layer is averaged from: the shutter's, or fewer where a runtime caps
    /// them. A power of two, at least [`alpha2_model::MIN_SHUTTER_SAMPLES`].
    pub max_samples: u32,
}

impl FrameShutter {
    /// The project's shutter with every sample it allows.
    #[must_use]
    pub const fn new(shutter: alpha2_model::Shutter, frame_rate: FrameRate) -> Self {
        Self {
            shutter,
            frame_rate,
            max_samples: shutter.samples,
        }
    }

    /// This shutter averaging at most `samples` samples, rounded down to a power of two; `None`
    /// when that leaves fewer than [`alpha2_model::MIN_SHUTTER_SAMPLES`], which averages nothing.
    #[must_use]
    pub fn capped(self, samples: u32) -> Option<Self> {
        let max_samples = 1 << self.max_samples.min(samples).checked_ilog2()?;
        (max_samples >= alpha2_model::MIN_SHUTTER_SAMPLES).then_some(Self {
            max_samples,
            ..self
        })
    }

    /// The instant sample `index` of `count` reads for the frame (or composition step) at `time`.
    #[must_use]
    pub fn sample_time(&self, time: MediaTime, index: u32, count: u32) -> MediaTime {
        self.shutter
            .sample_time(time, self.frame_rate, index, count)
    }
}

/// One of the cues a caption track shows at a timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveCaption<'a> {
    /// The caption track.
    pub track_id: &'a TrackId,
    /// The cue's index in [`crate::CaptionStack::cues`].
    pub cue: usize,
    /// The cue's text.
    pub text: &'a alpha2_model::TextContent,
    /// Time since the cue started, which keys its style's animators.
    pub local_time: alpha2_time::MediaTime,
    /// The track style with the cue's (or else its speaker's) named style patch applied.
    pub style: &'a TextStyle,
    /// The cue's row among those of its place on the track, 0 where its style puts it.
    pub row: usize,
    /// Indexes of the lower cues it stands past, shown now or at another moment of the cue.
    pub over: &'a [u32],
    /// Every cue of the track, to measure the lower ones.
    pub stack: &'a std::sync::Arc<crate::CaptionStack>,
    /// How many [`FrameDesc::visual`] clips lie under the caption by track order, counting clips
    /// the frame does not draw ([`ActiveClip::drawn`]) so an undrawn clip never shifts a caption.
    pub layers_below: usize,
}

/// A visible or audible clip mapped to its source timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "each is a fact of its own")]
pub struct ActiveClip<'a> {
    /// Active clip identity.
    pub clip_id: &'a ClipId,
    /// Media source needed for this clip.
    pub source_id: &'a SourceId,
    /// Track containing the clip.
    pub track_id: &'a TrackId,
    /// Source timestamp selected by the clip's time map.
    pub source_time: MediaTime,
    /// Evaluated visual presentation, present only for visual tracks.
    pub visual: Option<EvaluatedVisual>,
    /// The clip's transform when it is marked for motion blur, to sample across the frame's
    /// shutter with [`crate::sample_shutter`]; present only for visual tracks.
    pub motion: Option<&'a alpha2_model::VisualProperties>,
    /// The composition that builds the clip's picture; `None` shows the source as is.
    pub composition: Option<crate::ActiveComposition<'a>>,
    /// Artistic blend operation used by visual composition.
    pub blend_mode: ClipBlendMode,
    /// Whether a runtime may keep and reuse the clip's rendered picture.
    pub cache: alpha2_model::CacheIntent,
    /// What the clip shows between two frames of its source; `Hold` for a source without frames.
    pub frame_interpolation: alpha2_model::FrameInterpolation,
    /// Shape masks in order. Evaluate outlines with [`crate::evaluate_geometry`] and feathers with
    /// [`crate::sample_scalar`] at the frame's time.
    pub masks: &'a [ShapeMask],
    /// The clip whose picture sets where this one is visible.
    pub matte: Option<&'a Matte>,
    /// Whether this clip is another clip's matte, drawn only into that matte.
    pub is_matte: bool,
    /// Whether the frame needs the clip's picture: the clip can be seen
    /// ([`EvaluatedVisual::is_visible`], at any shutter sample when it is marked for motion blur),
    /// is a side of a running transition, or is the matte of a drawn clip. A matte is drawn for no
    /// other reason. A clip under one that covers the canvas ([`OpaqueSource`]) is not drawn. A
    /// clip that is not drawn needs no source and changes no pixel.
    pub drawn: bool,
    /// As [`Self::drawn`], but also true for a clip that one covering the canvas hides.
    pub shown: bool,
    /// Whether an opaque generated fill that covers the canvas lies over the clip or, for a matte,
    /// over every shown clip it is the matte of. It follows from the project alone, without
    /// [`OpaqueSource`].
    pub covered: bool,
    /// Whether this is the clip of a host picture that hides what lies under it
    /// ([`OpaqueSource`]); at most one of a frame is.
    pub covers: bool,
    /// Whether the clip is an adjustment clip: it has no picture, and its composition's clip steps
    /// read the scene composited beneath it. It has no generator, plan, source composition or
    /// correction, and needs only the frames its composition's media steps read.
    pub adjustment: bool,
    /// Generated source content, drawn at `source_time` with no host frame.
    pub generator: Option<&'a Generator>,
    /// Planned shapes or layout generator tree, to evaluate at `source_time`.
    pub plan: Option<&'a crate::GeneratorPlan>,
    /// For a composition source, its composition at the clip's source time (no host frame).
    pub source_composition: Option<crate::ActiveComposition<'a>>,
    /// What the clip's timeline-time values (its masks) read data through.
    pub data: SampleContext<'a>,
    /// The correction drawn between the clip's finished picture and its visual, when it has one
    /// with a value at this time.
    pub correction: Option<crate::Correction>,
}

impl ActiveClip<'_> {
    /// Whether the clip draws its own host-supplied source frame at the frame's own time.
    #[must_use]
    pub fn needs_source(&self) -> bool {
        self.has_host_picture()
            && self
                .composition
                .is_none_or(|composition| composition.plan().uses_clip())
    }

    /// Whether the clip's picture is a host-supplied frame: not the scene beneath an adjustment
    /// clip, a generator's drawing or a composition source.
    #[must_use]
    pub const fn has_host_picture(&self) -> bool {
        !self.adjustment && self.generator.is_none() && self.source_composition.is_none()
    }
}

/// Visual properties evaluated at one timeline timestamp.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct EvaluatedVisual {
    /// Normalized output translation.
    pub position: Vec2,
    /// Normalized source anchor.
    pub anchor: Vec2,
    /// Per-axis scale.
    pub scale: Vec2,
    /// Clockwise rotation in degrees.
    pub rotation_degrees: f32,
    /// Opacity from zero to one.
    pub opacity: f32,
}

impl EvaluatedVisual {
    /// Whether a layer placed like this covers any of the canvas: its opacity is above zero and
    /// neither axis of its scale is zero.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.opacity > 0.0 && self.scale.x.abs() > f32::EPSILON && self.scale.y.abs() > f32::EPSILON
    }
}

/// The displayed shape of a source whose pictures are opaque, as the host read it from the file it
/// decodes ([`crate::ActiveIndex::set_opaque_sources`]).
///
/// A clip shown plainly from such a source covers the canvas when their shapes are equal; the
/// clips, transitions and captions under it are then not drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpaqueSource {
    /// Picture size, after its orientation.
    pub size: (u32, u32),
    /// Width to height of one pixel, after the picture's orientation.
    pub pixel_aspect: (u32, u32),
}

impl OpaqueSource {
    /// Whether the picture, fitted into a `width` by `height` canvas, leaves no border.
    #[must_use]
    pub fn fills(&self, (width, height): (u32, u32)) -> bool {
        let product = |factors: [u32; 3]| factors.map(u128::from).iter().product::<u128>();
        let shown = product([self.size.0, self.pixel_aspect.0, height]);
        shown > 0 && shown == product([self.size.1, self.pixel_aspect.1, width])
    }
}

/// A source-frame request emitted for host prefetch and decode scheduling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameNeed {
    /// Clip consumer that owns the sequential decoder cursor.
    ///
    /// Multiple clips may read the same source at unrelated timestamps. Hosts
    /// must not make those clips share one seek position.
    pub clip_id: ClipId,
    /// The composition step reading the source, if not the clip at the frame's own time: its
    /// [`crate::Step::node`] path, prefixed with `/` for steps of a composition source. Each
    /// (clip, reader) pair keeps its own decoder cursor.
    pub reader: Option<alpha2_model::NodeId>,
    /// Source to decode or retrieve.
    pub source_id: SourceId,
    /// Timestamp requested on the source timeline.
    pub media_time: MediaTime,
    /// The host also supplies the frame after the one presented at `media_time`, and both frames'
    /// presentation times.
    pub following: bool,
    /// How many times smaller than the canvas, per axis, the picture may be stored
    /// ([`crate::SourceReductions`]).
    pub reduction: u32,
    /// Whether clips or captions under this picture were left out because an [`OpaqueSource`] says
    /// it fills the canvas; at most one need of a frame is so. If the decoded picture does not
    /// fill it, the host calls [`crate::ActiveIndex::withdraw_opaque_source`] and asks again.
    pub covers: bool,
}

/// A transition evaluated at one timeline timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveTransition<'a> {
    /// Clip sampled at progress zero.
    pub from_clip: &'a ClipId,
    /// Clip sampled at progress one.
    pub to_clip: &'a ClipId,
    /// Versioned shader invocation, with parameters sampled at the frame's time.
    pub effect: ActiveEffect<'a>,
    /// Eased progress in the inclusive unit interval.
    pub progress: f32,
}

/// One effect invocation at one timestamp (timeline time for transitions, composition time for
/// composition steps).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveEffect<'a> {
    effect: &'a ClipEffect,
    time: MediaTime,
    context: SampleContext<'a>,
}

impl<'a> ActiveEffect<'a> {
    /// The invocation `effect` sampled at `time`, with data bindings read through `context`.
    #[must_use]
    pub const fn new(effect: &'a ClipEffect, time: MediaTime, context: SampleContext<'a>) -> Self {
        Self {
            effect,
            time,
            context,
        }
    }

    /// Stable effect definition identifier.
    #[must_use]
    pub fn id(&self) -> &'a str {
        &self.effect.id
    }

    /// Exact effect definition version.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.effect.version
    }

    /// Every authored parameter sampled at this timestamp. Omitted ones use definition defaults.
    pub fn params(&self) -> impl Iterator<Item = (&'a str, EffectParamValue)> + 'a {
        let time = self.time;
        let context = self.context;
        self.effect.params.iter().map(move |(name, animation)| {
            (
                name.as_str(),
                sample_effect_param(animation, time, &context),
            )
        })
    }

    /// One parameter sampled at this timestamp, if the invocation sets it.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<EffectParamValue> {
        self.effect
            .params
            .get(name)
            .map(|animation| sample_effect_param(animation, self.time, &self.context))
    }

    /// Named external resources matched against the effect definition.
    pub fn resources(&self) -> impl Iterator<Item = (&'a str, &'a EffectResourceId)> + 'a {
        self.effect
            .resources
            .iter()
            .map(|(name, id)| (name.as_str(), id))
    }

    /// The authored invocation, with its parameters unevaluated.
    #[must_use]
    pub const fn authored(&self) -> &'a ClipEffect {
        self.effect
    }
}
