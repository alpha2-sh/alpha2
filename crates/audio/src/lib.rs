//! Platform-independent, real-time-safe audio DSP primitives and graph.

mod automation;
mod biquad;
mod compressor;
mod control;
mod crossfade;
mod delay;
mod ducking;
mod expander;
mod fade;
mod gain;
mod graph;
mod limiter;
mod loudness;
mod matrix;
mod processor;
mod resample;
mod reverb;
mod stretch;
mod waveform;

pub use automation::{AutomatedGain, AutomationCurve, AutomationPoint};
pub use biquad::{
    Biquad, BiquadKind, MAX_FREQUENCY_FRACTION, MAX_PEAKING_GAIN_DB, MIN_FREQUENCY_HZ, Q_RANGE,
};
pub use compressor::{
    Compressor, CompressorSettings, Detector, DetectorFilter, MAX_KNEE_DB, MAX_MAKEUP_DB, MAX_RATIO,
};
pub use control::{CONTROL_INTERVAL, ControlLane, ControlSpan, Controls};
pub use crossfade::EqualPowerCrossfade;
pub use delay::{Delay, MAX_DELAY_FEEDBACK, MAX_DELAY_MS};
pub use ducking::{Ducker, EnvelopeFollower};
pub use expander::{Expander, ExpanderSettings, MAX_EXPANDER_RANGE_DB, MAX_HOLD_MS};
pub use fade::{FadeDirection, LinearFade};
pub use gain::Gain;
pub use graph::{
    AudioGraph, AudioGraphState, ChainError, ChainStateError, DelayLine, GraphStateError,
    ProcessorChain,
};
pub use limiter::PeakLimiter;
pub use loudness::{
    ABSOLUTE_GATE_LUFS, LIMITER_MARGIN_DB, LoudnessError, LoudnessMeter, LoudnessNormalization,
    LoudnessReport,
};
pub use matrix::{MAX_MATRIX_GAIN, Matrix};
pub use processor::{ChannelLayout, ProcessCtx, Processor, StateBlob, StateError, TransportState};
pub use resample::{
    Interpolator, MAX_DOWNSAMPLE_FACTOR, MAX_FILTERED_SPEED, MAX_RESAMPLE_RATE, ResampleError,
    Resampler,
};
pub use reverb::SchroederReverb;
pub use stretch::{STRETCH_SEGMENT_GRAINS, STRETCH_WARMUP_GRAINS, Stretch, StretchReader};
pub use waveform::{
    MAX_WAVEFORM_LEVELS, Waveform, WaveformBucket, WaveformError, WaveformLevel, WaveformSummary,
};

/// The largest magnitude of a source sample that counts as sound, 60 dB over full scale. Float
/// recordings keep some 10 to 20 dB over it.
pub const MAX_SOURCE_SAMPLE: f32 = 1_000.0;

/// `sample`, or silence when it is not finite or its magnitude is over [`MAX_SOURCE_SAMPLE`]: a
/// damaged sample, which would otherwise duck the mix and set its loudness.
#[must_use]
pub fn sound_sample(sample: f32) -> f32 {
    if sample.abs() <= MAX_SOURCE_SAMPLE {
        sample
    } else {
        0.0
    }
}

#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod effect_tests;
#[cfg(test)]
mod tests;
