use std::collections::HashMap;

use alpha2_audio::{AudioGraph, ChannelLayout, ProcessCtx, TransportState};
use alpha2_media::{
    AudioBlock, AudioBlockProvider, AudioBlockSink, AudioSpan, CancelToken, EncodeError, SourceId,
};
use alpha2_time::{MediaTime, TICKS_PER_SECOND};

/// Native offline-render failure.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OfflineAudioError {
    /// Input channel count or length is invalid.
    InvalidInput,
    /// Sink rejected a block.
    Sink(EncodeError),
}

impl std::fmt::Display for OfflineAudioError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput => formatter.write_str("offline audio input is invalid"),
            Self::Sink(error) => write!(formatter, "offline audio sink failed: {error}"),
        }
    }
}

impl std::error::Error for OfflineAudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sink(error) => Some(error),
            Self::InvalidInput => None,
        }
    }
}

/// Decoded, project-rate planar audio held per source audio stream for offline mixing; one
/// whole-stream block each, indexed by absolute source position.
#[derive(Default)]
pub struct DecodedAudioSources {
    sources: HashMap<(SourceId, Option<u32>), AudioBlock>,
}

impl DecodedAudioSources {
    /// Creates an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Retains one source's decoded default audio stream, replacing any earlier block.
    pub fn insert(&mut self, source: SourceId, block: AudioBlock) {
        self.sources.insert((source, None), block);
    }

    /// Retains audio stream `stream` of a source (`AudioProperties::stream`), replacing any
    /// earlier block.
    pub fn insert_stream(&mut self, source: SourceId, stream: Option<u32>, block: AudioBlock) {
        self.sources.insert((source, stream), block);
    }

    /// Drops every stream of one source's decoded audio.
    pub fn remove(&mut self, source: &SourceId) -> bool {
        let before = self.sources.len();
        self.sources.retain(|(held, _), _| held != source);
        self.sources.len() != before
    }

    /// Returns how many source streams are retained.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    /// Returns whether no source is retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

/// Each block is its source's entire audio; outside it the source is silent.
impl AudioBlockProvider for DecodedAudioSources {
    fn block(
        &self,
        source: &SourceId,
        stream: Option<u32>,
        _start_sample: i64,
        _frames: usize,
    ) -> Option<AudioSpan<'_>> {
        self.sources
            .get(&(source.clone(), stream))
            .map(AudioSpan::whole)
    }
}

/// The true-peak ceiling a loudness target takes when it names none, in dBTP (EBU R128).
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f64 = -1.0;

/// A loudness target (EBU R128, ITU-R BS.1770-4).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LoudnessTarget {
    /// Integrated loudness, in `-60..=0` LUFS.
    pub target_lufs: f64,
    /// The true-peak ceiling, in `-20..=0` dBTP. When the target would pass it, the gain is
    /// lowered and the render left quieter than the target.
    pub true_peak_ceiling_dbtp: f64,
}

impl LoudnessTarget {
    /// # Errors
    /// A message naming the field for a value out of range.
    pub fn new(target_lufs: f64, true_peak_ceiling_dbtp: f64) -> Result<Self, String> {
        if !(target_lufs.is_finite() && (-60.0..=0.0).contains(&target_lufs)) {
            return Err(format!(
                "loudness.targetLufs must be within -60..=0, received {target_lufs}"
            ));
        }
        if !(true_peak_ceiling_dbtp.is_finite() && (-20.0..=0.0).contains(&true_peak_ceiling_dbtp))
        {
            return Err(format!(
                "loudness.truePeakCeilingDbtp must be within -20..=0, received {true_peak_ceiling_dbtp}"
            ));
        }
        Ok(Self {
            target_lufs,
            true_peak_ceiling_dbtp,
        })
    }
}

/// What a normalized render measured, planned and wrote.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LoudnessOutcome {
    /// The target it was asked for.
    pub target: LoudnessTarget,
    /// The master limiter's linear threshold, when the project has one.
    pub limiter_threshold: Option<f64>,
    /// The mix as it reached the limiter before any gain.
    pub measured: alpha2_audio::LoudnessReport,
    /// The gain planned from `measured`; `None` when the mix is silent below the absolute gate.
    pub applied: Option<alpha2_audio::LoudnessNormalization>,
    /// The mix as written, after the master limiter.
    pub output: Option<alpha2_audio::LoudnessReport>,
}

