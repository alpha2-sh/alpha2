//! Pure, deterministic timeline evaluation.

mod animation;
mod audio;
mod caption_stack;
mod captions;
mod composition;
pub mod curves;
mod data;
#[cfg(test)]
mod data_tests;
pub mod edit;
mod error;
mod evaluate;
mod frame;
mod held_bytes;
mod index;
mod interval_tree;
mod joined_sound;
mod joined_span;
mod joins;
mod keyed;
mod knots;
mod layout;
mod path_measures;
mod reduction;
#[cfg(test)]
mod reduction_tests;
mod retime;
pub mod services;
mod shapes;
mod shutter;
#[cfg(test)]
mod tests;
mod text_animation;
mod text_style;
mod time_curve;

pub use animation::{
    EffectParamValue, path_angle, sample_effect_param, sample_hold, sample_insets, sample_length,
    sample_paint, sample_path, sample_path_at, sample_point, sample_rgba, sample_scalar,
    sample_vec2, sample_visual,
};
pub use audio::{
    ActiveAudioClip, AudioSpan, AudioSpanDesc, AudioSpanScratch, evaluate_audio, evaluate_audio_in,
};
pub use caption_stack::CaptionStack;
pub use captions::caption_cues;
pub(crate) use composition::IndexedComposition;
pub use composition::{
    ActiveComposition, CompositionPlan, MAX_PLAN_BYTES, MappedSteps, MediaClock, PlanError,
    RunClock, Step, StepLayer, StepOp, plan_composition, plan_source_composition,
};
pub use data::{
    Correction, DataIndex, SampleContext, bound_kind, bound_scalar, bound_vec2, contained_picture,
    correction_at, next_data_change, sample_channel,
};
pub use error::EvalError;
pub(crate) use error::{IndexedCaptions, IndexedClip, IndexedTransition};
pub(crate) use evaluate::ensure_index_matches;
pub use evaluate::{evaluate, frame_needs};
pub use frame::{
    ActiveCaption, ActiveClip, ActiveEffect, ActiveTransition, EvaluatedVisual, FrameDesc,
    FrameNeed, FrameShutter, OpaqueSource,
};
pub use index::{ActiveIndex, SourceRead};
pub(crate) use interval_tree::{
    IntervalNode, build_tree, collect_active, collect_overlapping, count_overlapping,
};
pub use joined_sound::JoinedSound;
pub use knots::next_knot;
pub use layout::{
    EvaluatedImage, EvaluatedLayout, EvaluatedNode, EvaluatedText, GeneratorPlan, ImagePicture,
    LayoutPlan, NodeContent, NodeLayout, NodePaint, NodeVisual, Sides,
};
pub use reduction::SourceReductions;
pub use retime::{
    ClipTimes, Direction, Stretch, picture_source_time, source_instant_to_timeline,
    source_range_to_timeline,
};
pub(crate) use retime::{Mirror, Placement};
pub use shapes::{ShapesPlan, evaluate_geometry, evaluate_item, evaluate_items};
pub use shutter::sample_shutter;
pub use text_animation::{
    SampledAnimator, SampledReveal, SampledSelector, advance_headroom, counts_characters,
    hash_sampled_animators, sample_text_animators,
};
pub use text_style::{
    sample_background, sample_shadows, sample_strokes, sample_styled_paint, sample_text_style,
    widest_strokes,
};
pub use time_curve::{
    PieceMotion, SpeedPoint, TimeControlSegment, TimeCurve, TimeCurveError, TimeCurveSample,
    TimePiece, clip_stretches, insert_time_key, sample_time_curve, time_auto_tangents,
    time_curve_from_speeds, time_curve_segments,
};
