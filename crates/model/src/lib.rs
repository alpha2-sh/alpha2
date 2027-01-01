//! Versioned, host-independent project model for alpha2.
//!
//! This crate describes intent only. It contains no decoder handles, GPU
//! resources, filesystem paths, or application-specific types.

mod animation;
mod audio;
mod audio_load;
mod audio_routing;
mod bounded;
mod caption;
mod caption_import;
mod caption_stack;
mod character_references;
mod checks;
mod composition;
mod data;
mod data_places;
#[cfg(test)]
mod data_tests;
pub mod diagnose;
mod domain;
mod easing;
pub mod easing_presets;
mod effect;
mod effect_spec;
mod error;
mod fingerprint;
mod free_json;
mod generator;
mod ids;
mod layout;
mod layout_values;
mod lint;
mod mask;
mod problems;
mod project;
mod project_parts;
mod provider;
mod resource;
#[cfg(feature = "schema")]
mod schema;
mod shapes;
mod shutter;
mod source;
mod styled;
mod tagged;
#[cfg(test)]
pub(crate) mod tests;
mod text;
mod text_animation;
mod time_bound;
mod time_map;
mod time_offset;
mod timeline;
mod timeline_values;
mod valid_project;

pub use alpha2_media::MAX_ID_BYTES;
pub use animation::{
    Animated, AnimatedPoint, AnimatedValue, Extrapolation, Interpolation, Keyframe, MAX_KEYFRAMES,
    MAX_MOTION_PATH_VERTICES, MotionPath, Orient, PointKeyframe, SegmentShape, Vec2,
    VisualProperties,
};
pub use audio::{
    AUDIO_EFFECT_STATE_MARGIN_MS, AudioBus, AudioEffect, AudioEffectParam, AudioNodeRef,
    AudioProperties, AudioRead, AudioSend, ChannelMap, ChannelTerm, Detector, DetectorFilter,
    EQ_FREQUENCY_RANGE_HZ, EQ_Q_RANGE, EqBand, EqBandKind, FadeShape, Limiter, MAX_AUDIO_BUSES,
    MAX_AUDIO_DELAY_MS, MAX_AUDIO_EFFECTS, MAX_AUDIO_SENDS, MAX_CHAIN_EFFECTS, MAX_CHANNEL_GAIN,
    MAX_COMPRESSOR_RATIO, MAX_DELAY_FEEDBACK, MAX_DELAY_MS, MAX_ENVELOPE_MS, MAX_EQ_BANDS,
    MAX_EQ_GAIN_DB, MAX_EXPANDER_RANGE_DB, MAX_GAIN, MAX_HOLD_MS, MAX_KNEE_DB, MAX_LOOKAHEAD_MS,
    MAX_MAKEUP_DB, MAX_MATRIX_GAIN, MAX_PITCH_CENTS, MIN_LEVEL_DB, MasterAudio, REVERB_DELAY_MS,
    SendTap, TrackAudio,
};
pub use audio_load::AudioEffectLoad;
pub use audio_routing::{
    AudioAlignment, AudioEdge, AudioEdgeKind, AudioLiveness, AudioNode, AudioRouting, AudioSink,
};
pub use caption::{
    CaptionCue, Captions, LabelPlacement, LabelWhen, MAX_CAPTION_FONT_SIZE, MAX_CAPTION_NAME_BYTES,
    MAX_CAPTION_STYLES, MAX_DERIVED_CUES, MAX_PROJECT_DERIVED_WORDS, MAX_SPEAKER_LABEL_BYTES,
    SpeakerLabel, TextStylePatch, WORD_PAUSE_TICKS, clip_runs, end_cues_where_the_next_starts,
    group_words, words_in_cues,
};
pub use caption_import::{
    CaptionImportError, ImportNotes, ImportedCaptions, MAX_CAPTION_FILE_BYTES,
    MAX_CAPTION_FILE_CUES, parse_captions_json, parse_srt, parse_webvtt,
};
pub use caption_stack::{MAX_CUES_AT_ONCE, StackedCue, stack_cues, time_of_too_many_at_once};
pub use composition::{
    ClipComposition, Composition, CompositionControl, CompositionNode, CompositionReads,
    MAX_COMPOSITION_CONTROLS, MAX_COMPOSITION_DEPTH, MAX_COMPOSITION_NODES, MAX_COMPOSITIONS,
    MAX_EFFECT_INPUTS, MAX_FRAME_INLINED_NODES, MAX_GENERATOR_INPUTS, MAX_GROUP_INPUTS,
    MAX_INLINED_NODES, MAX_MERGE_LAYERS, MergeLayer, NodeInput, NodeOp, TimeScale,
};
pub use data::{
    BindingProblem, CaptionsFromWords, CorrectionRef, DataAnchor, DataBinding, DataInterpolation,
    DataInterval, DataKind, DataMeasure, DataProblem, DataRemap, DataSamples, DataSet, DataSpace,
    DataValues, DataVia, DataWord, MAX_DATA_CHANNELS, MAX_DATA_COORDINATE, MAX_DATA_ID_BYTES,
    MAX_DATA_INTERVALS, MAX_DATA_LABEL_BYTES, MAX_DATA_ROTATION_DEGREES, MAX_DATA_SCALAR,
    MAX_DATA_SCALE, MAX_DATA_SETS, MAX_DATA_VALUES, MAX_DATA_WORDS, MAX_FOLLOW_DEPTH,
    MAX_PATH_CHANNELS, MAX_SUPPLIED_FILES, MAX_SUPPLIED_NAME_BYTES, MIN_PATH_CHANNELS, MadeBy,
    MadeByPlugin, PathBinding, SIMILARITY_ARITY, SuppliedFile, valid_interval, valid_word,
    value_in_bounds,
};
pub use diagnose::{DiagnoseOptions, diagnose_project};
pub use domain::Domain;
pub use easing::{
    CubicBezier, Easing, EasingPoint, MAX_EASING_POINTS, MAX_EASING_STEPS, StepPosition, Steps,
    ValueBezier, easing_points_at, easing_points_between, easing_points_range,
    easing_points_reversed, easing_points_slope, easing_points_slope_before, easing_points_valid,
    time_handles_valid,
};
pub use effect::{ClipBlendMode, ClipEffect, EffectValue};
pub use effect_spec::{
    BUILTIN_EFFECT_PREFIX, EffectKind, EffectParamSpec, EffectParamType, EffectParamUnit,
    EffectProblem, EffectSpec, builtin_effect, builtin_effects, builtin_effects_json,
    check_builtin_effect,
};
pub use error::{
    DataOwner, EffectOwner, ErrorSubject, ModelError, ProjectLoadError, ProjectWriteError,
    ShapeOwner,
};
pub use fingerprint::{AudioStreamShape, MediaFingerprint, StreamTopology, VideoStreamShape};
pub use generator::{Generator, GradientStop, MAX_GRADIENT_STOPS, Paint, Rgba, Spread};
pub use ids::{
    BusId, ClipId, CompositionId, DataSetId, EffectResourceId, NodeId, ProjectId, TrackId,
};
pub use layout::{
    ASPECT_RATIO_RANGE, AlignContent, AlignItems, Display, FlexDirection, FlexWrap, GeneratorIssue,
    GridAutoFlow, JustifyContent, LAYOUT_CONTENT_FIELDS, LAYOUT_TEXT_DEFAULTS, LayoutBorder,
    LayoutClipPath, LayoutFontSizeFit, LayoutImage, LayoutInset, LayoutIssue, LayoutNode,
    LayoutProblem, LayoutShape, LayoutTextStyle, MAX_FLEX_FACTOR, MAX_GRID_TRACKS,
    MAX_LAYOUT_DEPTH, MAX_LAYOUT_FONT_SIZE, MAX_LAYOUT_ISOLATED, MAX_LAYOUT_NODES,
    MAX_LAYOUT_TEXTS, ObjectFit, Overflow, Position,
};
pub use layout_values::{
    GridEdge, GridPlacement, Insets, LayoutLength, LayoutOffset, LayoutSize, MAX_LAYOUT_FRACTION,
    MAX_LAYOUT_PERCENT, MAX_LAYOUT_PX, RepeatCount, TrackBreadth, TrackComponent, TrackList,
    TrackSize,
};
pub use lint::{LintEdge, LintIssue, LintOwner, ShapeLintOwner};
pub use mask::{MAX_CLIP_MASKS, MaskMode, Matte, MatteMode, ShapeMask};
pub use project::{
    ADJUSTMENT_TRANSITION_ID, BlendSpace, CURRENT_SCHEMA_VERSION, ColorPipeline,
    HDR_PEAK_NITS_RANGE, HdrSources, MAX_CANVAS_DIMENSION, MAX_CANVAS_PIXELS, MAX_CLIPS,
    MAX_CLIPS_PER_TRACK, MAX_EFFECT_RESOURCES, MAX_PROJECT_JSON_BYTES, MAX_TRACKS,
    MAX_TRANSITIONS_PER_TRACK, Project, ProjectSettings, Rgb, SAMPLE_RATE_RANGE,
};
pub use project_parts::{LeftOut, ProjectPart, ProjectParts, ProjectPartsError};
pub use provider::{
    LinearPrimaries, MAX_LATEX_BYTES, MAX_LATEX_FONT_SIZE, MAX_LOTTIE_DOCUMENT_BYTES,
    MAX_PDF_DOCUMENT_BYTES, MAX_PDF_PAGES, MAX_PROVIDER_DOCUMENT_BYTES, MAX_SEQUENCE_FRAMES,
    MAX_SVG_DOCUMENT_BYTES, MissingFrames, ProviderSource,
};
pub use resource::{EffectResource, EffectResourceKind};
#[cfg(feature = "schema")]
pub use schema::{
    PROJECT_SCHEMA_ID, easing_presets_json, finish_json_schema, project_json_schema,
    project_limits_json, project_shape_json, strip_json_schema_prose,
};
pub use shapes::{
    Dash, EllipseGeometry, FillRule, LineCap, LineJoin, MAX_DASH_ENTRIES, MAX_PATH_SUBPATHS,
    MAX_PATH_VERTICES, MAX_POLYSTAR_POINTS, MAX_SHAPE_DEPTH, MAX_SHAPE_ITEMS, MIN_POLYSTAR_POINTS,
    Path, PathGeometry, PathVertex, PolystarGeometry, PolystarKind, RectangleGeometry,
    ShapeGeometry, ShapeIssue, ShapeItem, ShapeProblem, ShapeTransform, StrokeItem, Subpath,
    TrimItem, TrimMode, validate_shape_items,
};
pub use shutter::{
    MAX_SHUTTER_ANGLE_DEGREES, MAX_SHUTTER_PHASE_DEGREES, MAX_SHUTTER_SAMPLES, MIN_SHUTTER_SAMPLES,
    Shutter, ShutterProblem,
};
pub use source::{MediaKind, MediaSource, SourceMadeBy};
pub use styled::Styled;
pub use text::{
    BlockEllipsis, EMBOLDEN_RANGE, FONT_SCALE_RANGE, FONT_SIZE_FIT_STEPS, FONT_WEIGHT_RANGE,
    FontSizeFit, FontStyle, FontSynthesis, HighlightGap, LETTER_SPACING_RANGE, LINE_HEIGHT_RANGE,
    LineClamp, MAX_BLOCK_ELLIPSIS_BYTES, MAX_FONT_FAMILY_BYTES, MAX_HIGHLIGHT_TRANSITION,
    MAX_TEXT_BORDER_WIDTH, MAX_TEXT_BOX_MIN_SIZE, MAX_TEXT_BOX_OFFSET, MAX_TEXT_CONTENT_BYTES,
    MAX_TEXT_DASH_ENTRY, MAX_TEXT_DASH_OFFSET, MAX_TEXT_FONT_SELECTIONS,
    MAX_TEXT_GENERATOR_FONT_SIZE, MAX_TEXT_PADDING, MAX_TEXT_POSITION, MAX_TEXT_RUN_SHADOW_LISTS,
    MAX_TEXT_SHADOW_BLUR, MAX_TEXT_SHADOW_OFFSET, MAX_TEXT_SHADOWS, MAX_TEXT_STROKE_EXTENT,
    MAX_TEXT_STROKES, TextAlign, TextBackground, TextBoxBleed, TextBoxBorder, TextBoxExtent,
    TextBoxFollow, TextDash, TextHighlight, TextInsets, TextShadow, TextStroke, TextStyle,
};
pub use text_animation::{
    ANIMATOR_SCALE_RANGE, AnimatorGrouping, MAX_ANIMATOR_OFFSET, MAX_CLASS_NAME_BYTES,
    MAX_NTH_STEP, MAX_RANGE_INDEX, MAX_REVEAL_FEATHER, MAX_RUN_CLASSES, MAX_TEXT_ANIMATORS,
    MAX_TEXT_RUNS, MAX_WIGGLES_PER_SECOND, RANGE_PERCENT, RangeOrder, RangeShape, RangeUnits,
    RunState, RunTime, TextAnimator, TextAnimatorProperties, TextContent, TextReveal, TextRun,
    TextRunStyle, TextSelector, TextUnit, TextWaveform, valid_class_name,
};
pub use time_map::{
    LOOP_FADE_SECONDS, LoopMode, MAX_LOOP_PASSES, NodeTimeMap, NodeTimeMapProblem, TimeKeyframe,
    TimeMap, TimeMapProblem, loop_passes,
};
pub use time_offset::TimeOffsetProblem;
pub use timeline::{
    CacheIntent, Clip, ClipTransition, FrameInterpolation, Timeline, Track, TrackKind,
};
pub use timeline_values::{BusVisit, ClipReference, TimelineOwner, TimelineValue, TimelineVisit};
pub use valid_project::ValidProject;
