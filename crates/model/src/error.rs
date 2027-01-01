use crate::{
    AudioNodeRef, BusId, ClipId, CompositionId, DataSetId, EffectProblem, EffectResourceId, NodeId,
    TrackId,
};
use alpha2_media::SourceId;
use std::fmt;

/// What holds the shape or layout a [`ModelError::InvalidShape`] or
/// [`ModelError::InvalidLayout`] names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShapeOwner {
    /// A generated source's shapes or layout generator.
    Source(SourceId),
    /// A clip's masks.
    Clip(ClipId),
    /// A composition node's shapes or layout generator, or its masks.
    Node {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
    },
}

impl fmt::Display for ShapeOwner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(source) => write!(formatter, "source {source}"),
            Self::Clip(clip) => write!(formatter, "clip {clip}"),
            Self::Node { composition, node } => {
                write!(formatter, "composition {composition} node {node}")
            }
        }
    }
}

/// What holds the value a [`ModelError::InvalidDataBinding`] names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataOwner {
    /// A clip's visual, masks or audio.
    Clip(ClipId),
    /// A track's bus or caption track.
    Track(TrackId),
    /// The master bus.
    Master,
    /// A bus.
    Bus(BusId),
    /// A timeline transition's effect.
    Transition {
        /// Its track.
        track: TrackId,
        /// Its first clip.
        from: ClipId,
        /// Its second clip.
        to: ClipId,
    },
    /// A composition node's settings.
    Node {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
    },
    /// A generated source's tree.
    Source(SourceId),
}

impl fmt::Display for DataOwner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clip(clip) => write!(formatter, "clip {clip}"),
            Self::Track(track) => write!(formatter, "track {track}"),
            Self::Master => formatter.write_str("the master bus"),
            Self::Bus(bus) => write!(formatter, "bus {bus}"),
            Self::Transition { track, from, to } => {
                write!(formatter, "track {track} transition {from} to {to}")
            }
            Self::Node { composition, node } => {
                write!(formatter, "composition {composition} node {node}")
            }
            Self::Source(source) => write!(formatter, "source {source}"),
        }
    }
}

/// What holds the effect a [`ModelError::InvalidEffect`] names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EffectOwner {
    /// A composition's effect, transition, generator or group node.
    Node {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
    },
    /// A timeline transition.
    Transition {
        /// Its track.
        track: TrackId,
        /// The clip at progress zero.
        from: ClipId,
        /// The clip at progress one.
        to: ClipId,
    },
    /// A generated source's effect generator.
    Source(SourceId),
}

impl fmt::Display for EffectOwner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node { composition, node } => {
                write!(formatter, "composition {composition} node {node}")
            }
            Self::Transition { track, from, to } => {
                write!(
                    formatter,
                    "the transition from {from} to {to} on track {track}"
                )
            }
            Self::Source(source) => write!(formatter, "source {source}"),
        }
    }
}

impl fmt::Display for EffectProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBuiltin => formatter.write_str("is not a built-in"),
            Self::Version { expected } => write!(formatter, "needs version {expected}"),
            Self::Kind => formatter.write_str("is used as the wrong kind"),
            Self::UnknownParam(name) => write!(formatter, "has no parameter {name}"),
            Self::InvalidParam(name) => {
                write!(
                    formatter,
                    "has a parameter {name} of the wrong type or out of range"
                )
            }
            Self::Inputs => formatter.write_str("does not get exactly its declared inputs"),
            Self::Resources => formatter.write_str("does not get exactly its declared resources"),
        }
    }
}