impl LoudnessOutcome {
    /// The export result's `loudness`, as every host reports it.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let report = |report: &alpha2_audio::LoudnessReport| {
            serde_json::json!({
                "integratedLufs": report.integrated_lufs,
                "loudnessRangeLu": report.loudness_range_lu,
                "truePeakDbtp": report.true_peak_dbtp,
                "samplePeakDbfs": report.sample_peak_dbfs,
            })
        };
        serde_json::json!({
            "targetLufs": self.target.target_lufs,
            "truePeakCeilingDbtp": self.target.true_peak_ceiling_dbtp,
            "limiterThreshold": self.limiter_threshold,
            "measured": report(&self.measured),
            "applied": self.applied.map(|plan| serde_json::json!({
                "gainDb": plan.gain_db,
                "integratedLufs": plan.integrated_lufs,
                "truePeakDbtp": plan.true_peak_dbtp,
                "peakLimited": plan.peak_limited,
                "limiterLimited": plan.limiter_limited,
            })),
            "output": self.output.as_ref().map(report),
        })
    }
}

/// Host sample representation considered during deterministic negotiation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HostSampleFormat {
    /// Native 32-bit floating point.
    F32,
    /// Signed 16-bit integer.
    I16,
    /// Any format not supported by the realtime host.
    Unsupported,
}

/// Platform-neutral device range used by negotiation tests and cpal mapping.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct HostAudioConfig {
    /// Channel count.
    pub channels: u16,
    /// Lowest supported sample rate.
    pub min_sample_rate: u32,
    /// Highest supported sample rate.
    pub max_sample_rate: u32,
    /// Device sample representation.
    pub format: HostSampleFormat,
}

/// Selects an output that plays stereo, requiring `f32` support at exactly the project's rate, or
/// at any rate where the system converts what a stream is given (`converts_rates`, as iOS does).
///
/// Prefers exactly two channels, then the fewest above two, then mono. Backends list counts
/// differently (ALSA every count, WASAPI only the mix format's, `CoreAudio` the sum of stream
/// channels), so a multichannel device may offer no stereo entry; stereo then goes to its first two
/// channels (front left and right on all three) and the rest are silent.
#[must_use]
pub fn negotiate_output_config(
    configs: &[HostAudioConfig],
    project_rate: u32,
    converts_rates: bool,
) -> Option<HostAudioConfig> {
    configs
        .iter()
        .copied()
        .filter(|config| {
            config.format == HostSampleFormat::F32
                && config.channels > 0
                && (converts_rates
                    || (config.min_sample_rate..=config.max_sample_rate).contains(&project_rate))
        })
        .min_by_key(|config| match config.channels {
            2 => (0, 0),
            1 => (2, 0),
            more => (1, more),
        })
}

/// Runs the same graph used by realtime hosts and writes exact project-rate blocks.
///
/// `inputs` are the graph's buses flattened, each bus's planes in the graph's layout; all channels
/// must have the same length. Irregular `block_sizes` repeat until the source is exhausted.
///
/// # Errors
/// Returns [`OfflineAudioError::InvalidInput`] when `inputs` are not exactly the graph's buses or
/// the schedule is malformed, and [`OfflineAudioError::Sink`] when the destination rejects output.
pub fn render_offline(
    graph: &mut AudioGraph,
    sample_rate: u32,
    inputs: &[Vec<f32>],
    block_sizes: &[usize],
    sink: &mut dyn AudioBlockSink,
    cancel: &CancelToken,
) -> Result<(), OfflineAudioError> {
    let layout = graph.layout();
    let frames = inputs.first().map_or(0, Vec::len);
    if sample_rate == 0
        || inputs.is_empty()
        || graph.buses().checked_mul(layout.channels()) != Some(inputs.len())
        || inputs.iter().any(|channel| channel.len() != frames)
        || block_sizes.is_empty()
        || block_sizes.contains(&0)
    {
        return Err(OfflineAudioError::InvalidInput);
    }
    let max_block = block_sizes.iter().copied().max().unwrap_or(1);
    graph.prepare(sample_rate, max_block);
    let mut output: Vec<Vec<f32>> = (0..layout.channels())
        .map(|_| vec![0.0; max_block])
        .collect();
    let mut offset = 0;
    let mut sequence = 0;
    while offset < frames {
        if cancel.is_cancelled() {
            return Err(OfflineAudioError::Sink(
                crate::partial::cancelled_after_discard(sink.abort_audio()),
            ));
        }
        let count = block_sizes[sequence % block_sizes.len()].min(frames - offset);
        let refs: Vec<&[f32]> = inputs
            .iter()
            .map(|channel| &channel[offset..offset + count])
            .collect();
        let mut outputs: Vec<&mut [f32]> = output
            .iter_mut()
            .map(|channel| &mut channel[..count])
            .collect();
        let sample_position = i64::try_from(offset).unwrap_or(i64::MAX);
        graph.process(
            &ProcessCtx {
                position: MediaTime::from_ticks(
                    sample_position
                        .saturating_mul(TICKS_PER_SECOND)
                        .div_euclid(i64::from(sample_rate)),
                ),
                sample_position,
                sample_rate,
                transport: TransportState::Playing,
            },
            &refs,
            &mut outputs,
        );
        drop(outputs);
        sink.write_audio(
            &AudioBlock {
                start_sample: sample_position,
                sample_rate,
                speakers: match layout {
                    ChannelLayout::Mono => alpha2_media::SpeakerLayout::MONO,
                    ChannelLayout::Stereo => alpha2_media::SpeakerLayout::STEREO,
                },
                channels: output
                    .iter()
                    .map(|channel| channel[..count].to_vec())
                    .collect(),
            },
            cancel,
        )
        .map_err(OfflineAudioError::Sink)?;
        offset += count;
        sequence += 1;
    }
    sink.finish_audio(cancel).map_err(OfflineAudioError::Sink)
}

#[cfg(feature = "cpal-host")]
mod delay;
#[cfg(feature = "cpal-host")]
mod realtime {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{BufferSize, SampleFormat, Stream, StreamConfig, StreamError};

    use super::delay::SmoothedDelay;
    use super::{
        HostAudioConfig, HostSampleFormat, MediaTime, ProcessCtx, TICKS_PER_SECOND, TransportState,
        negotiate_output_config,
    };

    /// Pull source invoked exclusively by the audio callback.
    ///
    /// `alpha2_engine::AudioRenderer` does not implement this, since timeline
    /// evaluation may allocate. Realtime hosts supply a pre-indexed, allocation-free
    /// source or a bounded producer ring.
    pub trait RealtimeAudioSource: Send + 'static {
        /// Fills the left and the right plane at the project's rate, without allocation or blocking.
        fn render(&mut self, ctx: &ProcessCtx, output: [&mut [f32]; 2]);
        /// Algorithmic latency already present in the source graph.
        fn latency_samples(&self) -> u32 {
            0
        }
    }

    /// Native realtime host failure.
    #[derive(Debug)]
    #[non_exhaustive]
    pub enum CpalHostError {
        /// No output device exists.
        NoOutputDevice,
        /// No compatible floating-point configuration exists.
        NoCompatibleFormat,
        /// The callback limit is zero frames.
        InvalidCallbackSize,
        /// Device query or stream construction failed.
        Device(String),
    }

    impl std::fmt::Display for CpalHostError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::NoOutputDevice => formatter.write_str("no audio output device is available"),
                Self::NoCompatibleFormat => {
                    formatter.write_str("no compatible audio output format is available")
                }
                Self::InvalidCallbackSize => {
                    formatter.write_str("the audio callback limit must be at least one frame")
                }
                Self::Device(message) => write!(formatter, "audio device failed: {message}"),
            }
        }
    }

    impl std::error::Error for CpalHostError {}

    /// Running cpal output stream, its observable underrun count and its last stream error.
    pub struct CpalOutputHost {
        stream: Stream,
        underruns: Arc<AtomicU64>,
        stream_error: Arc<Mutex<Option<String>>>,
        #[cfg(feature = "test-hooks")]
        disconnected: std::sync::atomic::AtomicBool,
        sample_rate: u32,
        channels: u16,
        latency_samples: u32,
        delay: Mutex<SmoothedDelay>,
        #[cfg(target_os = "android")]
        playing_since: Mutex<Duration>,
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        callback_delay: Arc<AtomicU64>,
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    const NO_CALLBACK: u64 = u64::MAX;

    impl CpalOutputHost {
        /// Opens the default output at the exact project rate in `f32`, with the
        /// channels [`negotiate_output_config`] picks.
        ///
        /// `source` renders at most `max_callback_frames` at a time into preallocated scratch;
        /// larger device buffers take several calls.
        ///
        /// # Errors
        /// Returns [`CpalHostError::InvalidCallbackSize`] when `max_callback_frames` is zero, and a
        /// device or format error when no exact realtime configuration can be opened.
        pub fn open(
            mut source: impl RealtimeAudioSource,
            project_rate: u32,
            max_callback_frames: usize,
        ) -> Result<Self, CpalHostError> {
            let device = cpal::default_host()
                .default_output_device()
                .ok_or(CpalHostError::NoOutputDevice)?;
            if max_callback_frames == 0 {
                return Err(CpalHostError::InvalidCallbackSize);
            }
            let supported = device
                .supported_output_configs()
                .map_err(|error| CpalHostError::Device(error.to_string()))?;
            let offered = supported
                .map(|config| HostAudioConfig {
                    channels: config.channels(),
                    min_sample_rate: config.min_sample_rate(),
                    max_sample_rate: config.max_sample_rate(),
                    format: match config.sample_format() {
                        SampleFormat::F32 => HostSampleFormat::F32,
                        SampleFormat::I16 => HostSampleFormat::I16,
                        _ => HostSampleFormat::Unsupported,
                    },
                })
                .collect::<Vec<_>>();
            // The iOS audio unit converts from the rate it is given to the route's, the only one
            // cpal lists.
            let converts_rates = cfg!(target_os = "ios");
            let chosen = negotiate_output_config(&offered, project_rate, converts_rates)
                .ok_or(CpalHostError::NoCompatibleFormat)?;
            let device_rate = project_rate;
            let config = StreamConfig {
                channels: chosen.channels,
                sample_rate: device_rate,
                buffer_size: BufferSize::Default,
            };
            let channels = usize::from(config.channels);
            let mut planar = [
                vec![0.0_f32; max_callback_frames],
                vec![0.0_f32; max_callback_frames],
            ];
            let underruns = Arc::new(AtomicU64::new(0));
            let callback_underruns = Arc::clone(&underruns);
            let error_underruns = Arc::clone(&underruns);
            let stream_error = Arc::new(Mutex::new(None));
            let error_text = Arc::clone(&stream_error);
            let mut sample_position = 0_i64;
            let latency_samples = source.latency_samples();
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let callback_delay = Arc::new(AtomicU64::new(NO_CALLBACK));
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let reported_delay = Arc::clone(&callback_delay);
            let stream = device
                .build_output_stream(
                    &config,
                    move |data: &mut [f32], info| {
                        #[cfg(any(target_os = "android", target_os = "ios"))]
                        let _ = info;
                        #[cfg(not(any(target_os = "android", target_os = "ios")))]
                        {
                            let stamp = info.timestamp();
                            if let Some(delay) = stamp.playback.duration_since(&stamp.callback) {
                                let micros = u64::try_from(delay.as_micros());
                                reported_delay
                                    .store(micros.unwrap_or(NO_CALLBACK), Ordering::Relaxed);
                            }
                        }
                        if !fill_device_buffer(
                            &mut source,
                            &mut planar,
                            data,
                            channels,
                            device_rate,
                            &mut sample_position,
                        ) {
                            callback_underruns.fetch_add(1, Ordering::Relaxed);
                        }
                    },
                    move |error| {
                        error_underruns.fetch_add(1, Ordering::Relaxed);
                        if matches!(error, StreamError::BufferUnderrun) {
                            return;
                        }
                        *error_text.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(error.to_string());
                    },
                    None,
                )
                .map_err(|error| CpalHostError::Device(error.to_string()))?;
            Ok(Self {
                stream,
                underruns,
                stream_error,
                #[cfg(feature = "test-hooks")]
                disconnected: std::sync::atomic::AtomicBool::new(false),
                sample_rate: device_rate,
                channels: config.channels,
                latency_samples,
                delay: Mutex::default(),
                #[cfg(target_os = "android")]
                playing_since: Mutex::default(),
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                callback_delay,
            })
        }
        /// Starts callback delivery.
        ///
        /// # Errors
        /// Returns the device error reported by cpal.
        pub fn play(&self) -> Result<(), CpalHostError> {
            #[cfg(feature = "test-hooks")]
            if self.disconnected.load(Ordering::Acquire) {
                return Err(CpalHostError::Device("the stream is disconnected".into()));
            }
            #[cfg(target_os = "android")]
            {
                *self
                    .playing_since
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = alpha2_os::monotonic_time();
            }
            self.stream
                .play()
                .map_err(|error| CpalHostError::Device(error.to_string()))
        }
        /// Stops callback delivery until [`Self::play`].
        ///
        /// # Errors
        /// Returns the device error reported by cpal.
        pub fn pause(&self) -> Result<(), CpalHostError> {
            self.stream
                .pause()
                .map_err(|error| CpalHostError::Device(error.to_string()))
        }
        /// Errors the stream reported, plus device buffers that were not whole
        /// frames and played silent.
        #[must_use]
        pub fn underruns(&self) -> u64 {
            self.underruns.load(Ordering::Relaxed)
        }
        /// The last error that ended the stream (a device that went away, for one), `None` while
        /// it reported none. An underrun ends nothing and counts in [`Self::underruns`] only.
        #[must_use]
        pub fn stream_error(&self) -> Option<String> {
            self.stream_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
        /// Reports the error a device that went away reports. With `disconnected` the stream also
        /// refuses to play again.
        #[cfg(feature = "test-hooks")]
        pub fn lose_output(&self, disconnected: bool) {
            *self
                .stream_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Some(StreamError::DeviceNotAvailable.to_string());
            self.disconnected.store(disconnected, Ordering::Release);
        }
        /// How long after the source rendered a sample it is heard, averaged while the stream
        /// plays: up to a second, over Bluetooth for one. `None` until the system says.
        #[must_use]
        pub fn output_delay(&self) -> Option<Duration> {
            self.delay
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .at(Instant::now(), || self.reported_delay())
        }

        #[cfg(target_os = "android")]
        fn reported_delay(&self) -> Option<Duration> {
            let since = *self
                .playing_since
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            super::delay::of_stream(&self.stream, since, self.sample_rate)
        }

        #[cfg(target_os = "ios")]
        #[expect(clippy::unused_self, reason = "the delay is the session's on iOS")]
        fn reported_delay(&self) -> Option<Duration> {
            alpha2_os::audio_session_output_delay()
        }

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        fn reported_delay(&self) -> Option<Duration> {
            let micros = self.callback_delay.load(Ordering::Relaxed);
            (micros != NO_CALLBACK).then(|| Duration::from_micros(micros))
        }
        /// Negotiated device sample rate.
        #[must_use]
        pub const fn sample_rate(&self) -> u32 {
            self.sample_rate
        }
        /// Negotiated output channels.
        #[must_use]
        pub const fn channels(&self) -> u16 {
            self.channels
        }
        /// Source graph latency for transport compensation.
        #[must_use]
        pub const fn latency_samples(&self) -> u32 {
            self.latency_samples
        }
    }

    /// Renders `source` into one interleaved device buffer of
    /// `channels`, advancing `sample_position`.
    ///
    /// Rendered in scratch-sized pieces. Mono devices get the mean of both sides, others stereo in
    /// the first two channels and silence elsewhere. Returns false, after writing silence, for a buffer
    /// that is not whole frames.
    pub(super) fn fill_device_buffer(
        source: &mut impl RealtimeAudioSource,
        planar: &mut [Vec<f32>; 2],
        data: &mut [f32],
        channels: usize,
        device_rate: u32,
        sample_position: &mut i64,
    ) -> bool {
        let piece = planar[0].len();
        if channels == 0 || piece == 0 || !data.len().is_multiple_of(channels) {
            data.fill(0.0);
            return false;
        }
        for chunk in data.chunks_mut(piece * channels) {
            let frames = chunk.len() / channels;
            let ctx = ProcessCtx {
                position: MediaTime::from_ticks(
                    sample_position
                        .saturating_mul(TICKS_PER_SECOND)
                        .div_euclid(i64::from(device_rate)),
                ),
                sample_position: *sample_position,
                sample_rate: device_rate,
                transport: TransportState::Playing,
            };
            let (left, right) = planar.split_at_mut(1);
            let (left, right) = (&mut left[0][..frames], &mut right[0][..frames]);
            source.render(&ctx, [&mut *left, &mut *right]);
            let sides = left.iter().zip(&*right);
            for (speakers, (&left, &right)) in chunk.chunks_exact_mut(channels).zip(sides) {
                match speakers {
                    [only] => *only = left.midpoint(right),
                    [first, second, rest @ ..] => {
                        (*first, *second) = (left, right);
                        rest.fill(0.0);
                    }
                    [] => {}
                }
            }
            *sample_position =
                sample_position.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        }
        true
    }
}

#[cfg(feature = "cpal-host")]
pub use realtime::*;

#[cfg(test)]
#[path = "audio_host_tests.rs"]
mod tests;