/// A document invariant violation.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ModelError {
    /// This build cannot interpret the document version.
    UnsupportedSchemaVersion {
        /// Version found in the decoded document.
        found: u32,
    },
    /// The project has more than [`crate::MAX_DATA_SETS`] data sets.
    TooManyDataSets {
        /// Data sets in the document.
        found: usize,
        /// Largest accepted count.
        maximum: usize,
    },
    /// Two data sets share one ID.
    DuplicateDataSetId(DataSetId),
    /// A data set breaks a rule of its kind.
    InvalidDataSet {
        /// The data set.
        data: DataSetId,
        /// What is wrong.
        problem: crate::DataProblem,
    },
    /// A data binding, correction or caption words reference is unusable where it sits.
    InvalidDataBinding {
        /// What holds it.
        owner: DataOwner,
        /// The property, like `visual.position`, `masks[0].feather`, `effect.params.radius`,
        /// `visual.correction` or `captions.from_words`.
        at: String,
        /// What is wrong.
        problem: crate::BindingProblem,
    },
    /// At least one ID was empty.
    EmptyIdentifier,
    /// An ID is longer than [`crate::MAX_ID_BYTES`].
    IdentifierTooLong,
    /// Two sources share one ID.
    DuplicateSourceId(SourceId),
    /// Two effect resources share one ID.
    DuplicateEffectResourceId(EffectResourceId),
    /// Two tracks share one ID.
    DuplicateTrackId(TrackId),
    /// Two clips share one ID.
    DuplicateClipId(ClipId),
    /// A source locator was empty.
    EmptyLocator {
        /// Source whose locator was empty.
        source: SourceId,
    },
    /// A still image source says it has audio, which no image holds.
    AudioOnImage {
        /// The image source.
        source: SourceId,
    },
    /// A source's provider does not fit it (wrong source kind, audio, or incoherent settings),
    /// or a generated source has one.
    InvalidProvider {
        /// The source.
        source: SourceId,
    },
    /// A source's fingerprint is malformed, or a generated source has one.
    InvalidFingerprint {
        /// The source.
        source: SourceId,
    },
    /// A source's `made_by` is malformed, or a non-host-supplied source has one.
    InvalidSourceMadeBy {
        /// The source.
        source: SourceId,
    },
    /// A source declares a color whose dynamic range contradicts its transfer (HDR is exactly a
    /// PQ or HLG transfer).
    ContradictoryColor {
        /// The source.
        source: SourceId,
    },
    /// A generated source has no valid generator, or has a locator, color metadata or audio; or
    /// another source has a generator.
    InvalidGenerator {
        /// The source.
        source: SourceId,
    },
    /// A shapes content tree or mask outline breaks a limit, has a value out of range, or has
    /// keyframes that cannot interpolate.
    InvalidShape {
        /// What holds the shape.
        owner: ShapeOwner,
        /// Where the problem lies, like `items[2].items[0].path` or `masks[1].shape.size`.
        at: String,
        /// What is wrong there.
        problem: crate::ShapeProblem,
    },
    /// A layout tree breaks a limit or structure rule, has a value out of range, or has
    /// keyframes that cannot interpolate.
    InvalidLayout {
        /// What holds the layout.
        owner: ShapeOwner,
        /// Where in it the problem lies, like `root.children[2].padding`.
        at: String,
        /// What is wrong there.
        problem: crate::LayoutProblem,
    },
    /// A text generator's run has a style out of range once applied, or the runs draw in more
    /// than [`crate::MAX_TEXT_FONT_SELECTIONS`] font selections or set more than
    /// [`crate::MAX_TEXT_RUN_SHADOW_LISTS`] shadow lists from this run on.
    InvalidTextRunStyle {
        /// What holds the text generator.
        owner: ShapeOwner,
        /// The run's position among the text's runs.
        run: usize,
    },
    /// An effect resource locator was empty.
    EmptyEffectResourceLocator {
        /// Resource whose locator was empty.
        resource: EffectResourceId,
    },
    /// A clip effect references an absent effect resource.
    UnknownEffectResource {
        /// Clip containing the reference.
        clip: ClipId,
        /// Missing resource identity.
        resource: EffectResourceId,
    },
    /// A clip has an empty source or timeline range.
    EmptyClipRange {
        /// Clip with an empty range.
        clip: ClipId,
    },
    /// A clip starts before the project or source timeline origin.
    NegativeClipRange {
        /// Clip with a negative range start.
        clip: ClipId,
    },
    /// Two clips overlap without one transition covering their intersection.
    OverlappingClips {
        /// Track containing the overlap.
        track: TrackId,
        /// First overlapping clip.
        first: ClipId,
        /// Second overlapping clip.
        second: ClipId,
    },
    /// A clip refers to an absent source.
    UnknownClipSource {
        /// Clip containing the absent source reference.
        clip: ClipId,
        /// Referenced source that was not in the project.
        source: SourceId,
    },
    /// A source cannot be placed on the selected track kind.
    IncompatibleClipSource {
        /// Clip containing the incompatible reference.
        clip: ClipId,
        /// Track that cannot accept the source kind.
        track: TrackId,
        /// Source with the incompatible kind.
        source: SourceId,
    },
    /// A visual clip has non-finite values, invalid opacity, or unordered keyframes.
    InvalidVisualProperties {
        /// Clip containing the invalid presentation data.
        clip: ClipId,
    },
    /// A clip has an invalid gain, pan, fade, or audio effect parameter.
    InvalidAudioProperties {
        /// Clip containing the invalid audio data.
        clip: ClipId,
    },
    /// A track bus has an invalid gain, pan or effect parameter, or too many sends.
    InvalidTrackAudio {
        /// Track containing the invalid bus data.
        track: TrackId,
    },
    /// The project master bus has an invalid gain, effect, or limiter parameter.
    InvalidMasterAudio,
    /// A bus has an invalid gain, pan or effect parameter, or too many sends.
    InvalidAudioBus {
        /// Bus containing the invalid data.
        bus: BusId,
    },
    /// A send has an invalid gain.
    InvalidAudioSend {
        /// Track or bus the send is on.
        from: AudioNodeRef,
        /// Bus the send names.
        to: BusId,
    },
    /// An output or send names a bus the project does not have.
    UnknownAudioBus {
        /// Track or bus whose output or send it is.
        from: AudioNodeRef,
        /// The missing bus.
        bus: BusId,
    },
    /// Two buses share an id.
    DuplicateAudioBus {
        /// The repeated id.
        bus: BusId,
    },
    /// Outputs, sends and effect keys lead from a track or bus back to itself.
    AudioRoutingCycle {
        /// The first track or bus, in document order, on a cycle.
        node: AudioNodeRef,
    },
    /// The project holds more buses than [`crate::MAX_AUDIO_BUSES`].
    TooManyAudioBuses {
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// An effect's `sidechain` names a track or bus the project does not have.
    UnknownAudioSidechain {
        /// Track or bus whose effect it is; `None` is the master.
        owner: Option<AudioNodeRef>,
        /// The missing track or bus.
        sidechain: AudioNodeRef,
    },
    /// A clip names an absent composition.
    UnknownComposition {
        /// The clip.
        clip: ClipId,
        /// The composition it names.
        composition: CompositionId,
    },
    /// A clip's composition has a non-positive scale, reaches a composition time past
    /// [`alpha2_time::MAX_SERIALIZED_TICKS`] before the clip ends, or is on an audio clip.
    InvalidClipComposition {
        /// The clip.
        clip: ClipId,
    },
    /// Two compositions share one ID.
    DuplicateCompositionId(CompositionId),
    /// A node ID contains `/`, which is reserved for joining the IDs of inlined group and media
    /// nodes.
    InvalidNodeId {
        /// The composition.
        composition: CompositionId,
        /// The node ID.
        node: NodeId,
    },
    /// Two nodes of one composition share an ID.
    DuplicateNodeId {
        /// The composition.
        composition: CompositionId,
        /// The repeated node ID.
        node: NodeId,
    },
    /// A composition has more nodes than the renderer will schedule.
    TooManyCompositionNodes {
        /// The composition.
        composition: CompositionId,
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// A node has an invalid setting: effect identity, version, parameter or value; transform,
    /// progress, opacity or mask out of range; too many merge layers or masks; or a bypass on a
    /// node without inputs.
    InvalidNode {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
    },
    /// A node input names a node its composition does not have.
    UnknownNodeInput {
        /// The composition.
        composition: CompositionId,
        /// The node whose input it is.
        node: NodeId,
        /// The input: `input`, `from`, `to`, `matte`, `layers[i]`, or `inputs[i]`.
        input: String,
        /// The node named.
        target: NodeId,
    },
    /// A node depends on its own output.
    CompositionCycle {
        /// The composition.
        composition: CompositionId,
        /// A node on the cycle.
        node: NodeId,
    },
    /// A composition's output names a node it does not have.
    UnknownCompositionOutput {
        /// The composition.
        composition: CompositionId,
        /// The node named.
        node: NodeId,
    },
    /// A media node names an absent source or one that is not visual.
    InvalidNodeSource {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
        /// The source named.
        source: SourceId,
    },
    /// A media node's time map cannot be played: a `start` beside it, or unusable keyframes.
    InvalidNodeTimeMap {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
        /// What is wrong with it.
        problem: crate::NodeTimeMapProblem,
    },
    /// A composition's group inputs are unnamed, repeated or too many, or a control names no
    /// effect setting of its nodes or repeats one.
    InvalidCompositionPorts {
        /// The composition.
        composition: CompositionId,
    },
    /// A group node names an absent composition.
    UnknownGroupComposition {
        /// The composition holding the group node.
        composition: CompositionId,
        /// The group node.
        node: NodeId,
        /// The composition it names.
        target: CompositionId,
    },
    /// A time offset node reads what has no other time.
    InvalidTimeOffset {
        /// The composition.
        composition: CompositionId,
        /// The time offset node.
        node: NodeId,
        /// What its input reaches.
        problem: crate::TimeOffsetProblem,
    },
    /// A composition uses itself through group nodes or composition sources.
    CompositionUsesItself {
        /// A composition on the loop.
        composition: CompositionId,
    },
    /// Compositions nest, through group nodes, composition sources or time offset nodes, more
    /// than [`crate::MAX_COMPOSITION_DEPTH`] deep.
    CompositionNestedTooDeep {
        /// The first such composition, in document order.
        composition: CompositionId,
        /// Deepest supported nesting.
        maximum: usize,
    },
    /// The compositions draw more than [`crate::MAX_INLINED_NODES`] nodes, counting each group
    /// node and composition-source media node as the nodes it draws and each time offset node
    /// as the nodes it draws again.
    TooManyInlinedNodes {
        /// Largest supported count.
        maximum: usize,
    },
    /// The clips at one instant draw more than [`crate::MAX_FRAME_INLINED_NODES`] composition
    /// nodes together.
    FrameDrawsTooManyNodes {
        /// The first clip, in document order, starting at the first such instant.
        clip: ClipId,
        /// The nodes the clips at that instant draw.
        found: u64,
        /// Largest supported count.
        maximum: usize,
    },
    /// A composition source names an absent composition, or has what only a host-supplied
    /// source has.
    InvalidCompositionSource {
        /// The source.
        source: SourceId,
    },
    /// An adjustment source has more than an ID and its kind: a locator, generator,
    /// composition, color, fingerprint, provider, `made_by` or audio.
    InvalidAdjustmentSource {
        /// The source.
        source: SourceId,
    },
    /// A transition from or to an adjustment clip is not `alpha2.transition.fade`.
    InvalidAdjustmentTransition {
        /// The track holding the transition.
        track: TrackId,
        /// The adjustment clip it names, its `from_clip` first.
        clip: ClipId,
    },
    /// An effect, transition or generator under [`crate::BUILTIN_EFFECT_PREFIX`] that does not
    /// match its built-in definition.
    InvalidEffect {
        /// Where it is used.
        owner: Box<EffectOwner>,
        /// The effect id.
        id: String,
        /// How it fails its definition.
        problem: EffectProblem,
    },
    /// A node's effect references an absent effect resource.
    UnknownNodeResource {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
        /// The resource named.
        resource: EffectResourceId,
    },
    /// A generated source's effect generator references an absent effect resource.
    UnknownSourceResource {
        /// The source.
        source: SourceId,
        /// The resource named.
        resource: EffectResourceId,
    },
    /// A clip has more than [`crate::MAX_CLIP_MASKS`] masks, a mask with a negative or
    /// non-finite value, or masks on an audio track.
    InvalidClipMask {
        /// Clip carrying the invalid mask.
        clip: ClipId,
    },
    /// A caption track has no captions, has clips or transitions, or has invalid cues or style;
    /// or another track has captions.
    InvalidCaptions {
        /// The track.
        track: TrackId,
    },
    /// A caption cue names a style its track does not have.
    UnknownCaptionStyle {
        /// The track.
        track: TrackId,
        /// The cue's position among the track's cues.
        cue: usize,
        /// The style it names.
        name: String,
    },
    /// A caption cue's style (its track's with the cue's patch applied), or the style of one of
    /// its runs over it, is out of range, or its runs and its speaker label draw in more than
    /// [`crate::MAX_TEXT_FONT_SELECTIONS`] font selections or set more than
    /// [`crate::MAX_TEXT_RUN_SHADOW_LISTS`] shadow lists.
    InvalidCaptionCueStyle {
        /// The track.
        track: TrackId,
        /// The cue's position among the track's cues.
        cue: usize,
    },
    /// A clip's time map cannot be played: a freeze outside the source range, or a curve
    /// with unusable keyframes.
    InvalidTimeMap {
        /// The clip.
        clip: ClipId,
        /// What is wrong with it.
        problem: crate::TimeMapProblem,
    },
    /// A looping clip makes more than [`crate::MAX_LOOP_PASSES`] passes.
    TooManyLoopPasses {
        /// The clip.
        clip: ClipId,
        /// Its passes, rounded up.
        found: u64,
        /// The most passes a clip makes.
        maximum: u64,
    },
    /// A clip's matte names no visual clip, itself, a clip with its own matte, an adjustment
    /// clip, or a clip in a transition; or an audio or adjustment clip has a matte.
    InvalidMatte {
        /// Clip whose matte is invalid.
        clip: ClipId,
    },
    /// A clip outside a video track sets a frame interpolation.
    InvalidFrameInterpolation {
        /// Clip whose frame interpolation is invalid.
        clip: ClipId,
    },
    /// A transition is not contained in two distinct visual clips on its track.
    InvalidClipTransition {
        /// Track containing the invalid transition.
        track: TrackId,
    },
    /// Transitions active at one instant lead from clip to clip in a circle, leaving no clip to
    /// show.
    TransitionCycle {
        /// Track containing the transitions.
        track: TrackId,
        /// An instant they are all active.
        at: alpha2_time::MediaTime,
    },
    /// Two clips have more than one transition between them, in either direction.
    DuplicateTransition {
        /// Track containing the transitions.
        track: TrackId,
        /// The transition's first clip.
        first: ClipId,
        /// The transition's second clip.
        second: ClipId,
    },
    /// A caption track derives more than [`crate::MAX_DERIVED_CUES`] cues from its words, or maps
    /// more than [`crate::MAX_DATA_WORDS`] words through its clips, or the words it maps bring the
    /// project's caption tracks past [`crate::MAX_PROJECT_DERIVED_WORDS`].
    TooManyDerivedCues {
        /// The caption track.
        track: TrackId,
    },
    /// A time lies past [`alpha2_time::MAX_SERIALIZED_TICKS`] either way, which no document holds.
    UnwritableTime {
        /// The time, in ticks.
        ticks: i64,
    },
    /// The project has more than [`crate::MAX_EFFECT_RESOURCES`] effect resources.
    TooManyEffectResources {
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// The project contains too many compositions.
    TooManyCompositions {
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// The source table exceeds the bounded project resource budget.
    TooManySources {
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// The timeline contains too many tracks.
    TooManyTracks {
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// The timeline contains too many clips in total.
    TooManyClips {
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// More audio effects hold state at once than [`crate::MAX_AUDIO_EFFECTS`] (see
    /// [`crate::Project::audio_effect_load`]).
    TooManyAudioEffects {
        /// The most effects holding state at once.
        found: usize,
        /// Largest supported count.
        maximum: usize,
        /// The earliest timeline position, in ticks, at which `found` hold state.
        at_ticks: i64,
    },
    /// The audio effects hold more than [`crate::MAX_AUDIO_DELAY_MS`] of delay at once (see
    /// [`crate::Project::audio_effect_load`]).
    TooMuchAudioDelay {
        /// The most milliseconds held at once, rounded up.
        found_ms: u64,
        /// Largest supported total.
        maximum_ms: u32,
        /// The earliest timeline position, in ticks, at which `found_ms` is held.
        at_ticks: i64,
    },
    /// One track contains too many clips.
    TooManyClipsOnTrack {
        /// Track containing the excessive clip list.
        track: TrackId,
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// A caption track holds more than [`crate::MAX_CAPTION_FILE_CUES`] cues.
    TooManyCaptionCues {
        /// The caption track.
        track: TrackId,
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// A caption track shows more than [`crate::MAX_CUES_AT_ONCE`] cues at once.
    TooManyCuesAtOnce {
        /// The caption track.
        track: TrackId,
        /// The earliest timeline position, in ticks, at which too many are shown.
        at_ticks: i64,
    },
    /// One track contains too many transitions.
    TooManyTransitions {
        /// Track containing the excessive transition list.
        track: TrackId,
        /// Number supplied by the document.
        found: usize,
        /// Largest supported count.
        maximum: usize,
    },
    /// Width or height was zero.
    ZeroCanvasDimension,
    /// A canvas edge exceeds the portable GPU-independent limit.
    CanvasDimensionTooLarge {
        /// Supplied width.
        width: u32,
        /// Supplied height.
        height: u32,
        /// Largest supported edge.
        maximum: u32,
    },
    /// The canvas area exceeds the bounded pixel budget.
    CanvasPixelBudgetExceeded {
        /// Supplied pixel area.
        pixels: u64,
        /// Largest supported pixel area.
        maximum: u64,
    },
    /// A background component is non-finite or outside `0..=1`.
    InvalidBackground,
    /// The color pipeline's HDR peak is outside [`crate::HDR_PEAK_NITS_RANGE`].
    InvalidColorPipeline,
    /// A field of the project's shutter is out of range.
    InvalidShutter(crate::ShutterProblem),
    /// The project sample rate is outside the supported DSP interval.
    UnsupportedSampleRate {
        /// Supplied rate.
        found: u32,
        /// Smallest supported rate.
        minimum: u32,
        /// Largest supported rate.
        maximum: u32,
    },
}

/// The document object a [`ModelError`] is about, by id.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ErrorSubject<'a> {
    /// A timeline clip.
    Clip(&'a ClipId),
    /// A media source.
    Source(&'a SourceId),
    /// A track.
    Track(&'a TrackId),
    /// A composition.
    Composition(&'a CompositionId),
    /// A data set.
    DataSet(&'a DataSetId),
    /// An effect resource.
    EffectResource(&'a EffectResourceId),
    /// An audio bus.
    Bus(&'a BusId),
}

macro_rules! limit_name {
    ($first:ident $(, $more:ident)*) => {{
        let _ = (crate::$first, $(crate::$more),*);
        concat!(stringify!($first) $(, " or ", stringify!($more))*)
    }};
}

impl ModelError {
    /// The document object this error is about, or `None` for one about the whole project.
    ///
    /// An overlap names its second clip, a duplicate transition its track.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one arm per subject")]
    pub const fn subject(&self) -> Option<ErrorSubject<'_>> {
        use ErrorSubject::{Bus, Clip, Composition, DataSet, EffectResource, Source, Track};
        Some(match self {
            Self::UnsupportedSchemaVersion { .. }
            | Self::TooManyDataSets { .. }
            | Self::EmptyIdentifier
            | Self::IdentifierTooLong
            | Self::InvalidMasterAudio
            | Self::TooManyInlinedNodes { .. }
            | Self::TooManyCompositions { .. }
            | Self::TooManyEffectResources { .. }
            | Self::UnwritableTime { .. }
            | Self::TooManySources { .. }
            | Self::TooManyTracks { .. }
            | Self::TooManyClips { .. }
            | Self::TooManyAudioEffects { .. }
            | Self::TooMuchAudioDelay { .. }
            | Self::TooManyAudioBuses { .. }
            | Self::UnknownAudioSidechain { owner: None, .. }
            | Self::ZeroCanvasDimension
            | Self::CanvasDimensionTooLarge { .. }
            | Self::CanvasPixelBudgetExceeded { .. }
            | Self::InvalidBackground
            | Self::InvalidColorPipeline
            | Self::InvalidShutter(_)
            | Self::UnsupportedSampleRate { .. } => return None,
            Self::DuplicateDataSetId(data) | Self::InvalidDataSet { data, .. } => DataSet(data),
            Self::InvalidDataBinding { owner, .. } => match owner {
                DataOwner::Clip(clip) | DataOwner::Transition { from: clip, .. } => Clip(clip),
                DataOwner::Track(track) => Track(track),
                DataOwner::Master => return None,
                DataOwner::Bus(bus) => Bus(bus),
                DataOwner::Node { composition, .. } => Composition(composition),
                DataOwner::Source(source) => Source(source),
            },
            Self::InvalidShape { owner, .. }
            | Self::InvalidLayout { owner, .. }
            | Self::InvalidTextRunStyle { owner, .. } => match owner {
                ShapeOwner::Source(source) => Source(source),
                ShapeOwner::Clip(clip) => Clip(clip),
                ShapeOwner::Node { composition, .. } => Composition(composition),
            },
            Self::InvalidEffect { owner, .. } => match &**owner {
                EffectOwner::Node { composition, .. } => Composition(composition),
                EffectOwner::Transition { from, .. } => Clip(from),
                EffectOwner::Source(source) => Source(source),
            },
            Self::DuplicateSourceId(source)
            | Self::EmptyLocator { source }
            | Self::AudioOnImage { source }
            | Self::InvalidProvider { source }
            | Self::InvalidFingerprint { source }
            | Self::InvalidSourceMadeBy { source }
            | Self::ContradictoryColor { source }
            | Self::InvalidGenerator { source }
            | Self::UnknownSourceResource { source, .. }
            | Self::InvalidCompositionSource { source }
            | Self::InvalidAdjustmentSource { source } => Source(source),
            Self::DuplicateEffectResourceId(resource)
            | Self::EmptyEffectResourceLocator { resource } => EffectResource(resource),
            Self::InvalidAudioBus { bus } | Self::DuplicateAudioBus { bus } => Bus(bus),
            Self::InvalidAudioSend { from: node, .. }
            | Self::UnknownAudioBus { from: node, .. }
            | Self::UnknownAudioSidechain {
                owner: Some(node), ..
            }
            | Self::AudioRoutingCycle { node } => match node {
                AudioNodeRef::Track(track) => Track(track),
                AudioNodeRef::Bus(bus) => Bus(bus),
            },
            Self::DuplicateTrackId(track)
            | Self::InvalidTrackAudio { track }
            | Self::InvalidCaptions { track }
            | Self::UnknownCaptionStyle { track, .. }
            | Self::InvalidCaptionCueStyle { track, .. }
            | Self::InvalidClipTransition { track }
            | Self::TransitionCycle { track, .. }
            | Self::DuplicateTransition { track, .. }
            | Self::TooManyClipsOnTrack { track, .. }
            | Self::TooManyCaptionCues { track, .. }
            | Self::TooManyCuesAtOnce { track, .. }
            | Self::TooManyDerivedCues { track }
            | Self::TooManyTransitions { track, .. } => Track(track),
            Self::DuplicateClipId(clip)
            | Self::UnknownEffectResource { clip, .. }
            | Self::EmptyClipRange { clip }
            | Self::NegativeClipRange { clip }
            | Self::OverlappingClips { second: clip, .. }
            | Self::UnknownClipSource { clip, .. }
            | Self::IncompatibleClipSource { clip, .. }
            | Self::InvalidVisualProperties { clip }
            | Self::InvalidAudioProperties { clip }
            | Self::UnknownComposition { clip, .. }
            | Self::InvalidClipComposition { clip }
            | Self::FrameDrawsTooManyNodes { clip, .. }
            | Self::InvalidClipMask { clip }
            | Self::InvalidTimeMap { clip, .. }
            | Self::TooManyLoopPasses { clip, .. }
            | Self::InvalidAdjustmentTransition { clip, .. }
            | Self::InvalidMatte { clip }
            | Self::InvalidFrameInterpolation { clip } => Clip(clip),
            Self::DuplicateCompositionId(composition)
            | Self::InvalidNodeId { composition, .. }
            | Self::DuplicateNodeId { composition, .. }
            | Self::TooManyCompositionNodes { composition, .. }
            | Self::InvalidNode { composition, .. }
            | Self::UnknownNodeInput { composition, .. }
            | Self::CompositionCycle { composition, .. }
            | Self::UnknownCompositionOutput { composition, .. }
            | Self::InvalidNodeSource { composition, .. }
            | Self::InvalidNodeTimeMap { composition, .. }
            | Self::InvalidCompositionPorts { composition }
            | Self::UnknownGroupComposition { composition, .. }
            | Self::InvalidTimeOffset { composition, .. }
            | Self::CompositionUsesItself { composition }
            | Self::CompositionNestedTooDeep { composition, .. }
            | Self::UnknownNodeResource { composition, .. } => Composition(composition),
        })
    }

    /// The limit of counts or sizes the document passes, by the name of its constant, or `None` for
    /// an error that is about something else.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one arm per variant")]
    pub const fn limit(&self) -> Option<&'static str> {
        use crate::{BindingProblem, DataProblem, LayoutProblem, ShapeProblem};
        Some(match self {
            Self::TooManyDataSets { .. } => limit_name!(MAX_DATA_SETS),
            Self::IdentifierTooLong => limit_name!(MAX_ID_BYTES),
            Self::TooManyAudioBuses { .. } => limit_name!(MAX_AUDIO_BUSES),
            Self::TooManyCompositionNodes { .. } => limit_name!(MAX_COMPOSITION_NODES),
            Self::CompositionNestedTooDeep { .. } => limit_name!(MAX_COMPOSITION_DEPTH),
            Self::TooManyInlinedNodes { .. } => limit_name!(MAX_INLINED_NODES),
            Self::FrameDrawsTooManyNodes { .. } => limit_name!(MAX_FRAME_INLINED_NODES),
            Self::TooManyLoopPasses { .. } => limit_name!(MAX_LOOP_PASSES),
            Self::TooManyDerivedCues { .. } => {
                limit_name!(MAX_DERIVED_CUES, MAX_DATA_WORDS, MAX_PROJECT_DERIVED_WORDS)
            }
            Self::UnwritableTime { .. } => "MAX_SERIALIZED_TICKS",
            Self::TooManyEffectResources { .. } => limit_name!(MAX_EFFECT_RESOURCES),
            Self::TooManyCompositions { .. } => limit_name!(MAX_COMPOSITIONS),
            Self::TooManyTracks { .. } => limit_name!(MAX_TRACKS),
            Self::TooManySources { .. } | Self::TooManyClips { .. } => limit_name!(MAX_CLIPS),
            Self::TooManyAudioEffects { .. } => limit_name!(MAX_AUDIO_EFFECTS),
            Self::TooMuchAudioDelay { .. } => limit_name!(MAX_AUDIO_DELAY_MS),
            Self::TooManyClipsOnTrack { .. } => limit_name!(MAX_CLIPS_PER_TRACK),
            Self::TooManyCaptionCues { .. } => limit_name!(MAX_CAPTION_FILE_CUES),
            Self::TooManyCuesAtOnce { .. } => limit_name!(MAX_CUES_AT_ONCE),
            Self::TooManyTransitions { .. } => limit_name!(MAX_TRANSITIONS_PER_TRACK),
            Self::CanvasDimensionTooLarge { .. } => limit_name!(MAX_CANVAS_DIMENSION),
            Self::CanvasPixelBudgetExceeded { .. } => limit_name!(MAX_CANVAS_PIXELS),
            Self::InvalidDataSet { problem, .. } => match problem {
                DataProblem::IdTooLong => limit_name!(MAX_DATA_ID_BYTES),
                DataProblem::TooManyValues => limit_name!(MAX_DATA_VALUES),
                DataProblem::TooManyItems => limit_name!(MAX_DATA_WORDS, MAX_DATA_INTERVALS),
                _ => return None,
            },
            Self::InvalidDataBinding { problem, .. } => match problem {
                BindingProblem::TooDeep => limit_name!(MAX_FOLLOW_DEPTH),
                _ => return None,
            },
            Self::InvalidShape { problem, .. } => match problem {
                ShapeProblem::TooManyItems => limit_name!(MAX_SHAPE_ITEMS),
                ShapeProblem::TooDeep => limit_name!(MAX_SHAPE_DEPTH),
                ShapeProblem::PathTooLarge => limit_name!(MAX_PATH_VERTICES),
                _ => return None,
            },
            Self::InvalidLayout { problem, .. } => match problem {
                LayoutProblem::TooManyNodes => limit_name!(MAX_LAYOUT_NODES),
                LayoutProblem::TooDeep => limit_name!(MAX_LAYOUT_DEPTH),
                LayoutProblem::TooManyTexts => limit_name!(MAX_LAYOUT_TEXTS),
                LayoutProblem::TooManyIsolated => limit_name!(MAX_LAYOUT_ISOLATED),
                LayoutProblem::TooManyTracks => limit_name!(MAX_GRID_TRACKS),
                _ => return None,
            },
            Self::UnsupportedSchemaVersion { .. }
            | Self::DuplicateDataSetId(_)
            | Self::EmptyIdentifier
            | Self::DuplicateSourceId(_)
            | Self::DuplicateEffectResourceId(_)
            | Self::DuplicateTrackId(_)
            | Self::DuplicateClipId(_)
            | Self::EmptyLocator { .. }
            | Self::AudioOnImage { .. }
            | Self::InvalidProvider { .. }
            | Self::InvalidFingerprint { .. }
            | Self::InvalidSourceMadeBy { .. }
            | Self::ContradictoryColor { .. }
            | Self::InvalidGenerator { .. }
            | Self::InvalidTextRunStyle { .. }
            | Self::EmptyEffectResourceLocator { .. }
            | Self::UnknownEffectResource { .. }
            | Self::EmptyClipRange { .. }
            | Self::NegativeClipRange { .. }
            | Self::OverlappingClips { .. }
            | Self::UnknownClipSource { .. }
            | Self::IncompatibleClipSource { .. }
            | Self::InvalidVisualProperties { .. }
            | Self::InvalidAudioProperties { .. }
            | Self::InvalidTrackAudio { .. }
            | Self::InvalidMasterAudio
            | Self::InvalidAudioBus { .. }
            | Self::InvalidAudioSend { .. }
            | Self::UnknownAudioBus { .. }
            | Self::DuplicateAudioBus { .. }
            | Self::AudioRoutingCycle { .. }
            | Self::UnknownAudioSidechain { .. }
            | Self::UnknownComposition { .. }
            | Self::InvalidClipComposition { .. }
            | Self::DuplicateCompositionId(_)
            | Self::InvalidNodeId { .. }
            | Self::DuplicateNodeId { .. }
            | Self::InvalidNode { .. }
            | Self::UnknownNodeInput { .. }
            | Self::CompositionCycle { .. }
            | Self::UnknownCompositionOutput { .. }
            | Self::InvalidNodeSource { .. }
            | Self::InvalidNodeTimeMap { .. }
            | Self::InvalidCompositionPorts { .. }
            | Self::UnknownGroupComposition { .. }
            | Self::InvalidTimeOffset { .. }
            | Self::CompositionUsesItself { .. }
            | Self::InvalidCompositionSource { .. }
            | Self::InvalidAdjustmentSource { .. }
            | Self::InvalidAdjustmentTransition { .. }
            | Self::InvalidEffect { .. }
            | Self::UnknownNodeResource { .. }
            | Self::UnknownSourceResource { .. }
            | Self::InvalidClipMask { .. }
            | Self::InvalidCaptions { .. }
            | Self::UnknownCaptionStyle { .. }
            | Self::InvalidCaptionCueStyle { .. }
            | Self::InvalidTimeMap { .. }
            | Self::InvalidMatte { .. }
            | Self::InvalidFrameInterpolation { .. }
            | Self::InvalidClipTransition { .. }
            | Self::TransitionCycle { .. }
            | Self::DuplicateTransition { .. }
            | Self::ZeroCanvasDimension
            | Self::InvalidBackground
            | Self::InvalidColorPipeline
            | Self::InvalidShutter(_)
            | Self::UnsupportedSampleRate { .. } => return None,
        })
    }

    /// The diagnostic code of this error, `model.` and the variant's name in snake case.
    #[must_use]
    pub const fn code(&self) -> &'static alpha2_diagnose::Code {
        crate::diagnose::codes::model_error_code(self)
    }
}

impl fmt::Display for ModelError {
    #[allow(clippy::too_many_lines)]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion { found } => {
                write!(formatter, "unsupported schema version {found}")
            }
            Self::EmptyIdentifier => formatter.write_str("document contains an empty identifier"),
            Self::IdentifierTooLong => write!(
                formatter,
                "document contains an identifier longer than {} bytes",
                crate::MAX_ID_BYTES
            ),
            Self::DuplicateSourceId(id) => write!(formatter, "duplicate source ID {id}"),
            Self::DuplicateEffectResourceId(id) => {
                write!(formatter, "duplicate effect resource ID {id}")
            }
            Self::DuplicateTrackId(id) => write!(formatter, "duplicate track ID {id}"),
            Self::DuplicateClipId(id) => write!(formatter, "duplicate clip ID {id}"),
            Self::EmptyLocator { source } => {
                write!(formatter, "source {source} has an empty locator")
            }
            Self::AudioOnImage { source } => {
                write!(
                    formatter,
                    "source {source} is a still image and has no audio"
                )
            }
            Self::InvalidGenerator { source } => {
                write!(formatter, "source {source} has an invalid generator")
            }
            Self::InvalidShape { owner, at, problem } => {
                write!(formatter, "{owner} has an invalid shape: {at} {problem}")
            }
            Self::InvalidLayout { owner, at, problem } => {
                write!(formatter, "{owner} has an invalid layout: {at} {problem}")
            }
            Self::InvalidTextRunStyle { owner, run } => {
                write!(
                    formatter,
                    "{owner} has text run {run} with a style out of range"
                )
            }
            Self::ContradictoryColor { source } => write!(
                formatter,
                "source {source} declares a dynamic range its transfer contradicts"
            ),
            Self::InvalidFingerprint { source } => {
                write!(formatter, "source {source} has an invalid fingerprint")
            }
            Self::InvalidSourceMadeBy { source } => {
                write!(formatter, "source {source} has an invalid made_by")
            }
            Self::InvalidProvider { source } => {
                write!(formatter, "source {source} has an invalid provider")
            }
            Self::EmptyEffectResourceLocator { resource } => {
                write!(formatter, "effect resource {resource} has an empty locator")
            }
            Self::UnknownEffectResource { clip, resource } => {
                write!(
                    formatter,
                    "clip {clip} references unknown effect resource {resource}"
                )
            }
            Self::EmptyClipRange { clip } => write!(formatter, "clip {clip} has an empty range"),
            Self::NegativeClipRange { clip } => {
                write!(formatter, "clip {clip} has a range before timeline origin")
            }
            Self::OverlappingClips {
                track,
                first,
                second,
            } => write!(
                formatter,
                "clips {first} and {second} overlap without a covering transition on track {track}"
            ),
            Self::UnknownClipSource { clip, source } => {
                write!(formatter, "clip {clip} references unknown source {source}")
            }
            Self::IncompatibleClipSource {
                clip,
                track,
                source,
            } => {
                write!(
                    formatter,
                    "clip {clip} cannot use source {source} on track {track}"
                )
            }
            Self::InvalidVisualProperties { clip } => {
                write!(formatter, "clip {clip} has invalid visual properties")
            }
            Self::InvalidAudioProperties { clip } => {
                write!(formatter, "clip {clip} has invalid audio properties")
            }
            Self::InvalidTrackAudio { track } => {
                write!(formatter, "track {track} has invalid audio bus settings")
            }
            Self::InvalidMasterAudio => {
                write!(formatter, "the project master bus is invalid")
            }
            Self::InvalidAudioBus { bus } => {
                write!(formatter, "bus {bus} has invalid audio bus settings")
            }
            Self::InvalidAudioSend { from, to } => {
                write!(formatter, "{from} has an invalid send to bus {to}")
            }
            Self::UnknownAudioBus { from, bus } => {
                write!(formatter, "{from} routes to unknown bus {bus}")
            }
            Self::DuplicateAudioBus { bus } => write!(formatter, "duplicate bus id {bus}"),
            Self::AudioRoutingCycle { node } => {
                write!(formatter, "{node} is on an audio routing cycle")
            }
            Self::TooManyAudioBuses { found, maximum } => {
                write!(
                    formatter,
                    "project has {found} audio buses; the maximum is {maximum}"
                )
            }
            Self::UnknownAudioSidechain {
                owner: Some(owner),
                sidechain,
            } => write!(formatter, "{owner} keys an effect from unknown {sidechain}"),
            Self::UnknownAudioSidechain {
                owner: None,
                sidechain,
            } => write!(
                formatter,
                "the master bus keys an effect from unknown {sidechain}"
            ),
            Self::UnknownComposition { clip, composition } => {
                write!(
                    formatter,
                    "clip {clip} references unknown composition {composition}"
                )
            }
            Self::InvalidClipComposition { clip } => {
                write!(
                    formatter,
                    "clip {clip} has an invalid composition reference"
                )
            }
            Self::DuplicateCompositionId(id) => write!(formatter, "duplicate composition ID {id}"),
            Self::InvalidNodeId { composition, node } => {
                write!(
                    formatter,
                    "composition {composition} has node ID {node}, which has a `/`"
                )
            }
            Self::DuplicateNodeId { composition, node } => {
                write!(
                    formatter,
                    "composition {composition} has duplicate node ID {node}"
                )
            }
            Self::TooManyCompositionNodes {
                composition,
                found,
                maximum,
            } => write!(
                formatter,
                "composition {composition} has {found} nodes; the maximum is {maximum}"
            ),
            Self::InvalidNode { composition, node } => {
                write!(
                    formatter,
                    "node {node} of composition {composition} has an invalid setting"
                )
            }
            Self::UnknownNodeInput {
                composition,
                node,
                input,
                target,
            } => write!(
                formatter,
                "input {input} of node {node} in composition {composition} names unknown node {target}"
            ),
            Self::CompositionCycle { composition, node } => write!(
                formatter,
                "node {node} of composition {composition} depends on its own output"
            ),
            Self::UnknownCompositionOutput { composition, node } => write!(
                formatter,
                "composition {composition} outputs unknown node {node}"
            ),
            Self::InvalidNodeSource {
                composition,
                node,
                source,
            } => write!(
                formatter,
                "node {node} of composition {composition} cannot show source {source}"
            ),
            Self::InvalidCompositionPorts { composition } => write!(
                formatter,
                "composition {composition} has invalid group inputs or controls"
            ),
            Self::UnknownGroupComposition {
                composition,
                node,
                target,
            } => write!(
                formatter,
                "group node {node} of composition {composition} names unknown composition {target}"
            ),
            Self::InvalidTimeOffset {
                composition,
                node,
                problem,
            } => write!(
                formatter,
                "time offset node {node} of composition {composition} {problem}"
            ),
            Self::CompositionUsesItself { composition } => {
                write!(formatter, "composition {composition} uses itself")
            }
            Self::CompositionNestedTooDeep {
                composition,
                maximum,
            } => write!(
                formatter,
                "composition {composition} nests compositions and time offsets more than {maximum} deep"
            ),
            Self::TooManyInlinedNodes { maximum } => write!(
                formatter,
                "compositions draw more than {maximum} nodes, counting each group and composition source as the nodes it draws and each time offset as the nodes it draws again"
            ),
            Self::FrameDrawsTooManyNodes {
                clip,
                found,
                maximum,
            } => write!(
                formatter,
                "the clips on the timeline where clip {clip} starts draw {found} composition nodes; a frame draws at most {maximum}"
            ),
            Self::InvalidCompositionSource { source } => {
                write!(
                    formatter,
                    "source {source} is not a valid composition source"
                )
            }
            Self::InvalidAdjustmentSource { source } => write!(
                formatter,
                "source {source} is not a valid adjustment source: it has only an id and its kind"
            ),
            Self::InvalidAdjustmentTransition { track, clip } => write!(
                formatter,
                "a transition on track {track} names adjustment clip {clip}, which only fades"
            ),
            Self::InvalidEffect { owner, id, problem } => {
                write!(formatter, "effect {id} in {owner} {problem}")
            }
            Self::UnknownNodeResource {
                composition,
                node,
                resource,
            } => write!(
                formatter,
                "node {node} of composition {composition} references unknown effect resource {resource}"
            ),
            Self::UnknownSourceResource { source, resource } => write!(
                formatter,
                "source {source} references unknown effect resource {resource}"
            ),
            Self::InvalidClipMask { clip } => write!(formatter, "clip {clip} has an invalid mask"),
            Self::InvalidMatte { clip } => write!(formatter, "clip {clip} has an invalid matte"),
            Self::InvalidFrameInterpolation { clip } => write!(
                formatter,
                "clip {clip} sets a frame interpolation outside a video track"
            ),
            Self::InvalidCaptions { track } => {
                write!(formatter, "track {track} has invalid captions")
            }
            Self::UnknownCaptionStyle { track, cue, name } => write!(
                formatter,
                "cue {cue} of track {track} names style {name:?}, which the track does not have"
            ),
            Self::InvalidCaptionCueStyle { track, cue } => write!(
                formatter,
                "cue {cue} of track {track} has a style out of range once its patch is applied"
            ),
            Self::InvalidNodeTimeMap {
                composition,
                node,
                problem,
            } => {
                use crate::NodeTimeMapProblem as Problem;
                let map = format!("the time map of node {node} in composition {composition}");
                match problem {
                    Problem::WithStart => write!(
                        formatter,
                        "node {node} of composition {composition} sets both start and time_map"
                    ),
                    Problem::KeyframeCount { found } => write!(
                        formatter,
                        "{map} takes 1 to {} keyframes, not {found}",
                        crate::MAX_KEYFRAMES
                    ),
                    Problem::TimeOrder { keyframe } => write!(
                        formatter,
                        "keyframe {keyframe} of {map} is not after the one before it"
                    ),
                    Problem::NegativeSource { keyframe } => write!(
                        formatter,
                        "keyframe {keyframe} of {map} has a negative source time"
                    ),
                    Problem::Interpolation { keyframe } => write!(
                        formatter,
                        "keyframe {keyframe} of {map} has an invalid interpolation"
                    ),
                }
            }
            Self::InvalidTimeMap { clip, problem } => {
                use crate::TimeMapProblem as Problem;
                match problem {
                    Problem::FreezeOutsideSource => {
                        write!(formatter, "clip {clip} freezes outside its source range")
                    }
                    Problem::KeyframeCount { found } => write!(
                        formatter,
                        "the time curve of clip {clip} takes 2 to {} keyframes, not {found}",
                        crate::MAX_KEYFRAMES
                    ),
                    Problem::TimeOrder { keyframe } => write!(
                        formatter,
                        "keyframe {keyframe} of clip {clip}'s time curve is not after the one \
                         before it"
                    ),
                    Problem::OutsideSource { keyframe } => write!(
                        formatter,
                        "keyframe {keyframe} of clip {clip}'s time curve is outside its source \
                         range"
                    ),
                    Problem::Interpolation { keyframe } => write!(
                        formatter,
                        "keyframe {keyframe} of clip {clip}'s time curve has an invalid \
                         interpolation"
                    ),
                    Problem::Passes { found } => write!(
                        formatter,
                        "clip {clip}'s time curve plays {found} segments; the maximum is {}",
                        crate::MAX_KEYFRAMES
                    ),
                }
            }
            Self::TooManyLoopPasses {
                clip,
                found,
                maximum,
            } => write!(
                formatter,
                "clip {clip} loops {found} times; the maximum is {maximum}"
            ),
            Self::InvalidClipTransition { track } => {
                write!(formatter, "track {track} has an invalid clip transition")
            }
            Self::TransitionCycle { track, at } => write!(
                formatter,
                "transitions on track {track} active at {} ticks lead from clip to clip in a circle",
                at.ticks()
            ),
            Self::DuplicateTransition {
                track,
                first,
                second,
            } => write!(
                formatter,
                "clips {first} and {second} have more than one transition on track {track}"
            ),
            Self::TooManyDerivedCues { track } => write!(
                formatter,
                "track {track} derives more than {} caption cues, maps more than {} words, or \
                 brings the project's caption tracks past {} mapped words",
                crate::MAX_DERIVED_CUES,
                crate::MAX_DATA_WORDS,
                crate::MAX_PROJECT_DERIVED_WORDS
            ),
            Self::UnwritableTime { ticks } => write!(
                formatter,
                "a time of {ticks} ticks is beyond {} either way",
                alpha2_time::MAX_SERIALIZED_TICKS
            ),
            Self::TooManyEffectResources { found, maximum } => write!(
                formatter,
                "project has {found} effect resources; the maximum is {maximum}"
            ),
            Self::TooManyCompositions { found, maximum } => write!(
                formatter,
                "project has {found} compositions; the maximum is {maximum}"
            ),
            Self::TooManySources { found, maximum } => {
                write!(
                    formatter,
                    "project has {found} sources; the maximum is {maximum}"
                )
            }
            Self::TooManyTracks { found, maximum } => {
                write!(
                    formatter,
                    "project has {found} tracks; the maximum is {maximum}"
                )
            }
            Self::TooManyClips { found, maximum } => {
                write!(
                    formatter,
                    "project has {found} clips; the maximum is {maximum}"
                )
            }
            Self::TooManyAudioEffects {
                found,
                maximum,
                at_ticks,
            } => write!(
                formatter,
                "project has {found} audio effects holding state at tick {at_ticks}; the maximum at once is {maximum}"
            ),
            Self::TooMuchAudioDelay {
                found_ms,
                maximum_ms,
                at_ticks,
            } => write!(
                formatter,
                "project audio effects hold {found_ms} ms of delay at tick {at_ticks}; the maximum at once is {maximum_ms} ms"
            ),
            Self::TooManyClipsOnTrack {
                track,
                found,
                maximum,
            } => write!(
                formatter,
                "track {track} has {found} clips; the maximum is {maximum}"
            ),
            Self::TooManyCaptionCues {
                track,
                found,
                maximum,
            } => write!(
                formatter,
                "track {track} has {found} caption cues; the maximum is {maximum}"
            ),
            Self::TooManyCuesAtOnce { track, at_ticks } => write!(
                formatter,
                "track {track} shows more than {} caption cues at tick {at_ticks}",
                crate::MAX_CUES_AT_ONCE
            ),
            Self::TooManyTransitions {
                track,
                found,
                maximum,
            } => write!(
                formatter,
                "track {track} has {found} transitions; the maximum is {maximum}"
            ),
            Self::ZeroCanvasDimension => formatter.write_str("canvas dimensions must be positive"),
            Self::CanvasDimensionTooLarge {
                width,
                height,
                maximum,
            } => write!(
                formatter,
                "canvas {width}x{height} exceeds the maximum edge {maximum}"
            ),
            Self::CanvasPixelBudgetExceeded { pixels, maximum } => write!(
                formatter,
                "canvas has {pixels} pixels; the maximum is {maximum}"
            ),
            Self::InvalidBackground => {
                formatter.write_str("background color components must be finite and within 0..=1")
            }
            Self::InvalidColorPipeline => {
                formatter.write_str("the HDR peak must be within 100..=10000 nits")
            }
            Self::InvalidShutter(problem) => problem.fmt(formatter),
            Self::TooManyDataSets { found, maximum } => write!(
                formatter,
                "project has {found} data sets; the maximum is {maximum}"
            ),
            Self::DuplicateDataSetId(data) => write!(formatter, "duplicate data set id {data}"),
            Self::InvalidDataSet { data, problem } => {
                write!(formatter, "data set {data} {problem}")
            }
            Self::InvalidDataBinding { owner, at, problem } => {
                write!(formatter, "{owner} {at} {problem}")
            }
            Self::UnsupportedSampleRate {
                found,
                minimum,
                maximum,
            } => write!(
                formatter,
                "sample rate {found} is outside {minimum}..={maximum}"
            ),
        }
    }
}

impl std::error::Error for ModelError {}

/// Failure while decoding a serialized project document.
#[derive(Debug)]
#[non_exhaustive]
pub enum ProjectLoadError {
    /// The JSON input exceeded the parser byte budget.
    TooLarge {
        /// Supplied UTF-8 byte length.
        bytes: usize,
        /// Largest accepted byte length.
        maximum: usize,
    },
    /// JSON syntax or shape was invalid.
    Json(serde_json::Error),
    /// A value is in a form the schema does not have: another JSON type, tag or word.
    Form {
        /// Where the value is, from the root name `project`.
        path: alpha2_diagnose::Path,
        /// What the schema has there.
        message: String,
    },
    /// The decoded document violated a model invariant.
    InvalidProject(ModelError),
}

impl fmt::Display for ProjectLoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { bytes, maximum } => {
                write!(
                    formatter,
                    "project JSON is {bytes} bytes; the maximum is {maximum}"
                )
            }
            Self::Json(error) => write!(formatter, "invalid project JSON: {error}"),
            Self::Form { path, message } => {
                write!(formatter, "invalid project JSON: {path}: {message}")
            }
            Self::InvalidProject(error) => write!(formatter, "invalid project: {error}"),
        }
    }
}

impl std::error::Error for ProjectLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLarge { .. } | Self::Form { .. } => None,
            Self::Json(error) => Some(error),
            Self::InvalidProject(error) => Some(error),
        }
    }
}

/// Why [`crate::Project::to_json`] wrote no document.
#[derive(Debug)]
#[non_exhaustive]
pub enum ProjectWriteError {
    /// The document would be longer than any loader accepts.
    TooLarge {
        /// Largest accepted byte length, which the document passes.
        maximum: usize,
    },
    /// Serialization failed.
    Json(serde_json::Error),
}

impl fmt::Display for ProjectWriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { maximum } => write!(
                formatter,
                "the project JSON would be longer than {maximum} bytes, the maximum a project loads with"
            ),
            Self::Json(error) => write!(formatter, "the project does not serialize: {error}"),
        }
    }
}

impl std::error::Error for ProjectWriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLarge { .. } => None,
            Self::Json(error) => Some(error),
        }
    }
}
